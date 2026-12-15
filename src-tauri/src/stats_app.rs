//! The Stats window's side of the app: the engine started with the app, a
//! scan of the logs every minute, and the window's two commands. Sample-data
//! mode shows made-up stats and reads no log; a test run reads only the logs
//! inside its own test folder.

use crate::stats::engine::{self, Engine};
use crate::stats::view::{Measure, Query, Range, View};
use crate::{config_dir, hook_targets, show_window, test_config_dir, AppState};
use crate::stats::limits::{Observation, Window};
use chrono::{DateTime, Local, NaiveDate, Utc};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager};

const SCAN_EVERY: Duration = Duration::from_secs(60);
/// At most one model title this often.
const NAME_EVERY: Duration = Duration::from_secs(120);
/// A title call that takes longer is stopped.
const NAME_TIMEOUT: Duration = Duration::from_secs(60);
const AGAIN_SOON: Duration = Duration::from_secs(1);

pub struct StatsApp {
    engine: Engine,
    /// Why the other computers' stats don't arrive right now (from the sync).
    sync_note: Mutex<Option<String>>,
    /// Other computers' stats came in: the window redraws after the next
    /// scan too, when their shares of the limit are worked out.
    redraw_after_scan: std::sync::atomic::AtomicBool,
    /// The account the window shows (the card last clicked).
    target: Mutex<Option<String>>,
    sample: bool,
}

/// Open the store and start scanning. Called once from setup.
pub fn start(app: &AppHandle) {
    let state = app.state::<AppState>();
    let cfg = state.config.lock().unwrap().clone();
    let path = config_dir(app).map(|d| d.join("stats.json")).unwrap_or_default();
    // Sample data without a test folder: never read the real logs.
    let sample = cfg.demo && test_config_dir().is_none();
    let engine = if sample { Engine::sample(path, &cfg.device_id, Utc::now()) } else { Engine::open(path) };
    app.manage(StatsApp { engine, sync_note: Mutex::new(None), redraw_after_scan: Default::default(), target: Mutex::new(None), sample });
    if sample {
        return;
    }
    // The sync sends this computer's stats with its numbers.
    let h = app.clone();
    let source: crate::providers::relay::StatsSource = std::sync::Arc::new(move |cfg: &crate::config::Config, tag: &[u8; 32]| outgoing(&h, cfg, tag));
    let h = app.clone();
    tauri::async_runtime::spawn(async move {
        h.state::<AppState>().relay.lock().await.stats_source = Some(source);
    });
    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_secs(90)).await;
        loop {
            let h = handle.clone();
            let named = tauri::async_runtime::spawn_blocking(move || name_one(&h)).await.unwrap_or(false);
            if named {
                let _ = handle.emit("stats-changed", ());
            }
            tokio::time::sleep(NAME_EVERY).await;
        }
    });
    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_secs(3)).await;
        loop {
            let h = handle.clone();
            let first = h.state::<StatsApp>().engine.scanned_at.lock().unwrap().is_none();
            let counted = tauri::async_runtime::spawn_blocking(move || scan_once(&h)).await.unwrap_or(0);
            let shares = handle.state::<StatsApp>().redraw_after_scan.swap(false, std::sync::atomic::Ordering::Relaxed);
            if counted > 0 || first || shares {
                let _ = handle.emit("stats-changed", ());
            }
            // A pass reads a few MB at most: while it still finds replies (a
            // first read of long logs), go on at once instead of waiting.
            tokio::time::sleep(if counted > 0 { AGAIN_SOON } else { SCAN_EVERY }).await;
        }
    });
}

fn scan_once(app: &AppHandle) -> usize {
    let state = app.state::<AppState>();
    let cfg = state.config.lock().unwrap().clone();
    // The Codex login in use on this computer (Codex has one at a time).
    let codex_account = state
        .snapshot
        .lock()
        .unwrap()
        .accounts
        .iter()
        .find(|a| a.provider == "codex" && a.source.as_deref() == Some("codex-app-server"))
        .map(|a| a.id.clone());
    let (home, claude_dirs, codex_home) = hook_targets(&cfg);
    let src = engine::sources(&home, &claude_dirs, &codex_home, codex_account);
    app.state::<StatsApp>().engine.scan(&src, &cfg.device_id, Utc::now(), true)
}

