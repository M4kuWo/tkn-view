//! Sample stats for sample-data mode (`npm run demo`): made-up projects and
//! sessions for the sample accounts over the last 30 days. No log is read.

use super::limits::{Observation, Window};
use super::project::Project;
use super::{Event, StatsFile, Tokens};
use chrono::{DateTime, Duration, DurationRound, Utc};

/// The other computer in the sample (named in the window as "Work MacBook").
pub const OTHER_COMPUTER: &str = "sample-mac";

pub fn sample(me: &str, now: DateTime<Utc>) -> StatsFile {
    let mut f = StatsFile::default();
    let accounts = [
        ("claude", "demo-one@example.com", "claude-opus-5-5"),
        ("claude", "demo-two@example.com", "claude-sonnet-5-5"),
        ("codex", "demo-codex@example.com", "gpt-sample"),
    ];
    let projects = [("sample-app", 5u64), ("website", 3), ("api-server", 2), ("notes", 1)];
    let titles = ["Fix the login form", "Add dark mode", "Speed up the build", "Write the release notes", "Tidy the settings page", "Find a flaky test"];
    let mut seed: u64 = 7;
    let mut rnd = |n: u64| {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (seed >> 33) % n.max(1)
    };
    let start = (now - Duration::days(30)).duration_trunc(Duration::hours(1)).unwrap_or(now);
    let mut session_no = 0;
    for (ai, (provider, email, model)) in accounts.iter().enumerate() {
        let account = crate::providers::account_id(provider, email);
        let mut t = start + Duration::hours(ai as i64 * 3);
        while t < now {
            // A working session: a project, an hour or two of replies.
            // Projects by weight: sample-app most often, notes least.
            let mut pick = rnd(projects.iter().map(|(_, w)| w).sum());
            let (name, weight) = *projects.iter().find(|(_, w)| if pick < *w { true } else { pick -= w; false }).unwrap_or(&projects[0]);
            session_no += 1;
            let session = format!("sample-{session_no}");
            if *provider == "claude" {
                f.stats.set_title(&session, titles[session_no % titles.len()]);
            }
            let computer = if rnd(3) == 0 { OTHER_COMPUTER } else { me };
            let replies = 6 + rnd(30) * weight;
            for r in 0..replies {
                let at = t + Duration::minutes((r * 4) as i64);
                if at >= now {
                    break;
                }
                let e = Event {
                    provider: if *provider == "claude" { "claude" } else { "codex" },
                    at,
                    key: format!("{session}:{r}"),
                    session: session.clone(),
                    cwd: None,
                    project: None,
                    model: if rnd(5) == 0 && *provider == "claude" { "claude-haiku-5-5".into() } else { model.to_string() },
                    effort: Some(["medium", "high", "xhigh"][rnd(3) as usize].into()),
                    tokens: Tokens {
                        input: 200 + rnd(3_000),
                        output: 300 + rnd(4_000),
                        cache_write_5m: rnd(20_000),
                        cache_write_1h: 0,
                        cache_read: 20_000 + rnd(120_000),
                        reasoning: rnd(1_500),
                    },
                };
                let p = Project { id: format!("example.com/sample/{name}"), label: name.to_string() };
                f.stats.add(&e, &account, computer, &p);
            }
            t += Duration::hours(4 + rnd(14) as i64);
        }
    }
    sample_readings(&mut f, now);
    super::shares::work_out(&mut f.stats, &mut f.limits, now);
    f.stats.compact(now);
    f
}

/// Limit readings for the sample cards' current and earlier windows, every
/// 15 minutes: most of each rise follows the sample replies, the rest comes
/// at quiet times (as claude.ai use would), so windows show some
/// Unattributed. The sample Codex account moved from plus to pro this week.
fn sample_readings(f: &mut StatsFile, now: DateTime<Utc>) {
    for r in crate::providers::demo::readings() {
        let account = crate::providers::account_id(&r.provider, &r.email);
        for (window, used, minutes, earlier) in [(Window::Session, &r.session, 5 * 60, 3), (Window::Weekly, &r.weekly, 7 * 24 * 60, 4)] {
            let Some(used) = used else { continue };
            let Some(resets) = used.resets_at else { continue };
            for back in 0..=earlier {
                let end = resets - Duration::minutes(minutes * back);
                let start = end - Duration::minutes(minutes);
                let last = end.min(now);
                let target = if back == 0 { used.used_percent } else { 55.0 + ((back * 17) % 35) as f64 };
                let plan = (r.provider == "codex").then(|| if back == 0 { "pro" } else { "plus" }.to_string());
                let slices: Vec<(DateTime<Utc>, f64)> = f
                    .stats
                    .slices
                    .iter()
                    .filter(|(k, _)| k.account == account && k.start >= start && k.start < last)
                    .map(|(k, v)| (k.start, if v.cost > 0.0 { v.cost } else { v.tokens.total() as f64 }))
                    .collect();
                let all: f64 = slices.iter().map(|(_, w)| w).sum();
                let span = (last - start).num_seconds().max(1) as f64;
                let mut t = start + Duration::minutes(15);
                while t <= last {
                    let done: f64 = slices.iter().filter(|(s, _)| *s < t).map(|(_, w)| w).sum();
                    let by_use = if all > 0.0 { done / all } else { 0.0 };
                    let by_time = (t - start).num_seconds() as f64 / span;
                    f.limits.add(Observation {
                        provider: r.provider.clone(),
                        account: account.clone(),
                        window,
                        used_percent: ((0.8 * by_use + 0.2 * by_time) * target * 10.0).round() / 10.0,
                        resets_at: Some(end),
                        at: t,
                        source: "demo".into(),
                        session: String::new(),
                        plan: plan.clone(),
                    });
                    t += Duration::minutes(15);
                }
            }
        }
    }
}
