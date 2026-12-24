//! History of limit readings, for "share of the limit": every reading of an
//! account's 5-hour and weekly windows, each with its own time, from
//! wherever it came (status line, Codex's logs, the app's own checks,
//! another computer). A window is identified by its reset time, so a reset
//! is a new window, not a drop.

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Window {
    Session,
    Weekly,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Observation {
    pub provider: String,
    /// The account's opaque id; "" until the session it came from is
    /// matched to an account.
    pub account: String,
    pub window: Window,
    pub used_percent: f64,
    pub resets_at: Option<DateTime<Utc>>,
    /// When the reading was true (not when it arrived).
    pub at: DateTime<Utc>,
    /// "codex-log", "statusline", "usage-cache", "codex-app-server", "relay", ...
    pub source: String,
    /// For readings from a log: its session, so an unmatched reading can
    /// be given to its account later.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub session: String,
    /// The plan, when the source says (Codex does; Claude's sources don't).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<String>,
    /// The limit grew inside this window at this time (`providers::RAISE_POINTS`):
    /// the window's usage starts over from this reading, and readings from
    /// before the raise that arrive later are old.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raised_at: Option<DateTime<Utc>>,
}

/// One window of one account, kept for good once worked out (`shares`):
/// the detailed readings go after `KEEP_DAYS`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WindowSummary {
    pub provider: String,
    pub account: String,
    pub window: Window,
    pub start: DateTime<Utc>,
    pub resets_at: DateTime<Utc>,
    /// How much of the limit the window used (so far): the highest reading,
    /// plus what was used before each free reset in it (so more than 100
    /// can be used without running out: see `full_at`).
    pub used: f64,
    pub unattributed: f64,
    /// Of `used`, what was given to replies by estimate (across gaps in
    /// the readings: `shares::Rates`).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub estimated: f64,
    pub readings: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<String>,
    /// The first reading that found the limit used up (`FULL`). None: it
    /// never ran out, or the window was summed up before this was kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full_at: Option<DateTime<Utc>>,
    /// When the limit grew inside the window (`providers::RAISE_POINTS`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raised_at: Option<DateTime<Utc>>,
    /// When free resets were used in it, oldest first: usage started over
    /// from each (a raised limit is `raised_at`, not one of these).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub resets_used: Vec<ResetUsed>,
    /// The window ended before its reset time: the next one began early
    /// (a 5-hour reset used). None: it ran to `resets_at`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<DateTime<Utc>>,
}

/// A free reset used inside a window.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResetUsed {
    pub at: DateTime<Utc>,
    /// Taken from the readings alone (usage fell to almost nothing, or the
    /// next window began early), not from the count of free resets going
    /// down.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub guessed: bool,
}

impl WindowSummary {
    /// When the window really ended (or ends).
    pub fn end(&self) -> DateTime<Utc> {
        self.ended_at.unwrap_or(self.resets_at)
    }

    /// When the limit had room again after it ran out at `full`: the limit
    /// raised, a free reset used, or the window's end.
    pub fn room_after(&self, full: DateTime<Utc>) -> DateTime<Utc> {
        self.raised_at.into_iter().chain(self.resets_used.iter().map(|r| r.at)).filter(|t| *t > full).min().map_or(self.end(), |t| t.min(self.end()))
    }
}

/// What a source said about an account's free resets, unchanged from
/// `from` to `to` (readings that agree extend the stretch).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResetCount {
    pub provider: String,
    pub account: String,
    pub from: DateTime<Utc>,
    pub to: DateTime<Utc>,
    pub available: u32,
    /// When the available ones expire, soonest first (as the source says).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub expires: Vec<DateTime<Utc>>,
}

/// One reading of an account's free resets (`model::FreeResets`), for
/// `History::note_free_resets`.
#[derive(Debug, Clone, PartialEq)]
pub struct ResetSeen {
    pub provider: String,
    pub account: String,
    pub at: DateTime<Utc>,
    pub available: u32,
    pub expires: Vec<DateTime<Utc>>,
}