/// Name one untitled session with a small model, if the setting is on
/// (`stats::namer`). Returns whether a title came. Never in a test run or
/// while paused, and the dev app only while TKN View isn't running (both
/// would name the same sessions).
fn name_one(app: &AppHandle) -> bool {
    let cfg = app.state::<AppState>().config.lock().unwrap().clone();
    if !cfg.model_titles || cfg.paused || cfg.demo || test_config_dir().is_some() {
        return false;
    }
    if crate::flavor::DEV && crate::control::held(&crate::control::main_active_path()) {
        return false;
    }
    let sa = app.state::<StatsApp>();
    if sa.engine.scanned_at.lock().unwrap().is_none() {
        return false;
    }
    let now = Utc::now();
    let Some(c) = sa.engine.to_name(&cfg.device_id, now).into_iter().next() else { return false };
    let (home, claude_dirs, _) = hook_targets(&cfg);
    let Some((dir, log)) = session_log(&claude_dirs, &c.session) else {
        sa.engine.named(&c.session, None, now); // its log is gone: don't look again
        return false;
    };
    let prompts = crate::stats::namer::first_prompts(&log);
    if prompts.is_empty() {
        sa.engine.named(&c.session, None, now);
        return false;
    }
    // Marked as tried before the call: a crash or hang never repeats it.
    sa.engine.named(&c.session, None, now);
    let default_dir = crate::hooks::default_claude_dir(&home);
    let started = std::time::Instant::now();
    let (status, title) = match ask_claude(&crate::stats::namer::request(&prompts), (dir != default_dir).then_some(&dir)) {
        Ok(out) => match crate::stats::namer::title_from(&out) {
            Some(t) => ("ok", Some(t)),
            None => ("no-title", None),
        },
        Err(e) => (e, None),
    };
    crate::reqlog::record(&c.account, "session-title", serde_json::json!({ "status": status, "ms": started.elapsed().as_millis() as u64 }));
    let got = title.is_some();
    if got {
        sa.engine.named(&c.session, title, Utc::now());
    }
    got
}

/// A Claude session's log (its first 2 MB) and the config folder it is in.
fn session_log(claude_dirs: &[std::path::PathBuf], session: &str) -> Option<(std::path::PathBuf, String)> {
    use std::io::Read;
    if session.is_empty() || !session.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return None;
    }
    for dir in claude_dirs {
        let Ok(projects) = std::fs::read_dir(dir.join("projects")) else { continue };
        for p in projects.flatten() {
            let f = p.path().join(format!("{session}.jsonl"));
            if let Ok(file) = std::fs::File::open(&f) {
                let mut buf = Vec::new();
                file.take(2 * 1024 * 1024).read_to_end(&mut buf).ok()?;
                return Some((dir.clone(), String::from_utf8_lossy(&buf).into_owned()));
            }
        }
    }
    None
}

/// Where Claude Code's own program is (a menu bar app gets no shell PATH).
fn claude_bin() -> std::path::PathBuf {
    let home = crate::hooks::home();
    let candidates: Vec<std::path::PathBuf> = if cfg!(target_os = "windows") {
        vec![home.join(".local").join("bin").join("claude.exe")]
    } else {
        vec![home.join(".local").join("bin").join("claude"), "/opt/homebrew/bin/claude".into(), "/usr/local/bin/claude".into()]
    };
    candidates.into_iter().find(|p| p.is_file()).unwrap_or_else(|| if cfg!(target_os = "windows") { "claude.exe".into() } else { "claude".into() })
}

/// `claude -p` with a small model, no tools, no MCP servers, no hooks and
/// no saved session; the request on stdin. Its stdout, or why it failed.
fn ask_claude(request: &str, config_dir: Option<&std::path::PathBuf>) -> Result<String, &'static str> {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let mut cmd = Command::new(claude_bin());
    cmd.args(["-p", "--model", "haiku", "--no-session-persistence", "--output-format", "json", "--tools", "", "--strict-mcp-config"])
        .args(["--settings", r#"{"disableAllHooks":true}"#, "--system-prompt", crate::stats::namer::SYSTEM])
        .current_dir(std::env::temp_dir())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    if let Some(d) = config_dir {
        cmd.env("CLAUDE_CONFIG_DIR", d);
    }
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = cmd.spawn().map_err(|_| "cant-start")?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(request.as_bytes());
    }
    let mut stdout = child.stdout.take().ok_or("no-output")?;
    let reader = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = std::io::Read::read_to_string(&mut stdout, &mut s);
        s
    });
    let started = std::time::Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if started.elapsed() > NAME_TIMEOUT => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("timeout");
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(200)),
            Err(_) => return Err("wait-failed"),
        }
    }
    reader.join().map_err(|_| "no-output")
}

