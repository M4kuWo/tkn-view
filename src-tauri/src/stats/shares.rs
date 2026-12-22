//! Share of the limit, worked out into the store. Each account's readings
//! are grouped into windows by their reset time (a reset is a new window,
//! not a drop). In each window every rise in used % goes to the replies made
//! between the two readings, by cost (tokens where nothing has a price),
//! into each slice's `week_share` / `session_share`. A rise with no replies
//! between its readings goes to an Unattributed slice at that time. Across a
//! gap over `GAP_MINUTES` the replies in it get an estimate (`Rates`): what
//! their cost usually moved this limit, learned from nearby readings that
//! were close together; the rest of that rise is Unattributed (use nothing
//! here saw: the web, apps, other devices). Each window also gets a summary in the
//! history. Kept in the slices, shares stay when slices merge into days, so
//! they last as long as the stats do.

use super::limits::{History, Window, WindowSummary};
use super::{slice_start, SliceKey, SliceValue, Stats, DETAIL_DAYS, SLICE_MINUTES, UNATTRIBUTED};
use chrono::{DateTime, Duration, DurationRound, Utc};
use std::collections::BTreeSet;

/// A rise across a longer gap between two readings isn't put on the replies
/// in it: something else may have used the limit meanwhile.
pub const GAP_MINUTES: i64 = 30;

/// Learned rates are taken from samples at most this far away in time, so a
/// plan change or new limits show within days.
pub const RATE_DAYS: i64 = 28;
/// Samples are taken nearest first until their rises add up to this many
/// percentage points (readings are often whole percents)...
const RATE_POINTS: f64 = 10.0;
/// ...and a rate is used only with at least this much behind it.
const RATE_MIN_POINTS: f64 = 2.0;
const RATE_MIN_SAMPLES: usize = 3;

/// One closely spaced pair of readings with replies between them: how much
/// the limit rose for how much use (cost, or tokens if nothing has a price).
#[derive(Debug, Clone)]
struct Sample {
    at: DateTime<Utc>,
    rise: f64,
    weight: f64,
    by_cost: bool,
    plan: Option<String>,
}

/// What a unit of use moves one account's limit, learned from its own
/// readings: per window kind, nearest in time, same plan, and on the same
/// side of every time the limit grew mid-window (`raises`: a bigger limit
/// moves less for the same use).
#[derive(Default)]
struct Rates(Vec<Sample>, Vec<DateTime<Utc>>);

impl Rates {
    /// How many raises came before `at`: samples are compared only within one.
    fn era(&self, at: DateTime<Utc>) -> usize {
        self.1.iter().filter(|r| **r <= at).count()
    }

    fn rate(&self, at: DateTime<Utc>, by_cost: bool, plan: &Option<String>) -> Option<f64> {
        let far = Duration::days(RATE_DAYS);
        let era = self.era(at);
        let mut near: Vec<&Sample> = self
            .0
            .iter()
            .filter(|x| x.by_cost == by_cost && (x.at - at).abs() <= far && self.era(x.at) == era)
            .filter(|x| x.plan.is_none() || plan.is_none() || x.plan == *plan)
            .collect();
        near.sort_by_key(|x| (x.at - at).abs());
        let (mut rise, mut weight, mut n) = (0.0, 0.0, 0);
        for x in near {
            rise += x.rise;
            weight += x.weight;
            n += 1;
            if rise >= RATE_POINTS && n >= RATE_MIN_SAMPLES {
                break;
            }
        }
        (rise >= RATE_MIN_POINTS && n >= RATE_MIN_SAMPLES && weight > 0.0).then(|| rise / weight)
    }
}

pub fn length(w: Window) -> Duration {
    match w {
        Window::Session => Duration::hours(5),
        Window::Weekly => Duration::days(7),
    }
}

/// Readings of one window agree on its reset time give or take this.
pub fn tolerance(w: Window) -> Duration {
    match w {
        Window::Session => Duration::minutes(30),
        Window::Weekly => Duration::hours(12),
    }
}

fn field(v: &mut SliceValue, w: Window) -> &mut f64 {
    match w {
        Window::Session => &mut v.session_share,
        Window::Weekly => &mut v.week_share,
    }
}

