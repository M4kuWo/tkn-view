//! Codex limits from the official `codex app-server` (JSON-RPC over stdio):
//! `account/read` for the account, `account/rateLimits/read` for the limits.
//! Codex makes the network call itself with its own login; we never read it.

use super::{Reading, Used};
use crate::model::FreeResets;
use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use std::process::Stdio;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;

const TIMEOUT: Duration = Duration::from_secs(20);

/// Ok(None): Codex has no ChatGPT login (or uses an API key): no limits to show.
pub async fn read() -> Result<Option<Reading>, String> {
    let started = Instant::now();
    let result = tokio::time::timeout(TIMEOUT, talk()).await.unwrap_or_else(|_| Err("timeout".into()));
    let ms = started.elapsed().as_millis() as u64;
    crate::reqlog::record(
        "codex",
        "codex-app-server",
        match &result {
            Ok(r) => json!({ "ms": ms, "ok": true, "found": r.is_some() }),
            Err(e) => json!({ "ms": ms, "ok": false, "error": e }),
        },
    );
    result
}

async fn talk() -> Result<Option<Reading>, String> {
    let mut cmd = Command::new(codex_bin());
    cmd.arg("app-server").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true);
    // A tray app starting a console program would flash a console window.
    #[cfg(target_os = "windows")]
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("can't start codex: {e}"))?;
    let mut stdin = child.stdin.take().ok_or("no stdin")?;
    let mut lines = BufReader::new(child.stdout.take().ok_or("no stdout")?).lines();

    let send = |v: Value| {
        let mut s = v.to_string();
        s.push('\n');
        s
    };
    let msgs = [
        send(json!({"id": 0, "method": "initialize", "params": {"clientInfo": {"name": "tknview", "version": env!("CARGO_PKG_VERSION")}}})),
        send(json!({"method": "initialized"})),
        send(json!({"id": 1, "method": "account/read", "params": {}})),
        send(json!({"id": 2, "method": "account/rateLimits/read"})),
    ];
    for m in msgs {
        stdin.write_all(m.as_bytes()).await.map_err(|e| e.to_string())?;
    }
    stdin.flush().await.map_err(|e| e.to_string())?;

    let (mut account, mut limits) = (None, None);
    while account.is_none() || limits.is_none() {
        let line = lines.next_line().await.map_err(|e| e.to_string())?.ok_or("codex closed the connection")?;
        let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
        if let Some(err) = v.get("error") {
            return Err(format!("codex error: {}", err["message"].as_str().unwrap_or("unknown")));
        }
        match v["id"].as_i64() {
            Some(1) => account = Some(v["result"].clone()),
            Some(2) => limits = Some(v["result"].clone()),
            _ => {}
        }
    }
    let _ = child.kill().await;
    Ok(to_reading(&account.unwrap(), &limits.unwrap()))
}

fn to_reading(account: &Value, limits: &Value) -> Option<Reading> {
    let acc = &account["account"];
    if acc["type"] != "chatgpt" {
        return None;
    }
    let email = acc["email"].as_str()?.to_string();
    let rl = &limits["rateLimits"];
    let (mut session, mut weekly) = (None, None);
    for name in ["primary", "secondary"] {
        let w = &rl[name];
        let Some(used) = w["usedPercent"].as_f64() else { continue };
        let u = Used { used_percent: used, resets_at: w["resetsAt"].as_i64().and_then(|s| DateTime::from_timestamp(s, 0)), raised_at: None };
        if w["windowDurationMins"].as_i64().unwrap_or(0) <= 360 {
            session = Some(u);
        } else {
            weekly = Some(u);
        }
    }
    Some(Reading {
        provider: "codex".into(),
        email,
        source: "codex-app-server".into(),
        observed_at: Utc::now(),
        session,
        weekly,
        plan: acc["planType"].as_str().map(str::to_string),
        free_resets: free_resets(&limits["rateLimitResetCredits"]),
        extra: None,
        remote: None,
    })
}

