//! Stats: where an account's usage went, by project, session, model, effort
//! and computer. Read from the coding tools' own logs on this computer
//! (never their logins), kept as 15-minute slices in the app's own folder so
//! history outlives the tools' log cleanup. Prompt text is never stored.

pub mod backup;
pub mod claude_logs;
pub mod codex_logs;
pub mod demo;
pub mod engine;
pub mod health;
pub mod limits;
pub mod namer;
pub mod prices;
pub mod report;
pub mod report_files;
pub mod project;
pub mod scan;
pub mod shares;
pub mod sync;
pub mod view;

use chrono::{DateTime, Duration, DurationRound, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// Token counts of one or more replies. `reasoning` is the part of `output`
/// spent thinking (shown on its own, never added to `output` again).
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Tokens {
    #[serde(default, skip_serializing_if = "is_zero")]
    pub input: u64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub output: u64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub cache_write_5m: u64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub cache_write_1h: u64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub cache_read: u64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub reasoning: u64,
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

impl Tokens {
    pub fn add(&mut self, o: &Tokens) {
        self.input += o.input;
        self.output += o.output;
        self.cache_write_5m += o.cache_write_5m;
        self.cache_write_1h += o.cache_write_1h;
        self.cache_read += o.cache_read;
        self.reasoning += o.reasoning;
    }
    pub fn total(&self) -> u64 {
        self.input + self.output + self.cache_write_5m + self.cache_write_1h + self.cache_read
    }
}

/// One model reply as a log reports it.
#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    /// "claude" | "codex"
    pub provider: &'static str,
    pub at: DateTime<Utc>,
    /// Counts the reply once, however many lines or files repeat it.
    pub key: String,
    pub session: String,
    pub cwd: Option<String>,
    /// The project when the log names its repo (Codex does); else it is
    /// worked out from `cwd`.
    pub project: Option<project::Project>,
    pub model: String,
    pub effort: Option<String>,
    pub tokens: Tokens,
}

/// A limit reading found in a log (Codex writes one at every turn).
#[derive(Debug, Clone, PartialEq)]
pub struct LimitSample {
    pub provider: &'static str,
    pub at: DateTime<Utc>,
    pub session: Option<WindowUse>,
    pub weekly: Option<WindowUse>,
    /// The plan the log says ("plus", "pro", ...).
    pub plan: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WindowUse {
    pub used_percent: f64,
    pub resets_at: Option<DateTime<Utc>>,
}

pub const SLICE_MINUTES: i64 = 15;
/// Slices older than this merge into one per day.
pub const DETAIL_DAYS: i64 = 35;

/// What a slice is about. Empty strings mean "not known".
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct SliceKey {
    /// Start of the slice (15 minutes; a whole day once merged).
    pub start: DateTime<Utc>,
    pub provider: String,
    /// The account's opaque id (as on the cards), or "" while the session
    /// isn't matched to an account (then kept out of shares and sync).
    pub account: String,
    /// The computer's device id.
    pub computer: String,
    /// The project's identity (`project::Project::id`); its label is in
    /// `Stats::projects`.
    pub project: String,
    pub session: String,
    pub model: String,
    pub effort: String,
    /// A whole UTC day (slices older than `DETAIL_DAYS` are merged so).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub day: bool,
}

/// The project of the slices that hold Unattributed rises of the limit.
pub const UNATTRIBUTED: &str = "~unattributed";

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SliceValue {
    pub replies: u64,
    pub tokens: Tokens,
    /// Estimated list-price dollars of the replies whose model has a price.
    #[serde(default)]
    pub cost: f64,
    /// Replies counted in `tokens` whose model has no price.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub unpriced: u64,
    /// Percentage points of the weekly / 5-hour limit these replies used
    /// (`shares`), kept when the slice is merged into a day.
    #[serde(default, skip_serializing_if = "is_zero_f")]
    pub week_share: f64,
    #[serde(default, skip_serializing_if = "is_zero_f")]
    pub session_share: f64,
    /// Of the shares above, the part that belongs to a window ending inside
    /// this slice (a reset at 10:07 puts two windows in the 10:00 slice):
    /// so working out one window never takes away the other's part, and a
    /// window's own view takes only its own. Only in 15-minute slices: a
    /// merged day keeps its shares by window instead (`week_parts`).
    #[serde(default, skip_serializing_if = "is_zero_f")]
    pub week_before: f64,
    #[serde(default, skip_serializing_if = "is_zero_f")]
    pub session_before: f64,
    /// A merged day's shares by the window they belong to (that window's
    /// start, as in its summary): a day holds several 5-hour windows, and
    /// two weeks where one ends that day, so each window's view takes its
    /// own part (`Stats::compact`). A day merged before these were kept
    /// (0.1.8 and earlier) has none; a share no window summary covers isn't
    /// placed either.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub week_parts: Vec<(DateTime<Utc>, f64)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub session_parts: Vec<(DateTime<Utc>, f64)>,
}

fn is_zero_f(x: &f64) -> bool {
    *x == 0.0
}

/// The app's own stats store.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Stats {
    #[serde(with = "slices_as_list")]
    pub slices: BTreeMap<SliceKey, SliceValue>,
    /// Session id -> label (Claude Code's own title for it; another
    /// computer's titles under its session hashes).
    #[serde(default)]
    pub titles: BTreeMap<String, String>,
    /// Session id -> a title Claude (a small model) gave a session Claude
    /// Code left untitled (opt-in, `namer`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub model_titles: BTreeMap<String, String>,
    /// Sessions already sent for a model title, and when (each once).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub model_tried: BTreeMap<String, DateTime<Utc>>,
    /// Session id -> what it did, to name it when nothing else does.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub about: BTreeMap<String, About>,
    /// Project identity -> the name to show.
    #[serde(default)]
    pub projects: BTreeMap<String, String>,
}

/// What a session did, from its log's metadata (never its text).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct About {
    /// File name (no folder) -> how often the log named it as changed.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub files: BTreeMap<String, u32>,
    /// Tools used, as Claude Code names them.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub tools: BTreeSet<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub branch: String,
}