struct Group {
    resets: DateTime<Utc>,
    /// (time, used %, the limit grew here: usage starts over from this one)
    points: Vec<(DateTime<Utc>, f64, bool)>,
    plan: Option<String>,
    /// When the limit grew inside this window, if it did.
    raises: Vec<DateTime<Utc>>,
}

/// One account's readings of one kind, grouped into windows, oldest first.
fn groups(history: &History, provider: &str, account: &str, w: Window) -> Vec<Group> {
    // (the group, and its readings with the raise each one knows of)
    let mut out: Vec<(Group, Vec<(DateTime<Utc>, f64, Option<DateTime<Utc>>)>)> = vec![];
    for o in history.series(provider, account, w) {
        let Some(r) = o.resets_at else { continue };
        // A reading belongs inside its own window.
        if o.at < r - length(w) - Duration::minutes(1) || o.at > r + Duration::minutes(1) {
            continue;
        }
        let g = match out.iter_mut().rev().find(|(g, _)| (g.resets - r).abs() <= tolerance(w)) {
            Some(g) => g,
            None => {
                out.push((Group { resets: r, points: vec![], plan: None, raises: vec![] }, vec![]));
                out.last_mut().unwrap()
            }
        };
        g.1.push((o.at, o.used_percent, o.raised_at));
        g.0.raises.extend(o.raised_at);
        if o.plan.is_some() {
            g.0.plan = o.plan.clone();
        }
    }
    out.sort_by_key(|(g, _)| g.resets);
    out.into_iter()
        .map(|(mut g, mut raw)| {
            // Readings of the same moment from several sources: lowest first,
            // so the order they arrived in never decides who gets a rise.
            raw.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)));
            g.raises.sort();
            g.raises.dedup();
            // The limit grew: from each raise on, readings that don't know of
            // it (an idle terminal's, from before) are left out, and the
            // first one that does starts the usage over.
            let era_of = |raised: Option<DateTime<Utc>>| raised.map_or(0, |t| g.raises.iter().filter(|r| **r <= t).count());
            let mut era = 0;
            g.points = raw
                .into_iter()
                .filter_map(|(at, used, raised)| {
                    let e = era_of(raised);
                    if e < era {
                        return None;
                    }
                    let fresh = e > era;
                    era = e;
                    Some((at, used, fresh))
                })
                .collect();
            g
        })
        .collect()
}

/// Work out the shares of every window that still has detailed slices or
/// readings. Windows already merged into days keep what they had.
pub fn work_out(stats: &mut Stats, history: &mut History, now: DateTime<Utc>) {
    let detail_from = (now - Duration::days(DETAIL_DAYS)).duration_trunc(Duration::days(1)).unwrap_or(now);
    let accounts: BTreeSet<(String, String)> =
        history.observations.iter().filter(|o| !o.account.is_empty()).map(|o| (o.provider.clone(), o.account.clone())).collect();
    for (provider, account) in accounts {
        for w in [Window::Session, Window::Weekly] {
            let all = groups(history, &provider, &account, w);
            let rates = rates_of(stats, &provider, &account, w, &all);
            for g in all {
                let start = g.resets - length(w);
                let known = history.windows_of(&provider, &account, w).any(|s| (s.resets_at - g.resets).abs() <= tolerance(w));
                let detailed = stats.slices.keys().any(|k| {
                    k.provider == provider && k.account == account && !k.day && k.start + Duration::minutes(SLICE_MINUTES) > start && k.start < g.resets
                });
                if start < detail_from && known && !detailed {
                    continue; // merged into days: kept as it was
                }
                let summary = one_window(stats, &provider, &account, w, start, &g, &rates);
                history.windows.retain(|s| !(s.provider == provider && s.account == account && s.window == w && (s.resets_at - g.resets).abs() <= tolerance(w)));
                history.set_window(summary);
            }
        }
    }
}

fn rates_of(stats: &Stats, provider: &str, account: &str, w: Window, all: &[Group]) -> Rates {
    let mut rates = Rates::default();
    for g in all {
        rates.0.extend(samples(stats, provider, account, w, g));
        rates.1.extend(g.raises.iter().copied());
    }
    rates.1.sort();
    rates
}

