//! Claude Code's own saved `/usage` result (`cachedUsageUtilization` in
//! `.claude.json`). Undocumented; read only that key and `oauthAccount`
//! (the file can hold MCP credentials, which are never touched or logged).

use super::{Reading, Used};
use chrono::{DateTime, Utc};
use serde_json::Value;
use std::path::{Path, PathBuf};

/// `.claude.json` files to check: the default one plus one per extra config
/// folder (`CLAUDE_CONFIG_DIR` keeps it inside the folder).
pub fn state_files(extra_dirs: &[PathBuf]) -> Vec<PathBuf> {
    let mut files = vec![];
    if let Some(home) = dirs::home_dir() {
        files.push(home.join(".claude.json"));
        let default_dir = home.join(".claude");
        for d in extra_dirs {
            if *d != default_dir {
                files.push(d.join(".claude.json"));
            }
        }
    }
    files.sort();
    files.dedup();
    files
}

/// The login in a `.claude.json`: its e-mail and Claude Code's id for it.
/// (For Stats, which matches sessions to accounts by that id.)
pub fn login(file: &Path) -> Option<(String, String)> {
    let v: Value = serde_json::from_str(&std::fs::read_to_string(file).ok()?).ok()?;
    let account = v.get("oauthAccount")?;
    Some((account["emailAddress"].as_str()?.to_string(), account["accountUuid"].as_str()?.to_string()))
}

fn window(v: &Value) -> Option<Used> {
    let used = v.get("utilization_precise").and_then(Value::as_f64).or_else(|| v.get("utilization")?.as_f64())?;
    let resets_at = v["resets_at"].as_str().and_then(|s| DateTime::parse_from_rfc3339(s).ok()).map(|d| d.with_timezone(&Utc));
    Some(Used { used_percent: used, resets_at })
}

pub fn read(file: &Path) -> Option<Reading> {
    let v: Value = serde_json::from_str(&std::fs::read_to_string(file).ok()?).ok()?;
    let account = v.get("oauthAccount")?;
    let email = account["emailAddress"].as_str()?.to_string();
    let cache = v.get("cachedUsageUtilization")?;
    // After `/login` to another account the cache may still hold the old
    // account's numbers: only trust it when the account ids match.
    if cache["accountUuid"] != account["accountUuid"] {
        return None;
    }
    let observed_at = DateTime::from_timestamp_millis(cache["fetchedAtMs"].as_i64()?)?;
    let u = &cache["utilization"];
    Some(Reading {
        provider: "claude".into(),
        email,
        source: "usage-cache".into(),
        observed_at,
        session: window(&u["five_hour"]),
        weekly: window(&u["seven_day"]),
        plan: None,
        free_resets: None,
        remote: None,
    })
}