/// Most files / tools remembered per session.
const ABOUT_MAX: usize = 40;

impl About {
    pub fn add_files(&mut self, paths: &[String]) {
        for p in paths {
            let name = p.rsplit(['/', '\\']).next().unwrap_or(p).trim();
            if name.is_empty() || (self.files.len() >= ABOUT_MAX && !self.files.contains_key(name)) {
                continue;
            }
            *self.files.entry(name.chars().take(60).collect()).or_default() += 1;
        }
    }

    pub fn add_tools(&mut self, tools: &[String]) {
        for t in tools {
            if self.tools.len() < ABOUT_MAX && !t.is_empty() && t.len() <= 120 {
                self.tools.insert(t.clone());
            }
        }
    }

    /// A name from what the session did: the files it changed most (and
    /// its branch, unless main / master), else the outside services it
    /// used. None when it only read and ran commands.
    pub fn name(&self) -> Option<String> {
        if !self.files.is_empty() {
            let mut files: Vec<(&String, &u32)> = self.files.iter().collect();
            files.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
            let shown: Vec<&str> = files.iter().take(2).map(|(n, _)| n.as_str()).collect();
            let mut s = format!("Edited {}", shown.join(", "));
            if files.len() > 2 {
                s += &format!(" +{}", files.len() - 2);
            }
            if !self.branch.is_empty() && !["main", "master", "HEAD"].contains(&self.branch.as_str()) {
                s += &format!(" · {}", self.branch);
            }
            return Some(s);
        }
        let mut services: Vec<String> = vec![];
        for t in &self.tools {
            let service = if let Some(rest) = t.strip_prefix("mcp__") {
                let server = rest.split("__").next().unwrap_or(rest);
                let server = server.strip_prefix("claude_ai_").or_else(|| server.strip_prefix("claude-ai-")).unwrap_or(server);
                server.replace(['_', '-'], " ").trim().to_string()
            } else if t == "WebSearch" || t == "WebFetch" {
                "the web".to_string()
            } else {
                continue;
            };
            if !service.is_empty() && !services.contains(&service) {
                services.push(service);
            }
        }
        // Named services first, the web last.
        services.sort_by_key(|s| s == "the web");
        if services.is_empty() {
            return None;
        }
        let more = services.len().saturating_sub(3);
        let mut s = format!("Used {}", services.into_iter().take(3).collect::<Vec<_>>().join(", "));
        if more > 0 {
            s += &format!(" +{more}");
        }
        Some(s)
    }
}