/// Percentage points of the weekly limit a dollar of use moves now, for
/// this account (from its own readings, as for the shares; None until
/// there is enough to go on, or since a raise of the limit).
pub fn week_points_per_dollar(stats: &Stats, history: &History, provider: &str, account: &str, now: DateTime<Utc>) -> Option<f64> {
    let all = groups(history, provider, account, Window::Weekly);
    let plan = history.plans_of(provider, account).last().map(|p| p.plan.clone());
    rates_of(stats, provider, account, Window::Weekly, &all).rate(now, true, &plan)
}

/// Tokens per dollar of this account's use in the last `RATE_DAYS` days
/// (all of them, re-read context included, as they are billed), from the
/// replies whose model has a price; None with less than a dollar to go on.
pub fn tokens_per_dollar(stats: &Stats, provider: &str, account: &str, now: DateTime<Utc>) -> Option<f64> {
    let from = now - Duration::days(RATE_DAYS);
    let (mut tokens, mut cost) = (0u64, 0.0);
    for (k, v) in &stats.slices {
        if k.provider == provider && k.account == account && k.start >= from && k.start <= now && v.cost > 0.0 && v.unpriced == 0 {
            tokens = tokens.saturating_add(v.tokens.total());
            cost += v.cost;
        }
    }
    (cost >= 1.0).then(|| tokens as f64 / cost)
}

/// The replies of one account in a window (not Unattributed, not merged
/// into days), each with its weight: cost, or tokens if nothing has a price.
fn replies(stats: &Stats, provider: &str, account: &str, start: DateTime<Utc>, end: DateTime<Utc>) -> (Vec<(SliceKey, f64)>, bool) {
    let slice = Duration::minutes(SLICE_MINUTES);
    let keys: Vec<&SliceKey> = stats
        .slices
        .keys()
        .filter(|k| k.provider == provider && k.account == account && !k.day && k.project != UNATTRIBUTED)
        .filter(|k| k.start + slice > start && k.start < end)
        .collect();
    let by_cost = keys.iter().any(|k| stats.slices[*k].cost > 0.0);
    let items = keys
        .into_iter()
        .map(|k| {
            let v = &stats.slices[k];
            (k.clone(), if by_cost { v.cost } else { v.tokens.total() as f64 })
        })
        .collect();
    (items, by_cost)
}

/// The replies' weights between two readings (`prev` == `at`: the slice of
/// that moment), by how much of each slice lies between them.
fn between(items: &[(SliceKey, f64)], prev: DateTime<Utc>, at: DateTime<Utc>) -> Vec<(usize, f64)> {
    let slice = Duration::minutes(SLICE_MINUTES);
    let mut ws = vec![];
    for (i, (k, weight)) in items.iter().enumerate() {
        if k.start + slice <= prev || k.start > at {
            continue;
        }
        let overlap = if prev == at {
            if k.start <= at && at < k.start + slice { 1.0 } else { 0.0 }
        } else {
            ((k.start + slice).min(at) - k.start.max(prev)).num_seconds().max(0) as f64 / slice.num_seconds() as f64
        };
        if weight * overlap > 0.0 {
            ws.push((i, weight * overlap));
        }
    }
    ws
}

/// The window's closely spaced pairs of readings with replies between them,
/// rise or not (a reply that moved nothing visible counts too, or the rate
/// would come out too high).
fn samples(stats: &Stats, provider: &str, account: &str, w: Window, g: &Group) -> Vec<Sample> {
    let start = g.resets - length(w);
    let (items, by_cost) = replies(stats, provider, account, start, g.resets);
    let gap = Duration::minutes(GAP_MINUTES);
    let (mut prev, mut top) = (start, 0.0f64);
    let mut out = vec![];
    for &(at, used, raised) in &g.points {
        if raised {
            // A bigger limit from here: no pair across it.
            (prev, top) = (at, used);
            continue;
        }
        let rise = (used - top).max(0.0);
        // An unchanged reading is sure at any length (equal readings in a
        // row are kept only first and last, so such a stretch often looks
        // like a gap); a lower one (another source, behind) is not.
        let unchanged = used == top;
        top = top.max(used);
        if at > prev && (at - prev <= gap || unchanged) {
            let weight: f64 = between(&items, prev, at).iter().map(|(_, x)| x).sum();
            if weight > 0.0 {
                out.push(Sample { at: prev + (at - prev) / 2, rise, weight, by_cost, plan: g.plan.clone() });
            }
        }
        prev = at;
    }
    out
}

