//! Stats in the running app: the store on disk, a scan of the logs every
//! so often, and the queries of the Stats window. Scans work on a copy, so
//! the window never waits for a long first scan.

use super::limits::{Observation, ResetSeen};
use super::project::Resolver;
use super::scan::{ClaudeFolder, Scanner, Sources};
use super::view::{self, Query};
use super::StatsFile;
use chrono::{DateTime, Utc};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

pub struct Engine {
    path: PathBuf,
    file: Mutex<StatsFile>,
    scanning: Mutex<()>,
    /// When the last scan finished; None before the first one.
    pub scanned_at: Mutex<Option<DateTime<Utc>>>,
    /// Something went wrong reading or saving the store (shown in the window).
    pub problem: Mutex<Option<String>>,
    /// Readings recorded since the running scan took its copy (added to it
    /// before it replaces the store, so none is lost).
    pending: Mutex<Vec<Observation>>,
    /// The same for the other computers' stats messages.
    pending_remote: Mutex<Vec<Incoming>>,
    /// The same for model titles: (session, title if one came, when tried).
    pending_names: Mutex<Vec<(String, Option<String>, DateTime<Utc>)>>,
    /// The same for counts of free resets.
    pending_resets: Mutex<Vec<ResetSeen>>,
    /// Whether the store may be saved over the file (`Gate`).
    gate: Mutex<Gate>,
    /// `problem` changed during a scan: the window should ask again.
    pub problem_changed: AtomicBool,
}

/// What keeps the store from being saved over the file. Two separate
/// reasons: a copy made later never lifts the first.
#[derive(Default)]
struct Gate {
    /// The file couldn't be read, or couldn't be moved aside: never
    /// written over.
    unread: bool,
    /// The copy from before this version loaded the file, still to be made:
    /// the bytes it loaded and the version that saved them. Tried again
    /// before each save.
    owed: Option<(Vec<u8>, String)>,
}

/// Starts the problem shown while the copy from before an update is owed.
const NO_BACKUP: &str = "Couldn't keep a copy of the stats from before this update";
/// Starts the problem shown when a save failed (gone with the next save).
const SAVE_FAILED: &str = "Couldn't save the stats";

fn no_backup(error: &str) -> String {
    format!("{NO_BACKUP} ({error}); stats aren't saved until it can be (a full disk?).")
}

fn named(stats: &mut super::Stats, n: &(String, Option<String>, DateTime<Utc>)) {
    stats.model_tried.insert(n.0.clone(), n.2);
    if let Some(t) = &n.1 {
        stats.set_model_title(&n.0, t);
    }
}

/// Another computer's stats message, with what's needed to apply it.
#[derive(Clone)]
pub struct Incoming {
    pub message: super::sync::Message,
    /// Recognises this computer's own projects among hidden names.
    pub tag_key: Option<[u8; 32]>,
}

impl Engine {
    pub fn open(path: PathBuf) -> Engine {
        let bytes = match std::fs::read(&path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Engine::with(path, StatsFile::default(), None, Gate::default()),
            Err(e) => {
                let problem = format!("The stats file couldn't be read ({e}); stats aren't saved until it can be.");
                return Engine::with(path, StatsFile::default(), Some(problem), Gate { unread: true, owed: None });
            }
        };
        // First, before it's loaded or converted (even in memory): a copy
        // of these bytes if another version saved them (an update can work
        // the numbers out anew, or convert the file). Then loaded from the
        // same bytes.
        let from = super::backup::saved_by(&bytes);
        let failed = match &from {
            Some(v) => match super::backup::before_loading(&path, &bytes, v) {
                super::backup::Backup::Failed(e) => Some(e),
                _ => None,
            },
            None => None, // not JSON: set aside whole below
        };
        match StatsFile::parse(&bytes) {
            Ok(file) => {
                let mut gate = Gate::default();
                let mut problem = None;
                if let Some(e) = failed {
                    problem = Some(no_backup(&e));
                    gate.owed = Some((bytes, from.unwrap_or_default()));
                }
                Engine::with(path, file, problem, gate)
            }
            // Not a file this version can use: moved aside whole (that keeps
            // its bytes as they are, copy or not), and the logs are read
            // again.
            Err(error) => match super::set_aside(&path) {
                Some(p) => {
                    let problem = format!("The stats file couldn't be read ({error}); it was kept as {} and the logs are read again.", p.display());
                    Engine::with(path, StatsFile::default(), Some(problem), Gate::default())
                }
                None => {
                    let problem = format!("The stats file couldn't be read ({error}); stats aren't saved until it can be.");
                    Engine::with(path, StatsFile::default(), Some(problem), Gate { unread: true, owed: None })
                }
            },
        }
    }

