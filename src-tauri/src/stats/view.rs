//! What the Stats window shows for one account and one time range: totals,
//! the share of the limit, projects (with their sessions), the model /
//! effort / computer splits, the chart over time and the plan changes. Pure:
//! built from the store (shares are worked out into it by `shares`), so it is
//! tested without the app.

use super::limits::{History, Window, WindowSummary};
use super::shares::{length, tolerance};
use super::{SliceKey, SliceValue, Stats, Tokens, SLICE_MINUTES, UNATTRIBUTED};
use chrono::{DateTime, Datelike, Duration, FixedOffset, NaiveDateTime, Timelike, Utc};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Range {
    /// A 5-hour window: `Query::back` 0 is the current one, 1 the one before...
    Session,
    /// A weekly window, the same way.
    Week,
    /// Since local midnight.
    Today,
    /// The last n days.
    Days(i64),
    /// Everything kept.
    All,
    /// From .. to (the window works them out from local dates).
    Custom(DateTime<Utc>, DateTime<Utc>),
}

impl Range {
    pub fn parse(s: &str) -> Option<Range> {
        Some(match s {
            "session" => Range::Session,
            "week" => Range::Week,
            "today" => Range::Today,
            "30d" => Range::Days(30),
            "90d" => Range::Days(90),
            "365d" => Range::Days(365),
            "all" => Range::All,
            _ => return None,
        })
    }
}

/// What the numbers are in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Measure {
    /// Percentage points of the limit: the 5-hour limit for 5-hour windows,
    /// the weekly limit for everything else.
    Percent,
    /// Estimated list-price dollars.
    Cost,
    Tokens,
}

impl Measure {
    pub fn parse(s: &str) -> Measure {
        match s {
            "cost" => Measure::Cost,
            "tokens" => Measure::Tokens,
            _ => Measure::Percent,
        }
    }
}

pub struct Query<'a> {
    pub provider: &'a str,
    pub account: &'a str,
    pub range: Range,
    /// For the 5-hour and weekly ranges: how many windows back.
    pub back: usize,
    pub measure: Measure,
    pub now: DateTime<Utc>,
    /// When the account's windows reset next, if known (from its card).
    pub session_resets: Option<DateTime<Utc>>,
    pub weekly_resets: Option<DateTime<Utc>>,
    /// This computer's offset from UTC now (local days and hours).
    pub offset: FixedOffset,
    /// This computer's device id and the names of all computers.
    pub me: &'a str,
    pub computer_names: &'a HashMap<String, String>,
    /// Only these projects (a report of some of them); None: all. Rises no
    /// reply explains (Unattributed) stay.
    pub only: Option<&'a std::collections::BTreeSet<String>>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Total {
    pub replies: u64,
    pub tokens: Tokens,
    pub total_tokens: u64,
    /// Estimated list-price dollars of the priced replies.
    pub cost: f64,
    /// Replies whose model has no price (their cost is unknown, not $0).
    pub unpriced: u64,
    /// Percentage points of the limit (see `Measure::Percent`); None when
    /// the range has no readings of it.
    pub share: Option<f64>,
    /// This item's part of the range (0..=1) in the shown measure. For the bars.
    pub part: f64,
}