fn one_window(stats: &mut Stats, provider: &str, account: &str, w: Window, start: DateTime<Utc>, g: &Group, rates: &Rates) -> WindowSummary {
    let end = g.resets;
    let slice = Duration::minutes(SLICE_MINUTES);
    // Start again from nothing in this window.
    let keys: Vec<SliceKey> = stats
        .slices
        .keys()
        .filter(|k| k.provider == provider && k.account == account && !k.day && k.start + slice > start && k.start < end)
        .cloned()
        .collect();
    for k in &keys {
        let v = stats.slices.get_mut(k).unwrap();
        *field(v, w) = 0.0;
        if k.project == UNATTRIBUTED && v.week_share == 0.0 && v.session_share == 0.0 {
            stats.slices.remove(k);
        }
    }
    let (items, by_cost) = replies(stats, provider, account, start, end);
    let gap = Duration::minutes(GAP_MINUTES);
    let (mut prev, mut top, mut unattributed, mut estimated) = (start, 0.0f64, 0.0, 0.0);
    let mut peak = 0.0f64;
    let (mut full_at, mut raised_at) = (None, None);
    let mut adds: Vec<(usize, f64)> = vec![];
    let mut lost: Vec<(DateTime<Utc>, f64)> = vec![];
    for &(at, used, raised) in &g.points {
        if raised {
            // The limit grew: usage starts over from this reading.
            raised_at = raised_at.or(Some(at));
            peak = peak.max(top);
            (prev, top) = (at, used);
            continue;
        }
        if used >= super::limits::FULL && full_at.is_none() {
            full_at = Some(at);
        }
        let rise = used - top;
        if rise > 0.0 {
            top = used;
            let ws = between(&items, prev, at);
            let sum: f64 = ws.iter().map(|(_, x)| x).sum();
            // Close readings: the replies between them take the whole rise.
            // Across a gap: only what their use usually moves the limit.
            let given = if sum <= 0.0 {
                0.0
            } else if at - prev <= gap {
                rise
            } else {
                let guess = rates.rate(prev + (at - prev) / 2, by_cost, &g.plan).map_or(0.0, |r| (r * sum).min(rise));
                estimated += guess;
                guess
            };
            if given > 0.0 {
                adds.extend(ws.into_iter().map(|(i, x)| (i, given * x / sum)));
            }
            if rise - given > 1e-9 {
                unattributed += rise - given;
                lost.push((at, rise - given));
            }
        }
        prev = at;
    }
    for (i, x) in adds {
        *field(stats.slices.get_mut(&items[i].0).unwrap(), w) += x;
    }
    for (at, x) in lost {
        let key = SliceKey {
            start: slice_start(at.min(end - Duration::seconds(1))),
            provider: provider.into(),
            account: account.into(),
            computer: String::new(),
            project: UNATTRIBUTED.into(),
            session: String::new(),
            model: String::new(),
            effort: String::new(),
            day: false,
        };
        *field(stats.slices.entry(key).or_default(), w) += x;
    }
    WindowSummary {
        provider: provider.into(),
        account: account.into(),
        window: w,
        start,
        resets_at: end,
        // (After a raise: the most used of the limit before or after it.)
        used: peak.max(top),
        unattributed,
        estimated,
        readings: g.points.len(),
        plan: g.plan.clone(),
        full_at,
        raised_at,
    }
}

#[cfg(test)]
mod tests {
    use super::super::limits::Observation;
    use super::super::project::Project;
    use super::super::{Event, Tokens};
    use super::*;

    fn t(s: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
    }

    fn reply(s: &mut Stats, at: &str, computer: &str, project: &str, input: u64) {
        let e = Event {
            provider: "claude",
            at: t(at),
            key: String::new(),
            session: format!("s-{project}"),
            cwd: None,
            project: None,
            model: "claude-opus-5-5".into(),
            effort: None,
            tokens: Tokens { input, ..Default::default() },
        };
        s.add(&e, "acc", computer, &Project { id: format!("h/o/{project}"), label: project.into() });
    }

