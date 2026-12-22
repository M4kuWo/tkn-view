//! Reads the logs a little at a time: each file from where the last read
//! stopped, whole lines only (a line still being written waits), at most
//! `MAX_READ` per file per pass. A file that was replaced or rewritten is
//! read again from the start; every reply is counted once, so that and
//! copied logs (resumed sessions) are safe.
//!
//! Accounts: a Claude session's account comes from its `session-owner`
//! line, a Codex session's from the login that created it. A session not
//! matched yet is counted under "" and moved to its account once known.

use super::limits::{History, Observation, Window};
use super::project::Resolver;
use super::{claude_logs, codex_logs, Event, Stats};
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// Replies older than this are skipped: their "already counted" marks are
/// gone, so counting them could count them twice. About 13 months, so a
/// first run fills "12 months" from logs that are still there (Codex keeps
/// its sessions; Claude Code deletes them after 30 days unless set longer).
pub const KEEP_DAYS: i64 = 400;
/// Most bytes read from one file in one pass; the rest waits for the next.
pub const MAX_READ: u64 = 8 << 20;
/// A Codex login is matched to its id by a session that is this fresh
/// while that login is the one in use.
const LIVE: i64 = 15 * 60;

/// One Claude Code config folder and the login there now.
#[derive(Debug, Clone)]
pub struct ClaudeFolder {
    /// `<config folder>/projects`
    pub projects: PathBuf,
    /// The account's opaque id, if the folder has a login.
    pub account: Option<String>,
    /// Claude Code's id for that login (`oauthAccount.accountUuid`).
    pub account_uuid: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct Sources {
    pub claude: Vec<ClaudeFolder>,
    /// `<CODEX_HOME>/sessions`
    pub codex_sessions: Option<PathBuf>,
    /// The account of the Codex login in use now.
    pub codex_account: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct FileState {
    offset: u64,
    /// Fingerprints of the file's first bytes and of the bytes just before
    /// `offset`: if either changes, the file was replaced or rewritten.
    #[serde(default)]
    head: String,
    #[serde(default)]
    tail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    codex: Option<codex_logs::FileContext>,
}

/// Where each file was left, which replies were counted, and what each
/// session's account is. Saved with the totals (`StatsFile`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ScanState {
    files: BTreeMap<String, FileState>,
    /// `mark(reply key)` -> its time (unix seconds), for `KEEP_DAYS`.
    seen: BTreeMap<String, i64>,
    /// "provider:session" -> the login id it ran under (Claude's
    /// `accountUuid`, Codex's creator id).
    session_login: BTreeMap<String, String>,
    /// "provider:login id" -> the account's opaque id.
    login_account: BTreeMap<String, String>,
    /// What sessions did (`stats::About`) was read from the logs already
    /// read before the app kept it (once).
    #[serde(default)]
    about_read: bool,
    /// Lines that should have been readable and weren't: line mark ->
    /// (provider, time). For `stats::health`; forgotten after
    /// `health::UNREADABLE_DAYS`.
    #[serde(default)]
    pub unreadable: BTreeMap<String, (String, i64)>,
}

/// The "already counted" mark of a reply key: short, so 13 months of marks
/// stay small.
fn mark(key: &str) -> String {
    Sha256::digest(key.as_bytes()).iter().take(8).map(|b| format!("{b:02x}")).collect()
}

impl ScanState {
    fn forget_old(&mut self, now: DateTime<Utc>) {
        let horizon = (now - Duration::days(KEEP_DAYS)).timestamp();
        self.seen.retain(|_, t| *t >= horizon);
        let recent = (now - Duration::days(super::health::UNREADABLE_DAYS)).timestamp();
        self.unreadable.retain(|_, (_, t)| *t >= recent);
        // Marks saved before they were hashed (full keys hold a ':').
        if self.seen.keys().any(|k| k.contains(':')) {
            self.seen = std::mem::take(&mut self.seen)
                .into_iter()
                .map(|(k, t)| (if k.contains(':') { mark(&k) } else { k }, t))
                .collect();
        }
    }

