//! Updates: the app looks for a newer version on the public releases page
//! (`plugins.updater.endpoints` in tauri.conf.json), shows it in the panel
//! and in Settings, and installs it when the user clicks. The update file is
//! signed: the app installs it only if the signature matches the public key
//! built into it (`plugins.updater.pubkey`).
//!
//! Off in TKN View Dev (its config has no address: build it from the code),
//! with sample data and in test runs. A test run can show a pretend update
//! with `TKN_TEST_UPDATE=<version>` (never downloads anything).

use serde::Serialize;
use serde_json::json;
use std::cmp::Ordering;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_updater::UpdaterExt;

/// First automatic check, a while after starting (not while the app is
/// still busy reading everything), then every few hours.
pub const FIRST_CHECK: Duration = Duration::from_secs(60);
pub const EVERY: Duration = Duration::from_secs(6 * 3600);

pub const CURRENT: &str = env!("CARGO_PKG_VERSION");

/// What Settings and the panel show (the "update" event carries it).
#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct UpdateView {
    /// This app's version.
    pub current: String,
    /// This copy updates itself; otherwise `off` says why not.
    pub enabled: bool,
    pub off: Option<String>,
    /// A newer version, found by the last check.
    pub available: Option<String>,
    /// Its release notes.
    pub notes: Option<String>,
    /// When the last check ended (milliseconds since 1970).
    pub checked_at: Option<i64>,
    pub checking: bool,
    pub installing: bool,
    /// Why the last check or install failed.
    pub error: Option<String>,
}

