//! Sample stats for sample-data mode (`npm run demo`): one developer's last
//! 30 days (work projects on weekdays, home projects in the evenings and at
//! weekends) for the sample accounts. Made up; no log is read.

use super::limits::{Observation, ResetSeen, Window};
use super::project::Project;
use super::{Event, StatsFile, Tokens};
use chrono::{DateTime, Datelike, Duration, DurationRound, Timelike, Utc};

/// The other computer in the sample (named in the window as "Work MacBook").
pub const OTHER_COMPUTER: &str = "sample-mac";

pub fn sample(me: &str, now: DateTime<Utc>) -> StatsFile {
    let mut f = StatsFile::default();
    // Each account: its model, its projects (name, how often) and when its
    // owner works (local hours, and whether weekends count).
    struct Who {
        provider: &'static str,
        email: &'static str,
        model: &'static str,
        projects: &'static [(&'static str, u64)],
        hours: (u32, u32),
        weekends: bool,
    }
    let accounts = [
        Who { provider: "claude", email: "demo-one@example.com", model: "claude-opus-5-5", projects: &[("invoice-api", 5), ("customer-portal", 3)], hours: (9, 18), weekends: false },
        Who { provider: "claude", email: "demo-two@example.com", model: "claude-sonnet-5-5", projects: &[("home-automation", 3), ("dotfiles", 1)], hours: (19, 23), weekends: true },
        Who { provider: "codex", email: "demo-codex@example.com", model: "gpt-5-codex", projects: &[("invoice-api", 3), ("customer-portal", 2)], hours: (10, 17), weekends: false },
    ];
    let titles = |project: &str| -> &'static [&'static str] {
        match project {
            "invoice-api" => &["Fix the flaky checkout test", "Add CSV export to reports", "Review the payments PR", "Retry failed webhooks", "Upgrade the database driver"],
            "customer-portal" => &["Dark mode for the dashboard", "Speed up the search page", "Fix the date picker on Safari", "Add a billing history page"],
            "home-automation" => &["Porch lights at sunset", "Read the boiler's temperature", "Notify me when the washer is done"],
            _ => &["Tidy the shell prompt", "Sync the editor settings"],
        }
    };
    let mut seed: u64 = 7;
    let mut rnd = |n: u64| {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (seed >> 33) % n.max(1)
    };
    let start = (now - Duration::days(30)).duration_trunc(Duration::hours(1)).unwrap_or(now);
    let mut session_no = 0;
    for (ai, who) in accounts.iter().enumerate() {
        let account = crate::providers::account_id(who.provider, who.email);
        let mut t = start + Duration::hours(ai as i64 * 3);
        while t < now {
            // Only in the owner's hours: move to the next start of them.
            let local = t.with_timezone(&chrono::Local);
            let weekend = matches!(local.weekday(), chrono::Weekday::Sat | chrono::Weekday::Sun);
            let (from, to) = who.hours;
            if local.hour() < from || local.hour() >= to || (weekend && !who.weekends) {
                let next = if local.hour() < from { local } else { local + Duration::days(1) };
                let at = next.date_naive().and_hms_opt(from, (rnd(4) * 15) as u32, 0).and_then(|d| d.and_local_timezone(chrono::Local).single());
                t = at.map(|d| d.with_timezone(&Utc)).unwrap_or(t + Duration::hours(1)).max(t + Duration::minutes(1));
                continue;
            }
            // A working session: a project, an hour or two of replies.
            let mut pick = rnd(who.projects.iter().map(|(_, w)| w).sum());
            let (name, weight) = *who.projects.iter().find(|(_, w)| if pick < *w { true } else { pick -= w; false }).unwrap_or(&who.projects[0]);
            session_no += 1;
            let session = format!("sample-{session_no}");
            // Codex sessions have no titles here; one Claude session in seven is untitled.
            if who.provider == "claude" && session_no % 7 != 0 {
                let list = titles(name);
                f.stats.set_title(&session, list[session_no % list.len()]);
            }
            let computer = if rnd(4) == 0 { OTHER_COMPUTER } else { me };
            let replies = 6 + rnd(12) * weight;
            for r in 0..replies {
                let at = t + Duration::minutes((r * 4) as i64);
                if at >= now {
                    break;
                }
                let e = Event {
                    provider: if who.provider == "claude" { "claude" } else { "codex" },
                    at,
                    key: format!("{session}:{r}"),
                    session: session.clone(),
                    cwd: None,
                    project: None,
                    model: if rnd(6) == 0 && who.provider == "claude" { "claude-haiku-5-5".into() } else { who.model.to_string() },
                    effort: Some(["medium", "high", "high", "xhigh"][rnd(4) as usize].into()),
                    tokens: Tokens {
                        input: 200 + rnd(3_000),
                        output: 300 + rnd(4_000),
                        cache_write_5m: rnd(20_000),
                        cache_write_1h: 0,
                        cache_read: 20_000 + rnd(120_000),
                        reasoning: rnd(1_500),
                    },
                };
                let owner = if ai == 1 { "me" } else { "acme" };
                let p = Project { id: format!("example.com/{owner}/{name}"), label: name.to_string() };
                f.stats.add(&e, &account, computer, &p);
            }
            t += Duration::minutes(30 + (replies * 4) as i64 + rnd(150) as i64);
        }
    }
    sample_readings(&mut f, now);
    super::shares::work_out(&mut f.stats, &mut f.limits, now);
    f.stats.compact(now, &f.limits);
    f
}