    fn reading(h: &mut History, at: &str, used: f64, w: Window, resets: &str) {
        h.add(Observation {
            provider: "claude".into(),
            account: "acc".into(),
            window: w,
            used_percent: used,
            resets_at: Some(t(resets)),
            at: t(at),
            source: "statusline".into(),
            session: String::new(),
            plan: Some("max".into()),
            raised_at: None,
        });
    }

    fn share(s: &Stats, project: &str) -> (f64, f64) {
        s.slices.iter().filter(|(k, _)| k.project == project).fold((0.0, 0.0), |a, (_, v)| (a.0 + v.session_share, a.1 + v.week_share))
    }

    #[test]
    fn rises_go_to_the_replies_between_readings_and_the_rest_to_unattributed() {
        let mut s = Stats::default();
        reply(&mut s, "2026-12-13T09:05:00Z", "pc", "app", 3_000_000); // $12
        reply(&mut s, "2026-12-13T09:07:00Z", "mac", "web", 1_000_000); // $4, same slice
        reply(&mut s, "2026-12-13T10:50:00Z", "pc", "web", 1_000_000);
        let mut h = History::default();
        let r = "2026-12-13T14:00:00Z"; // window 09:00-14:00
        reading(&mut h, "2026-12-13T09:15:00Z", 8.0, Window::Session, r);
        reading(&mut h, "2026-12-13T09:20:00Z", 7.5, Window::Session, r); // lower (another source): no rise
        reading(&mut h, "2026-12-13T09:25:00Z", 10.0, Window::Session, r); // nothing between: unattributed
        reading(&mut h, "2026-12-13T10:55:00Z", 15.0, Window::Session, r); // 90 minutes later: unattributed
        let now = t("2026-12-13T12:00:00Z");
        work_out(&mut s, &mut h, now);
        assert_eq!(share(&s, "h/o/app"), (6.0, 0.0));
        assert_eq!(share(&s, "h/o/web"), (2.0, 0.0));
        assert_eq!(share(&s, UNATTRIBUTED), (7.0, 0.0));
        let w = h.windows_of("claude", "acc", Window::Session).next().unwrap();
        assert_eq!((w.start, w.used, w.unattributed, w.readings, w.plan.as_deref()), (t("2026-12-13T09:00:00Z"), 15.0, 7.0, 4, Some("max")));
        // Working it out again gives the same (no doubling).
        work_out(&mut s, &mut h, now);
        assert_eq!(share(&s, "h/o/app"), (6.0, 0.0));
        assert_eq!(share(&s, UNATTRIBUTED), (7.0, 0.0));
        assert_eq!(h.windows.len(), 1);
    }

    #[test]
    fn a_reset_starts_a_new_window_from_zero_and_both_count() {
        let mut s = Stats::default();
        reply(&mut s, "2026-12-13T13:50:00Z", "pc", "app", 1_000_000);
        reply(&mut s, "2026-12-13T14:05:00Z", "pc", "web", 1_000_000);
        let mut h = History::default();
        reading(&mut h, "2026-12-13T13:40:00Z", 40.0, Window::Session, "2026-12-13T14:00:00Z");
        reading(&mut h, "2026-12-13T13:58:00Z", 46.0, Window::Session, "2026-12-13T14:00:00Z"); // +6: app
        reading(&mut h, "2026-12-13T14:10:00Z", 3.0, Window::Session, "2026-12-13T19:00:00Z"); // new window: 0 -> 3, web
        work_out(&mut s, &mut h, t("2026-12-13T15:00:00Z"));
        assert_eq!(share(&s, "h/o/app").0, 6.0);
        assert_eq!(share(&s, "h/o/web").0, 3.0);
        assert_eq!(h.windows_of("claude", "acc", Window::Session).map(|w| w.used).collect::<Vec<_>>(), vec![46.0, 3.0]);
        // 0 -> 40 at 13:40: four hours after the window's start, so unattributed
        assert_eq!(share(&s, UNATTRIBUTED).0, 40.0);
    }

    fn reading_plan(h: &mut History, at: &str, used: f64, w: Window, resets: &str, plan: &str) {
        reading(h, at, used, w, resets);
        h.observations.iter_mut().filter(|o| o.at == t(at)).for_each(|o| o.plan = Some(plan.into()));
    }

