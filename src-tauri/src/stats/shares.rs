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

use super::limits::{History, ResetUsed, Window, WindowSummary};
use crate::providers::RAISE_POINTS;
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

fn before_field(v: &mut SliceValue, w: Window) -> &mut f64 {
    match w {
        Window::Session => &mut v.session_before,
        Window::Weekly => &mut v.week_before,
    }
}

/// What a reading starts in its window.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Over {
    No,
    /// The limit grew: usage starts over from here, and a unit of use moves
    /// it less from now on.
    Raise,
    /// A free reset was used: usage starts over from here (`guessed`: from
    /// the readings alone, not from the count of free resets going down).
    Reset { guessed: bool },
}

struct Group {
    resets: DateTime<Utc>,
    /// (time, used %, what starts here)
    points: Vec<(DateTime<Utc>, f64, Over)>,
    plan: Option<String>,
    /// The raise marks the readings carry (`Observation::raised_at`): from
    /// each on, readings that don't know of it are old.
    raises: Vec<DateTime<Utc>>,
    /// When the limit really grew (not a reset): rates are learned on one
    /// side of each.
    rate_breaks: Vec<DateTime<Utc>>,
}

/// With the count of free resets going down, a fall in usage this small is
/// already the reset (a source may round).
const RESET_DROP: f64 = 1.0;
/// A reading this long after the count was seen down can still be the
/// first one after the reset.
const RESET_SLACK: Duration = Duration::minutes(10);
/// Usage that falls to this or less in its window is taken for a used free
/// reset when the count of free resets isn't known around it (a raised
/// limit scales usage down; a reset empties it).
const RESET_FLOOR: f64 = 2.0;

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
                out.push((Group { resets: r, points: vec![], plan: None, raises: vec![], rate_breaks: vec![] }, vec![]));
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
            // (each reading, and the raise mark it starts over from, if any)
            let points: Vec<(DateTime<Utc>, f64, Option<DateTime<Utc>>)> = raw
                .into_iter()
                .filter_map(|(at, used, raised)| {
                    let e = era_of(raised);
                    if e < era {
                        return None;
                    }
                    let fresh = (e > era).then(|| g.raises[e - 1]);
                    era = e;
                    Some((at, used, fresh))
                })
                .collect();
            starts_over(&mut g, points, history, provider, account);
            g
        })
        .collect()
}

/// Where usage starts over in a window, and why. A raise mark (Claude's
/// sources see a raised limit), or a fall in usage: right after the count
/// of free resets went down, or (Codex, whose readings are each true at
/// their own time) a fall of `RAISE_POINTS` or more that the next reading
/// confirms. A fall that isn't explained by the count is a raised limit,
/// unless usage fell to almost nothing (`RESET_FLOOR`) and the count isn't
/// known around it: then a guessed reset.
fn starts_over(g: &mut Group, points: Vec<(DateTime<Utc>, f64, Option<DateTime<Utc>>)>, history: &History, provider: &str, account: &str) {
    let uses = history.resets_used(provider, account);
    // Which use of a free reset (its place in `uses`) a reading comes after.
    let use_of = |at: DateTime<Utc>| uses.iter().position(|(after, by)| at > *after && at <= *by + RESET_SLACK);
    // (each reading's start-over, and how far usage fell there; `not`: the
    // readings that are no start-over whatever they show)
    let decide = |not: &[bool]| -> Vec<(Over, f64)> {
        let mut top = 0.0f64;
        let mut out = Vec::with_capacity(points.len());
        for (i, &(at, used, mark)) in points.iter().enumerate() {
            let drop = top - used;
            let used_reset = use_of(at).is_some();
            let confirmed = points.get(i + 1).is_none_or(|n| top - n.1 >= RAISE_POINTS);
            let fell = mark.is_none() && ((drop >= RESET_DROP && used_reset) || (provider == "codex" && drop >= RAISE_POINTS && confirmed));
            let over = if not[i] || (mark.is_none() && !fell) {
                Over::No
            } else if used_reset {
                Over::Reset { guessed: false }
            } else if !history.no_reset_used_around(provider, account, at) && used <= RESET_FLOOR {
                Over::Reset { guessed: true }
            } else {
                Over::Raise
            };
            top = if over == Over::No { top.max(used) } else { used };
            out.push((over, drop));
        }
        out
    };
    let mut not = vec![false; points.len()];
    let mut found = decide(&not);
    // One free reset used starts usage over once: of the readings it would
    // explain, only where usage fell furthest (a source a point lower
    // first is no second reset, which would count the window twice).
    let mut furthest: Vec<Option<(usize, f64)>> = vec![None; uses.len()];
    for (i, (over, drop)) in found.iter().enumerate() {
        if let (Over::Reset { guessed: false }, Some(u)) = (over, use_of(points[i].0)) {
            if furthest[u].is_none_or(|(_, d)| *drop > d) {
                furthest[u] = Some((i, *drop));
            }
        }
    }
    // (and no other reading after that use starts usage over)
    for (i, p) in points.iter().enumerate() {
        if let Some(u) = use_of(p.0) {
            not[i] = furthest[u].is_some_and(|(j, _)| j != i);
        }
    }
    if not.contains(&true) {
        found = decide(&not);
    }
    for (&(at, _, mark), (over, _)) in points.iter().zip(&found) {
        if *over == Over::Raise {
            g.rate_breaks.push(mark.unwrap_or(at));
        }
    }
    g.points = points.iter().zip(found).map(|(&(at, used, _), (over, _))| (at, used, over)).collect();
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
            // Where each window starts and ends, before any is worked out
            // (a window's neighbours say whose part of a shared slice is
            // whose).
            let spans: Vec<(DateTime<Utc>, DateTime<Utc>)> = all
                .iter()
                .enumerate()
                .map(|(i, g)| {
                    let start = g.resets - length(w);
                    // A window ends where the next one began, if that's
                    // before its reset time (a 5-hour reset used).
                    let end = all.get(i + 1).map(|n| n.resets - length(w)).filter(|n| *n > start && *n < g.resets - EARLY_END).unwrap_or(g.resets);
                    (start, end)
                })
                .collect();
            for (i, g) in all.iter().enumerate() {
                let (start, end) = spans[i];
                let span = Span { start, end, prev_end: i.checked_sub(1).map(|j| spans[j].1), next_start: spans.get(i + 1).map(|s| s.0) };
                // Once part of a window is merged into days it's kept as it
                // was: one_window can't see merged replies, so working it
                // out again would give their part to Unattributed and the
                // merge would add that to the day each time. While all of it
                // is detailed it's worked out again (a first scan reads a big
                // log over several passes).
                let merged = stats.slices.keys().any(|k| k.provider == provider && k.account == account && k.day && k.start + Duration::days(1) > start && k.start < g.resets);
                if start < detail_from && merged {
                    continue;
                }
                let mut summary = one_window(stats, &provider, &account, w, &span, g, &rates);
                if end < g.resets {
                    // A window ends early when a reset was used, or when a new
                    // plan began a new window (then it's no reset).
                    summary.ended_at = Some(end);
                    let uses = history.resets_used(&provider, &account);
                    let seen = uses.iter().any(|(after, by)| end > *after - RESET_SLACK && end <= *by + RESET_SLACK);
                    let new_plan = matches!((&g.plan, &all[i + 1].plan), (Some(a), Some(b)) if a != b);
                    if seen || !new_plan {
                        summary.resets_used.push(ResetUsed { at: end, guessed: !seen });
                    }
                }
                history.windows.retain(|s| !(s.provider == provider && s.account == account && s.window == w && (s.resets_at - g.resets).abs() <= tolerance(w)));
                history.set_window(summary);
            }
        }
    }
}

