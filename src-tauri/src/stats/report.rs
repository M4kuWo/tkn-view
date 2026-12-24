//! A report of one or more accounts' use over chosen dates, to keep or to
//! show (the Stats window's "Export report"). The numbers are the Stats
//! window's own (`view`, for the same dates), plus each weekly window of the
//! limit (when it ran out, how early, what was used past it) and a row per
//! day, project, model, effort and computer. `report_files` writes it as a
//! spreadsheet or CSV; the PDF is drawn by report.html from the same data.
//! Pure, so it is tested without the app.

use super::limits::{History, ResetUsed, Window, WindowSummary, FULL};
use super::view::{self, Bucket, Measure, Query, Range, Total, View};
use super::{Stats, Tokens, SLICE_MINUTES, UNATTRIBUTED};
use crate::model::Extra;
use chrono::{DateTime, Duration, FixedOffset, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    Pdf,
    Xlsx,
    Csv,
}

impl Format {
    pub fn extension(self) -> &'static str {
        match self {
            Format::Pdf => "pdf",
            Format::Xlsx => "xlsx",
            Format::Csv => "csv",
        }
    }
}

/// What goes in (the PDF and the spreadsheet; a CSV is always the day rows).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Parts {
    pub summary: bool,
    pub weeks: bool,
    pub days: bool,
    pub projects: bool,
    pub sessions: bool,
    pub models: bool,
    pub efforts: bool,
    pub computers: bool,
}

impl Parts {
    fn any(&self) -> bool {
        self.summary || self.weeks || self.days || self.projects || self.models || self.efforts || self.computers
    }
}

/// Which numbers are shown.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Numbers {
    /// Percentage points of the limit.
    pub percent: bool,
    /// List-price dollars.
    pub cost: bool,
    pub tokens: bool,
}

/// What the Stats window asks for.
#[derive(Debug, Clone, Deserialize)]
pub struct Request {
    /// The accounts' ids, as on the cards.
    pub accounts: Vec<String>,
    /// Local dates, both included ("2026-12-01").
    pub from: String,
    pub to: String,
    pub format: Format,
    #[serde(default)]
    pub parts: Parts,
    #[serde(default)]
    pub numbers: Numbers,
    /// Project ids to keep; None: all of them.
    #[serde(default)]
    pub projects: Option<Vec<String>>,
    /// Projects are "Project A", "Project B"... in the report.
    #[serde(default)]
    pub hide_names: bool,
    /// Sessions go by their start time, not their titles.
    #[serde(default)]
    pub no_titles: bool,
}

pub const MAX_ACCOUNTS: usize = 20;
const MAX_PROJECTS: usize = 10_000;

impl Request {
    /// Something to make: at least one account, one number and (but for a
    /// CSV) one part.
    pub fn check(&self) -> Result<(), String> {
        if self.accounts.is_empty() {
            return Err("Choose at least one account".into());
        }
        if self.accounts.len() > MAX_ACCOUNTS || self.projects.as_ref().is_some_and(|p| p.len() > MAX_PROJECTS) {
            return Err("Too many accounts or projects".into());
        }
        if !(self.numbers.percent || self.numbers.cost || self.numbers.tokens) {
            return Err("Choose at least one kind of number".into());
        }
        if self.format != Format::Csv && !self.parts.any() {
            return Err("Choose at least one part to put in".into());
        }
        if self.projects.as_ref().is_some_and(|p| p.is_empty()) {
            return Err("Choose at least one project".into());
        }
        Ok(())
    }

    /// The numbers the chart and the shares are in: the first one chosen.
    fn measure(&self) -> Measure {
        if self.numbers.percent {
            Measure::Percent
        } else if self.numbers.cost {
            Measure::Cost
        } else {
            Measure::Tokens
        }
    }
}

/// One account as the app knows it (its card).
pub struct Account<'a> {
    pub id: &'a str,
    pub label: &'a str,
    pub provider: &'a str,
    pub session_resets: Option<DateTime<Utc>>,
    pub weekly_resets: Option<DateTime<Utc>>,
    pub extra: Option<&'a Extra>,
}

