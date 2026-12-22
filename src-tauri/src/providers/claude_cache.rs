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
}