    fn with(path: PathBuf, file: StatsFile, problem: Option<String>, gate: Gate) -> Engine {
        Engine {
            path,
            file: Mutex::new(file),
            scanning: Mutex::new(()),
            scanned_at: Mutex::new(None),
            problem: Mutex::new(problem),
            pending: Mutex::new(vec![]),
            pending_remote: Mutex::new(vec![]),
            pending_names: Mutex::new(vec![]),
            pending_resets: Mutex::new(vec![]),
            gate: Mutex::new(gate),
            problem_changed: AtomicBool::new(false),
        }
    }

    /// A store filled with sample numbers (sample-data mode: no real log is
    /// read, and the real file is neither read nor copied).
    pub fn sample(path: PathBuf, me: &str, now: DateTime<Utc>) -> Engine {
        let e = Engine::with(path, super::demo::sample(me, now), None, Gate { unread: true, owed: None });
        *e.scanned_at.lock().unwrap() = Some(now);
        e
    }

    fn set_problem(&self, to: Option<String>) {
        let mut p = self.problem.lock().unwrap();
        if *p != to {
            *p = to;
            self.problem_changed.store(true, Ordering::Relaxed);
        }
    }

    /// Take the problem away if it's one that starts so (it's over).
    fn clear_problem(&self, starting: &str) {
        let over = self.problem.lock().unwrap().as_deref().is_some_and(|p| p.starts_with(starting));
        if over {
            self.set_problem(None);
        }
    }

    /// Whether the store may be saved over the file now: never if the file
    /// couldn't be read; once the copy owed from before this update is made
    /// (tried again here: space freed?).
    fn may_save(&self) -> bool {
        let mut gate = self.gate.lock().unwrap();
        if gate.unread {
            return false;
        }
        let Some((bytes, from)) = &gate.owed else { return true };
        match super::backup::before_loading(&self.path, bytes, from) {
            super::backup::Backup::Failed(e) => {
                self.set_problem(Some(no_backup(&e)));
                false
            }
            _ => {
                gate.owed = None;
                self.clear_problem(NO_BACKUP);
                true
            }
        }
    }

    /// Read what's new in the logs and save. Returns how many replies were new.
    /// Blocking: run it off the async runtime.
    pub fn scan(&self, src: &Sources, me: &str, now: DateTime<Utc>, save: bool) -> usize {
        let Ok(_one) = self.scanning.try_lock() else { return 0 };
        let mut work = {
            let file = self.file.lock().unwrap();
            // Already in the store being copied.
            self.pending.lock().unwrap().clear();
            self.pending_remote.lock().unwrap().clear();
            self.pending_names.lock().unwrap().clear();
            self.pending_resets.lock().unwrap().clear();
            file.clone()
        };
        let mut resolver = Resolver::default();
        let StatsFile { stats, scan, limits, .. } = &mut work;
        let counted = Scanner { state: scan, stats, limits, resolver: &mut resolver, computer: me, now }.scan(src);
        work.remote.own.insert(me.to_string());
        for o in self.pending.lock().unwrap().drain(..) {
            work.limits.add(o);
        }
        for i in self.pending_remote.lock().unwrap().drain(..) {
            super::sync::apply(&mut work.stats, &mut work.limits, &mut work.remote, &i.message, me, i.tag_key.as_ref(), now);
        }
        for n in self.pending_names.lock().unwrap().drain(..) {
            named(&mut work.stats, &n);
        }
        for r in self.pending_resets.lock().unwrap().drain(..) {
            work.limits.note_free_resets(r);
        }
        super::shares::work_out(&mut work.stats, &mut work.limits, now);
        // Merging into days and dropping detailed readings wait for a pass that
        // found nothing new: while a first read is still catching up, a
        // window's replies and readings can come in over several passes.
        if counted == 0 {
            work.stats.compact(now, &work.limits);
            work.limits.prune(now);
        }
        // Saved only if the store loaded cleanly: a damaged file that couldn't
        // be set aside is never written over, nor one not yet copied.
        if save && self.may_save() {
            match work.save(&self.path) {
                Ok(()) => self.clear_problem(SAVE_FAILED),
                Err(e) => self.set_problem(Some(format!("{SAVE_FAILED}: {e}"))),
            }
        }
        {
            // Readings that came in while saving.
            let mut file = self.file.lock().unwrap();
            for o in self.pending.lock().unwrap().drain(..) {
                work.limits.add(o);
            }
            for i in self.pending_remote.lock().unwrap().drain(..) {
                super::sync::apply(&mut work.stats, &mut work.limits, &mut work.remote, &i.message, me, i.tag_key.as_ref(), now);
            }
            for n in self.pending_names.lock().unwrap().drain(..) {
                named(&mut work.stats, &n);
            }
            for r in self.pending_resets.lock().unwrap().drain(..) {
                work.limits.note_free_resets(r);
            }
            *file = work;
        }
        *self.scanned_at.lock().unwrap() = Some(now);
        counted
    }