    fn account_of(&self, provider: &str, session: &str) -> String {
        self.session_login
            .get(&format!("{provider}:{session}"))
            .and_then(|login| self.login_account.get(&format!("{provider}:{login}")))
            .cloned()
            .unwrap_or_default()
    }
}

/// `.jsonl` files under `root`, a few levels deep (sub-agents' logs sit in
/// a folder per session).
fn log_files(root: &Path, depth: u32, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(root) else { return };
    for e in entries.flatten() {
        let p = e.path();
        let Ok(t) = e.file_type() else { continue };
        if t.is_dir() && depth > 0 {
            log_files(&p, depth - 1, out);
        } else if t.is_file() && p.extension().is_some_and(|x| x == "jsonl") {
            out.push(p);
        }
    }
}

fn fingerprint(b: &[u8]) -> String {
    Sha256::digest(b).iter().take(8).map(|x| format!("{x:02x}")).collect()
}

fn read_range(f: &mut std::fs::File, start: u64, len: u64) -> Option<Vec<u8>> {
    f.seek(SeekFrom::Start(start)).ok()?;
    let mut buf = Vec::with_capacity(len as usize);
    f.take(len).read_to_end(&mut buf).ok()?;
    Some(buf)
}

const HEAD: u64 = 512;
const TAIL: u64 = 64;

/// The next whole lines of `file`, and the state to keep after them.
/// `restarted` says the file was read again from its start.
struct Chunk {
    text: String,
    restarted: bool,
    next: FileState,
}

fn next_chunk(file: &Path, old: &FileState) -> Option<Chunk> {
    let mut f = std::fs::File::open(file).ok()?;
    let len = f.metadata().ok()?.len();
    let unchanged = old.offset <= len
        && old.offset > 0
        && read_range(&mut f, 0, old.offset.min(HEAD)).map(|b| fingerprint(&b)).as_deref() == Some(old.head.as_str())
        && read_range(&mut f, old.offset.saturating_sub(TAIL), old.offset.min(TAIL)).map(|b| fingerprint(&b)).as_deref() == Some(old.tail.as_str());
    let start = if unchanged { old.offset } else { 0 };
    let restarted = start == 0 && old.offset > 0;
    if len == start {
        // Emptied: remember that, so the next content is read from the start.
        return restarted.then(|| Chunk { text: String::new(), restarted, next: FileState::default() });
    }
    let mut buf = read_range(&mut f, start, (len - start).min(MAX_READ))?;
    let end = buf.iter().rposition(|b| *b == b'\n').map(|i| i + 1).unwrap_or(0);
    buf.truncate(end);
    let offset = start + end as u64;
    let next = FileState {
        offset,
        head: read_range(&mut f, 0, offset.min(HEAD)).map(|b| fingerprint(&b)).unwrap_or_default(),
        tail: read_range(&mut f, offset.saturating_sub(TAIL), offset.min(TAIL)).map(|b| fingerprint(&b)).unwrap_or_default(),
        codex: None,
    };
    Some(Chunk { text: String::from_utf8_lossy(&buf).into_owned(), restarted, next })
}

pub struct Scanner<'a> {
    pub state: &'a mut ScanState,
    pub stats: &'a mut Stats,
    pub limits: &'a mut History,
    pub resolver: &'a mut Resolver,
    /// This computer's device id.
    pub computer: &'a str,
    pub now: DateTime<Utc>,
}