#[derive(Default)]
pub struct UpdateState {
    view: Mutex<UpdateView>,
    found: Mutex<Option<tauri_plugin_updater::Update>>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Mode {
    Off(&'static str),
    Real,
    /// Test run: pretend this version is out.
    Fake(String),
}

/// Whether this copy looks for updates, and how.
pub fn mode(has_address: bool, demo: bool, test_dir: bool, fake: Option<String>) -> Mode {
    match (test_dir, fake) {
        (true, Some(v)) if !v.trim().is_empty() => return Mode::Fake(v.trim().to_string()),
        (true, _) => return Mode::Off("a test run"),
        _ => {}
    }
    if !has_address {
        return Mode::Off("this copy is built from the code");
    }
    if demo {
        return Mode::Off("sample data");
    }
    Mode::Real
}

/// Compare two versions ("0.2.0", "v1.10.3"); None if either isn't one.
/// A pre-release or build suffix ("-beta") is ignored.
pub fn compare(a: &str, b: &str) -> Option<Ordering> {
    fn parse(v: &str) -> Option<[u64; 3]> {
        let v = v.trim().trim_start_matches('v');
        let core = v.split(['-', '+']).next()?;
        let mut out = [0u64; 3];
        let mut parts = core.split('.');
        for slot in out.iter_mut() {
            *slot = parts.next()?.parse().ok()?;
        }
        parts.next().is_none().then_some(out)
    }
    Some(parse(a)?.cmp(&parse(b)?))
}

/// A short note next to another computer's version in Settings.
pub fn version_note(theirs: Option<&str>, mine: &str) -> Option<&'static str> {
    match compare(theirs?, mine)? {
        Ordering::Less => Some("older version: update it there"),
        Ordering::Greater => Some("newer version: update this one"),
        Ordering::Equal => None,
    }
}

fn current_mode(app: &AppHandle) -> Mode {
    let demo = app.state::<crate::AppState>().config.lock().unwrap().demo;
    let test_dir = crate::test_config_dir().is_some();
    let fake = std::env::var("TKN_TEST_UPDATE").ok();
    // No address configured (TKN View Dev): building the updater fails.
    let has_address = app.updater().is_ok();
    mode(has_address, demo, test_dir, fake)
}

pub fn view(app: &AppHandle) -> UpdateView {
    let state = app.state::<UpdateState>();
    let mut v = state.view.lock().unwrap().clone();
    v.current = CURRENT.to_string();
    match current_mode(app) {
        Mode::Off(why) => {
            v.enabled = false;
            v.off = Some(format!("Updates are off here ({why})."));
        }
        _ => {
            v.enabled = true;
            v.off = None;
        }
    }
    v
}

fn change(app: &AppHandle, f: impl FnOnce(&mut UpdateView)) {
    {
        let state = app.state::<UpdateState>();
        let mut v = state.view.lock().unwrap();
        f(&mut v);
    }
    let _ = app.emit("update", view(app));
}

/// Look for a newer version now. Automatic checks skip a paused app; a
/// click in Settings checks anyway (it asks GitHub, not a provider).
pub async fn check(app: &AppHandle, manual: bool) {
    let mode = current_mode(app);
    if matches!(mode, Mode::Off(_)) {
        return;
    }
    {
        let state = app.state::<UpdateState>();
        let v = state.view.lock().unwrap();
        if v.checking || v.installing {
            return;
        }
    }
    change(app, |v| v.checking = true);
    let started = Instant::now();
    let result: Result<Option<(String, Option<String>, Option<tauri_plugin_updater::Update>)>, String> = match mode {
        Mode::Fake(version) => Ok((compare(&version, CURRENT) == Some(Ordering::Greater))
            .then(|| (version, Some("A pretend update for tests.".to_string()), None))),
        _ => match app.updater() {
            Ok(u) => u
                .check()
                .await
                .map(|found| found.map(|u| (u.version.clone(), u.body.clone(), Some(u))))
                .map_err(|e| e.to_string()),
            Err(e) => Err(e.to_string()),
        },
    };
    let ms = started.elapsed().as_millis() as u64;
    crate::reqlog::record(
        "-",
        "update-check",
        match &result {
            Ok(found) => json!({ "ok": true, "ms": ms, "manual": manual, "found": found.as_ref().map(|f| f.0.clone()) }),
            Err(e) => json!({ "ok": false, "ms": ms, "manual": manual, "error": e }),
        },
    );
    let now = chrono::Utc::now().timestamp_millis();
    match result {
        Ok(found) => {
            let (version, notes, update) = match found {
                Some((v, n, u)) => (Some(v), n, u),
                None => (None, None, None),
            };
            *app.state::<UpdateState>().found.lock().unwrap() = update;
            change(app, |v| {
                v.checking = false;
                v.checked_at = Some(now);
                v.available = version;
                v.notes = notes.filter(|n| !n.trim().is_empty());
                v.error = None;
            });
        }
        Err(e) => change(app, |v| {
            v.checking = false;
            v.checked_at = Some(now);
            v.error = Some(friendly(&e));
        }),
    }
}

fn friendly(e: &str) -> String {
    let e = e.to_lowercase();
    if e.contains("signature") {
        "the update's signature didn't match, so it wasn't used".into()
    } else if e.contains("404") || e.contains("not found") {
        "no published version found".into()
    } else if e.contains("dns") || e.contains("connect") || e.contains("timed out") || e.contains("network") {
        "no connection".into()
    } else {
        "the releases page didn't answer as expected".into()
    }
}

/// Download, check the signature, install and restart. On Windows the
/// installer takes over and this process exits; the installer starts the
/// new version when it's done.
pub async fn install(app: &AppHandle) -> Result<(), String> {
    match download(app).await? {
        Some(ready) => finish(app, ready),
        None => Ok(()), // already installing, or a test run's pretend update
    }
}

/// A downloaded update whose signature matched, ready to install.
pub struct Ready {
    update: tauri_plugin_updater::Update,
    bytes: Vec<u8>,
    version: String,
}

/// Download the update the last check found and check its signature.
/// None: another install is under way, or a test run (nothing to fetch).
async fn download(app: &AppHandle) -> Result<Option<Ready>, String> {
    let wanted = view(app).available.ok_or("no update to install")?;
    {
        // Check and mark in one step: a second click is a no-op.
        let state = app.state::<UpdateState>();
        let mut v = state.view.lock().unwrap();
        if v.installing {
            return Ok(None);
        }
        v.installing = true;
        v.error = None;
    }
    let _ = app.emit("update", view(app));
    if let Mode::Fake(_) = current_mode(app) {
        // Test run: note what would have been installed, change nothing.
        if let Some(dir) = crate::test_config_dir() {
            let _ = std::fs::write(dir.join("update-installed"), &wanted);
        }
        return Ok(None);
    }
    let Some(update) = app.state::<UpdateState>().found.lock().unwrap().clone() else {
        return Err(failed(app, "no update to install".into()));
    };
    let started = Instant::now();
    let downloaded = update.download(|_, _| {}, || {}).await; // also checks the signature
    crate::reqlog::record(
        "-",
        "update-download",
        json!({ "ok": downloaded.is_ok(), "ms": started.elapsed().as_millis() as u64, "version": wanted,
                "error": downloaded.as_ref().err().map(|e| e.to_string()) }),
    );
    match downloaded {
        Ok(bytes) => Ok(Some(Ready { update, bytes, version: wanted })),
        Err(e) => Err(failed(app, friendly(&e.to_string()))),
    }
}

/// Install and restart (on Windows the installer ends this process).
fn finish(app: &AppHandle, ready: Ready) -> Result<(), String> {
    match ready.update.install(ready.bytes) {
        Ok(()) => app.restart(),
        Err(e) => {
            crate::reqlog::record("-", "update-install", json!({ "ok": false, "version": ready.version, "error": e.to_string() }));
            Err(failed(app, "the installer didn't start".into()))
        }
    }
}

fn failed(app: &AppHandle, msg: String) -> String {
    change(app, |v| {
        v.installing = false;
        v.error = Some(format!("couldn't install: {msg}"));
    });
    msg
}

/// `tknview update`: check now; if there is a newer version, download it
/// and check its signature, answer, then install it and restart.
pub async fn from_cli(app: &AppHandle) -> String {
    let v = view(app);
    if !v.enabled {
        return v.off.unwrap_or_default().trim_end_matches('.').replacen("Updates", "updates", 1);
    }
    if v.installing {
        return format!("already installing version {}", v.available.unwrap_or_default());
    }
    check(app, true).await;
    let v = view(app);
    if let Some(e) = v.error {
        return format!("couldn't check for updates: {e}");
    }
    let Some(new) = v.available else {
        return format!("up to date (version {CURRENT})");
    };
    match download(app).await {
        Err(e) => format!("couldn't install version {new}: {e}"),
        Ok(None) => format!("installing version {new}"),
        Ok(Some(ready)) => {
            // After this answer is on its way: on Windows installing ends
            // the app.
            let handle = app.clone();
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(Duration::from_secs(2)).await;
                let _ = finish(&handle, ready);
            });
            format!("version {new} downloaded and its signature checked; installing, it restarts when it's done")
        }
    }
}

