//! Sample numbers matching the design mockup, for `npm run demo`.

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
        session: Some(Used { used_percent: used, resets_at: Some(now + Duration::minutes(90)) }),
        weekly: Some(Used { used_percent: used / 2.0, resets_at: Some(now + Duration::days(3)) }),
        plan: None,
        free_resets: None,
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
    let w = |used: f64, mins: i64| Some(Used { used_percent: used, resets_at: Some(start + Duration::minutes(mins)) });
    // A second apart, so new accounts are added (and named) in a fixed order.
    let r = |i: i64, provider: &str, email: &str, s, wk| Reading {
        provider: provider.into(),
        email: email.into(),
        source: "demo".into(),
        observed_at: now - Duration::seconds(i),
        session: s,
        weekly: wk,
        plan: None,
        // The sample Codex account has two free resets banked.
        free_resets: (provider == "codex").then(|| crate::model::FreeResets {
            available: 2,
            expires: vec![start + Duration::days(13), start + Duration::days(40)],
        }),
        remote: None,
    };
    vec![
        r(0, "claude", "demo-one@example.com", w(62.0, 135), w(84.0, 3 * 24 * 60 + 200)),
        r(1, "claude", "demo-two@example.com", w(18.0, 250), w(37.0, 5 * 24 * 60 + 90)),
        r(2, "codex", "demo-codex@example.com", w(45.0, 100), w(71.0, 6 * 24 * 60 + 23 * 60)),
    ]
}