/// Codex's banked free resets ("rate limit reset credits", in the same
/// answer as the limits in recent Codex versions): how many, and when the
/// available ones expire (unix seconds). Missing or null: unknown. Only read:
/// using one is the user's own choice, in Codex.
fn free_resets(v: &Value) -> Option<FreeResets> {
    let available = v.get("availableCount")?.as_i64()?.max(0) as u32;
    let mut expires: Vec<DateTime<Utc>> = v["credits"]
        .as_array()
        .map(|cs| {
            cs.iter()
                .filter(|c| c["status"].as_str().is_none_or(|s| s.eq_ignore_ascii_case("available")))
                .filter_map(|c| c["expiresAt"].as_i64().and_then(|s| DateTime::from_timestamp(s, 0)))
                .collect()
        })
        .unwrap_or_default();
    expires.sort();
    Some(FreeResets { available, expires })
}

/// Apps started from the Dock/Finder get a minimal PATH, so look in the
/// usual install places before falling back to plain `codex`.
#[cfg(not(target_os = "windows"))]
fn codex_bin() -> String {
    for p in ["/opt/homebrew/bin/codex", "/usr/local/bin/codex"] {
        if std::path::Path::new(p).exists() {
            return p.to_string();
        }
    }
    "codex".to_string()
}

/// Windows: npm installs `codex` as .cmd/.ps1 wrappers around a Node script,
/// which `CreateProcess` can't start; run the native codex.exe from npm's
/// platform package instead (otherwise: "can't start codex: program not
/// found", seen with codex-cli 0.169 from npm).
#[cfg(target_os = "windows")]
fn codex_bin() -> String {
    let (pkg, triple) = if cfg!(target_arch = "aarch64") {
        ("codex-win32-arm64", "aarch64-pc-windows-msvc")
    } else {
        ("codex-win32-x64", "x86_64-pc-windows-msvc")
    };
    if let Some(appdata) = std::env::var_os("APPDATA") {
        let codex = std::path::Path::new(&appdata).join(r"npm\node_modules\@openai\codex");
        for p in [
            codex.join(format!(r"node_modules\@openai\{pkg}\vendor\{triple}\bin\codex.exe")),
            codex.join(format!(r"vendor\{triple}\bin\codex.exe")),
        ] {
            if p.exists() {
                return p.to_string_lossy().into_owned();
            }
        }
    }
    "codex".to_string() // a native codex.exe on PATH (standalone install)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_windows_by_duration() {
        let account = json!({"account": {"type": "chatgpt", "email": "c@x.test", "planType": "plus"}});
        let limits = json!({"rateLimits": {
            "primary": {"usedPercent": 5, "windowDurationMins": 300, "resetsAt": 1796604400},
            "secondary": {"usedPercent": 3, "windowDurationMins": 10080, "resetsAt": 1796892719}}});
        let r = to_reading(&account, &limits).unwrap();
        assert_eq!(r.session.unwrap().used_percent, 5.0);
        assert_eq!(r.weekly.unwrap().used_percent, 3.0);
        assert_eq!(r.plan.as_deref(), Some("plus"));
    }

    #[test]
    fn free_resets_with_their_expiry_soonest_first() {
        let account = json!({"account": {"type": "chatgpt", "email": "c@x.test"}});
        let limits = json!({"rateLimits": {}, "rateLimitResetCredits": {"availableCount": 2, "credits": [
            {"id": "b", "resetType": "codexRateLimits", "status": "available", "expiresAt": 1798000000},
            {"id": "a", "resetType": "codexRateLimits", "status": "available", "expiresAt": 1797000000, "title": null},
            {"id": "c", "status": "redeemed", "expiresAt": 1796000000},
            {"id": "d", "status": "available", "expiresAt": null}]}});
        let f = to_reading(&account, &limits).unwrap().free_resets.unwrap();
        assert_eq!(f.available, 2);
        assert_eq!(f.expires.iter().map(|t| t.timestamp()).collect::<Vec<_>>(), vec![1797000000, 1798000000]);
        // details missing (their request failed): the count still shows
        let count_only = json!({"rateLimitResetCredits": {"availableCount": 1, "credits": null}});
        assert_eq!(to_reading(&account, &count_only).unwrap().free_resets, Some(FreeResets { available: 1, expires: vec![] }));
        // an older codex, or null: unknown
        assert_eq!(to_reading(&account, &json!({"rateLimitResetCredits": null})).unwrap().free_resets, None);
        assert_eq!(to_reading(&account, &json!({})).unwrap().free_resets, None);
    }

    #[test]
    fn api_key_mode_has_no_limits() {
        let account = json!({"account": {"type": "apiKey"}});
        assert!(to_reading(&account, &json!({})).is_none());
    }
}