    /// Four close pairs of readings: $4 of replies moved the weekly limit 1
    /// point each time (one of them moved nothing visible, one moved 2).
    fn learn(s: &mut Stats, h: &mut History, day: &str, plan: &str, resets: &str, base: f64) {
        for (i, (hour, rise)) in [("09", 1.0), ("10", 0.0), ("11", 2.0), ("12", 1.0)].iter().enumerate() {
            reply(s, &format!("{day}T{hour}:05:00Z"), "pc", "app", 1_000_000); // $4
            let before = base + [0.0, 1.0, 1.0, 3.0][i];
            reading_plan(h, &format!("{day}T{hour}:00:00Z"), before, Window::Weekly, resets, plan);
            reading_plan(h, &format!("{day}T{hour}:15:00Z"), before + rise, Window::Weekly, resets, plan);
        }
    }

    /// A reading that knows the limit grew inside its window at `raised`.
    fn reading_raised(h: &mut History, at: &str, used: f64, resets: &str, raised: &str) {
        reading(h, at, used, Window::Weekly, resets);
        h.observations.iter_mut().filter(|o| o.at == t(at)).for_each(|o| o.raised_at = Some(t(raised)));
    }

    #[test]
    fn a_limit_raised_mid_week_starts_the_usage_over_and_old_figures_stay_out() {
        // As seen 2026-12-18: 100% used, then 20% with the same reset time
        // after the admin's grant, while an idle terminal sent 99%.
        let mut s = Stats::default();
        let mut h = History::default();
        let wk = "2026-12-19T05:00:00Z";
        reading(&mut h, "2026-12-18T09:00:00Z", 90.0, Window::Weekly, wk);
        reply(&mut s, "2026-12-18T09:05:00Z", "pc", "before", 1_000);
        reading(&mut h, "2026-12-18T09:15:00Z", 100.0, Window::Weekly, wk);
        reading_raised(&mut h, "2026-12-18T12:00:00Z", 20.0, wk, "2026-12-18T12:00:00Z");
        reading(&mut h, "2026-12-18T12:10:00Z", 99.0, Window::Weekly, wk); // an idle terminal's
        reply(&mut s, "2026-12-18T12:12:00Z", "pc", "after", 1_000);
        reading_raised(&mut h, "2026-12-18T12:15:00Z", 22.0, wk, "2026-12-18T12:00:00Z");
        work_out(&mut s, &mut h, t("2026-12-18T13:00:00Z"));
        assert_eq!(share(&s, "h/o/before").1, 10.0);
        assert_eq!(share(&s, "h/o/after").1, 2.0, "counted from the raise on, not from the old 100%");
        let w = h.windows_of("claude", "acc", Window::Weekly).next().unwrap();
        assert_eq!(w.used, 100.0, "the most of the limit used, before or after the raise");
        assert_eq!(w.unattributed, 90.0, "the idle terminal's 99% added nothing");
        assert_eq!(w.full_at, Some(t("2026-12-18T09:15:00Z")), "when it ran out, for the report");
        assert_eq!(w.raised_at, Some(t("2026-12-18T12:00:00Z")));
    }

    #[test]
    fn after_a_raise_the_points_per_dollar_are_learned_again() {
        let mut s = Stats::default();
        let mut h = History::default();
        let wk = "2026-12-19T05:00:00Z";
        learn(&mut s, &mut h, "2026-12-14", "max", wk, 10.0); // 0.25 points per dollar
        let now = t("2026-12-14T20:00:00Z");
        assert!((week_points_per_dollar(&s, &h, "claude", "acc", now).unwrap() - 0.25).abs() < 1e-9);
        // The limit grows 5x: what was learned before is no guide any more.
        let raise = "2026-12-15T09:00:00Z";
        reading_raised(&mut h, raise, 3.0, wk, raise);
        assert_eq!(week_points_per_dollar(&s, &h, "claude", "acc", t("2026-12-15T09:30:00Z")), None);
        // Close pairs after it: $4 moves 0.5 points now (0.125 per dollar).
        for (i, hour) in ["10", "11", "12", "13", "14"].iter().enumerate() {
            let before = 3.0 + 0.5 * i as f64;
            reply(&mut s, &format!("2026-12-15T{hour}:05:00Z"), "pc", "app", 1_000_000);
            reading_raised(&mut h, &format!("2026-12-15T{hour}:00:00Z"), before, wk, raise);
            reading_raised(&mut h, &format!("2026-12-15T{hour}:15:00Z"), before + 0.5, wk, raise);
        }
        let rate = week_points_per_dollar(&s, &h, "claude", "acc", t("2026-12-15T15:00:00Z")).unwrap();
        assert!((rate - 0.125).abs() < 1e-9, "{rate}");
    }