    /// Keep limit readings (from the cards' sources) for the share of the
    /// limit. Saved with the next scan.
    pub fn record(&self, readings: Vec<Observation>) {
        let mut file = self.file.lock().unwrap();
        let mut pending = self.pending.lock().unwrap();
        for o in readings {
            file.limits.add(o.clone());
            pending.push(o);
        }
    }

    /// Keep what the cards say about each account's free resets (to see
    /// when one was used).
    pub fn record_resets(&self, seen: Vec<ResetSeen>) {
        let mut file = self.file.lock().unwrap();
        let mut pending = self.pending_resets.lock().unwrap();
        for r in seen {
            file.limits.note_free_resets(r.clone());
            pending.push(r);
        }
    }

    /// Keep the other computers' stats messages (shown at once; their
    /// shares of the limit are worked out with the next scan, and saved
    /// then). Returns whether any was new.
    pub fn receive(&self, messages: Vec<Incoming>, me: &str, now: DateTime<Utc>) -> bool {
        let mut file = self.file.lock().unwrap();
        let mut pending = self.pending_remote.lock().unwrap();
        let mut any = false;
        for i in messages {
            let f = &mut *file;
            if super::sync::apply(&mut f.stats, &mut f.limits, &mut f.remote, &i.message, me, i.tag_key.as_ref(), now) {
                any = true;
                pending.push(i);
            }
        }
        any
    }

    /// This computer's stats message for the others.
    pub fn outgoing(&self, o: &super::sync::Out) -> super::sync::Message {
        {
        let f = self.file.lock().unwrap();
        super::sync::outgoing(&f.stats, &f.limits, o)
    }
    }

    /// Sessions to name with a model (`namer::candidates`).
    pub fn to_name(&self, me: &str, now: DateTime<Utc>) -> Vec<super::namer::Candidate> {
        super::namer::candidates(&self.file.lock().unwrap().stats, me, now)
    }

    /// A session was sent for a model title (`title`: what came back, if
    /// any). Shown at once, saved with the next scan.
    pub fn named(&self, session: &str, title: Option<String>, at: DateTime<Utc>) {
        let n = (session.to_string(), title, at);
        let mut file = self.file.lock().unwrap();
        named(&mut file.stats, &n);
        self.pending_names.lock().unwrap().push(n);
    }

    /// The names the other computers gave themselves.
    pub fn computer_names(&self) -> std::collections::BTreeMap<String, String> {
        self.file.lock().unwrap().remote.names.clone()
    }

    pub fn view(&self, q: &Query) -> view::View {
        let f = self.file.lock().unwrap();
        view::build(&f.stats, &f.limits, q)
    }

    /// What this account's use says about showing its extra-usage money
    /// another way: (weekly points per dollar, tokens per dollar).
    pub fn estimates(&self, provider: &str, account: &str, now: DateTime<Utc>) -> (Option<f64>, Option<f64>) {
        let f = self.file.lock().unwrap();
        (
            super::shares::week_points_per_dollar(&f.stats, &f.limits, provider, account, now),
            super::shares::tokens_per_dollar(&f.stats, provider, account, now),
        )
    }

    /// A report of some accounts over some dates (`report`).
    pub fn report(&self, req: &super::report::Request, accounts: &[super::report::Account], ctx: &super::report::Context, sample: bool) -> super::report::Report {
        let f = self.file.lock().unwrap();
        super::report::build(&f.stats, &f.limits, req, accounts, ctx, sample)
    }

    /// What the export screen offers for these accounts and dates.
    pub fn outline(&self, accounts: &[super::report::Account], ctx: &super::report::Context) -> super::report::Outline {
        let f = self.file.lock().unwrap();
        super::report::outline(&f.stats, &f.limits, accounts, ctx)
    }