/// This computer's stats for the others: its replies of the accounts it
/// shares (`stats::sync`).
fn outgoing(app: &AppHandle, cfg: &crate::config::Config, tag: &[u8; 32]) -> Option<serde_json::Value> {
    let sa = app.try_state::<StatsApp>()?;
    sa.engine.scanned_at.lock().unwrap().as_ref()?; // not before the first scan
    let shared: std::collections::BTreeSet<String> = cfg.accounts.iter().filter(|a| a.share && !a.hidden).map(|a| a.id.clone()).collect();
    let name = crate::config::clean_device_name(&cfg.device_name);
    let name = if crate::config::has_email(&name) { String::new() } else { name };
    let m = sa.engine.outgoing(&crate::stats::sync::Out {
        me: &cfg.device_id,
        name: &name,
        shared: &shared,
        tag_key: tag,
        hide: cfg.hide_project_names,
        titles: cfg.share_session_titles,
        now: Utc::now(),
    });
    serde_json::to_value(m).ok()
}

/// The other computers' stats messages, from the last sync; `note` says why
/// they couldn't come (or None).
pub fn receive(app: &AppHandle, messages: Vec<serde_json::Value>, tag_key: Option<[u8; 32]>, note: Option<String>, me: &str) {
    let Some(sa) = app.try_state::<StatsApp>() else { return };
    let note_changed = std::mem::replace(&mut *sa.sync_note.lock().unwrap(), note.clone()) != note;
    let incoming: Vec<engine::Incoming> = messages
        .into_iter()
        .filter_map(|v| serde_json::from_value(v).ok())
        .map(|message| engine::Incoming { message, tag_key })
        .collect();
    let received = !incoming.is_empty() && sa.engine.receive(incoming, me, Utc::now());
    if received {
        sa.redraw_after_scan.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    if received || note_changed {
        let _ = app.emit("stats-changed", ());
    }
}

/// Show the Stats window for one account (a click on its card).
#[tauri::command]
pub async fn open_stats(app: AppHandle, account: String) {
    *app.state::<StatsApp>().target.lock().unwrap() = Some(account.clone());
    show_window(&app, "stats", "stats.html", &format!("{} stats", crate::flavor::NAME));
    let _ = app.emit("stats-target", account);
}

#[derive(serde::Serialize)]
pub struct AccountInfo {
    id: String,
    label: String,
    provider: String,
}

#[derive(serde::Serialize)]
pub struct StatsReply {
    account: Option<AccountInfo>,
    view: Option<View>,
    /// None until the first scan of the logs has finished.
    scanned_at: Option<DateTime<Utc>>,
    problem: Option<String>,
    /// Why the other computers' stats don't arrive right now.
    sync_note: Option<String>,
    /// Signs that a change on the provider's side may be spoiling the numbers.
    notices: Vec<String>,
    sample: bool,
}

/// Local start of a date ("2026-12-13"), as a time.
fn local_day(date: &str) -> Result<DateTime<Utc>, String> {
    let d = NaiveDate::parse_from_str(date, "%Y-%m-%d").map_err(|_| format!("Not a date: {date}"))?;
    d.and_hms_opt(0, 0, 0)
        .and_then(|m| m.and_local_timezone(Local).earliest())
        .map(|m| m.with_timezone(&Utc))
        .ok_or_else(|| format!("Not a date: {date}"))
}

/// The range the window asked for; custom dates are local days, both included.
fn parse_range(range: &str, from: Option<&str>, to: Option<&str>) -> Result<Range, String> {
    if range == "custom" {
        let (Some(from), Some(to)) = (from, to) else { return Err("Choose both dates".into()) };
        let (a, b) = (local_day(from)?, local_day(to)? + chrono::Duration::days(1));
        if b <= a {
            return Err("The end date is before the start date".into());
        }
        return Ok(Range::Custom(a, b));
    }
    Range::parse(range).ok_or_else(|| "Unknown range".into())
}

/// Keep every reading the app has (each source's newest, of every account)
/// for the share of the limit. Called after each check.
pub fn record(app: &AppHandle, store: &crate::providers::Store) {
    let Some(sa) = app.try_state::<StatsApp>() else { return };
    let mut out = vec![];
    // (Plus the readings the status line hook kept while this app wasn't
    // running; with sample data, as the cards, none of this computer's.)
    let demo = app.state::<AppState>().config.lock().unwrap().demo;
    let kept = if demo { vec![] } else { crate::providers::push_files::history(crate::stats::sync::DAYS) };
    for r in store.all().into_iter().chain(kept.iter()) {
        for (window, used) in [(Window::Session, &r.session), (Window::Weekly, &r.weekly)] {
            let Some(u) = used else { continue };
            out.push(Observation {
                provider: r.provider.clone(),
                account: r.account_id(),
                window,
                used_percent: u.used_percent,
                resets_at: u.resets_at,
                at: r.observed_at,
                // Another computer's: marked, so it's never sent on as this
                // computer's own (`sync::REMOTE`).
                source: if r.remote.is_some() { format!("{}{}", r.source, crate::stats::sync::REMOTE) } else { r.source.clone() },
                session: String::new(),
                plan: r.plan.clone(),
            });
        }
    }
    sa.engine.record(out);
}

#[tauri::command]
pub fn get_stats(
    app: AppHandle,
    range: String,
    from: Option<String>,
    to: Option<String>,
    back: Option<usize>,
    measure: Option<String>,
) -> Result<StatsReply, String> {
    let range = parse_range(&range, from.as_deref(), to.as_deref())?;
    let sa = app.state::<StatsApp>();
    let state = app.state::<AppState>();
    let cfg = state.config.lock().unwrap().clone();
    let target = sa.target.lock().unwrap().clone();
    let card = target.and_then(|id| state.snapshot.lock().unwrap().accounts.iter().find(|a| a.id == id).cloned());
    let scanned_at = *sa.engine.scanned_at.lock().unwrap();
    let problem = sa.engine.problem.lock().unwrap().clone();
    let Some(card) = card else {
        return Ok(StatsReply { account: None, view: None, scanned_at, problem, sync_note: None, notices: vec![], sample: sa.sample });
    };
    // The names the other computers gave themselves, then this one's own.
    let mut names: HashMap<String, String> = sa.engine.computer_names().into_iter().collect();
    if !cfg.device_name.trim().is_empty() {
        names.insert(cfg.device_id.clone(), cfg.device_name.trim().to_string());
    }
    if sa.sample {
        names.insert(crate::stats::demo::OTHER_COMPUTER.into(), "Work MacBook".into());
    }
    let now = Utc::now();
    let q = Query {
        provider: &card.provider,
        account: &card.id,
        range,
        back: back.unwrap_or(0),
        measure: Measure::parse(measure.as_deref().unwrap_or("percent")),
        now,
        session_resets: card.session.as_ref().and_then(|w| w.resets_at),
        weekly_resets: card.weekly.as_ref().and_then(|w| w.resets_at),
        offset: *Local::now().offset(),
        me: &cfg.device_id,
        computer_names: &names,
    };
    let view = sa.engine.view(&q);
    let sync_note = sa.sync_note.lock().unwrap().clone();
    // (Sample numbers have nothing to flag.)
    let notices = if sa.sample { vec![] } else { sa.engine.notices(&card.provider, &card.id, &cfg.device_id, now) };
    Ok(StatsReply {
        account: Some(AccountInfo { id: card.id.clone(), label: card.label.clone(), provider: card.provider.clone() }),
        view: Some(view),
        scanned_at,
        problem,
        sync_note,
        notices,
        sample: sa.sample,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_dates_are_whole_local_days() {
        let Range::Custom(a, b) = parse_range("custom", Some("2026-12-01"), Some("2026-12-01")).unwrap() else { panic!() };
        assert!(b - a >= chrono::Duration::hours(23) && b - a <= chrono::Duration::hours(25)); // one day (DST aside)
        assert!(parse_range("custom", Some("2026-12-02"), Some("2026-12-01")).is_err());
        assert!(parse_range("custom", Some("12/01/2026"), Some("2026-12-01")).is_err());
        assert!(parse_range("custom", None, Some("2026-12-01")).is_err());
        assert_eq!(parse_range("90d", None, None), Ok(Range::Days(90)));
    }
}