pub fn slice_start(at: DateTime<Utc>) -> DateTime<Utc> {
    at.duration_trunc(Duration::minutes(SLICE_MINUTES)).unwrap_or(at)
}

fn day_start(at: DateTime<Utc>) -> DateTime<Utc> {
    at.duration_trunc(Duration::days(1)).unwrap_or(at)
}

impl Stats {
    /// Count one reply. `account` and `project` are already resolved.
    pub fn add(&mut self, e: &Event, account: &str, computer: &str, project: &project::Project) {
        if !project.id.is_empty() {
            self.projects.insert(project.id.clone(), project.label.clone());
        }
        let key = SliceKey {
            start: slice_start(e.at),
            provider: e.provider.to_string(),
            account: account.to_string(),
            computer: computer.to_string(),
            project: project.id.clone(),
            session: e.session.clone(),
            model: e.model.clone(),
            effort: e.effort.clone().unwrap_or_default(),
            day: false,
        };
        let v = self.slices.entry(key).or_default();
        v.replies += 1;
        v.tokens.add(&e.tokens);
        match prices::cost(&e.model, &e.tokens) {
            Some(c) => v.cost += c,
            None => v.unpriced += 1,
        }
    }

    pub fn set_title(&mut self, session: &str, title: &str) {
        let clean: String = title.chars().filter(|c| !c.is_control()).collect();
        let t: String = clean.trim().chars().take(80).collect();
        let t = t.trim_end();
        if !session.is_empty() && !t.is_empty() {
            self.titles.insert(session.to_string(), t.to_string());
        }
    }

    /// The name to show for a session: Claude Code's title, else the model
    /// title, else what it did. None: shown by its start time.
    pub fn title_of(&self, session: &str) -> Option<String> {
        self.titles
            .get(session)
            .or_else(|| self.model_titles.get(session))
            .cloned()
            .or_else(|| self.about.get(session).and_then(About::name))
    }

    pub fn set_model_title(&mut self, session: &str, title: &str) {
        let clean: String = title.chars().filter(|c| !c.is_control()).collect();
        let t: String = clean.trim().chars().take(80).collect();
        let t = t.trim_end();
        if !session.is_empty() && !t.is_empty() {
            self.model_titles.insert(session.to_string(), t.to_string());
        }
    }

    /// Work every cost out again (the price table changed). Exact: a slice
    /// is one model's tokens.
    pub fn reprice(&mut self) {
        for (k, v) in self.slices.iter_mut() {
            match prices::cost(&k.model, &v.tokens) {
                Some(c) => (v.cost, v.unpriced) = (c, 0),
                None => (v.cost, v.unpriced) = (0.0, v.replies),
            }
        }
    }

    /// Give a session's unmatched replies to the account it turned out to be.
    pub fn assign_session(&mut self, provider: &str, session: &str, account: &str) {
        let moving: Vec<SliceKey> = self
            .slices
            .keys()
            .filter(|k| k.account.is_empty() && k.provider == provider && k.session == session)
            .cloned()
            .collect();
        for k in moving {
            let v = self.slices.remove(&k).unwrap();
            let mut to = k;
            to.account = account.to_string();
            merge(self.slices.entry(to).or_default(), &v);
        }
    }

