//! Menu bar (macOS) / system tray (Windows) app.
//! Left click on the icon: toggle the usage panel. Right click: menu.

mod config;
mod control;
mod feedback;
mod flavor;
mod guide;
mod hooks;
mod menubar;
mod model;
mod providers;
mod reqlog;
mod pdf;
mod stats;
mod stats_app;
mod update;

use config::Config;
use model::{Snapshot, Thresholds};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, WindowEvent};
use tauri_plugin_positioner::{Position, WindowExt};

const TRAY_ID: &str = "main";

struct AppState {
    config: Mutex<Config>,
    snapshot: Mutex<Snapshot>,
    /// When the panel was last hidden by losing focus. Clicking the tray icon
    /// while the panel is open first blurs it; this stops it reopening at once.
    last_blur_hide: Mutex<Option<Instant>>,
    /// Newest readings per account and source (async lock: a Codex check
    /// can take a few seconds).
    store: tokio::sync::Mutex<providers::Store>,
    relay: tokio::sync::Mutex<providers::relay::RelayState>,
    http: reqwest::Client,
    /// When the last check started; limits the manual refresh button.
    last_refresh: Mutex<Option<Instant>>,
    /// Lock button: the panel stays open (no hide on blur) and can be dragged
    /// anywhere; it isn't snapped back to the tray until it is unlocked.
    pinned: Mutex<bool>,
    /// Account id -> computer it was last seen on, for the settings window
    /// (kept here so settings never waits for the store).
    seen_on: Mutex<std::collections::HashMap<String, String>>,
    /// Held while TKN View (not Dev) checks: see `control`.
    main_active: Mutex<Option<std::fs::File>>,
    /// Held while the app runs, so `tknview pause` knows it's there.
    running: Mutex<Option<std::fs::File>>,
    /// The tray menu's "Pause checks" / "Resume checks".
    pause_item: Mutex<Option<MenuItem<tauri::Wry>>>,
}

#[tauri::command]
fn set_pinned(app: AppHandle, pinned: bool) {
    *app.state::<AppState>().pinned.lock().unwrap() = pinned;
    if !pinned {
        // Unlocking closes the panel; the next tray click opens it in the default place.
        if let Some(w) = app.get_webview_window("panel") {
            let _ = w.hide();
        }
    }
}

fn is_pinned(app: &AppHandle) -> bool {
    *app.state::<AppState>().pinned.lock().unwrap()
}

/// How often local sources are re-read.
const TICK_SECONDS: u64 = 10;

/// Manual refreshes closer together than this are ignored.
const MIN_MANUAL_REFRESH: Duration = Duration::from_secs(30);

#[tauri::command]
fn get_snapshot(state: tauri::State<AppState>) -> Snapshot {
    state.snapshot.lock().unwrap().clone()
}

#[tauri::command]
async fn refresh_now(app: AppHandle) {
    let recent = app
        .state::<AppState>()
        .last_refresh
        .lock()
        .unwrap()
        .map_or(false, |t| t.elapsed() < MIN_MANUAL_REFRESH);
    if !recent {
        refresh(&app).await;
    }
}

/// Send the current snapshot to the panel.
fn emit_snapshot(app: &AppHandle) {
    let state = app.state::<AppState>();
    let snap = state.snapshot.lock().unwrap();
    let _ = app.emit("snapshot", &*snap);
}

/// Rebuild the cards from what is already known (no source is read), after
/// a settings change.
/// The config is read while holding the store lock, which refreshes and
/// other republishes also hold while publishing: whoever publishes last
/// publishes the newest config.
async fn republish(app: &AppHandle) {
    let state = app.state::<AppState>();
    let store = state.store.lock().await;
    let cfg = state.config.lock().unwrap().clone();
    let mut snap = providers::build_snapshot(&cfg, &store);
    {
        // Nothing was read: keep "Updated Xs ago" and the sync status.
        let old = state.snapshot.lock().unwrap();
        snap.sync_error = old.sync_error.clone();
        snap.updated_at = old.updated_at;
    }
    snap.paused = control::pause_reason(cfg.paused, cfg.demo);
    update_tray_title(app, &snap, &cfg);
    *state.snapshot.lock().unwrap() = snap;
    emit_snapshot(app);
    drop(store);
}

/// What the settings window shows. E-mails stay on this computer (they are
/// shown only to tell two Claude accounts apart).
#[derive(serde::Serialize)]
struct SettingsView {
    accounts: Vec<config::Account>,
    /// Account id -> name of the computer it was last seen on (remote-only accounts).
    seen_on: std::collections::HashMap<String, String>,
    device_name: String,
    max_device_name: usize,
    claude_config_dirs: Vec<String>,
    sync_names: bool,
    sync_order: bool,
    sync_titles: bool,
    model_titles: bool,
    /// Pay-per-use accounts' monthly limits in dollars, by account id.
    spend_limits: std::collections::BTreeMap<String, f64>,
    menu_bar_account: String,
    /// How the cards show Claude's extra usage (`config::EXTRA_DISPLAYS`).
    extra_display: String,
    relay_on: bool,
    max_label: usize,
    sync: SyncView,
}

/// The Sync part of settings.
#[derive(serde::Serialize)]
struct SyncView {
    /// "relay" or "folder" while syncing, else None.
    method: Option<String>,
    /// The relay address, or the sync folder.
    r#where: String,
    computers: Vec<ComputerView>,
    /// Cloud folders found on this computer: [{ name, path }].
    folders: Vec<serde_json::Value>,
    hub_found: Option<serde_json::Value>,
    /// A Stop whose cleanup didn't finish (Settings offers Try again).
    unfinished: bool,
}

#[derive(serde::Serialize)]
struct ComputerView {
    name: String,
    me: bool,
    /// Milliseconds since 1970 when last heard from (None: not yet).
    seen_at: Option<i64>,
    /// Its TKN View version (None: one from before versions were sent).
    version: Option<String>,
    /// Set when its version differs from this one's (`update::version_note`).
    version_note: Option<&'static str>,
}

/// Never waits for a refresh (those can take seconds of network checks).
#[tauri::command]
async fn get_settings(state: tauri::State<'_, AppState>) -> Result<SettingsView, String> {
    let seen_on = state.seen_on.lock().unwrap().clone();
    let cfg = state.config.lock().unwrap().clone();
    // With sample data (npm run demo) sync is shown off and can't be touched.
    let plain_demo = cfg.demo && test_config_dir().is_none();
    let target = if plain_demo { None } else { providers::relay::Target::of(&cfg) };
    let (method, place) = match &target {
        Some(providers::relay::Target::Relay(b)) => (Some("relay"), b.clone()),
        Some(providers::relay::Target::Folder(d)) => (Some("folder"), d.to_string_lossy().to_string()),
        None => (None, String::new()),
    };
    let relay_url = if method == Some("relay") { place.clone() } else { String::new() };
    let mut computers = vec![];
    if method.is_some() {
        // try_lock: never wait for a sync in progress (the list can lag one pull).
        let (devices, pushed) = match state.relay.try_lock() {
            Ok(r) => (r.devices.clone(), r.pushed_at),
            Err(_) => (vec![], None),
        };
        computers.push(ComputerView {
            name: Some(cfg.device_name.trim().to_string()).filter(|n| !n.is_empty()).unwrap_or_else(|| "This computer".into()),
            me: true,
            seen_at: pushed.map(|t| t.timestamp_millis()),
            version: Some(update::CURRENT.to_string()),
            version_note: None,
        });
        for d in devices.into_iter().filter(|d| d.device != cfg.device_id) {
            let version_note = update::version_note(d.version.as_deref(), update::CURRENT);
            computers.push(ComputerView {
                name: d.name.unwrap_or_else(|| "Unnamed computer".into()),
                me: false,
                seen_at: Some(d.received_at),
                version: d.version,
                version_note,
            });
        }
    }
    Ok(SettingsView {
        accounts: cfg.accounts.clone(),
        seen_on,
        device_name: cfg.device_name.clone(),
        max_device_name: config::MAX_DEVICE_NAME,
        claude_config_dirs: cfg.claude_config_dirs.clone(),
        sync_names: cfg.sync_names,
        sync_order: cfg.sync_order,
        sync_titles: cfg.share_session_titles,
        model_titles: cfg.model_titles,
        menu_bar_account: cfg.menu_bar_account.clone(),
        extra_display: config::extra_display(&cfg.extra_display).to_string(),
        spend_limits: cfg.spend_limits.clone(),
        relay_on: !relay_url.is_empty(),
        max_label: config::MAX_LABEL,
        sync: SyncView {
            method: method.map(String::from),
            r#where: place,
            computers,
            folders: if method.is_some() { vec![] } else { found_folders().await },
            hub_found: None,
            unfinished: method.is_none() && !cfg.stop_unfinished.is_empty(),
        },
    })
}

/// Sync isn't available with sample data, except in a test run (which only
/// ever talks to a relay on this computer).
fn sync_allowed(state: &AppState) -> Result<(), String> {
    if state.config.lock().unwrap().demo && test_config_dir().is_none() {
        return Err("Sync is off with sample data (npm run demo)".into());
    }
    Ok(())
}

