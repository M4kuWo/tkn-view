//! Stats across computers (plan Phase 2, step 4). Each computer sends its
//! own replies of the accounts it shares, for the last `DAYS` days, in
//! 15-minute slices; the others keep them as that computer's slices, kept
//! forever like their own, so the shares of the limit and every split
//! (project, session, model, effort, computer) cover all computers.
//!
//! Never sent: prompt text, session ids (sessions travel as a hash),
//! accounts this computer doesn't share, other computers' slices,
//! Unattributed. Session titles go with their session's hash only while
//! "Share session titles" is on (on by default); a title
//! holding an e-mail address never goes. With "hide project names" on, a project travels as a keyed
//! hash of its identity (from the sync key) without its name; a computer
//! that works on the same project maps it back to its own name. Whoever
//! runs the relay (the user) could still test a guessed name against the
//! hash with the key; the setting says so.

use super::limits::{History, Observation, Window};
use super::{SliceKey, SliceValue, Stats, Tokens, UNATTRIBUTED};
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// How far back each message reaches. A message replaces what came before
/// it from the same computer from its `from` on; what's older stays.
pub const DAYS: i64 = 8;
/// Kept under the relay's cap for this route (512 KB) with room to spare.
const MAX_BYTES: usize = 400 * 1024;
const MAX_ROWS: usize = 20_000;
/// A list can't be longer than the rows that use it.
const MAX_LIST: usize = MAX_ROWS;
/// A message reaches back at most this far (a little over `DAYS`, for clocks).
const MAX_REACH_DAYS: i64 = DAYS + 2;
const MAX_REPLIES: u64 = 1_000_000;
const MAX_TOKENS: u64 = 1_000_000_000_000;
const VERSION: u32 = 1;
const MAX_READINGS: usize = 20_000;
/// Ends the source of a reading another computer sent (live, or with its
/// stats as `@<device>`).
pub const REMOTE: &str = "@remote";
/// The sources of this computer's own readings: only these are sent (not
/// "relay", which older versions gave other computers' live readings, nor
/// "demo").
pub const OWN_SOURCES: [&str; 4] = ["statusline", "usage-cache", "codex-app-server", "codex-log"];
const PROVIDERS: [&str; 2] = ["claude", "codex"];

/// A reading fit to send or keep: the same rule both ways.
fn reading_ok(r: &ReadingRow, accounts: &[(String, String)], from: i64, latest: i64) -> bool {
    let reach = if r.2 == 0 { 5 * 3600 } else { 7 * 86400 } + 3600;
    r.0 >= from
        && r.0 <= latest
        && r.1 < accounts.len()
        && PROVIDERS.contains(&accounts[r.1].0.as_str())
        && r.2 <= 1
        && r.3.is_finite()
        && (0.0..=100.0).contains(&r.3)
        && r.4 >= r.0 - 60
        && r.4 <= r.0 + reach
        && OWN_SOURCES.contains(&r.5.as_str())
        && r.6.len() <= 40
        && ok_text(&r.6)
        && r.6.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
}

/// (unix time, account index, 0 = 5-hour / 1 = weekly, used %, resets at
/// (unix), source, plan or "")
pub type ReadingRow = (i64, usize, u8, f64, i64, String, String);

/// One slice: (start unix seconds, account, project, session, model, effort
/// as positions in the message's lists, replies, cost, unpriced replies,
/// [input, output, cache write 5m, cache write 1h, cache read, reasoning]).
pub type Row = (i64, usize, usize, usize, usize, usize, u64, f64, u64, [u64; 6]);