    /// Merge slices older than `DETAIL_DAYS` into one per day, and drop
    /// titles of sessions that no longer have a slice of their own.
    /// `history`: the windows' summaries, so a day keeps its shares by the
    /// window they belong to (`SliceValue::week_parts`).
    pub fn compact(&mut self, now: DateTime<Utc>, history: &limits::History) {
        let cutoff = day_start(now - Duration::days(DETAIL_DAYS));
        // A day keeps its sessions (kept for good: user, 2026-12-13), and the
        // shares of the limit worked out while the slices were detailed.
        let old: Vec<SliceKey> = self.slices.keys().filter(|k| k.start < cutoff && !k.day).cloned().collect();
        for k in old {
            let v = self.slices.remove(&k).unwrap();
            let mut day = k.clone();
            day.start = day_start(k.start);
            day.day = true;
            let into = self.slices.entry(day).or_default();
            merge(into, &v);
            add_parts(&mut into.week_parts, &window_parts(history, &k, v.week_share, v.week_before, limits::Window::Weekly));
            add_parts(&mut into.session_parts, &window_parts(history, &k, v.session_share, v.session_before, limits::Window::Session));
        }
        let live: std::collections::HashSet<&str> = self.slices.keys().map(|k| k.session.as_str()).collect();
        self.titles.retain(|s, _| live.contains(s.as_str()));
        self.model_titles.retain(|s, _| live.contains(s.as_str()));
        self.about.retain(|s, _| live.contains(s.as_str()));
        // A session tried and gone, or tried long ago, needn't be remembered.
        let tried_cutoff = now - Duration::days(DETAIL_DAYS);
        self.model_tried.retain(|s, at| live.contains(s.as_str()) && *at > tried_cutoff);
    }
}

/// A 15-minute slice's share of one kind by the window it belongs to (the
/// window's start): the window ending inside the slice gets `before`, the
/// one after it the rest; else the window the slice lies in. A share no
/// window's summary covers isn't placed.
fn window_parts(history: &limits::History, k: &SliceKey, share: f64, before: f64, w: limits::Window) -> Vec<(DateTime<Utc>, f64)> {
    if share <= 0.0 || k.account.is_empty() {
        return vec![];
    }
    let end = k.start + Duration::minutes(SLICE_MINUTES);
    let touching: Vec<&limits::WindowSummary> = history.windows_of(&k.provider, &k.account, w).filter(|s| s.start < end && s.end() > k.start).collect();
    let latest = |not: Option<DateTime<Utc>>| touching.iter().filter(|s| Some(s.start) != not).max_by_key(|s| s.start).map(|s| s.start);
    match touching.iter().find(|s| k.start < s.end() && s.end() < end) {
        Some(ending) => {
            let mut out = vec![(ending.start, before.min(share))];
            if let Some(next) = latest(Some(ending.start)).filter(|n| *n > ending.start) {
                out.push((next, (share - before).max(0.0)));
            }
            out.retain(|(_, x)| *x > 0.0);
            out
        }
        None => latest(None).map(|s| vec![(s, share)]).unwrap_or_default(),
    }
}

/// Add shares by window to a merged day's (one entry per window).
fn add_parts(into: &mut Vec<(DateTime<Utc>, f64)>, parts: &[(DateTime<Utc>, f64)]) {
    for &(start, x) in parts {
        match into.iter_mut().find(|(s, _)| *s == start) {
            Some((_, y)) => *y += x,
            None => into.push((start, x)),
        }
    }
    into.sort_by_key(|(s, _)| *s);
}

fn merge(into: &mut SliceValue, v: &SliceValue) {
    into.replies += v.replies;
    into.tokens.add(&v.tokens);
    into.cost += v.cost;
    into.unpriced += v.unpriced;
    into.week_share += v.week_share;
    into.session_share += v.session_share;
    add_parts(&mut into.week_parts, &v.week_parts);
    add_parts(&mut into.session_parts, &v.session_parts);
}

/// Everything Stats keeps, in one file, so totals and "where each log was
/// left" are always saved together: a crash between two files could count
/// replies twice or skip them.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct StatsFile {
    pub version: u32,
    /// The app version that saved it last (empty before 0.1.7): another
    /// version's file is copied before it's read (`backup`).
    pub app: String,
    /// The price table the costs were worked out with (`prices::VERSION`).
    pub prices: u32,
    pub stats: Stats,
    pub scan: scan::ScanState,
    pub limits: limits::History,
    /// The other computers' messages applied so far, and their names.
    pub remote: sync::Remote,
}