/// A reading at least this high means the limit is used up.
pub const FULL: f64 = 99.5;

fn is_zero(x: &f64) -> bool {
    *x == 0.0
}

/// The plan an account was seen on from `at` (kept for good).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlanChange {
    pub provider: String,
    pub account: String,
    pub at: DateTime<Utc>,
    pub plan: String,
}

/// Detailed readings older than this are dropped; their windows are summed
/// up in `windows` before (shares are worked out up to `DETAIL_DAYS`).
pub const KEEP_DAYS: i64 = 42;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct History {
    pub observations: Vec<Observation>,
    pub windows: Vec<WindowSummary>,
    pub plans: Vec<PlanChange>,
    /// Free resets seen per account, oldest first: where the count goes
    /// down (and no reset expired), one was used.
    pub free_resets: Vec<ResetCount>,
}

impl History {
    /// Add a reading unless the same one is already there. Kept sorted by time.
    /// A run of equal readings from one source keeps only its first and last
    /// (a check every minute that finds nothing new adds nothing), yet still
    /// says until when the number didn't move.
    pub fn add(&mut self, o: Observation) {
        if let Some(plan) = o.plan.clone().filter(|p| !p.is_empty() && !o.account.is_empty()) {
            self.note_plan(&o.provider, &o.account, o.at, plan);
        }
        let series = |x: &Observation| x.provider == o.provider && x.account == o.account && x.window == o.window && x.source == o.source;
        if self.observations.iter().any(|x| series(x) && x.at == o.at) {
            return;
        }
        // (Readings from a log keep their session, which may still be given
        // to an account: those are all kept.)
        let equal = |x: &Observation| x.used_percent == o.used_percent && x.resets_at == o.resets_at && x.raised_at == o.raised_at && x.session.is_empty() && o.session.is_empty();
        let mut mine = self.observations.iter().enumerate().rev().filter(|(_, x)| series(x));
        if let (Some((last, l)), Some((_, before))) = (mine.next(), mine.next()) {
            if l.at < o.at && equal(l) && equal(before) {
                self.observations.remove(last);
            }
        }
        let pos = self.observations.partition_point(|x| x.at <= o.at);
        self.observations.insert(pos, o);
    }

    /// Give a session's unmatched readings to the account it turned out to be.
    pub fn assign_session(&mut self, provider: &str, session: &str, account: &str) {
        for o in &mut self.observations {
            if o.account.is_empty() && o.provider == provider && o.session == session {
                o.account = account.to_string();
            }
        }
        let plans: Vec<(DateTime<Utc>, String)> = self
            .observations
            .iter()
            .filter(|o| o.account == account && o.provider == provider && o.session == session)
            .filter_map(|o| o.plan.clone().map(|p| (o.at, p)))
            .collect();
        for (at, plan) in plans {
            self.note_plan(provider, account, at, plan);
        }
    }

    pub fn prune(&mut self, now: DateTime<Utc>) {
        let cutoff = now - Duration::days(KEEP_DAYS);
        self.observations.retain(|o| o.at >= cutoff);
        // (The newest stretch of each account stays: the next reading is
        // compared with it.)
        let mut newest: BTreeMap<(String, String), DateTime<Utc>> = BTreeMap::new();
        for c in &self.free_resets {
            let e = newest.entry((c.provider.clone(), c.account.clone())).or_insert(c.from);
            *e = (*e).max(c.from);
        }
        self.free_resets.retain(|c| c.to >= cutoff || newest.get(&(c.provider.clone(), c.account.clone())) == Some(&c.from));
    }