    #[test]
    fn tokens_per_dollar_come_from_the_accounts_own_priced_replies() {
        let mut s = Stats::default();
        let now = t("2026-12-18T12:00:00Z");
        assert_eq!(tokens_per_dollar(&s, "claude", "acc", now), None);
        reply(&mut s, "2026-12-18T09:05:00Z", "pc", "app", 100_000); // $0.40: not enough to go on
        assert_eq!(tokens_per_dollar(&s, "claude", "acc", now), None);
        reply(&mut s, "2026-12-18T10:05:00Z", "pc", "app", 1_000_000); // $4
        let v = tokens_per_dollar(&s, "claude", "acc", now).unwrap();
        assert!((v - 250_000.0).abs() < 1e-6, "{v}");
        reply(&mut s, "2026-11-01T10:05:00Z", "pc", "app", 9_000_000); // too long ago to count
        assert!((tokens_per_dollar(&s, "claude", "acc", now).unwrap() - 250_000.0).abs() < 1e-6);
    }

    #[test]
    fn across_a_gap_replies_get_what_their_use_usually_costs_and_the_rest_stays_unattributed() {
        let mut s = Stats::default();
        let mut h = History::default();
        let wk = "2026-12-17T00:00:00Z";
        learn(&mut s, &mut h, "2026-12-11", "max", wk, 10.0); // 4 points for $16: 0.25 per dollar
        // A break: last reading at 12:15 (14.0), then $8 of replies at 15:05 and
        // the next reading at 15:15 says 20.0. The replies take 2 points
        // ($8 x 0.25); the other 4 are use nothing here saw (e.g. the web).
        reply(&mut s, "2026-12-11T15:05:00Z", "pc", "app", 2_000_000);
        reading_plan(&mut h, "2026-12-11T15:15:00Z", 20.0, Window::Weekly, wk, "max");
        work_out(&mut s, &mut h, t("2026-12-11T16:00:00Z"));
        let w = h.windows_of("claude", "acc", Window::Weekly).next().unwrap();
        assert!((w.estimated - 2.0).abs() < 1e-9, "{}", w.estimated);
        // 10 at the first reading, days after the week began, with no reply
        // before it: Unattributed; plus the 4 of the gap.
        assert!((w.unattributed - 14.0).abs() < 1e-9, "{}", w.unattributed);
        assert!((share(&s, "h/o/app").1 - 6.0).abs() < 1e-9); // 4 learned + 2 estimated
        // A gap with more replies than the rise: never more than the rise.
        reply(&mut s, "2026-12-11T20:05:00Z", "pc", "app", 25_000_000); // $100
        reading_plan(&mut h, "2026-12-11T20:15:00Z", 21.0, Window::Weekly, wk, "max");
        work_out(&mut s, &mut h, t("2026-12-11T21:00:00Z"));
        let w = h.windows_of("claude", "acc", Window::Weekly).next().unwrap();
        assert!((w.estimated - 3.0).abs() < 1e-9 && (w.unattributed - 14.0).abs() < 1e-9, "{w:?}");
    }

