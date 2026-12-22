//! Heads-ups that the numbers may be going wrong because a provider changed
//! something: Claude Code or Codex writing their logs differently, a new
//! model the price table doesn't know, or limit readings that stopped while
//! the tool is still in use. Shown in the Stats window; each one says what
//! is affected and that an update of TKN View may be needed.

use super::limits::History;
use super::scan::ScanState;
use super::sync::OWN_SOURCES;
use super::Stats;
use chrono::{DateTime, Duration, Local, Utc};
use std::collections::BTreeSet;

/// Unreadable lines are kept this long.
pub const UNREADABLE_DAYS: i64 = 7;
/// At most this many unreadable lines are kept (plenty to raise the flag).
pub const UNREADABLE_MAX: usize = 500;
/// Fewer unreadable lines than this in a week can be a one-off (a crash
/// mid-write): no heads-up.
const UNREADABLE_FLAG: usize = 3;
/// A tool used this much on this computer in `QUIET_HOURS` should have
/// sent at least one limit reading.
const QUIET_REPLIES: u64 = 10;
const QUIET_HOURS: i64 = 48;
/// Unpriced models are looked for in this many days.
const UNPRICED_DAYS: i64 = 30;

fn tool(provider: &str) -> &'static str {
    match provider {
        "claude" => "Claude Code",
        "codex" => "Codex",
        _ => "the tool",
    }
}