/// Where and when the report is made.
pub struct Context<'a> {
    /// The local days asked for: from the start of `from` to the end of `to`.
    pub from: DateTime<Utc>,
    pub to: DateTime<Utc>,
    pub from_day: &'a str,
    pub to_day: &'a str,
    pub now: DateTime<Utc>,
    pub offset: FixedOffset,
    pub me: &'a str,
    pub computer_names: &'a HashMap<String, String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub made_at: DateTime<Utc>,
    pub from: DateTime<Utc>,
    pub to: DateTime<Utc>,
    pub from_day: String,
    pub to_day: String,
    pub parts: Parts,
    pub numbers: Numbers,
    pub hide_names: bool,
    pub accounts: Vec<AccountReport>,
    /// Made from sample numbers (sample-data mode).
    pub sample: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct AccountReport {
    pub label: String,
    pub provider: String,
    pub plan: Option<String>,
    /// The numbers the chart and the shares are in for this account (percent
    /// only where it has readings of its limit).
    pub measure: Measure,
    pub can_percent: bool,
    /// The projects shown (all, or the chosen ones).
    pub total: Total,
    pub sessions: usize,
    pub computers: usize,
    /// When only some projects are in: how many, of how many, and their part
    /// of the account's use (in `measure`).
    pub shown_projects: usize,
    pub all_projects: usize,
    pub shown_part: Option<f64>,
    /// Rises of the limit no reply explains (claude.ai, the apps...), in
    /// percentage points of the weekly limit.
    pub outside: Option<f64>,
    pub weeks: Vec<WeekRow>,
    pub weekly_ran_out: usize,
    pub five_hour: FiveHour,
    /// List price of the replies (all projects) made while a limit was used
    /// up: what extra usage pays for.
    pub past_limit: f64,
    /// The provider's own extra-usage figure this month, when the dates
    /// reach today.
    pub extra: Option<ExtraNow>,
    pub chart: ChartOut,
    pub projects: Vec<ProjectRow>,
    pub models: Vec<SplitRow>,
    pub efforts: Vec<SplitRow>,
    pub computer_rows: Vec<SplitRow>,
    /// One row per day, project, model, effort and computer (spreadsheet
    /// and CSV only).
    pub rows: Vec<Row>,
}

