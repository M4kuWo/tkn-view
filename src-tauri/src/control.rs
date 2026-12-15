//! Pause / resume, and the two apps (TKN View and TKN View Dev) side by side.
//!
//! - Paused (`Config::paused`, kept across restarts): no provider checks
//!   and no sync. What Claude Code saves on this computer still shows.
//! - `tknview pause | resume | status` (a terminal, a script, a test): acts
//!   on the running app within a second, through a request file it
//!   watches, or on its settings when it isn't running.
//! - `tknview update`: the running app checks for a newer version now and,
//!   if there is one, installs it and restarts (`update::from_cli`).
//! - Never both at once (`take_turn`), with TKN View first: TKN View holds
//!   a lock while it checks (running and not paused), and TKN View Dev only
//!   reaches the providers or the sync while that lock is free, holding a
//!   lock of its own meanwhile. Each takes its own lock first, then looks
//!   at the other's, so whatever the timing at most one goes ahead: TKN
//!   View, resumed or started while the dev app is mid-check, waits for
//!   that check to end; from then on the dev app waits.

use crate::config::Config;
use crate::flavor;
use std::fs::{File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Written by the command line, read and removed by the running app.
pub const REQUEST: &str = "control-request";
/// The app's answer to a request that has one (`update`), written before
/// it removes the request.
pub const ANSWER: &str = "control-answer";
/// Held for as long as the app runs (one copy per settings folder).
pub const RUNNING: &str = "running.lock";
/// Held by TKN View (not Dev) while it checks.
const MAIN_ACTIVE: &str = "main-app-active.lock";
/// Held by TKN View Dev during a check.
const DEV_CHECKING: &str = "dev-app-checking.lock";

const USAGE: &str = "usage: tknview pause | resume | status | update";

fn open(path: &Path) -> std::io::Result<File> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    OpenOptions::new().read(true).write(true).create(true).truncate(false).open(path)
}

/// Lock `path` for as long as the returned file lives; None if another
/// process (or another handle) holds it. The system releases it when the
/// process ends, however it ends.
pub fn hold(path: &Path) -> Option<File> {
    let f = open(path).ok()?;
    f.try_lock().ok()?;
    Some(f)
}

/// Does someone hold `path`'s lock?
pub fn held(path: &Path) -> bool {
    let Ok(f) = OpenOptions::new().read(true).write(true).open(path) else { return false };
    match f.try_lock_shared() {
        Ok(()) => {
            let _ = f.unlock();
            false
        }
        Err(TryLockError::WouldBlock) => true,
        Err(TryLockError::Error(_)) => false,
    }
}

/// Shared by both apps (test runs: inside their throwaway folder).
pub fn main_active_path() -> PathBuf {
    crate::hooks::home().join(".tknview").join(MAIN_ACTIVE)
}

fn dev_checking_path() -> PathBuf {
    crate::hooks::home().join(".tknview").join(DEV_CHECKING)
}

/// May this app reach the providers and the sync now? `Some(guard)`: yes,
/// until the guard is dropped. `main_held`: TKN View holds its lock (it
/// never checks without it).
pub async fn take_turn(main_held: bool) -> Option<Option<File>> {
    take_turn_at(main_held, &main_active_path(), &dev_checking_path(), Duration::from_secs(30)).await
}