/// The next window beginning this much before a window's reset time ended
/// it early (less is a source rounding its reset time).
const EARLY_END: Duration = Duration::minutes(10);

/// A window's time, and its neighbours' edges.
#[derive(Clone, Copy)]
struct Span {
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    /// When the window before this one ended.
    prev_end: Option<DateTime<Utc>>,
    /// When the window after this one starts.
    next_start: Option<DateTime<Utc>>,
}

fn rates_of(stats: &Stats, provider: &str, account: &str, w: Window, all: &[Group]) -> Rates {
    let mut rates = Rates::default();
    for g in all {
        rates.0.extend(samples(stats, provider, account, w, g));
        rates.1.extend(g.rate_breaks.iter().copied());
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
/// into days), each with its weight: list-price cost, or tokens if nothing
/// has a price. A reply whose model has no price, among priced ones, weighs
/// what the priced ones cost per token of each kind in this window (an
/// estimate; its cost stays unknown), so it isn't left out of the split.
fn replies(stats: &Stats, provider: &str, account: &str, start: DateTime<Utc>, end: DateTime<Utc>) -> (Vec<(SliceKey, f64)>, bool) {
    let slice = Duration::minutes(SLICE_MINUTES);
    let keys: Vec<&SliceKey> = stats
        .slices
        .keys()
        .filter(|k| k.provider == provider && k.account == account && !k.day && k.project != UNATTRIBUTED)
        .filter(|k| k.start + slice > start && k.start < end)
        .collect();
    let by_cost = keys.iter().any(|k| stats.slices[*k].cost > 0.0);
    // Dollars per token of each kind, over the priced replies.
    let (mut tok, mut usd) = ([0f64; 5], [0f64; 5]);
    if by_cost {
        for k in &keys {
            let v = &stats.slices[*k];
            let Some(p) = super::prices::price(&k.model).filter(|_| v.cost > 0.0) else { continue };
            for (i, (n, per_million)) in kinds(&v.tokens, &p).into_iter().enumerate() {
                tok[i] += n;
                usd[i] += n * per_million / 1e6;
            }
        }
    }
    let overall = usd.iter().sum::<f64>() / tok.iter().sum::<f64>().max(1.0);
    let per_token: [f64; 5] = std::array::from_fn(|i| if tok[i] > 0.0 { usd[i] / tok[i] } else { overall });
    let items = keys
        .into_iter()
        .map(|k| {
            let v = &stats.slices[k];
            let weight = if !by_cost {
                v.tokens.total() as f64
            } else if v.unpriced > 0 && v.cost == 0.0 {
                let t = &v.tokens;
                [t.input, t.output, t.cache_write_5m, t.cache_write_1h, t.cache_read].iter().zip(per_token).map(|(n, x)| *n as f64 * x).sum()
            } else {
                v.cost
            };
            (k.clone(), weight)
        })
        .collect();
    (items, by_cost)
}

/// Each kind of token with its price per million: input, output, cache
/// writes (5 minutes, 1 hour), cache reads.
fn kinds(t: &super::Tokens, p: &super::prices::Price) -> [(f64, f64); 5] {
    [
        (t.input as f64, p.input),
        (t.output as f64, p.output),
        (t.cache_write_5m as f64, p.cache_write_5m),
        (t.cache_write_1h as f64, p.cache_write_1h),
        (t.cache_read as f64, p.cache_read),
    ]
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
    for &(at, used, over) in &g.points {
        if over != Over::No {
            // Usage starts over from here: no pair across it.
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

fn one_window(stats: &mut Stats, provider: &str, account: &str, w: Window, span: &Span, g: &Group, rates: &Rates) -> WindowSummary {
    let Span { start, end, prev_end, next_start } = *span;
    let slice = Duration::minutes(SLICE_MINUTES);
    // A slice this window ends inside: its part there is the slice's
    // `*_before`; the rest is the next window's, if the next one starts
    // there.
    let ends_in = |k: &SliceKey| k.start < end && end < k.start + slice;
    let next_starts_in = |k: &SliceKey| next_start.is_some_and(|n| n < k.start + slice);
    // A slice the window before this one ended inside: that window's part
    // there is the slice's `*_before`.
    let prev_ends_in = |k: &SliceKey| prev_end.is_some_and(|p| k.start < p && p < k.start + slice);
    // Start again from nothing in this window: take out its own part of
    // each slice, never another window's (a reset inside a quarter hour
    // puts two windows in one slice). What isn't another window's is all
    // this one's: a file saved by 0.1.6 has no `*_before`, and an old
    // `*_before` can be left where a reset time moved.
    let keys: Vec<SliceKey> = stats
        .slices
        .keys()
        .filter(|k| k.provider == provider && k.account == account && !k.day && k.start + slice > start && k.start < end)
        .cloned()
        .collect();
    for k in &keys {
        let v = stats.slices.get_mut(k).unwrap();
        let before = *before_field(v, w);
        if ends_in(k) {
            *field(v, w) = if next_starts_in(k) { (*field(v, w) - before).max(0.0) } else { 0.0 };
            *before_field(v, w) = 0.0;
        } else if prev_ends_in(k) {
            *field(v, w) = before;
        } else {
            *field(v, w) = 0.0;
            *before_field(v, w) = 0.0;
        }
        if k.project == UNATTRIBUTED && v.week_share == 0.0 && v.session_share == 0.0 {
            stats.slices.remove(k);
        }
    }
    let (items, by_cost) = replies(stats, provider, account, start, end);
    let gap = Duration::minutes(GAP_MINUTES);
    let (mut prev, mut top, mut unattributed, mut estimated) = (start, 0.0f64, 0.0, 0.0);
    let mut peak = 0.0f64;
    // Used before each free reset in the window: it stays used.
    let mut before_resets = 0.0f64;
    let (mut full_at, mut raised_at, mut resets) = (None, None, vec![]);
    let mut adds: Vec<(usize, f64)> = vec![];
    let mut lost: Vec<(DateTime<Utc>, f64)> = vec![];
    // (Readings after the window ended early are the next one's business.)
    let points: Vec<&(DateTime<Utc>, f64, Over)> = g.points.iter().filter(|p| p.0 <= end + Duration::minutes(1)).collect();
    for &&(at, used, over) in &points {
        if over != Over::No {
            // Usage starts over from this reading: the limit grew, or a
            // free reset emptied it.
            match over {
                Over::Raise => raised_at = raised_at.or(Some(at)),
                Over::Reset { guessed } => resets.push(ResetUsed { at, guessed }),
                Over::No => {}
            }
            peak = peak.max(top);
            if over == Over::Raise {
                (prev, top) = (at, used);
                continue;
            }
            // A free reset: use since it starts from nothing, and this
            // reading's is a rise like any other.
            before_resets += peak;
            (peak, top) = (0.0, 0.0);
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
    let put = |stats: &mut Stats, k: SliceKey, x: f64| {
        let crosses = ends_in(&k);
        let v = stats.slices.entry(k).or_default();
        *field(v, w) += x;
        if crosses {
            *before_field(v, w) += x;
        }
    };
    for (i, x) in adds {
        put(stats, items[i].0.clone(), x);
    }
    for (at, x) in lost {
        let key = SliceKey {
            // (a first reading up to a minute early counts at the start:
            // a slice before the window isn't cleared when it's worked out
            // again, so it would add up)
            start: slice_start(at.max(start).min(end - Duration::seconds(1))),
            provider: provider.into(),
            account: account.into(),
            computer: String::new(),
            project: UNATTRIBUTED.into(),
            session: String::new(),
            model: String::new(),
            effort: String::new(),
            day: false,
        };
        put(stats, key, x);
    }
    WindowSummary {
        provider: provider.into(),
        account: account.into(),
        window: w,
        start,
        resets_at: g.resets,
        // (After a raise: the most used of the limit before or after it.
        // After a free reset: what was used before it, and since.)
        used: before_resets + peak.max(top),
        unattributed,
        estimated,
        readings: points.len(),
        plan: g.plan.clone(),
        full_at,
        raised_at,
        resets_used: resets,
        ended_at: None,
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
    fn a_window_across_the_merge_cutoff_keeps_its_total_scan_after_scan() {
        let mut s = Stats::default();
        reply(&mut s, "2026-12-02T10:05:00Z", "pc", "app", 1_000_000);
        reply(&mut s, "2026-12-06T10:05:00Z", "pc", "web", 1_000_000);
        let mut h = History::default();
        let r = "2026-12-08T00:00:00Z";
        reading(&mut h, "2026-12-02T10:00:00Z", 1.0, Window::Weekly, r);
        reading(&mut h, "2026-12-02T10:10:00Z", 5.0, Window::Weekly, r);
        reading(&mut h, "2026-12-06T10:00:00Z", 5.0, Window::Weekly, r);
        reading(&mut h, "2026-12-06T10:10:00Z", 8.0, Window::Weekly, r);
        let now = t("2027-01-08T12:00:00Z"); // merge cutoff 2026-12-04, inside the window
        let total = |s: &Stats| s.slices.values().map(|v| v.week_share).sum::<f64>();
        let mut seen = vec![];
        for _ in 0..3 {
            work_out(&mut s, &mut h, now);
            s.compact(now, &h);
            seen.push(total(&s));
        }
        assert_eq!(seen, vec![8.0, 8.0, 8.0]);
        // Without its summary (readings that came in late) it's kept too:
        // part of it is merged already.
        h.windows.clear();
        work_out(&mut s, &mut h, now);
        s.compact(now, &h);
        assert_eq!(total(&s), 8.0);
    }

    #[test]
    fn an_old_window_read_over_several_passes_is_worked_out_again_until_merged() {
        let mut s = Stats::default();
        let mut h = History::default();
        let r = "2026-12-08T00:00:00Z";
        reading(&mut h, "2026-12-02T10:00:00Z", 1.0, Window::Weekly, r);
        reading(&mut h, "2026-12-02T10:10:00Z", 5.0, Window::Weekly, r);
        reading(&mut h, "2026-12-06T10:00:00Z", 5.0, Window::Weekly, r);
        reading(&mut h, "2026-12-06T10:10:00Z", 8.0, Window::Weekly, r);
        let now = t("2027-01-08T12:00:00Z");
        // First pass: one reply read; no merge until a pass finds nothing new.
        reply(&mut s, "2026-12-02T10:05:00Z", "pc", "app", 1_000_000);
        work_out(&mut s, &mut h, now);
        assert_eq!(share(&s, UNATTRIBUTED).1, 4.0);
        // Second pass: the other reply.
        reply(&mut s, "2026-12-06T10:05:00Z", "pc", "web", 1_000_000);
        work_out(&mut s, &mut h, now);
        s.compact(now, &h);
        work_out(&mut s, &mut h, now);
        assert_eq!([share(&s, "h/o/app").1, share(&s, "h/o/web").1, share(&s, UNATTRIBUTED).1], [4.0, 3.0, 1.0]);
    }

    #[test]
    fn a_reading_just_before_the_window_starts_never_adds_up() {
        let mut s = Stats::default();
        let mut h = History::default();
        let r = "2026-12-08T00:00:00Z";
        reading(&mut h, "2026-11-30T23:59:30Z", 3.0, Window::Weekly, r); // half a minute early
        reading(&mut h, "2026-12-02T10:00:00Z", 3.0, Window::Weekly, r);
        let now = t("2026-12-03T12:00:00Z");
        for _ in 0..3 {
            work_out(&mut s, &mut h, now);
        }
        assert_eq!(share(&s, UNATTRIBUTED).1, 3.0);
        assert!(s.slices.keys().all(|k| k.start >= t("2026-12-01T00:00:00Z")));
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
        s.compact(now, &h);
        h.prune(now);
        assert!(s.slices.keys().all(|k| k.day));
        assert_eq!(share(&s, "h/o/app").1, 4.0);
        work_out(&mut s, &mut h, now); // nothing left to redo; nothing lost
        assert_eq!(share(&s, "h/o/app").1, 4.0);
        assert_eq!(h.windows_of("claude", "acc", Window::Weekly).count(), 1);
    }

    // --- Two windows in one quarter hour, and free resets ---

    fn codex_reply(s: &mut Stats, at: &str, project: &str, input: u64) {
        let e = Event {
            provider: "codex",
            at: t(at),
            key: String::new(),
            session: format!("s-{project}"),
            cwd: None,
            project: None,
            model: "gpt-unpriced-codex".into(),
            effort: None,
            tokens: Tokens { input, ..Default::default() },
        };
        s.add(&e, "acc", "pc", &Project { id: format!("h/o/{project}"), label: project.into() });
    }

    fn codex_reading(h: &mut History, at: &str, used: f64, w: Window, resets: &str) {
        h.add(Observation {
            provider: "codex".into(),
            account: "acc".into(),
            window: w,
            used_percent: used,
            resets_at: Some(t(resets)),
            at: t(at),
            source: "codex-app-server".into(),
            session: String::new(),
            plan: Some("plus".into()),
            raised_at: None,
        });
    }

    fn seen(h: &mut History, provider: &str, at: &str, available: u32, expires: &[&str]) {
        h.note_free_resets(super::super::limits::ResetSeen {
            provider: provider.into(),
            account: "acc".into(),
            at: t(at),
            available,
            expires: expires.iter().map(|e| t(e)).collect(),
        });
    }

    fn week(h: &History, provider: &str) -> WindowSummary {
        h.windows_of(provider, "acc", Window::Weekly).last().unwrap().clone()
    }

    #[test]
    fn a_reset_inside_a_quarter_hour_keeps_both_windows_parts() {
        // A 5-hour window ending at 10:07 and the next one beginning then:
        // both used the 10:00 slice.
        let mut s = Stats::default();
        reply(&mut s, "2026-12-13T10:02:00Z", "pc", "app", 1_000_000);
        reply(&mut s, "2026-12-13T10:10:00Z", "pc", "app", 1_000_000);
        let mut h = History::default();
        let (a, b) = ("2026-12-13T10:07:00Z", "2026-12-13T15:07:00Z");
        reading(&mut h, "2026-12-13T09:58:00Z", 10.0, Window::Session, a);
        reading(&mut h, "2026-12-13T10:05:00Z", 14.0, Window::Session, a); // +4, the earlier window
        reading(&mut h, "2026-12-13T10:08:00Z", 0.0, Window::Session, b);
        reading(&mut h, "2026-12-13T10:13:00Z", 3.0, Window::Session, b); // +3, the later one
        let now = t("2026-12-13T11:00:00Z");
        for _ in 0..3 {
            work_out(&mut s, &mut h, now);
            assert_eq!(share(&s, "h/o/app").0, 7.0, "the later window no longer wipes the earlier one's part");
        }
        let slice = s.slices.iter().find(|(k, _)| k.project == "h/o/app").unwrap().1;
        assert_eq!(slice.session_before, 4.0, "the part of the window that ended inside the slice");
    }

    #[test]
    fn a_used_codex_reset_starts_the_window_over_and_its_use_counts() {
        let mut s = Stats::default();
        let mut h = History::default();
        let wk = "2026-12-19T00:00:00Z";
        codex_reading(&mut h, "2026-12-14T10:00:00Z", 40.0, Window::Weekly, wk);
        codex_reply(&mut s, "2026-12-14T10:10:00Z", "app", 1_000);
        codex_reading(&mut h, "2026-12-14T10:20:00Z", 44.0, Window::Weekly, wk);
        seen(&mut h, "codex", "2026-12-14T10:20:00Z", 2, &[]);
        // The user uses a reset in Codex; the week empties, its reset time stays.
        codex_reading(&mut h, "2026-12-14T10:40:00Z", 0.0, Window::Weekly, wk);
        seen(&mut h, "codex", "2026-12-14T10:40:00Z", 1, &[]);
        codex_reply(&mut s, "2026-12-14T10:45:00Z", "web", 1_000);
        codex_reading(&mut h, "2026-12-14T10:55:00Z", 3.0, Window::Weekly, wk);
        work_out(&mut s, &mut h, t("2026-12-14T12:00:00Z"));
        assert_eq!(share(&s, "h/o/web").1, 3.0, "counted though it stays under the 44% before the reset");
        assert_eq!(share(&s, "h/o/app").1, 4.0);
        let w = week(&h, "codex");
        assert_eq!(w.resets_used, vec![ResetUsed { at: t("2026-12-14T10:40:00Z"), guessed: false }]);
        // 44 used before the reset and 3 since (it was 44, less than the
        // shares and Unattributed in it: 40 + 4 + 3).
        assert_eq!((w.raised_at, w.used, w.unattributed), (None, 47.0, 40.0));
        assert!(w.full_at.is_none());
    }

    #[test]
    fn without_the_count_a_codex_week_that_empties_is_a_guessed_reset_and_one_that_falls_less_a_raise() {
        let mut s = Stats::default();
        let mut h = History::default();
        let wk = "2026-12-19T00:00:00Z";
        codex_reading(&mut h, "2026-12-14T10:00:00Z", 50.0, Window::Weekly, wk);
        codex_reading(&mut h, "2026-12-14T11:00:00Z", 1.0, Window::Weekly, wk);
        codex_reading(&mut h, "2026-12-14T11:10:00Z", 2.0, Window::Weekly, wk);
        work_out(&mut s, &mut h, t("2026-12-14T12:00:00Z"));
        assert_eq!(week(&h, "codex").resets_used, vec![ResetUsed { at: t("2026-12-14T11:00:00Z"), guessed: true }]);
        // Falling to 20% (not to nothing): the limit grew.
        let mut h = History::default();
        codex_reading(&mut h, "2026-12-14T10:00:00Z", 50.0, Window::Weekly, wk);
        codex_reading(&mut h, "2026-12-14T11:00:00Z", 20.0, Window::Weekly, wk);
        codex_reading(&mut h, "2026-12-14T11:10:00Z", 22.0, Window::Weekly, wk);
        work_out(&mut s, &mut h, t("2026-12-14T12:00:00Z"));
        let w = week(&h, "codex");
        assert_eq!((w.raised_at, w.resets_used.len()), (Some(t("2026-12-14T11:00:00Z")), 0));
        // The count known on both sides and not down: a raise, even to nothing.
        let mut h = History::default();
        codex_reading(&mut h, "2026-12-14T10:00:00Z", 50.0, Window::Weekly, wk);
        seen(&mut h, "codex", "2026-12-14T10:00:00Z", 1, &[]);
        codex_reading(&mut h, "2026-12-14T11:00:00Z", 1.0, Window::Weekly, wk);
        seen(&mut h, "codex", "2026-12-14T11:00:00Z", 1, &[]);
        work_out(&mut s, &mut h, t("2026-12-14T12:00:00Z"));
        assert_eq!(week(&h, "codex").raised_at, Some(t("2026-12-14T11:00:00Z")));
    }

    #[test]
    fn a_window_with_a_free_reset_used_counts_both_halves_and_its_shares_add_up() {
        let mut s = Stats::default();
        let mut h = History::default();
        let wk = "2026-12-19T00:00:00Z";
        codex_reading(&mut h, "2026-12-14T10:00:00Z", 0.0, Window::Weekly, wk);
        codex_reply(&mut s, "2026-12-14T10:10:00Z", "app", 1_000);
        codex_reading(&mut h, "2026-12-14T10:20:00Z", 60.0, Window::Weekly, wk);
        seen(&mut h, "codex", "2026-12-14T10:20:00Z", 2, &[]);
        codex_reading(&mut h, "2026-12-14T10:40:00Z", 0.0, Window::Weekly, wk);
        seen(&mut h, "codex", "2026-12-14T10:40:00Z", 1, &[]);
        codex_reply(&mut s, "2026-12-14T10:45:00Z", "app", 1_000);
        codex_reading(&mut h, "2026-12-14T10:55:00Z", 50.0, Window::Weekly, wk);
        work_out(&mut s, &mut h, t("2026-12-14T12:00:00Z"));
        let w = week(&h, "codex");
        // Was: 60 used, and the project 110.
        assert_eq!((share(&s, "h/o/app").1, w.used, w.unattributed), (110.0, 110.0, 0.0));
        assert!(w.full_at.is_none(), "more than a limit's worth, never run out");
    }

    #[test]
    fn one_free_reset_used_starts_the_window_over_once() {
        let mut s = Stats::default();
        let mut h = History::default();
        let wk = "2026-12-19T00:00:00Z";
        codex_reading(&mut h, "2026-12-14T10:00:00Z", 0.0, Window::Weekly, wk);
        codex_reply(&mut s, "2026-12-14T10:10:00Z", "app", 1_000);
        codex_reading(&mut h, "2026-12-14T10:20:00Z", 60.0, Window::Weekly, wk);
        seen(&mut h, "codex", "2026-12-14T10:20:00Z", 1, &[]);
        // Before the count is seen down: a source a point lower (twice),
        // then the reset itself.
        codex_reading(&mut h, "2026-12-14T10:30:00Z", 59.0, Window::Weekly, wk);
        codex_reading(&mut h, "2026-12-14T10:35:00Z", 59.0, Window::Weekly, wk);
        codex_reading(&mut h, "2026-12-14T10:40:00Z", 0.0, Window::Weekly, wk);
        seen(&mut h, "codex", "2026-12-14T10:40:00Z", 0, &[]);
        codex_reply(&mut s, "2026-12-14T10:45:00Z", "app", 1_000);
        codex_reading(&mut h, "2026-12-14T10:55:00Z", 3.0, Window::Weekly, wk);
        work_out(&mut s, &mut h, t("2026-12-14T12:00:00Z"));
        let w = week(&h, "codex");
        assert_eq!(w.resets_used, vec![ResetUsed { at: t("2026-12-14T10:40:00Z"), guessed: false }]);
        // Was 122: 60, then 59 as if a second window, then 3.
        assert_eq!((w.used, share(&s, "h/o/app").1), (63.0, 63.0));
    }

    #[test]
    fn a_lone_low_codex_reading_is_not_a_reset() {
        let mut s = Stats::default();
        let mut h = History::default();
        let wk = "2026-12-19T00:00:00Z";
        codex_reading(&mut h, "2026-12-14T10:00:00Z", 50.0, Window::Weekly, wk);
        codex_reading(&mut h, "2026-12-14T10:10:00Z", 30.0, Window::Weekly, wk); // odd
        codex_reply(&mut s, "2026-12-14T10:15:00Z", "app", 1_000);
        codex_reading(&mut h, "2026-12-14T10:20:00Z", 52.0, Window::Weekly, wk);
        work_out(&mut s, &mut h, t("2026-12-14T12:00:00Z"));
        let w = week(&h, "codex");
        assert_eq!((w.raised_at, w.resets_used.len(), w.used), (None, 0, 52.0));
        assert_eq!(share(&s, "h/o/app").1, 2.0, "only the rise above 50%");
    }

    #[test]
    fn a_claude_raise_mark_with_the_count_down_is_a_reset_and_keeps_the_rates() {
        let mut s = Stats::default();
        let mut h = History::default();
        let wk = "2026-12-19T05:00:00Z";
        learn(&mut s, &mut h, "2026-12-14", "max", wk, 10.0); // 0.25 points per dollar
        seen(&mut h, "claude", "2026-12-14T20:00:00Z", 1, &["2026-12-24T08:00:00Z"]);
        // The status line sees the week fall with the same reset time (the
        // hook marks it like a raise); the count went down meanwhile.
        let at = "2026-12-15T09:00:00Z";
        reading_raised(&mut h, at, 0.0, wk, at);
        seen(&mut h, "claude", "2026-12-15T09:02:00Z", 0, &[]);
        work_out(&mut s, &mut h, t("2026-12-15T10:00:00Z"));
        let w = week(&h, "claude");
        assert_eq!((w.raised_at, w.resets_used.clone()), (None, vec![ResetUsed { at: t(at), guessed: false }]));
        // A reset doesn't change what a dollar moves (unlike a raise).
        assert!((week_points_per_dollar(&s, &h, "claude", "acc", t("2026-12-15T09:30:00Z")).unwrap() - 0.25).abs() < 1e-9);
    }

    #[test]
    fn a_5_hour_window_the_next_one_began_inside_ended_early() {
        let mut s = Stats::default();
        let mut h = History::default();
        reading(&mut h, "2026-12-13T10:30:00Z", 60.0, Window::Session, "2026-12-13T15:00:00Z");
        seen(&mut h, "claude", "2026-12-13T10:30:00Z", 1, &[]);
        // A 5-hour reset at 12:00: the next window runs 12:00-17:00.
        reading(&mut h, "2026-12-13T12:05:00Z", 2.0, Window::Session, "2026-12-13T17:00:00Z");
        seen(&mut h, "claude", "2026-12-13T12:05:00Z", 0, &[]);
        reading(&mut h, "2026-12-13T12:05:00Z", 30.0, Window::Weekly, "2026-12-19T05:00:00Z");
        work_out(&mut s, &mut h, t("2026-12-13T13:00:00Z"));
        let first = h.windows_of("claude", "acc", Window::Session).next().unwrap().clone();
        assert_eq!((first.ended_at, first.end()), (Some(t("2026-12-13T12:00:00Z")), t("2026-12-13T12:00:00Z")));
        assert_eq!(first.resets_used, vec![ResetUsed { at: t("2026-12-13T12:00:00Z"), guessed: false }]);
        assert!(week(&h, "claude").resets_used.is_empty(), "a 5-hour reset leaves the week alone");
    }

    #[test]
    fn a_new_plan_that_began_a_new_window_early_is_no_reset() {
        let mut s = Stats::default();
        let mut h = History::default();
        codex_reading(&mut h, "2026-12-14T10:00:00Z", 60.0, Window::Weekly, "2026-12-19T00:00:00Z");
        codex_reading(&mut h, "2026-12-15T09:00:00Z", 1.0, Window::Weekly, "2026-12-22T09:00:00Z");
        h.observations.last_mut().unwrap().plan = Some("pro".into());
        work_out(&mut s, &mut h, t("2026-12-15T10:00:00Z"));
        let first = h.windows_of("codex", "acc", Window::Weekly).next().unwrap().clone();
        assert_eq!((first.ended_at, first.resets_used.len()), (Some(t("2026-12-15T09:00:00Z")), 0));
    }

    #[test]
    fn a_reply_without_a_price_among_priced_ones_still_gets_its_part() {
        let mut s = Stats::default();
        reply(&mut s, "2026-12-13T10:02:00Z", "pc", "app", 1_000_000); // Opus 5.5: $4
        let e = Event {
            provider: "claude",
            at: t("2026-12-13T10:03:00Z"),
            key: String::new(),
            session: "s-web".into(),
            cwd: None,
            project: None,
            model: "claude-new-model".into(), // not in the price table
            effort: None,
            tokens: Tokens { input: 1_000_000, ..Default::default() },
        };
        s.add(&e, "acc", "pc", &Project { id: "h/o/web".into(), label: "web".into() });
        let mut h = History::default();
        let r = "2026-12-13T14:00:00Z";
        reading(&mut h, "2026-12-13T10:00:00Z", 10.0, Window::Session, r);
        reading(&mut h, "2026-12-13T10:10:00Z", 14.0, Window::Session, r);
        work_out(&mut s, &mut h, t("2026-12-13T11:00:00Z"));
        // The same tokens of the same kind: weighed alike (it used to get nothing).
        assert_eq!((share(&s, "h/o/app").0, share(&s, "h/o/web").0), (2.0, 2.0));
        // Its cost stays unknown.
        assert!(s.slices.iter().any(|(k, v)| k.project == "h/o/web" && v.cost == 0.0 && v.unpriced == 1));
    }

    #[test]
    fn codex_replies_are_weighed_by_price_now() {
        // Cache reads cost a twentieth of input: a reply that mostly re-reads
        // its context weighs much less than its token count says.
        let mut s = Stats::default();
        let add = |s: &mut Stats, at: &str, project: &str, tokens: Tokens| {
            let e = Event { provider: "codex", at: t(at), key: String::new(), session: format!("s-{project}"), cwd: None, project: None, model: "gpt-6.2-sol".into(), effort: None, tokens };
            s.add(&e, "acc", "pc", &Project { id: format!("h/o/{project}"), label: project.into() });
        };
        add(&mut s, "2026-12-14T10:02:00Z", "fresh", Tokens { input: 100_000, ..Default::default() }); // $0.20
        add(&mut s, "2026-12-14T10:03:00Z", "reread", Tokens { input: 100_000, cache_read: 1_900_000, ..Default::default() }); // $0.39
        let mut h = History::default();
        let wk = "2026-12-19T00:00:00Z";
        codex_reading(&mut h, "2026-12-14T10:00:00Z", 10.0, Window::Weekly, wk);
        codex_reading(&mut h, "2026-12-14T10:10:00Z", 15.9, Window::Weekly, wk);
        work_out(&mut s, &mut h, t("2026-12-14T11:00:00Z"));
        let (fresh, reread) = (share(&s, "h/o/fresh").1, share(&s, "h/o/reread").1);
        assert!((fresh - 2.0).abs() < 1e-9 && (reread - 3.9).abs() < 1e-9, "{fresh} {reread}");
    }


    /// The store as saved and read back (an app restart).
    fn reload(s: &Stats) -> Stats {
        serde_json::from_str(&serde_json::to_string(s).unwrap()).unwrap()
    }

    /// The store as 0.1.6 saved it: no `*_before`.
    fn as_0_1_6(s: &mut Stats) {
        for v in s.slices.values_mut() {
            (v.week_before, v.session_before) = (0.0, 0.0);
        }
    }

    fn total(s: &Stats) -> (f64, f64) {
        s.slices.values().fold((0.0, 0.0), |a, v| (a.0 + v.session_share, a.1 + v.week_share))
    }

    #[test]
    fn a_window_ending_inside_a_slice_counts_once_through_restarts_and_from_0_1_6() {
        let mut s = Stats::default();
        reply(&mut s, "2026-12-13T14:03:00Z", "pc", "app", 1_000_000);
        let mut h = History::default();
        let r = "2026-12-13T14:07:00Z"; // 5-hour window 09:07-14:07, nothing after it
        reading(&mut h, "2026-12-13T14:01:00Z", 10.0, Window::Session, r);
        reading(&mut h, "2026-12-13T14:05:00Z", 14.0, Window::Session, r);
        let now = t("2026-12-13T16:00:00Z");
        for _ in 0..3 {
            work_out(&mut s, &mut h, now);
            work_out(&mut s, &mut h, now); // a second pass in the same run
            assert_eq!(share(&s, "h/o/app").0, 4.0);
            s = reload(&s); // was 4, 8, 12
        }
        // Saved by 0.1.6 (4 points, no `*_before`): still 4, not 8.
        as_0_1_6(&mut s);
        work_out(&mut s, &mut h, now);
        assert_eq!(share(&s, "h/o/app").0, 4.0);
    }

    #[test]
    fn two_windows_in_one_slice_keep_both_parts_through_restarts_and_from_0_1_6() {
        let mut s = Stats::default();
        reply(&mut s, "2026-12-13T10:03:00Z", "pc", "a", 1_000_000); // the window ending at 10:07
        reply(&mut s, "2026-12-13T10:10:00Z", "pc", "b", 1_000_000); // the one starting then
        let mut h = History::default();
        reading(&mut h, "2026-12-13T10:01:00Z", 10.0, Window::Session, "2026-12-13T10:07:00Z");
        reading(&mut h, "2026-12-13T10:05:00Z", 14.0, Window::Session, "2026-12-13T10:07:00Z");
        reading(&mut h, "2026-12-13T10:08:00Z", 0.0, Window::Session, "2026-12-13T15:07:00Z");
        reading(&mut h, "2026-12-13T10:12:00Z", 3.0, Window::Session, "2026-12-13T15:07:00Z");
        let now = t("2026-12-13T16:00:00Z");
        work_out(&mut s, &mut h, now);
        // The fresh calculation: per project, the window ending at 10:07's
        // part of the 10:00 slice, and the slice's total.
        let parts = |s: &Stats| {
            let mut v: Vec<(String, f64, f64)> = s.slices.iter().map(|(k, v)| (k.project.clone(), v.session_share, v.session_before)).collect();
            v.sort_by(|a, b| a.0.cmp(&b.0));
            v
        };
        let fresh = parts(&s);
        assert!(fresh.iter().any(|p| p.2 > 0.0) && fresh.iter().any(|p| p.1 > p.2), "both windows have a part: {fresh:?}");
        for _ in 0..2 {
            s = reload(&s);
            work_out(&mut s, &mut h, now);
            assert_eq!(parts(&s), fresh);
        }
        // 0.1.6 kept only the later window's part (the earlier one's was
        // cleared when the later one was worked out), and no `*_before`:
        // after the update, both parts again.
        for v in s.slices.values_mut() {
            v.session_share -= v.session_before;
        }
        as_0_1_6(&mut s);
        assert!(total(&s).0 < fresh.iter().map(|p| p.1).sum::<f64>());
        work_out(&mut s, &mut h, now);
        assert_eq!(parts(&s), fresh);
    }

    #[test]
    fn an_old_before_left_where_a_reset_time_moved_counts_nothing() {
        let mut s = Stats::default();
        reply(&mut s, "2026-12-13T10:03:00Z", "pc", "app", 1_000_000);
        let mut h = History::default();
        let r = "2026-12-13T10:17:00Z"; // the reset was first seen as 10:07
        reading(&mut h, "2026-12-13T10:01:00Z", 10.0, Window::Session, r);
        reading(&mut h, "2026-12-13T10:05:00Z", 14.0, Window::Session, r);
        let now = t("2026-12-13T16:00:00Z");
        work_out(&mut s, &mut h, now);
        let fresh = share(&s, "h/o/app").0;
        assert_eq!(fresh, 4.0);
        // Left over from when the window ended inside the 10:00 slice.
        for v in s.slices.values_mut() {
            v.session_before = 4.0;
        }
        work_out(&mut s, &mut h, now);
        assert_eq!(share(&s, "h/o/app").0, fresh);
        let v = s.slices.values().next().unwrap();
        assert_eq!(v.session_before, 0.0);
    }
}
