//! The Claude Code status line and the Codex `notify` hook, built into the
//! app (no Python): Claude Code / Codex run this same program as
//! `tknview hook statusline` / `tknview hook codex-notify`, and the
//! Settings "Connect" buttons add or remove those hooks in their configs.
//! Port of `tools/push/tknview_push.py` (kept as a fallback); same reading
//! files, so both can coexist and Connect upgrades a Python install.
//!
//! What the hook reads: the rate limits Claude Code hands its status line,
//! and the signed-in account's e-mail (`oauthAccount.emailAddress`) from that
//! config folder's `.claude.json` (nothing else is kept from that file).
//! Never tokens, never the conversation text Codex passes to `notify`.
//! Nothing goes over the network.
//!
//! Editing other apps' config files: only folders the app
//! knows, one edit at a time, a backup of the exact bytes edited, a re-check
//! that the file didn't change meanwhile, the original permissions kept,
//! files it can't parse refused, Codex's TOML edited losslessly, ownership
//! decided by the exact hook command (never a substring), and Undo puts the
//! user's own status line back exactly.

use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const CHAIN_TIMEOUT: Duration = Duration::from_secs(2);
/// Set for a chained status line, so a chain that leads back to a TKN View
/// hook (e.g. the Python fallback chaining this one) never loops.
const CHAIN_GUARD: &str = "TKN_HOOK_CHAINED";
const GREEN_ABOVE: f64 = 50.0;
const RED_BELOW: f64 = 20.0;

/// One Connect / Undo at a time.
static EDIT_LOCK: Mutex<()> = Mutex::new(());

// ------------------------------------------------------------------ paths

/// Home folder. Tests (`TKN_CONFIG_DIR`, see lib.rs) get a fake one inside
/// their throwaway folder, so no real Claude / Codex config is ever touched.
pub fn home() -> PathBuf {
    match test_dir() {
        Some(d) => d.join("home"),
        None => dirs::home_dir().unwrap_or_default(),
    }
}

fn test_dir() -> Option<PathBuf> {
    std::env::var_os("TKN_CONFIG_DIR").filter(|v| !v.is_empty()).map(PathBuf::from)
}

fn state_dir(home: &Path) -> PathBuf {
    home.join(".tknview")
}

/// The default Claude Code config folder.
pub fn default_claude_dir(home: &Path) -> PathBuf {
    home.join(".claude")
}

/// `.claude.json` of a config folder. Claude Code keeps it inside the folder
/// when `CLAUDE_CONFIG_DIR` is set (even if that is the default path), else
/// in the home folder (same rule as the Python script).
pub fn claude_state_file(home: &Path, dir: &Path, from_env: bool) -> PathBuf {
    if from_env || dir != default_claude_dir(home) {
        dir.join(".claude.json")
    } else {
        home.join(".claude.json")
    }
}

pub fn codex_home(home: &Path) -> PathBuf {
    match std::env::var_os("CODEX_HOME").filter(|v| !v.is_empty()) {
        Some(d) if test_dir().is_none() => PathBuf::from(d),
        _ => home.join(".codex"),
    }
}

// ------------------------------------------------------------ small helpers

fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

fn log(home: &Path, msg: &str) {
    let dir = state_dir(home);
    let _ = std::fs::create_dir_all(&dir);
    let file = dir.join("push.log");
    if std::fs::metadata(&file).map(|m| m.len() > 200_000).unwrap_or(false) {
        let _ = std::fs::rename(&file, dir.join("push.log.1"));
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(file) {
        let _ = writeln!(f, "{} {msg}", chrono::Local::now().format("%Y-%m-%dT%H:%M:%S"));
    }
}

/// A new file next to `path` that didn't exist before (never overwrites).
fn create_new_beside(path: &Path, suffix: &str) -> Result<(PathBuf, std::fs::File), String> {
    let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    for n in 0..100 {
        let candidate = path.with_file_name(if n == 0 { format!("{name}{suffix}") } else { format!("{name}{suffix}-{n}") });
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&candidate) {
            Ok(f) => return Ok((candidate, f)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("{}: {e}", candidate.display())),
        }
    }
    Err(format!("no free name next to {}", path.display()))
}

/// Give `target` the permissions of `like` (e.g. a 0600 settings file stays 0600).
fn copy_permissions(like: &Path, target: &Path) {
    if let Ok(m) = std::fs::metadata(like) {
        let _ = std::fs::set_permissions(target, m.permissions());
    }
}

#[cfg(unix)]
fn private(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
}
#[cfg(not(unix))]
fn private(_: &Path) {}

/// Replace a file atomically: write a new temp file beside it (with the
/// original's permissions), then rename it over the original.
fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let (tmp, mut f) = create_new_beside(path, &format!(".tmp{}", std::process::id()))?;
    let written = f.write_all(bytes).and_then(|_| f.sync_all());
    drop(f);
    if let Err(e) = written {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.to_string());
    }
    copy_permissions(path, &tmp);
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        e.to_string()
    })
}

fn write_json(path: &Path, v: &Value) -> Result<(), String> {
    write_atomic(path, (serde_json::to_string_pretty(v).unwrap() + "\n").as_bytes())
}

