//! Claude Code's own saved `/usage` result (`cachedUsageUtilization` in
//! `.claude.json`). Undocumented; read only that key and `oauthAccount`
//! (the file can hold MCP credentials, which are never touched or logged).

use super::{Reading, Used};
use crate::model::Extra;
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
    Some(Used { used_percent: used, resets_at, raised_at: None })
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
    if let (Some(found), Some(log)) = (layout(u), crate::reqlog::path()) {
        note_layout(&log.with_file_name(LAYOUTS), &found);
    }
    Some(Reading {
        provider: "claude".into(),
        email,
        source: "usage-cache".into(),
        observed_at,
        session: window(&u["five_hour"]),
        weekly: window(&u["seven_day"]),
        plan: None,
        free_resets: None,
        extra: extra(u),
        remote: None,
    })
}

/// Blocks of the cache's `utilization` that are read above. Claude's free
/// resets (`RESETS`, a 5-hour, full or model reset) have never been seen
/// filled in: when that block is, its layout is written down once
/// (`layout`), so its reader can be built from a real one rather than a
/// guess; of other blocks not read yet, only their names. Only structure
/// is written: field names (the user's choice: a name could in principle
/// be someone's), kinds of value, and kind names from `WORDS`; never other
/// text, numbers or amounts. The file stays on this computer.
const KNOWN: [&str; 4] = ["five_hour", "seven_day", "extra_usage", "spend"];
const RESETS: &str = "cedar_ember";
const WORDS: [&str; 16] = [
    "five_hour", "seven_day", "weekly", "session", "full", "model", "fable", "opus", "sonnet", "haiku", "available", "used", "expired",
    "pending", "active", "none",
];
const LAYOUTS: &str = "claude-cache-layouts.jsonl";
const LAYOUTS_MAX_BYTES: u64 = 64 * 1024;
const LINE_MAX_BYTES: usize = 8 * 1024;
const MAX_NODES: usize = 200;
static LAYOUTS_WRITE: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn layout(u: &Value) -> Option<Value> {
    use serde_json::json;
    let blocks = u.as_object()?;
    let unknown: std::collections::BTreeSet<String> = blocks
        .iter()
        .filter(|(k, v)| !KNOWN.contains(&k.as_str()) && *k != RESETS && !k.ends_with("_dollars") && !v.is_null())
        .take(16)
        .enumerate()
        .map(|(i, (k, _))| name(k, i))
        .collect();
    let resets = blocks.get(RESETS).filter(|v| !v.is_null());
    if resets.is_none() && unknown.is_empty() {
        return None;
    }
    let mut nodes = 0;
    let mut out = serde_json::Map::new();
    if let Some(r) = resets {
        out.insert(RESETS.into(), shape(r, 0, &mut nodes));
    }
    if !unknown.is_empty() {
        out.insert("other blocks".into(), json!(unknown));
    }
    Some(Value::Object(out))
}

/// A field's name as written: as it is when it looks like one, else by
/// its place (each kept apart).
fn name(k: &str, i: usize) -> String {
    let fits = k.len() <= 40 && k.starts_with(|c: char| c.is_ascii_alphabetic()) && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    if fits { k.to_string() } else { format!("(name {})", i + 1) }
}

/// Kinds of value only; object members sorted (the same layout always
/// writes the same text), lists by their first item.
fn shape(v: &Value, depth: usize, nodes: &mut usize) -> Value {
    use serde_json::json;
    *nodes += 1;
    if *nodes > MAX_NODES {
        return json!("(more)");
    }
    match v {
        Value::Object(m) if depth < 3 => {
            let sorted: std::collections::BTreeMap<String, &Value> = m.iter().take(24).enumerate().map(|(i, (k, x))| (name(k, i), x)).collect();
            let mut out = serde_json::Map::new();
            for (k, x) in sorted {
                if *nodes >= MAX_NODES {
                    out.insert("(more)".into(), Value::Null);
                    break;
                }
                out.insert(k, shape(x, depth + 1, nodes));
            }
            Value::Object(out)
        }
        Value::Array(a) if depth < 3 => match a.first() {
            Some(_) if *nodes >= MAX_NODES => json!({ "list of": "(more)" }),
            first => json!({ "list of": first.map_or(Value::Null, |x| shape(x, depth + 1, nodes)) }),
        },
        Value::Object(_) | Value::Array(_) => json!("(nested)"),
        Value::Number(n) if n.is_i64() || n.is_u64() => json!("whole number"),
        Value::Number(_) => json!("number"),
        Value::String(t) if WORDS.contains(&t.as_str()) => json!(t),
        Value::String(t) if DateTime::parse_from_rfc3339(t).is_ok() => json!("date"),
        Value::String(_) => json!("text"),
        Value::Bool(_) => json!("true or false"),
        Value::Null => Value::Null,
    }
}

