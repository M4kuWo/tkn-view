//! Readings written by `tools/push/tknview_push.py` (Claude Code status line)
//! under ~/.tknview/latest/, and the Codex "turn finished" hint.

use super::{Reading, Used};
use chrono::{DateTime, Utc};
use serde_json::Value;
use std::path::PathBuf;

fn state_dir() -> Option<PathBuf> {
    dirs::home_dir().map(|h| h.join(".tknview"))
}

fn unix(v: &Value) -> Option<DateTime<Utc>> {
    v.as_i64().and_then(|s| DateTime::from_timestamp(s, 0))
}

fn used(v: &Value) -> Option<Used> {
    Some(Used { used_percent: v.get("used_percent")?.as_f64()?, resets_at: unix(&v["resets_at"]), raised_at: unix(&v["raised_at"]) })
}

/// Every Claude reading on disk, with the config folder it came from.
pub fn read_all() -> Vec<(Reading, Option<PathBuf>)> {
    let Some(dir) = state_dir().map(|d| d.join("latest")) else { return vec![] };
    let Ok(entries) = std::fs::read_dir(dir) else { return vec![] };
    entries
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("claude-"))
        .filter_map(|e| {
            let v: Value = serde_json::from_str(&std::fs::read_to_string(e.path()).ok()?).ok()?;
            if v["provider"] != "claude" {
                return None;
            }
            let reading = Reading {
                provider: "claude".into(),
                email: v["account"].as_str()?.to_string(),
                source: "statusline".into(),
                observed_at: unix(&v["observed_at"])?,
                session: used(&v["session"]),
                weekly: used(&v["weekly"]),
                plan: None,
                free_resets: None,
                extra: None,
                remote: None,
            };
            let dir = v["config_dir"].as_str().map(PathBuf::from);
            Some((reading, dir))
        })
        .collect()
}

/// What one pay-per-use account spent, per local day, summed over its
/// sessions (`hooks::record_spend`).
#[derive(Debug, Clone, PartialEq)]
pub struct SpendRecord {
    /// The Console login's e-mail, or the config folder (local only).
    pub identity: String,
    pub config_dir: Option<PathBuf>,
    pub days: std::collections::BTreeMap<chrono::NaiveDate, f64>,
    pub updated_at: DateTime<Utc>,
}

/// Every pay-per-use account the hook has seen.
pub fn read_spend() -> Vec<SpendRecord> {
    state_dir().map(|d| read_spend_in(&d.join("spend"))).unwrap_or_default()
}

pub fn read_spend_in(dir: &std::path::Path) -> Vec<SpendRecord> {
    let Ok(accounts) = std::fs::read_dir(dir) else { return vec![] };
    let mut out = vec![];
    for acc in accounts.flatten().filter(|e| e.file_name().to_string_lossy().starts_with("claude-")) {
        let Ok(sessions) = std::fs::read_dir(acc.path()) else { continue };
        let mut rec: Option<SpendRecord> = None;
        for f in sessions.flatten() {
            let Some(v) = std::fs::read_to_string(f.path()).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()) else { continue };
            let (Some(identity), Some(at)) = (v["account"].as_str(), unix(&v["updated_at"])) else { continue };
            if v["provider"] != "claude-api" {
                continue;
            }
            let r = rec.get_or_insert_with(|| SpendRecord {
                identity: identity.to_string(),
                config_dir: v["config_dir"].as_str().map(PathBuf::from),
                days: Default::default(),
                updated_at: at,
            });
            r.updated_at = r.updated_at.max(at);
            for (day, amount) in v["days"].as_object().into_iter().flatten() {
                if let (Ok(d), Some(x)) = (chrono::NaiveDate::parse_from_str(day, "%Y-%m-%d"), amount.as_f64().filter(|x| x.is_finite() && *x > 0.0)) {
                    *r.days.entry(d).or_insert(0.0) += x;
                }
            }
        }
        out.extend(rec);
    }
    out
}