/// The file's bytes, or None when it doesn't exist.
fn read_bytes(path: &Path) -> Result<Option<Vec<u8>>, String> {
    match std::fs::read(path) {
        Ok(b) => Ok(Some(b)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// Missing file -> Ok(None). Present but not JSON -> Err (never overwrite it).
fn parse_json(path: &Path, bytes: Option<&[u8]>) -> Result<Option<Value>, String> {
    let Some(b) = bytes else { return Ok(None) };
    let text = std::str::from_utf8(b).map_err(|_| format!("{} is not UTF-8; not touched", path.display()))?;
    if text.trim().is_empty() {
        return Ok(None);
    }
    serde_json::from_str(text).map(Some).map_err(|e| format!("{} is not valid JSON ({e}); not touched", path.display()))
}

fn read_json(path: &Path) -> Result<Option<Value>, String> {
    parse_json(path, read_bytes(path)?.as_deref())
}

/// Write `new` over `path`, which held `original` when the edit was
/// computed: back up exactly those bytes (never over an older backup), check
/// the file still holds them (Claude Code may have saved meanwhile), then
/// replace it. Returns the backup's file name.
fn commit(path: &Path, original: Option<&[u8]>, new: &[u8]) -> Result<Option<String>, String> {
    let saved = match original {
        Some(bytes) => {
            let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
            let (bak, mut f) = create_new_beside(path, &format!(".bak-{stamp}"))?;
            f.write_all(bytes).and_then(|_| f.sync_all()).map_err(|e| e.to_string())?;
            drop(f);
            copy_permissions(path, &bak);
            Some(bak.file_name().unwrap_or_default().to_string_lossy().to_string())
        }
        None => None,
    };
    if read_bytes(path)?.as_deref() != original {
        return Err(format!("{} changed while connecting; nothing written. Try again.", path.display()));
    }
    write_atomic(path, new)?;
    Ok(saved)
}

fn account_key(email: &str) -> String {
    Sha256::digest(email.to_lowercase().as_bytes()).iter().take(6).map(|b| format!("{b:02x}")).collect()
}

/// Unix seconds from a number, a numeric string or an RFC 3339 time.
fn to_unix(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => n.as_f64().map(|f| f as i64),
        Value::String(s) if s.trim().chars().all(|c| c.is_ascii_digit()) && !s.trim().is_empty() => s.trim().parse().ok(),
        Value::String(s) => chrono::DateTime::parse_from_rfc3339(s).ok().map(|d| d.timestamp()),
        _ => None,
    }
}

fn window(w: &Value) -> Option<Value> {
    let used = w.get("used_percentage").or_else(|| w.get("used_percent"))?;
    let used = used.as_f64().or_else(|| used.as_str()?.parse().ok())?;
    Some(json!({ "used_percent": used, "resets_at": to_unix(&w["resets_at"]) }))
}

// ------------------------------------------------------------ the hooks

/// `tknview hook ...`: run a hook and return its exit code; None when the
/// program wasn't started as a hook (then the app starts normally).
pub fn run_from_args() -> Option<i32> {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) != Some("hook") {
        return None;
    }
    let home = home();
    Some(match args.get(2).map(String::as_str) {
        Some("statusline") => {
            let mut raw = String::new();
            let _ = std::io::stdin().read_to_string(&mut raw);
            let env_dir = std::env::var_os("CLAUDE_CONFIG_DIR").filter(|v| !v.is_empty() && test_dir().is_none());
            let from_env = env_dir.is_some();
            let claude_dir = env_dir.map(PathBuf::from).unwrap_or_else(|| default_claude_dir(&home));
            let color = std::env::var_os("NO_COLOR").is_none();
            let out = statusline(&home, &claude_dir, from_env, &raw, color);
            let mut stdout = std::io::stdout();
            let _ = writeln!(stdout, "{out}");
            let _ = stdout.flush();
            0 // never break Claude Code's status line
        }
        Some("codex-notify") => {
            // The JSON Codex passes holds conversation text: deliberately ignored.
            let hint = json!({ "codex_home": codex_home(&home).to_string_lossy(), "at": now() });
            if let Err(e) = write_json(&state_dir(&home).join("codex-hint.json"), &hint) {
                log(&home, &format!("codex hint failed: {e}"));
            }
            0
        }
        _ => {
            eprintln!("usage: tknview hook statusline | codex-notify");
            2
        }
    })
}

/// Save the reading Claude Code handed us, then return the status line text:
/// the user's own (chained) status line if they had one, else ours.
pub fn statusline(home: &Path, claude_dir: &Path, from_env: bool, raw: &str, color: bool) -> String {
    let data: Value = serde_json::from_str(raw).unwrap_or(Value::Null);
    if let Err(e) = record(home, claude_dir, from_env, &data) {
        log(home, &format!("claude record failed: {e}"));
    }
    if let Some(out) = run_chained(home, claude_dir, raw) {
        return out;
    }
    let rl = &data["rate_limits"];
    let session = window(&rl["five_hour"]);
    let weekly = window(&rl["seven_day"]);
    let mut parts: Vec<String> = vec![];
    if let Some(m) = data["model"]["display_name"].as_str().filter(|s| !s.is_empty()) {
        parts.push(m.to_string());
    }
    let cwd = data["workspace"]["current_dir"].as_str().or(data["cwd"].as_str()).unwrap_or("");
    if let Some(name) = Path::new(cwd).file_name() {
        parts.push(name.to_string_lossy().to_string());
    }
    if session.is_none() && weekly.is_none() {
        if let Some(today) = spend_today(home, claude_dir, from_env) {
            parts.push(format!("${today:.2} today"));
            return parts.join(" | ");
        }
    }
    parts.push(format!("S {}", fmt_left(session.as_ref(), false, color)));
    parts.push(format!("W {}", fmt_left(weekly.as_ref(), true, color)));
    parts.join(" | ")
}

/// Only `oauthAccount.emailAddress` is kept from `.claude.json` (the file
/// can hold other credentials; everything else is dropped while parsing).
#[derive(serde::Deserialize)]
struct ClaudeState {
    #[serde(rename = "oauthAccount")]
    oauth_account: Option<OAuthAccount>,
}
#[derive(serde::Deserialize)]
struct OAuthAccount {
    #[serde(rename = "emailAddress")]
    email_address: Option<String>,
}

fn record(home: &Path, claude_dir: &Path, from_env: bool, data: &Value) -> Result<(), String> {
    let rl = &data["rate_limits"];
    let (session, weekly) = (window(&rl["five_hour"]), window(&rl["seven_day"]));
    if session.is_none() && weekly.is_none() {
        // No plan limits in this update: before the first reply, or an
        // account that pays per use (API key, Console login).
        return record_spend(home, claude_dir, from_env, data);
    }
    let file = claude_state_file(home, claude_dir, from_env);
    let Some(bytes) = read_bytes(&file)? else { return Ok(()) };
    let state: ClaudeState = serde_json::from_slice(&bytes).map_err(|e| format!("{}: {e}", file.display()))?;
    let Some(email) = state.oauth_account.and_then(|a| a.email_address).filter(|s| !s.is_empty()) else {
        return Ok(());
    };
    let key = account_key(&email);
    // Each terminal's own last numbers, so an idle one's old figures don't
    // replace newer ones and a limit raised mid-window is recognised.
    let terminals = state_dir(home).join("terminals").join(format!("claude-{key}.json"));
    let mut state: Value = read_bytes(&terminals)?.and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or(Value::Null);
    let at = now();
    let Some((session, weekly)) = settle(&mut state, data["session_id"].as_str(), session, weekly, at) else {
        let _ = write_json(&terminals, &state);
        return Ok(()); // only old figures: nothing new to say
    };
    write_json(&terminals, &state)?;
    let reading = json!({
        "v": 2,
        "provider": "claude",
        "account": email, // local only; the app sends an opaque id to other computers
        "config_dir": claude_dir.to_string_lossy(),
        "source": "statusline",
        "observed_at": at,
        "session": session,
        "weekly": weekly,
    });
    write_json(&state_dir(home).join("latest").join(format!("claude-{key}.json")), &reading)?;
    append_history(&state_dir(home).join("history").join(format!("claude-{key}.jsonl")), &reading);
    Ok(())
}

/// A terminal's numbers this far apart in reset time are the same window
/// (`providers::SAME_WINDOW`).
const SAME_WINDOW_SECS: i64 = 600;
/// Terminals not heard from for this long are forgotten (a week and a bit).
const TERMINAL_DAYS: i64 = 8;

/// Settle one status-line update against the account's numbers so far
/// (`state`: the current value of each window, and each terminal's own
/// last numbers by a hash of its session id). Every open Claude Code
/// terminal redraws its status line with the last limits *it* received, so
/// an idle one keeps sending old figures; numbers that moved since that
/// terminal's last update are new. Per window:
/// - a later window (reset time) replaces the current one; an earlier one is old;
/// - in the same window, more used is newer (usage only goes up), except
///   that after a raise only a terminal whose numbers moved can say so
///   (the others still have their figures from before it);
/// - less used is old, unless that terminal's numbers moved and it is
///   `providers::RAISE_POINTS` or more below: the limit grew (an admin's
///   grant, a plan change), marked with `raised_at`.
/// Returns the account's numbers to save, or None when this update had
/// only old figures.
pub fn settle(state: &mut Value, session_id: Option<&str>, session: Option<Value>, weekly: Option<Value>, now: i64) -> Option<(Option<Value>, Option<Value>)> {
    if !state.is_object() {
        *state = json!({});
    }
    if !state["current"].is_object() {
        state["current"] = json!({});
    }
    if !state["terminals"].is_object() {
        state["terminals"] = json!({});
    }
    let id = session_id.filter(|s| !s.is_empty()).map(|s| Sha256::digest(s.as_bytes()).iter().take(8).map(|b| format!("{b:02x}")).collect::<String>());
    let mut any = false;
    for (name, new) in [("session", session), ("weekly", weekly)] {
        let Some(new) = new else { continue };
        let prev = id.as_ref().map(|i| state["terminals"][i][name].clone()).filter(|v| v.is_object());
        let moved = prev.as_ref().is_some_and(|p| p["used_percent"] != new["used_percent"] || p["resets_at"] != new["resets_at"]);
        let cur = state["current"][name].clone();
        let used = |v: &Value| v["used_percent"].as_f64().unwrap_or(0.0);
        let take = if !cur.is_object() {
            Some(None)
        } else {
            match (new["resets_at"].as_i64(), cur["resets_at"].as_i64()) {
                (Some(n), Some(c)) if n > c + SAME_WINDOW_SECS => Some(None),
                (Some(n), Some(c)) if n < c - SAME_WINDOW_SECS => None,
                (Some(_), None) => Some(None),
                (None, Some(_)) => None,
                _ => {
                    let raised = cur["raised_at"].as_i64();
                    if used(&new) > used(&cur) {
                        (raised.is_none() || moved).then_some(raised)
                    } else if used(&new) == used(&cur) {
                        Some(raised)
                    } else if moved && used(&cur) - used(&new) >= crate::providers::RAISE_POINTS {
                        Some(Some(now))
                    } else {
                        None
                    }
                }
            }
        };
        if let Some(i) = &id {
            if !state["terminals"][i].is_object() {
                state["terminals"][i] = json!({});
            }
            state["terminals"][i][name] = new.clone();
            state["terminals"][i]["at"] = json!(now);
        }
        if let Some(raised) = take {
            let mut v = new;
            if let Some(r) = raised {
                v["raised_at"] = json!(r);
            }
            state["current"][name] = v;
            any = true;
        }
    }
    if let Some(t) = state["terminals"].as_object_mut() {
        t.retain(|_, v| v["at"].as_i64().unwrap_or(0) >= now - TERMINAL_DAYS * 86400);
    }
    let pick = |name: &str| Some(state["current"][name].clone()).filter(|v| v.is_object());
    any.then(|| (pick("session"), pick("weekly")))
}

/// The sign-in a pay-per-use Claude Code runs under: its Console login's
/// e-mail if it has one, otherwise its config folder (an API key has no
/// name, and the key itself is never read). Shared with the app
/// (`providers::push_files::read_spend`).
pub fn spend_identity(email: Option<&str>, claude_dir: &Path) -> String {
    match email.filter(|e| !e.is_empty()) {
        Some(e) => e.to_string(),
        None => claude_dir.to_string_lossy().to_string(),
    }
}

/// Session files older than this are removed when a new session starts.
const SPEND_KEEP_DAYS: u64 = 400;

/// Money spent per day, for accounts without plan limits. Claude Code
/// reports each session's cost so far (`cost.total_cost_usd`, at list
/// price); each session keeps one small file with its last total and what
/// it added per local day, so two sessions never write the same file.
/// Skipped for a login that has plan limits (its readings are in
/// `latest/`): its first status line before any limit arrives is not
/// pay-per-use.
fn record_spend(home: &Path, claude_dir: &Path, from_env: bool, data: &Value) -> Result<(), String> {
    let Some(cost) = data["cost"]["total_cost_usd"].as_f64().filter(|c| c.is_finite() && *c > 0.0) else { return Ok(()) };
    let Some(session) = data["session_id"].as_str().filter(|s| !s.is_empty() && s.len() <= 100 && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')) else {
        return Ok(());
    };
    let file = claude_state_file(home, claude_dir, from_env);
    let email = match read_bytes(&file)? {
        Some(bytes) => serde_json::from_slice::<ClaudeState>(&bytes)
            .ok()
            .and_then(|s| s.oauth_account)
            .and_then(|a| a.email_address)
            .filter(|e| !e.is_empty()),
        None => None,
    };
    if let Some(e) = &email {
        if state_dir(home).join("latest").join(format!("claude-{}.json", account_key(e))).exists() {
            return Ok(()); // a plan account: its numbers are the limits
        }
    }
    let identity = spend_identity(email.as_deref(), claude_dir);
    let dir = state_dir(home).join("spend").join(format!("claude-{}", account_key(&identity)));
    let path = dir.join(format!("{session}.json"));
    let old = read_json(&path).ok().flatten();
    if old.is_none() {
        prune_spend(&dir);
    }
    let last = old.as_ref().and_then(|o| o["cost"].as_f64()).unwrap_or(0.0);
    // A lower total means Claude Code counted again from zero (a resumed
    // session): all of it is new.
    let added = if cost >= last { cost - last } else { cost };
    if added <= 0.0 && old.is_some() {
        return Ok(());
    }
    let mut days = old.as_ref().map(|o| o["days"].clone()).filter(Value::is_object).unwrap_or_else(|| json!({}));
    let today = chrono::Local::now().format("%Y-%m-%d").to_string();
    let before = days[&today].as_f64().unwrap_or(0.0);
    days[&today] = json!(before + added);
    let v = json!({
        "v": 1,
        "provider": "claude-api",
        "account": identity, // local only, like `latest/`
        "config_dir": claude_dir.to_string_lossy(),
        "cost": cost,
        "days": days,
        "updated_at": now(),
    });
    write_json(&path, &v)
}

fn prune_spend(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let keep = Duration::from_secs(SPEND_KEEP_DAYS * 86400);
    for e in entries.flatten() {
        let old = e.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|age| age > keep);
        if old {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// Today's spend for the status line of a pay-per-use account.
fn spend_today(home: &Path, claude_dir: &Path, from_env: bool) -> Option<f64> {
    let bytes = read_bytes(&claude_state_file(home, claude_dir, from_env)).ok().flatten();
    let email = bytes
        .and_then(|b| serde_json::from_slice::<ClaudeState>(&b).ok())
        .and_then(|s| s.oauth_account)
        .and_then(|a| a.email_address)
        .filter(|e| !e.is_empty());
    let identity = spend_identity(email.as_deref(), claude_dir);
    let dir = state_dir(home).join("spend").join(format!("claude-{}", account_key(&identity)));
    let today = chrono::Local::now().format("%Y-%m-%d").to_string();
    let mut total = None;
    for e in std::fs::read_dir(dir).ok()?.flatten() {
        if let Ok(Some(v)) = read_json(&e.path()) {
            if let Some(x) = v["days"][&today].as_f64() {
                *total.get_or_insert(0.0) += x;
            }
        }
    }
    total
}

/// Readings kept while the app may not be running, so its share of the
/// limit has no gap (`providers::push_files::history`). A line is added
/// when the numbers change, or every `HISTORY_EVERY` seconds when they
/// don't (a stretch with no rise is worth knowing too). Best effort.
pub const HISTORY_EVERY: i64 = 300;
/// Over this size the older half of the file goes.
pub const HISTORY_MAX_BYTES: u64 = 256 * 1024;

pub(crate) fn append_history(path: &Path, reading: &Value) {
    let line = json!({ "at": reading["observed_at"], "session": reading["session"], "weekly": reading["weekly"] });
    let old = std::fs::read_to_string(path).unwrap_or_default();
    if let Some(last) = old.lines().last().and_then(|l| serde_json::from_str::<Value>(l).ok()) {
        let same = last["session"] == line["session"] && last["weekly"] == line["weekly"];
        let recent = line["at"].as_i64().unwrap_or(0) - last["at"].as_i64().unwrap_or(0) < HISTORY_EVERY;
        if same && recent {
            return;
        }
    }
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if old.len() as u64 > HISTORY_MAX_BYTES {
        let lines: Vec<&str> = old.lines().collect();
        let kept = lines[lines.len() / 2..].join("\n") + "\n" + &line.to_string() + "\n";
        let _ = write_atomic(path, kept.as_bytes());
        return;
    }
    // One write per line, after a newline if a cut-off line ends the file.
    let lead = if old.is_empty() || old.ends_with('\n') { "" } else { "\n" };
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = f.write_all(format!("{lead}{line}\n").as_bytes());
    }
}

/// Previous status line command per config folder; the Python script reads
/// and writes the same file (string values).
fn chain_file(home: &Path) -> PathBuf {
    state_dir(home).join("statusline-chain.json")
}

/// The user's full original `statusLine` value per config folder, so Undo
/// restores it exactly (padding and all). App only.
fn original_file(home: &Path) -> PathBuf {
    state_dir(home).join("statusline-original.json")
}

fn chained_command(home: &Path, claude_dir: &Path) -> Option<String> {
    let chains = read_json(&chain_file(home)).ok().flatten()?;
    chains[claude_dir.to_string_lossy().as_ref()].as_str().map(String::from)
}

/// The shell Claude Code runs status lines with: Git Bash on Windows (Claude
/// Code needs it there), `sh` elsewhere; `cmd` only if no Git Bash is found.
fn shell_command(cmd: &str) -> std::process::Command {
    if cfg!(windows) {
        let bash = std::env::var_os("CLAUDE_CODE_GIT_BASH_PATH")
            .map(PathBuf::from)
            .filter(|p| p.exists())
            .or_else(|| Some(PathBuf::from(r"C:\Program Files\Git\bin\bash.exe")).filter(|p| p.exists()));
        match bash {
            Some(b) => {
                let mut c = std::process::Command::new(b);
                c.arg("-c").arg(cmd);
                c
            }
            None => {
                let mut c = std::process::Command::new("cmd");
                c.arg("/C").arg(cmd);
                c
            }
        }
    } else {
        let mut c = std::process::Command::new("sh");
        c.arg("-c").arg(cmd);
        c
    }
}

fn run_chained(home: &Path, claude_dir: &Path, raw: &str) -> Option<String> {
    if std::env::var_os(CHAIN_GUARD).is_some() {
        return None; // we are the chained one: never chain again
    }
    let cmd = chained_command(home, claude_dir)?;
    if !matches!(claude_kind(&cmd), Kind::Other) {
        return None; // a TKN View hook (ours or the Python one): would loop
    }
    let mut command = shell_command(&cmd);
    command.env(CHAIN_GUARD, "1");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = command
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|e| log(home, &format!("chained status line failed: {e}")))
        .ok()?;
    // Feed stdin and drain stdout on their own threads, so a command that
    // ignores its input or prints a lot can't block us past the deadline.
    let started = Instant::now();
    let mut stdin = child.stdin.take()?;
    let input = raw.to_string();
    std::thread::spawn(move || {
        let _ = stdin.write_all(input.as_bytes());
    });
    let mut stdout = child.stdout.take()?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut out = Vec::new();
        let _ = stdout.read_to_end(&mut out);
        let _ = tx.send(out);
    });
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if started.elapsed() > CHAIN_TIMEOUT => {
                let _ = child.kill();
                log(home, "chained status line timed out");
                return None;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
            Err(_) => return None,
        }
    }
    let left = CHAIN_TIMEOUT.saturating_sub(started.elapsed()).max(Duration::from_millis(200));
    let out = rx.recv_timeout(left).ok()?;
    Some(String::from_utf8_lossy(&out).trim_end_matches(['\r', '\n']).to_string())
}

