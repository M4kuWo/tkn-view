//! "Report a bug / suggest a feature": the form's window sends one report to
//! the maintainer's feedback inbox (a Worker on the maintainer's Cloudflare
//! account; not the sync relay, which belongs to each user).
//!
//! What goes out is only what the form shows: the person's text, the reply
//! address they chose to type, and, if they leave the box ticked, the
//! technical details shown under it (`details`). Never account names,
//! e-mails, numbers, settings values or logs.
//!
//! The inbox address is built in at compile time (`TKN_FEEDBACK_URL`,
//! set by the release build), so the public source names none. A build
//! without it offers the public repo's issues page instead. A test run
//! (`TKN_CONFIG_DIR`) never uses the built-in address: only a local one
//! given in `TKN_FEEDBACK_URL` at run time.

use crate::config::Config;
use crate::model::{Snapshot, Status};

/// Where reports go when the app's own builds have no inbox address.
pub const ISSUES_URL: &str = "https://github.com/M4kuWo/tkn-view/issues/new";
pub const MAX_MESSAGE: usize = 5000;
pub const MAX_CONTACT: usize = 200;

const BUILT_IN: Option<&str> = option_env!("TKN_FEEDBACK_URL");

/// `http://127.0.0.1:<port>` or `http://localhost:<port>`, nothing else
/// (parsed, so "http://127.0.0.1:1@elsewhere" is not local).
fn is_local(u: &str) -> bool {
    reqwest::Url::parse(u).is_ok_and(|u| {
        u.scheme() == "http"
            && matches!(u.host_str(), Some("127.0.0.1" | "localhost"))
            && u.port().is_some()
            && u.username().is_empty()
            && u.password().is_none()
    })
}

/// The report endpoint, if this build or test run has one.
pub fn endpoint(test_run: bool) -> Option<String> {
    let base = if test_run {
        std::env::var("TKN_FEEDBACK_URL").ok().filter(|u| is_local(u))?
    } else {
        BUILT_IN.filter(|u| u.starts_with("https://"))?.to_string()
    };
    Some(format!("{}/v1/report", base.trim_end_matches('/')))
}

fn os_name() -> &'static str {
    match std::env::consts::OS {
        "windows" => "Windows",
        "macos" => "macOS",
        "linux" => "Linux",
        other => other,
    }
}

/// The technical details, exactly as shown in the form and sent: counts
/// and on/off switches, never names, e-mails, numbers or addresses.
pub fn details(cfg: &Config, snap: &Snapshot) -> String {
    let count = |p: &str| snap.accounts.iter().filter(|a| a.provider == p).count();
    let ok = snap.accounts.iter().filter(|a| matches!(a.status, Status::Ok)).count();
    let waiting = snap.accounts.iter().filter(|a| matches!(a.status, Status::Setup)).count();
    let failing = snap.accounts.iter().filter(|a| matches!(a.status, Status::Error)).count();
    let from_others = snap.accounts.iter().filter(|a| a.device.is_some() || a.source.as_deref() == Some("relay")).count();
    let sync = if !cfg.relay_url.is_empty() {
        "own server"
    } else if !cfg.sync_folder.is_empty() {
        "shared folder"
    } else {
        "off"
    };
    let on = |b: bool| if b { "on" } else { "off" };
    let mut lines = vec![
        format!("App: {} {}", crate::flavor::NAME, env!("CARGO_PKG_VERSION")),
        format!("System: {} {}", os_name(), std::env::consts::ARCH),
        format!("Accounts: {} Claude, {} Codex ({} from other computers)", count("claude"), count("codex"), from_others),
        format!("Cards: {ok} showing numbers, {waiting} waiting, {failing} with an error"),
        format!("Sync: {sync}"),
        format!("Background check: {}; checks paused: {}", on(cfg.background_check), on(cfg.paused)),
    ];
    if cfg.demo {
        lines.push("Sample data: on".into());
    }
    lines.join("\n")
}

/// The body sent; `None` when the text is empty or too long.
pub fn body(kind: &str, message: &str, contact: &str, details: Option<&str>) -> Result<serde_json::Value, String> {
    if kind != "bug" && kind != "idea" {
        return Err("Unknown kind of report".into());
    }
    let message = message.trim();
    if message.is_empty() {
        return Err("Write a few words first".into());
    }
    if message.chars().count() > MAX_MESSAGE {
        return Err(format!("Please keep it under {MAX_MESSAGE} characters"));
    }
    let contact = contact.trim();
    if contact.chars().count() > MAX_CONTACT {
        return Err("The reply address is too long".into());
    }
    // The app's version and system go only with the details (they are in
    // them): unticked, none of it is sent.
    let app = |v: &'static str| if details.is_some() { v } else { "" };
    Ok(serde_json::json!({
        "kind": kind,
        "message": message,
        "contact": contact,
        "details": details.unwrap_or(""),
        "app": {
            "version": app(env!("CARGO_PKG_VERSION")),
            "flavor": app(crate::flavor::NAME),
            "os": app(os_name()),
            "arch": app(std::env::consts::ARCH),
        },
    }))
}

/// The details last shown in the form: sent as they were seen, not made
/// again at sending (a count or a switch may have changed meanwhile).
static SHOWN: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

pub fn remember_shown(details: &str) {
    *SHOWN.lock().unwrap() = Some(details.to_string());
}

pub fn shown() -> Option<String> {
    SHOWN.lock().unwrap().clone()
}

