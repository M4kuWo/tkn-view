//! Stats in the running app: the store on disk, a scan of the logs every
//! so often, and the queries of the Stats window. Scans work on a copy, so
//! the window never waits for a long first scan.

use super::limits::Observation;
use super::project::Resolver;
use super::scan::{ClaudeFolder, Scanner, Sources};
use super::view::{self, Query};
use super::{Loaded, StatsFile};
use chrono::{DateTime, Utc};
use std::path::{Path, PathBuf};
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
        let (file, problem) = match StatsFile::load(&path) {
            Loaded::Ok(f) => (f, None),
            Loaded::Missing => (StatsFile::default(), None),
            Loaded::Damaged { moved_to, error } => (
                StatsFile::default(),
                Some(match moved_to {
                    Some(p) => format!("The stats file couldn't be read ({error}); it was kept as {} and the logs are read again.", p.display()),
                    None => format!("The stats file couldn't be read ({error}); stats aren't saved until it can be."),
                }),
            ),
        };
        Engine {
            path,
            file: Mutex::new(file),
            scanning: Mutex::new(()),
            scanned_at: Mutex::new(None),
            problem: Mutex::new(problem),
            pending: Mutex::new(vec![]),
            pending_remote: Mutex::new(vec![]),
            pending_names: Mutex::new(vec![]),
        }
    }

    /// A store filled with sample numbers (sample-data mode: no real log is read).
    pub fn sample(path: PathBuf, me: &str, now: DateTime<Utc>) -> Engine {
        let e = Engine::open(path);
        *e.file.lock().unwrap() = super::demo::sample(me, now);
        *e.scanned_at.lock().unwrap() = Some(now);
        e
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
        super::shares::work_out(&mut work.stats, &mut work.limits, now);
        // Merging into days and dropping detailed readings wait for a pass that
        // found nothing new: while a first read is still catching up, a
        // window's replies and readings can come in over several passes.
        if counted == 0 {
            work.stats.compact(now);
            work.limits.prune(now);
        }
        // Saved only if the store loaded cleanly: a damaged file that couldn't
        // be set aside is never written over.
        let cant_save = self.problem.lock().unwrap().as_deref().is_some_and(|p| p.contains("aren't saved"));
        if save && !cant_save {
            if let Err(e) = work.save(&self.path) {
                *self.problem.lock().unwrap() = Some(format!("Couldn't save the stats: {e}"));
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
}