/// Claude readings the hook kept over time (`hooks::append_history`), from
/// the history files that changed since the last call: so readings taken
/// while the app wasn't running still count. Lines older than `days` are
/// skipped.
pub fn history(days: i64) -> Vec<Reading> {
    use std::sync::Mutex;
    static SEEN: Mutex<Vec<(PathBuf, std::time::SystemTime, u64)>> = Mutex::new(vec![]);
    let Some(dir) = state_dir() else { return vec![] };
    history_in(&dir, days, &mut SEEN.lock().unwrap())
}

fn history_in(dir: &std::path::Path, days: i64, seen: &mut Vec<(PathBuf, std::time::SystemTime, u64)>) -> Vec<Reading> {
    use std::time::SystemTime;
    let Ok(entries) = std::fs::read_dir(dir.join("history")) else { return vec![] };
    let oldest = Utc::now() - chrono::Duration::days(days);
    let mut out = vec![];
    let mut present = vec![];
    for e in entries.flatten() {
        present.push(e.path());
        let name = e.file_name().to_string_lossy().to_string();
        let Some(key) = name.strip_prefix("claude-").and_then(|n| n.strip_suffix(".jsonl")) else { continue };
        let path = e.path();
        let Ok(meta) = e.metadata() else { continue };
        let stamp = (meta.modified().unwrap_or(SystemTime::UNIX_EPOCH), meta.len());
        if seen.iter().any(|(p, m, l)| *p == path && (*m, *l) == stamp) {
            continue;
        }
        // The account: from the same key's latest reading (the e-mail stays
        // out of the history lines).
        let latest = dir.join("latest").join(format!("claude-{key}.json"));
        let Some(email) = std::fs::read_to_string(latest)
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .and_then(|v| v["account"].as_str().map(String::from))
        else {
            continue;
        };
        let Ok(text) = std::fs::read_to_string(&path) else { continue };
        for line in text.lines() {
            let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
            let Some(at) = unix(&v["at"]).filter(|t| *t >= oldest) else { continue };
            out.push(Reading {
                provider: "claude".into(),
                email: email.clone(),
                source: "statusline".into(),
                observed_at: at,
                session: used(&v["session"]),
                weekly: used(&v["weekly"]),
                plan: None,
                free_resets: None,
                extra: None,
                remote: None,
            });
        }
        seen.retain(|(p, _, _)| *p != path);
        seen.push((path, stamp.0, stamp.1));
    }
    seen.retain(|(p, _, _)| present.contains(p)); // files gone: forgotten
    out
}