fn fmt_left(w: Option<&Value>, weekly: bool, color: bool) -> String {
    let Some(w) = w else { return "--".into() };
    let left = (100.0 - w["used_percent"].as_f64().unwrap_or(0.0)).clamp(0.0, 100.0);
    let mut text = format!("{left:.0}%");
    if color {
        let code = if left > GREEN_ABOVE { 32 } else if left < RED_BELOW { 31 } else { 33 };
        text = format!("\x1b[{code}m{text}\x1b[0m");
    }
    if let Some(reset) = w["resets_at"].as_i64() {
        let secs = reset - now();
        if weekly && secs > 24 * 3600 {
            if let Some(t) = chrono::DateTime::from_timestamp(reset, 0) {
                text += &format!(" {}", t.with_timezone(&chrono::Local).format("%a %H:%M"));
            }
        } else if secs > 0 {
            let (h, m) = (secs / 3600, (secs % 3600) / 60);
            text += &if h > 0 { format!(" {h}h{m:02}m") } else { format!(" {m}m") };
        }
    }
    text
}

// ------------------------------------------------------- whose hook is it

/// Who wrote a hook, decided by its exact form (never a substring match:
/// a user's wrapper that merely mentions "tknview" is theirs).
#[derive(Debug, PartialEq)]
enum Kind {
    /// This app's hook, run by the program at this path.
    Ours(PathBuf),
    /// The Python script's hook.
    Python,
    Other,
}