/// Automatic checks: once soon after starting, then every few hours,
/// skipped while paused.
pub fn start(app: &AppHandle) {
    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(FIRST_CHECK).await;
        loop {
            let paused = handle.state::<crate::AppState>().config.lock().unwrap().paused;
            if !paused {
                check(&handle, false).await;
            }
            tokio::time::sleep(EVERY).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_by_number() {
        assert_eq!(compare("0.2.0", "0.1.9"), Some(Ordering::Greater));
        assert_eq!(compare("0.10.0", "0.9.0"), Some(Ordering::Greater), "not as text");
        assert_eq!(compare("v1.0.0", "1.0.0"), Some(Ordering::Equal));
        assert_eq!(compare("1.0.0-beta", "1.0.0"), Some(Ordering::Equal));
        assert_eq!(compare("1.0", "1.0.0"), None);
        assert_eq!(compare("1.0.0.1", "1.0.0"), None);
        assert_eq!(compare("soon", "1.0.0"), None);
    }

    #[test]
    fn other_computers_versions_get_a_note_only_when_they_differ() {
        assert_eq!(version_note(Some("0.1.0"), "0.2.0"), Some("older version: update it there"));
        assert_eq!(version_note(Some("0.3.0"), "0.2.0"), Some("newer version: update this one"));
        assert_eq!(version_note(Some("0.2.0"), "0.2.0"), None);
        // Versions from before the app sent one, or nonsense: no note.
        assert_eq!(version_note(None, "0.2.0"), None);
        assert_eq!(version_note(Some("x"), "0.2.0"), None);
    }

    #[test]
    fn only_the_real_installed_app_looks_for_updates() {
        assert_eq!(mode(true, false, false, None), Mode::Real);
        assert!(matches!(mode(false, false, false, None), Mode::Off(_)), "TKN View Dev: no address");
        assert!(matches!(mode(true, true, false, None), Mode::Off(_)), "sample data");
        assert!(matches!(mode(true, false, true, None), Mode::Off(_)), "test run");
        // A pretend update needs a test run; it never turns on in real use.
        assert_eq!(mode(true, false, true, Some("9.0.0".into())), Mode::Fake("9.0.0".into()));
        assert_eq!(mode(true, false, false, Some("9.0.0".into())), Mode::Real);
        assert!(matches!(mode(true, false, true, Some(" ".into())), Mode::Off(_)));
    }

    #[test]
    fn the_version_is_the_same_everywhere() {
        // The release checks package.json and tauri.conf.json; the app
        // shows and syncs Cargo.toml's. They must never drift apart.
        let tauri: serde_json::Value = serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        let npm: serde_json::Value = serde_json::from_str(include_str!("../../package.json")).unwrap();
        assert_eq!(tauri["version"], json!(CURRENT), "tauri.conf.json");
        assert_eq!(npm["version"], json!(CURRENT), "package.json");
    }

    #[test]
    fn this_build_knows_where_its_updates_come_from() {
        let main: serde_json::Value = serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        let up = &main["plugins"]["updater"];
        assert!(up["pubkey"].as_str().is_some_and(|k| k.len() > 40), "public key built in");
        let urls = up["endpoints"].as_array().unwrap();
        assert!(!urls.is_empty() && urls.iter().all(|u| u.as_str().unwrap().starts_with("https://")));
        let dev: serde_json::Value = serde_json::from_str(include_str!("../tauri.dev-app.conf.json")).unwrap();
        assert_eq!(dev["plugins"]["updater"]["endpoints"], json!([]), "TKN View Dev never updates itself");
        let release: serde_json::Value = serde_json::from_str(include_str!("../tauri.release.conf.json")).unwrap();
        assert_eq!(release["bundle"]["createUpdaterArtifacts"], json!(true));
        // Ad-hoc signed: a downloaded Mac build can be opened with "Open
        // Anyway" instead of being called damaged.
        assert_eq!(release["bundle"]["macOS"]["signingIdentity"], json!("-"));
    }
}