impl Total {
    fn add(&mut self, v: &SliceValue, share: Option<f64>) {
        self.replies += v.replies;
        self.tokens.add(&v.tokens);
        self.total_tokens = self.tokens.total();
        self.cost += v.cost;
        self.unpriced += v.unpriced;
        if let Some(s) = share {
            *self.share.get_or_insert(0.0) += s;
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Session {
    pub id: String,
    /// Claude Code's title for it; None for sessions without one (the page
    /// names those by their start time).
    pub title: Option<String>,
    pub start: DateTime<Utc>,
    pub end: DateTime<Utc>,
    /// Older than 35 days: only its days are known, not its times.
    pub whole_days: bool,
    pub total: Total,
}

#[derive(Debug, Clone, Serialize)]
pub struct Project {
    pub id: String,
    pub label: String,
    pub total: Total,
    pub sessions: Vec<Session>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Split {
    pub name: String,
    pub total: Total,
    /// For the computer split: this computer.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub me: bool,
}

/// The limit in this range.
#[derive(Debug, Clone, Serialize)]
pub struct Limit {
    /// "session" (the 5-hour limit) or "weekly".
    pub window: Window,
    /// Percentage points used in the range: for a window its highest
    /// reading; else what the range's replies and Unattributed used.
    pub used: f64,
    /// Rises no reply explains: use nothing here saw (claude.ai, the apps,
    /// a computer that doesn't sync stats, before readings began).
    pub unattributed: f64,
    /// Of `used`, what replies got by estimate across gaps in the readings
    /// (a window only).
    pub estimated: f64,
    /// When readings of this limit start: earlier parts of the range have
    /// no share.
    pub since: DateTime<Utc>,
    /// When this account's limit history begins: its first reading of this
    /// limit (inside a window too, unlike `since`). Use before it can only be
    /// Unattributed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub history_from: Option<DateTime<Utc>>,
}

/// The first reading of one account's limit; once old readings are pruned,
/// the start of the oldest window kept (the history began by then).
fn history_from(history: &History, provider: &str, account: &str, kind: Window) -> Option<DateTime<Utc>> {
    let first = history.series(provider, account, kind).map(|o| o.at).min();
    let oldest = history.windows_of(provider, account, kind).min_by_key(|w| w.start);
    match (first, oldest) {
        (Some(at), Some(w)) if at >= w.resets_at => Some(w.start),
        (Some(at), _) => Some(at),
        (None, Some(w)) => Some(w.start),
        (None, None) => None,
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Bucket {
    pub start: DateTime<Utc>,
    /// Per `Chart::keys` entry, in the view's measure.
    pub parts: Vec<f64>,
    pub total: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Chart {
    /// "quarter" (15 minutes), "hour", "day" or "week".
    pub unit: &'static str,
    /// The projects with their own colour (the top ones), then "" for all
    /// the others together if any, then `UNATTRIBUTED` (percent only) if any.
    pub keys: Vec<String>,
    pub buckets: Vec<Bucket>,
}

/// A free reset used (`kind` "reset"), or the limit raised ("raised"), at
/// `at`: usage started over there.
#[derive(Debug, Clone, Serialize)]
pub struct LimitMark {
    pub at: DateTime<Utc>,
    pub kind: &'static str,
    /// Taken from the readings alone, not from the count of free resets.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub guessed: bool,
    /// Which limits it emptied (a full reset both; a 5-hour reset one).
    pub five_hour: bool,
    pub weekly: bool,
}

/// The account was seen on a new plan from `at`.
#[derive(Debug, Clone, Serialize)]
pub struct PlanMark {
    pub at: DateTime<Utc>,
    pub plan: String,
    pub before: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct View {
    pub from: DateTime<Utc>,
    pub to: DateTime<Utc>,
    /// The window's start wasn't known (no reading yet): the range is the
    /// last 5 hours / 7 days instead.
    pub approximate: bool,
    /// For the 5-hour and weekly ranges: an earlier / later window exists.
    pub prev: bool,
    pub next: bool,
    /// What the numbers are in (the one asked for, if this range has it).
    pub measure: Measure,
    pub can_percent: bool,
    /// Something in the range has a price.
    pub can_cost: bool,
    pub total: Total,
    pub limit: Option<Limit>,
    pub projects: Vec<Project>,
    pub models: Vec<Split>,
    pub efforts: Vec<Split>,
    pub computers: Vec<Split>,
    /// Replies of this provider in the range, on this computer, from
    /// sessions not matched to an account yet (not counted above).
    pub unmatched: u64,
    pub chart: Chart,
    /// Plan changes in the range, and the plan at its end.
    pub plans: Vec<PlanMark>,
    pub plan: Option<String>,
    /// Free resets used and limits raised in the range, oldest first.
    pub marks: Vec<LimitMark>,
    /// A window with merged days that don't say which window their share
    /// belongs to (merged by 0.1.8 or earlier) while another window touches
    /// that day too: that share is left out of its projects and the chart,
    /// so they show less than it used.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub days_unsplit: bool,
    /// A window holding part of a day older than 35 days (kept whole): its
    /// replies, tokens and cost count all of that day.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub whole_days: bool,
}

/// Projects with their own colour in the chart.
const CHART_KEYS: usize = 4;

fn slice_len() -> Duration {
    Duration::minutes(SLICE_MINUTES)
}

fn span(k: &SliceKey) -> Duration {
    if k.day { Duration::days(1) } else { slice_len() }
}

fn local(t: DateTime<Utc>, offset: FixedOffset) -> NaiveDateTime {
    t.naive_utc() + Duration::seconds(offset.local_minus_utc() as i64)
}

fn utc(n: NaiveDateTime, offset: FixedOffset) -> DateTime<Utc> {
    (n - Duration::seconds(offset.local_minus_utc() as i64)).and_utc()
}

fn local_midnight(now: DateTime<Utc>, offset: FixedOffset) -> DateTime<Utc> {
    utc(local(now, offset).date().and_hms_opt(0, 0, 0).unwrap(), offset)
}

struct Bounds {
    from: DateTime<Utc>,
    to: DateTime<Utc>,
    approximate: bool,
    /// The window the range is, for 5-hour / weekly ranges.
    window: Option<(Window, Option<WindowSummary>)>,
    prev: bool,
    next: bool,
}

fn window_bounds(history: &History, q: &Query, w: Window) -> Bounds {
    let len = length(w);
    let resets = match w {
        Window::Session => q.session_resets,
        Window::Weekly => q.weekly_resets,
    };
    let current = resets.filter(|r| *r > q.now && *r - q.now <= len);
    let same = |s: &&WindowSummary, r: DateTime<Utc>| (s.resets_at - r).abs() <= tolerance(w);
    let all: Vec<&WindowSummary> = history.windows_of(q.provider, q.account, w).collect();
    // Past windows, newest first (the current one isn't one of them).
    let past: Vec<&WindowSummary> =
        all.iter().rev().filter(|s| s.resets_at <= q.now && current.is_none_or(|r| !same(s, r))).copied().collect();
    if q.back == 0 {
        let prev = !past.is_empty();
        return match current {
            Some(r) => {
                let summary = all.iter().find(|s| same(s, r)).map(|s| (*s).clone());
                Bounds { from: r - len, to: q.now, approximate: false, window: Some((w, summary)), prev, next: false }
            }
            None => Bounds { from: q.now - len, to: q.now, approximate: true, window: None, prev, next: false },
        };
    }
    match past.get(q.back - 1) {
        Some(s) => Bounds {
            from: s.start,
            to: s.end(),
            approximate: false,
            window: Some((w, Some((*s).clone()))),
            prev: past.len() > q.back,
            next: true,
        },
        // Further back than there are windows: the oldest one.
        None if !past.is_empty() => window_bounds(history, &Query { back: past.len(), ..*q }, w),
        None => window_bounds(history, &Query { back: 0, ..*q }, w),
    }
}

fn bounds(stats: &Stats, history: &History, q: &Query) -> Bounds {
    let plain = |from| Bounds { from, to: q.now, approximate: false, window: None, prev: false, next: false };
    match q.range {
        Range::Session => window_bounds(history, q, Window::Session),
        Range::Week => window_bounds(history, q, Window::Weekly),
        Range::Today => plain(local_midnight(q.now, q.offset)),
        Range::Days(n) => plain(q.now - Duration::days(n)),
        Range::All => plain(
            stats
                .slices
                .keys()
                .filter(|k| k.provider == q.provider && k.account == q.account)
                .map(|k| k.start)
                .min()
                .map_or(q.now - Duration::days(1), |s| s.min(q.now - Duration::days(1))),
        ),
        Range::Custom(from, to) => Bounds { from, to: to.min(q.now).max(from), ..plain(from) },
    }
}

fn in_range(k: &SliceKey, from: DateTime<Utc>, to: DateTime<Utc>) -> bool {
    k.start + span(k) > from && k.start < to
}

#[derive(Clone, Copy)]
enum Unit {
    Quarter,
    Hour,
    Day,
    Week,
}

impl Unit {
    fn name(self) -> &'static str {
        match self {
            Unit::Quarter => "quarter",
            Unit::Hour => "hour",
            Unit::Day => "day",
            Unit::Week => "week",
        }
    }
    fn start(self, t: NaiveDateTime) -> NaiveDateTime {
        let midnight = t.date().and_hms_opt(0, 0, 0).unwrap();
        match self {
            Unit::Quarter => midnight + Duration::minutes((t.hour() * 60 + t.minute() / 15 * 15) as i64),
            Unit::Hour => midnight + Duration::hours(t.hour() as i64),
            Unit::Day => midnight,
            Unit::Week => midnight - Duration::days(t.weekday().num_days_from_monday() as i64),
        }
    }
    fn step(self) -> Duration {
        match self {
            Unit::Quarter => Duration::minutes(15),
            Unit::Hour => Duration::hours(1),
            Unit::Day => Duration::days(1),
            Unit::Week => Duration::days(7),
        }
    }
}

fn chart(q: &Query, b: &Bounds, items: &[(&SliceKey, &SliceValue)], keys: Vec<String>, value: &dyn Fn(&SliceKey, &SliceValue) -> f64) -> Chart {
    let length = b.to - b.from;
    let unit = match q.range {
        Range::Session => Unit::Quarter,
        Range::Today => Unit::Hour,
        _ if length <= Duration::days(2) => Unit::Hour,
        _ if length <= Duration::days(120) => Unit::Day,
        _ => Unit::Week,
    };
    let mut buckets = vec![];
    let mut index: HashMap<NaiveDateTime, usize> = HashMap::new();
    let end = local(b.to, q.offset);
    let mut s = unit.start(local(b.from, q.offset));
    while s < end && buckets.len() < 500 {
        index.insert(s, buckets.len());
        buckets.push(Bucket { start: utc(s, q.offset), parts: vec![0.0; keys.len()], total: 0.0 });
        s += unit.step();
    }
    let other = keys.iter().position(|k| k.is_empty());
    for (k, v) in items {
        // A merged day is a UTC day: it goes on that date.
        let at = if k.day { k.start.naive_utc() } else { local(k.start, q.offset) };
        let Some(&i) = index.get(&unit.start(at)).or(if buckets.is_empty() { None } else { Some(&0) }) else { continue };
        let slot = if k.project == UNATTRIBUTED { keys.iter().position(|id| id == UNATTRIBUTED) } else { keys.iter().position(|id| id == &k.project).or(other) };
        let Some(slot) = slot else { continue };
        let x = value(k, v);
        buckets[i].parts[slot] += x;
        buckets[i].total += x;
    }
    Chart { unit: unit.name(), keys, buckets }
}

fn sort_by_part<T>(v: &mut [T], total: impl Fn(&T) -> &Total) {
    v.sort_by(|a, b| {
        let (a, b) = (total(a), total(b));
        b.part.partial_cmp(&a.part).unwrap_or(std::cmp::Ordering::Equal).then(b.total_tokens.cmp(&a.total_tokens))
    });
}

pub fn build(stats: &Stats, history: &History, q: &Query) -> View {
    let b = bounds(stats, history, q);
    let kind = if q.range == Range::Session { Window::Session } else { Window::Weekly };
    // A 5-hour or weekly range takes only its own window's part of a
    // quarter hour it shares with the window before or after it (a reset
    // inside the slice): the part of the window ending inside a slice is
    // its `*_before`.
    // A merged day takes this window's own part of it (`SliceValue::week_parts`):
    // it holds several 5-hour windows, and two weeks where one ends that
    // day. What a day doesn't place in a window (merged by 0.1.8 or
    // earlier) is this window's only where that's clear; else it's left
    // out, and said.
    let own = b.window.as_ref().map(|(_, s)| (b.from, s.as_ref().map(|s| s.end()).filter(|e| *e == b.to)));
    // (this window's share of a slice; of a merged day, also what isn't placed)
    let share_and_unplaced = |k: &SliceKey, v: &SliceValue| -> (f64, f64) {
        let (all, before, parts) = match kind {
            Window::Session => (v.session_share, v.session_before, &v.session_parts),
            Window::Weekly => (v.week_share, v.week_before, &v.week_parts),
        };
        if k.day {
            if b.window.is_none() {
                return (all, 0.0);
            }
            let this = |s: DateTime<Utc>| (s - b.from).abs() <= Duration::minutes(1);
            let mine: f64 = parts.iter().filter(|(s, _)| this(*s)).map(|(_, x)| x).sum();
            let placed: f64 = parts.iter().map(|(_, x)| x).sum();
            let rest = (all - placed).max(0.0);
            // What isn't placed is this window's when the day is all inside
            // it, or no other window of its kind touches the day; a part
            // placed in another window (two overlapping) never is.
            let next = k.start + Duration::days(1);
            let whole = k.start >= b.from && next <= b.to;
            let alone = whole || !history.windows_of(&k.provider, &k.account, kind).any(|s| s.start < next && s.end() > k.start && !this(s.start));
            return if alone { (mine + rest, 0.0) } else { (mine, rest) };
        }
        let inside = |t: DateTime<Utc>| k.start < t && t < k.start + slice_len();
        let x = match own {
            Some((_, Some(end))) if inside(end) => before,
            Some((from, _)) if inside(from) => (all - before).max(0.0),
            _ => all,
        };
        (x, 0.0)
    };
    let share_of = |k: &SliceKey, v: &SliceValue| share_and_unplaced(k, v).0;
    let mut unmatched = 0;
    let mut items: Vec<(&SliceKey, &SliceValue)> = vec![];
    let mut lost: Vec<(&SliceKey, &SliceValue)> = vec![];
    let mut unplaced = 0.0;
    // A window holding part of a merged day: its replies, tokens and cost
    // count all of that day (the day's times are gone).
    let mut whole_days = false;
    for (k, v) in &stats.slices {
        if k.provider != q.provider || !in_range(k, b.from, b.to) {
            continue;
        }
        if k.account.is_empty() {
            if k.computer == q.me {
                unmatched += v.replies;
            }
        } else if k.account == q.account {
            unplaced += share_and_unplaced(k, v).1;
            whole_days |= k.day && b.window.is_some() && !(k.start >= b.from && k.start + Duration::days(1) <= b.to);
            if k.project == UNATTRIBUTED {
                lost.push((k, v));
            } else if q.only.is_some_and(|only| !only.contains(&k.project)) {
                continue;
            } else {
                items.push((k, v));
            }
        }
    }
    let unattributed: f64 = lost.iter().map(|(k, v)| share_of(k, v)).sum();

    // The limit: a window's own summary, else what the range's slices used.
    let since = history.windows_of(q.provider, q.account, kind).map(|s| s.start).min();
    let began = history_from(history, q.provider, q.account, kind);
    let limit = match (&b.window, since) {
        (Some((w, Some(s))), _) => Some(Limit { window: *w, used: s.used, unattributed: s.unattributed, estimated: s.estimated, since: s.start, history_from: began }),
        (Some(_), _) | (None, None) => None,
        (None, Some(since)) if since >= b.to || q.range == Range::Session => None,
        (None, Some(since)) => {
            let shared: f64 = items.iter().map(|(k, v)| share_of(k, v)).sum();
            Some(Limit { window: kind, used: shared + unattributed, unattributed, estimated: 0.0, since, history_from: began })
        }
    };
    let can_percent = limit.is_some();
    let can_cost = items.iter().any(|(_, v)| v.cost > 0.0);
    let measure = match q.measure {
        Measure::Percent if can_percent => Measure::Percent,
        Measure::Cost if can_cost => Measure::Cost,
        Measure::Tokens => Measure::Tokens,
        _ if can_percent => Measure::Percent,
        _ if can_cost => Measure::Cost,
        _ => Measure::Tokens,
    };
    let value = |t: &Total| match measure {
        Measure::Percent => t.share.unwrap_or(0.0),
        Measure::Cost => t.cost,
        Measure::Tokens => t.total_tokens as f64,
    };
    let slice_value = |k: &SliceKey, v: &SliceValue| match measure {
        Measure::Percent => share_of(k, v),
        Measure::Cost => v.cost,
        Measure::Tokens => v.tokens.total() as f64,
    };
    let share = |k: &SliceKey, v: &SliceValue| if can_percent { Some(share_of(k, v)) } else { None };

    let mut total = Total::default();
    let mut projects: BTreeMap<String, (Total, BTreeMap<String, Session>)> = BTreeMap::new();
    let mut models: BTreeMap<String, Total> = BTreeMap::new();
    let mut efforts: BTreeMap<String, Total> = BTreeMap::new();
    let mut computers: BTreeMap<String, Total> = BTreeMap::new();
    for (k, v) in &items {
        let sh = share(k, v);
        total.add(v, sh);
        let (pt, sessions) = projects.entry(k.project.clone()).or_default();
        pt.add(v, sh);
        if !k.session.is_empty() {
            let end = k.start + span(k);
            let s = sessions.entry(k.session.clone()).or_insert_with(|| Session {
                id: k.session.clone(),
                title: stats.title_of(&k.session),
                start: k.start,
                end,
                whole_days: k.day,
                total: Total::default(),
            });
            s.start = s.start.min(k.start);
            s.end = s.end.max(end);
            s.whole_days |= k.day;
            s.total.add(v, sh);
        }
        models.entry(k.model.clone()).or_default().add(v, sh);
        efforts.entry(k.effort.clone()).or_default().add(v, sh);
        computers.entry(k.computer.clone()).or_default().add(v, sh);
    }
    if can_percent {
        total.share.get_or_insert(0.0);
    }
    let whole = match (&limit, measure) {
        (Some(l), Measure::Percent) => l.used,
        _ => value(&total),
    };
    let finish = |t: &mut Total| t.part = if whole > 0.0 { value(t) / whole } else { 0.0 };

    // Labels: two different projects with the same name show their owner too.
    let mut label_count: HashMap<String, usize> = HashMap::new();
    for id in projects.keys() {
        *label_count.entry(stats.projects.get(id).cloned().unwrap_or_default()).or_default() += 1;
    }
    let mut out_projects: Vec<Project> = projects
        .into_iter()
        .map(|(id, (mut t, sessions))| {
            let base = stats.projects.get(&id).cloned().unwrap_or_else(|| super::project::NO_PROJECT.to_string());
            let label = match id.split('/').collect::<Vec<_>>()[..] {
                [_, .., owner, _] if label_count.get(&base).copied().unwrap_or(0) > 1 => format!("{base} ({owner})"),
                _ => base,
            };
            let mut sessions: Vec<Session> = sessions.into_values().collect();
            for s in &mut sessions {
                finish(&mut s.total);
            }
            sessions.sort_by(|a, b| b.end.cmp(&a.end));
            finish(&mut t);
            Project { id, label, total: t, sessions }
        })
        .collect();
    sort_by_part(&mut out_projects, |p| &p.total);

    let split = |m: BTreeMap<String, Total>, name: &dyn Fn(&str) -> (String, bool)| {
        let mut v: Vec<Split> = m
            .into_iter()
            .map(|(k, mut t)| {
                finish(&mut t);
                let (name, me) = name(&k);
                Split { name, total: t, me }
            })
            .collect();
        sort_by_part(&mut v, |s| &s.total);
        v
    };
    let models = split(models, &|k| (if k.is_empty() { "Unknown model".into() } else { k.to_string() }, false));
    let efforts = split(efforts, &|k| (if k.is_empty() { "Not recorded".into() } else { k.to_string() }, false));
    let computers = split(computers, &|k| {
        let me = k == q.me;
        let name = q.computer_names.get(k).cloned().unwrap_or_else(|| if me { "This computer".into() } else { "Other computer".into() });
        (name, me)
    });
    finish(&mut total);

    // The chart colours the top projects (in the list's order), puts the rest
    // together, and in percent shows Unattributed too.
    let mut keys: Vec<String> = out_projects.iter().take(CHART_KEYS).map(|p| p.id.clone()).collect();
    if out_projects.len() > CHART_KEYS {
        keys.push(String::new());
    }
    let mut chart_items = items.clone();
    if measure == Measure::Percent && unattributed > 0.0 {
        keys.push(UNATTRIBUTED.into());
        chart_items.extend(lost.iter().copied());
    }
    let chart = chart(q, &b, &chart_items, keys, &slice_value);

    // Plan changes in the range (a change at its very start too), and the plan at its end.
    let changes: Vec<_> = history.plans_of(q.provider, q.account).collect();
    let mut plans = vec![];
    let mut plan = None;
    for (i, c) in changes.iter().enumerate() {
        if c.at <= b.to {
            plan = Some(c.plan.clone());
        }
        if c.at >= b.from && c.at <= b.to && i > 0 {
            plans.push(PlanMark { at: c.at, plan: c.plan.clone(), before: Some(changes[i - 1].plan.clone()) });
        }
    }
    // Free resets used (seen in either window: one full reset empties both)
    // and raises of the limit shown, in the range.
    let mut marks: Vec<LimitMark> = vec![];
    let near = Duration::minutes(SLICE_MINUTES);
    for w in [Window::Session, Window::Weekly] {
        for s in history.windows_of(q.provider, q.account, w) {
            for r in s.resets_used.iter().filter(|r| r.at >= b.from && r.at <= b.to) {
                match marks.iter_mut().find(|m| m.kind == "reset" && (m.at - r.at).abs() <= near) {
                    Some(m) => {
                        m.at = m.at.min(r.at);
                        m.guessed &= r.guessed;
                        m.five_hour |= w == Window::Session;
                        m.weekly |= w == Window::Weekly;
                    }
                    None => marks.push(LimitMark { at: r.at, kind: "reset", guessed: r.guessed, five_hour: w == Window::Session, weekly: w == Window::Weekly }),
                }
            }
            if let Some(at) = s.raised_at.filter(|at| w == kind && *at >= b.from && *at <= b.to) {
                marks.push(LimitMark { at, kind: "raised", guessed: false, five_hour: w == Window::Session, weekly: w == Window::Weekly });
            }
        }
    }
    marks.sort_by_key(|m| m.at);
    View {
        from: b.from,
        to: b.to,
        approximate: b.approximate,
        prev: b.prev,
        next: b.next,
        measure,
        can_percent,
        can_cost,
        total,
        limit,
        projects: out_projects,
        models,
        efforts,
        computers,
        unmatched,
        chart,
        plans,
        plan,
        marks,
        days_unsplit: unplaced > 1e-9,
        whole_days,
    }
}

#[cfg(test)]
mod tests {
    use super::super::limits::Observation;
    use super::super::project::Project as P;
    use super::super::{shares, Event};
    use super::*;

    fn t(s: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
    }

    fn add(s: &mut Stats, at: &str, account: &str, computer: &str, project: &str, session: &str, model: &str, input: u64) {
        let e = Event {
            provider: "claude",
            at: t(at),
            key: String::new(),
            session: session.into(),
            cwd: None,
            project: None,
            model: model.into(),
            effort: Some("high".into()),
            tokens: Tokens { input, ..Default::default() },
        };
        let (id, label) = project.split_once('=').unwrap();
        s.add(&e, account, computer, &P { id: id.into(), label: label.into() });
    }

    fn reading(h: &mut History, at: &str, used: f64, window: Window, resets: &str, plan: Option<&str>) {
        h.add(Observation {
            provider: "claude".into(),
            account: "acc".into(),
            window,
            used_percent: used,
            resets_at: Some(t(resets)),
            at: t(at),
            source: "statusline".into(),
            session: String::new(),
            plan: plan.map(str::to_string),
            raised_at: None,
        });
    }

    fn query<'a>(range: Range, names: &'a HashMap<String, String>) -> Query<'a> {
        Query {
            provider: "claude",
            account: "acc",
            range,
            back: 0,
            measure: Measure::Percent,
            now: t("2026-12-13T12:00:00Z"),
            session_resets: Some(t("2026-12-13T14:00:00Z")), // window started 09:00
            weekly_resets: Some(t("2026-12-17T00:00:00Z")), // week started Dec 10
            offset: FixedOffset::east_opt(2 * 3600).unwrap(), // local midnight: 22:00 UTC
            me: "pc",
            computer_names: names,
            only: None,
        }
    }

    fn sample() -> Stats {
        let mut s = Stats::default();
        add(&mut s, "2026-12-13T08:50:00Z", "acc", "pc", "h/o/app=app", "s0", "claude-opus-5-5", 9_000_000); // before the window
        add(&mut s, "2026-12-13T09:10:00Z", "acc", "pc", "h/o/app=app", "s1", "claude-opus-5-5", 1_000_000); // $4
        add(&mut s, "2026-12-13T11:40:00Z", "acc", "pc", "h/o/app=app", "s1", "claude-opus-5-5", 500_000); // $2
        add(&mut s, "2026-12-13T10:00:00Z", "acc", "mac", "h/x/app=app", "s2", "claude-sonnet-5-5", 1_000_000); // $2, same name, other owner
        add(&mut s, "2026-12-13T10:30:00Z", "acc", "pc", "h/o/web=web", "s3", "claude-mystery", 7_000); // no price
        add(&mut s, "2026-12-13T10:30:00Z", "other", "pc", "h/o/app=app", "s4", "claude-opus-5-5", 5_000_000); // another account
        add(&mut s, "2026-12-13T10:45:00Z", "", "pc", "h/o/app=app", "s5", "claude-opus-5-5", 1); // not matched yet
        s.set_title("s1", "Fix the tray icon");
        s
    }

    #[test]
    fn without_readings_the_session_range_is_by_cost_and_keeps_to_one_account() {
        let names = HashMap::from([("mac".to_string(), "Work MacBook".to_string())]);
        let v = build(&sample(), &History::default(), &query(Range::Session, &names));
        assert_eq!((v.from, v.approximate, v.measure, v.can_percent, v.can_cost), (t("2026-12-13T09:00:00Z"), false, Measure::Cost, false, true));
        assert!(v.limit.is_none() && v.total.share.is_none());
        assert_eq!(v.total.replies, 4);
        assert!((v.total.cost - 8.0).abs() < 1e-9);
        assert_eq!((v.total.unpriced, v.unmatched), (1, 1));
        let labels: Vec<&str> = v.projects.iter().map(|p| p.label.as_str()).collect();
        assert_eq!(labels, vec!["app (o)", "app (x)", "web"]);
        assert!((v.projects[0].total.part - 0.75).abs() < 1e-9);
        let s = &v.projects[0].sessions[0];
        assert_eq!((s.title.as_deref(), s.start, s.end, s.whole_days), (Some("Fix the tray icon"), t("2026-12-13T09:00:00Z"), t("2026-12-13T11:45:00Z"), false));
        assert_eq!(v.projects[2].sessions[0].title, None);
        let comps: Vec<(&str, bool)> = v.computers.iter().map(|c| (c.name.as_str(), c.me)).collect();
        assert_eq!(comps, vec![("This computer", true), ("Work MacBook", false)]);
        assert_eq!(v.models[0].name, "claude-opus-5-5");
        // tokens when asked
        let mut q = query(Range::Session, &names);
        q.measure = Measure::Tokens;
        assert_eq!(build(&sample(), &History::default(), &q).measure, Measure::Tokens);
    }

    /// Two weeks of readings and replies, worked out as the app does.
    fn weeks() -> (Stats, History) {
        let mut s = Stats::default();
        let mut h = History::default();
        let w1 = "2026-12-10T00:00:00Z"; // the week before: Dec 3 - Dec 10
        let w2 = "2026-12-17T00:00:00Z"; // this week: Dec 10 - Dec 17
        add(&mut s, "2026-12-09T22:05:00Z", "acc", "pc", "h/o/app=app", "s1", "claude-opus-5-5", 1_000_000);
        reading(&mut h, "2026-12-09T22:10:00Z", 60.0, Window::Weekly, w1, Some("pro"));
        reading(&mut h, "2026-12-09T22:12:00Z", 70.0, Window::Weekly, w1, Some("pro")); // +10: app (gap from 22:10 is short)
        add(&mut s, "2026-12-10T21:05:00Z", "acc", "pc", "h/o/web=web", "s2", "claude-opus-5-5", 1_000_000);
        reading(&mut h, "2026-12-10T21:00:00Z", 2.0, Window::Weekly, w2, Some("max")); // new week, new plan: 0 -> 2 unattributed
        reading(&mut h, "2026-12-10T21:10:00Z", 5.0, Window::Weekly, w2, Some("max")); // +3: web
        add(&mut s, "2026-12-12T23:05:00Z", "acc", "pc", "h/o/app=app", "s3", "claude-opus-5-5", 1_000_000);
        reading(&mut h, "2026-12-12T23:02:00Z", 5.0, Window::Weekly, w2, Some("max")); // no rise (a check while idle)
        reading(&mut h, "2026-12-12T23:10:00Z", 9.0, Window::Weekly, w2, Some("max")); // +4: app
        shares::work_out(&mut s, &mut h, t("2026-12-13T12:00:00Z"));
        (s, h)
    }

    #[test]
    fn a_day_in_percent_is_its_share_of_the_weekly_limit_across_a_reset() {
        let names = HashMap::new();
        let (s, h) = weeks();
        // Local Dec 10 (UTC+2): Dec 9 22:00 - Dec 10 22:00 UTC: the end of the
        // old week (10 for app; its first reading, 0 -> 60, is unattributed),
        // and the new week (2 unattributed, 3 for web).
        let dec10 = Range::Custom(t("2026-12-09T22:00:00Z"), t("2026-12-10T22:00:00Z"));
        let v = build(&s, &h, &query(dec10, &names));
        assert_eq!(v.measure, Measure::Percent);
        let l = v.limit.as_ref().unwrap();
        assert_eq!((l.window, l.used, l.unattributed), (Window::Weekly, 75.0, 62.0));
        let shares: Vec<(&str, f64)> = v.projects.iter().map(|p| (p.label.as_str(), p.total.share.unwrap())).collect();
        assert_eq!(shares, vec![("app", 10.0), ("web", 3.0)]);
        // the plan changed that day
        let marks: Vec<(&str, Option<&str>)> = v.plans.iter().map(|m| (m.plan.as_str(), m.before.as_deref())).collect();
        assert_eq!((marks, v.plan.as_deref()), (vec![("max", Some("pro"))], Some("max")));
        // the chart shows Unattributed too, in percent
        assert_eq!(v.chart.keys.last().map(String::as_str), Some(UNATTRIBUTED));
        // in cost: no Unattributed in the chart
        let mut q = query(dec10, &names);
        q.measure = Measure::Cost;
        let c = build(&s, &h, &q);
        assert_eq!(c.measure, Measure::Cost);
        assert!(!c.chart.keys.contains(&UNATTRIBUTED.to_string()));
    }

    #[test]
    fn this_week_is_the_limit_window_and_the_arrows_go_to_earlier_ones() {
        let names = HashMap::new();
        let (s, h) = weeks();
        let v = build(&s, &h, &query(Range::Week, &names));
        assert_eq!((v.from, v.to, v.prev, v.next), (t("2026-12-10T00:00:00Z"), t("2026-12-13T12:00:00Z"), true, false));
        let l = v.limit.as_ref().unwrap();
        assert_eq!((l.used, l.unattributed), (9.0, 2.0));
        assert_eq!(v.projects.iter().map(|p| p.total.share.unwrap()).collect::<Vec<_>>(), vec![4.0, 3.0]);
        let mut q = query(Range::Week, &names);
        q.back = 1;
        let before = build(&s, &h, &q);
        assert_eq!((before.from, before.to, before.prev, before.next), (t("2026-12-03T00:00:00Z"), t("2026-12-10T00:00:00Z"), false, true));
        assert_eq!(before.limit.as_ref().unwrap().used, 70.0);
        // The history begins with the first reading, inside the week before.
        assert_eq!(before.limit.as_ref().unwrap().history_from, Some(t("2026-12-09T22:10:00Z")));
        assert_eq!(l.history_from, Some(t("2026-12-09T22:10:00Z")));
        q.back = 5; // further back than there is: the oldest
        assert_eq!(build(&s, &h, &q).from, t("2026-12-03T00:00:00Z"));
    }

    #[test]
    fn once_old_readings_are_pruned_the_history_begins_with_the_oldest_window_kept() {
        let (_, mut h) = weeks();
        // Only this week's readings are left; the week before keeps its summary.
        h.observations.retain(|o| o.at >= t("2026-12-10T00:00:00Z"));
        assert_eq!(history_from(&h, "claude", "acc", Window::Weekly), Some(t("2026-12-03T00:00:00Z")));
        assert_eq!(history_from(&History::default(), "claude", "acc", Window::Weekly), None);
    }

    #[test]
    fn an_unknown_window_start_falls_back_to_the_last_hours_and_says_so() {
        let names = HashMap::new();
        let mut q = query(Range::Week, &names);
        q.weekly_resets = None;
        let v = build(&sample(), &History::default(), &q);
        assert_eq!((v.from, v.approximate), (t("2026-12-06T12:00:00Z"), true));
        assert_eq!(v.total.replies, 5); // the 08:50 reply too
        q.range = Range::Session;
        q.session_resets = Some(t("2026-12-13T11:00:00Z")); // in the past: stale
        assert!(build(&sample(), &History::default(), &q).approximate);
    }

    #[test]
    fn today_starts_at_local_midnight_and_ranges_without_cost_or_readings_use_tokens() {
        let names = HashMap::new();
        let mut s = Stats::default();
        add(&mut s, "2026-12-12T21:50:00Z", "acc", "pc", "h/o/a=a", "s1", "gpt-sample", 100); // yesterday, local time
        add(&mut s, "2026-12-12T22:10:00Z", "acc", "pc", "h/o/a=a", "s1", "gpt-sample", 300);
        add(&mut s, "2026-12-13T01:00:00Z", "acc", "pc", "h/o/b=b", "s2", "gpt-sample", 100);
        let v = build(&s, &History::default(), &query(Range::Today, &names));
        assert_eq!(v.total.replies, 2);
        assert_eq!(v.measure, Measure::Tokens);
        assert_eq!(v.projects[0].label, "a");
        assert!((v.projects[0].total.part - 0.75).abs() < 1e-9);
        assert_eq!(v.chart.unit, "hour");
        assert_eq!(v.chart.buckets.len(), 14); // 00:00 .. 13:00 local
        assert_eq!(v.chart.buckets[0].start, t("2026-12-12T22:00:00Z"));
        assert_eq!((v.chart.buckets[0].total, v.chart.buckets[3].total), (300.0, 100.0));
        assert_eq!(Range::parse("365d"), Some(Range::Days(365)));
        assert_eq!(Range::parse("year"), None);
    }

    #[test]
    fn long_ranges_chart_by_day_or_week_and_old_days_keep_their_sessions() {
        let names = HashMap::new();
        let mut s = Stats::default();
        for (i, p) in ["a", "b", "c", "d", "e", "f"].iter().enumerate() {
            add(&mut s, &format!("2026-12-1{}T10:00:00Z", i % 3), "acc", "pc", &format!("h/o/{p}={p}"), p, "claude-opus-5-5", 1_000_000 * (6 - i as u64));
        }
        add(&mut s, "2026-09-02T10:00:00Z", "acc", "pc", "h/o/a=a", "old", "claude-opus-5-5", 1_000_000);
        s.compact(t("2026-12-13T12:00:00Z"), &History::default()); // September becomes a UTC day
        let mut q = query(Range::Days(30), &names);
        q.measure = Measure::Cost;
        let v = build(&s, &History::default(), &q);
        assert_eq!(v.chart.unit, "day");
        assert_eq!(v.chart.keys, vec!["h/o/a", "h/o/b", "h/o/c", "h/o/d", ""]);
        assert_eq!(v.chart.buckets.len(), 31); // Nov 13 (local, from 14:00) .. Dec 13
        let dec10 = v.chart.buckets.iter().find(|b| b.start == t("2026-12-09T22:00:00Z")).unwrap();
        assert_eq!(dec10.parts, vec![24.0, 0.0, 0.0, 12.0, 0.0]); // a, and d
        let dec12 = v.chart.buckets.iter().find(|b| b.start == t("2026-12-11T22:00:00Z")).unwrap();
        assert_eq!(dec12.parts, vec![0.0, 0.0, 16.0, 0.0, 4.0]); // c, and f in "the rest"
        q.range = Range::All;
        let all = build(&s, &History::default(), &q);
        assert_eq!(all.chart.unit, "day"); // Sept 2 .. Dec 13 is under 120 days
        assert_eq!(all.total.replies, 7);
        let sept = all.chart.buckets.iter().find(|b| b.start == t("2026-09-01T22:00:00Z")).unwrap();
        assert_eq!(sept.parts[0], 4.0); // the merged UTC day on its own date
        let old = all.projects[0].sessions.iter().find(|x| x.id == "old").unwrap();
        assert!(old.whole_days);
        q.range = Range::Days(365);
        let year = build(&s, &History::default(), &q);
        assert_eq!(year.chart.unit, "week");
        assert!(year.chart.buckets.iter().all(|b| local(b.start, q.offset).weekday() == chrono::Weekday::Mon));
        q.range = Range::Custom(t("2026-12-09T22:00:00Z"), t("2026-12-10T22:00:00Z"));
        let one_day = build(&s, &History::default(), &q);
        assert_eq!((one_day.total.replies, one_day.chart.unit), (2, "hour"));
    }

    #[test]
    fn a_window_takes_only_its_own_part_of_a_quarter_hour_it_shares() {
        // A 5-hour reset at 10:07: the earlier window used 4 points in the
        // 10:00 slice, the current one 3 (as `shares` works them out).
        let names = HashMap::new();
        let mut s = Stats::default();
        add(&mut s, "2026-12-13T10:02:00Z", "acc", "pc", "h/o/app=app", "s1", "claude-opus-5-5", 1_000_000);
        let mut h = History::default();
        for (at, used, resets) in [
            ("2026-12-13T09:58:00Z", 10.0, "2026-12-13T10:07:00Z"),
            ("2026-12-13T10:05:00Z", 14.0, "2026-12-13T10:07:00Z"),
            ("2026-12-13T10:08:00Z", 0.0, "2026-12-13T15:07:00Z"),
            ("2026-12-13T10:13:00Z", 3.0, "2026-12-13T15:07:00Z"),
        ] {
            h.add(Observation {
                provider: "claude".into(), account: "acc".into(), window: Window::Session, used_percent: used,
                resets_at: Some(t(resets)), at: t(at), source: "statusline".into(), session: String::new(), plan: None, raised_at: None,
            });
        }
        shares::work_out(&mut s, &mut h, t("2026-12-13T11:00:00Z"));
        let mut q = query(Range::Session, &names);
        (q.now, q.session_resets) = (t("2026-12-13T11:00:00Z"), Some(t("2026-12-13T15:07:00Z")));
        let now = build(&s, &h, &q);
        assert_eq!(now.projects[0].total.share, Some(3.0));
        q.back = 1;
        let before = build(&s, &h, &q);
        assert_eq!((before.from, before.to), (t("2026-12-13T05:07:00Z"), t("2026-12-13T10:07:00Z")));
        assert_eq!(before.projects[0].total.share, Some(4.0));
        // The slice itself holds both (a range of dates takes it whole).
        assert_eq!(s.slices.values().filter(|v| v.replies > 0).map(|v| v.session_share).sum::<f64>(), 7.0);
    }

    fn summary(w: Window, start: &str, resets: &str, used: f64) -> WindowSummary {
        WindowSummary {
            provider: "claude".into(),
            account: "acc".into(),
            window: w,
            start: t(start),
            resets_at: t(resets),
            used,
            unattributed: 0.0,
            estimated: 0.0,
            readings: 2,
            plan: None,
            full_at: None,
            raised_at: None,
            resets_used: vec![],
            ended_at: None,
        }
    }

    /// A reply at `at` with the shares `shares` worked out for it.
    fn shared(s: &mut Stats, at: &str, project: &str, week: f64, week_before: f64, session: f64) {
        add(s, at, "acc", "pc", project, "s1", "claude-opus-5-5", 1_000_000);
        let id = project.split_once('=').unwrap().0;
        let v = s.slices.iter_mut().find(|(k, _)| k.start == super::super::slice_start(t(at)) && k.project == id).unwrap().1;
        (v.week_share, v.week_before, v.session_share) = (week, week_before, session);
    }

    #[test]
    fn an_old_week_takes_only_its_own_part_of_a_merged_day() {
        // Weeks reset Thursdays at 07:07: Oct 1 holds the end of one week
        // (3 + 3 of app's 8) and the start of the next (2 of app, 4 of web).
        let names = HashMap::new();
        let mut s = Stats::default();
        let mut h = History::default();
        h.set_window(summary(Window::Weekly, "2026-09-24T07:07:00Z", "2026-10-01T07:07:00Z", 10.0));
        h.set_window(summary(Window::Weekly, "2026-10-01T07:07:00Z", "2026-10-08T07:07:00Z", 6.0));
        shared(&mut s, "2026-09-30T10:00:00Z", "h/o/app=app", 4.0, 0.0, 0.0);
        shared(&mut s, "2026-10-01T06:00:00Z", "h/o/app=app", 3.0, 0.0, 0.0);
        shared(&mut s, "2026-10-01T07:00:00Z", "h/o/app=app", 5.0, 3.0, 0.0); // the reset inside: 3 before, 2 after
        shared(&mut s, "2026-10-01T09:00:00Z", "h/o/web=web", 4.0, 0.0, 0.0);
        s.compact(t("2026-12-13T12:00:00Z"), &h);
        assert!(s.slices.keys().all(|k| k.day));
        let mut q = query(Range::Week, &names);
        let shares = |v: &View| v.projects.iter().map(|p| (p.label.clone(), p.total.share.unwrap())).collect::<Vec<_>>();
        q.back = 2;
        let first = build(&s, &h, &q);
        assert_eq!((first.from, first.limit.as_ref().unwrap().used), (t("2026-09-24T07:07:00Z"), 10.0));
        assert_eq!(shares(&first), vec![("app".to_string(), 10.0), ("web".to_string(), 0.0)]);
        assert!(!first.days_unsplit);
        q.back = 1;
        let second = build(&s, &h, &q);
        assert_eq!(shares(&second), vec![("web".to_string(), 4.0), ("app".to_string(), 2.0)]);
        assert!(!second.days_unsplit);
        // Its cost counts all of Oct 1, and says so.
        assert!(first.whole_days && second.whole_days);
        // A range of dates takes the day whole.
        q.range = Range::Custom(t("2026-10-01T00:00:00Z"), t("2026-10-02T00:00:00Z"));
        let days = build(&s, &h, &q);
        assert_eq!((days.total.share, days.whole_days), (Some(12.0), false));
        // Days merged before they kept their windows (0.1.8): a day the week
        // holds whole still counts; one at its edge is left out, and said.
        for v in s.slices.values_mut() {
            v.week_parts.clear();
        }
        q.range = Range::Week;
        let second = build(&s, &h, &q);
        assert_eq!((second.total.share, second.days_unsplit), (Some(0.0), true));
        q.back = 2;
        let first = build(&s, &h, &q);
        assert_eq!((first.total.share, first.days_unsplit), (Some(4.0), true)); // never more than it used
    }

    #[test]
    fn old_5_hour_windows_each_take_their_own_part_of_merged_days() {
        // Oct 1 (UTC): 4 points nobody's replies explain (01:00-06:00), app's
        // 12 (10:00-15:00), then a window across midnight: app 1 before it,
        // web 5 after it. Worked out while detailed, then merged into days.
        let names = HashMap::new();
        let mut s = Stats::default();
        let mut h = History::default();
        let (a, b, c) = ("2026-10-01T06:00:00Z", "2026-10-01T15:00:00Z", "2026-10-02T03:00:00Z");
        for (at, used, resets) in [
            ("2026-10-01T02:00:00Z", 0.0, a),
            ("2026-10-01T02:10:00Z", 4.0, a),
            ("2026-10-01T11:00:00Z", 0.0, b),
            ("2026-10-01T11:10:00Z", 12.0, b),
            ("2026-10-01T23:00:00Z", 0.0, c),
            ("2026-10-01T23:10:00Z", 1.0, c),
            ("2026-10-02T01:00:00Z", 1.0, c),
            ("2026-10-02T01:10:00Z", 6.0, c),
        ] {
            reading(&mut h, at, used, Window::Session, resets, None);
        }
        add(&mut s, "2026-10-01T11:05:00Z", "acc", "pc", "h/o/app=app", "s1", "claude-opus-5-5", 1_000_000);
        add(&mut s, "2026-10-01T23:05:00Z", "acc", "pc", "h/o/app=app", "s1", "claude-opus-5-5", 1_000_000);
        add(&mut s, "2026-10-02T01:05:00Z", "acc", "pc", "h/o/web=web", "s2", "claude-opus-5-5", 1_000_000);
        let now = t("2026-12-13T12:00:00Z");
        shares::work_out(&mut s, &mut h, now);
        s.compact(now, &h);
        h.prune(now);
        assert!(s.slices.keys().all(|k| k.day));
        // Another scan, another merge, and a restart change nothing.
        let kept = s.clone();
        shares::work_out(&mut s, &mut h, now);
        s.compact(now, &h);
        assert_eq!(s.slices, kept.slices);
        let file = crate::stats::StatsFile { stats: s, ..Default::default() };
        let s = serde_json::from_str::<crate::stats::StatsFile>(&serde_json::to_string(&file).unwrap()).unwrap().stats;
        let h: History = serde_json::from_str(&serde_json::to_string(&h).unwrap()).unwrap();
        let mut s = s;
        let mut q = query(Range::Session, &names);
        let shares = |v: &View| v.projects.iter().map(|p| (p.label.clone(), p.total.share.unwrap())).collect::<Vec<_>>();
        let chart = |v: &View| v.chart.buckets.iter().map(|b| b.total).sum::<f64>();
        let near = |x: f64, y: f64| (x - y).abs() < 1e-9;
        // The window of outside use: only Unattributed (app's day is there,
        // its replies too, with no share of this window).
        q.back = 3;
        let first = build(&s, &h, &q);
        let l = first.limit.as_ref().unwrap();
        assert_eq!((first.from, l.used, l.unattributed), (t("2026-10-01T01:00:00Z"), 4.0, 4.0));
        assert_eq!(shares(&first), vec![("app".to_string(), 0.0)]);
        assert!(near(chart(&first), 4.0) && first.chart.keys.last().map(String::as_str) == Some(UNATTRIBUTED));
        // app's own window: all 12 of it, as before the merge.
        q.back = 2;
        let second = build(&s, &h, &q);
        assert_eq!(shares(&second), vec![("app".to_string(), 12.0)]);
        assert!(near(second.projects[0].total.part, 1.0) && near(chart(&second), 12.0));
        // Across midnight: app 1 from one day, web 5 from the next; app
        // counted 13 in all, as it used.
        q.back = 1;
        let third = build(&s, &h, &q);
        assert_eq!(shares(&third), vec![("web".to_string(), 5.0), ("app".to_string(), 1.0)]);
        assert!(near(chart(&third), 6.0));
        assert!(![&first, &second, &third].iter().any(|v| v.days_unsplit));
        assert!(first.whole_days && second.whole_days && third.whole_days);
        // Merged before they kept their windows: Oct 2 holds only this
        // window, so it's all its own; Oct 1 holds three, so app's 1 there
        // is left out, and said.
        for v in s.slices.values_mut() {
            v.session_parts.clear();
        }
        let third = build(&s, &h, &q);
        assert_eq!(shares(&third), vec![("web".to_string(), 5.0), ("app".to_string(), 0.0)]);
        assert!(third.days_unsplit);
    }

    #[test]
    fn a_day_merged_before_it_kept_its_windows_is_all_its_only_windows() {
        // 0.1.8 merged a day with one 5-hour window in it: app's 12 are
        // still that window's, as 0.1.8 showed.
        let names = HashMap::new();
        let mut s = Stats::default();
        let mut h = History::default();
        h.set_window(summary(Window::Session, "2026-10-01T10:00:00Z", "2026-10-01T15:00:00Z", 12.0));
        shared(&mut s, "2026-10-01T11:00:00Z", "h/o/app=app", 0.0, 0.0, 12.0);
        s.compact(t("2026-12-13T12:00:00Z"), &History::default()); // as 0.1.8: no parts
        assert!(s.slices.values().all(|v| v.session_parts.is_empty()));
        let mut q = query(Range::Session, &names);
        q.back = 1;
        let v = build(&s, &h, &q);
        assert_eq!((v.from, v.total.share, v.days_unsplit), (t("2026-10-01T10:00:00Z"), Some(12.0), false));
    }

    #[test]
    fn a_week_holding_a_day_whole_never_takes_a_part_placed_in_the_next() {
        // Two weeks overlap by 5 minutes (as a reset 10 minutes early can
        // make them): web's 4 at 23:58 are the second week's, also in the
        // first week's last whole day.
        let names = HashMap::new();
        let mut s = Stats::default();
        let mut h = History::default();
        h.set_window(summary(Window::Weekly, "2026-09-23T00:00:00Z", "2026-10-01T00:00:00Z", 1.0));
        h.set_window(summary(Window::Weekly, "2026-09-30T23:55:00Z", "2026-10-07T23:55:00Z", 4.0));
        shared(&mut s, "2026-09-29T10:00:00Z", "h/o/app=app", 1.0, 0.0, 0.0);
        shared(&mut s, "2026-09-30T23:50:00Z", "h/o/web=web", 4.0, 0.0, 0.0);
        s.compact(t("2026-12-13T12:00:00Z"), &h);
        let mut q = query(Range::Week, &names);
        q.back = 2;
        let first = build(&s, &h, &q);
        assert_eq!((first.from, first.total.share), (t("2026-09-23T00:00:00Z"), Some(1.0)));
        q.back = 1;
        let second = build(&s, &h, &q);
        assert_eq!((second.from, second.total.share, second.days_unsplit), (t("2026-09-30T23:55:00Z"), Some(4.0), false));
    }

}