/// Split a command line the simple way the hooks are written: words,
/// "double" or 'single' quoted (no escapes inside).
fn words(cmd: &str) -> Vec<String> {
    let mut out = vec![];
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut started = false;
    for c in cmd.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => cur.push(c),
            None if c == '"' || c == '\'' => {
                quote = Some(c);
                started = true;
            }
            None if c.is_whitespace() => {
                if started {
                    out.push(std::mem::take(&mut cur));
                    started = false;
                }
            }
            None => {
                cur.push(c);
                started = true;
            }
        }
    }
    if started {
        out.push(cur);
    }
    out
}

fn program_name(p: &str) -> String {
    let name = p.rsplit(['/', '\\']).next().unwrap_or(p).to_lowercase();
    name.trim_end_matches(".exe").to_string()
}

fn kind_of(argv: &[String], hook: &str) -> Kind {
    match argv {
        [exe, h, name] if h == "hook" && name == hook && program_name(exe) == "tknview" => Kind::Ours(PathBuf::from(exe)),
        [_, script, name] if name == hook && program_name(script) == "tknview_push.py" => Kind::Python,
        _ => Kind::Other,
    }
}

fn claude_kind(cmd: &str) -> Kind {
    kind_of(&words(cmd), "statusline")
}

// ------------------------------------------------------- connect / undo

/// The program the hooks run: this app.
pub fn hook_exe() -> PathBuf {
    std::env::current_exe().unwrap_or_else(|_| PathBuf::from("tknview"))
}

/// The status line command. The path is double-quoted for the shells
/// Claude Code uses (bash, sh, cmd); a path those quotes can't carry as-is
/// is refused instead of being mangled.
pub fn statusline_command(exe: &Path) -> Result<String, String> {
    let p = exe.display().to_string();
    if p.contains(['"', '$', '`', '\'']) {
        return Err(format!("The app's path can't be used in a status line command: {p}"));
    }
    Ok(format!("\"{p}\" hook statusline"))
}

fn notify_argv(exe: &Path) -> Vec<String> {
    vec![exe.to_string_lossy().to_string(), "hook".into(), "codex-notify".into()]
}

/// One hook's state, for the settings window.
#[derive(Debug, Clone, serde::Serialize, PartialEq)]
pub struct Connection {
    /// "claude" | "codex"
    pub tool: String,
    /// The config folder.
    pub dir: String,
    /// The file Connect changes.
    pub file: String,
    /// "connected" | "outdated" (ours, other program path) | "python" (the
    /// old script) | "missing" | "other" (Codex: another notify program) |
    /// "error" (file unreadable or of an unexpected shape)
    pub state: String,
    /// Why, for "error"; the other program's name for "other" (not its
    /// arguments, which may hold anything).
    pub detail: Option<String>,
    /// Exactly what Connect writes.
    pub preview: String,
    /// Claude: the user's own status line that is (or would be) kept.
    pub keeps: Option<String>,
}

fn claude_settings(dir: &Path) -> PathBuf {
    dir.join("settings.json")
}

fn codex_config(codex: &Path) -> PathBuf {
    codex.join("config.toml")
}

/// The current status line command, or why the file can't be edited.
fn current_statusline(data: &Option<Value>, file: &Path) -> Result<Option<String>, String> {
    let Some(data) = data else { return Ok(None) };
    let obj = data.as_object().ok_or_else(|| format!("{} is not a JSON object; not touched", file.display()))?;
    match obj.get("statusLine") {
        None | Some(Value::Null) => Ok(None),
        Some(v) => match v["command"].as_str() {
            Some(c) if v.is_object() => Ok(Some(c.to_string())),
            _ => Err(format!("{} has a status line TKN View doesn't understand; not touched", file.display())),
        },
    }
}