    #[test]
    fn the_estimate_follows_a_plan_change_and_needs_enough_to_go_on() {
        let mut s = Stats::default();
        let mut h = History::default();
        // An older week on "pro": 0.25 points per dollar.
        learn(&mut s, &mut h, "2026-12-01", "pro", "2026-12-07T00:00:00Z", 0.0);
        // This week on "max" (more room: each dollar moves less): only one close
        // pair so far, not enough to learn from, and the old plan's rate isn't
        // used: the gap stays Unattributed.
        let wk = "2026-12-14T00:00:00Z";
        reply(&mut s, "2026-12-08T09:05:00Z", "pc", "app", 2_000_000); // $8: 1 point
        reading_plan(&mut h, "2026-12-08T09:00:00Z", 0.0, Window::Weekly, wk, "max");
        reading_plan(&mut h, "2026-12-08T09:15:00Z", 1.0, Window::Weekly, wk, "max");
        reply(&mut s, "2026-12-08T15:05:00Z", "pc", "app", 2_000_000); // $8 after a break
        reading_plan(&mut h, "2026-12-08T15:15:00Z", 3.0, Window::Weekly, wk, "max");
        work_out(&mut s, &mut h, t("2026-12-08T16:00:00Z"));
        let w = h.windows_of("claude", "acc", Window::Weekly).find(|w| w.plan.as_deref() == Some("max")).unwrap();
        assert_eq!((w.estimated, w.unattributed), (0.0, 2.0));
        // Once "max" has close readings enough (2.5 points for $20: 0.125 per
        // dollar), its gaps are estimated from those, not from "pro" (which
        // would give 2 points for $8): the earlier gap too, worked out again.
        for (hour, used) in [("10", 3.5), ("11", 4.0), ("12", 4.5)] {
            reply(&mut s, &format!("2026-12-09T{hour}:05:00Z"), "pc", "app", 1_000_000); // $4
            reading_plan(&mut h, &format!("2026-12-09T{hour}:00:00Z"), used - 0.5, Window::Weekly, wk, "max");
            reading_plan(&mut h, &format!("2026-12-09T{hour}:15:00Z"), used, Window::Weekly, wk, "max");
        }
        reply(&mut s, "2026-12-09T15:05:00Z", "pc", "app", 2_000_000); // $8 after a break
        reading_plan(&mut h, "2026-12-09T15:15:00Z", 6.0, Window::Weekly, wk, "max");
        work_out(&mut s, &mut h, t("2026-12-09T16:00:00Z"));
        let w = h.windows_of("claude", "acc", Window::Weekly).find(|w| w.plan.as_deref() == Some("max")).unwrap();
        assert!((w.estimated - 2.0).abs() < 1e-9 && (w.unattributed - 1.5).abs() < 1e-9, "{w:?}");
    }

    #[test]
    fn a_lower_reading_from_another_source_is_no_proof_that_nothing_was_used() {
        let mut s = Stats::default();
        let mut h = History::default();
        let wk = "2026-12-17T00:00:00Z";
        learn(&mut s, &mut h, "2026-12-11", "max", wk, 10.0); // 0.25 per dollar, 4 samples
        // 14% at 12:15, then $40 of replies, a stale 13% at 13:59 from another
        // source: not a stretch of "no use" (it would teach ~0.1 per dollar).
        for hour in ["12:30", "12:45", "13:00", "13:15"] {
            reply(&mut s, &format!("2026-12-11T{hour}:00Z"), "pc", "app", 2_500_000);
        }
        reading_plan(&mut h, "2026-12-11T13:59:00Z", 13.0, Window::Weekly, wk, "max");
        h.observations.last_mut().unwrap().source = "usage-cache".into();
        let mut rates = Rates::default();
        for g in groups(&h, "claude", "acc", Window::Weekly) {
            rates.0.extend(samples(&s, "claude", "acc", Window::Weekly, &g));
        }
        assert_eq!(rates.0.len(), 4, "{:?}", rates.0);
        assert_eq!(rates.rate(t("2026-12-11T13:00:00Z"), true, &Some("max".into())), Some(0.25));
    }

    #[test]
    fn shares_stay_when_old_slices_merge_into_days() {
        let mut s = Stats::default();
        reply(&mut s, "2026-10-01T10:05:00Z", "pc", "app", 1_000_000);
        let mut h = History::default();
        reading(&mut h, "2026-10-01T10:01:00Z", 0.0, Window::Weekly, "2026-10-05T00:00:00Z"); // nothing used yet
        reading(&mut h, "2026-10-01T10:10:00Z", 4.0, Window::Weekly, "2026-10-05T00:00:00Z");
        let now = t("2026-12-13T12:00:00Z");
        work_out(&mut s, &mut h, now); // first sight of an old window: worked out once
        s.compact(now);
        h.prune(now);
        assert!(s.slices.keys().all(|k| k.day));
        assert_eq!(share(&s, "h/o/app").1, 4.0);
        work_out(&mut s, &mut h, now); // nothing left to redo; nothing lost
        assert_eq!(share(&s, "h/o/app").1, 4.0);
        assert_eq!(h.windows_of("claude", "acc", Window::Weekly).count(), 1);
    }
}