impl Scanner<'_> {
    /// Once: what each session did, from the parts of the Claude logs read
    /// before that was kept. Replies aren't counted again (only file,
    /// tool and branch lines are taken); only sessions the store still has.
    fn read_about_once(&mut self, src: &Sources) {
        if self.state.about_read {
            return;
        }
        self.state.about_read = true;
        let live: std::collections::HashSet<String> = self.stats.slices.keys().map(|k| k.session.clone()).collect();
        for folder in &src.claude {
            let mut files = vec![];
            log_files(&folder.projects, 3, &mut files);
            for f in files {
                let Some(done) = self.state.files.get(&f.to_string_lossy().to_string()).map(|s| s.offset) else { continue };
                let file_session = f.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
                if !live.contains(&file_session) {
                    continue;
                }
                let Ok(mut file) = std::fs::File::open(&f) else { continue };
                let Some(buf) = read_range(&mut file, 0, done.min(MAX_READ)) else { continue };
                for line in String::from_utf8_lossy(&buf).lines() {
                    for parsed in claude_logs::parse_line(line) {
                        match parsed {
                            claude_logs::Line::Files(paths) => self.stats.about.entry(file_session.clone()).or_default().add_files(&paths),
                            claude_logs::Line::Tools { session, tools } if live.contains(&session) => self.stats.about.entry(session).or_default().add_tools(&tools),
                            claude_logs::Line::Branch { session, branch } if live.contains(&session) && branch.len() <= 80 => {
                                self.stats.about.entry(session).or_default().branch = branch
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
    }

    /// One pass over every log. Returns how many new replies were counted.
    pub fn scan(&mut self, src: &Sources) -> usize {
        let mut counted = 0;
        self.state.forget_old(self.now);
        self.read_about_once(src);
        for folder in &src.claude {
            if let (Some(uuid), Some(acc)) = (&folder.account_uuid, &folder.account) {
                self.learn_login("claude", uuid, acc);
            }
        }
        for folder in &src.claude {
            let mut files = vec![];
            log_files(&folder.projects, 3, &mut files);
            files.sort();
            for f in files {
                let key = f.to_string_lossy().to_string();
                let old = self.state.files.get(&key).cloned().unwrap_or_default();
                let Some(chunk) = next_chunk(&f, &old) else { continue };
                // File-history lines carry no session id: the file is named after its session.
                let file_session = f.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
                for line in chunk.text.lines() {
                    for parsed in claude_logs::parse_line(line) {
                        match parsed {
                            claude_logs::Line::Reply(e) => counted += self.count(&e),
                            claude_logs::Line::Unreadable { at } => self.unreadable("claude", line, at),
                            claude_logs::Line::Title { session, title } => self.stats.set_title(&session, &title),
                            claude_logs::Line::Owner { session, account_uuid } => self.learn_session("claude", &session, &account_uuid),
                            claude_logs::Line::Files(paths) if !file_session.is_empty() => self.stats.about.entry(file_session.clone()).or_default().add_files(&paths),
                            claude_logs::Line::Files(_) => {}
                            claude_logs::Line::Tools { session, tools } => self.stats.about.entry(session).or_default().add_tools(&tools),
                            claude_logs::Line::Branch { session, branch } => {
                                if branch.len() <= 80 {
                                    self.stats.about.entry(session).or_default().branch = branch;
                                }
                            }
                        }
                    }
                }
                self.state.files.insert(key, chunk.next);
            }
        }
        if let Some(root) = &src.codex_sessions {
            let mut files = vec![];
            log_files(root, 4, &mut files);
            files.sort();
            for f in files {
                let key = f.to_string_lossy().to_string();
                let old = self.state.files.get(&key).cloned().unwrap_or_default();
                let Some(mut chunk) = next_chunk(&f, &old) else { continue };
                // Read from the start again: what the file said before is gone too.
                let mut ctx = if chunk.restarted { Default::default() } else { old.codex.unwrap_or_default() };
                for line in chunk.text.lines() {
                    for parsed in codex_logs::parse(line, &mut ctx) {
                        if let Some(creator) = &ctx.creator {
                            self.learn_session("codex", &ctx.session, creator);
                        }
                        match parsed {
                            codex_logs::Line::Reply(e) => {
                                // A session written to just now, while this login is in use,
                                // shows which login id is this account.
                                // An account has one id: once matched, another live id isn't.
                                // And a login id, once matched, keeps its account: a reply
                                // written just before switching logins isn't the new login's.
                                // replies could move to a shared one and be sent to other computers.
                                if let (Some(acc), Some(creator)) = (&src.codex_account, &ctx.creator) {
                                    let taken = self.state.login_account.iter().any(|(k, a)| a == acc && k.starts_with("codex:") && k[6..] != **creator);
                                    let matched = self.state.login_account.contains_key(&format!("codex:{creator}"));
                                    if !taken && !matched && (self.now - e.at).num_seconds().abs() <= LIVE {
                                        self.learn_login("codex", creator, acc);
                                    }
                                }
                                counted += self.count(&e);
                            }
                            codex_logs::Line::Unreadable { at } => self.unreadable("codex", line, at),
                            codex_logs::Line::Limits(l) => {
                                let account = self.state.account_of("codex", &ctx.session);
                                for (window, w) in [(Window::Session, l.session), (Window::Weekly, l.weekly)] {
                                    let Some(w) = w else { continue };
                                    self.limits.add(Observation {
                                        provider: "codex".into(),
                                        account: account.clone(),
                                        window,
                                        used_percent: w.used_percent,
                                        resets_at: w.resets_at,
                                        at: l.at,
                                        source: "codex-log".into(),
                                        session: ctx.session.clone(),
                                        plan: l.plan.clone(),
                                        raised_at: None,
                                    });
                                }
                            }
                        }
                    }
                }
                chunk.next.codex = Some(ctx);
                self.state.files.insert(key, chunk.next);
            }
        }
        // Files that are gone: forget where they were left.
        self.state.files.retain(|k, _| Path::new(k).exists());
        // (Old readings are dropped by the engine, after their windows are worked out.)
        counted
    }

    /// A session's login is known: remember it, and if that login's account
    /// is known too, move the session's unmatched replies and readings there.
    fn learn_session(&mut self, provider: &str, session: &str, login: &str) {
        if session.is_empty() || login.is_empty() {
            return;
        }
        let key = format!("{provider}:{session}");
        if self.state.session_login.get(&key).map(String::as_str) == Some(login) {
            return;
        }
        self.state.session_login.insert(key, login.to_string());
        let account = self.state.account_of(provider, session);
        if !account.is_empty() {
            self.stats.assign_session(provider, session, &account);
            self.limits.assign_session(provider, session, &account);
        }
    }

    /// A login's account is known: move every session of that login.
    fn learn_login(&mut self, provider: &str, login: &str, account: &str) {
        let key = format!("{provider}:{login}");
        if self.state.login_account.get(&key).map(String::as_str) == Some(account) {
            return;
        }
        self.state.login_account.insert(key, account.to_string());
        let prefix = format!("{provider}:");
        let sessions: Vec<String> = self
            .state
            .session_login
            .iter()
            .filter(|(s, l)| s.starts_with(&prefix) && *l == login)
            .map(|(s, _)| s[prefix.len()..].to_string())
            .collect();
        for s in sessions {
            self.stats.assign_session(provider, &s, account);
            self.limits.assign_session(provider, &s, account);
        }
    }

    /// A line that should have been readable and wasn't: kept once (a file
    /// read again doesn't add it twice), at most `health::UNREADABLE_MAX`.
    fn unreadable(&mut self, provider: &str, line: &str, at: Option<DateTime<Utc>>) {
        let at = at.unwrap_or(self.now);
        if at < self.now - Duration::days(super::health::UNREADABLE_DAYS) || self.state.unreadable.len() >= super::health::UNREADABLE_MAX {
            return;
        }
        self.state.unreadable.entry(mark(line)).or_insert_with(|| (provider.to_string(), at.timestamp()));
    }

    fn count(&mut self, e: &Event) -> usize {
        let m = mark(&e.key);
        if e.at < self.now - Duration::days(KEEP_DAYS) || self.state.seen.contains_key(&m) {
            return 0;
        }
        self.state.seen.insert(m, e.at.timestamp());
        let project = e.project.clone().unwrap_or_else(|| self.resolver.project(e.cwd.as_deref()));
        let account = self.state.account_of(e.provider, &e.session);
        self.stats.add(e, &account, self.computer, &project);
        1
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("tknview-scan-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn reply_in(session: &str, id: &str, at: &str) -> String {
        format!(
            r#"{{"type":"assistant","timestamp":"{at}","sessionId":"{session}","cwd":"/nowhere/sample-app","effort":"high","requestId":"r-{id}","message":{{"id":"{id}","model":"claude-opus-5-5","usage":{{"input_tokens":100,"output_tokens":10}}}}}}"#
        ) + "\n"
    }

    fn reply(id: &str, at: &str) -> String {
        reply_in("s-1", id, at)
    }

    fn owner(session: &str, uuid: &str) -> String {
        format!(r#"{{"type":"session-owner","sessionId":"{session}","accountUuid":"{uuid}"}}"#) + "\n"
    }

    fn now() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-12-13T12:00:00Z").unwrap().with_timezone(&Utc)
    }

    #[derive(Default)]
    struct World {
        state: ScanState,
        stats: Stats,
        limits: History,
    }

    impl World {
        fn run(&mut self, src: &Sources) -> usize {
            self.run_at(src, now())
        }
        fn run_at(&mut self, src: &Sources, at: DateTime<Utc>) -> usize {
            let mut resolver = Resolver::default();
            Scanner { state: &mut self.state, stats: &mut self.stats, limits: &mut self.limits, resolver: &mut resolver, computer: "pc", now: at }.scan(src)
        }
        fn replies(&self) -> u64 {
            self.stats.slices.values().map(|v| v.replies).sum()
        }
        fn by_account(&self) -> BTreeMap<String, u64> {
            let mut by = BTreeMap::new();
            for (k, v) in &self.stats.slices {
                *by.entry(k.account.clone()).or_default() += v.replies;
            }
            by
        }
    }

    fn folder(projects: &Path) -> ClaudeFolder {
        ClaudeFolder { projects: projects.to_path_buf(), account: Some("acc-a".into()), account_uuid: Some("uuid-a".into()) }
    }

    fn claude_src(d: &Path) -> Sources {
        Sources { claude: vec![folder(&d.join("projects"))], ..Default::default() }
    }

    fn append(file: &Path, text: &str) {
        std::fs::OpenOptions::new().append(true).open(file).unwrap().write_all(text.as_bytes()).unwrap();
    }

    #[test]
    fn an_unreadable_reply_is_kept_once_for_the_heads_up_and_forgotten_after_a_week() {
        let d = tmp("unreadable");
        let proj = d.join("projects/sample");
        std::fs::create_dir_all(&proj).unwrap();
        let file = proj.join("s-1.jsonl");
        let broken = reply("m2", "2026-12-13T10:01:00Z").replace("\"usage\"", "\"tokens\"");
        std::fs::write(&file, reply("m1", "2026-12-13T10:00:00Z") + &broken).unwrap();
        let mut w = World::default();
        assert_eq!(w.run(&claude_src(&d)), 1);
        assert_eq!(w.state.unreadable.len(), 1);
        // Rewritten: read again from the start, still one.
        std::fs::write(&file, reply("m1", "2026-12-13T10:00:00Z") + &broken + &reply("m3", "2026-12-13T10:02:00Z")).unwrap();
        w.run(&claude_src(&d));
        assert_eq!(w.state.unreadable.values().cloned().collect::<Vec<_>>(), vec![("claude".to_string(), DateTime::parse_from_rfc3339("2026-12-13T10:01:00Z").unwrap().timestamp())]);
        w.run_at(&claude_src(&d), now() + Duration::days(8));
        assert!(w.state.unreadable.is_empty());
    }

    #[test]
    fn a_growing_file_is_read_once_and_a_half_written_line_waits() {
        let d = tmp("grow");
        let proj = d.join("projects/sample");
        std::fs::create_dir_all(&proj).unwrap();
        let file = proj.join("s-1.jsonl");
        std::fs::write(&file, owner("s-1", "uuid-a") + &reply("m1", "2026-12-13T10:00:00Z")).unwrap();
        let mut w = World::default();
        assert_eq!(w.run(&claude_src(&d)), 1);
        assert_eq!(w.run(&claude_src(&d)), 0); // nothing new

        let line = reply("m2", "2026-12-13T10:05:00Z");
        let (a, b) = line.split_at(40);
        append(&file, a);
        assert_eq!(w.run(&claude_src(&d)), 0); // half a line
        append(&file, b);
        assert_eq!(w.run(&claude_src(&d)), 1);
        assert_eq!(w.replies(), 2);
        let k = w.stats.slices.keys().next().unwrap();
        assert_eq!((k.account.as_str(), k.computer.as_str()), ("acc-a", "pc"));
        assert_eq!(w.stats.projects[&k.project], "sample-app");
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn replaced_or_rewritten_files_are_read_again_and_count_each_reply_once() {
        let d = tmp("replace");
        let proj = d.join("projects/sample");
        std::fs::create_dir_all(&proj).unwrap();
        let file = proj.join("s-1.jsonl");
        let mut w = World::default();
        std::fs::write(&file, reply("m1", "2026-12-13T10:00:00Z") + &reply("m1", "2026-12-13T10:00:00Z") + &reply("m2", "2026-12-13T10:01:00Z")).unwrap();
        assert_eq!(w.run(&claude_src(&d)), 2);
        // replaced by a file of the same size with one new reply
        let same_size = reply("m1", "2026-12-13T10:00:00Z") + &reply("m3", "2026-12-13T10:00:00Z") + &reply("m2", "2026-12-13T10:01:00Z");
        assert_eq!(same_size.len(), std::fs::metadata(&file).unwrap().len() as usize);
        std::fs::write(&file, &same_size).unwrap();
        assert_eq!(w.run(&claude_src(&d)), 1);
        // emptied, then grown back past where it was
        std::fs::write(&file, "").unwrap();
        assert_eq!(w.run(&claude_src(&d)), 0);
        std::fs::write(&file, reply("m4", "2026-12-13T10:02:00Z").repeat(4)).unwrap();
        assert_eq!(w.run(&claude_src(&d)), 1);
        // a resumed session copies the history into a new file
        std::fs::write(proj.join("s-2.jsonl"), same_size).unwrap();
        assert_eq!(w.run(&claude_src(&d)), 0);
        assert_eq!(w.replies(), 4);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn what_a_session_did_is_taken_from_logs_read_before_once_without_counting_again() {
        let d = tmp("about");
        let proj = d.join("projects/sample");
        std::fs::create_dir_all(&proj).unwrap();
        let file = proj.join("s-1.jsonl");
        let snap = r#"{"type":"file-history-snapshot","messageId":"x","snapshot":{"trackedFileBackups":{"src/app.rs":{}}}}"#.to_string() + "\n";
        std::fs::write(&file, owner("s-1", "uuid-a") + &reply("m1", "2026-12-13T10:00:00Z") + &snap).unwrap();
        let mut w = World::default();
        w.state.about_read = true; // as an older app left it: lines read, nothing kept about them
        assert_eq!(w.run(&claude_src(&d)), 1);
        w.stats.about.clear();
        w.state.about_read = false; // this version starts
        assert_eq!(w.run(&claude_src(&d)), 0, "no reply counted twice");
        assert_eq!(w.replies(), 1);
        assert_eq!(w.stats.title_of("s-1").as_deref(), Some("Edited app.rs"));
        w.stats.about.clear();
        w.run(&claude_src(&d));
        assert!(w.stats.about.is_empty(), "only once");
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_big_file_is_read_over_several_passes() {
        let d = tmp("big");
        let proj = d.join("projects/sample");
        std::fs::create_dir_all(&proj).unwrap();
        let line_len = reply("m00000000", "2026-12-13T10:00:00Z").len() as u64;
        let n = MAX_READ / line_len + 10;
        let text: String = (0..n).map(|i| reply(&format!("m{i:08}"), "2026-12-13T10:00:00Z")).collect();
        std::fs::write(proj.join("s-1.jsonl"), text).unwrap();
        let mut w = World::default();
        let first = w.run(&claude_src(&d));
        assert!(first > 0 && (first as u64) < n);
        assert_eq!(first + w.run(&claude_src(&d)), n as usize);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn claude_sessions_go_to_their_owner_and_wait_when_it_is_unknown() {
        let d = tmp("owners");
        let proj = d.join("projects/sample");
        std::fs::create_dir_all(&proj).unwrap();
        let lines = owner("s-a", "uuid-a")
            + &reply_in("s-a", "m1", "2026-12-13T10:00:00Z")
            + &reply_in("s-b", "m2", "2026-12-13T10:01:00Z") // owner line comes later
            + &owner("s-b", "uuid-b")
            + &reply_in("s-c", "m3", "2026-12-13T10:02:00Z") // no owner line at all
            + &owner("s-d", "uuid-z")
            + &reply_in("s-d", "m4", "2026-12-13T10:03:00Z"); // a login no folder has now
        std::fs::write(proj.join("s.jsonl"), lines).unwrap();
        let mut w = World::default();
        w.run(&claude_src(&d));
        // the current login is never assumed: s-c and s-d wait
        assert_eq!(w.by_account(), BTreeMap::from([("".into(), 3), ("acc-a".into(), 1)]));
        // uuid-b's folder turns up (a second config folder)
        let mut src = claude_src(&d);
        src.claude.push(ClaudeFolder { projects: d.join("elsewhere"), account: Some("acc-b".into()), account_uuid: Some("uuid-b".into()) });
        w.run(&src);
        assert_eq!(w.by_account(), BTreeMap::from([("".into(), 2), ("acc-a".into(), 1), ("acc-b".into(), 1)]));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn replies_older_than_the_counted_marks_are_skipped_and_marks_expire() {
        let d = tmp("old");
        let proj = d.join("projects/sample");
        std::fs::create_dir_all(&proj).unwrap();
        std::fs::write(
            proj.join("s-1.jsonl"),
            reply("old", "2025-10-01T10:00:00Z") + &reply("months", "2026-03-01T10:00:00Z") + &reply("new", "2026-12-13T10:00:00Z"),
        )
        .unwrap();
        let mut w = World::default();
        assert_eq!(w.run(&claude_src(&d)), 2); // 9 months back is counted; 14 isn't
        w.state.seen.insert(mark("claude:ancient"), (now() - Duration::days(KEEP_DAYS + 1)).timestamp());
        w.state.seen.insert("claude:unhashed".into(), now().timestamp()); // saved by an older version
        w.run(&claude_src(&d));
        assert!(!w.state.seen.contains_key(&mark("claude:ancient")));
        assert!(w.state.seen.contains_key(&mark("claude:new")));
        assert!(w.state.seen.contains_key(&mark("claude:unhashed")));
        assert!(w.state.seen.keys().all(|k| k.len() == 16 && !k.contains(':')));
        let _ = std::fs::remove_dir_all(d);
    }

    fn codex_file(d: &Path, creator: &str, at: &str, totals: &[u64], with_records: bool) -> PathBuf {
        let day = d.join("sessions/2026/12/13");
        std::fs::create_dir_all(&day).unwrap();
        let file = day.join(format!("rollout-{creator}.jsonl"));
        let meta = format!(r#"{{"timestamp":"{at}","type":"session_meta","payload":{{"id":"th-{creator}","cwd":"/nowhere","creator_account_id":"{creator}","git":{{"repository_url":"git@example.com:someone/sample-app.git"}}}}}}"#);
        let turn = format!(r#"{{"timestamp":"{at}","type":"turn_context","payload":{{"model":"gpt-sample","effort":"high"}}}}"#);
        let mut text = format!("{meta}\n{turn}\n");
        for t in totals {
            if with_records {
                text += &format!(r#"{{"timestamp":"{at}","type":"token_usage_record","payload":{{"usage":{{"input_tokens":10,"output_tokens":5}},"thread_token_usage":{{"total_tokens":{t}}}}}}}"#);
                text += "\n";
            }
            text += &format!(r#"{{"timestamp":"{at}","type":"event_msg","payload":{{"type":"token_count","info":{{"last_token_usage":{{"input_tokens":10,"output_tokens":5}},"total_token_usage":{{"total_tokens":{t}}}}},"rate_limits":{{"primary":{{"used_percent":3.0,"window_minutes":300}}}}}}}}"#);
            text += "\n";
        }
        std::fs::write(&file, text).unwrap();
        file
    }

    #[test]
    fn codex_counts_each_response_once_with_or_without_usage_records() {
        let d = tmp("codex");
        codex_file(&d, "cx-new", "2026-12-13T11:55:00Z", &[15, 30], true);
        codex_file(&d, "cx-old", "2026-12-13T11:55:00Z", &[15, 30, 45], false);
        let src = Sources { codex_sessions: Some(d.join("sessions")), codex_account: Some("acc-c".into()), ..Default::default() };
        let mut w = World::default();
        assert_eq!(w.run(&src), 5);
        assert_eq!(w.run(&src), 0);
        for k in w.stats.slices.keys() {
            assert_eq!((k.project.as_str(), k.model.as_str()), ("example.com/someone/sample-app", "gpt-sample"));
        }
        // one reading per file: readings at the same moment of the same account are one reading
        assert_eq!(w.limits.observations.len(), 2);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_codex_login_is_matched_by_a_live_session_and_older_ones_follow() {
        let d = tmp("codex-login");
        // an old session of the same login, and one of a login no longer in use
        codex_file(&d, "cx-a", "2026-12-01T09:00:00Z", &[15], true);
        codex_file(&d, "cx-old", "2026-12-02T09:00:00Z", &[15], true);
        let src = Sources { codex_sessions: Some(d.join("sessions")), codex_account: Some("acc-c".into()), ..Default::default() };
        let mut w = World::default();
        w.run(&src);
        assert_eq!(w.by_account(), BTreeMap::from([("".into(), 2)])); // nothing live: no guess
        assert!(w.limits.observations.iter().all(|o| o.account.is_empty()));
        // the user works in Codex now: a fresh session of cx-a
        let day = d.join("sessions/2026/12/13");
        std::fs::rename(day.join("rollout-cx-a.jsonl"), day.join("old-cx-a.jsonl")).unwrap();
        codex_file(&d, "cx-a", "2026-12-13T11:58:00Z", &[100], true);
        w.run(&src);
        assert_eq!(w.by_account(), BTreeMap::from([("".into(), 1), ("acc-c".into(), 2)]));
        assert_eq!(w.limits.observations.iter().filter(|o| o.account == "acc-c").count(), 2);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn switching_codex_logins_never_moves_a_matched_logins_replies() {
        let d = tmp("codex-switch");
        codex_file(&d, "cx-a", "2026-12-13T11:50:00Z", &[100], true);
        let private = Sources { codex_sessions: Some(d.join("sessions")), codex_account: Some("acc-private".into()), ..Default::default() };
        let mut w = World::default();
        w.run(&private);
        assert_eq!(w.by_account(), BTreeMap::from([("acc-private".into(), 1)]));
        // A last reply of that login, read only after the user switched to
        // another (shared) Codex account whose own login hasn't written yet.
        let day = d.join("sessions/2026/12/13");
        std::fs::rename(day.join("rollout-cx-a.jsonl"), day.join("first-cx-a.jsonl")).unwrap();
        codex_file(&d, "cx-a", "2026-12-13T11:58:00Z", &[200], true);
        let shared = Sources { codex_account: Some("acc-shared".into()), ..private };
        w.run(&shared);
        assert_eq!(w.by_account(), BTreeMap::from([("acc-private".into(), 2)]));
        let _ = std::fs::remove_dir_all(d);
    }
}