/// Unix time of the last Codex turn (0 if none).
pub fn codex_hint_at() -> i64 {
    state_dir()
        .and_then(|d| std::fs::read_to_string(d.join("codex-hint.json")).ok())
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v["at"].as_i64())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_saved_window_keeps_when_its_limit_was_raised() {
        let u = used(&json!({ "used_percent": 20.0, "resets_at": 4102444800i64, "raised_at": 4102000000i64 })).unwrap();
        assert_eq!(u.raised_at.map(|t| t.timestamp()), Some(4102000000));
        // Files from before (and the Python fallback) have none.
        assert_eq!(used(&json!({ "used_percent": 20.0, "resets_at": 4102444800i64 })).unwrap().raised_at, None);
    }

    #[test]
    fn readings_the_hook_kept_come_in_once_with_their_own_times() {
        let mut b = [0u8; 6];
        let _ = getrandom::fill(&mut b);
        let dir = std::env::temp_dir().join(format!("tknview-hist-{}", b.iter().map(|x| format!("{x:02x}")).collect::<String>()));
        let now = Utc::now().timestamp();
        let w = |u: f64| json!({ "used_percent": u, "resets_at": now + 3600 });
        let file = dir.join("history").join("claude-abc.jsonl");
        let reading = |at: i64, u: f64| json!({ "observed_at": at, "session": w(u), "weekly": w(u) });
        crate::hooks::append_history(&file, &reading(now - 900, 4.0));
        crate::hooks::append_history(&file, &reading(now - 840, 4.0)); // same, a minute later: not kept
        crate::hooks::append_history(&file, &reading(now - 600, 4.0)); // same, 5 minutes on: kept
        crate::hooks::append_history(&file, &reading(now - 590, 5.0)); // changed: kept
        crate::hooks::append_history(&file, &reading(now - 20 * 86400, 1.0)); // (out of order, old)
        assert_eq!(std::fs::read_to_string(&file).unwrap().lines().count(), 4);
        let mut seen = vec![];
        // Without the key's latest reading there's no account: nothing.
        assert!(history_in(&dir, 8, &mut seen).is_empty());
        std::fs::create_dir_all(dir.join("latest")).unwrap();
        std::fs::write(dir.join("latest").join("claude-abc.json"), json!({ "account": "someone@example.com" }).to_string()).unwrap();
        seen.clear();
        let got = history_in(&dir, 8, &mut seen);
        let times: Vec<i64> = got.iter().map(|r| r.observed_at.timestamp()).collect();
        assert_eq!(times, vec![now - 900, now - 600, now - 590]); // the old one is past 8 days
        assert_eq!(got[2].weekly.as_ref().unwrap().used_percent, 5.0);
        assert!(got.iter().all(|r| r.source == "statusline" && r.email == "someone@example.com" && r.remote.is_none()));
        // Unchanged since: nothing read again.
        assert!(history_in(&dir, 8, &mut seen).is_empty());
        // A line cut off (a hook stopped mid-write) doesn't swallow the next.
        let text = std::fs::read_to_string(&file).unwrap();
        std::fs::write(&file, format!("{text}{{\"at\":")).unwrap();
        crate::hooks::append_history(&file, &reading(now - 300, 6.0));
        let last = std::fs::read_to_string(&file).unwrap().lines().last().unwrap().to_string();
        assert!(serde_json::from_str::<Value>(&last).is_ok(), "{last}");
        // A file over the cap keeps its newer half.
        let big: String = (0..6000).map(|i| format!("{}\n", json!({ "at": now - 6000 + i, "session": w(1.0), "weekly": w(i as f64) }))).collect();
        std::fs::write(&file, &big).unwrap();
        crate::hooks::append_history(&file, &reading(now, 99.0));
        let lines = std::fs::read_to_string(&file).unwrap().lines().count();
        assert!(lines > 2900 && lines < 3100, "{lines}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn spend_is_summed_over_sessions_per_day() {
        let dir = std::env::temp_dir().join(format!("tknview-spend-{}", std::process::id()));
        let acc = dir.join("claude-abc");
        std::fs::create_dir_all(&acc).unwrap();
        let file = |name: &str, days: &str, at: i64| {
            std::fs::write(acc.join(name), format!(r#"{{"v":1,"provider":"claude-api","account":"C:\\Users\\x\\.claude","config_dir":"C:\\Users\\x\\.claude","cost":1,"days":{days},"updated_at":{at}}}"#)).unwrap();
        };
        file("s1.json", r#"{"2026-12-17":1.5,"2026-12-18":0.5}"#, 100);
        file("s2.json", r#"{"2026-12-18":0.25,"bad":3,"2026-12-16":-1}"#, 200);
        std::fs::write(acc.join("broken.json"), "{").unwrap();
        let got = read_spend_in(&dir);
        std::fs::remove_dir_all(&dir).ok();
        assert_eq!(got.len(), 1);
        let d = |s: &str| chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap();
        assert_eq!(got[0].days.get(&d("2026-12-18")), Some(&0.75));
        assert_eq!(got[0].days.get(&d("2026-12-17")), Some(&1.5));
        assert_eq!(got[0].days.len(), 2);
        assert_eq!(got[0].updated_at.timestamp(), 200);
        assert_eq!(got[0].identity, r"C:\Users\x\.claude");
    }
}