impl Default for Message {
    fn default() -> Self {
        Message { v: 0, device: String::new(), name: String::new(), from: 0, rev: 0, accounts: vec![], projects: vec![], sessions: vec![], models: vec![], efforts: vec![], rows: vec![], readings: vec![], raised: vec![], titles: vec![] }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Message {
    pub v: u32,
    /// The sending computer's device id.
    pub device: String,
    /// Its name, when it has one.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    /// Unix seconds: the sender's slices from here on are exactly `rows`.
    pub from: i64,
    /// Milliseconds on the sender's clock; an older message is never applied
    /// over a newer one.
    pub rev: i64,
    /// (provider, account id)
    pub accounts: Vec<(String, String)>,
    /// (project id or "#" + tag, name or "" when hidden)
    pub projects: Vec<(String, String)>,
    pub sessions: Vec<String>,
    pub models: Vec<String>,
    pub efforts: Vec<String>,
    pub rows: Vec<Row>,
    /// The sender's own limit readings of these accounts from `from` on, so
    /// every computer works out the same shares (an older sender: none).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub readings: Vec<ReadingRow>,
    /// (index in `readings`, unix time): readings that come after their
    /// limit grew inside the window then (`Observation::raised_at`). An
    /// older sender: none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub raised: Vec<(usize, i64)>,
    /// (index in `sessions`, title): the titles of these sessions, when the
    /// sender shares them. A session listed without one has none (any title
    /// sent earlier is dropped). An older sender: none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub titles: Vec<(usize, String)>,
}

/// The key for project tags, derived from the sync key (never the key
/// itself, so the stats side never holds it).
pub fn tag_key(sync_key: &str) -> [u8; 32] {
    Sha256::new().chain_update(b"tknview-project-tag-v1\0").chain_update(sync_key.as_bytes()).finalize().into()
}

/// HMAC-SHA256 of a project id, shortened: "#" + 16 hex characters.
pub fn tag(key: &[u8; 32], id: &str) -> String {
    let mut ipad = [0x36u8; 64];
    let mut opad = [0x5cu8; 64];
    for (i, b) in key.iter().enumerate() {
        ipad[i] ^= b;
        opad[i] ^= b;
    }
    let inner = Sha256::new().chain_update(ipad).chain_update(id.as_bytes()).finalize();
    let mac = Sha256::new().chain_update(opad).chain_update(inner).finalize();
    format!("#{}", mac[..8].iter().map(|b| format!("{b:02x}")).collect::<String>())
}

/// A session id as it travels: a short hash (the id itself means nothing to
/// another computer; its title goes separately, if shared).
fn session_hash(s: &str) -> String {
    if s.is_empty() {
        return String::new();
    }
    let h = Sha256::digest(s.as_bytes());
    h[..6].iter().map(|b| format!("{b:02x}")).collect()
}

/// What this computer sends.
pub struct Out<'a> {
    pub me: &'a str,
    pub name: &'a str,
    /// The accounts it shares (`Account::share`, not removed).
    pub shared: &'a BTreeSet<String>,
    /// The key for project tags (`tag_key` of the sync key).
    pub tag_key: &'a [u8; 32],
    /// Project names hidden (`Config::hide_project_names`).
    pub hide: bool,
    /// Session titles shared (`Config::share_session_titles`).
    pub titles: bool,
    pub now: DateTime<Utc>,
}

/// A model or effort name as logs give it, or "other" if it looks like
/// anything else (a log is not trusted to hold only names).
fn clean_name(s: &str) -> String {
    if s.len() <= 64 && s.chars().all(|c| c.is_ascii_alphanumeric() || "._:-/[]".contains(c)) {
        s.to_string()
    } else {
        "other".to_string()
    }
}

/// A project's id and name as they travel: as a tag without a name when
/// names are hidden, and always when either holds an e-mail address (a
/// folder can be named after one).
fn project_out(stats: &Stats, o: &Out, id: &str) -> (String, String) {
    let label = stats.projects.get(id).cloned().unwrap_or_default();
    if !id.is_empty() && (o.hide || crate::config::has_email(id) || crate::config::has_email(&label)) {
        (tag(o.tag_key, id), String::new())
    } else {
        (id.to_string(), label)
    }
}

/// Positions in a list, added as met.
struct Index<T: Ord + Clone> {
    list: Vec<T>,
    at: BTreeMap<T, usize>,
}

impl<T: Ord + Clone> Index<T> {
    fn new() -> Self {
        Index { list: vec![], at: BTreeMap::new() }
    }
    fn of(&mut self, v: T) -> usize {
        if let Some(&i) = self.at.get(&v) {
            return i;
        }
        self.list.push(v.clone());
        self.at.insert(v, self.list.len() - 1);
        self.list.len() - 1
    }
}

fn build(stats: &Stats, history: &History, o: &Out, from: DateTime<Utc>) -> Message {
    let mut accounts = Index::new();
    let mut projects = Index::new();
    let mut sessions = Index::new();
    let mut models = Index::new();
    let mut efforts = Index::new();
    let mut rows = vec![];
    let mut raw_sessions: BTreeMap<usize, &str> = BTreeMap::new();
    // Never slices "in the future" (a clock that was ahead when they were counted).
    let latest = o.now + Duration::hours(1);
    for (k, v) in &stats.slices {
        if k.day || k.start < from || k.start > latest || k.computer != o.me || k.project == UNATTRIBUTED || !o.shared.contains(&k.account) || v.replies == 0 {
            continue;
        }
        let project = project_out(stats, o, &k.project);
        let t = &v.tokens;
        let session = sessions.of(session_hash(&k.session));
        raw_sessions.insert(session, &k.session);
        rows.push((
            k.start.timestamp(),
            accounts.of((k.provider.clone(), k.account.clone())),
            projects.of(project),
            session,
            models.of(clean_name(&k.model)),
            efforts.of(clean_name(&k.effort)),
            v.replies,
            (v.cost * 1e6).round() / 1e6,
            v.unpriced,
            [t.input, t.output, t.cache_write_5m, t.cache_write_1h, t.cache_read, t.reasoning],
        ));
    }
    let mut readings = vec![];
    let mut raised = vec![];
    for r in &history.observations {
        if r.at < from || r.at > latest || r.account.is_empty() || !OWN_SOURCES.contains(&r.source.as_str()) || !o.shared.contains(&r.account) {
            continue;
        }
        let Some(resets) = r.resets_at else { continue };
        let row = (
            r.at.timestamp(),
            0,
            match r.window {
                Window::Session => 0,
                Window::Weekly => 1,
            },
            r.used_percent,
            resets.timestamp(),
            r.source.clone(),
            r.plan.as_deref().map(clean_name).unwrap_or_default(),
        );
        // (Checked as the others will check it: one bad reading must not
        // get the whole message refused.)
        let probe = [(r.provider.clone(), r.account.clone())];
        if reading_ok(&row, &probe, from.timestamp(), latest.timestamp() + 86400) {
            if let Some(t) = r.raised_at {
                raised.push((readings.len(), t.timestamp()));
            }
            readings.push((row.0, accounts.of(probe[0].clone()), row.2, row.3, row.4, row.5, row.6));
        }
    }
    readings.truncate(MAX_READINGS);
    raised.retain(|(i, _)| *i < readings.len());
    // Only titles the others will take (one bad title must not get the
    // whole message refused).
    let titles = if o.titles {
        raw_sessions
            .iter()
            .filter_map(|(&i, s)| stats.title_of(s).filter(|t| !t.is_empty() && ok_text(t)).map(|t| (i, t)))
            .collect()
    } else {
        vec![]
    };
    Message {
        v: VERSION,
        device: o.me.to_string(),
        name: o.name.to_string(),
        from: from.timestamp(),
        rev: o.now.timestamp_millis(),
        accounts: accounts.list,
        projects: projects.list,
        sessions: sessions.list,
        models: models.list,
        efforts: efforts.list,
        rows,
        readings,
        raised,
        titles,
    }
}

/// This computer's message: its slices of shared accounts from the last
/// `DAYS` days (fewer days if that would be too big to send).
pub fn outgoing(stats: &Stats, history: &History, o: &Out) -> Message {
    let fits = |m: &Message| m.rows.len() <= MAX_ROWS && m.readings.len() < MAX_READINGS && serde_json::to_vec(m).map_or(0, |b| b.len()) <= MAX_BYTES;
    let mut days = DAYS;
    loop {
        let m = build(stats, history, o, super::slice_start(o.now - Duration::days(days)));
        if fits(&m) {
            return m;
        }
        if days > 1 {
            days -= 1;
            continue;
        }
        // Even one day is too much: the newer half of it, until it fits.
        let mut m = m;
        while !fits(&m) && (m.rows.len() > 1 || m.readings.len() > 1) {
            let middle = if m.rows.len() > 1 { m.rows[m.rows.len() / 2].0 } else { m.readings[m.readings.len() / 2].0 };
            let from = super::slice_start(DateTime::from_timestamp(middle, 0).unwrap_or(o.now));
            let next = build(stats, history, o, from);
            if next.rows.len() >= m.rows.len() && next.readings.len() >= m.readings.len() {
                break; // one quarter hour alone: nothing more to cut
            }
            m = next;
        }
        return m;
    }
}

/// The parts of a message that say whether there's anything new to send
/// (not its time or its start, which move on their own).
pub fn content(m: &Message) -> serde_json::Value {
    let mut v = serde_json::to_value(m).unwrap_or_default();
    if let Some(o) = v.as_object_mut() {
        o.remove("rev");
        o.remove("from");
    }
    v
}

fn ok_text(s: &str) -> bool {
    s.len() <= 200 && !s.chars().any(char::is_control) && !crate::config::has_email(s)
}

/// "#" + 16 lowercase hex: a hidden project.
fn is_tag(s: &str) -> bool {
    s.len() == 17 && s.starts_with('#') && s[1..].chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
}

/// Checked before anything is applied: a bad message changes nothing.
fn valid(m: &Message, now: DateTime<Utc>) -> bool {
    let lists_ok = m.accounts.len() <= MAX_LIST
        && m.projects.len() <= MAX_LIST
        && m.sessions.len() <= MAX_LIST
        && m.models.len() <= MAX_LIST
        && m.efforts.len() <= MAX_LIST
        && m.accounts.iter().all(|(p, a)| ok_text(p) && ok_text(a) && !a.is_empty())
        && m.projects.iter().all(|(id, l)| ok_text(id) && ok_text(l) && id != UNATTRIBUTED && (!id.starts_with('#') || is_tag(id)))
        && m.sessions.iter().chain(&m.models).chain(&m.efforts).all(|s| ok_text(s))
        && m.titles.len() <= m.sessions.len()
        && m.titles.iter().all(|(i, t)| *i < m.sessions.len() && !m.sessions[*i].is_empty() && !t.trim().is_empty() && ok_text(t));
    let latest = (now + Duration::days(1)).timestamp();
    let quarter = super::SLICE_MINUTES * 60;
    // From quarter hour to quarter hour (rows are added to whole slices),
    // and only recent: a message can't reach back into merged days.
    m.v == VERSION
        && crate::providers::relay::device_ok(&m.device)
        && ok_text(&m.name)
        && lists_ok
        && m.rows.len() <= MAX_ROWS
        && m.rev > 0
        && m.rev <= (now + Duration::days(1)).timestamp_millis()
        && m.from % quarter == 0
        && m.from >= (now - Duration::days(MAX_REACH_DAYS)).timestamp()
        && m.from <= latest
        && m.readings.len() <= MAX_READINGS
        && m.readings.iter().all(|r| reading_ok(r, &m.accounts, m.from, latest))
        && m.rows.iter().all(|r| {
            r.0 >= m.from
                && r.0 % quarter == 0
                && r.0 <= latest
                && r.6 <= MAX_REPLIES
                && r.8 <= r.6
                && r.9.iter().all(|&n| n <= MAX_TOKENS)
                && r.1 < m.accounts.len()
                && r.2 < m.projects.len()
                && r.3 < m.sessions.len()
                && r.4 < m.models.len()
                && r.5 < m.efforts.len()
                && r.7.is_finite()
                && r.7 >= 0.0
                && r.7 < 1e7
        })
}

/// What's kept about the other computers (in the stats file).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Remote {
    /// Device id -> `rev` of the newest message applied.
    pub revs: BTreeMap<String, i64>,
    /// Device id -> its name, as it last said.
    pub names: BTreeMap<String, String>,
    /// Every device id this computer has had (a clash gives it a new one):
    /// a message under one of them is never another computer's.
    pub own: BTreeSet<String>,
}