    /// Heads-ups that a provider change may be spoiling the numbers (`health`).
    pub fn notices(&self, provider: &str, account: &str, me: &str, now: DateTime<Utc>) -> Vec<String> {
        let f = self.file.lock().unwrap();
        super::health::notices(&f.stats, &f.limits, &f.scan, provider, account, me, now)
    }
}

/// Where the logs are: each Claude Code config folder (the default one and
/// the extra ones in settings) with the login there now, and Codex's folder.
pub fn sources(home: &Path, claude_dirs: &[PathBuf], codex_home: &Path, codex_account: Option<String>) -> Sources {
    let mut claude = vec![];
    for dir in claude_dirs {
        let state = crate::hooks::claude_state_file(home, dir, false);
        let login = crate::providers::claude_cache::login(&state);
        claude.push(ClaudeFolder {
            projects: dir.join("projects"),
            account: login.as_ref().map(|(email, _)| crate::providers::account_id("claude", email)),
            account_uuid: login.map(|(_, uuid)| uuid),
        });
    }
    Sources { claude, codex_sessions: Some(codex_home.join("sessions")), codex_account }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_scan_saves_and_a_new_engine_reads_it_back() {
        let d = std::env::temp_dir().join(format!("tknview-engine-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let home = d.join("home");
        let claude = home.join(".claude");
        std::fs::create_dir_all(claude.join("projects/p")).unwrap();
        std::fs::write(home.join(".claude.json"), r#"{"oauthAccount":{"emailAddress":"someone@example.com","accountUuid":"uuid-1"}}"#).unwrap();
        let now = DateTime::parse_from_rfc3339("2026-12-13T12:00:00Z").unwrap().with_timezone(&Utc);
        std::fs::write(
            claude.join("projects/p/s.jsonl"),
            concat!(
                r#"{"type":"session-owner","sessionId":"s1","accountUuid":"uuid-1"}"#, "\n",
                r#"{"type":"assistant","timestamp":"2026-12-13T11:00:00Z","sessionId":"s1","cwd":"/nowhere/app","message":{"id":"m1","model":"claude-opus-5-5","usage":{"input_tokens":5,"output_tokens":1}}}"#, "\n"
            ),
        )
        .unwrap();
        let src = sources(&home, &[claude.clone()], &home.join(".codex"), None);
        assert_eq!(src.claude[0].account.as_deref(), Some(crate::providers::account_id("claude", "someone@example.com").as_str()));
        let path = d.join("cfg/stats.json");
        let e = Engine::open(path.clone());
        assert_eq!(e.scan(&src, "pc", now, true), 1);
        let again = Engine::open(path.clone());
        assert_eq!(again.file.lock().unwrap().stats.slices.len(), 1);
        assert_eq!(again.scan(&src, "pc", now, true), 0); // read positions were saved too

        // A recorded limit reading is in the view at once and saved with the next scan.
        again.record(vec![Observation {
            provider: "claude".into(),
            account: "acc".into(),
            window: super::super::limits::Window::Session,
            used_percent: 12.0,
            resets_at: None,
            at: now,
            source: "statusline".into(),
            session: String::new(),
            plan: None,
            raised_at: None,
        }]);
        assert_eq!(again.file.lock().unwrap().limits.observations.len(), 1);
        again.scan(&src, "pc", now, true);
        assert_eq!(Engine::open(path.clone()).file.lock().unwrap().limits.observations.len(), 1);

        std::fs::write(&path, "garbage").unwrap();
        let damaged = Engine::open(path.clone());
        assert!(damaged.problem.lock().unwrap().as_deref().unwrap().contains("was kept as"));
        let _ = std::fs::remove_dir_all(d);
    }

    fn quiet(d: &Path) -> (Sources, DateTime<Utc>) {
        let home = d.join("home");
        std::fs::create_dir_all(&home).unwrap();
        (sources(&home, &[], &home.join(".codex"), None), DateTime::parse_from_rfc3339("2026-12-13T12:00:00Z").unwrap().with_timezone(&Utc))
    }

    fn folder(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("tknview-engine-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("cfg")).unwrap();
        d
    }

    fn copies(d: &Path) -> Vec<PathBuf> {
        let mut v: Vec<PathBuf> = std::fs::read_dir(d.join("cfg").join(super::super::backup::DIR))
            .map(|r| r.flatten().map(|e| e.path()).collect())
            .unwrap_or_default();
        v.sort();
        v
    }

    #[test]
    fn a_file_from_another_version_is_copied_before_anything_is_saved_over_it() {
        let d = folder("backup");
        let (src, now) = quiet(&d);
        let path = d.join("cfg/stats.json");
        // As a version before 0.1.7 saved it (it didn't say which).
        let old = r#"{"version":2,"prices":0,"stats":{"slices":[]},"scan":{},"limits":{}}"#;
        std::fs::write(&path, old).unwrap();
        let blocker = d.join("cfg").join(super::super::backup::DIR);

        // The copy can't be made (something in the way, like a full disk):
        // the app says so and saves nothing over the file.
        std::fs::write(&blocker, "in the way").unwrap();
        let e = Engine::open(path.clone());
        assert!(e.problem.lock().unwrap().as_deref().unwrap().starts_with(NO_BACKUP));
        e.scan(&src, "pc", now, true);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), old);

        // Room again: the next pass makes the copy, of the bytes it loaded,
        // then saves, and the window is told the problem is over.
        std::fs::remove_file(&blocker).unwrap();
        e.problem_changed.store(false, Ordering::Relaxed);
        e.scan(&src, "pc", now, true);
        assert_eq!(*e.problem.lock().unwrap(), None);
        assert!(e.problem_changed.load(Ordering::Relaxed));
        let made = copies(&d);
        assert_eq!(made.len(), 1);
        assert_eq!(std::fs::read_to_string(&made[0]).unwrap(), old);
        let saved: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(saved["app"], super::super::backup::APP);

        // Opened again by the same version: no second copy.
        let again = Engine::open(path.clone());
        again.scan(&src, "pc", now, true);
        assert_eq!((copies(&d).len(), again.problem.lock().unwrap().clone()), (1, None));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_file_that_cant_be_read_or_used_is_never_saved_over() {
        let d = folder("unread");
        let (src, now) = quiet(&d);
        // Can't be read at all (here: a folder where the file goes).
        let path = d.join("cfg/stats.json");
        std::fs::create_dir_all(path.join("inside")).unwrap();
        let e = Engine::open(path.clone());
        assert!(e.problem.lock().unwrap().as_deref().unwrap().contains("aren't saved"));
        e.scan(&src, "pc", now, true);
        assert!(path.join("inside").is_dir());
        assert!(copies(&d).is_empty());
        std::fs::remove_dir_all(&path).unwrap();

        // A newer version's file this one can't use: moved aside whole, its
        // bytes as they were, and a fresh store started.
        let newer = r#"{"version":3,"app":"9.9.9","stats":{"slices":[]}}"#;
        std::fs::write(&path, newer).unwrap();
        let e = Engine::open(path.clone());
        let problem = e.problem.lock().unwrap().clone().unwrap();
        assert!(problem.contains("was kept as"), "{problem}");
        let aside: Vec<PathBuf> = std::fs::read_dir(d.join("cfg")).unwrap().flatten().map(|x| x.path()).filter(|p| p.to_string_lossy().contains("damaged")).collect();
        assert_eq!(aside.len(), 1);
        assert_eq!(std::fs::read_to_string(&aside[0]).unwrap(), newer);
        let made = copies(&d); // and, being JSON from another version, copied first
        assert_eq!((made.len(), std::fs::read_to_string(&made[0]).unwrap()), (1, newer.to_string()));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_failed_save_is_reported_until_a_save_works() {
        let d = folder("savefail");
        let (src, now) = quiet(&d);
        let path = d.join("cfg/stats.json");
        // The save writes `stats.tmp` first: a folder there makes it fail.
        std::fs::create_dir_all(d.join("cfg/stats.tmp/x")).unwrap();
        let e = Engine::open(path.clone());
        e.scan(&src, "pc", now, true);
        assert!(e.problem.lock().unwrap().as_deref().unwrap().starts_with(SAVE_FAILED));
        std::fs::remove_dir_all(d.join("cfg/stats.tmp")).unwrap();
        e.scan(&src, "pc", now, true);
        assert_eq!(*e.problem.lock().unwrap(), None);
        assert!(path.exists());
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn sample_data_never_reads_copies_or_saves_the_real_file() {
        let d = folder("sample");
        let (src, now) = quiet(&d);
        let path = d.join("cfg/stats.json");
        std::fs::write(&path, "{ damaged, from 0.0.1").unwrap();
        let e = Engine::sample(path.clone(), "pc", now);
        e.scan(&src, "pc", now, true);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{ damaged, from 0.0.1");
        let left: Vec<String> = std::fs::read_dir(d.join("cfg")).unwrap().flatten().map(|x| x.file_name().to_string_lossy().to_string()).collect();
        assert_eq!(left, vec!["stats.json".to_string()]);
        let _ = std::fs::remove_dir_all(d);
    }
}