/// Limit readings for the sample cards' current and earlier windows, every
/// 15 minutes: most of each rise follows the sample replies, the rest comes
/// at quiet times (as claude.ai use would), so windows show some
/// Unattributed. The sample Codex account moved from plus to pro this week,
/// and used a free reset halfway through the week two weeks back.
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
                let used_at = |t: DateTime<Utc>| {
                    let done: f64 = slices.iter().filter(|(s, _)| *s < t).map(|(_, w)| w).sum();
                    let by_use = if all > 0.0 { done / all } else { 0.0 };
                    let by_time = (t - start).num_seconds() as f64 / span;
                    ((0.8 * by_use + 0.2 * by_time) * target * 10.0).round() / 10.0
                };
                // (A free reset: from here the week counts from nothing again.)
                let reset = (r.provider == "codex" && window == Window::Weekly && back == 2).then(|| (start + (last - start) / 2).duration_trunc(Duration::minutes(15)).unwrap_or(start));
                if let Some(at) = reset {
                    for (seen, available) in [(at - Duration::minutes(15), 2), (at + Duration::minutes(15), 1)] {
                        f.limits.note_free_resets(ResetSeen { provider: r.provider.clone(), account: account.clone(), at: seen, available, expires: vec![] });
                    }
                }
                let mut t = start + Duration::minutes(15);
                while t <= last {
                    let used_percent = match reset {
                        Some(at) if t > at => ((used_at(t) - used_at(at)).max(0.0) * 10.0).round() / 10.0,
                        _ => used_at(t),
                    };
                    f.limits.add(Observation {
                        provider: r.provider.clone(),
                        account: account.clone(),
                        window,
                        used_percent,
                        resets_at: Some(end),
                        at: t,
                        source: "demo".into(),
                        session: String::new(),
                        plan: plan.clone(),
                        raised_at: None,
                    });
                    t += Duration::minutes(15);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sample_codex_account_used_a_free_reset_two_weeks_back() {
        let f = sample("pc", Utc::now());
        let used: Vec<_> = f.limits.windows.iter().filter(|w| w.provider == "codex" && w.window == Window::Weekly).flat_map(|w| w.resets_used.clone()).collect();
        assert_eq!(used.len(), 1, "{used:?}");
        assert!(!used[0].guessed, "seen from the count going down");
    }
}