/// What the inbox's answer means: the report's id only for a clear yes.
fn outcome(status: u16, reply: &serde_json::Value) -> Result<u64, String> {
    if (200..300).contains(&status) {
        return match (reply["ok"].as_bool(), reply["id"].as_u64()) {
            (Some(true), Some(id)) if id > 0 => Ok(id),
            _ => Err("The server's answer was unclear: the report may not have arrived".into()),
        };
    }
    // The server's own reason, only if short and plain.
    let reason = reply["error"].as_str().filter(|s| s.len() < 120 && s.chars().all(|c| !c.is_control())).unwrap_or("");
    Err(match status {
        429 => "Too many reports for now; try again later".into(),
        _ if !reason.is_empty() => format!("Not sent: {reason}"),
        _ => format!("Not sent (server answered {status})"),
    })
}

/// Send one report. The client follows no redirects (`AppState::http`).
pub async fn send(http: &reqwest::Client, url: &str, body: &serde_json::Value) -> Result<u64, String> {
    let started = std::time::Instant::now();
    // No version in the request either (the shared client's agent names it).
    let res = http.post(url).header(reqwest::header::USER_AGENT, "tknview").json(body).timeout(std::time::Duration::from_secs(20)).send().await;
    let ms = started.elapsed().as_millis() as u64;
    let res = match res {
        Ok(r) => r,
        Err(e) => {
            crate::reqlog::record("", "feedback", serde_json::json!({ "status": "network", "ms": ms }));
            return Err(if e.is_timeout() { "No answer from the server; try again later".into() } else { "Couldn't reach the server; check the connection".into() });
        }
    };
    let status = res.status().as_u16();
    crate::reqlog::record("", "feedback", serde_json::json!({ "status": status, "ms": ms }));
    let reply: serde_json::Value = res.json().await.unwrap_or_default();
    outcome(status, &reply)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{AccountUsage, Thresholds};

    fn account(id: &str, label: &str, provider: &str, status: Status) -> AccountUsage {
        AccountUsage {
            id: id.into(),
            label: label.into(),
            provider: provider.into(),
            status,
            message: None,
            warning: None,
            data_at: None,
            source: None,
            device: None,
            plan: None,
            session: None,
            weekly: None,
            free_resets: None,
            extra: None,
            spend: None,
        }
    }

    fn snap(accounts: Vec<AccountUsage>) -> Snapshot {
        Snapshot {
            paused: None,
            updated_at: None,
            poll_seconds: 180,
            thresholds: Thresholds { green: 50.0, red: 20.0 },
            accounts,
            sync_error: None,
            device_name: Some("Alex's laptop".into()),
            extra_display: "money".into(),
        }
    }

    #[test]
    fn details_hold_counts_never_names() {
        let mut cfg = Config::default();
        cfg.relay_url = "https://relay.example.com".into();
        cfg.device_name = "Alex's laptop".into();
        let s = snap(vec![
            account("a1", "alex@example.com", "claude", Status::Ok),
            account("a2", "Work", "claude", Status::Setup),
            account("a3", "codex@example.com", "codex", Status::Error),
        ]);
        let d = details(&cfg, &s);
        assert!(d.contains("Accounts: 2 Claude, 1 Codex"), "{d}");
        assert!(d.contains("1 showing numbers, 1 waiting, 1 with an error"), "{d}");
        assert!(d.contains("Sync: own server"), "{d}");
        for private in ["alex@example.com", "Work", "codex@example.com", "relay.example.com", "Alex", "a1"] {
            assert!(!d.contains(private), "details leak {private:?}: {d}");
        }
    }

    #[test]
    fn body_checks_the_text() {
        assert!(body("bug", "  ", "", None).is_err());
        assert!(body("spam", "hi", "", None).is_err());
        assert!(body("bug", &"x".repeat(MAX_MESSAGE + 1), "", None).is_err());
        assert!(body("bug", "hi", &"x".repeat(MAX_CONTACT + 1), None).is_err());
        let b = body("idea", "  Dark mode  ", " me@example.com ", Some("App: x")).unwrap();
        assert_eq!(b["message"], "Dark mode");
        assert_eq!(b["contact"], "me@example.com");
        assert_eq!(b["details"], "App: x");
        assert_eq!(b["kind"], "idea");
        assert_eq!(b["app"]["version"], env!("CARGO_PKG_VERSION"));
        // Unticked: no details, and no version or system either.
        let none = body("bug", "hi", "", None).unwrap();
        assert_eq!(none["details"], "");
        for k in ["version", "flavor", "os", "arch"] {
            assert_eq!(none["app"][k], "", "{k} sent without the details");
        }
    }

    #[test]
    fn only_a_clear_yes_counts_as_sent() {
        use serde_json::json;
        assert_eq!(outcome(200, &json!({ "ok": true, "id": 7 })), Ok(7));
        for unclear in [json!(null), json!({ "id": 7 }), json!({ "ok": true }), json!({ "ok": true, "id": 0 }), json!({ "ok": false, "id": 3 })] {
            assert!(outcome(200, &unclear).is_err(), "{unclear}");
        }
        assert_eq!(outcome(429, &json!({ "error": "too many" })), Err("Too many reports for now; try again later".into()));
        assert_eq!(outcome(400, &json!({ "error": "message missing" })), Err("Not sent: message missing".into()));
        assert_eq!(outcome(400, &json!({ "error": "bad\u{1b}[2J" })), Err("Not sent (server answered 400)".into()));
    }

    #[test]
    fn test_runs_use_only_a_local_inbox() {
        assert!(is_local("http://127.0.0.1:8796"));
        assert!(is_local("http://localhost:9"));
        assert!(!is_local("http://127.0.0.1:1@inbox.example.com"));
        assert!(!is_local("https://inbox.example.com"));
        assert!(!is_local("http://127.0.0.1"));
    }
}