#[derive(Debug, Clone, Serialize)]
pub struct WeekRow {
    pub start: DateTime<Utc>,
    pub resets_at: DateTime<Utc>,
    pub used: f64,
    pub ran_out: bool,
    /// When it ran out, if known.
    pub full_at: Option<DateTime<Utc>>,
    pub raised_at: Option<DateTime<Utc>>,
    /// Free resets used in the week.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub resets_used: Vec<ResetUsed>,
    /// Began before the first day asked for / still going.
    pub before: bool,
    pub current: bool,
    pub past_limit: f64,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct FiveHour {
    pub windows: usize,
    pub ran_out: usize,
    /// Time spent with the 5-hour limit used up, inside the dates.
    pub at_limit_minutes: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ExtraNow {
    pub currency: String,
    pub spent: Option<f64>,
    pub limit: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ChartKey {
    pub label: String,
    /// "project", "other" (the rest together) or "outside" (Unattributed).
    pub kind: &'static str,
}

#[derive(Debug, Clone, Serialize)]
pub struct ChartOut {
    pub unit: &'static str,
    pub keys: Vec<ChartKey>,
    pub buckets: Vec<Bucket>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SessionRow {
    /// None: shown by its start time.
    pub title: Option<String>,
    pub start: DateTime<Utc>,
    pub end: DateTime<Utc>,
    pub whole_days: bool,
    pub total: Total,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProjectRow {
    pub label: String,
    pub total: Total,
    pub sessions: Vec<SessionRow>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SplitRow {
    pub name: String,
    pub total: Total,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Row {
    /// Local date ("2026-12-01"); days older than 35 days are UTC days.
    pub date: String,
    pub account: String,
    pub project: String,
    pub model: String,
    pub effort: String,
    pub computer: String,
    /// Percentage points of the weekly limit; None without readings of it.
    pub share: Option<f64>,
    pub cost: f64,
    pub unpriced: u64,
    pub tokens: Tokens,
    pub replies: u64,
}

pub const OUTSIDE: &str = "Outside TKN View";
const OTHER_PROJECTS: &str = "Other projects";

/// "Project A", "Project B", ... "Project Z", "Project AA"...
fn hidden_name(i: usize) -> String {
    let mut n = i + 1;
    let mut s = String::new();
    while n > 0 {
        n -= 1;
        s.insert(0, (b'A' + (n % 26) as u8) as char);
        n /= 26;
    }
    format!("Project {s}")
}

fn value(t: &Total, m: Measure) -> f64 {
    match m {
        Measure::Percent => t.share.unwrap_or(0.0),
        Measure::Cost => t.cost,
        Measure::Tokens => t.total_tokens as f64,
    }
}

/// The stretches when one of the account's limits was used up: from the
/// reading that found it so to the reset (or to the raise that gave room).
fn limit_spans(history: &History, provider: &str, account: &str, now: DateTime<Utc>) -> Vec<(DateTime<Utc>, DateTime<Utc>)> {
    let mut spans: Vec<(DateTime<Utc>, DateTime<Utc>)> = vec![];
    for kind in [Window::Session, Window::Weekly] {
        for w in history.windows_of(provider, account, kind) {
            let Some(full) = w.full_at else { continue };
            let end = w.room_after(full).min(now);
            if end > full {
                spans.push((full, end));
            }
        }
    }
    spans.sort();
    let mut merged: Vec<(DateTime<Utc>, DateTime<Utc>)> = vec![];
    for (a, b) in spans {
        match merged.last_mut() {
            Some(last) if a <= last.1 => last.1 = last.1.max(b),
            _ => merged.push((a, b)),
        }
    }
    merged
}

/// List price of the account's replies (every project) from `a` to `b` made
/// inside `spans`. A 15-minute slice counts by its middle; whole days
/// (older than 35 days) can't be placed and count for nothing.
fn cost_in(stats: &Stats, provider: &str, account: &str, spans: &[(DateTime<Utc>, DateTime<Utc>)], a: DateTime<Utc>, b: DateTime<Utc>) -> f64 {
    if spans.is_empty() {
        return 0.0;
    }
    let half = Duration::minutes(SLICE_MINUTES) / 2;
    stats
        .slices
        .iter()
        .filter(|(k, _)| k.provider == provider && k.account == account && !k.day && k.project != UNATTRIBUTED)
        .filter(|(k, _)| {
            let mid = k.start + half;
            mid >= a && mid < b && spans.iter().any(|(s, e)| mid >= *s && mid < *e)
        })
        .map(|(_, v)| v.cost)
        .sum()
}

fn overlap(a: (DateTime<Utc>, DateTime<Utc>), b: (DateTime<Utc>, DateTime<Utc>)) -> Duration {
    let (s, e) = (a.0.max(b.0), a.1.min(b.1));
    if e > s { e - s } else { Duration::zero() }
}

fn windows<'a>(history: &'a History, provider: &'a str, account: &'a str, kind: Window, from: DateTime<Utc>, to: DateTime<Utc>) -> Vec<&'a WindowSummary> {
    let mut v: Vec<&WindowSummary> = history.windows_of(provider, account, kind).filter(|w| w.start < to && w.resets_at > from).collect();
    v.sort_by_key(|w| w.start);
    v
}

pub fn build(stats: &Stats, history: &History, req: &Request, accounts: &[Account], ctx: &Context, sample: bool) -> Report {
    let keep: Option<BTreeSet<String>> = req.projects.as_ref().map(|p| p.iter().cloned().collect());
    let mut out = vec![];
    for a in accounts {
        out.push(account(stats, history, req, a, ctx, keep.as_ref()));
    }
    Report {
        made_at: ctx.now,
        from: ctx.from,
        to: ctx.to,
        from_day: ctx.from_day.to_string(),
        to_day: ctx.to_day.to_string(),
        parts: req.parts.clone(),
        numbers: req.numbers.clone(),
        hide_names: req.hide_names,
        accounts: out,
        sample,
    }
}

fn account(stats: &Stats, history: &History, req: &Request, a: &Account, ctx: &Context, keep: Option<&BTreeSet<String>>) -> AccountReport {
    let query = |only, measure| Query {
        provider: a.provider,
        account: a.id,
        range: Range::Custom(ctx.from, ctx.to),
        back: 0,
        measure,
        now: ctx.now,
        session_resets: a.session_resets,
        weekly_resets: a.weekly_resets,
        offset: ctx.offset,
        me: ctx.me,
        computer_names: ctx.computer_names,
        only,
    };
    let whole: View = view::build(stats, history, &query(None, req.measure()));
    let v: View = if keep.is_some() { view::build(stats, history, &query(keep, req.measure())) } else { whole.clone() };
    let measure = v.measure;
    let shown_part = keep.map(|_| {
        let all = value(&whole.total, measure);
        if all > 0.0 { value(&v.total, measure) / all } else { 0.0 }
    });

    // Names as shown: hidden ones by their order in the list.
    let names: HashMap<String, String> = v
        .projects
        .iter()
        .enumerate()
        .map(|(i, p)| (p.id.clone(), if req.hide_names { hidden_name(i) } else { p.label.clone() }))
        .collect();
    let name_of = |id: &str| names.get(id).cloned().unwrap_or_else(|| if req.hide_names { "Project".into() } else { stats.projects.get(id).cloned().unwrap_or_default() });

    let projects: Vec<ProjectRow> = v
        .projects
        .iter()
        .map(|p| ProjectRow {
            label: name_of(&p.id),
            total: p.total.clone(),
            sessions: if req.parts.sessions || req.format == Format::Xlsx {
                p.sessions
                    .iter()
                    .map(|s| SessionRow { title: if req.no_titles { None } else { s.title.clone() }, start: s.start, end: s.end, whole_days: s.whole_days, total: s.total.clone() })
                    .collect()
            } else {
                vec![]
            },
        })
        .collect();
    let sessions = v.projects.iter().map(|p| p.sessions.len()).sum();
    let split = |s: &[view::Split]| s.iter().map(|x| SplitRow { name: x.name.clone(), total: x.total.clone() }).collect::<Vec<_>>();

    let chart = ChartOut {
        unit: v.chart.unit,
        keys: v
            .chart
            .keys
            .iter()
            .map(|k| match k.as_str() {
                "" => ChartKey { label: OTHER_PROJECTS.into(), kind: "other" },
                UNATTRIBUTED => ChartKey { label: OUTSIDE.into(), kind: "outside" },
                id => ChartKey { label: name_of(id), kind: "project" },
            })
            .collect(),
        buckets: v.chart.buckets.clone(),
    };

    // The limit, window by window (the account's, whatever projects are in).
    let spans = limit_spans(history, a.provider, a.id, ctx.now);
    let weeks: Vec<WeekRow> = windows(history, a.provider, a.id, Window::Weekly, ctx.from, ctx.to)
        .into_iter()
        .map(|w| WeekRow {
            start: w.start,
            resets_at: w.resets_at,
            used: w.used,
            ran_out: ran_out(w),
            full_at: w.full_at,
            raised_at: w.raised_at,
            resets_used: w.resets_used.clone(),
            before: w.start < ctx.from,
            current: w.resets_at > ctx.now,
            past_limit: cost_in(stats, a.provider, a.id, &spans, w.start, w.resets_at),
        })
        .collect();
    let weekly_ran_out = weeks.iter().filter(|w| w.ran_out).count();
    let mut five_hour = FiveHour::default();
    for w in windows(history, a.provider, a.id, Window::Session, ctx.from, ctx.to) {
        five_hour.windows += 1;
        if ran_out(w) {
            five_hour.ran_out += 1;
        }
        if let Some(full) = w.full_at {
            let end = w.room_after(full).min(ctx.now);
            five_hour.at_limit_minutes += overlap((full, end), (ctx.from, ctx.to)).num_minutes();
        }
    }
    let past_limit = cost_in(stats, a.provider, a.id, &spans, ctx.from, ctx.to);
    let extra = a
        .extra
        .filter(|x| x.enabled && ctx.to > ctx.now)
        .map(|x| ExtraNow { currency: x.currency.clone(), spent: x.spent, limit: x.limit });

    let rows = if req.format == Format::Pdf { vec![] } else { rows(stats, a, ctx, keep, &name_of, v.can_percent) };

    AccountReport {
        label: a.label.to_string(),
        provider: a.provider.to_string(),
        plan: v.plan.clone(),
        measure,
        can_percent: v.can_percent,
        total: v.total.clone(),
        sessions,
        computers: v.computers.len(),
        shown_projects: v.projects.len(),
        all_projects: whole.projects.len(),
        shown_part,
        outside: v.limit.as_ref().map(|l| l.unattributed).filter(|x| *x > 0.0),
        weeks,
        weekly_ran_out,
        five_hour,
        past_limit,
        extra,
        chart,
        projects,
        models: split(&v.models),
        efforts: split(&v.efforts),
        computer_rows: split(&v.computers),
        rows,
    }
}

/// One row per local day, project, model, effort and computer, oldest first.
fn rows(stats: &Stats, a: &Account, ctx: &Context, keep: Option<&BTreeSet<String>>, name_of: &dyn Fn(&str) -> String, can_percent: bool) -> Vec<Row> {
    let slice = Duration::minutes(SLICE_MINUTES);
    let mut by: BTreeMap<(String, bool, String, String, String, String), Row> = BTreeMap::new();
    for (k, v) in &stats.slices {
        if k.provider != a.provider || k.account != a.id {
            continue;
        }
        let span = if k.day { Duration::days(1) } else { slice };
        if k.start + span <= ctx.from || k.start >= ctx.to {
            continue;
        }
        let outside = k.project == UNATTRIBUTED;
        if !outside && keep.is_some_and(|only| !only.contains(&k.project)) {
            continue;
        }
        if outside && v.week_share == 0.0 {
            continue;
        }
        // A merged day is a UTC day: it goes on that date.
        let date = if k.day { k.start.date_naive() } else { (k.start + Duration::seconds(ctx.offset.local_minus_utc() as i64)).date_naive() };
        let (project, model, effort, computer) = if outside {
            (OUTSIDE.to_string(), String::new(), String::new(), String::new())
        } else {
            let computer = ctx
                .computer_names
                .get(&k.computer)
                .cloned()
                .unwrap_or_else(|| if k.computer == ctx.me { "This computer".into() } else { "Other computer".into() });
            (
                name_of(&k.project),
                if k.model.is_empty() { "Unknown model".into() } else { k.model.clone() },
                if k.effort.is_empty() { "Not recorded".into() } else { k.effort.clone() },
                computer,
            )
        };
        let row = by.entry((date.to_string(), outside, project.clone(), model.clone(), effort.clone(), computer.clone())).or_insert_with(|| Row {
            date: date.to_string(),
            account: a.label.to_string(),
            project,
            model,
            effort,
            computer,
            share: can_percent.then_some(0.0),
            ..Default::default()
        });
        if let Some(s) = row.share.as_mut() {
            *s += v.week_share;
        }
        row.cost += v.cost;
        row.unpriced += v.unpriced;
        row.tokens.add(&v.tokens);
        row.replies += v.replies;
    }
    by.into_values().collect()
}

/// What the export screen shows before anything is made: the projects in
/// the dates (to choose from) and the weekly windows they touch.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Outline {
    pub projects: Vec<OutlineProject>,
    pub weeks: usize,
    /// One of them began before the first day.
    pub before: bool,
    pub replies: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct OutlineProject {
    pub id: String,
    pub label: String,
    /// The account's label, when there are several.
    pub account: Option<String>,
}

pub fn outline(stats: &Stats, history: &History, accounts: &[Account], ctx: &Context) -> Outline {
    let mut out = Outline::default();
    let mut seen = BTreeSet::new();
    for a in accounts {
        let q = Query {
            provider: a.provider,
            account: a.id,
            range: Range::Custom(ctx.from, ctx.to),
            back: 0,
            measure: Measure::Tokens,
            now: ctx.now,
            session_resets: a.session_resets,
            weekly_resets: a.weekly_resets,
            offset: ctx.offset,
            me: ctx.me,
            computer_names: ctx.computer_names,
            only: None,
        };
        let v = view::build(stats, history, &q);
        out.replies += v.total.replies;
        for p in v.projects {
            if seen.insert(p.id.clone()) {
                out.projects.push(OutlineProject { id: p.id, label: p.label, account: (accounts.len() > 1).then(|| a.label.to_string()) });
            }
        }
        let weeks = windows(history, a.provider, a.id, Window::Weekly, ctx.from, ctx.to);
        out.weeks += weeks.len();
        out.before |= weeks.iter().any(|w| w.start < ctx.from);
    }
    out
}

/// A file name for the report ("TKN View report - Work - 2026-12-01 to
/// 2026-12-18.pdf"), safe on every system.
pub fn file_name(app: &str, labels: &[&str], from: &str, to: &str, format: Format) -> String {
    let who = match labels {
        [one] => one.to_string(),
        many => format!("{} accounts", many.len()),
    };
    let clean: String = who.chars().map(|c| if c.is_control() || "/\\:*?\"<>|".contains(c) { '_' } else { c }).collect();
    let clean: String = clean.trim().trim_matches('.').chars().take(40).collect();
    let dates = if from == to { from.to_string() } else { format!("{from} to {to}") };
    let who = if clean.is_empty() { String::new() } else { format!(" - {clean}") };
    format!("{app} report{who} - {dates}.{}", format.extension())
}

/// The window ran out: the time it did, or (a window summed up before
/// 0.1.6 kept that) all of a limit used with no free reset in it. With a
/// free reset, more than a limit's worth can be used without running out.
fn ran_out(w: &WindowSummary) -> bool {
    w.full_at.is_some() || (w.resets_used.is_empty() && w.used >= FULL)
}

#[cfg(test)]
mod tests {
    use super::super::project::Project as P;
    use super::super::{shares, Event};
    use super::*;
    use super::super::limits::Observation;

    fn t(s: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
    }

    fn add(s: &mut Stats, at: &str, computer: &str, project: &str, session: &str, input: u64) {
        let e = Event {
            provider: "claude",
            at: t(at),
            key: String::new(),
            session: session.into(),
            cwd: None,
            project: None,
            model: "claude-opus-5-5".into(),
            effort: Some("high".into()),
            tokens: Tokens { input, ..Default::default() },
        };
        let (id, label) = project.split_once('=').unwrap();
        s.add(&e, "acc", computer, &P { id: id.into(), label: label.into() });
    }

    fn reading(h: &mut History, at: &str, used: f64, window: Window, resets: &str) {
        h.add(Observation {
            provider: "claude".into(),
            account: "acc".into(),
            window,
            used_percent: used,
            resets_at: Some(t(resets)),
            at: t(at),
            source: "statusline".into(),
            session: String::new(),
            plan: None,
            raised_at: None,
        });
    }

    fn req(format: Format) -> Request {
        Request {
            accounts: vec!["acc".into()],
            from: "2026-12-01".into(),
            to: "2026-12-07".into(),
            format,
            parts: Parts { summary: true, weeks: true, days: true, projects: true, sessions: true, models: true, efforts: true, computers: true },
            numbers: Numbers { percent: true, cost: true, tokens: true },
            projects: None,
            hide_names: false,
            no_titles: false,
        }
    }

    /// A week (Dec 1 - Dec 8) that ran out on Dec 5 at 10:00, with replies
    /// in two projects before and after, and a 5-hour window used up.
    fn week() -> (Stats, History) {
        let mut s = Stats::default();
        let mut h = History::default();
        let wk = "2026-12-08T00:00:00Z";
        reading(&mut h, "2026-12-01T09:00:00Z", 10.0, Window::Weekly, wk);
        add(&mut s, "2026-12-01T09:05:00Z", "pc", "h/o/work=work", "s1", 1_000_000); // $4 (opus input $4 / M)
        reading(&mut h, "2026-12-01T09:15:00Z", 30.0, Window::Weekly, wk);
        add(&mut s, "2026-12-03T09:05:00Z", "mac", "h/o/home=home", "s2", 500_000); // $2
        reading(&mut h, "2026-12-03T09:00:00Z", 30.0, Window::Weekly, wk);
        reading(&mut h, "2026-12-03T09:15:00Z", 40.0, Window::Weekly, wk);
        reading(&mut h, "2026-12-05T10:00:00Z", 100.0, Window::Weekly, wk);
        add(&mut s, "2026-12-05T11:05:00Z", "pc", "h/o/work=work", "s3", 2_000_000); // $8, past the limit
        reading(&mut h, "2026-12-05T11:15:00Z", 100.0, Window::Weekly, wk);
        // A 5-hour window used up from 12:00 to its reset at 14:00.
        reading(&mut h, "2026-12-05T10:00:00Z", 50.0, Window::Session, "2026-12-05T14:00:00Z");
        reading(&mut h, "2026-12-05T12:00:00Z", 100.0, Window::Session, "2026-12-05T14:00:00Z");
        shares::work_out(&mut s, &mut h, t("2026-12-07T12:00:00Z"));
        s.set_title("s1", "Fix the invoice totals");
        (s, h)
    }

    fn make(s: &Stats, h: &History, r: &Request) -> Report {
        let names = HashMap::from([("mac".to_string(), "Mac".to_string())]);
        let ctx = Context {
            from: t("2026-12-01T00:00:00Z"),
            to: t("2026-12-08T00:00:00Z"),
            from_day: "2026-12-01",
            to_day: "2026-12-07",
            now: t("2026-12-09T12:00:00Z"),
            offset: FixedOffset::east_opt(0).unwrap(),
            me: "pc",
            computer_names: &names,
        };
        let extra = Extra { enabled: true, currency: "USD".into(), spent: Some(12.5), ..Default::default() };
        let acc = Account { id: "acc", label: "Work", provider: "claude", session_resets: None, weekly_resets: None, extra: Some(&extra) };
        build(s, h, r, &[acc], &ctx, false)
    }

    #[test]
    fn a_window_ran_out_when_it_was_full_or_as_an_old_summary_says_but_not_for_a_reset_used() {
        let w = |used: f64, full: Option<&str>, reset: bool| WindowSummary {
            provider: "codex".into(), account: "a".into(), window: Window::Weekly,
            start: t("2026-12-07T00:00:00Z"), resets_at: t("2026-12-14T00:00:00Z"),
            used, unattributed: 0.0, estimated: 0.0, readings: 9, plan: None, full_at: full.map(t), raised_at: None,
            resets_used: if reset { vec![ResetUsed { at: t("2026-12-10T00:00:00Z"), guessed: false }] } else { vec![] }, ended_at: None,
        };
        assert!(ran_out(&w(100.0, Some("2026-12-09T00:00:00Z"), false)));
        assert!(ran_out(&w(100.0, None, false)), "summed up before 0.1.6 kept when");
        assert!(!ran_out(&w(110.0, None, true)), "60 before a free reset and 50 after it");
        assert!(ran_out(&w(150.0, Some("2026-12-09T00:00:00Z"), true)));
        assert!(!ran_out(&w(80.0, None, false)));
    }

    #[test]
    fn the_report_shows_when_the_week_ran_out_and_what_was_used_past_it() {
        let (s, h) = week();
        let r = make(&s, &h, &req(Format::Pdf));
        let a = &r.accounts[0];
        assert_eq!(a.weeks.len(), 1);
        let w = &a.weeks[0];
        assert!(w.ran_out && !w.before && !w.current);
        assert_eq!(w.full_at, Some(t("2026-12-05T10:00:00Z")));
        assert!((w.past_limit - 8.0).abs() < 1e-9, "only the reply after it ran out: {}", w.past_limit);
        assert!((a.past_limit - 8.0).abs() < 1e-9);
        assert_eq!(a.weekly_ran_out, 1);
        assert_eq!((a.five_hour.windows, a.five_hour.ran_out, a.five_hour.at_limit_minutes), (1, 1, 120));
        assert!((a.total.cost - 14.0).abs() < 1e-9);
        assert_eq!((a.total.replies, a.sessions, a.computers), (3, 3, 2));
        assert!(a.extra.is_none(), "the month's figure only when the dates reach today");
        assert!(a.rows.is_empty(), "a PDF has no day rows");
        let labels: Vec<&str> = a.projects.iter().map(|p| p.label.as_str()).collect();
        assert_eq!(labels, vec!["work", "home"]);
        assert_eq!(a.projects[0].sessions.iter().filter_map(|s| s.title.as_deref()).collect::<Vec<_>>(), vec!["Fix the invoice totals"]);
    }

    #[test]
    fn some_projects_hidden_names_and_no_titles() {
        let (s, h) = week();
        let mut q = req(Format::Csv);
        q.projects = Some(vec!["h/o/work".into()]);
        q.hide_names = true;
        q.no_titles = true;
        let r = make(&s, &h, &q);
        let a = &r.accounts[0];
        assert_eq!((a.shown_projects, a.all_projects), (1, 2));
        assert!((a.total.cost - 12.0).abs() < 1e-9, "only the chosen project");
        assert!(a.shown_part.is_some_and(|p| p > 0.0 && p < 1.0));
        assert_eq!(a.projects[0].label, "Project A");
        assert!(a.projects[0].sessions.iter().all(|s| s.title.is_none()));
        assert!(a.rows.iter().all(|r| r.project == "Project A" || r.project == OUTSIDE), "{:?}", a.rows);
        assert!(!serde_json::to_string(&r).unwrap().contains("work"), "the real name is nowhere in it");
        // The limit stays the account's own.
        assert!((a.past_limit - 8.0).abs() < 1e-9);
    }

    #[test]
    fn day_rows_add_up_per_day_project_model_effort_and_computer() {
        let (mut s, h) = week();
        add(&mut s, "2026-12-01T16:00:00Z", "pc", "h/o/work=work", "s1", 1_000_000);
        let r = make(&s, &h, &req(Format::Xlsx));
        let rows = &r.accounts[0].rows;
        let dec1: Vec<&Row> = rows.iter().filter(|r| r.date == "2026-12-01" && r.project == "work").collect();
        assert_eq!(dec1.len(), 1, "two replies, one row");
        assert_eq!((dec1[0].replies, dec1[0].tokens.input, dec1[0].computer.as_str(), dec1[0].effort.as_str()), (2, 2_000_000, "This computer", "high"));
        assert!(dec1[0].share.is_some());
        assert!(rows.iter().any(|r| r.date == "2026-12-03" && r.computer == "Mac"));
        assert!(rows.windows(2).all(|w| w[0].date <= w[1].date), "oldest first");
    }

    #[test]
    fn the_outline_lists_the_projects_and_weeks_to_choose_from() {
        let (s, h) = week();
        let names = HashMap::new();
        let ctx = Context {
            from: t("2026-12-02T00:00:00Z"),
            to: t("2026-12-08T00:00:00Z"),
            from_day: "2026-12-02",
            to_day: "2026-12-07",
            now: t("2026-12-09T12:00:00Z"),
            offset: FixedOffset::east_opt(0).unwrap(),
            me: "pc",
            computer_names: &names,
        };
        let acc = Account { id: "acc", label: "Work", provider: "claude", session_resets: None, weekly_resets: None, extra: None };
        let o = outline(&s, &h, &[acc], &ctx);
        let labels: Vec<&str> = o.projects.iter().map(|p| p.label.as_str()).collect();
        assert_eq!(labels, vec!["work", "home"]);
        assert_eq!((o.weeks, o.before, o.replies), (1, true, 2));
    }

    #[test]
    fn a_request_needs_an_account_a_number_and_a_part() {
        let mut q = req(Format::Pdf);
        assert!(q.check().is_ok());
        q.numbers = Numbers::default();
        assert!(q.check().is_err());
        let mut q = req(Format::Pdf);
        q.parts = Parts::default();
        assert!(q.check().is_err());
        q.format = Format::Csv;
        assert!(q.check().is_ok(), "a CSV is always the day rows");
        q.accounts.clear();
        assert!(q.check().is_err());
        let mut q = req(Format::Pdf);
        q.projects = Some(vec![]);
        assert!(q.check().is_err());
    }

    #[test]
    fn file_names_are_safe() {
        assert_eq!(file_name("TKN View", &["Work"], "2026-12-01", "2026-12-18", Format::Pdf), "TKN View report - Work - 2026-12-01 to 2026-12-18.pdf");
        assert_eq!(file_name("TKN View", &["a/b:c"], "2026-12-01", "2026-12-01", Format::Csv), "TKN View report - a_b_c - 2026-12-01.csv");
        assert_eq!(file_name("TKN View", &["A", "B"], "2026-12-01", "2026-12-02", Format::Xlsx), "TKN View report - 2 accounts - 2026-12-01 to 2026-12-02.xlsx");
        assert_eq!(hidden_name(0), "Project A");
        assert_eq!(hidden_name(25), "Project Z");
        assert_eq!(hidden_name(26), "Project AA");
    }
}