    /// Keep a reading of an account's free resets: a stretch of equal
    /// counts grows; a different count starts a new stretch. Readings
    /// arriving out of order go where they belong.
    pub fn note_free_resets(&mut self, r: ResetSeen) {
        if r.account.is_empty() {
            return;
        }
        let mine = |c: &ResetCount| c.provider == r.provider && c.account == r.account;
        let same = |c: &ResetCount| c.available == r.available && c.expires == r.expires;
        if self.free_resets.iter().any(|c| mine(c) && c.from <= r.at && r.at <= c.to && same(c)) {
            return;
        }
        // The stretch just before (and just after) this reading.
        let before = self.free_resets.iter().rposition(|c| mine(c) && c.from <= r.at);
        let after = self.free_resets.iter().position(|c| mine(c) && c.from > r.at);
        match (before, after) {
            // Inside a stretch with another count: a lone odd reading isn't
            // allowed to split it (sources agree; this is one late answer).
            (Some(b), _) if self.free_resets[b].to > r.at => {}
            (Some(b), _) if same(&self.free_resets[b]) => self.free_resets[b].to = r.at,
            (_, Some(a)) if same(&self.free_resets[a]) => self.free_resets[a].from = r.at,
            _ => {
                let pos = self.free_resets.partition_point(|c| c.from <= r.at);
                self.free_resets.insert(
                    pos,
                    ResetCount { provider: r.provider, account: r.account, from: r.at, to: r.at, available: r.available, expires: r.expires },
                );
            }
        }
    }

    /// When a free reset of this account was used: each (after, by) says
    /// one was used after the first time and by the second (the count went
    /// down between two readings, by more than the resets that expired in
    /// between).
    pub fn resets_used(&self, provider: &str, account: &str) -> Vec<(DateTime<Utc>, DateTime<Utc>)> {
        let mine: Vec<&ResetCount> = self.free_resets.iter().filter(|c| c.provider == provider && c.account == account).collect();
        mine.windows(2)
            .filter(|p| {
                let (a, b) = (p[0], p[1]);
                let expired = a.expires.iter().filter(|e| **e > a.to && **e <= b.from).count() as u32;
                a.available > b.available && a.available - b.available > expired
            })
            .map(|p| (p[0].to, p[1].from))
            .collect()
    }

    /// Whether this account's free resets are known on both sides of `at`
    /// and didn't go down across it (so a fall in usage there wasn't one).
    pub fn no_reset_used_around(&self, provider: &str, account: &str, at: DateTime<Utc>) -> bool {
        let mine: Vec<&ResetCount> = self.free_resets.iter().filter(|c| c.provider == provider && c.account == account).collect();
        let before = mine.iter().rev().find(|c| c.from <= at);
        let after = mine.iter().find(|c| c.to >= at);
        matches!((before, after), (Some(b), Some(a)) if b.available <= a.available)
    }

    /// Keep a plan change (the first reading of a new plan; a late reading
    /// of an older time goes in its place).
    fn note_plan(&mut self, provider: &str, account: &str, at: DateTime<Utc>, plan: String) {
        let mine = |c: &&PlanChange| c.provider == provider && c.account == account;
        let before = self.plans.iter().filter(mine).filter(|c| c.at <= at).last().map(|c| c.plan.clone());
        if before.as_deref() == Some(plan.as_str()) {
            return;
        }
        // The same plan just after: it started earlier than thought.
        if let Some(i) = self.plans.iter().position(|c| c.provider == provider && c.account == account && c.at > at) {
            if self.plans[i].plan == plan {
                self.plans[i].at = at;
                return;
            }
        }
        let pos = self.plans.partition_point(|c| c.at <= at);
        self.plans.insert(pos, PlanChange { provider: provider.into(), account: account.into(), at, plan });
    }

    /// Keep (or replace) a window's summary.
    pub fn set_window(&mut self, w: WindowSummary) {
        match self.windows.iter_mut().find(|x| x.provider == w.provider && x.account == w.account && x.window == w.window && x.start == w.start) {
            Some(x) => *x = w,
            None => {
                let pos = self.windows.partition_point(|x| x.start <= w.start);
                self.windows.insert(pos, w);
            }
        }
    }

