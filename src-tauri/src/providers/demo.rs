//! Sample numbers for `npm run demo`: one developer's day (a work and a
//! personal Claude, plus Codex), the same story as the pages' previews.

use super::{Reading, Used};
use chrono::{Duration, Utc};

/// Test runs only (`config::test_dir`): one more account from
/// `TKN_TEST_ACCOUNT` ("provider:email:session %"), shared like a real one
/// (sample accounts never are), so two test copies can sync numbers.
pub fn test_reading() -> Option<Reading> {
    crate::config::test_dir()?;
    let spec = std::env::var("TKN_TEST_ACCOUNT").ok()?;
    let mut parts = spec.splitn(3, ':');
    let (provider, email, used) = (parts.next()?, parts.next()?, parts.next()?.parse::<f64>().ok()?);
    let now = Utc::now();
    Some(Reading {
        provider: provider.into(),
        email: email.into(),
        source: "test".into(),
        observed_at: now,
        session: Some(Used { used_percent: used, resets_at: Some(now + Duration::minutes(90)), raised_at: None }),
        weekly: Some(Used { used_percent: used / 2.0, resets_at: Some(now + Duration::days(3)), raised_at: None }),
        plan: None,
        free_resets: None,
        extra: None,
        remote: None,
    })
}

/// When the sample windows reset: fixed from the app's start, so a window
/// stays the same window while the app runs (Stats matches readings by it).
fn started() -> chrono::DateTime<Utc> {
    static START: std::sync::OnceLock<chrono::DateTime<Utc>> = std::sync::OnceLock::new();
    *START.get_or_init(Utc::now)
}

pub fn readings() -> Vec<Reading> {
    let now = Utc::now();
    let start = started();
    let w = |used: f64, mins: i64| Some(Used { used_percent: used, resets_at: Some(start + Duration::minutes(mins)), raised_at: None });
    // A second apart, so new accounts are added (and named) in a fixed order.
    let r = |i: i64, provider: &str, email: &str, s, wk| Reading {
        provider: provider.into(),
        email: email.into(),
        source: "demo".into(),
        observed_at: now - Duration::seconds(i),
        session: s,
        weekly: wk,
        plan: None,
        // The sample Codex account has a free reset banked.
        free_resets: (provider == "codex").then(|| crate::model::FreeResets {
            available: 1,
            expires: vec![start + Duration::days(13)],
        }),
        extra: None,
        remote: None,
    };
    vec![
        // Work: a busy week; Personal: evenings and weekends; Codex: near its weekly limit.
        r(0, "claude", "demo-one@example.com", w(38.0, 110), w(62.0, 2 * 24 * 60 + 23 * 60 + 50)),
        r(1, "claude", "demo-two@example.com", w(13.0, 200), w(29.0, 5 * 24 * 60 + 90)),
        r(2, "codex", "demo-codex@example.com", w(56.0, 100), w(83.0, 2 * 24 * 60 + 6 * 60 + 20)),
    ]
}

/// `npm run demo` only (not test runs): a Claude account past its 5-hour
/// limit and working on extra usage (no cap), so that card can be looked at
/// without spending any.
pub fn extra_reading() -> Reading {
    let start = started();
    Reading {
        provider: "claude".into(),
        email: "demo-extra@example.com".into(),
        source: "demo".into(),
        observed_at: Utc::now() - Duration::seconds(3),
        session: Some(Used { used_percent: 100.0, resets_at: Some(start + Duration::minutes(70)), raised_at: None }),
        weekly: Some(Used { used_percent: 64.0, resets_at: Some(start + Duration::days(4)), raised_at: None }),
        plan: None,
        free_resets: None,
        extra: Some(crate::model::Extra {
            enabled: true,
            currency: "USD".into(),
            spent: Some(4.2),
            limit: None,
            used_percent: None,
            limit_reached: false,
            // Sample estimates, so every display mode has something to show.
            week_points_per_dollar: Some(1.2),
            tokens_per_dollar: Some(800_000.0),
        }),
        remote: None,
    }
}

/// `npm run demo` only (not test runs): a pay-per-use account with six
/// weeks of made-up spend, so the card can be looked at without a key.
pub fn spend() -> super::push_files::SpendRecord {
    let today = chrono::Local::now().date_naive();
    let days = (0..42)
        .map(|i| {
            let d = today - chrono::Duration::days(i);
            // Weekdays more than weekends, a little different each day.
            let weekend = matches!(chrono::Datelike::weekday(&d), chrono::Weekday::Sat | chrono::Weekday::Sun);
            let base = if weekend { 0.6 } else { 3.2 };
            (d, base + ((i * 37) % 11) as f64 * 0.21)
        })
        .collect();
    super::push_files::SpendRecord {
        identity: "demo-api@example.com".into(),
        config_dir: None,
        days,
        updated_at: Utc::now() - Duration::minutes(3),
    }
}