pub fn claude_status(home: &Path, dir: &Path, exe: &Path) -> Connection {
    let file = claude_settings(dir);
    let mut c = Connection {
        tool: "claude".into(),
        dir: dir.display().to_string(),
        file: file.display().to_string(),
        state: "missing".into(),
        detail: None,
        preview: String::new(),
        keeps: None,
    };
    let want = match statusline_command(exe) {
        Ok(w) => w,
        Err(e) => {
            c.state = "error".into();
            c.detail = Some(e);
            return c;
        }
    };
    c.preview = format!("\"statusLine\": {{ \"type\": \"command\", \"command\": {}, \"padding\": 0 }}", json!(want));
    let current = match read_json(&file).and_then(|d| current_statusline(&d, &file)) {
        Ok(cur) => cur,
        Err(e) => {
            c.state = "error".into();
            c.detail = Some(e);
            return c;
        }
    };
    if let Some(cmd) = current {
        match claude_kind(&cmd) {
            Kind::Ours(p) => c.state = if p == exe { "connected" } else { "outdated" }.into(),
            Kind::Python => c.state = "python".into(),
            Kind::Other => c.keeps = Some(cmd),
        }
    }
    if c.keeps.is_none() && c.state != "missing" {
        c.keeps = chained_command(home, dir);
    }
    c
}

/// Add (or update) TKN View's status line in a Claude config folder. An
/// existing status line of the user's is kept: the hook runs it and shows its
/// output, and Undo puts it back exactly. Returns a message for the user.
pub fn connect_claude(home: &Path, dir: &Path, exe: &Path) -> Result<String, String> {
    let _one = EDIT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let file = claude_settings(dir);
    let want = statusline_command(exe)?;
    let original = read_bytes(&file)?;
    let mut data = parse_json(&file, original.as_deref())?;
    let current = current_statusline(&data, &file)?;
    let mut kept = false;
    match current.as_deref().map(claude_kind) {
        Some(Kind::Ours(p)) if p == exe => return Ok("Already connected".into()),
        Some(Kind::Other) => {
            // Keep the user's status line: the command for the hook to run,
            // the whole original value for Undo.
            let key = dir.to_string_lossy().to_string();
            let mut chains = read_json(&chain_file(home))?.unwrap_or_else(|| json!({}));
            chains[&key] = json!(current.clone().unwrap());
            let mut originals = read_json(&original_file(home))?.unwrap_or_else(|| json!({}));
            originals[&key] = data.as_ref().unwrap()["statusLine"].clone();
            write_json(&chain_file(home), &chains)?;
            write_json(&original_file(home), &originals)?;
            private(&chain_file(home));
            private(&original_file(home));
            kept = true;
        }
        _ => {} // none, the Python hook (its chain stays as is), or ours elsewhere
    }
    let obj = data.get_or_insert_with(|| Value::Object(Map::new())).as_object_mut().unwrap();
    obj.insert("statusLine".into(), json!({ "type": "command", "command": want, "padding": 0 }));
    let text = serde_json::to_string_pretty(&data).unwrap() + "\n";
    let saved = commit(&file, original.as_deref(), text.as_bytes())?;
    Ok(format!(
        "Connected{}{}",
        if kept { "; your status line is kept and still shown" } else { "" },
        saved.map(|b| format!(" (backup: {b})")).unwrap_or_default()
    ))
}

/// Remove TKN View's status line (or the Python one); the user's own is put
/// back exactly as it was.
pub fn disconnect_claude(home: &Path, dir: &Path) -> Result<String, String> {
    let _one = EDIT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let file = claude_settings(dir);
    let original = read_bytes(&file)?;
    let Some(mut data) = parse_json(&file, original.as_deref())? else { return Ok("Not connected".into()) };
    let current = current_statusline(&Some(data.clone()), &file)?;
    if !matches!(current.as_deref().map(claude_kind), Some(Kind::Ours(_)) | Some(Kind::Python)) {
        return Ok("Not connected (the status line there isn't TKN View's; left alone)".into());
    }
    let key = dir.to_string_lossy().to_string();
    let mut chains = read_json(&chain_file(home))?.unwrap_or_else(|| json!({}));
    let mut originals = read_json(&original_file(home))?.unwrap_or_else(|| json!({}));
    let chained = chains.as_object_mut().and_then(|m| m.remove(&key));
    let whole = originals.as_object_mut().and_then(|m| m.remove(&key));
    let restore = match (whole, chained.as_ref().and_then(Value::as_str)) {
        (Some(v), _) if v.is_object() => Some(v),
        (_, Some(cmd)) => Some(json!({ "type": "command", "command": cmd })),
        _ => None,
    };
    let obj = data.as_object_mut().unwrap();
    let back = restore.is_some();
    match restore {
        Some(v) => {
            obj.insert("statusLine".into(), v);
        }
        None => {
            obj.remove("statusLine");
        }
    }
    let text = serde_json::to_string_pretty(&data).unwrap() + "\n";
    let saved = commit(&file, original.as_deref(), text.as_bytes())?;
    write_json(&chain_file(home), &chains)?;
    write_json(&original_file(home), &originals)?;
    Ok(format!(
        "Disconnected{}{}",
        if back { "; your own status line is back" } else { "" },
        saved.map(|b| format!(" (backup: {b})")).unwrap_or_default()
    ))
}

/// Codex's config, parsed losslessly. A UTF-8 BOM and CRLF line endings are
/// remembered and put back when writing.
struct CodexConfig {
    doc: toml_edit::DocumentMut,
    bom: bool,
    crlf: bool,
}

fn parse_codex(file: &Path, bytes: Option<&[u8]>) -> Result<CodexConfig, String> {
    let bytes = bytes.unwrap_or_default();
    let text = std::str::from_utf8(bytes).map_err(|_| format!("{} is not UTF-8; not touched", file.display()))?;
    let bom = text.starts_with('\u{feff}');
    let text = text.trim_start_matches('\u{feff}');
    let doc = text
        .parse::<toml_edit::DocumentMut>()
        .map_err(|e| format!("{} is not valid TOML ({}); not touched", file.display(), e.message()))?;
    Ok(CodexConfig { doc, bom, crlf: text.contains("\r\n") })
}

impl CodexConfig {
    /// The top-level `notify` (Codex's hook), however it is written.
    fn notify(&self) -> Option<Result<Vec<String>, ()>> {
        let item = self.doc.as_table().get("notify")?;
        let arr = item.as_array();
        Some(match arr {
            Some(a) => a.iter().map(|v| v.as_str().map(String::from).ok_or(())).collect(),
            None => Err(()),
        })
    }

    fn render(&self) -> Vec<u8> {
        let mut text = self.doc.to_string();
        if self.crlf {
            text = text.replace("\r\n", "\n").replace('\n', "\r\n");
        }
        if self.bom {
            text.insert(0, '\u{feff}');
        }
        text.into_bytes()
    }
}