async fn take_turn_at(main_held: bool, main: &Path, dev: &Path, wait: Duration) -> Option<Option<File>> {
    if flavor::DEV {
        let guard = hold(dev)?;
        if held(main) {
            return None; // TKN View checks: the dev app waits
        }
        return Some(Some(guard));
    }
    if !main_held {
        return None;
    }
    // A check the dev app started before this one took its lock: let it end.
    let start = Instant::now();
    while held(dev) {
        if start.elapsed() > wait {
            return None;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    Some(None)
}

/// Why this app isn't checking right now (shown in the panel); None = it is.
pub fn pause_reason(paused: bool, demo: bool) -> Option<String> {
    pause_reason_at(paused, demo, &main_active_path())
}

fn pause_reason_at(paused: bool, demo: bool, main_lock: &Path) -> Option<String> {
    if paused {
        return Some("Paused".into());
    }
    if flavor::DEV && !demo && held(main_lock) {
        return Some("TKN View is running: pause it to test here".into());
    }
    None
}

/// The settings folder, as the app finds it (test runs: TKN_CONFIG_DIR).
fn config_dir() -> Result<PathBuf, String> {
    if std::env::var_os("TKN_CONFIG_DIR").is_some_and(|v| !v.is_empty()) {
        return crate::config::test_dir().ok_or_else(|| "TKN_CONFIG_DIR must be a folder inside the temp folder, with TKN_DEMO=1".into());
    }
    dirs::config_dir().map(|d| d.join(flavor::IDENTIFIER)).ok_or_else(|| "no settings folder on this system".into())
}

fn paused_in(dir: &Path) -> bool {
    std::fs::read_to_string(Config::path(dir.to_path_buf()))
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .and_then(|v| v["paused"].as_bool())
        .unwrap_or(false)
}

/// What `tknview status` prints.
fn status(dir: &Path) -> String {
    let running = held(&dir.join(RUNNING));
    let paused = paused_in(dir);
    let state = match (running, paused) {
        (true, true) => "running, paused".to_string(),
        (true, false) => match pause_reason(false, false) {
            Some(why) => format!("running, not checking ({why})"),
            None => "running, checking".to_string(),
        },
        (false, true) => "not running (starts paused)".to_string(),
        (false, false) => "not running".to_string(),
    };
    format!("{}: {state}", flavor::NAME)
}

/// Pause or resume: through the running app, else in its settings.
pub fn set(dir: &Path, pause: bool, wait: Duration) -> Result<String, String> {
    let word = if pause { "paused" } else { "resumed" };
    if held(&dir.join(RUNNING)) {
        let req = dir.join(REQUEST);
        std::fs::write(&req, if pause { "pause" } else { "resume" }).map_err(|e| e.to_string())?;
        let start = Instant::now();
        while req.exists() {
            if start.elapsed() > wait {
                let _ = std::fs::remove_file(&req);
                return Err(format!("{} didn't answer within {} s", flavor::NAME, wait.as_secs()));
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        if paused_in(dir) != pause {
            return Err(format!("{} couldn't save it", flavor::NAME));
        }
        if let Some(why) = pause_reason(pause, false).filter(|_| !pause) {
            return Ok(format!("{}: {word}, but not checking: {why}", flavor::NAME));
        }
        return Ok(format!("{}: {word}", flavor::NAME));
    }
    let mut cfg = Config::load_or_create(dir.to_path_buf());
    cfg.paused = pause;
    cfg.save(dir.to_path_buf())?;
    Ok(format!("{}: {word} (not running; it starts that way)", flavor::NAME))
}

/// Ask the running app to update itself now; its answer says what it did.
pub fn update(dir: &Path, wait: Duration) -> Result<String, String> {
    if !held(&dir.join(RUNNING)) {
        return Err(format!("{} isn't running: start it, then try again", flavor::NAME));
    }
    let answer = dir.join(ANSWER);
    let _ = std::fs::remove_file(&answer);
    let req = dir.join(REQUEST);
    std::fs::write(&req, "update").map_err(|e| e.to_string())?;
    let start = Instant::now();
    while req.exists() {
        if start.elapsed() > wait {
            let _ = std::fs::remove_file(&req);
            return Err(format!("{} didn't answer within {} s", flavor::NAME, wait.as_secs()));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let text = std::fs::read_to_string(&answer).map_err(|_| format!("{} gave no answer", flavor::NAME))?;
    let _ = std::fs::remove_file(&answer);
    Ok(format!("{}: {}", flavor::NAME, text.trim()))
}

/// `tknview pause | resume | status | update`; None when started otherwise.
pub fn run_from_args() -> Option<i32> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cmd = args.first()?.clone();
    if !matches!(cmd.as_str(), "pause" | "resume" | "status" | "update") {
        return None;
    }
    if args.len() != 1 {
        eprintln!("{USAGE}");
        return Some(2);
    }
    let result = config_dir().and_then(|dir| match cmd.as_str() {
        "status" => Ok(status(&dir)),
        // The answer comes after the check and the download.
        "update" => update(&dir, Duration::from_secs(300)),
        c => set(&dir, c == "pause", Duration::from_secs(10)),
    });
    Some(match result {
        Ok(text) => {
            println!("{text}");
            0
        }
        Err(e) => {
            eprintln!("{e}");
            1
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("tknview-control-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn a_held_lock_is_seen_and_released_when_dropped() {
        let p = tmp("lock").join("x.lock");
        assert!(!held(&p), "no file: nobody holds it");
        let f = hold(&p).expect("free");
        assert!(held(&p));
        assert!(hold(&p).is_none(), "a second holder is refused");
        drop(f);
        assert!(!held(&p));
        assert!(hold(&p).is_some());
    }

    #[test]
    fn pause_without_the_app_running_is_saved_in_its_settings() {
        let d = tmp("offline");
        assert_eq!(set(&d, true, Duration::from_secs(1)).unwrap(), format!("{}: paused (not running; it starts that way)", flavor::NAME));
        assert!(Config::load_or_create(d.clone()).paused);
        assert!(status(&d).ends_with("not running (starts paused)"));
        set(&d, false, Duration::from_secs(1)).unwrap();
        assert!(!Config::load_or_create(d.clone()).paused);
    }

    #[test]
    fn pause_with_the_app_running_goes_through_it() {
        let d = tmp("online");
        let _running = hold(&d.join(RUNNING)).unwrap();
        // Nobody answers: the request is taken back and it says so.
        let e = set(&d, true, Duration::from_millis(300)).unwrap_err();
        assert!(e.contains("didn't answer"), "{e}");
        assert!(!d.join(REQUEST).exists());
        // A stand-in for the app: takes the request and saves it.
        let dir = d.clone();
        let app = std::thread::spawn(move || {
            let req = dir.join(REQUEST);
            for _ in 0..100 {
                if let Ok(what) = std::fs::read_to_string(&req) {
                    let mut cfg = Config::load_or_create(dir.clone());
                    cfg.paused = what == "pause";
                    cfg.save(dir.clone()).unwrap();
                    std::fs::remove_file(&req).unwrap();
                    return;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        });
        assert_eq!(set(&d, true, Duration::from_secs(5)).unwrap(), format!("{}: paused", flavor::NAME));
        app.join().unwrap();
        assert_eq!(status(&d), format!("{}: running, paused", flavor::NAME));
    }

    #[test]
    fn update_asks_the_running_app_and_prints_its_answer() {
        let d = tmp("update");
        let e = update(&d, Duration::from_millis(300)).unwrap_err();
        assert!(e.contains("isn't running"), "{e}");
        let _running = hold(&d.join(RUNNING)).unwrap();
        let e = update(&d, Duration::from_millis(300)).unwrap_err();
        assert!(e.contains("didn't answer") && !d.join(REQUEST).exists(), "{e}");
        // A stand-in for the app: answers, then takes the request away.
        let dir = d.clone();
        let app = std::thread::spawn(move || {
            let req = dir.join(REQUEST);
            for _ in 0..100 {
                if std::fs::read_to_string(&req).is_ok_and(|w| w == "update") {
                    std::fs::write(dir.join(ANSWER), "up to date (version 0.1.0)").unwrap();
                    std::fs::remove_file(&req).unwrap();
                    return;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        });
        assert_eq!(update(&d, Duration::from_secs(5)).unwrap(), format!("{}: up to date (version 0.1.0)", flavor::NAME));
        app.join().unwrap();
        assert!(!d.join(ANSWER).exists(), "read once, then removed");
    }

    #[test]
    fn the_dev_app_waits_while_tkn_view_checks_and_tkn_view_never_does() {
        let lock = tmp("guard").join("main-app-active.lock");
        assert_eq!(pause_reason_at(false, false, &lock), None, "TKN View isn't running");
        let main = hold(&lock).unwrap();
        let expect = flavor::DEV.then(|| "TKN View is running: pause it to test here".to_string());
        assert_eq!(pause_reason_at(false, false, &lock), expect);
        assert_eq!(pause_reason_at(false, true, &lock), None, "sample data makes no calls");
        drop(main); // TKN View paused or quit
        assert_eq!(pause_reason_at(false, false, &lock), None);
    }

    #[test]
    fn never_both_at_once_and_tkn_view_goes_first() {
        let d = tmp("turns");
        let (main, dev) = (d.join("main.lock"), d.join("dev.lock"));
        let turn = |main_held| tauri::async_runtime::block_on(take_turn_at(main_held, &main, &dev, Duration::from_millis(500)));
        if flavor::DEV {
            // TKN View isn't checking: the dev app goes, holding its lock meanwhile.
            let g = turn(false).expect("free").expect("a guard");
            assert!(held(&dev));
            drop(g);
            assert!(!held(&dev));
            // TKN View checks: the dev app doesn't.
            let tkn_view = hold(&main).unwrap();
            assert!(turn(false).is_none());
            assert!(!held(&dev), "it let go of its own lock again");
            drop(tkn_view);
            assert!(turn(false).is_some());
        } else {
            // TKN View checks only while holding its lock.
            assert!(turn(false).is_none());
            assert_eq!(turn(true).map(|g| g.is_none()), Some(true));
            // The dev app is mid-check: TKN View waits for it, and gives up this round if it doesn't end.
            let dev_check = hold(&dev).unwrap();
            let t = Instant::now();
            assert!(turn(true).is_none());
            assert!(t.elapsed() >= Duration::from_millis(500));
            let releaser = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(200));
                drop(dev_check);
            });
            assert!(turn(true).is_some(), "goes once the dev app's check ended");
            releaser.join().unwrap();
        }
    }

    #[test]
    fn the_reason_says_paused_first() {
        assert_eq!(pause_reason(true, false).as_deref(), Some("Paused"));
        assert_eq!(pause_reason(false, true), None, "sample data: nothing to wait for");
    }
}