    /// One account's windows of one kind, oldest first.
    pub fn windows_of<'a>(&'a self, provider: &'a str, account: &'a str, window: Window) -> impl Iterator<Item = &'a WindowSummary> + 'a {
        self.windows.iter().filter(move |w| w.provider == provider && w.account == account && w.window == window)
    }

    /// One account's plan changes, oldest first.
    pub fn plans_of<'a>(&'a self, provider: &'a str, account: &'a str) -> impl Iterator<Item = &'a PlanChange> + 'a {
        self.plans.iter().filter(move |c| c.provider == provider && c.account == account)
    }

    /// One account's readings of one window, oldest first.
    pub fn series<'a>(&'a self, provider: &'a str, account: &'a str, window: Window) -> impl Iterator<Item = &'a Observation> + 'a {
        self.observations.iter().filter(move |o| o.provider == provider && o.account == account && o.window == window)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(s: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
    }

    fn obs(at: &str, used: f64, account: &str, session: &str) -> Observation {
        Observation {
            provider: "codex".into(),
            account: account.into(),
            window: Window::Session,
            used_percent: used,
            resets_at: Some(t("2026-12-13T15:00:00Z")),
            at: t(at),
            source: "codex-log".into(),
            session: session.into(),
            plan: None,
            raised_at: None,
        }
    }

    #[test]
    fn readings_stay_in_time_order_without_repeats() {
        let mut h = History::default();
        h.add(obs("2026-12-13T10:05:00Z", 5.0, "a", ""));
        h.add(obs("2026-12-13T10:00:00Z", 3.0, "a", "")); // arrived late
        h.add(obs("2026-12-13T10:05:00Z", 5.0, "a", "")); // the same again
        let used: Vec<f64> = h.series("codex", "a", Window::Session).map(|o| o.used_percent).collect();
        assert_eq!(used, vec![3.0, 5.0]);
        assert_eq!(h.series("codex", "a", Window::Weekly).count(), 0);
    }

    #[test]
    fn a_run_of_equal_readings_keeps_its_first_and_last() {
        let mut h = History::default();
        for (at, used) in [("10:00", 5.0), ("10:01", 5.0), ("10:02", 5.0), ("10:03", 5.0), ("10:04", 6.0), ("10:05", 6.0)] {
            h.add(obs(&format!("2026-12-13T{at}:00Z"), used, "a", ""));
        }
        let kept: Vec<(String, f64)> = h.observations.iter().map(|o| (o.at.format("%H:%M").to_string(), o.used_percent)).collect();
        let want = [("10:00", 5.0), ("10:03", 5.0), ("10:04", 6.0), ("10:05", 6.0)];
        assert_eq!(kept, want.iter().map(|(a, u)| (a.to_string(), *u)).collect::<Vec<_>>());
        // readings from a log (with their session) are all kept
        let mut h = History::default();
        for at in ["10:00", "10:01", "10:02"] {
            h.add(obs(&format!("2026-12-13T{at}:00Z"), 5.0, "", "s1"));
        }
        assert_eq!(h.observations.len(), 3);
    }

    #[test]
    fn plan_changes_are_kept_once_each_in_time_order() {
        let mut h = History::default();
        let with = |at: &str, plan: &str| Observation { plan: Some(plan.into()), ..obs(at, 1.0, "a", "") };
        h.add(with("2026-12-01T10:00:00Z", "plus"));
        h.add(with("2026-12-02T10:00:00Z", "plus"));
        h.add(with("2026-12-05T10:00:00Z", "pro"));
        h.add(with("2026-11-20T10:00:00Z", "plus")); // late: plus started earlier
        h.add(obs("2026-12-06T10:00:00Z", 2.0, "a", "")); // no plan said: no change
        let plans: Vec<(String, &str)> = h.plans_of("codex", "a").map(|c| (c.at.format("%m-%d").to_string(), c.plan.as_str())).collect();
        assert_eq!(plans, vec![("11-20".to_string(), "plus"), ("12-05".to_string(), "pro")]);
        // pruning the detailed readings keeps the plans and window summaries
        h.set_window(WindowSummary {
            provider: "codex".into(), account: "a".into(), window: Window::Weekly,
            start: t("2026-10-01T00:00:00Z"), resets_at: t("2026-10-08T00:00:00Z"),
            used: 40.0, unattributed: 3.0, estimated: 0.0, readings: 9, plan: Some("plus".into()), full_at: None, raised_at: None,
            resets_used: vec![], ended_at: None,
        });
        h.prune(t("2027-03-01T00:00:00Z"));
        assert!(h.observations.is_empty());
        assert_eq!((h.plans.len(), h.windows_of("codex", "a", Window::Weekly).count()), (2, 1));
    }

    #[test]
    fn unmatched_readings_move_to_their_account_and_old_ones_go() {
        let mut h = History::default();
        h.add(obs("2026-10-01T10:00:00Z", 1.0, "", "s1"));
        h.add(obs("2026-12-13T10:00:00Z", 2.0, "", "s1"));
        h.add(obs("2026-12-13T10:01:00Z", 2.5, "", "s2"));
        h.assign_session("codex", "s1", "acc");
        h.prune(t("2026-12-13T12:00:00Z"));
        let accounts: Vec<(&str, &str)> = h.observations.iter().map(|o| (o.account.as_str(), o.session.as_str())).collect();
        assert_eq!(accounts, vec![("acc", "s1"), ("", "s2")]);
    }

    #[test]
    fn free_resets_keep_stretches_and_a_count_going_down_is_a_use_unless_one_expired() {
        let mut h = History::default();
        let seen = |h: &mut History, at: &str, available: u32, expires: &[&str]| {
            h.note_free_resets(ResetSeen { provider: "codex".into(), account: "a".into(), at: t(at), available, expires: expires.iter().map(|e| t(e)).collect() })
        };
        let two = ["2026-12-20T00:00:00Z", "2026-12-30T00:00:00Z"];
        seen(&mut h, "2026-12-13T10:00:00Z", 2, &two);
        seen(&mut h, "2026-12-13T11:00:00Z", 2, &two);
        seen(&mut h, "2026-12-13T10:30:00Z", 2, &two); // inside: nothing new
        seen(&mut h, "2026-12-13T09:00:00Z", 2, &two); // late: the stretch began earlier
        assert_eq!(h.free_resets.len(), 1);
        assert_eq!((h.free_resets[0].from, h.free_resets[0].to), (t("2026-12-13T09:00:00Z"), t("2026-12-13T11:00:00Z")));
        // One used (the one expiring first is still there: the other went).
        seen(&mut h, "2026-12-14T09:00:00Z", 1, &["2026-12-20T00:00:00Z"]);
        assert_eq!(h.resets_used("codex", "a"), vec![(t("2026-12-13T11:00:00Z"), t("2026-12-14T09:00:00Z"))]);
        // The last one expired: the count went down, but nothing was used.
        seen(&mut h, "2026-12-21T09:00:00Z", 0, &[]);
        assert_eq!(h.resets_used("codex", "a").len(), 1);
        assert!(h.no_reset_used_around("codex", "a", t("2026-12-13T10:30:00Z")));
        assert!(!h.no_reset_used_around("codex", "a", t("2026-12-14T08:00:00Z")));
        assert!(h.resets_used("codex", "other").is_empty());
        // Old stretches go with the readings; the newest stays to compare with.
        h.prune(t("2027-03-01T00:00:00Z"));
        assert_eq!(h.free_resets.iter().map(|c| c.available).collect::<Vec<_>>(), vec![0]);
    }
}