pub fn codex_status(codex: &Path, exe: &Path) -> Connection {
    let file = codex_config(codex);
    let argv = notify_argv(exe);
    let mut c = Connection {
        tool: "codex".into(),
        dir: codex.display().to_string(),
        file: file.display().to_string(),
        state: "missing".into(),
        detail: None,
        preview: format!("notify = {}", serde_json::to_string(&argv).unwrap().replace("\",\"", "\", \"")),
        keeps: None,
    };
    let cfg = match read_bytes(&file).and_then(|b| parse_codex(&file, b.as_deref())) {
        Ok(cfg) => cfg,
        Err(e) => {
            c.state = "error".into();
            c.detail = Some(e);
            return c;
        }
    };
    match cfg.notify() {
        None => {}
        Some(Ok(current)) => match kind_of(&current, "codex-notify") {
            Kind::Ours(p) => c.state = if p == exe { "connected" } else { "outdated" }.into(),
            Kind::Python => c.state = "python".into(),
            Kind::Other => {
                c.state = "other".into();
                c.detail = current.first().map(|p| program_name(p));
            }
        },
        Some(Err(())) => {
            c.state = "other".into();
            c.detail = Some("an unusual notify setting".into());
        }
    }
    c
}

/// Add (or update) TKN View's notify hook in Codex's config. Another notify
/// program is never replaced (Codex runs only one).
pub fn connect_codex(codex: &Path, exe: &Path) -> Result<String, String> {
    let _one = EDIT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let file = codex_config(codex);
    let original = read_bytes(&file)?;
    let mut cfg = parse_codex(&file, original.as_deref())?;
    match cfg.notify() {
        Some(Ok(cur)) => match kind_of(&cur, "codex-notify") {
            Kind::Ours(p) if p == exe => return Ok("Already connected".into()),
            Kind::Ours(_) | Kind::Python => {}
            Kind::Other => {
                return Err(format!(
                    "Codex already runs another notify program ({}); not replaced",
                    cur.first().map(|p| program_name(p)).unwrap_or_default()
                ))
            }
        },
        Some(Err(())) => return Err("Codex's notify setting has an unusual form; not replaced".into()),
        None => {}
    }
    let mut arr = toml_edit::Array::new();
    for a in notify_argv(exe) {
        arr.push(a);
    }
    cfg.doc.as_table_mut().insert("notify", toml_edit::value(arr));
    let saved = commit(&file, original.as_deref(), &cfg.render())?;
    Ok(format!("Connected{}", saved.map(|b| format!(" (backup: {b})")).unwrap_or_default()))
}