/// Keep another computer's message: its slices from `from` on are replaced
/// by the message's. Returns whether anything changed. `tag`: the key for
/// project tags, to recognise this computer's own projects among hidden ones.
pub fn apply(stats: &mut Stats, history: &mut History, remote: &mut Remote, m: &Message, me: &str, tag_key: Option<&[u8; 32]>, now: DateTime<Utc>) -> bool {
    remote.own.insert(me.to_string());
    if remote.own.contains(&m.device) || !valid(m, now) || remote.revs.get(&m.device).is_some_and(|&r| r >= m.rev) {
        return false;
    }
    let Some(from) = DateTime::from_timestamp(m.from, 0) else { return false };
    // Hidden projects this computer works on itself: tag -> its own id
    // (not names it only learned from other computers).
    let mine: HashMap<String, String> = match tag_key {
        Some(k) if m.projects.iter().any(|(id, _)| id.starts_with('#')) => stats
            .slices
            .keys()
            .filter(|s| remote.own.contains(&s.computer) && !s.project.is_empty() && !s.project.starts_with('#') && s.project != UNATTRIBUTED)
            .map(|s| (tag(k, &s.project), s.project.clone()))
            .collect(),
        _ => HashMap::new(),
    };
    let project_ids: Vec<String> = m
        .projects
        .iter()
        .map(|(id, label)| {
            if let Some(own) = mine.get(id) {
                return own.clone();
            }
            if !id.is_empty() {
                let shown = if !label.is_empty() {
                    label.clone()
                } else if id.starts_with('#') {
                    format!("Project {}", &id[1..5]) // a checked tag: ASCII
                } else {
                    id.clone()
                };
                // A name this computer already has stays (its own, or one
                // given earlier).
                stats.projects.entry(id.clone()).or_insert(shown);
            }
            id.clone()
        })
        .collect();
    stats.slices.retain(|k, _| !(k.computer == m.device && !k.day && k.start >= from));
    for r in &m.rows {
        let Some(start) = DateTime::from_timestamp(r.0, 0) else { continue };
        let (provider, account) = &m.accounts[r.1];
        let key = SliceKey {
            start: super::slice_start(start),
            provider: provider.clone(),
            account: account.clone(),
            computer: m.device.clone(),
            project: project_ids[r.2].clone(),
            session: m.sessions[r.3].clone(),
            model: m.models[r.4].clone(),
            effort: m.efforts[r.5].clone(),
            day: false,
        };
        let t = r.9;
        // The cost is worked out here when this computer's price table has
        // the model (a slice is one model's tokens, so it's exact): an older
        // computer without that price can't undo it. Else, as sent.
        let tokens = Tokens { input: t[0], output: t[1], cache_write_5m: t[2], cache_write_1h: t[3], cache_read: t[4], reasoning: t[5] };
        let (cost, unpriced) = match super::prices::cost(&key.model, &tokens) {
            Some(c) => (c, 0),
            None => (r.7, r.8),
        };
        let v = SliceValue {
            replies: r.6,
            cost,
            unpriced,
            tokens,
            ..Default::default()
        };
        let e = stats.slices.entry(key).or_default();
        e.replies = e.replies.saturating_add(v.replies);
        e.cost += v.cost;
        e.unpriced = e.unpriced.saturating_add(v.unpriced);
        let (a, b) = (&mut e.tokens, &v.tokens);
        for (x, y) in [
            (&mut a.input, b.input),
            (&mut a.output, b.output),
            (&mut a.cache_write_5m, b.cache_write_5m),
            (&mut a.cache_write_1h, b.cache_write_1h),
            (&mut a.cache_read, b.cache_read),
            (&mut a.reasoning, b.reasoning),
        ] {
            *x = x.saturating_add(y);
        }
    }
    // Its readings, as that computer's: from `from` on, the message's
    // replace what it said before (a newer message can correct one).
    let mark = format!("@{}", m.device);
    history.observations.retain(|o| !(o.source.ends_with(&mark) && o.at >= from));
    let raised: std::collections::HashMap<usize, i64> = m.raised.iter().copied().collect();
    for (i, r) in m.readings.iter().enumerate() {
        let (Some(at), Some(resets)) = (DateTime::from_timestamp(r.0, 0), DateTime::from_timestamp(r.4, 0)) else { continue };
        // A raise inside this reading's own window, not after it.
        let raised_at = raised.get(&i).and_then(|t| DateTime::from_timestamp(*t, 0)).filter(|t| *t <= at && *t >= resets - Duration::days(7));
        let (provider, account) = &m.accounts[r.1];
        history.add(Observation {
            provider: provider.clone(),
            account: account.clone(),
            window: if r.2 == 0 { Window::Session } else { Window::Weekly },
            used_percent: r.3,
            resets_at: Some(resets),
            at,
            source: format!("{}@{}", r.5, m.device),
            session: String::new(),
            plan: Some(r.6.clone()).filter(|p| !p.is_empty()),
            raised_at,
        });
    }
    // Its sessions' titles: the message says them all for its sessions.
    for s in m.sessions.iter().filter(|s| !s.is_empty()) {
        stats.titles.remove(s);
    }
    for (i, t) in &m.titles {
        stats.set_title(&m.sessions[*i], t);
    }
    remote.revs.insert(m.device.clone(), m.rev);
    if m.name.trim().is_empty() {
        remote.names.remove(&m.device);
    } else {
        remote.names.insert(m.device.clone(), m.name.trim().to_string());
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stats::project::Project;
    use crate::stats::Event;

    fn t(s: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
    }

    fn reply(stats: &mut Stats, at: &str, account: &str, computer: &str, project: (&str, &str), session: &str, input: u64) {
        let e = Event {
            provider: "claude",
            at: t(at),
            key: format!("{at}{session}{input}"),
            session: session.into(),
            cwd: None,
            project: None,
            model: "claude-opus-5-5".into(),
            effort: None,
            tokens: Tokens { input, output: 10, ..Default::default() },
        };
        stats.add(&e, account, computer, &Project { id: project.0.into(), label: project.1.into() });
    }

    const K: [u8; 32] = [7; 32];

    fn shared(ids: &[&str]) -> BTreeSet<String> {
        ids.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn only_this_computers_recent_replies_of_shared_accounts_leave_it() {
        let now = t("2026-12-13T12:00:00Z");
        let mut s = Stats::default();
        reply(&mut s, "2026-12-13T10:05:00Z", "acc", "pc", ("example.com/someone/app", "app"), "s1", 1000);
        reply(&mut s, "2026-12-13T10:06:00Z", "acc", "pc", ("example.com/someone/app", "app"), "s1", 500); // same slice
        reply(&mut s, "2026-12-13T10:05:00Z", "private", "pc", ("example.com/someone/app", "app"), "s2", 9); // not shared
        reply(&mut s, "2026-12-13T10:05:00Z", "acc", "otherpc", ("example.com/someone/app", "app"), "s3", 9); // another computer's
        reply(&mut s, "2026-11-30T10:05:00Z", "acc", "pc", ("example.com/someone/app", "app"), "s4", 9); // too old
        s.slices.insert(
            SliceKey { start: t("2026-12-13T10:00:00Z"), provider: "claude".into(), account: "acc".into(), computer: String::new(), project: UNATTRIBUTED.into(), session: String::new(), model: String::new(), effort: String::new(), day: false },
            SliceValue { week_share: 3.0, ..Default::default() },
        );
        s.set_title("s1", "Secret plans for the app");
        let m = outgoing(&s, &History::default(), &Out { me: "pc", name: "Desk PC", shared: &shared(&["acc"]), tag_key: &K, hide: false, titles: false, now });
        assert_eq!(m.rows.len(), 1);
        assert_eq!(m.rows[0].6, 2); // two replies
        assert_eq!(m.rows[0].9[0], 1500);
        assert_eq!(m.projects, vec![("example.com/someone/app".to_string(), "app".to_string())]);
        assert_eq!(m.accounts, vec![("claude".to_string(), "acc".to_string())]);
        assert_eq!(m.from, t("2026-12-05T12:00:00Z").timestamp());
        let sent = serde_json::to_string(&m).unwrap();
        assert!(!sent.contains("Secret") && !sent.contains("\"s1\""), "with titles off, titles and session ids stay here: {sent}");
    }

    #[test]
    fn a_row_from_a_computer_without_that_price_gets_its_cost_worked_out_here() {
        let now = t("2026-12-14T12:00:00Z");
        let mut there = Stats::default();
        let e = Event {
            provider: "codex",
            at: t("2026-12-14T10:05:00Z"),
            key: "k".into(),
            session: "s1".into(),
            cwd: None,
            project: None,
            model: "gpt-6.2-sol".into(),
            effort: None,
            tokens: Tokens { input: 1_000_000, ..Default::default() },
        };
        there.add(&e, "acc", "laptop", &Project { id: "example.com/someone/app".into(), label: "app".into() });
        // As an older version sends it: no price for Codex models.
        there.slices.values_mut().for_each(|v| (v.cost, v.unpriced) = (0.0, 1));
        let m = outgoing(&there, &History::default(), &Out { me: "laptop", name: "", shared: &shared(&["acc"]), tag_key: &K, hide: false, titles: false, now });
        assert_eq!(m.rows.len(), 1);
        let mut here = Stats::default();
        assert!(apply(&mut here, &mut History::default(), &mut Remote::default(), &m, "pc", Some(&K), now));
        let v = here.slices.values().next().unwrap();
        assert_eq!((v.cost, v.unpriced), (2.0, 0));
    }

    #[test]
    fn shared_titles_travel_with_their_session_and_can_be_withdrawn() {
        let now = t("2026-12-14T12:00:00Z");
        let mut there = Stats::default();
        reply(&mut there, "2026-12-14T10:05:00Z", "acc", "laptop", ("example.com/someone/app", "app"), "s1", 1000);
        reply(&mut there, "2026-12-14T10:05:00Z", "acc", "laptop", ("example.com/someone/app", "app"), "s2", 1000);
        reply(&mut there, "2026-12-14T10:05:00Z", "acc", "laptop", ("example.com/someone/app", "app"), "s3", 1000);
        there.set_title("s1", "Fix the tray icon");
        there.set_title("s2", "Mail me at someone@example.com"); // never travels
        let out = |s: &Stats, titles: bool, at| outgoing(s, &History::default(), &Out { me: "laptop", name: "", shared: &shared(&["acc"]), tag_key: &K, hide: false, titles, now: at });
        let m = out(&there, true, now);
        let sent = serde_json::to_string(&m).unwrap();
        assert!(sent.contains("Fix the tray icon"), "{sent}");
        assert!(!sent.contains("someone@example.com") && !sent.contains("\"s1\""), "{sent}");
        assert_eq!(m.titles.len(), 1);

        let mut here = Stats::default();
        let (mut h, mut r) = (History::default(), Remote::default());
        assert!(apply(&mut here, &mut h, &mut r, &m, "pc", Some(&K), now));
        let s1 = session_hash("s1");
        assert_eq!(here.titles.get(&s1).map(String::as_str), Some("Fix the tray icon"));
        assert_eq!(here.titles.len(), 1);

        // Turned off there: the next message has no titles, and the one sent before goes.
        let later = now + Duration::minutes(5);
        let m2 = out(&there, false, later);
        assert!(m2.titles.is_empty());
        assert!(apply(&mut here, &mut h, &mut r, &m2, "pc", Some(&K), later));
        assert!(here.titles.is_empty());
    }

    #[test]
    fn a_title_for_a_session_not_in_the_message_gets_it_refused() {
        let now = t("2026-12-14T12:00:00Z");
        let mut there = Stats::default();
        reply(&mut there, "2026-12-14T10:05:00Z", "acc", "laptop", ("example.com/someone/app", "app"), "s1", 1000);
        let mut m = outgoing(&there, &History::default(), &Out { me: "laptop", name: "", shared: &shared(&["acc"]), tag_key: &K, hide: false, titles: true, now });
        m.titles = vec![(m.sessions.len(), "Out of range".into())];
        let mut here = Stats::default();
        assert!(!apply(&mut here, &mut History::default(), &mut Remote::default(), &m, "pc", Some(&K), now));
        m.titles = vec![(0, "Bad\u{7}title".into())];
        assert!(!apply(&mut here, &mut History::default(), &mut Remote::default(), &m, "pc", Some(&K), now));
        assert!(here.titles.is_empty() && here.slices.is_empty());
    }

    fn obs(h: &mut History, at: &str, account: &str, used: f64, source: &str) {
        h.add(Observation {
            provider: "claude".into(),
            account: account.into(),
            window: Window::Weekly,
            used_percent: used,
            resets_at: Some(t("2026-12-17T00:00:00Z")),
            at: t(at),
            source: source.into(),
            session: String::new(),
            plan: None,
            raised_at: None,
        });
    }

    #[test]
    fn a_raised_limit_travels_with_the_readings() {
        let now = t("2026-12-13T12:00:00Z");
        let pc = Stats::default();
        let mut pc_h = History::default();
        obs(&mut pc_h, "2026-12-13T10:00:00Z", "acc", 90.0, "statusline");
        obs(&mut pc_h, "2026-12-13T10:15:00Z", "acc", 20.0, "statusline");
        pc_h.observations[1].raised_at = Some(t("2026-12-13T10:15:00Z"));
        let m = outgoing(&pc, &pc_h, &Out { me: "pc", name: "", shared: &shared(&["acc"]), tag_key: &K, hide: false, titles: false, now });
        assert_eq!(m.raised, vec![(1, t("2026-12-13T10:15:00Z").timestamp())]);
        let mut mac = Stats::default();
        let mut mac_h = History::default();
        assert!(apply(&mut mac, &mut mac_h, &mut Remote::default(), &m, "mac", None, now));
        let got: Vec<(f64, Option<DateTime<Utc>>)> = mac_h.observations.iter().map(|o| (o.used_percent, o.raised_at)).collect();
        assert_eq!(got, vec![(90.0, None), (20.0, Some(t("2026-12-13T10:15:00Z")))]);
        // A raise after its own reading, or a message from an older
        // computer (no "raised"), adds none.
        let mut odd = m.clone();
        odd.raised = vec![(0, t("2026-12-13T11:00:00Z").timestamp())];
        odd.rev += 1;
        let mut h2 = History::default();
        apply(&mut Stats::default(), &mut h2, &mut Remote::default(), &odd, "mac", None, now);
        assert!(h2.observations.iter().all(|o| o.raised_at.is_none()));
        let old: Message = serde_json::from_str(&serde_json::to_string(&Message { raised: vec![], ..m.clone() }).unwrap()).unwrap();
        assert!(old.raised.is_empty());
    }

    #[test]
    fn this_computers_own_readings_travel_with_its_stats_so_the_others_see_no_gap() {
        let now = t("2026-12-13T12:00:00Z");
        // The PC: a reply at 10:05 and its own reading at 10:15.
        let mut pc = Stats::default();
        let mut pc_h = History::default();
        reply(&mut pc, "2026-12-13T10:05:00Z", "acc", "pc", ("example.com/someone/app", "app"), "s1", 1_000_000);
        obs(&mut pc_h, "2026-12-13T10:15:00Z", "acc", 5.0, "statusline");
        obs(&mut pc_h, "2026-12-13T10:16:00Z", "acc", 5.0, &format!("statusline{REMOTE}")); // the Mac's, live: not sent on
        obs(&mut pc_h, "2026-12-13T10:15:00Z", "private", 9.0, "statusline"); // not shared
        obs(&mut pc_h, "2026-12-13T10:15:00Z", "", 9.0, "codex-log"); // no account yet
        obs(&mut pc_h, "2026-11-30T10:15:00Z", "acc", 1.0, "statusline"); // too old
        let m = outgoing(&pc, &pc_h, &Out { me: "pc", name: "", shared: &shared(&["acc"]), tag_key: &K, hide: false, titles: false, now });
        assert_eq!(m.readings.len(), 1, "{:?}", m.readings);
        assert_eq!((m.readings[0].3, m.readings[0].5.as_str()), (5.0, "statusline"));
        // The Mac read 4% at 10:00 and 5% at 11:00: on its own, the rise is
        // across a gap; with the PC's 10:15 reading it is the PC's reply's.
        let mut mac = Stats::default();
        let mut mac_h = History::default();
        obs(&mut mac_h, "2026-12-13T10:00:00Z", "acc", 4.0, "statusline");
        obs(&mut mac_h, "2026-12-13T11:00:00Z", "acc", 5.0, "statusline");
        assert!(apply(&mut mac, &mut mac_h, &mut Remote::default(), &m, "mac", None, now));
        assert!(mac_h.observations.iter().any(|o| o.source == "statusline@pc" && o.used_percent == 5.0));
        crate::stats::shares::work_out(&mut mac, &mut mac_h, now);
        let share = |p: &str| mac.slices.iter().filter(|(k, _)| k.project == p).map(|(_, v)| v.week_share).sum::<f64>();
        assert_eq!(share("example.com/someone/app"), 1.0);
        // (the 4% before the first reading, days into the week, is from before readings)
        assert_eq!(share(UNATTRIBUTED), 4.0);
        // The Mac never sends the PC's reading on as its own.
        let back = outgoing(&mac, &mac_h, &Out { me: "mac", name: "", shared: &shared(&["acc"]), tag_key: &K, hide: false, titles: false, now });
        assert!(back.readings.iter().all(|r| r.5 == "statusline") && back.readings.len() == 2, "{:?}", back.readings);
        // After an upgrade: other computers' live readings that older
        // versions kept as "relay", and sample ones, are never sent.
        obs(&mut mac_h, "2026-12-13T10:30:00Z", "acc", 4.5, "relay");
        obs(&mut mac_h, "2026-12-13T10:31:00Z", "acc", 4.5, "demo");
        let back = outgoing(&mac, &mac_h, &Out { me: "mac", name: "", shared: &shared(&["acc"]), tag_key: &K, hide: false, titles: false, now });
        assert_eq!(back.readings.len(), 2, "{:?}", back.readings);
        // A reading this computer can't vouch for (over 100%) stays here,
        // and the rest still goes.
        obs(&mut mac_h, "2026-12-13T10:45:00Z", "acc", 150.0, "statusline");
        let back = outgoing(&mac, &mac_h, &Out { me: "mac", name: "", shared: &shared(&["acc"]), tag_key: &K, hide: false, titles: false, now });
        assert_eq!(back.readings.len(), 2);
        // A newer message from the PC corrects its readings: they replace
        // the earlier ones from its start on.
        let mut fixed = m.clone();
        fixed.rev += 1;
        fixed.readings[0].3 = 4.5;
        assert!(apply(&mut mac, &mut mac_h, &mut Remote::default(), &fixed, "mac", None, now));
        let pcs: Vec<f64> = mac_h.observations.iter().filter(|o| o.source.ends_with("@pc")).map(|o| o.used_percent).collect();
        assert_eq!(pcs, vec![4.5]);
        // A message with a reading out of bounds changes nothing.
        let mut bad = m.clone();
        bad.rev += 1;
        bad.rev += 1;
        bad.readings[0].3 = 101.0;
        let before = mac_h.clone();
        assert!(!apply(&mut mac, &mut mac_h, &mut Remote::default(), &bad, "mac", None, now));
        assert_eq!(mac_h, before);
    }

    #[test]
    fn another_computers_message_becomes_its_slices_and_replaces_its_last_one() {
        let now = t("2026-12-13T12:00:00Z");
        let mut there = Stats::default();
        reply(&mut there, "2026-12-13T10:05:00Z", "acc", "laptop", ("example.com/someone/app", "app"), "s1", 1000);
        reply(&mut there, "2026-12-12T09:00:00Z", "acc", "laptop", ("local/notes", "notes"), "s2", 200);
        let first = outgoing(&there, &History::default(), &Out { me: "laptop", name: "Laptop", shared: &shared(&["acc"]), tag_key: &K, hide: false, titles: false, now });

        let mut here = Stats::default();
        reply(&mut here, "2026-12-13T10:05:00Z", "acc", "pc", ("example.com/someone/app", "my app"), "x", 1);
        // A slice of the laptop from before this message's reach stays.
        reply(&mut here, "2026-11-20T10:00:00Z", "acc", "laptop", ("local/notes", "notes"), "old", 7);
        let mut remote = Remote::default();
        assert!(apply(&mut here, &mut History::default(), &mut remote, &first, "pc", None, now));
        let laptop: Vec<_> = here.slices.iter().filter(|(k, _)| k.computer == "laptop").collect();
        assert_eq!(laptop.len(), 3);
        assert_eq!(here.projects["example.com/someone/app"], "my app", "this computer's own name stays");
        assert_eq!(here.projects["local/notes"], "notes");
        assert_eq!(remote.names["laptop"], "Laptop");

        // The same message again, or an older one: nothing changes.
        assert!(!apply(&mut here, &mut History::default(), &mut remote, &first, "pc", None, now));
        // A newer one replaces the laptop's slices from its start on.
        let mut later = there.clone();
        later.slices.retain(|k, _| k.project != "local/notes");
        let second = outgoing(&later, &History::default(), &Out { me: "laptop", name: "Laptop", shared: &shared(&["acc"]), tag_key: &K, hide: false, titles: false, now: now + Duration::minutes(5) });
        assert!(apply(&mut here, &mut History::default(), &mut remote, &second, "pc", None, now));
        let laptop: Vec<_> = here.slices.keys().filter(|k| k.computer == "laptop").map(|k| k.session.clone()).collect();
        assert_eq!(laptop, vec!["old".to_string(), session_hash("s1")]);
        // Its own message never comes back in.
        let own = outgoing(&here, &History::default(), &Out { me: "pc", name: "", shared: &shared(&["acc"]), tag_key: &K, hide: false, titles: false, now: now + Duration::hours(1) });
        assert!(!apply(&mut here, &mut History::default(), &mut remote, &own, "pc", None, now));
    }

    #[test]
    fn hidden_names_travel_as_tags_and_come_back_where_the_project_is_known() {
        let now = t("2026-12-13T12:00:00Z");
        let key = tag_key("the-sync-key");
        let mut there = Stats::default();
        reply(&mut there, "2026-12-13T10:05:00Z", "acc", "laptop", ("example.com/someone/app", "app"), "s1", 1000);
        reply(&mut there, "2026-12-13T10:05:00Z", "acc", "laptop", ("example.com/someone/secret", "secret"), "s2", 1000);
        let m = outgoing(&there, &History::default(), &Out { me: "laptop", name: "", shared: &shared(&["acc"]), tag_key: &key, hide: true, titles: false, now });
        let sent = serde_json::to_string(&m).unwrap();
        assert!(!sent.contains("someone") && !sent.contains("secret"), "{sent}");
        assert!(m.projects.iter().all(|(id, label)| id.starts_with('#') && id.len() == 17 && label.is_empty()));

        let mut here = Stats::default();
        reply(&mut here, "2026-12-13T09:00:00Z", "acc", "pc", ("example.com/someone/app", "app"), "x", 1);
        let mut remote = Remote::default();
        assert!(apply(&mut here, &mut History::default(), &mut remote, &m, "pc", Some(&key), now));
        let projects: BTreeSet<String> = here.slices.keys().filter(|k| k.computer == "laptop").map(|k| k.project.clone()).collect();
        let unknown = tag(&key, "example.com/someone/secret");
        assert_eq!(projects, BTreeSet::from(["example.com/someone/app".to_string(), unknown.clone()]));
        assert_eq!(here.projects[&unknown], format!("Project {}", &unknown[1..5]));
        // Another sync group's key gives other tags.
        assert_ne!(tag(&tag_key("another-key"), "example.com/someone/app"), tag(&key, "example.com/someone/app"));
    }

    #[test]
    fn a_message_from_a_computer_without_a_name_reads_back() {
        let now = t("2026-12-13T12:00:00Z");
        let mut there = Stats::default();
        reply(&mut there, "2026-12-13T10:05:00Z", "acc", "laptop", ("local/app", "app"), "s1", 1000);
        let m = outgoing(&there, &History::default(), &Out { me: "laptop", name: "", shared: &shared(&["acc"]), tag_key: &K, hide: false, titles: false, now });
        let sent = serde_json::to_value(&m).unwrap();
        assert!(sent.get("name").is_none());
        assert_eq!(serde_json::from_value::<Message>(sent).unwrap(), m);
        // A message missing its version is no message (v 0 is refused).
        let mut here = Stats::default();
        let empty: Message = serde_json::from_str("{}").unwrap();
        assert!(!apply(&mut here, &mut History::default(), &mut Remote::default(), &empty, "pc", None, now));
    }

    #[test]
    fn a_bad_message_changes_nothing() {
        let now = t("2026-12-13T12:00:00Z");
        let mut there = Stats::default();
        reply(&mut there, "2026-12-13T10:05:00Z", "acc", "laptop", ("local/app", "app"), "s1", 1000);
        let good = outgoing(&there, &History::default(), &Out { me: "laptop", name: "", shared: &shared(&["acc"]), tag_key: &K, hide: false, titles: false, now });
        let mut bads = vec![];
        let mut b = good.clone();
        b.rows[0].2 = 9; // a project that isn't listed
        bads.push(b);
        let mut b = good.clone();
        b.rows[0].7 = f64::NAN;
        bads.push(b);
        let mut b = good.clone();
        b.rows[0].0 = good.from - 900; // before its own start
        bads.push(b);
        let mut b = good.clone();
        b.device = "../x".into();
        bads.push(b);
        let mut b = good.clone();
        b.projects[0].0 = UNATTRIBUTED.into();
        bads.push(b);
        let mut b = good.clone();
        b.projects[0] = ("#éé€€€€€€€€".into(), String::new()); // not a tag (and would have cut a character in half)
        bads.push(b);
        let mut b = good.clone();
        b.from += 60; // not on a quarter hour: rows would be added to a slice that stays
        bads.push(b);
        let mut b = good.clone();
        b.from = (now - Duration::days(40)).timestamp() / 900 * 900; // reaching into merged days
        bads.push(b);
        let mut b = good.clone();
        b.rev = (now + Duration::days(400)).timestamp_millis(); // would lock out every later message
        bads.push(b);
        let mut b = good.clone();
        b.rows[0].9[0] = u64::MAX;
        bads.push(b);
        let mut b = good.clone();
        b.rows[0].0 += 60;
        bads.push(b);
        let mut b = good.clone();
        b.name = "someone@example.com".into();
        bads.push(b);
        let mut b = good.clone();
        b.projects[0].1 = "notes of someone@example.com".into();
        bads.push(b);
        for b in bads {
            let mut here = Stats::default();
            let mut remote = Remote::default();
            assert!(!apply(&mut here, &mut History::default(), &mut remote, &b, "pc", None, now));
            assert!(here.slices.is_empty() && remote.revs.is_empty());
        }
    }

    #[test]
    fn e_mails_never_travel_in_project_names_and_odd_model_names_are_other() {
        let now = t("2026-12-13T12:00:00Z");
        let mut s = Stats::default();
        reply(&mut s, "2026-12-13T10:05:00Z", "acc", "pc", ("local/someone@example.com", "someone@example.com"), "s1", 10);
        reply(&mut s, "2026-12-13T10:05:00Z", "acc", "pc", ("local/app", "app"), "s2", 10);
        let mut keys: Vec<SliceKey> = s.slices.keys().cloned().collect();
        let mut odd = keys.pop().unwrap();
        let v = s.slices.remove(&odd).unwrap();
        odd.model = "model with spaces\u{7}".into();
        s.slices.insert(odd, v);
        let m = outgoing(&s, &History::default(), &Out { me: "pc", name: "", shared: &shared(&["acc"]), tag_key: &K, hide: false, titles: false, now });
        let sent = serde_json::to_string(&m).unwrap();
        assert!(!sent.contains("example.com"), "{sent}");
        assert!(m.projects.contains(&(tag(&K, "local/someone@example.com"), String::new())));
        assert!(m.projects.contains(&("local/app".to_string(), "app".to_string())));
        assert!(m.models.contains(&"other".to_string()));
        // and what is sent is accepted
        assert!(apply(&mut Stats::default(), &mut History::default(), &mut Remote::default(), &m, "laptop", None, now));
    }

    #[test]
    fn this_computers_old_id_is_never_another_computer() {
        let now = t("2026-12-13T12:00:00Z");
        let mut here = Stats::default();
        reply(&mut here, "2026-12-13T10:05:00Z", "acc", "old-id", ("local/app", "app"), "s1", 10);
        let mut remote = Remote::default();
        remote.own.insert("old-id".into()); // its id before a clash gave it a new one
        // Its own stats from before, still on the relay under the old id.
        let stale = outgoing(&here, &History::default(), &Out { me: "old-id", name: "", shared: &shared(&["acc"]), tag_key: &K, hide: false, titles: false, now });
        assert!(!apply(&mut here, &mut History::default(), &mut remote, &stale, "new-id", None, now));
        assert_eq!(here.slices.keys().next().unwrap().session, "s1", "its own slices stay as they were");
    }

    #[test]
    fn a_tag_is_named_only_from_this_computers_own_projects() {
        let now = t("2026-12-13T12:00:00Z");
        let key = tag_key("the-sync-key");
        // This computer learned a name from another computer (not hidden there)...
        let mut here = Stats::default();
        reply(&mut here, "2026-12-13T10:05:00Z", "acc", "laptop", ("example.com/someone/secret", "secret"), "s1", 10);
        // ...and a third one sends it hidden: it stays a tag.
        let mut third = Stats::default();
        reply(&mut third, "2026-12-13T10:05:00Z", "acc", "tablet", ("example.com/someone/secret", "secret"), "s1", 10);
        let m = outgoing(&third, &History::default(), &Out { me: "tablet", name: "", shared: &shared(&["acc"]), tag_key: &key, hide: true, titles: false, now });
        assert!(apply(&mut here, &mut History::default(), &mut Remote::default(), &m, "pc", Some(&key), now));
        assert!(here.slices.keys().any(|k| k.computer == "tablet" && k.project == tag(&key, "example.com/someone/secret")));
    }

    #[test]
    fn a_big_week_is_cut_to_fewer_days_to_fit() {
        let now = t("2026-12-13T12:00:00Z");
        let mut s = Stats::default();
        // Many sessions in every quarter hour for 8 days.
        let mut at = now - Duration::days(8);
        let mut n = 0;
        while at < now {
            for i in 0..8 {
                reply(&mut s, &at.to_rfc3339(), "acc", "pc", (&format!("local/project-{i}"), "p"), &format!("session-{n}-{i}"), 10);
            }
            at += Duration::minutes(15);
            n += 1;
        }
        let m = outgoing(&s, &History::default(), &Out { me: "pc", name: "", shared: &shared(&["acc"]), tag_key: &K, hide: false, titles: false, now });
        assert!(serde_json::to_vec(&m).unwrap().len() <= MAX_BYTES);
        assert!(m.from > (now - Duration::days(8)).timestamp(), "fewer days");
        assert!(!m.rows.is_empty());
    }
}