/// Cloud folders on this computer (OneDrive, iCloud Drive…), by name only.
async fn found_folders() -> Vec<serde_json::Value> {
    let home = hooks::home();
    let test = test_config_dir().is_some();
    providers::relay::blocking(move || providers::folder::cloud_folders(&home, test))
        .await
        .into_iter()
        .map(|(name, path)| serde_json::json!({ "name": name, "path": path.to_string_lossy() }))
        .collect()
}

/// The sync folder in what the user picked. A test run may only use
/// folders inside the system's temp folder (never a real cloud folder).
fn folder_target(picked: &str) -> Result<std::path::PathBuf, String> {
    let dir = providers::folder::sync_dir(picked)?;
    if test_config_dir().is_some() && !providers::folder::in_temp(&dir) {
        return Err("Test runs only sync through folders inside the temp folder".into());
    }
    Ok(dir)
}

/// The relay address checked; a test run may only use a relay on this
/// computer.
fn relay_target(addr: &str) -> Result<String, String> {
    let base = providers::relay::check_url(addr)?;
    if test_config_dir().is_some() && !providers::relay::Target::Relay(base.clone()).is_local_for_tests() {
        return Err("Test runs only sync through a relay on this computer".into());
    }
    Ok(base)
}

/// A folder chosen in the system's folder picker (None: cancelled).
#[tauri::command]
async fn choose_folder(app: AppHandle, window: tauri::Window) -> Result<Option<String>, String> {
    from_settings(&window)?;
    // Test runs can't click through the system dialog: the folder comes from
    // TKN_TEST_PICK_FOLDER instead (only in a test run).
    if config::test_dir().is_some() {
        return Ok(std::env::var("TKN_TEST_PICK_FOLDER").ok().filter(|p| !p.is_empty()));
    }
    use tauri_plugin_dialog::DialogExt;
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.dialog().file().set_title("Pick the shared folder").set_parent(&window).pick_folder(move |f| {
        let _ = tx.send(f.and_then(|p| p.into_path().ok()).map(|p| p.to_string_lossy().to_string()));
    });
    Ok(rx.await.ok().flatten())
}

fn not_built_yet(method: &str) -> Result<(), String> {
    match method {
        "relay" | "folder" => Ok(()),
        "hub" => Err("Syncing over the home network is coming soon; use a relay for now".into()),
        _ => Err("Unknown way to sync".into()),
    }
}