pub fn disconnect_codex(codex: &Path) -> Result<String, String> {
    let _one = EDIT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let file = codex_config(codex);
    let original = read_bytes(&file)?;
    if original.is_none() {
        return Ok("Not connected".into());
    }
    let mut cfg = parse_codex(&file, original.as_deref())?;
    match cfg.notify() {
        Some(Ok(cur)) if matches!(kind_of(&cur, "codex-notify"), Kind::Ours(_) | Kind::Python) => {}
        None => return Ok("Not connected".into()),
        _ => return Ok("Not connected (the notify program there isn't TKN View's; left alone)".into()),
    }
    cfg.doc.as_table_mut().remove("notify");
    let saved = commit(&file, original.as_deref(), &cfg.render())?;
    Ok(format!("Disconnected{}", saved.map(|b| format!(" (backup: {b})")).unwrap_or_default()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_home() -> PathBuf {
        let mut b = [0u8; 6];
        let _ = getrandom::fill(&mut b);
        let d = std::env::temp_dir().join(format!("tknview-hooks-{}", b.iter().map(|x| format!("{x:02x}")).collect::<String>()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn exe() -> PathBuf {
        PathBuf::from(if cfg!(windows) { r"C:\Program Files\TKN View\tknview.exe" } else { "/Applications/TKN View.app/Contents/MacOS/tknview" })
    }

    fn read(p: &Path) -> String {
        std::fs::read_to_string(p).unwrap()
    }

    fn backups(dir: &Path) -> usize {
        std::fs::read_dir(dir).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().contains(".bak-")).count()
    }

    const INPUT: &str = r#"{"model":{"display_name":"Opus"},"workspace":{"current_dir":"/x/tkn-view"},
        "rate_limits":{"five_hour":{"used_percentage":20,"resets_at":4102444800},"seven_day":{"used_percentage":"55","resets_at":"2100-01-01T00:00:00Z"}}}"#;

    #[test]
    fn statusline_saves_the_reading_and_prints_ours() {
        let home = temp_home();
        let dir = default_claude_dir(&home);
        std::fs::write(home.join(".claude.json"), r#"{"oauthAccount":{"emailAddress":"Me@X.test"},"mcpServers":{"x":{"token":"t"}}}"#).unwrap();
        let out = statusline(&home, &dir, false, INPUT, false);
        assert!(out.starts_with("Opus | tkn-view | S 80% "), "{out}");
        assert!(out.contains("| W 45% "), "{out}");
        let saved = read(&home.join(".tknview/latest").join(format!("claude-{}.json", account_key("me@x.test"))));
        let saved: Value = serde_json::from_str(&saved).unwrap();
        assert_eq!(saved["account"], "Me@X.test");
        assert_eq!(saved["session"]["used_percent"], 20.0);
        assert_eq!(saved["weekly"]["resets_at"], 4102444800i64);
        assert!(!saved.to_string().contains("token"));
        let _ = std::fs::remove_dir_all(home);
    }

    /// One window as the hook saves it.
    fn win(used: f64, resets: i64) -> Option<Value> {
        Some(json!({ "used_percent": used, "resets_at": resets }))
    }

    /// Settle a weekly reading from one terminal; the account's weekly used %
    /// and raise time after it, or None when it was only old figures.
    fn week(state: &mut Value, terminal: &str, used: f64, now: i64) -> Option<(f64, Option<i64>)> {
        settle(state, Some(terminal), None, win(used, WEEK_END), now)
            .map(|(_, w)| w.unwrap())
            .map(|w| (w["used_percent"].as_f64().unwrap(), w["raised_at"].as_i64()))
    }

    const WEEK_END: i64 = 4102444800;

    #[test]
    fn an_idle_terminals_old_figures_are_never_saved() {
        // As seen 2026-12-15: idle terminals kept sending the week at 3%
        // between the real 31% and 34%.
        let mut st = Value::Null;
        assert_eq!(week(&mut st, "busy", 31.0, 100), Some((31.0, None)));
        assert_eq!(week(&mut st, "idle", 3.0, 110), None, "a terminal first heard at a lower figure");
        assert_eq!(week(&mut st, "idle", 3.0, 120), None, "and again, unchanged");
        assert_eq!(week(&mut st, "busy", 34.0, 130), Some((34.0, None)));
        assert_eq!(week(&mut st, "busy", 34.0, 140), Some((34.0, None)), "the same figure again still says it's current");
        // A small drop from a terminal whose numbers moved is no raise.
        assert_eq!(week(&mut st, "busy", 30.0, 150), None);
        assert_eq!(st["current"]["weekly"]["used_percent"], 34.0);
    }

    #[test]
    fn a_limit_raised_mid_week_is_recognised_and_old_figures_stay_out() {
        // As seen 2026-12-18: the admin's grant took the week from 100% used
        // to 20% with the same reset; idle terminals kept sending 70 and 99.
        let mut st = Value::Null;
        week(&mut st, "a", 99.0, 100);
        week(&mut st, "a", 100.0, 200);
        assert_eq!(week(&mut st, "b", 70.0, 210), None);
        assert_eq!(week(&mut st, "a", 20.0, 300), Some((20.0, Some(300))), "a's numbers moved: the limit grew");
        assert_eq!(week(&mut st, "b", 70.0, 310), None, "b still has its figure from before");
        assert_eq!(week(&mut st, "c", 99.0, 320), None, "a terminal not heard from before can't say more is used now");
        assert_eq!(week(&mut st, "a", 22.0, 400), Some((22.0, Some(300))), "usage goes on from the raise");
        assert_eq!(week(&mut st, "b", 23.0, 500), Some((23.0, Some(300))), "b made a call since: its numbers moved");
        // The next week starts over, without the raise.
        let next = settle(&mut st, Some("a"), None, win(1.0, WEEK_END + 7 * 86400), 600).unwrap().1.unwrap();
        assert_eq!(next["used_percent"], 1.0);
        assert!(next.get("raised_at").is_none());
    }

    #[test]
    fn a_much_lower_figure_from_a_terminal_not_heard_before_is_no_raise() {
        let mut st = Value::Null;
        week(&mut st, "a", 100.0, 100);
        assert_eq!(week(&mut st, "new", 20.0, 200), None);
        // Without a session id (an older Claude Code), the same.
        assert!(settle(&mut st, None, None, win(20.0, WEEK_END), 210).is_none());
        assert_eq!(st["current"]["weekly"]["used_percent"], 100.0);
    }

    #[test]
    fn the_status_line_saves_only_new_figures_and_remembers_terminals_by_a_hash() {
        let home = temp_home();
        let dir = default_claude_dir(&home);
        std::fs::write(home.join(".claude.json"), r#"{"oauthAccount":{"emailAddress":"me@x.test"}}"#).unwrap();
        let input = |sid: &str, week: f64| {
            format!(r#"{{"session_id":"{sid}","rate_limits":{{"five_hour":{{"used_percentage":5,"resets_at":4102400000}},"seven_day":{{"used_percentage":{week},"resets_at":4102444800}}}}}}"#)
        };
        let latest = home.join(".tknview/latest").join(format!("claude-{}.json", account_key("me@x.test")));
        statusline(&home, &dir, false, &input("session-one", 40.0), false);
        statusline(&home, &dir, false, &input("session-two", 10.0), false);
        let saved: Value = serde_json::from_str(&read(&latest)).unwrap();
        assert_eq!(saved["weekly"]["used_percent"], 40.0, "the idle terminal's 10% wasn't saved");
        let terminals = read(&home.join(".tknview/terminals").join(format!("claude-{}.json", account_key("me@x.test"))));
        assert!(!terminals.contains("session-one"), "session ids are kept only as a hash");
        let _ = std::fs::remove_dir_all(home);
    }

    fn api_input(session: &str, cost: f64) -> String {
        format!(r#"{{"session_id":"{session}","model":{{"display_name":"Sonnet"}},"workspace":{{"current_dir":"/x/proj"}},"cost":{{"total_cost_usd":{cost}}}}}"#)
    }

    fn spend_files(home: &Path, identity: &str) -> Vec<Value> {
        let dir = home.join(".tknview/spend").join(format!("claude-{}", account_key(identity)));
        let mut v: Vec<Value> = std::fs::read_dir(dir).map(|d| d.flatten().map(|e| serde_json::from_str(&read(&e.path())).unwrap()).collect()).unwrap_or_default();
        v.sort_by(|a, b| a["cost"].as_f64().partial_cmp(&b["cost"].as_f64()).unwrap());
        v
    }

    #[test]
    fn pay_per_use_spend_is_added_per_session_and_day() {
        let home = temp_home();
        let dir = default_claude_dir(&home);
        std::fs::create_dir_all(&dir).unwrap();
        // An API key: no login in .claude.json, so the folder names the account.
        std::fs::write(home.join(".claude.json"), r#"{"numStartups":3}"#).unwrap();
        let id = spend_identity(None, &dir);
        let today = chrono::Local::now().format("%Y-%m-%d").to_string();
        statusline(&home, &dir, false, &api_input("s-1", 0.40), false);
        statusline(&home, &dir, false, &api_input("s-1", 1.00), false);
        let out = statusline(&home, &dir, false, &api_input("s-2", 0.25), false);
        assert_eq!(out, "Sonnet | proj | $1.25 today");
        let files = spend_files(&home, &id);
        assert_eq!(files.len(), 2);
        assert_eq!(files[1]["days"][&today], 1.0);
        assert_eq!(files[1]["provider"], "claude-api");
        // A resumed session counts again from zero: all of the new total is new.
        statusline(&home, &dir, false, &api_input("s-2", 0.10), false);
        let files = spend_files(&home, &id);
        let s2 = files.iter().find(|f| f["cost"] == 0.10).unwrap();
        assert!((s2["days"][&today].as_f64().unwrap() - 0.35).abs() < 1e-9);
        // Nothing for a session id that could leave the folder.
        statusline(&home, &dir, false, &api_input("../x", 5.0), false);
        assert_eq!(spend_files(&home, &id).len(), 2);
        assert!(!home.join(".tknview/latest").exists(), "no limit readings for a pay-per-use account");
    }

    #[test]
    fn a_plan_login_never_records_spend() {
        let home = temp_home();
        let dir = default_claude_dir(&home);
        std::fs::write(home.join(".claude.json"), r#"{"oauthAccount":{"emailAddress":"me@x.test"}}"#).unwrap();
        statusline(&home, &dir, false, INPUT, false); // a reading with limits
        statusline(&home, &dir, false, &api_input("s-1", 0.40), false); // then one without
        assert!(spend_files(&home, "me@x.test").is_empty());
        // A Console login (no limits ever) is kept under its e-mail.
        let home2 = temp_home();
        std::fs::write(home2.join(".claude.json"), r#"{"oauthAccount":{"emailAddress":"dev@x.test"}}"#).unwrap();
        statusline(&home2, &default_claude_dir(&home2), false, &api_input("s-1", 0.40), false);
        assert_eq!(spend_files(&home2, "dev@x.test").len(), 1);
    }

    #[test]
    fn each_folder_uses_its_own_account_file() {
        let home = temp_home();
        let dir = home.join("work-claude");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::create_dir_all(default_claude_dir(&home)).unwrap();
        std::fs::write(home.join(".claude.json"), r#"{"oauthAccount":{"emailAddress":"home@x.test"}}"#).unwrap();
        std::fs::write(dir.join(".claude.json"), r#"{"oauthAccount":{"emailAddress":"work@x.test"}}"#).unwrap();
        std::fs::write(default_claude_dir(&home).join(".claude.json"), r#"{"oauthAccount":{"emailAddress":"env@x.test"}}"#).unwrap();
        let latest = |e: &str| home.join(".tknview/latest").join(format!("claude-{}.json", account_key(e)));
        statusline(&home, &dir, true, INPUT, false);
        assert!(latest("work@x.test").exists() && !latest("home@x.test").exists());
        // CLAUDE_CONFIG_DIR set to the default path: the file inside it counts.
        statusline(&home, &default_claude_dir(&home), true, INPUT, false);
        assert!(latest("env@x.test").exists() && !latest("home@x.test").exists());
        statusline(&home, &default_claude_dir(&home), false, INPUT, false);
        assert!(latest("home@x.test").exists());
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn hooks_are_recognised_by_their_exact_form() {
        assert!(matches!(claude_kind(r#""C:\Program Files\TKN View\tknview.exe" hook statusline"#), Kind::Ours(_)));
        assert!(matches!(claude_kind("/Applications/TKN View.app/Contents/MacOS/tknview hook statusline"), Kind::Other)); // unquoted space: not ours
        assert_eq!(claude_kind(r#""py" "D:\x\tknview_push.py" statusline"#), Kind::Python);
        assert_eq!(claude_kind("python3 /x/tknview_push.py statusline"), Kind::Python);
        assert_eq!(claude_kind("my-wrapper --also-run tknview hook statusline"), Kind::Other);
        assert_eq!(claude_kind("bash ~/sl.sh # was tknview_push.py statusline"), Kind::Other);
        let argv = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(kind_of(&argv(&["notify-send", "tknview_push.py"]), "codex-notify"), Kind::Other);
    }

    #[test]
    fn connect_keeps_the_users_status_line_and_undo_restores_it_exactly() {
        let home = temp_home();
        let dir = default_claude_dir(&home);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(claude_settings(&dir), r#"{"theme":"dark","statusLine":{"type":"command","command":"echo mine","padding":4},"zeta":1}"#).unwrap();
        assert_eq!(claude_status(&home, &dir, &exe()).keeps.as_deref(), Some("echo mine"));
        let msg = connect_claude(&home, &dir, &exe()).unwrap();
        assert!(msg.contains("kept") && msg.contains("backup"), "{msg}");
        assert_eq!(backups(&dir), 1);
        let st = claude_status(&home, &dir, &exe());
        assert_eq!(st.state, "connected");
        assert_eq!(st.keeps.as_deref(), Some("echo mine"));
        let text = read(&claude_settings(&dir));
        assert!(text.find("theme").unwrap() < text.find("zeta").unwrap(), "key order kept: {text}");
        assert_eq!(statusline(&home, &dir, false, INPUT, false), "mine"); // the user's own line shows
        disconnect_claude(&home, &dir).unwrap();
        let v: Value = serde_json::from_str(&read(&claude_settings(&dir))).unwrap();
        assert_eq!(v["statusLine"], json!({ "type": "command", "command": "echo mine", "padding": 4 }));
        assert_eq!(v["theme"], "dark");
        assert_eq!(backups(&dir), 2); // a second backup, never over the first
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn connect_replaces_the_python_hook_and_keeps_its_chain() {
        let home = temp_home();
        let dir = default_claude_dir(&home);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(claude_settings(&dir), r#"{"statusLine":{"type":"command","command":"\"py\" \"x/tknview_push.py\" statusline"}}"#).unwrap();
        let mut chains = Map::new();
        chains.insert(dir.to_string_lossy().to_string(), json!("echo old"));
        write_json(&chain_file(&home), &Value::Object(chains)).unwrap();
        assert_eq!(claude_status(&home, &dir, &exe()).state, "python");
        connect_claude(&home, &dir, &exe()).unwrap();
        assert_eq!(claude_status(&home, &dir, &exe()).state, "connected");
        assert_eq!(chained_command(&home, &dir).as_deref(), Some("echo old"));
        disconnect_claude(&home, &dir).unwrap();
        let v: Value = serde_json::from_str(&read(&claude_settings(&dir))).unwrap();
        assert_eq!(v["statusLine"]["command"], "echo old");
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn a_chain_back_to_a_tknview_hook_never_loops() {
        let home = temp_home();
        let dir = default_claude_dir(&home);
        let mut chains = Map::new();
        chains.insert(dir.to_string_lossy().to_string(), json!(r#""C:\x\tknview.exe" hook statusline"#));
        write_json(&chain_file(&home), &Value::Object(chains)).unwrap();
        assert!(run_chained(&home, &dir, "{}").is_none());
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn files_it_cant_read_or_understand_are_never_touched() {
        let home = temp_home();
        let dir = default_claude_dir(&home);
        std::fs::create_dir_all(&dir).unwrap();
        for bad in ["{ not json", r#"{"statusLine":"echo x"}"#, r#"{"statusLine":{"type":"command"}}"#, "[1,2]"] {
            std::fs::write(claude_settings(&dir), bad).unwrap();
            assert!(connect_claude(&home, &dir, &exe()).is_err(), "{bad}");
            assert_eq!(read(&claude_settings(&dir)), bad);
            assert_eq!(claude_status(&home, &dir, &exe()).state, "error", "{bad}");
        }
        let codex = home.join(".codex");
        std::fs::create_dir_all(&codex).unwrap();
        std::fs::write(codex_config(&codex), "model = \n").unwrap();
        assert!(connect_codex(&codex, &exe()).is_err());
        assert_eq!(read(&codex_config(&codex)), "model = \n");
        assert_eq!(backups(&dir) + backups(&codex), 0);
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn a_path_the_shell_would_change_is_refused() {
        assert!(statusline_command(Path::new(r"C:\Users\a$b\tknview.exe")).is_err());
        assert!(statusline_command(&exe()).unwrap().starts_with('"'));
    }

    #[test]
    fn codex_edit_keeps_everything_else_exactly() {
        let home = temp_home();
        let codex = home.join(".codex");
        std::fs::create_dir_all(&codex).unwrap();
        let before = "\u{feff}# my settings\r\nmodel = \"gpt\" # inline\r\nhelp = \"\"\"\r\nnotify = [\"not a key\"]\r\n\"\"\"\r\n\r\n[tui]\r\nnotify = true\r\n";
        std::fs::write(codex_config(&codex), before).unwrap();
        assert_eq!(codex_status(&codex, &exe()).state, "missing"); // a string and a table key aren't the hook
        connect_codex(&codex, &exe()).unwrap();
        let text = read(&codex_config(&codex));
        assert!(text.starts_with('\u{feff}'), "BOM kept");
        assert!(!text.replace("\r\n", "").contains('\n'), "CRLF kept: {text:?}");
        assert!(text.contains("# inline") && text.contains("notify = [\"not a key\"]") && text.contains("[tui]\r\nnotify = true"));
        assert_eq!(codex_status(&codex, &exe()).state, "connected");
        disconnect_codex(&codex).unwrap();
        assert_eq!(read(&codex_config(&codex)), before);
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn codex_hook_is_found_however_written_and_another_is_never_replaced() {
        let home = temp_home();
        let codex = home.join(".codex");
        std::fs::create_dir_all(&codex).unwrap();
        std::fs::write(codex_config(&codex), "\"notify\" = [\n  \"python3\",\n  \"/x/tknview_push.py\",\n  \"codex-notify\",\n]\n").unwrap();
        assert_eq!(codex_status(&codex, &exe()).state, "python");
        connect_codex(&codex, &exe()).unwrap();
        assert_eq!(codex_status(&codex, &exe()).state, "connected");
        let other = "notify = [\"my-notifier\", \"--x\"] # replaced tknview_push.py once\n";
        std::fs::write(codex_config(&codex), other).unwrap();
        let st = codex_status(&codex, &exe());
        assert_eq!((st.state.as_str(), st.detail.as_deref()), ("other", Some("my-notifier")));
        assert!(connect_codex(&codex, &exe()).is_err());
        assert!(disconnect_codex(&codex).unwrap().contains("left alone"));
        assert_eq!(read(&codex_config(&codex)), other);
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn a_file_changed_during_the_edit_is_not_overwritten() {
        let home = temp_home();
        let f = home.join("settings.json");
        std::fs::write(&f, "{\"a\":2}").unwrap();
        assert!(commit(&f, Some(b"{\"a\":1}"), b"{\"b\":1}").is_err());
        assert_eq!(read(&f), "{\"a\":2}");
        let _ = std::fs::remove_dir_all(home);
    }

    #[cfg(unix)]
    #[test]
    fn permissions_are_kept() {
        use std::os::unix::fs::PermissionsExt;
        let home = temp_home();
        let dir = default_claude_dir(&home);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(claude_settings(&dir), "{}").unwrap();
        std::fs::set_permissions(claude_settings(&dir), std::fs::Permissions::from_mode(0o600)).unwrap();
        connect_claude(&home, &dir, &exe()).unwrap();
        assert_eq!(std::fs::metadata(claude_settings(&dir)).unwrap().permissions().mode() & 0o777, 0o600);
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn a_moved_app_shows_as_outdated() {
        let home = temp_home();
        let dir = default_claude_dir(&home);
        std::fs::create_dir_all(&dir).unwrap();
        let old = if cfg!(windows) { r"C:\old place\tknview.exe" } else { "/old place/tknview" };
        connect_claude(&home, &dir, Path::new(old)).unwrap();
        assert_eq!(claude_status(&home, &dir, &exe()).state, "outdated");
        connect_claude(&home, &dir, &exe()).unwrap();
        assert_eq!(claude_status(&home, &dir, &exe()).state, "connected");
        let _ = std::fs::remove_dir_all(home);
    }
}