/// 2: days keep their sessions and shares of the limit; readings have window
/// summaries and plans.
pub const FILE_VERSION: u32 = 2;

/// What reading the file gave (tests: the app opens it through
/// `Engine::open`, which copies it first when another version saved it).
#[cfg(test)]
#[derive(Debug)]
pub enum Loaded {
    Missing,
    Ok(StatsFile),
    /// Unreadable or not ours: set aside (never overwritten) and started fresh.
    Damaged { moved_to: Option<std::path::PathBuf>, error: String },
}

impl StatsFile {
    #[cfg(test)]
    pub fn load(path: &Path) -> Loaded {
        let bytes = match std::fs::read(path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Loaded::Missing,
            Err(e) => return Loaded::Damaged { moved_to: None, error: e.to_string() },
        };
        match StatsFile::parse(&bytes) {
            Ok(f) => Loaded::Ok(f),
            Err(error) => Loaded::Damaged { moved_to: set_aside(path), error },
        }
    }

    /// The store in these bytes, in memory only (the file isn't touched).
    /// Err: not a file this version can use.
    pub fn parse(bytes: &[u8]) -> Result<StatsFile, String> {
        match serde_json::from_slice::<StatsFile>(bytes) {
            Ok(mut f) if f.version == FILE_VERSION => {
                if f.prices != prices::VERSION {
                    f.stats.reprice();
                    f.prices = prices::VERSION;
                }
                Ok(f)
            }
            // Version 1 merged days without sessions or shares: read the
            // logs again (those still there); keep the card readings, which
            // can't be read again.
            Ok(f) if f.version == 1 => Ok(StatsFile { limits: f.limits, ..StatsFile::default() }),
            Ok(f) => Err(format!("unknown version {}", f.version)),
            Err(e) => Err(e.to_string()),
        }
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        let mut out = self.clone();
        out.version = FILE_VERSION;
        out.app = backup::APP.to_string();
        out.prices = prices::VERSION;
        write_atomic(path, &serde_json::to_string(&out).map_err(|e| e.to_string())?)
    }
}

/// Move a damaged file out of the way under a name not yet taken (its
/// bytes kept as they are); if it can't be moved, `None` (and the caller
/// must not write over it).
pub fn set_aside(path: &Path) -> Option<std::path::PathBuf> {
    let stamp = Utc::now().format("%Y%m%d-%H%M%S");
    (0..100)
        .map(|i| path.with_extension(format!("damaged-{stamp}-{i}.json")))
        .find(|to| !to.exists())
        .and_then(|to| std::fs::rename(path, &to).ok().map(|_| to))
}

pub fn write_atomic(path: &Path, text: &str) -> Result<(), String> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, text).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, path).map_err(|e| e.to_string())
}

/// JSON can't key a map by a struct: store the slices as a list of pairs.
mod slices_as_list {
    use super::{SliceKey, SliceValue};
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use std::collections::BTreeMap;

    #[derive(Serialize, Deserialize)]
    struct Entry {
        #[serde(flatten)]
        key: SliceKey,
        #[serde(flatten)]
        value: SliceValue,
    }