/// Add a layout to the file unless it's there already, the file can't be
/// read, or it would pass its size limit.
fn note_layout(file: &Path, found: &Value) -> bool {
    let line = serde_json::json!({ "seen": Utc::now().to_rfc3339(), "layout": found }).to_string();
    if line.len() > LINE_MAX_BYTES {
        return false;
    }
    let Ok(_held) = LAYOUTS_WRITE.lock() else { return false };
    use std::io::{Read, Write};
    // (Read no more than the file may hold: a bigger one is left alone.)
    let mut bytes = vec![];
    match std::fs::File::open(file) {
        Ok(f) => {
            if f.take(LAYOUTS_MAX_BYTES + 1).read_to_end(&mut bytes).is_err() {
                return false;
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return false,
    }
    let Ok(old) = String::from_utf8(bytes) else { return false };
    // A last line cut short is ended first, so it can't swallow this one.
    let lead = if old.is_empty() || old.ends_with('\n') { "" } else { "\n" };
    if (old.len() + lead.len() + line.len() + 1) as u64 > LAYOUTS_MAX_BYTES {
        return false;
    }
    let seen = found.to_string();
    if old.lines().any(|l| serde_json::from_str::<Value>(l).ok().is_some_and(|v| v["layout"].to_string() == seen)) {
        return false;
    }
    std::fs::OpenOptions::new().create(true).append(true).open(file).and_then(|mut f| write!(f, "{lead}{line}\n")).is_ok()
}

/// A money object as the cache writes it: `{amount_minor, exponent}`.
fn money(v: &Value) -> Option<f64> {
    let minor = v.get("amount_minor")?.as_f64()?;
    let exponent = v.get("exponent").and_then(Value::as_i64).unwrap_or(2);
    (0..=6).contains(&exponent).then(|| minor / 10f64.powi(exponent as i32))
}

/// Extra usage, from the cache's `extra_usage` and `spend` blocks (both
/// undocumented; shapes in the research note of 2026-12-18). On or off when
/// the cache says; None when it has neither block (older Claude Code).
/// Money comes from `spend` (its unit is stated); `extra_usage`'s plain
/// numbers are not used for amounts until one is seen non-zero.
fn extra(u: &Value) -> Option<Extra> {
    let (x, s) = (&u["extra_usage"], &u["spend"]);
    let enabled = x["is_enabled"].as_bool().or_else(|| s["enabled"].as_bool())?;
    // A cap, if any is shown: its amount when it's a money object; its
    // percent used from `spend.percent` (0 is also written with no cap).
    let cap = [&s["limit"], &s["cap"]].into_iter().find(|v| !v.is_null());
    let capped = cap.is_some() || !x["monthly_limit"].is_null();
    Extra {
        enabled,
        currency: s["used"]["currency"].as_str().or_else(|| x["currency"].as_str()).unwrap_or("USD").to_string(),
        spent: money(&s["used"]),
        limit: cap.and_then(money),
        used_percent: if capped { s["percent"].as_f64().or_else(|| x["utilization"].as_f64()) } else { None },
        limit_reached: x["spend_limit_reached"].as_bool().unwrap_or(false),
        ..Default::default()
    }
    .sane()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // Shapes as Claude Code writes them (research note 2026-12-18), with
    // made-up amounts.
    fn usage(extra_usage: Value, spend: Value) -> Value {
        json!({ "five_hour": { "utilization": 100, "resets_at": "2030-01-01T10:00:00+00:00" }, "extra_usage": extra_usage, "spend": spend })
    }
    fn on(limit_reached: bool) -> Value {
        json!({ "is_enabled": true, "monthly_limit": null, "used_credits": 0, "utilization": null, "currency": "USD",
                "decimal_places": 2, "spend_limit_reached": limit_reached })
    }
    fn used(minor: i64) -> Value {
        json!({ "amount_minor": minor, "currency": "USD", "exponent": 2 })
    }

    #[test]
    fn no_extra_usage_blocks_say_nothing() {
        assert_eq!(extra(&json!({ "five_hour": {} })), None);
    }

    #[test]
    fn turned_off_is_said_as_off() {
        let x = extra(&usage(json!({ "is_enabled": false }), json!({ "enabled": false, "used": used(0) }))).unwrap();
        assert!(!x.enabled);
    }

    #[test]
    fn on_with_no_cap_gives_the_amount_spent_only() {
        let x = extra(&usage(on(false), json!({ "enabled": true, "used": used(420), "limit": null, "cap": null, "percent": 0 }))).unwrap();
        assert_eq!(
            x,
            Extra { enabled: true, currency: "USD".into(), spent: Some(4.2), limit: None, used_percent: None, limit_reached: false, ..Default::default() }
        );
    }

    #[test]
    fn on_with_a_cap_gives_the_cap_and_its_percent_used() {
        let x = extra(&usage(on(false), json!({ "enabled": true, "used": used(1800), "limit": used(5000), "percent": 36 }))).unwrap();
        assert_eq!((x.spent, x.limit, x.used_percent), (Some(18.0), Some(50.0), Some(36.0)));
        // A cap in a shape we don't know: no amount, but its percent still counts.
        let x = extra(&usage(on(false), json!({ "enabled": true, "used": used(1800), "cap": 50, "percent": 36 }))).unwrap();
        assert_eq!((x.limit, x.used_percent), (None, Some(36.0)));
    }

    #[test]
    fn the_cap_reached_is_said() {
        let x = extra(&usage(on(true), json!({ "enabled": true, "used": used(5000), "limit": used(5000), "percent": 100 }))).unwrap();
        assert!(x.limit_reached);
    }

    #[test]
    fn odd_values_are_dropped_not_shown() {
        let x = extra(&usage(on(false), json!({ "used": { "amount_minor": -5, "exponent": 2 }, "limit": { "amount_minor": 100, "exponent": 40 }, "percent": 250 }))).unwrap();
        assert_eq!((x.spent, x.limit, x.used_percent), (None, None, Some(100.0)));
        let bad_currency = json!({ "is_enabled": true, "currency": "<b>dollars</b>" });
        assert_eq!(extra(&usage(bad_currency, Value::Null)), None);
    }

    #[test]
    fn the_whole_file_carries_it_into_the_reading() {
        let dir = std::env::temp_dir().join(format!("tknview-cache-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join(".claude.json");
        let state = json!({
            "oauthAccount": { "emailAddress": "someone@example.com", "accountUuid": "uuid-1" },
            "cachedUsageUtilization": { "accountUuid": "uuid-1", "fetchedAtMs": 1_900_000_000_000i64,
                "utilization": usage(on(false), json!({ "enabled": true, "used": used(0) })) }
        });
        std::fs::write(&file, state.to_string()).unwrap();
        let r = read(&file).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(r.session.unwrap().used_percent, 100.0);
        assert_eq!(r.extra.unwrap().spent, Some(0.0));
    }

    #[test]
    fn only_the_free_reset_blocks_structure_is_written_down() {
        let u = json!({
            "five_hour": { "utilization": 40 },
            "seven_day_dollars": 12.5,
            "cedar_ember": { "available": 1, "kind": "five_hour", "expires_at": "2026-12-24T23:59:59Z",
                "granted": 1_766_000_000, "owner": "alice", "customer_42": "private-project", "balance": "12345",
                "money": { "amount_minor": 25, "exponent": 2 }, "note": "Happy holidays, someone@example.com",
                "Odd Name!": true, "items": [{ "type": "full" }, { "type": "x" }] },
            "nutmeg_42": { "secret": "alice" },
            "empty_one": null
        });
        let found = layout(&u).unwrap();
        assert_eq!(
            found,
            json!({
                "cedar_ember": { "(name 10)": "true or false", "available": "whole number", "balance": "text", "customer_42": "text",
                    "expires_at": "date", "granted": "whole number", "items": { "list of": { "type": "full" } }, "kind": "five_hour",
                    "money": { "amount_minor": "whole number", "exponent": "whole number" }, "note": "text", "owner": "text" },
                "other blocks": ["nutmeg_42"]
            })
        );
        // Names are kept (the user's choice); values never are.
        let text = found.to_string();
        for private in ["alice", "private-project", "12345", "example.com", "Happy", "25", "1766", "secret"] {
            assert!(!text.contains(private), "{private} in {text}");
        }
        // The same structure with other values and another key order: the same layout.
        let again = json!({ "cedar_ember": { "kind": "five_hour", "available": 0, "expires_at": "2027-01-01T00:00:00Z", "granted": 1,
            "owner": "bob", "customer_42": "x", "balance": "1", "money": { "exponent": 2, "amount_minor": 1 }, "note": "",
            "Odd Name!": false, "items": [{ "type": "full" }] }, "nutmeg_42": {} });
        assert_eq!(layout(&again).unwrap().to_string(), text);
        // Nothing new: nothing to write down.
        assert_eq!(layout(&json!({ "five_hour": {}, "seven_day": {}, "cedar_ember": null })), None);
    }

    #[test]
    fn the_layouts_file_stays_small() {
        // A wide, deep block stops at the node limit, and a line that would
        // still be too long isn't written.
        let wide: serde_json::Map<String, Value> =
            (0..24).map(|i| (format!("field_{i}"), json!({ "a": { "b": [1] }, "c": { "d": [1] }, "e": { "f": [1] }, "g": { "h": [1] } }))).collect();
        let found = layout(&json!({ "cedar_ember": wide })).unwrap();
        let text = found.to_string();
        assert!(text.contains("(more)"), "{text}");
        assert!(text.len() < LINE_MAX_BYTES, "{}", text.len());

        let dir = std::env::temp_dir().join(format!("tknview-layouts-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join(LAYOUTS);
        let one = json!({ "cedar_ember": { "available": "whole number" } });
        assert!(note_layout(&file, &one));
        assert!(!note_layout(&file, &one), "the same layout is written once");
        assert!(note_layout(&file, &json!({ "cedar_ember": { "left": "whole number" } })));
        assert_eq!(std::fs::read_to_string(&file).unwrap().lines().count(), 2);
        // Too long for a line: not written.
        assert!(!note_layout(&file, &json!({ "cedar_ember": { "x": "y".repeat(LINE_MAX_BYTES) } })));
        // A last line cut short is ended first.
        std::fs::write(&file, "{\"seen\":\"cut").unwrap();
        assert!(note_layout(&file, &one));
        assert_eq!(std::fs::read_to_string(&file).unwrap().lines().nth(1).map(|l| l.contains("available")), Some(true));
        // Full: nothing more, even a small line.
        std::fs::write(&file, "x".repeat(LAYOUTS_MAX_BYTES as usize - 10)).unwrap();
        assert!(!note_layout(&file, &json!({ "cedar_ember": { "more": "text" } })));
        assert_eq!(std::fs::metadata(&file).unwrap().len(), LAYOUTS_MAX_BYTES - 10);
        // Bigger than it may be, or not UTF-8: left alone.
        std::fs::write(&file, "x".repeat(LAYOUTS_MAX_BYTES as usize + 100)).unwrap();
        assert!(!note_layout(&file, &json!({ "cedar_ember": { "more": "text" } })));
        std::fs::write(&file, [0xff, 0xfe, 0x00]).unwrap();
        assert!(!note_layout(&file, &json!({ "cedar_ember": { "more": "text" } })));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