/// Set up sync on the first computer: give the relay its key.
#[tauri::command]
async fn sync_setup(app: AppHandle, window: tauri::Window, method: String, r#where: String) -> Result<(), String> {
    from_settings(&window)?;
    not_built_yet(&method)?;
    let state = app.state::<AppState>();
    sync_allowed(&state)?;
    joins(|j| j.cancel(None));
    if method == "folder" {
        let dir = folder_target(&r#where)?;
        let mut relay = state.relay.lock().await;
        sync_is_off(&state)?;
        let d = dir.clone();
        // (key, made the marker now): a setup that stopped half-way (marker
        // made, settings not saved) resumes with its own key.
        let (key, made) = providers::relay::blocking(move || -> Result<(String, bool), String> {
            let place = providers::folder::key_place(&d);
            if let Some(own) = providers::relay::key_for(&place, "").filter(|k| providers::folder::opens(&d, k)) {
                return Ok((own, false));
            }
            providers::folder::check_free(&d)?;
            let key = providers::relay::new_key();
            providers::relay::store_key(&place, &key).map_err(|e| format!("Couldn't keep the sync key: {e}"))?;
            if let Err(e) = providers::folder::setup(&d, &key) {
                let _ = providers::relay::delete_key(); // best effort: the folder error is the one to show
                return Err(e);
            }
            Ok((key, true))
        })
        .await?;
        // Saved under the lock (no redraw: see sync_stop); undone if it fails.
        if let Err(e) = save_config(&app, folder_on(&dir)) {
            // Undo only what this attempt made; a resumed setup keeps its
            // key (it opens the marker already there).
            if made {
                let (d, k) = (dir.clone(), key.clone());
                providers::relay::blocking(move || {
                    let _ = providers::folder::unmake(&d, &k);
                    let _ = providers::relay::delete_key();
                })
                .await;
            }
            return Err(format!("Couldn't save the settings: {e}"));
        }
        relay.reset(Some((providers::folder::key_place(&dir), key)));
        drop(relay);
        republish(&app).await;
        return Ok(());
    }
    let base = relay_target(&r#where)?;
    let settings_url = state.config.lock().unwrap().relay_url.clone();
    let mut relay = state.relay.lock().await;
    sync_is_off(&state)?;
    let key = providers::relay::setup(&state.http, &base, &settings_url, &mut relay.pending).await?;
    relay_on(&app, &mut relay, base, key).await?;
    drop(relay);
    republish(&app).await;
    Ok(())
}

/// Join attempts, by the id Settings gives each one before sending it, so a
/// Cancel that arrives first still counts (a Cancel pressed while Settings
/// redraws can reach the app before its Join).
#[derive(Default)]
struct JoinAttempts {
    current: Option<String>,
    cancelled: std::collections::HashSet<String>,
}

impl JoinAttempts {
    /// A new attempt (a newer one replaces any other); false if already cancelled.
    fn start(&mut self, id: &str) -> bool {
        if self.cancelled.contains(id) {
            return false;
        }
        if let Some(old) = self.current.replace(id.to_string()) {
            if old != id {
                self.cancelled.insert(old);
            }
        }
        true
    }

    /// Cancel one attempt (it may not have started yet), or None: the current one.
    fn cancel(&mut self, id: Option<&str>) {
        if let Some(id) = id.map(String::from).or_else(|| self.current.take()) {
            self.cancelled.insert(id);
        }
    }

    fn wanted(&self, id: &str) -> bool {
        !self.cancelled.contains(id)
    }
}

static JOINS: std::sync::Mutex<Option<JoinAttempts>> = std::sync::Mutex::new(None);

fn joins<T>(f: impl FnOnce(&mut JoinAttempts) -> T) -> T {
    f(JOINS.lock().unwrap().get_or_insert_with(Default::default))
}

/// A folder Join whose saving failed keeps its request, so Join again with
/// the same code opens the answer the other computer already sent.
static PENDING_JOIN: std::sync::Mutex<Option<(std::path::PathBuf, String, std::sync::Arc<providers::folder::JoinRequest>)>> = std::sync::Mutex::new(None);

/// Cancel a Join (Settings' Cancel; closing Settings cancels the current one).
/// Taken under the sync lock: a Join is either cancelled before it saves
/// anything, or has already finished (Settings then shows it syncing).
#[tauri::command]
async fn sync_join_cancel(state: tauri::State<'_, AppState>, window: tauri::Window, attempt: Option<String>) -> Result<(), String> {
    from_settings(&window)?;
    let _fence = state.relay.lock().await;
    joins(|j| j.cancel(attempt.as_deref()));
    Ok(())
}

/// Every command that touches a sync place checks it: a test run (any
/// `TKN_CONFIG_DIR`) only ever acts on a local relay or a temp folder.
fn target_allowed(t: &providers::relay::Target) -> Result<(), String> {
    if test_config_dir().is_some() && !t.is_local_for_tests() {
        return Err("A test run only syncs through a local relay or a folder in the temp folder".into());
    }
    Ok(())
}

/// How long a joining computer waits for the other one to answer (cloud
/// folders can take a minute or two each way).
const JOIN_WAIT: Duration = Duration::from_secs(240);

/// The settings change that makes this computer sync through `dir`.
fn folder_on(dir: &std::path::Path) -> impl FnOnce(&mut Config) -> Result<(), String> {
    let dir = dir.to_string_lossy().to_string();
    move |cfg| {
        cfg.sync_folder = dir;
        cfg.relay_url.clear();
        cfg.stop_unfinished.clear();
        Ok(())
    }
}

/// Setup and Join start from "sync off" (call with the sync lock held).
fn sync_is_off(state: &AppState) -> Result<(), String> {
    let c = state.config.lock().unwrap();
    if providers::relay::Target::of(&c).is_some() {
        return Err("This computer already syncs: Stop first".into());
    }
    Ok(())
}

/// Join from a new computer with a pairing code.
#[tauri::command]
async fn sync_join(app: AppHandle, window: tauri::Window, method: String, r#where: String, code: String, attempt: Option<String>) -> Result<(), String> {
    from_settings(&window)?;
    not_built_yet(&method)?;
    let state = app.state::<AppState>();
    sync_allowed(&state)?;
    if method == "folder" {
        let attempt = attempt.unwrap_or_else(|| format!("join-{}", providers::relay::new_key()));
        if !joins(|j| j.start(&attempt)) {
            return Err("Joining was cancelled".into());
        }
        let wanted = {
            let a = attempt.clone();
            move || joins(|j| j.wanted(&a))
        };
        let dir = folder_target(&r#where)?;
        // Leave a request, then wait for the other computer to answer (it
        // does while Add a computer is open there). The sync lock isn't
        // held while waiting: the cards keep updating.
        let normalized = providers::relay::normalize_code(&code).unwrap_or_default();
        let reused = {
            let mut p = PENDING_JOIN.lock().unwrap();
            match p.take() {
                Some((d, c, r)) if d == dir && c == normalized => Some(r),
                _ => None,
            }
        };
        let req = match reused {
            Some(r) => r,
            None => {
                let d = dir.clone();
                std::sync::Arc::new(providers::relay::blocking(move || providers::folder::request(&d, &code)).await?)
            }
        };
        // Giving up never waits for the cleanup (a stalled cloud folder).
        let give_up = |msg: String, req: std::sync::Arc<providers::folder::JoinRequest>| {
            tauri::async_runtime::spawn_blocking(move || providers::folder::abandon(&req));
            Err::<(), String>(msg)
        };
        const NO_ANSWER: &str = "The other computer didn't answer. Keep Add a computer open there until this one has joined, check both computers see the same folder, and try again.";
        const CANCELLED: &str = "Joining was cancelled";
        let deadline = Instant::now() + JOIN_WAIT;
        // A read that fails may only be the cloud still bringing a file:
        // tried again for up to half a minute before it counts.
        let mut failing: Option<(Instant, String)> = None;
        let answer = loop {
            if !wanted() {
                return give_up(CANCELLED.into(), req);
            }
            let (d, r) = (dir.clone(), req.clone());
            let left = deadline.saturating_duration_since(Instant::now());
            match tokio::time::timeout(left, providers::relay::blocking(move || providers::folder::collect(&d, &r))).await {
                Ok(Ok(Some(got))) => break got,
                Ok(Ok(None)) => failing = None,
                Ok(Err(e)) => {
                    let since = failing.as_ref().map_or_else(Instant::now, |f| f.0);
                    if since.elapsed() > Duration::from_secs(30) {
                        return give_up(e, req);
                    }
                    failing = Some((since, e));
                }
                Err(_) => return give_up(failing.map_or(NO_ANSWER.into(), |f| f.1), req),
            }
            if Instant::now() > deadline {
                return give_up(failing.map_or(NO_ANSWER.into(), |f| f.1), req);
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        };
        // Still wanted, and sync still off here (no other setup meanwhile)?
        // Checked and saved under the sync lock, which Cancel also takes.
        let mut relay = state.relay.lock().await;
        if !wanted() || sync_is_off(&state).is_err() {
            drop(relay);
            return give_up(CANCELLED.into(), req);
        }
        let place = providers::folder::key_place(&dir);
        let (p, k) = (place.clone(), answer.key.clone());
        let saved = match providers::relay::blocking(move || providers::relay::store_key(&p, &k)).await {
            Err(e) => Err(format!("Couldn't keep the sync key: {e}")),
            Ok(()) => match relay.adopt_checkpoint(&answer.key, answer.newest.clone()).await {
                Ok(()) => save_config(&app, folder_on(&dir)).map_err(|e| format!("Couldn't save the settings: {e}")),
                Err(e) => Err(e),
            },
        };
        if let Err(e) = saved {
            // Undone; the request and its answer stay, so Join again with
            // the same code finishes it.
            providers::relay::blocking(providers::relay::delete_key).await.ok();
            *PENDING_JOIN.lock().unwrap() = Some((dir, normalized, req));
            return Err(format!("{e}. Try Join again with the same code."));
        }
        joins(|j| j.current = None);
        relay.reset(Some((place, answer.key.clone())));
        drop(relay);
        republish(&app).await;
        // Tell the other computer it worked (it then shows "joined"); a
        // few tries, in the background.
        tauri::async_runtime::spawn(async move {
            let answer = std::sync::Arc::new(answer);
            for _ in 0..6 {
                let (d, r, a) = (dir.clone(), req.clone(), answer.clone());
                if providers::relay::blocking(move || providers::folder::confirm(&d, &r, &a)).await.is_ok() {
                    return;
                }
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
        });
        return Ok(());
    }
    let base = relay_target(&r#where)?;
    let mut relay = state.relay.lock().await;
    sync_is_off(&state)?;
    let key = providers::relay::join(&state.http, &base, &code).await?;
    relay_on(&app, &mut relay, base, key).await?;
    drop(relay);
    republish(&app).await;
    Ok(())
}

/// Save the relay as where this computer syncs, under the sync lock
/// (redrawn after it is released).
async fn relay_on(app: &AppHandle, relay: &mut tokio::sync::MutexGuard<'_, providers::relay::RelayState>, base: String, key: String) -> Result<(), String> {
    let b = base.clone();
    save_config(app, move |cfg| {
        cfg.relay_url = b;
        cfg.sync_folder.clear();
        cfg.stop_unfinished.clear();
        Ok(())
    })
    .map_err(|e| format!("Couldn't save the settings: {e}"))?;
    relay.reset(Some((base, key)));
    Ok(())
}

#[derive(serde::Serialize)]
struct Pairing {
    code: String,
    expires_in: u64,
}

/// A one-time code for adding another computer.
#[tauri::command]
async fn sync_pair(state: tauri::State<'_, AppState>, window: tauri::Window) -> Result<Pairing, String> {
    from_settings(&window)?;
    sync_allowed(&state)?;
    let cfg = state.config.lock().unwrap().clone();
    let target = providers::relay::Target::of(&cfg).ok_or("Sync is off")?;
    target_allowed(&target)?;
    let mut relay = state.relay.lock().await;
    let key = relay.key(&cfg).await.ok_or("This computer has no sync key for this")?;
    let code = match target {
        providers::relay::Target::Relay(base) => providers::relay::pair(&state.http, &base, &key).await?,
        providers::relay::Target::Folder(dir) => {
            // The offer is slow to make on purpose (see folder.rs).
            let invite = providers::relay::blocking(move || providers::folder::pair(&dir, &key)).await?;
            let code = invite.code.clone();
            if let Some(old) = relay.offer.replace(invite) {
                let _ = providers::folder::unpair(&old); // the new code replaces it
            }
            code
        }
    };
    Ok(Pairing { code, expires_in: 600 })
}

/// Cancel a pairing code that wasn't used.
#[tauri::command]
async fn sync_unpair(state: tauri::State<'_, AppState>, window: tauri::Window, code: String) -> Result<(), String> {
    from_settings(&window)?;
    sync_allowed(&state)?;
    let cfg = state.config.lock().unwrap().clone();
    if let Some(t) = providers::relay::Target::of(&cfg) {
        target_allowed(&t)?;
    }
    let mut relay = state.relay.lock().await;
    match providers::relay::Target::of(&cfg) {
        Some(providers::relay::Target::Relay(base)) => match relay.key(&cfg).await {
            Some(key) => providers::relay::unpair(&state.http, &base, &key, &code).await,
            None => Ok(()),
        },
        Some(providers::relay::Target::Folder(_)) => {
            // Only the code shown: a late Done never cancels a newer one.
            if relay.offer.as_ref().is_some_and(|i| i.code == code) {
                let invite = relay.offer.take().unwrap();
                providers::folder::unpair(&invite).map_err(|e| format!("The code couldn't be cancelled: {e}. Nobody can use it: this computer no longer answers it."))?;
            }
            Ok(())
        }
        None => Ok(()),
    }
}

/// While a pairing code is shown: "waiting", "joined" or "expired". For a
/// shared folder this is also when the other computer gets its answer.
#[tauri::command]
async fn sync_pair_status(state: tauri::State<'_, AppState>, window: tauri::Window, code: String) -> Result<String, String> {
    from_settings(&window)?;
    sync_allowed(&state)?;
    let cfg = state.config.lock().unwrap().clone();
    let Some(providers::relay::Target::Folder(dir)) = providers::relay::Target::of(&cfg) else {
        return Ok("waiting".into()); // a relay hands the key over by itself
    };
    target_allowed(&providers::relay::Target::Folder(dir.clone()))?;
    let mut relay = state.relay.lock().await;
    if !relay.offer.as_ref().is_some_and(|i| i.code == code) {
        return Ok("expired".into());
    }
    let key = relay.key(&cfg).await.ok_or("This computer has no sync key for this")?;
    let newest = relay.checkpoint(&key, &cfg.device_id).await?;
    let mut invite = relay.offer.take().unwrap();
    let (invite, result) = providers::relay::blocking(move || {
        let r = providers::folder::answer(&dir, &mut invite, &key, &newest);
        (invite, r)
    })
    .await;
    let state_now = match result {
        Ok(s) => s,
        Err(e) => {
            relay.offer = Some(invite); // a passing error doesn't end the code
            return Err(e);
        }
    };
    use providers::folder::PairState;
    Ok(match state_now {
        PairState::Waiting | PairState::Sent => {
            let s = if state_now == PairState::Sent { "sent" } else { "waiting" };
            relay.offer = Some(invite);
            s
        }
        PairState::Joined => "joined",
        PairState::Expired => "expired",
        PairState::Unconfirmed => "unconfirmed",
    }
    .into())
}

/// Stop syncing on this computer: its numbers leave the relay, the key is
/// forgotten. The other computers keep syncing.
#[tauri::command]
async fn sync_stop(app: AppHandle, window: tauri::Window) -> Result<(), String> {
    from_settings(&window)?;
    let state = app.state::<AppState>();
    sync_allowed(&state)?;
    joins(|j| j.cancel(None));
    // Fence: holding the relay state waits out a sync in progress and keeps
    // the next one from starting until the address is gone from the settings.
    let mut relay = state.relay.lock().await;
    let cfg = state.config.lock().unwrap().clone();
    let device = cfg.device_id.clone();
    // What to clean up: where it syncs, or what an earlier Stop left.
    let Some(target) = providers::relay::Target::of(&cfg).or_else(|| providers::relay::Target::from_unfinished(&cfg.stop_unfinished)) else {
        return Ok(());
    };
    target_allowed(&target)?;
    let key = relay.key_at(&target, &cfg.relay_url).await;
    let mut problems: Vec<String> = vec![];
    if let Some(invite) = relay.offer.take() {
        if let Err(e) = providers::folder::unpair(&invite) {
            problems.push(format!("the open pairing code {e} (nobody can use it: this computer no longer answers it)"));
        }
    }
    relay.reset(None);
    // Sync goes off now; what is being cleaned up is remembered until it
    // has worked, for Try again. Saved without redrawing: redrawing waits
    // for the readings, which the refresh loop holds while it waits for this
    // lock: a deadlock.
    let unfinished = target.unfinished();
    save_config(&app, |cfg| {
        cfg.relay_url.clear();
        cfg.sync_folder.clear();
        cfg.stop_unfinished = unfinished;
        Ok(())
    })?;
    // This computer's numbers go first; the key is deleted only after that
    // worked, so Try again can still do it.
    let cleaned = match (&target, &key) {
        (_, None) => {
            problems.push("this computer no longer has the sync key, so its last numbers stay there, getting older".into());
            Ok(())
        }
        (providers::relay::Target::Relay(base), Some(k)) => providers::relay::leave(&state.http, base, k, &device).await,
        (providers::relay::Target::Folder(dir), Some(k)) => match relay.next_seq().await {
            Err(e) => Err(e),
            Ok(seq) => {
                let slot = providers::folder::slot(&providers::relay::blocking(providers::relay::install_secret).await, k, &device);
                let (d, k) = (dir.clone(), k.clone());
                providers::relay::blocking(move || providers::folder::leave(&d, &slot, &k, seq)).await
            }
        },
    };
    let finished = match cleaned {
        Err(e) => {
            problems.push(e);
            false
        }
        Ok(()) if key.is_some() => match providers::relay::blocking(providers::relay::delete_key).await {
            Ok(()) => true,
            Err(e) => {
                problems.push(format!("the sync key couldn't be removed from this computer: {e}"));
                false
            }
        },
        Ok(()) => true,
    };
    if finished {
        let _ = save_config(&app, |cfg| {
            cfg.stop_unfinished.clear();
            Ok(())
        });
    }
    drop(relay);
    state.store.lock().await.clear_source("relay");
    republish(&app).await;
    if problems.is_empty() {
        return Ok(());
    }
    let retry = if finished { "" } else { " Try again finishes it." };
    Err(format!("Sync is off here, but: {}.{retry}", problems.join("; ")))
}

/// Change the live config, save it and refresh the cards.
async fn edit_config(app: &AppHandle, f: impl FnOnce(&mut Config) -> Result<(), String>) -> Result<(), String> {
    save_config(app, f)?;
    republish(app).await;
    Ok(())
}

/// Change the live config and save it, without redrawing (so it can be
/// called while holding the sync lock).
fn save_config(app: &AppHandle, f: impl FnOnce(&mut Config) -> Result<(), String>) -> Result<(), String> {
    {
        let state = app.state::<AppState>();
        let mut cfg = state.config.lock().unwrap();
        let mut next = cfg.clone();
        f(&mut next)?;
        if may_save(&next) {
            next.save(config_dir(app)?)?;
        }
        *cfg = next;
    }
    let _ = app.emit("settings-changed", ());
    Ok(())
}

/// Rename (empty = back to a default name), share on/off, remove / restore.
#[tauri::command]
async fn update_account(
    app: AppHandle,
    id: String,
    label: Option<String>,
    share: Option<bool>,
    hidden: Option<bool>,
) -> Result<(), String> {
    edit_config(&app, move |cfg| {
        let device = cfg.device_id.clone();
        let taken: Vec<String> = cfg.accounts.iter().filter(|a| a.id != id).map(|a| a.label.clone()).collect();
        let acc = cfg.accounts.iter_mut().find(|a| a.id == id).ok_or("account not found")?;
        if let Some(l) = label {
            config::check_name(&l)?;
            let next = config::clean_label(&l).unwrap_or_else(|| config::default_label(&acc.provider, &taken));
            if next != acc.label {
                acc.label = next;
                // Always newer than what we hold, even if another computer's
                // clock is ahead of ours.
                acc.label_at = chrono::Utc::now().timestamp().max(acc.label_at + 1);
                acc.label_by = device.clone();
            }
        }
        if let Some(v) = share {
            acc.share = v;
        }
        if let Some(v) = hidden {
            acc.hidden = v;
        }
        Ok(())
    })
    .await
}

/// New card order (every account id, removed ones included).
#[tauri::command]
async fn set_order(app: AppHandle, ids: Vec<String>) -> Result<(), String> {
    edit_config(&app, move |cfg| {
        // Keep the place of accounts only other computers know about yet.
        let mut order = ids;
        for id in cfg.order_ids.iter().chain(cfg.accounts.iter().map(|a| &a.id)) {
            if !order.contains(id) {
                order.push(id.clone());
            }
        }
        cfg.order_ids = order;
        cfg.order_at = chrono::Utc::now().timestamp().max(cfg.order_at + 1);
        cfg.order_by = cfg.device_id.clone();
        cfg.apply_order();
        Ok(())
    })
    .await
}

#[tauri::command]
async fn set_sync(app: AppHandle, names: bool, order: bool, titles: bool) -> Result<(), String> {
    edit_config(&app, move |cfg| {
        cfg.sync_names = names;
        cfg.sync_order = order;
        cfg.share_session_titles = titles;
        Ok(())
    })
    .await
}

/// Which account the menu bar number shows ("" = first card, "*" = lowest).
#[tauri::command]
async fn set_menu_bar_account(app: AppHandle, account: String) -> Result<(), String> {
    if account.len() > 200 {
        return Err("That isn't an account".into());
    }
    edit_config(&app, move |cfg| {
        cfg.menu_bar_account = account;
        Ok(())
    })
    .await
}

/// A pay-per-use account's own monthly limit in dollars; none (or 0) takes
/// it away, and the card shows money spent without a bar to empty.
#[tauri::command]
async fn set_spend_limit(app: AppHandle, window: tauri::Window, account: String, limit: Option<f64>) -> Result<(), String> {
    from_settings(&window)?;
    let limit = limit.filter(|l| *l > 0.0);
    if limit.is_some_and(|l| !l.is_finite() || l > 1_000_000.0) {
        return Err("Enter an amount in dollars, like 50".into());
    }
    edit_config(&app, move |cfg| {
        if !cfg.accounts.iter().any(|a| a.id == account && a.provider == "claude-api") {
            return Err("That isn't a pay-per-use account".into());
        }
        match limit {
            Some(l) => cfg.spend_limits.insert(account, (l * 100.0).round() / 100.0),
            None => cfg.spend_limits.remove(&account),
        };
        Ok(())
    })
    .await
}

/// How the cards show Claude's extra usage: money, percent or tokens.
#[tauri::command]
async fn set_extra_display(app: AppHandle, mode: String) -> Result<(), String> {
    if !config::EXTRA_DISPLAYS.contains(&mode.as_str()) {
        return Err("Choose money, percent or tokens".into());
    }
    edit_config(&app, move |cfg| {
        cfg.extra_display = mode;
        Ok(())
    })
    .await
}

/// Name untitled sessions with a small model (`stats::namer`).
#[tauri::command]
async fn set_model_titles(app: AppHandle, on: bool) -> Result<(), String> {
    edit_config(&app, move |cfg| {
        cfg.model_titles = on;
        Ok(())
    })
    .await
}

/// What my other computers call this one (empty = "Other computer").
#[tauri::command]
async fn set_device_name(app: AppHandle, name: String) -> Result<(), String> {
    config::check_name(&name)?;
    edit_config(&app, move |cfg| {
        cfg.device_name = config::clean_device_name(&name);
        Ok(())
    })
    .await
}

/// Another Claude config folder (`CLAUDE_CONFIG_DIR`): a second Claude login
/// on this computer. Its account appears once Claude Code has used it.
#[tauri::command]
async fn add_config_dir(app: AppHandle, window: tauri::Window, path: String) -> Result<(), String> {
    from_settings(&window)?;
    let path = path.trim().trim_matches('"').trim().to_string();
    if path.is_empty() {
        return Err("Type or paste a folder".into());
    }
    if !std::path::Path::new(&path).is_dir() {
        return Err("That folder doesn't exist".into());
    }
    edit_config(&app, move |cfg| {
        if !cfg.claude_config_dirs.contains(&path) {
            cfg.claude_config_dirs.push(path);
        }
        Ok(())
    })
    .await
}

#[tauri::command]
async fn remove_config_dir(app: AppHandle, window: tauri::Window, path: String) -> Result<(), String> {
    from_settings(&window)?;
    // Its hook would keep running with no way to undo it here.
    let home = hooks::home();
    let st = hooks::claude_status(&home, std::path::Path::new(&path), &hooks::hook_exe());
    if matches!(st.state.as_str(), "connected" | "outdated" | "python") {
        return Err("This folder's status line is connected: Undo it under Connections first".into());
    }
    edit_config(&app, move |cfg| {
        cfg.claude_config_dirs.retain(|p| *p != path);
        Ok(())
    })
    .await
}

/// `tknview hook ...` (see `hooks`): Some(exit code) when started as a hook.
pub fn run_hook() -> Option<i32> {
    hooks::run_from_args().or_else(guide::run_from_args).or_else(control::run_from_args)
}

/// Commands that change other apps' files or what the app may write only
/// answer the settings window.
fn from_settings(window: &tauri::Window) -> Result<(), String> {
    if window.label() == "settings" {
        Ok(())
    } else {
        Err("Only the settings window can do this".into())
    }
}

/// The config folders Connect may change: Claude Code's default folder,
/// the extra ones in settings that Claude Code has really used (they hold a
/// `.claude.json`), and Codex's. Nothing else, whatever the page asks for;
/// in a test run, only folders inside the test folder.
fn hook_targets(cfg: &Config) -> (std::path::PathBuf, Vec<std::path::PathBuf>, std::path::PathBuf) {
    let home = hooks::home();
    let mut claude = vec![hooks::default_claude_dir(&home)];
    for d in &cfg.claude_config_dirs {
        let p = std::path::PathBuf::from(d);
        let in_test = test_config_dir().map_or(true, |t| p.starts_with(t));
        if !claude.contains(&p) && p.join(".claude.json").is_file() && in_test {
            claude.push(p);
        }
    }
    let codex = hooks::codex_home(&home);
    (home, claude, codex)
}

#[derive(serde::Serialize)]
struct ConnectionsView {
    connections: Vec<hooks::Connection>,
    /// The hooks would run a development build (reconnect after installing).
    dev_build: bool,
    /// TKN View Dev: it doesn't connect anything (TKN View's hooks feed it).
    dev_app: bool,
    exe: String,
}

#[tauri::command]
fn get_connections(state: tauri::State<AppState>) -> ConnectionsView {
    let cfg = state.config.lock().unwrap().clone();
    let (home, claude, codex) = hook_targets(&cfg);
    let exe = hooks::hook_exe();
    let mut connections: Vec<hooks::Connection> = claude.iter().map(|d| hooks::claude_status(&home, d, &exe)).collect();
    connections.push(hooks::codex_status(&codex, &exe));
    let shown = exe.display().to_string();
    let dev_build = cfg!(debug_assertions) || shown.contains("target");
    ConnectionsView { connections, dev_build, dev_app: flavor::DEV, exe: shown }
}

/// Connect (`on`) or undo one hook. `dir` must be one of `hook_targets`.
#[tauri::command]
fn set_connection(state: tauri::State<AppState>, window: tauri::Window, tool: String, dir: String, on: bool) -> Result<String, String> {
    from_settings(&window)?;
    let cfg = state.config.lock().unwrap().clone();
    if cfg.demo && test_config_dir().is_none() {
        return Err("Connect is off with sample data (npm run demo)".into());
    }
    if flavor::DEV && on {
        return Err("TKN View Dev doesn't connect Claude Code or Codex: it shows what TKN View's connections save".into());
    }
    let (home, claude, codex) = hook_targets(&cfg);
    let exe = hooks::hook_exe();
    match tool.as_str() {
        "claude" => {
            let d = claude.into_iter().find(|d| d.display().to_string() == dir).ok_or("Unknown Claude config folder")?;
            if on { hooks::connect_claude(&home, &d, &exe) } else { hooks::disconnect_claude(&home, &d) }
        }
        "codex" if codex.display().to_string() == dir => {
            if on { hooks::connect_codex(&codex, &exe) } else { hooks::disconnect_codex(&codex) }
        }
        _ => Err("Unknown connection".into()),
    }
}

/// Async: creating a window from a synchronous command deadlocks on Windows.
#[tauri::command]
async fn open_settings(app: AppHandle) {
    show_settings(&app);
}

/// The settings window: made on first use, borderless like the panel; it
/// sizes and shows itself once its page has drawn (no white flash).
fn show_settings(app: &AppHandle) {
    show_window(app, "settings", "settings.html", &format!("{} settings", flavor::NAME));
}

/// A borderless window like the panel, made on first use; its page sizes and
/// shows it once drawn (no white flash).
fn show_window(app: &AppHandle, label: &str, page: &str, title: &str) {
    if let Some(w) = app.get_webview_window(label) {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
        return;
    }
    let built = tauri::WebviewWindowBuilder::new(app, label, tauri::WebviewUrl::App(page.into()))
        .title(title)
        .inner_size(460.0, 560.0)
        .resizable(false)
        .decorations(false)
        .transparent(true)
        .center()
        .visible(false)
        .build();
    #[cfg(target_os = "windows")]
    if let Ok(w) = &built {
        let _ = w.set_shadow(false); // same grey frame as the panel otherwise
    }
    if let (Ok(w), "settings") = (&built, label) {
        // Closing Settings cancels a Join waiting there.
        w.on_window_event(|e| {
            if let WindowEvent::Destroyed = e {
                joins(|j| j.cancel(None));
            }
        });
    }
}

/// "Report a bug / suggest a feature" (panel footer, tray menu).
#[tauri::command]
async fn open_feedback(app: AppHandle) {
    show_window(&app, "feedback", "feedback.html", "Report a bug or suggest a feature");
}

fn from_feedback(window: &tauri::Window) -> Result<(), String> {
    if window.label() == "feedback" { Ok(()) } else { Err("Only the feedback form can do this".into()) }
}

#[derive(serde::Serialize)]
struct FeedbackInfo {
    /// This build or test run can send reports itself.
    available: bool,
    /// The technical details, exactly as they would be sent.
    details: String,
    max_message: usize,
}

#[tauri::command]
fn feedback_info(state: tauri::State<AppState>, window: tauri::Window) -> Result<FeedbackInfo, String> {
    from_feedback(&window)?;
    let cfg = state.config.lock().unwrap().clone();
    let snap = state.snapshot.lock().unwrap().clone();
    let details = feedback::details(&cfg, &snap);
    feedback::remember_shown(&details);
    Ok(FeedbackInfo {
        available: feedback::endpoint(test_config_dir().is_some()).is_some(),
        details,
        max_message: feedback::MAX_MESSAGE,
    })
}

/// Send the report with the details `feedback_info` showed, as shown (kept
/// here, never taken from the page).
#[tauri::command]
async fn send_feedback(state: tauri::State<'_, AppState>, window: tauri::Window, kind: String, message: String, contact: String, include_details: bool) -> Result<u64, String> {
    from_feedback(&window)?;
    let url = feedback::endpoint(test_config_dir().is_some()).ok_or("This copy of the app can't send reports; use GitHub instead")?;
    let details = match include_details {
        true => Some(feedback::shown().ok_or("Close the form and open it again")?),
        false => None,
    };
    let body = feedback::body(&kind, &message, &contact, details.as_deref())?;
    feedback::send(&state.http, &url, &body).await
}

/// The public repo's new-issue page (builds without an inbox, or by choice).
#[tauri::command]
async fn open_issues(window: tauri::Window) -> Result<(), String> {
    from_feedback(&window)?;
    if test_config_dir().is_some() {
        return Ok(()); // test runs never open a browser
    }
    guide::open_with_system(feedback::ISSUES_URL)
}

/// The relay setup guide (from Settings → Sync).
#[tauri::command]
async fn open_sync_guide(app: AppHandle, window: tauri::Window) -> Result<(), String> {
    from_settings(&window)?;
    show_window(&app, "guide", "guide.html", "Set up your relay");
    Ok(())
}

fn from_guide(window: &tauri::Window) -> Result<(), String> {
    if window.label() == "guide" { Ok(()) } else { Err("Only the guide can do this".into()) }
}

/// Save the relay's files to Downloads and show the folder. Returns its path.
#[tauri::command]
async fn save_relay_files(window: tauri::Window) -> Result<String, String> {
    // (The same files: `tknview relay save`, for an AI assistant following the guide.)
    from_guide(&window)?;
    let dir = guide::relay_folder();
    guide::save_relay(&dir)?;
    if test_config_dir().is_none() {
        let _ = guide::open_with_system(&dir.to_string_lossy());
    }
    Ok(dir.to_string_lossy().to_string())
}

#[derive(serde::Serialize)]
struct GuideInfo {
    /// This program, for the AI assistant's instructions.
    exe: String,
    /// Where the relay's files are saved.
    folder: String,
    windows: bool,
}

#[tauri::command]
fn guide_info() -> GuideInfo {
    GuideInfo {
        exe: hooks::hook_exe().to_string_lossy().to_string(),
        folder: guide::relay_folder().to_string_lossy().to_string(),
        windows: cfg!(windows),
    }
}

/// Open one of the guide's fixed pages (never an address from the page).
#[tauri::command]
async fn open_guide_link(window: tauri::Window, name: String) -> Result<(), String> {
    from_guide(&window)?;
    let url = guide::link(&name).ok_or("Unknown page")?;
    if test_config_dir().is_some() {
        return Ok(()); // test runs never open a browser
    }
    guide::open_with_system(url)
}

#[tauri::command]
fn quit(app: AppHandle) {
    app.exit(0);
}

/// Tests (`tests/e2e`) point the app at a throwaway folder with
/// `TKN_CONFIG_DIR`, so they never read or change the real settings. Such a
/// run always uses sample data (no login, provider or relay), and refuses
/// to start on the real settings folder (`check_test_isolation`).
fn test_config_dir() -> Option<std::path::PathBuf> {
    std::env::var_os("TKN_CONFIG_DIR").filter(|v| !v.is_empty()).map(Into::into)
}

fn config_dir(app: &AppHandle) -> Result<std::path::PathBuf, String> {
    match test_config_dir() {
        Some(d) => Ok(d),
        None => app.path().app_config_dir().map_err(|e| e.to_string()),
    }
}

fn check_test_isolation(app: &AppHandle) -> Result<(), String> {
    let Some(dir) = test_config_dir() else { return Ok(()) };
    let real = app.path().app_config_dir().map_err(|e| e.to_string())?;
    let same = match (dir.canonicalize(), real.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => dir == real,
    };
    if same || !dir.is_dir() {
        return Err(format!("TKN_CONFIG_DIR must be an existing throwaway folder, not the real settings: {}", dir.display()));
    }
    // Only a throwaway folder in the temp folder, with sample data: the
    // test-only switches can't be turned on in everyday use.
    if config::test_dir().is_none() {
        return Err(format!("TKN_CONFIG_DIR must be a folder inside the temp folder, with TKN_DEMO=1: {}", dir.display()));
    }
    Ok(())
}

/// Sample accounts are never written into the real settings file.
fn may_save(cfg: &Config) -> bool {
    !cfg.demo || test_config_dir().is_some()
}

/// Read the sources that are due, add newly seen accounts to the config,
/// and send the merged snapshot to the panel.
async fn refresh(app: &AppHandle) {
    let state = app.state::<AppState>();
    *state.last_refresh.lock().unwrap() = Some(Instant::now());
    let mut cfg = state.config.lock().unwrap().clone();
    let mut store = state.store.lock().await;
    // What Stats learned (extra usage as a share or as tokens), for the cards and the sync.
    stats_app::estimates(app, &mut store);
    // Paused (or the dev app while TKN View checks): only what's on this
    // computer is read; nothing goes to a provider or the sync.
    let paused = control::pause_reason(cfg.paused, cfg.demo);
    if cfg.demo {
        store.put_demo();
        if test_config_dir().is_some() {
            // Test runs: pay-per-use spend the test's own hook wrote, in its fake home.
            for rec in providers::push_files::read_spend_in(&hooks::home().join(".tknview").join("spend")) {
                store.put_spend(rec, "test");
            }
            // And Claude Code's saved /usage result there (extra usage).
            if let Some(r) = providers::claude_cache::read(&hooks::home().join(".claude.json")) {
                store.put(r);
            }
        } else {
            store.put_spend(providers::demo::spend(), "demo");
            store.put(providers::demo::extra_reading());
        }
        // Test runs sync their sample numbers (only through a local relay
        // or a folder inside their test folder), so two copies of the app
        // can be tested syncing for real.
        if test_config_dir().is_some() && paused.is_none() {
            let mut relay = state.relay.lock().await;
            let now_cfg = state.config.lock().unwrap().clone();
            relay.sync(&now_cfg, &mut store, &state.http, true).await;
        }
    } else if paused.is_some() {
        store.read_local(&cfg);
    } else if let Some(_turn) = control::take_turn(ensure_main_lock(app)).await {
        // `_turn` lives to the end of this block: the other app waits meanwhile.
        store.read_local(&cfg);
        let idle = user_idle::UserIdle::get_time().map(|t| t.as_seconds()).unwrap_or(0);
        let active = idle < config::IDLE_PAUSE_SECONDS;
        if store.codex_due(active) {
            store.read_codex().await;
        }
        // Latest settings (a Share box may have changed during the reads),
        // read after taking the sync lock: a Setup / Join / Stop that held it
        // has already saved where this computer syncs.
        let mut relay = state.relay.lock().await;
        let now_cfg = state.config.lock().unwrap().clone();
        relay.sync(&now_cfg, &mut store, &state.http, active).await;
    } else {
        store.read_local(&cfg); // the other app's turn: nothing leaves this computer
    }

    // Newly seen accounts and the other computers' renames / order go into
    // the live config (settings may have changed it while we were reading).
    // Sample accounts (demo) live in memory only, unless a test folder is set.
    let found = providers::new_accounts(&cfg, &store);
    let (incoming, clash) = {
        let mut r = state.relay.lock().await;
        let stats_in = std::mem::take(&mut r.stats_in);
        // Stats wait for sync to be set up and not paused; no note otherwise.
        let note = if providers::relay::Target::of(&cfg).is_some() { r.stats_note.clone() } else { None };
        stats_app::receive(app, stats_in, r.tag_key, note, &cfg.device_id);
        (r.incoming.take(), std::mem::take(&mut r.clash))
    };
    {
        let mut live = state.config.lock().unwrap();
        let mut changed = providers::adopt(&mut live, found);
        if clash {
            // Another computer uses this id (a copied settings file): this
            // one takes a new id. The other keeps the old one.
            live.device_id = config::new_device_id();
            changed = true;
        }
        changed |= providers::mark_local(&mut live, &store);
        if let Some(p) = incoming {
            changed |= providers::relay::apply_prefs(&mut live, &p);
        }
        if changed {
            if may_save(&live) {
                if let Ok(dir) = config_dir(app) {
                    let _ = live.save(dir);
                }
            }
            let _ = app.emit("settings-changed", ());
        }
        cfg = live.clone();
    }
    let seen = providers::seen_on(&store);
    let seen_changed = {
        let mut cached = state.seen_on.lock().unwrap();
        let changed = *cached != seen;
        *cached = seen;
        changed
    };
    if seen_changed {
        let _ = app.emit("settings-changed", ()); // "From <computer>" in settings
    }
    // Published while still holding the store, like `republish`, so a
    // settings change made meanwhile is never overwritten by older cards.
    stats_app::record(app, &store);
    let mut snap = providers::build_snapshot(&cfg, &store);
    snap.sync_error = state.relay.lock().await.last_error.clone();
    snap.paused = paused;
    update_tray_title(app, &snap, &cfg);
    *state.snapshot.lock().unwrap() = snap;
    emit_snapshot(app);
    drop(store);
}

/// The chosen account's lower window next to the icon on macOS, and in
/// the tooltip (`menubar`).
fn update_tray_title(app: &AppHandle, snap: &Snapshot, cfg: &Config) {
    let Some(tray) = app.tray_by_id(TRAY_ID) else { return };
    let shown = menubar::pick(snap, &cfg.menu_bar_account);
    let title = match (cfg.menu_bar_percent, &shown) {
        (true, Some(s)) => Some(s.title()),
        _ => None,
    };
    let _ = tray.set_title(title);
    let name = flavor::NAME;
    // The number is a menu bar thing (macOS); the Windows tray shows only
    // the icon, and its tooltip only the name (and whether it's paused).
    #[cfg(not(target_os = "macos"))]
    let shown: Option<menubar::Shown> = None;
    let _ = tray.set_tooltip(Some(match (&snap.paused, shown) {
        (Some(why), _) => format!("{name}: {}", why.to_lowercase()),
        (None, Some(s)) => format!("{name}: {}", s.tooltip()),
        (None, None) => name.to_string(),
    }));
}

fn toggle_panel(app: &AppHandle) {
    let Some(win) = app.get_webview_window("panel") else { return };
    if win.is_visible().unwrap_or(false) {
        if is_pinned(app) {
            let _ = win.set_focus(); // locked: only the lock button closes it
        } else {
            let _ = win.hide();
        }
        return;
    }
    let just_hidden = app
        .state::<AppState>()
        .last_blur_hide
        .lock()
        .unwrap()
        .map_or(false, |t| t.elapsed() < Duration::from_millis(300));
    if just_hidden {
        return;
    }
    place_panel(&win);
    let _ = win.show();
    let _ = win.set_focus();
    let _ = app.emit("panel-shown", ());
}

/// Put the panel next to the tray icon, fully inside the screen's work area
/// (the screen minus the taskbar / menu bar). macOS: below the menu bar icon.
/// Windows: above the tray (the positioner flips it below for a top taskbar).
/// (Placed below the tray, the panel opened mostly off the bottom of the
/// screen.)
///
/// The positioner works in the scale of the display the (hidden) panel is
/// on now. With displays of different scales, a panel last shown on another
/// one lands in the wrong spot; the first pass at least brings it onto the
/// tray's display, so a second pass from there is right. Logged when the
/// second pass moves it (`panel-place`), to see how often.
/// screen and two 1x screens): the panel opened at a random spot after a
/// while; a second click put it back.
fn place_panel(win: &tauri::WebviewWindow) {
    bring_onto_a_display(win);
    let monitor_of = |w: &tauri::WebviewWindow| w.current_monitor().ok().flatten().map(|m| (m.position().x, m.position().y, m.scale_factor()));
    let before = monitor_of(win);
    place_panel_once(win);
    let first = win.outer_position().ok();
    let after = monitor_of(win);
    place_panel_once(win);
    let second = win.outer_position().ok();
    if first != second || before != after {
        let p = |o: Option<tauri::PhysicalPosition<i32>>| o.map(|p| vec![p.x, p.y]);
        reqlog::record("", "panel-place", serde_json::json!({
            "first": p(first),
            "second": p(second),
            "display_changed": before != after,
        }));
    }
}

/// A panel left on a display that has since been unplugged is on no
/// display at all; the positioner then can't place it (it measures from
/// the window's own display) and it opens off-screen. Move it onto the
/// tray icon's display first (else the main one); logged as
/// `panel-rescued`.
/// external screen was unplugged, clicking the icon or "Show usage" did
/// nothing; the panel was at (-639, -383), on no display.
fn bring_onto_a_display(win: &tauri::WebviewWindow) {
    if matches!(win.current_monitor(), Ok(Some(_))) {
        return;
    }
    let app = win.app_handle();
    let tray_point = app
        .tray_by_id(TRAY_ID)
        .and_then(|t| t.rect().ok().flatten())
        .map(|r| r.position.to_physical::<f64>(1.0));
    let monitor = tray_point
        .and_then(|p| win.monitor_from_point(p.x, p.y).ok().flatten())
        .or_else(|| win.primary_monitor().ok().flatten());
    let Some(m) = monitor else { return };
    let to = *m.position();
    let from = win.outer_position().ok().map(|p| vec![p.x, p.y]);
    let _ = win.set_position(to);
    reqlog::record("", "panel-rescued", serde_json::json!({ "from": from, "to": [to.x, to.y] }));
}

fn place_panel_once(win: &tauri::WebviewWindow) {
    #[cfg(target_os = "macos")]
    let _ = win.move_window(Position::TrayBottomCenter);
    #[cfg(not(target_os = "macos"))]
    let _ = win.move_window(Position::TrayCenter);
    let (Ok(Some(monitor)), Ok(pos), Ok(size)) = (win.current_monitor(), win.outer_position(), win.outer_size()) else {
        return;
    };
    let area = monitor.work_area();
    let (left, top) = (area.position.x, area.position.y);
    let right = left + area.size.width as i32 - size.width as i32;
    let bottom = top + area.size.height as i32 - size.height as i32;
    let x = pos.x.min(right).max(left);
    let y = pos.y.min(bottom).max(top);
    if (x, y) != (pos.x, pos.y) {
        let _ = win.set_position(tauri::PhysicalPosition::new(x, y));
    }
}

/// The poll interval with +/-10% random variation, so checks don't land on
/// an exact, machine-like beat.
fn jittered(secs: u64) -> Duration {
    let mut b = [0u8; 2];
    let _ = getrandom::fill(&mut b);
    let r = u16::from_le_bytes(b) as f64 / u16::MAX as f64; // 0..=1
    Duration::from_secs_f64(secs as f64 * (0.9 + 0.2 * r))
}

/// Name macOS saves the menu bar icon's position under (in this app's defaults).
const TRAY_AUTOSAVE: &str = if flavor::DEV { "TKNViewDev" } else { "TKNView" };

/// Tray icons; TKN View Dev's carry a dot (tools/make_icons.py).
#[cfg(all(target_os = "macos", not(feature = "dev-app")))]
const TRAY_MONO: &[u8] = include_bytes!("../icons/tray.png");
#[cfg(all(target_os = "macos", feature = "dev-app"))]
const TRAY_MONO: &[u8] = include_bytes!("../icons-dev/tray.png");
#[cfg(all(not(target_os = "macos"), not(feature = "dev-app")))]
const TRAY_COLOR: &[u8] = include_bytes!("../icons/tray-color.png");
#[cfg(all(not(target_os = "macos"), feature = "dev-app"))]
const TRAY_COLOR: &[u8] = include_bytes!("../icons-dev/tray-color.png");

/// Updates: what Settings and the panel show (also sent as "update").
#[tauri::command]
fn get_update(app: AppHandle) -> update::UpdateView {
    update::view(&app)
}

/// Settings' Check now (works while paused: it asks GitHub, not a provider).
#[tauri::command]
async fn check_update(app: AppHandle) -> update::UpdateView {
    update::check(&app, true).await;
    update::view(&app)
}

/// Install the update found by the last check, then restart.
#[tauri::command]
async fn install_update(app: AppHandle) -> Result<(), String> {
    update::install(&app).await
}

/// What the panel needs to know about this app.
#[derive(serde::Serialize, Clone)]
struct AppInfo {
    name: &'static str,
    dev: bool,
    paused: bool,
}

#[tauri::command]
fn app_info(state: tauri::State<AppState>) -> AppInfo {
    AppInfo { name: flavor::NAME, dev: flavor::DEV, paused: state.config.lock().unwrap().paused }
}

/// Pause button (panel, tray menu) and `tknview pause | resume`.
#[tauri::command]
async fn set_paused_cmd(app: AppHandle, paused: bool) {
    set_paused(&app, paused).await;
}

async fn set_paused(app: &AppHandle, on: bool) {
    let _ = save_config(app, |c| {
        c.paused = on;
        Ok(())
    });
    apply_pause(app);
    republish(app).await;
    if !on {
        refresh(app).await; // back to checking now, not at the next tick
    }
}

/// TKN View: hold the "checking" lock (taken again if it was lost); true if held.
fn ensure_main_lock(app: &AppHandle) -> bool {
    if flavor::DEV {
        return false;
    }
    let state = app.state::<AppState>();
    let mut lock = state.main_active.lock().unwrap();
    if lock.is_none() {
        *lock = control::hold(&control::main_active_path());
    }
    lock.is_some()
}

/// Make the lock, tray menu and panel match the saved pause state.
fn apply_pause(app: &AppHandle) {
    let state = app.state::<AppState>();
    let (paused, demo) = {
        let c = state.config.lock().unwrap();
        (c.paused, c.demo)
    };
    {
        // Only TKN View, and only while it really checks, tells the dev app to wait.
        let mut lock = state.main_active.lock().unwrap();
        if paused || demo || flavor::DEV {
            *lock = None;
        } else if lock.is_none() {
            *lock = control::hold(&control::main_active_path());
        }
    }
    if let Some(item) = state.pause_item.lock().unwrap().as_ref() {
        let _ = item.set_text(if paused { "Resume checks" } else { "Pause checks" });
    }
    let _ = app.emit("app-info", app_info(app.state::<AppState>()));
}

/// Ask macOS for a spot near the right of the menu bar on first launch: new
/// icons otherwise land on the far left, where a full bar hides them behind the
/// notch. The value is the distance from the right edge in points; 250 sits just
/// left of the system icons (Control Center, Wi-Fi, battery, input menu). Only
/// written when no position is saved, so a later ⌘-drag by the user wins.
#[cfg(target_os = "macos")]
fn seed_tray_position() {
    use objc2_foundation::{NSString, NSUserDefaults};
    let defaults = NSUserDefaults::standardUserDefaults();
    let pos = NSString::from_str(&format!("NSStatusItem Preferred Position {TRAY_AUTOSAVE}"));
    if defaults.objectForKey(&pos).is_none() {
        defaults.setDouble_forKey(250.0, &pos);
    }
    // The app has no other way to show its icon again, so never stay removed.
    let visible = NSString::from_str(&format!("NSStatusItem Visible {TRAY_AUTOSAVE}"));
    if defaults.objectForKey(&visible).is_some() && !defaults.boolForKey(&visible) {
        defaults.removeObjectForKey(&visible);
    }
}

pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_positioner::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(update::UpdateState::default())
        .invoke_handler(tauri::generate_handler![
            stats_app::open_stats,
            stats_app::get_stats,
            stats_app::report_outline,
            stats_app::export_report,
            stats_app::report_data,
            stats_app::report_drawn,
            stats_app::show_export,
            get_snapshot,
            refresh_now,
            quit,
            set_pinned,
            get_settings,
            sync_setup,
            sync_join,
            sync_pair,
            sync_unpair,
            sync_stop,
            open_sync_guide,
            save_relay_files,
            guide_info,
            choose_folder,
            sync_pair_status,
            sync_join_cancel,
            open_guide_link,
            update_account,
            set_order,
            set_sync,
            set_model_titles,
            set_menu_bar_account,
            set_extra_display,
            set_spend_limit,
            set_device_name,
            get_connections,
            set_connection,
            add_config_dir,
            remove_config_dir,
            open_settings,
            open_feedback,
            feedback_info,
            send_feedback,
            open_issues,
            app_info,
            set_paused_cmd,
            get_update,
            check_update,
            install_update
        ])
        .setup(|app| {
            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Accessory); // no Dock icon

            // A test run (TKN_CONFIG_DIR) logs into its own folder, never
            // next to the installed app's log.
            reqlog::init(match test_config_dir() {
                Some(d) => d.join("logs"),
                None => app.path().app_log_dir()?,
            });
            check_test_isolation(app.handle())?;
            let mut cfg = Config::load_or_create(config_dir(app.handle())?);
            if test_config_dir().is_some() {
                cfg.demo = true; // test runs never read real sources
            }
            let empty = Snapshot {
                paused: None,
                updated_at: None,
                poll_seconds: cfg.poll_seconds,
                thresholds: Thresholds { green: cfg.green_above, red: cfg.red_below },
                accounts: vec![],
                sync_error: None,
                device_name: None,
                extra_display: cfg.extra_display.clone(),
            };
            app.manage(AppState {
                config: Mutex::new(cfg),
                snapshot: Mutex::new(empty),
                last_blur_hide: Mutex::new(None),
                store: tokio::sync::Mutex::new(providers::Store::default()),
                relay: tokio::sync::Mutex::new(providers::relay::RelayState::with_state_file(
                    config_dir(app.handle()).ok().map(|d| d.join("sync-state.json")),
                )),
                // Relay only. No redirects: a redirect could carry a key or
                // numbers to another address.
                http: reqwest::Client::builder()
                    .redirect(reqwest::redirect::Policy::none())
                    .user_agent(concat!("tknview/", env!("CARGO_PKG_VERSION")))
                    .build()
                    .expect("http client"),
                last_refresh: Mutex::new(None),
                pinned: Mutex::new(false),
                seen_on: Mutex::new(Default::default()),
                main_active: Mutex::new(None),
                running: Mutex::new(None),
                pause_item: Mutex::new(None),
            });
            // One copy per settings folder (a second one would check twice
            // and answer `tknview pause` twice). A copy that is just closing
            // may still hold it for a moment.
            let dir = config_dir(app.handle())?;
            let running = (0..30).find_map(|_| {
                control::hold(&dir.join(control::RUNNING)).or_else(|| {
                    std::thread::sleep(Duration::from_millis(100));
                    None
                })
            });
            if running.is_none() {
                eprintln!("{} is already running", flavor::NAME);
                std::process::exit(0);
            }
            *app.state::<AppState>().running.lock().unwrap() = running;
            let _ = std::fs::remove_file(dir.join(control::REQUEST)); // a leftover from before
            let _ = std::fs::remove_file(dir.join(control::ANSWER));

            // Right-click menu.
            let open = MenuItem::with_id(app, "open", "Show usage", true, None::<&str>)?;
            let refresh_item = MenuItem::with_id(app, "refresh", "Refresh now", true, None::<&str>)?;
            let pause_item = MenuItem::with_id(app, "pause", "Pause checks", true, None::<&str>)?;
            let settings_item = MenuItem::with_id(app, "settings", "Settings…", true, None::<&str>)?;
            let config_item = MenuItem::with_id(app, "config", "Open settings file", true, None::<&str>)?;
            let log_item = MenuItem::with_id(app, "log", "Open request log", true, None::<&str>)?;
            let feedback_item = MenuItem::with_id(app, "feedback", "Report a bug or suggest a feature…", true, None::<&str>)?;
            let quit_item = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
            let sep = PredefinedMenuItem::separator(app)?;
            let menu = Menu::with_items(app, &[&open, &refresh_item, &pause_item, &settings_item, &config_item, &log_item, &feedback_item, &sep, &quit_item])?;

            #[cfg(target_os = "macos")]
            seed_tray_position();
            let tray = TrayIconBuilder::with_id(TRAY_ID).autosave_name(TRAY_AUTOSAVE);
            // macOS: mono template, tinted by the system for light/dark menu bars.
            #[cfg(target_os = "macos")]
            let tray = tray.icon_templated(tauri::image::Image::from_bytes(TRAY_MONO)?);
            // Windows: the colour logo (a black template is invisible on a dark taskbar).
            #[cfg(not(target_os = "macos"))]
            let tray = tray.icon(tauri::image::Image::from_bytes(TRAY_COLOR)?);
            tray
                .tooltip(flavor::NAME)
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "open" => toggle_panel(app),
                    "refresh" => {
                        let app = app.clone();
                        tauri::async_runtime::spawn(async move { refresh(&app).await });
                    }
                    "settings" => show_settings(app),
                    "feedback" => show_window(app, "feedback", "feedback.html", "Report a bug or suggest a feature"),
                    "pause" => {
                        let app = app.clone();
                        tauri::async_runtime::spawn(async move {
                            let on = !app.state::<AppState>().config.lock().unwrap().paused;
                            set_paused(&app, on).await;
                        });
                    }
                    "config" => {
                        if let Ok(dir) = config_dir(app) {
                            let path = Config::path(dir);
                            #[cfg(target_os = "macos")]
                            let _ = std::process::Command::new("open").arg("-t").arg(&path).spawn();
                            #[cfg(target_os = "windows")]
                            let _ = std::process::Command::new("notepad").arg(&path).spawn();
                        }
                    }
                    "log" => {
                        if let Some(path) = reqlog::path() {
                            #[cfg(target_os = "macos")]
                            let _ = std::process::Command::new("open").arg("-a").arg("Console").arg(&path).spawn();
                            #[cfg(target_os = "windows")]
                            let _ = std::process::Command::new("notepad").arg(&path).spawn();
                        }
                    }
                    "quit" => app.exit(0),
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    tauri_plugin_positioner::on_tray_event(tray.app_handle(), &event);
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        toggle_panel(tray.app_handle());
                    }
                })
                .build(app)?;

            // Hide the panel when it loses focus, like a native menu. The panel
            // sizes itself to its content after opening: re-place it then, so
            // it stays anchored to the tray and on screen.
            if let Some(win) = app.get_webview_window("panel") {
                // Windows 10 draws the system shadow of a borderless window as a
                // grey, square-cornered frame around the rounded panel.
                #[cfg(target_os = "windows")]
                let _ = win.set_shadow(false);
                let handle = app.handle().clone();
                win.on_window_event(move |e| {
                    if let WindowEvent::Resized(_) = e {
                        if let Some(w) = handle.get_webview_window("panel") {
                            if w.is_visible().unwrap_or(false) && !is_pinned(&handle) {
                                place_panel(&w);
                            }
                        }
                    }
                    if let WindowEvent::Focused(false) = e {
                        if is_pinned(&handle) {
                            return; // locked open
                        }
                        if let Some(w) = handle.get_webview_window("panel") {
                            let _ = w.hide();
                        }
                        *handle.state::<AppState>().last_blur_hide.lock().unwrap() = Some(Instant::now());
                    }
                });
            }

            *app.state::<AppState>().pause_item.lock().unwrap() = Some(pause_item);
            apply_pause(app.handle());

            // `tknview pause | resume`: a request file, looked for every second.
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                loop {
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    let Ok(dir) = config_dir(&handle) else { continue };
                    let req = dir.join(control::REQUEST);
                    let Ok(what) = std::fs::read_to_string(&req) else { continue };
                    match what.trim() {
                        "pause" => set_paused(&handle, true).await,
                        "resume" => set_paused(&handle, false).await,
                        "update" => {
                            let answer = update::from_cli(&handle).await;
                            let _ = std::fs::write(dir.join(control::ANSWER), answer);
                        }
                        _ => {}
                    }
                    let _ = std::fs::remove_file(&req); // answered (after saving)
                }
            });

            // Refresh loop: local files are free to read, so tick often;
            // provider checks inside `refresh` keep their own schedule.
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                loop {
                    refresh(&handle).await;
                    tokio::time::sleep(jittered(TICK_SECONDS)).await;
                }
            });
            update::start(app.handle());
            stats_app::start(app.handle());
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running the app");
}

#[cfg(test)]
mod tests {
    use super::JoinAttempts;

    #[test]
    fn a_cancel_that_arrives_before_its_join_still_counts() {
        // A Cancel pressed during a redraw can reach the app first.
        let mut j = JoinAttempts::default();
        j.cancel(Some("a1"));
        assert!(!j.start("a1"), "cancelled before it started");
        assert!(j.start("a2"));
        assert!(j.wanted("a2"));
        // Closing Settings (or Setup / Stop) cancels the current one.
        j.cancel(None);
        assert!(!j.wanted("a2"));
        // A newer Join replaces an older one still waiting.
        assert!(j.start("a3"));
        assert!(j.start("a4"));
        assert!(!j.wanted("a3") && j.wanted("a4"));
    }
}