/// The heads-ups for one account's Stats, most serious first.
pub fn notices(stats: &Stats, limits: &History, scan: &ScanState, provider: &str, account: &str, me: &str, now: DateTime<Utc>) -> Vec<String> {
    let mut out = vec![];
    let tool = tool(provider);

    // 1. Lines that should have been readable and weren't.
    let since = (now - Duration::days(UNREADABLE_DAYS)).timestamp();
    let bad = scan.unreadable.values().filter(|(p, t)| p == provider && *t >= since).count();
    if bad >= UNREADABLE_FLAG {
        out.push(format!(
            "{bad} lines of {tool}'s logs from the last week couldn't be read, so their replies aren't counted. {tool} may have changed how it writes its logs: TKN View may need an update."
        ));
    }

    // 2. Limit readings stopped while the tool is in use on this computer.
    let recent = now - Duration::hours(QUIET_HOURS);
    let used: u64 = stats
        .slices
        .iter()
        .filter(|(k, _)| k.provider == provider && k.account == account && k.computer == me && !k.day && k.start >= recent)
        .map(|(_, v)| v.replies)
        .sum();
    let own = |o: &&super::limits::Observation| o.provider == provider && o.account == account && OWN_SOURCES.contains(&o.source.as_str());
    let last = limits.observations.iter().filter(own).map(|o| o.at).max();
    if let Some(last) = last.filter(|t| *t < recent) {
        if used >= QUIET_REPLIES {
            let when = last.with_timezone(&Local).format("%b %-d, %H:%M");
            let how = if provider == "claude" {
                "Its status line may have changed, or the TKN View hook was removed (the desktop app's Code tab never sends readings, so this is expected if you used only that)"
            } else {
                "Codex may have changed how it reports them"
            };
            out.push(format!(
                "{tool} was used on this computer in the last two days ({used} replies), but no limit reading came from it since {when}. {how}. Until readings come back, shares of the limit are estimated."
            ));
        }
    }

    // 3. Models with no list price (Codex has none by design).
    if provider == "claude" {
        let from = now - Duration::days(UNPRICED_DAYS);
        let models: BTreeSet<&str> = stats
            .slices
            .iter()
            .filter(|(k, v)| k.provider == provider && k.account == account && k.start >= from && v.unpriced > 0)
            .map(|(k, _)| k.model.as_str())
            .collect();
        if !models.is_empty() {
            let list = models.into_iter().take(3).collect::<Vec<_>>().join(", ");
            out.push(format!(
                "No list price for {list} yet: its replies have no cost, and their share of the limit leans on tokens. A new model? TKN View needs an update to price it."
            ));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stats::limits::{Observation, Window};
    use crate::stats::{project::Project, Event, Tokens};

    fn now() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-12-14T12:00:00Z").unwrap().with_timezone(&Utc)
    }

    fn reply(stats: &mut Stats, hours_ago: i64, model: &str, n: usize) {
        for i in 0..n {
            let e = Event {
                provider: "claude",
                at: now() - Duration::hours(hours_ago) + Duration::seconds(i as i64),
                key: format!("claude:m{hours_ago}-{i}"),
                session: "s-1".into(),
                cwd: None,
                project: None,
                model: model.into(),
                effort: None,
                tokens: Tokens { input: 10, output: 100, ..Default::default() },
            };
            stats.add(&e, "acc", "pc", &Project { id: "p".into(), label: "app".into() });
        }
    }

    fn reading(limits: &mut History, hours_ago: i64, source: &str) {
        limits.add(Observation {
            provider: "claude".into(),
            account: "acc".into(),
            window: Window::Weekly,
            used_percent: 10.0,
            resets_at: Some(now() + Duration::days(3)),
            at: now() - Duration::hours(hours_ago),
            source: source.into(),
            session: String::new(),
            plan: None,
            raised_at: None,
        });
    }

    #[test]
    fn all_well_says_nothing() {
        let (mut stats, mut limits) = (Stats::default(), History::default());
        reply(&mut stats, 2, "claude-opus-5-5", 20);
        reading(&mut limits, 1, "statusline");
        reading(&mut limits, 100, "statusline");
        assert!(notices(&stats, &limits, &ScanState::default(), "claude", "acc", "pc", now()).is_empty());
    }

    #[test]
    fn unreadable_lines_in_the_last_week_raise_a_flag_from_three_on() {
        let (stats, limits) = (Stats::default(), History::default());
        let mut scan = ScanState::default();
        let at = (now() - Duration::hours(5)).timestamp();
        scan.unreadable.insert("a".into(), ("claude".into(), at));
        scan.unreadable.insert("b".into(), ("claude".into(), at));
        scan.unreadable.insert("c".into(), ("codex".into(), at)); // another tool's
        scan.unreadable.insert("d".into(), ("claude".into(), (now() - Duration::days(8)).timestamp())); // too old
        assert!(notices(&stats, &limits, &scan, "claude", "acc", "pc", now()).is_empty());
        scan.unreadable.insert("e".into(), ("claude".into(), at));
        let n = notices(&stats, &limits, &scan, "claude", "acc", "pc", now());
        assert_eq!(n.len(), 1);
        assert!(n[0].starts_with("3 lines of Claude Code's logs"), "{}", n[0]);
    }

    #[test]
    fn readings_that_stopped_while_the_tool_is_used_here_raise_a_flag() {
        let (mut stats, mut limits) = (Stats::default(), History::default());
        reading(&mut limits, 72, "statusline");
        reading(&mut limits, 10, "statusline@remote"); // another computer's: not this one's
        reply(&mut stats, 5, "claude-opus-5-5", 9);
        assert!(notices(&stats, &limits, &ScanState::default(), "claude", "acc", "pc", now()).is_empty()); // too little use
        reply(&mut stats, 3, "claude-opus-5-5", 1);
        let n = notices(&stats, &limits, &ScanState::default(), "claude", "acc", "pc", now());
        assert_eq!(n.len(), 1);
        assert!(n[0].contains("(10 replies), but no limit reading came from it since"), "{}", n[0]);
        assert!(n[0].contains("status line"));
        // Another computer's use doesn't count; nor does never having had readings.
        assert!(notices(&stats, &limits, &ScanState::default(), "claude", "acc", "mac", now()).is_empty());
        assert!(notices(&stats, &History::default(), &ScanState::default(), "claude", "acc", "pc", now()).is_empty());
    }

    #[test]
    fn a_model_without_a_price_is_named() {
        let (mut stats, mut limits) = (Stats::default(), History::default());
        reading(&mut limits, 1, "statusline");
        reply(&mut stats, 2, "claude-opus-9", 1);
        reply(&mut stats, 3, "claude-opus-5-5", 1);
        let n = notices(&stats, &limits, &ScanState::default(), "claude", "acc", "pc", now());
        assert_eq!(n.len(), 1);
        assert!(n[0].starts_with("No list price for claude-opus-9 yet"), "{}", n[0]);
        assert!(notices(&stats, &limits, &ScanState::default(), "codex", "acc", "pc", now()).is_empty());
    }
}