    pub fn serialize<S: Serializer>(m: &BTreeMap<SliceKey, SliceValue>, s: S) -> Result<S::Ok, S::Error> {
        let v: Vec<Entry> = m.iter().map(|(k, v)| Entry { key: k.clone(), value: v.clone() }).collect();
        v.serialize(s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<BTreeMap<SliceKey, SliceValue>, D::Error> {
        let v: Vec<Entry> = Vec::deserialize(d)?;
        let mut m = BTreeMap::new();
        for e in v {
            let detailed = !e.key.day;
            let into = m.entry(e.key).or_default();
            super::merge(into, &e.value);
            // A 15-minute slice keeps which part is the window's that ends
            // in it (without it, a restart counted that part again).
            if detailed {
                into.week_before += e.value.week_before;
                into.session_before += e.value.session_before;
            }
        }
        Ok(m)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(s: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
    }

    fn ev(at: &str, model: &str, input: u64, output: u64) -> Event {
        Event {
            provider: "claude",
            at: t(at),
            key: format!("{at}{model}"),
            session: "s1".into(),
            cwd: None,
            project: None,
            model: model.into(),
            effort: Some("high".into()),
            tokens: Tokens { input, output, ..Default::default() },
        }
    }

    fn proj(label: &str) -> project::Project {
        project::Project { id: format!("example.com/someone/{label}"), label: label.into() }
    }

    #[test]
    fn replies_in_the_same_quarter_hour_share_a_slice() {
        let mut s = Stats::default();
        s.add(&ev("2026-12-13T10:01:00Z", "claude-opus-5-5", 1_000_000, 0), "a1", "pc", &proj("tkn-view"));
        s.add(&ev("2026-12-13T10:14:59Z", "claude-opus-5-5", 0, 1_000_000), "a1", "pc", &proj("tkn-view"));
        s.add(&ev("2026-12-13T10:15:00Z", "claude-opus-5-5", 1, 1), "a1", "pc", &proj("tkn-view"));
        assert_eq!(s.slices.len(), 2);
        let first = s.slices.values().next().unwrap();
        assert_eq!(first.replies, 2);
        assert!((first.cost - 24.0).abs() < 1e-9);
    }

    #[test]
    fn a_model_without_a_price_is_counted_but_costs_nothing() {
        let mut s = Stats::default();
        s.add(&ev("2026-12-13T10:01:00Z", "gpt-not-in-the-table", 500, 20), "a1", "pc", &proj("p"));
        let v = s.slices.values().next().unwrap();
        assert_eq!((v.replies, v.unpriced, v.tokens.input, v.cost), (1, 1, 500, 0.0));
    }

    #[test]
    fn a_merged_day_keeps_its_shares_by_window() {
        // A week ending Oct 1 at 07:07 and the next: the slices before 07:07
        // are the first week's, the 07:00 slice 3 of its 5, the rest the next
        // week's. One 5-hour window ends that day too.
        let window = |w: limits::Window, start: &str, resets: &str| limits::WindowSummary {
            provider: "claude".into(),
            account: "a1".into(),
            window: w,
            start: t(start),
            resets_at: t(resets),
            used: 10.0,
            unattributed: 0.0,
            estimated: 0.0,
            readings: 2,
            plan: None,
            full_at: None,
            raised_at: None,
            resets_used: vec![],
            ended_at: None,
        };
        let mut h = limits::History::default();
        h.set_window(window(limits::Window::Weekly, "2026-09-24T07:07:00Z", "2026-10-01T07:07:00Z"));
        h.set_window(window(limits::Window::Weekly, "2026-10-01T07:07:00Z", "2026-10-08T07:07:00Z"));
        h.set_window(window(limits::Window::Session, "2026-10-01T04:00:00Z", "2026-10-01T09:00:00Z"));
        let mut s = Stats::default();
        for (at, week, before, session) in [("2026-10-01T05:00:00Z", 2.0, 0.0, 1.0), ("2026-10-01T07:00:00Z", 5.0, 3.0, 1.5), ("2026-10-01T09:00:00Z", 4.0, 0.0, 0.0)] {
            s.add(&ev(at, "claude-opus-5-5", 100, 10), "a1", "pc", &proj("p"));
            let v = s.slices.iter_mut().find(|(k, _)| k.start == slice_start(t(at))).unwrap().1;
            (v.week_share, v.week_before, v.session_share) = (week, before, session);
        }
        // (an account with no windows kept: its share isn't placed)
        s.add(&ev("2026-10-01T05:00:00Z", "claude-opus-5-5", 100, 10), "a2", "pc", &proj("p"));
        s.slices.iter_mut().filter(|(k, _)| k.account == "a2").for_each(|(_, v)| v.week_share = 1.0);
        s.compact(t("2026-12-13T12:00:00Z"), &h);
        let day = |account: &str| s.slices.iter().find(|(k, _)| k.day && k.account == account).unwrap().1.clone();
        let a1 = day("a1");
        assert_eq!(a1.week_share, 11.0);
        assert_eq!(a1.week_parts, vec![(t("2026-09-24T07:07:00Z"), 5.0), (t("2026-10-01T07:07:00Z"), 6.0)]);
        assert_eq!(a1.session_parts, vec![(t("2026-10-01T04:00:00Z"), 2.5)]);
        assert_eq!((day("a2").week_share, day("a2").week_parts.len()), (1.0, 0));
        // and it's saved and read back with the day
        let file = StatsFile { stats: s.clone(), ..Default::default() };
        let back: StatsFile = serde_json::from_str(&serde_json::to_string(&file).unwrap()).unwrap();
        assert_eq!(back.stats.slices, s.slices);
    }

    #[test]
    fn old_slices_merge_into_days_and_keep_their_totals() {
        let mut s = Stats::default();
        s.add(&ev("2026-10-01T10:01:00Z", "claude-opus-5-5", 100, 10), "a1", "pc", &proj("p"));
        s.add(&ev("2026-10-01T18:40:00Z", "claude-opus-5-5", 200, 20), "a1", "pc", &proj("p"));
        s.add(&ev("2026-12-12T09:00:00Z", "claude-opus-5-5", 1, 1), "a1", "pc", &proj("p"));
        s.set_title("s1", "Fix the tray icon");
        // shares worked out earlier stay with the day
        s.slices.values_mut().for_each(|v| (v.week_share, v.session_share) = (1.5, 4.0));
        s.compact(t("2026-12-13T12:00:00Z"), &limits::History::default());
        let keys: Vec<_> = s.slices.keys().map(|k| (k.start, k.session.clone(), k.day)).collect();
        // a day keeps its sessions (data is kept for good)
        assert_eq!(keys, vec![(t("2026-10-01T00:00:00Z"), "s1".into(), true), (t("2026-12-12T09:00:00Z"), "s1".into(), false)]);
        let day = s.slices.values().next().unwrap();
        assert_eq!((day.replies, day.tokens.input, day.tokens.output), (2, 300, 30));
        assert_eq!((day.week_share, day.session_share), (3.0, 8.0));
        assert!(s.titles.contains_key("s1"));
        s.compact(t("2026-12-14T12:00:00Z"), &limits::History::default()); // again: a day stays a day
        assert_eq!(s.slices.len(), 2);
    }

    #[test]
    fn an_untitled_session_is_named_by_what_it_did() {
        let mut a = About::default();
        assert_eq!(a.name(), None);
        a.add_tools(&["Bash".into(), "Read".into()]);
        assert_eq!(a.name(), None, "only reading and running commands says nothing");
        a.add_tools(&["mcp__claude_ai_Slack__slack_read_thread".into(), "mcp__claude_ai_Slack__slack_search".into(), "WebSearch".into()]);
        assert_eq!(a.name().as_deref(), Some("Used Slack, the web"));
        a.branch = "fix-tray".into();
        a.add_files(&["src/app.rs".into(), "src/app.rs".into(), "docs\\notes.md".into(), "README.md".into()]);
        assert_eq!(a.name().as_deref(), Some("Edited app.rs, README.md +1 · fix-tray"));
        a.branch = "main".into();
        assert_eq!(a.name().as_deref(), Some("Edited app.rs, README.md +1"));

        let mut s = Stats::default();
        s.about.insert("s1".into(), a);
        assert_eq!(s.title_of("s1").as_deref(), Some("Edited app.rs, README.md +1"));
        s.set_model_title("s1", "  Tray icon fix\n");
        assert_eq!(s.title_of("s1").as_deref(), Some("Tray icon fix"));
        s.set_title("s1", "Fix the tray icon");
        assert_eq!(s.title_of("s1").as_deref(), Some("Fix the tray icon"), "Claude Code's own title wins");
        assert_eq!(s.title_of("nope"), None);
    }

    #[test]
    fn titles_are_trimmed_and_cleaned() {
        let mut s = Stats::default();
        s.set_title("s1", &format!("  Tidy\u{7}up {}  ", "x".repeat(200)));
        assert_eq!(s.titles["s1"].chars().count(), 80);
        assert!(s.titles["s1"].starts_with("Tidyup "));
        s.set_title("s2", "   ");
        assert!(!s.titles.contains_key("s2"));
    }

    #[test]
    fn a_matched_session_moves_its_replies_to_the_account() {
        let mut s = Stats::default();
        s.add(&ev("2026-12-13T10:01:00Z", "claude-opus-5-5", 100, 10), "", "pc", &proj("p"));
        s.add(&ev("2026-12-13T10:02:00Z", "claude-opus-5-5", 100, 10), "acc", "pc", &proj("p"));
        s.assign_session("claude", "s1", "acc");
        assert_eq!(s.slices.len(), 1);
        let (k, v) = s.slices.iter().next().unwrap();
        assert_eq!((k.account.as_str(), v.replies, v.tokens.input), ("acc", 2, 200));
        assert_eq!(s.projects["example.com/someone/p"], "p");
    }

    #[test]
    fn the_store_survives_a_save_and_load_and_a_damaged_file_is_set_aside() {
        let dir = std::env::temp_dir().join(format!("tknview-stats-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("stats.json");
        assert!(matches!(StatsFile::load(&path), Loaded::Missing));
        let mut f = StatsFile::default();
        f.stats.add(&ev("2026-12-13T10:01:00Z", "claude-opus-5-5", 100, 10), "a1", "pc", &proj("tkn-view"));
        f.stats.set_title("s1", "A title");
        f.save(&path).unwrap();
        let Loaded::Ok(back) = StatsFile::load(&path) else { panic!() };
        assert_eq!((&back.stats.slices, &back.stats.titles, &back.stats.projects), (&f.stats.slices, &f.stats.titles, &f.stats.projects));

        // costs from an older price table are worked out again on load
        let mut old = f.clone();
        (old.version, old.prices) = (FILE_VERSION, 0);
        old.stats.slices.values_mut().for_each(|v| v.cost = 99.0);
        std::fs::write(&path, serde_json::to_string(&old).unwrap()).unwrap();
        let Loaded::Ok(repriced) = StatsFile::load(&path) else { panic!() };
        assert!((repriced.stats.slices.values().next().unwrap().cost - 0.0006).abs() < 1e-12);

        // a version 1 file is read again from the logs, keeping its readings
        let mut v1 = f.clone();
        v1.version = 1;
        v1.limits.observations.push(limits::Observation {
            provider: "claude".into(), account: "a1".into(), window: limits::Window::Weekly, used_percent: 5.0,
            resets_at: None, at: t("2026-12-13T10:00:00Z"), source: "statusline".into(), session: String::new(), plan: None,
            raised_at: None,
        });
        std::fs::write(&path, serde_json::to_string(&v1).unwrap()).unwrap();
        let Loaded::Ok(upgraded) = StatsFile::load(&path) else { panic!() };
        assert!(upgraded.stats.slices.is_empty());
        assert_eq!(upgraded.limits.observations.len(), 1);

        std::fs::write(&path, "{ not json").unwrap();
        let Loaded::Damaged { moved_to: Some(aside), .. } = StatsFile::load(&path) else { panic!() };
        assert!(!path.exists());
        assert_eq!(std::fs::read_to_string(aside).unwrap(), "{ not json"); // kept, not overwritten
        std::fs::write(&path, r#"{"version":99,"stats":{"slices":[]},"scan":{},"limits":{}}"#).unwrap();
        let Loaded::Damaged { moved_to: Some(second), error } = StatsFile::load(&path) else { panic!() };
        assert_eq!(error, "unknown version 99");
        assert!(second.exists()); // a second damaged file doesn't replace the first
        let _ = std::fs::remove_dir_all(dir);
    }
}
