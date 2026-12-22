//! Sync through the user's own relay (`relay/`, a Cloudflare Worker).
//! This computer PUTs what it saw locally; it GETs what the others saw.
//! Sent per account: opaque id, label, provider, plan and the numbers; plus
//! the user's renames and card order when those are synced (`Prefs`).
//! Also the computer's name, but only one the user typed in settings
//! (user request 2026-12-11), never the hostname.
//! Never sent: e-mails, logins, prompts, the computer's own (host) name.

use super::{Reading, Remote, Store, Used};
use crate::config::Config;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::time::{Duration, Instant};

/// Same names in the macOS Keychain (service / account) and in Windows
/// Credential Manager (generic credential: target name / user name; Windows
/// looks up by target only, so the user name isn't checked there).
const KEY_SERVICE: &str = if crate::flavor::DEV { "TKN View Dev relay-key" } else { "TKN View relay-key" };
/// A random value that tells this installation apart (see `install_secret`).
const INSTALL_SERVICE: &str = if crate::flavor::DEV { "TKN View Dev install" } else { "TKN View install" };
#[cfg_attr(not(any(target_os = "macos", target_os = "windows")), allow(dead_code))]
const KEY_ACCOUNT: &str = "relay";
#[cfg(target_os = "macos")]
const MISSING_KEY: &str = "Sync key not found in the Keychain";
#[cfg(target_os = "windows")]
const MISSING_KEY: &str = "Sync key not found in Credential Manager";
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
const MISSING_KEY: &str = "Sync key not found";
/// Unchanged numbers are re-sent this often (keeps "last seen" honest).
const PUSH_HEARTBEAT: Duration = Duration::from_secs(300);
/// Changed numbers go out at most this often.
const PUSH_FLOOR: Duration = Duration::from_secs(15);
const PULL_ACTIVE: Duration = Duration::from_secs(60);
const PULL_IDLE: Duration = Duration::from_secs(300);
const MAX_BACKOFF: Duration = Duration::from_secs(15 * 60);
/// Stats go and come this often (test runs: every few seconds).
const STATS_EVERY: Duration = Duration::from_secs(5 * 60);
const STATS_EVERY_TEST: Duration = Duration::from_secs(5);
/// A relay without the stats route is asked again after this long.
const STATS_OLD_RELAY_WAIT: Duration = Duration::from_secs(60 * 60);
pub const STATS_OLD_RELAY: &str = "Your sync server doesn't take stats yet: it needs an update (Settings → Sync → the relay guide). Live numbers sync as before.";

/// Builds this computer's stats message for the others (from the settings
/// and the key for project tags), or None when there's nothing to say.
pub type StatsSource = std::sync::Arc<dyn Fn(&Config, &[u8; 32]) -> Option<serde_json::Value> + Send + Sync>;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SharedWindow {
    pub used_percent: f64,
    pub resets_at: Option<i64>,
    /// The limit grew inside this window then (older versions leave it out).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raised_at: Option<i64>,
}

impl From<&Used> for SharedWindow {
    fn from(u: &Used) -> Self {
        SharedWindow { used_percent: u.used_percent, resets_at: u.resets_at.map(|t| t.timestamp()), raised_at: u.raised_at.map(|t| t.timestamp()) }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SharedAccount {
    pub id: String,
    pub label: String,
    pub provider: String,
    pub plan: Option<String>,
    /// Codex's banked free resets (older versions leave it out).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub free_resets: Option<crate::model::FreeResets>,
    /// Claude's extra usage, on or off (older versions leave it out).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extra: Option<crate::model::Extra>,
    /// Unix seconds, on the sending computer's clock.
    pub observed_at: i64,
    pub session: Option<SharedWindow>,
    pub weekly: Option<SharedWindow>,
}

/// Renames and card order, sent so the other computers can follow them.
/// Each carries its version: when it was made (`at`, unix seconds) and on
/// which computer (`by`, a `device_id`). The higher (at, by) wins; the same
/// edit relayed again has the same version and is never re-applied.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Prefs {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<SharedLabel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order: Option<SharedOrder>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SharedLabel {
    pub id: String,
    pub label: String,
    pub at: i64,
    #[serde(default)]
    pub by: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SharedOrder {
    pub ids: Vec<String>,
    pub at: i64,
    #[serde(default)]
    pub by: String,
}

/// Is version (at, by) newer than (cur_at, cur_by)? No clamping to "now":
/// re-clamping a fast clock's edit on every pull made it apply again and
/// again.
fn newer(at: i64, by: &str, cur_at: i64, cur_by: &str) -> bool {
    (at, by) > (cur_at, cur_by)
}

/// Accounts whose names / position this computer may tell the others
/// about: not removed, and shared (remote-only accounts always are).
fn outbound(a: &crate::config::Account) -> bool {
    !a.hidden && a.share
}

/// What this computer sends: only renames made HERE (each computer speaks
/// for its own edits; others' edits reach everyone from their own computer),
/// of accounts it shares, never a name with an e-mail in it; the order only
/// when "Sync order" is on and it was set here, with only shared, not
/// removed accounts this computer knows.
pub fn prefs_of(cfg: &Config) -> Prefs {
    let mine = |by: &str| !by.is_empty() && by == cfg.device_id;
    let labels = if cfg.sync_names {
        cfg.accounts
            .iter()
            .filter(|a| outbound(a) && a.label_at > 0 && mine(&a.label_by) && !crate::config::has_email(&a.label))
            .map(|a| SharedLabel { id: a.id.clone(), label: a.label.clone(), at: a.label_at, by: a.label_by.clone() })
            .collect()
    } else {
        vec![]
    };
    let order = (cfg.sync_order && cfg.order_at > 0 && mine(&cfg.order_by) && !cfg.order_ids.is_empty()).then(|| {
        let public: Vec<&str> = cfg.accounts.iter().filter(|a| outbound(a)).map(|a| a.id.as_str()).collect();
        SharedOrder {
            ids: cfg.order_ids.iter().filter(|id| public.contains(&id.as_str())).cloned().collect(),
            at: cfg.order_at,
            by: cfg.order_by.clone(),
        }
    });
    Prefs { labels, order }
}

/// Everything one push sends (without `sent_at`): also used to see whether
/// anything changed since the last push.
pub fn payload(cfg: &Config, store: &Store) -> serde_json::Value {
    let mut body = json!({
        "v": 1,
        "accounts": super::shareable(cfg, store),
        "prefs": prefs_of(cfg),
        // Settings on the other computers flag an older or newer version.
        "app": crate::update::CURRENT,
    });
    let name = crate::config::clean_device_name(&cfg.device_name);
    if !name.is_empty() && !crate::config::has_email(&name) {
        body["device_name"] = json!(name);
    }
    body
}

/// Keep the newest of each rename and of the order across computers.
fn merge(into: &mut Prefs, from: Prefs) {
    for l in from.labels {
        match into.labels.iter_mut().find(|x| x.id == l.id) {
            Some(x) if !newer(l.at, &l.by, x.at, &x.by) => {}
            Some(x) => *x = l,
            None => into.labels.push(l),
        }
    }
    if let Some(o) = from.order {
        if into.order.as_ref().map_or(true, |x| newer(o.at, &o.by, x.at, &x.by)) {
            into.order = Some(o);
        }
    }
}

/// Apply the other computers' renames / order if they are newer than ours
/// and syncing them is on. Returns whether the config changed.
pub fn apply_prefs(cfg: &mut Config, p: &Prefs) -> bool {
    let mut changed = false;
    if cfg.sync_names {
        for l in &p.labels {
            if crate::config::has_email(&l.label) {
                continue;
            }
            let (Some(acc), Some(label)) =
                (cfg.accounts.iter_mut().find(|a| a.id == l.id), crate::config::clean_label(&l.label))
            else {
                continue;
            };
            // Same version but different text: the same computer re-sent its
            // edit (e.g. sharing changed); only that computer sends it.
            let same_edit_changed = (l.at, l.by.as_str()) == (acc.label_at, acc.label_by.as_str()) && acc.label != label;
            if newer(l.at, &l.by, acc.label_at, &acc.label_by) || same_edit_changed {
                acc.label = label;
                acc.label_at = l.at;
                acc.label_by = l.by.clone();
                changed = true;
            }
        }
    }
    if let (true, Some(o)) = (cfg.sync_order, &p.order) {
        let same_edit_changed = (o.at, o.by.as_str()) == (cfg.order_at, cfg.order_by.as_str()) && o.ids != cfg.order_ids;
        if newer(o.at, &o.by, cfg.order_at, &cfg.order_by) || same_edit_changed {
            cfg.order_ids = o.ids.clone();
            cfg.order_at = o.at;
            cfg.order_by = o.by.clone();
            cfg.apply_order();
            changed = true;
        }
    }
    changed
}

/// Where this computer syncs: a relay address or a shared folder.
pub enum Target {
    Relay(String),
    Folder(std::path::PathBuf),
}

impl Target {
    pub fn of(cfg: &Config) -> Option<Target> {
        let base = cfg.relay_url.trim().trim_end_matches('/');
        if !base.is_empty() {
            return Some(Target::Relay(base.to_string()));
        }
        let folder = cfg.sync_folder.trim();
        (!folder.is_empty()).then(|| Target::Folder(folder.into()))
    }

    /// What an unfinished Stop remembers (`Config::stop_unfinished`).
    pub fn unfinished(&self) -> String {
        match self {
            Target::Relay(b) => format!("relay {b}"),
            Target::Folder(d) => format!("folder {}", d.display()),
        }
    }

    pub fn from_unfinished(s: &str) -> Option<Target> {
        match s.split_once(' ')? {
            ("relay", b) if !b.is_empty() => Some(Target::Relay(b.to_string())),
            ("folder", d) if !d.is_empty() => Some(Target::Folder(d.into())),
            _ => None,
        }
    }

    /// A local relay, or a folder inside the test folder.
    pub fn is_local_for_tests(&self) -> bool {
        match self {
            // Parsed, not by prefix ("http://127.0.0.1:1@elsewhere" isn't local).
            Target::Relay(b) => reqwest::Url::parse(b).is_ok_and(|u| {
                u.scheme() == "http" && matches!(u.host_str(), Some("127.0.0.1" | "localhost")) && u.port().is_some() && u.username().is_empty() && u.password().is_none()
            }),
            Target::Folder(d) => super::folder::in_temp(d),
        }
    }

    /// Where its key is bound in the credential store.
    pub fn key_place(&self) -> String {
        match self {
            Target::Relay(base) => base.clone(),
            Target::Folder(dir) => super::folder::key_place(dir),
        }
    }
}

#[derive(Default)]
pub struct RelayState {
    /// (where it belongs, key): only ever used for that relay or folder.
    /// (A folder's key, cached during a switch, could otherwise go to the
    /// old relay.)
    key: Option<(String, String)>,
    last_sent: Option<serde_json::Value>,
    last_push: Option<Instant>,
    last_pull: Option<Instant>,
    retry_at: Option<Instant>,
    failures: u32,
    pub last_error: Option<String>,
    /// The other computers' newest renames / order, from the last pull;
    /// taken and applied by the refresh loop.
    pub incoming: Option<Prefs>,
    /// Every computer on the relay at the last pull (settings' list).
    pub devices: Vec<SeenDevice>,
    /// When this computer last sent its numbers.
    pub pushed_at: Option<DateTime<Utc>>,
    /// An unfinished setup: (relay address, key), see `setup`.
    pub pending: Option<(String, String)>,
    /// Set when another computer uses this computer's device id; the
    /// refresh loop gives this one a new id.
    pub clash: bool,
    /// This computer's relay entry from before slots (named by its device
    /// id) is still there: deleted after the next push.
    legacy_entry: bool,
    /// This computer's open invitation in the shared folder.
    pub offer: Option<super::folder::Invite>,
    /// Shared folder: this computer's file numbers and the newest seen from
    /// each other computer (`folder::Memory`), loaded from `state_file`.
    memory: Option<super::folder::Memory>,
    /// Where that memory is kept (the settings folder), set at startup.
    pub state_file: Option<std::path::PathBuf>,
    /// Stats across computers: builds this computer's message (set by the
    /// stats side at startup; none, no stats sync).
    pub stats_source: Option<StatsSource>,
    /// The other computers' stats messages from the last pull, taken by the
    /// refresh loop.
    pub stats_in: Vec<serde_json::Value>,
    /// The key for project tags of the group this computer syncs with.
    pub tag_key: Option<[u8; 32]>,
    /// Why stats don't sync right now (live numbers still do).
    pub stats_note: Option<String>,
    /// Which computer each relay entry or folder file speaks for, from the
    /// last pull of live numbers: a stats message is taken only from the
    /// entry of the computer it says it is.
    slots: std::collections::HashMap<String, String>,
    stats_at: Option<Instant>,
    stats_wait: Option<Instant>,
    /// What was last sent (`stats::sync::content`), and where.
    stats_sent: Option<(String, serde_json::Value)>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SeenDevice {
    pub device: String,
    pub name: Option<String>,
    /// Milliseconds since 1970, when the relay last heard from it.
    pub received_at: i64,
    /// Its TKN View version, if it sends one.
    pub version: Option<String>,
}

fn seen_devices(v: &serde_json::Value) -> Vec<SeenDevice> {
    v["devices"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|d| {
            Some(SeenDevice {
                device: d["device"].as_str().filter(|x| device_ok(x))?.to_string(),
                name: d["snapshot"]["device_name"].as_str().map(crate::config::clean_device_name).filter(|n| !n.is_empty()),
                received_at: d["received_at"].as_i64()?,
                version: d["snapshot"]["app"]
                    .as_str()
                    .filter(|v| crate::update::compare(v, "0.0.0").is_some())
                    .map(str::to_string),
            })
        })
        .collect()
}

/// The relay key from the OS credential store (never from the config file).
#[cfg(target_os = "macos")]
fn os_load_key() -> Option<String> {
    os_load(KEY_SERVICE)
}
#[cfg(target_os = "macos")]
fn os_load(service: &str) -> Option<String> {
    let out = std::process::Command::new("/usr/bin/security")
        .args(["find-generic-password", "-s", service, "-a", KEY_ACCOUNT, "-w"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None; // exit 44 = not stored yet
    }
    let key = String::from_utf8(out.stdout).ok()?.trim().to_string();
    (!key.is_empty()).then_some(key)
}

/// Windows Credential Manager, generic credential with target `KEY_SERVICE`.
/// The user stores it with `cmdkey /generic:"TKN View relay-key" /user:relay /pass`
/// (prompts, so the key never lands in argv or shell history).
#[cfg(target_os = "windows")]
fn os_load_key() -> Option<String> {
    os_load(KEY_SERVICE)
}
#[cfg(target_os = "windows")]
fn os_load(service: &str) -> Option<String> {
    use windows_sys::Win32::Security::Credentials::{CredFree, CredReadW, CREDENTIALW, CRED_TYPE_GENERIC};
    let target: Vec<u16> = service.encode_utf16().chain(std::iter::once(0)).collect();
    let mut cred: *mut CREDENTIALW = std::ptr::null_mut();
    // SAFETY: `target` is NUL-terminated and outlives the call; on success the
    // OS allocates `cred`, which is read once below and freed with CredFree.
    if unsafe { CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut cred) } == 0 || cred.is_null() {
        return None; // ERROR_NOT_FOUND: not stored yet
    }
    let blob = unsafe {
        let c = &*cred;
        let bytes = if c.CredentialBlob.is_null() {
            Vec::new()
        } else {
            std::slice::from_raw_parts(c.CredentialBlob, c.CredentialBlobSize as usize).to_vec()
        };
        CredFree(cred as *const std::ffi::c_void);
        bytes
    };
    decode_blob(&blob)
}

/// Credential Manager blobs are UTF-16LE when written by cmdkey or the Control
/// Panel; accept UTF-8 too (other tools write raw bytes).
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn decode_blob(blob: &[u8]) -> Option<String> {
    let utf16 = (blob.len() % 2 == 0)
        .then(|| {
            let units: Vec<u16> = blob.chunks_exact(2).map(|p| u16::from_le_bytes([p[0], p[1]])).collect();
            String::from_utf16(&units).ok()
        })
        .flatten()
        .filter(|s| !s.contains('\0') && (s.is_ascii() || s.starts_with(KEY_TAG)));
    let key = utf16.or_else(|| String::from_utf8(blob.to_vec()).ok())?.trim().to_string();
    (!key.is_empty()).then_some(key)
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn os_load_key() -> Option<String> {
    None
}

/// The macOS Keychain, through `security -i` over stdin so the key never
/// appears in a command line (`-X` takes it as hex).
#[cfg(target_os = "macos")]
fn os_store_key(key: &str) -> Result<(), String> {
    os_store(KEY_SERVICE, key)
}
#[cfg(target_os = "macos")]
fn os_store(service: &str, key: &str) -> Result<(), String> {
    use std::io::Write;
    let hex: String = key.bytes().map(|b| format!("{b:02x}")).collect();
    let mut child = std::process::Command::new("/usr/bin/security")
        .arg("-i")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("Keychain: {e}"))?;
    let line = format!("add-generic-password -U -s \"{service}\" -a \"{KEY_ACCOUNT}\" -X {hex}\n");
    child.stdin.take().unwrap().write_all(line.as_bytes()).map_err(|e| format!("Keychain: {e}"))?;
    let out = child.wait_with_output().map_err(|e| format!("Keychain: {e}"))?;
    // Never pass security's own messages on (they echo the command, which
    // holds the key). Check it really landed instead.
    if !out.status.success() || os_load(service).as_deref() != Some(key) {
        return Err("Couldn't save the sync key in the Keychain".into());
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn os_delete_key() -> Result<(), String> {
    os_delete(KEY_SERVICE)
}
/// Gone already counts as done (exit 44: not found).
#[cfg(target_os = "macos")]
fn os_delete(service: &str) -> Result<(), String> {
    let out = std::process::Command::new("/usr/bin/security")
        .args(["delete-generic-password", "-s", service, "-a", KEY_ACCOUNT])
        .output()
        .map_err(|e| format!("Couldn't remove the sync key from the Keychain ({e})"))?;
    match out.status.code() {
        Some(0) | Some(44) => Ok(()),
        c => Err(format!("Couldn't remove the sync key from the Keychain (security exit {c:?})")),
    }
}

/// Windows Credential Manager, written like `cmdkey` does (UTF-16LE blob).
#[cfg(target_os = "windows")]
fn os_store_key(key: &str) -> Result<(), String> {
    os_store(KEY_SERVICE, key)
}
#[cfg(target_os = "windows")]
fn os_store(service: &str, key: &str) -> Result<(), String> {
    use windows_sys::Win32::Security::Credentials::{CredWriteW, CREDENTIALW, CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC};
    let mut target: Vec<u16> = service.encode_utf16().chain(std::iter::once(0)).collect();
    let mut user: Vec<u16> = KEY_ACCOUNT.encode_utf16().chain(std::iter::once(0)).collect();
    let mut blob: Vec<u8> = key.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
    // SAFETY: every pointer refers to a buffer that outlives the call; the
    // rest of the struct is zero (no comment, attributes or alias).
    let ok = unsafe {
        let mut c: CREDENTIALW = std::mem::zeroed();
        c.Type = CRED_TYPE_GENERIC;
        c.TargetName = target.as_mut_ptr();
        c.UserName = user.as_mut_ptr();
        c.CredentialBlobSize = blob.len() as u32;
        c.CredentialBlob = blob.as_mut_ptr();
        c.Persist = CRED_PERSIST_LOCAL_MACHINE;
        CredWriteW(&c, 0)
    };
    if ok == 0 {
        return Err(format!("Couldn't save the sync key in Credential Manager ({})", std::io::Error::last_os_error()));
    }
    Ok(())
}

#[cfg(target_os = "windows")]
fn os_delete_key() -> Result<(), String> {
    os_delete(KEY_SERVICE)
}
/// Gone already counts as done (ERROR_NOT_FOUND).
#[cfg(target_os = "windows")]
fn os_delete(service: &str) -> Result<(), String> {
    use windows_sys::Win32::Security::Credentials::{CredDeleteW, CRED_TYPE_GENERIC};
    let target: Vec<u16> = service.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: NUL-terminated target that outlives the call.
    if unsafe { CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0) } != 0 {
        return Ok(());
    }
    let e = std::io::Error::last_os_error();
    if e.raw_os_error() == Some(1168) {
        return Ok(());
    }
    Err(format!("Couldn't remove the sync key from Credential Manager ({e})"))
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn os_store_key(_: &str) -> Result<(), String> {
    Err("No credential store on this system".into())
}
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn os_delete_key() -> Result<(), String> {
    Ok(())
}

/// Test runs (`TKN_CONFIG_DIR`) keep the key in a file in their throwaway
/// folder and never touch the real credential store.
fn test_key_file() -> Option<std::path::PathBuf> {
    std::env::var_os("TKN_CONFIG_DIR").filter(|v| !v.is_empty()).map(|d| std::path::PathBuf::from(d).join("test-relay-key"))
}

fn load_raw() -> Option<String> {
    match test_key_file() {
        Some(f) => std::fs::read_to_string(f).ok().map(|k| k.trim().to_string()).filter(|k| !k.is_empty()),
        None => os_load_key(),
    }
}

/// Stored as "tknview-relay-v1 <relay address> <key>": a key is only ever
/// sent to the relay it belongs to. A bare key (stored by hand before
/// 2026-12-12) belongs to the relay address in the settings.
const KEY_TAG: &str = "tknview-relay-v1";

fn parse_stored(raw: &str) -> (Option<String>, String) {
    // The place may hold spaces (a folder path); the key never does.
    let raw = raw.trim();
    let tagged = raw.strip_prefix(KEY_TAG).and_then(|rest| rest.strip_prefix(' ')).and_then(|rest| rest.rsplit_once(' '));
    match tagged {
        Some((place, key)) if !place.is_empty() && !key.is_empty() => (Some(place.to_string()), key.to_string()),
        _ => (None, raw.to_string()),
    }
}

/// The key for this relay, if the stored one belongs to it. `settings_url`
/// is the relay address in the settings (where a bare key belongs).
pub fn key_for(base: &str, settings_url: &str) -> Option<String> {
    key_from(&load_raw()?, base, settings_url)
}

fn key_from(raw: &str, base: &str, settings_url: &str) -> Option<String> {
    let (origin, key) = parse_stored(raw);
    let belongs = match origin {
        Some(o) => o == base,
        None => settings_url.trim().trim_end_matches('/') == base,
    };
    (belongs && !key.is_empty()).then_some(key)
}

pub(crate) fn store_key(base: &str, key: &str) -> Result<(), String> {
    let v = format!("{KEY_TAG} {base} {key}");
    match test_key_file() {
        Some(f) => std::fs::write(f, v).map_err(|e| e.to_string()),
        None => os_store_key(&v),
    }
}

/// Credential-store calls block (a Keychain prompt can wait for the user):
/// off the async workers.
pub(crate) async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    tauri::async_runtime::spawn_blocking(f).await.expect("credential store call")
}

/// Forget the key. Already gone counts as done.
pub(crate) fn delete_key() -> Result<(), String> {
    match test_key_file() {
        Some(f) => match std::fs::remove_file(f) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!("Couldn't remove the sync key ({e})")),
            _ => Ok(()),
        },
        None => os_delete_key(),
    }
}

// ------------------------------------------------------ setup and pairing

/// Pairing codes: 12 characters from Crockford's base32 (no I, L, O, U),
/// shown as XXXX-XXXX-XXXX. 60 bits, valid 10 minutes, once.
const CODE_ALPHABET: &[u8] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

fn random_bytes<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    getrandom::fill(&mut b).expect("random numbers");
    b
}

/// A new sync key: 32 random bytes as hex.
pub fn new_key() -> String {
    random_bytes::<32>().iter().map(|b| format!("{b:02x}")).collect()
}

pub fn new_code() -> String {
    let raw: String = random_bytes::<12>().iter().map(|b| CODE_ALPHABET[(*b & 31) as usize] as char).collect();
    format!("{}-{}-{}", &raw[0..4], &raw[4..8], &raw[8..12])
}

/// What the user typed -> the 12 code characters, forgiving case, spaces,
/// dashes and the letters people mix up with digits.
pub fn normalize_code(typed: &str) -> Option<String> {
    let s: String = typed
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .map(|c| match c.to_ascii_uppercase() {
            'O' => '0',
            'I' | 'L' => '1',
            c => c,
        })
        .collect();
    (s.len() == 12 && s.bytes().all(|b| CODE_ALPHABET.contains(&b))).then_some(s)
}

fn code_hash(code: &str) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(code.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

/// A relay address the user pasted -> its base URL. HTTPS only; a test run
/// may also use a relay on this computer.
pub fn check_url(typed: &str) -> Result<String, String> {
    let u = typed.trim().trim_end_matches('/');
    let local = u.starts_with("http://127.0.0.1:") || u.starts_with("http://localhost:");
    if u.is_empty() {
        return Err("Paste the relay address: it starts with https://".into());
    }
    if !(u.starts_with("https://") || (local && test_key_file().is_some())) {
        return Err("The relay address must start with https://".into());
    }
    let host = u.split_once("://").map(|x| x.1).unwrap_or("");
    if u.contains(char::is_whitespace) || u.len() > 200 || host.is_empty() || u.contains(['@', '?', '#']) {
        return Err("That doesn't look like a relay address".into());
    }
    Ok(u.to_string())
}

async fn call_relay(req: reqwest::RequestBuilder, kind: &str) -> Result<(u16, serde_json::Value), String> {
    let started = Instant::now();
    let result = req.timeout(Duration::from_secs(15)).send().await;
    let ms = started.elapsed().as_millis() as u64;
    match result {
        Ok(resp) => {
            let status = resp.status().as_u16();
            crate::reqlog::record("relay", kind, json!({ "status": status, "ms": ms }));
            Ok((status, resp.json().await.unwrap_or(serde_json::Value::Null)))
        }
        Err(e) => {
            let k = if e.is_timeout() { "timeout" } else if e.is_connect() { "connect" } else { "network" };
            crate::reqlog::record("relay", kind, json!({ "status": null, "ms": ms, "error": k }));
            Err(format!("Can't reach the relay ({k}). Check the address and your connection."))
        }
    }
}

async fn health(client: &reqwest::Client, base: &str) -> Result<(), String> {
    let started = Instant::now();
    let r = client.get(format!("{base}/health")).timeout(Duration::from_secs(15)).send().await;
    crate::reqlog::record("relay", "relay-health", json!({ "status": r.as_ref().ok().map(|x| x.status().as_u16()), "ms": started.elapsed().as_millis() as u64 }));
    let Ok(r) = r else { return Err("Can't reach the relay. Check the address and your connection.".into()) };
    let ok = r.status().is_success() && r.text().await.unwrap_or_default().trim() == "ok";
    if ok { Ok(()) } else { Err("That address answers, but it isn't a TKN View relay".into()) }
}

async fn key_works(client: &reqwest::Client, base: &str, key: &str) -> Result<bool, String> {
    let (st, _) = call_relay(client.get(format!("{base}/v1/devices")).bearer_auth(key), "relay-pull").await?;
    Ok(st == 200)
}

/// First computer: give a new relay its key and keep the key here. A relay
/// that already has one can only be joined with a pairing code (unless this
/// computer already holds a key that works there).
/// `pending` holds the key of an unfinished setup, so a retry claims with
/// the same key (the relay accepts the same key twice) instead of being
/// locked out by its own first attempt.
pub async fn setup(client: &reqwest::Client, base: &str, settings_url: &str, pending: &mut Option<(String, String)>) -> Result<String, String> {
    health(client, base).await?;
    let key = match pending {
        Some((b, k)) if b == base => k.clone(),
        _ => new_key(),
    };
    *pending = Some((base.to_string(), key.clone()));
    let (st, _) = call_relay(client.post(format!("{base}/v1/claim")).json(&json!({ "key": key })), "relay-claim").await?;
    match st {
        200 => {
            let (b, k) = (base.to_string(), key.clone());
            blocking(move || store_key(&b, &k)).await?;
            *pending = None;
            Ok(key)
        }
        409 => {
            // Already set up: fine if this computer holds that relay's key.
            let (b, u) = (base.to_string(), settings_url.to_string());
            if let Some(k) = blocking(move || key_for(&b, &u)).await {
                if key_works(client, base, &k).await? {
                    *pending = None;
                    return Ok(k);
                }
            }
            Err("This relay is already set up. Join it instead: Add a computer on one that syncs through it shows a pairing code.".into())
        }
        s => Err(format!("The relay refused (HTTP {s})")),
    }
}

/// Make a pairing code that hands the key to one new computer.
pub async fn pair(client: &reqwest::Client, base: &str, key: &str) -> Result<String, String> {
    let code = new_code();
    let hash = code_hash(&normalize_code(&code).unwrap());
    let (st, _) = call_relay(client.post(format!("{base}/v1/pair")).bearer_auth(key).json(&json!({ "code_hash": hash })), "relay-pair").await?;
    match st {
        200 => Ok(code),
        429 => Err("Three pairing codes are already waiting; use one or wait 10 minutes".into()),
        401 => Err("The relay rejected this computer's key".into()),
        s => Err(format!("The relay refused (HTTP {s})")),
    }
}

pub async fn unpair(client: &reqwest::Client, base: &str, key: &str, code: &str) -> Result<(), String> {
    let c = normalize_code(code).ok_or("Not a pairing code")?;
    let (st, _) = call_relay(client.post(format!("{base}/v1/pair/cancel")).bearer_auth(key).json(&json!({ "code_hash": code_hash(&c) })), "relay-unpair").await?;
    if st == 200 { Ok(()) } else { Err(format!("Couldn't cancel the code (HTTP {st}); it ends by itself within 10 minutes")) }
}

/// New computer: trade the pairing code for the key, check it, keep it.
pub async fn join(client: &reqwest::Client, base: &str, typed_code: &str) -> Result<String, String> {
    let code = normalize_code(typed_code).ok_or("That pairing code doesn't look right: it's 12 letters and digits, like 7Q4M-K2XP-9RWD")?;
    health(client, base).await?;
    let (st, v) = call_relay(client.post(format!("{base}/v1/pair/redeem")).json(&json!({ "code_hash": code_hash(&code) })), "relay-redeem").await?;
    let key = match (st, v["key"].as_str()) {
        (200, Some(k)) => k.to_string(),
        (404, _) => return Err("That code is unknown or expired. Make a new one with Add a computer.".into()),
        (s, _) => return Err(format!("The relay refused (HTTP {s})")),
    };
    if !key_works(client, base, &key).await? {
        return Err("The relay didn't accept the key it handed out; try a new code".into());
    }
    let (b, k) = (base.to_string(), key.clone());
    blocking(move || store_key(&b, &k)).await?;
    Ok(key)
}

/// Stop syncing: forget the key, and take this computer's numbers off the
/// relay. The caller has already stopped the sync loop (no push after this).
/// Stop: take this computer's numbers off the relay (the caller deletes
/// the key only once this worked, so Try again can still do it).
pub async fn leave(client: &reqwest::Client, base: &str, key: &str, device: &str) -> Result<(), String> {
    // Its own entry, and the one from before slots (named by its id).
    let slot = super::folder::slot(&blocking(install_secret).await, key, device);
    for id in [slot.as_str(), device] {
        if !device_ok(id) {
            continue;
        }
        match call_relay(client.delete(format!("{base}/v1/devices/{id}")).bearer_auth(key), "relay-leave").await {
            Ok((200, _)) | Ok((404, _)) => {}
            _ => return Err("this computer's numbers couldn't be taken off the sync server".to_string()),
        }
    }
    // Its stats too (a relay from before stats sync answers 404: nothing there).
    if device_ok(&slot) {
        match call_relay(client.delete(format!("{base}/v1/stats/{slot}")).bearer_auth(key), "relay-stats-leave").await {
            Ok((200, _)) | Ok((404, _)) => {}
            _ => return Err("this computer's stats couldn't be taken off the sync server".to_string()),
        }
    }
    Ok(())
}

fn to_reading(a: &SharedAccount, device: Option<&str>, from: &str) -> Option<Reading> {
    let now = Utc::now();
    // Never let a computer with a fast clock push readings into the future.
    let observed_at = DateTime::from_timestamp(a.observed_at, 0)?.min(now);
    let w = |s: &Option<SharedWindow>| {
        s.as_ref().map(|x| Used { used_percent: x.used_percent, resets_at: x.resets_at.and_then(|t| DateTime::from_timestamp(t, 0)), raised_at: x.raised_at.and_then(|t| DateTime::from_timestamp(t, 0)).map(|t| t.min(observed_at)) })
    };
    Some(Reading {
        provider: a.provider.clone(),
        email: String::new(),
        source: "relay".into(),
        observed_at,
        session: w(&a.session),
        weekly: w(&a.weekly),
        plan: a.plan.clone(),
        free_resets: a.free_resets.clone(),
        extra: a.extra.clone().and_then(crate::model::Extra::sane),
        remote: Some(Remote { id: a.id.clone(), label: a.label.clone(), device: device.map(String::from), from: from.to_string() }),
    })
}

pub(crate) fn device_ok(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// A random value only this installation holds, kept in the credential
/// store (never in the settings file, so a copied file doesn't carry it):
/// it names this installation's file or relay entry (`folder::slot`).
/// (Not the system's machine id: that would be a stable pseudonym.)
/// Made once per installation; test runs keep it in their folder.
pub fn install_secret() -> String {
    static SECRET: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    SECRET
        .get_or_init(|| {
            let fresh = || random_bytes::<32>().iter().map(|b| format!("{b:02x}")).collect::<String>();
            if let Some(dir) = crate::config::test_dir() {
                let f = dir.join("test-install-secret");
                return std::fs::read_to_string(&f).ok().filter(|s| s.len() == 64).unwrap_or_else(|| {
                    let s = fresh();
                    let _ = std::fs::write(&f, &s);
                    s
                });
            }
            if cfg!(test) {
                return "test".into();
            }
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            {
                if let Some(s) = os_load(INSTALL_SERVICE).filter(|s| s.len() == 64) {
                    return s;
                }
                let s = fresh();
                if os_store(INSTALL_SERVICE, &s).is_ok() {
                    return s;
                }
            }
            // No credential store: this run's own value (a clash may then be
            // reported once after a restart, which only means a new id).
            fresh()
        })
        .clone()
}

/// The relay's entries in the shape a shared folder's pull gives: the
/// entry's name (a slot) in "from", the computer it speaks for in
/// "device". This computer's own entry from before slots (named by its
/// device id) is left out; the bool says it was there.
fn relay_entries(mut v: serde_json::Value, own_device: &str) -> (serde_json::Value, bool) {
    let mut legacy = false;
    if let Some(list) = v["devices"].as_array_mut() {
        list.retain(|d| {
            let own_old = d["device"].as_str() == Some(own_device);
            legacy |= own_old;
            !own_old
        });
        for d in list.iter_mut() {
            let from = d["device"].as_str().unwrap_or_default().to_string();
            let device = d["snapshot"]["device"].as_str().filter(|x| device_ok(x)).map(String::from).unwrap_or_else(|| from.clone());
            d["from"] = json!(from);
            d["device"] = json!(device);
        }
    }
    (v, legacy)
}

/// Which computer each entry speaks for (`from` -> `device`).
fn slots_of(v: &serde_json::Value) -> std::collections::HashMap<String, String> {
    v["devices"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|d| Some((d["from"].as_str()?.to_string(), d["device"].as_str()?.to_string())))
        .collect()
}

/// What one pull brings: the other computers' readings replace the ones from
/// the last pull (so an account a computer stopped sharing, or a computer
/// that left, disappears here too), and their own renames / order are
/// returned. If any computer's list can't be read, nothing is cleared (a
/// bad entry must not blank good numbers); the readable ones still update.
fn take_pull(v: &serde_json::Value, own_device: &str, store: &mut Store) -> Prefs {
    let mut incoming = Prefs::default();
    let mut readings = vec![];
    // Computers whose numbers couldn't be used this time keep the ones
    // shown (a shared folder lists them in "keep"); everyone else's are
    // replaced (one half-arrived file mustn't hold back every other
    // computer's update).
    let mut keep: std::collections::HashSet<String> = v["keep"].as_array().into_iter().flatten().filter_map(|d| d.as_str().map(String::from)).collect();
    for dev in v["devices"].as_array().into_iter().flatten() {
        let Some(device) = dev["device"].as_str() else { continue };
        if device == own_device {
            continue; // our own echo
        }
        if let Ok(mut p) = serde_json::from_value::<Prefs>(dev["snapshot"]["prefs"].clone()) {
            // A computer speaks only for its own edits.
            p.labels.retain(|l| l.by == device);
            if p.order.as_ref().is_some_and(|o| o.by != device) {
                p.order = None;
            }
            merge(&mut incoming, p);
        }
        let raw = &dev["snapshot"]["accounts"];
        let accounts = if raw.is_null() {
            vec![] // shares nothing
        } else if let Ok(a) = serde_json::from_value::<Vec<SharedAccount>>(raw.clone()) {
            a
        } else {
            keep.insert(dev["from"].as_str().unwrap_or(device).to_string());
            continue;
        };
        let name = dev["snapshot"]["device_name"].as_str().map(crate::config::clean_device_name).filter(|n| !n.is_empty());
        // A shared folder's file (slot) or the relay's device entry.
        let from = dev["from"].as_str().unwrap_or(device);
        // Never fresher than when it arrived here (a fast clock elsewhere).
        let arrived = dev["received_at"].as_i64().and_then(DateTime::from_timestamp_millis);
        readings.extend(accounts.iter().filter_map(|a| to_reading(a, name.as_deref(), from)).map(|mut r| {
            if let Some(t) = arrived {
                r.observed_at = r.observed_at.min(t);
            }
            r
        }));
    }
    store.clear_remote_except(&keep);
    for r in readings {
        store.put(r);
    }
    incoming
}

impl RelayState {
    /// Push and/or pull if due, through the relay or the shared folder in the
    /// settings. Errors are kept in `last_error` and back off.
    pub async fn sync(&mut self, cfg: &Config, store: &mut Store, client: &reqwest::Client, active: bool) {
        let Some(target) = Target::of(cfg) else { return };
        let test_run = std::env::var_os("TKN_CONFIG_DIR").is_some_and(|v| !v.is_empty());
        if (cfg.demo && !test_run) || !device_ok(&cfg.device_id) {
            return;
        }
        if test_run && !target.is_local_for_tests() {
            return; // a test run never syncs anywhere but this computer
        }
        let now = Instant::now();
        if self.retry_at.map_or(false, |t| now < t) {
            return;
        }
        let place = target.key_place();
        if self.cached_for(&place).is_none() {
            let (pl, u) = (place.clone(), cfg.relay_url.clone());
            let loaded = tauri::async_runtime::spawn_blocking(move || key_for(&pl, &u)).await.ok().flatten();
            self.key = loaded.map(|k| (place.clone(), k));
            if self.key.is_none() {
                self.last_error = Some(MISSING_KEY.into());
                self.retry_at = Some(now + MAX_BACKOFF);
                return;
            }
        }
        let key = self.key.clone().unwrap().1;
        let base = match target {
            Target::Relay(base) => base,
            Target::Folder(dir) => return self.sync_folder(cfg, store, dir, key, active).await,
        };
        // Loaded off the async workers (the credential store can be slow).
        // This installation's own entry on the relay, as in a shared folder
        // (`folder::slot`): a copied settings file gets another one, so it
        // can't write over this one's numbers.
        let own_slot = super::folder::slot(&blocking(install_secret).await, &key, &cfg.device_id);

        // Read first: a clash (a copied id, a folder set up again) is
        // noticed before anything is written over.
        let pull_every = if active { PULL_ACTIVE } else { PULL_IDLE };
        if self.last_pull.map_or(true, |t| now - t >= pull_every) {
            let url = format!("{base}/v1/devices");
            match self.call(client.get(url).bearer_auth(&key), "relay-pull").await {
                Ok(resp) => {
                    self.last_pull = Some(now);
                    let Ok(v) = resp.json::<serde_json::Value>().await else {
                        return self.fail("relay sent an unreadable answer".into());
                    };
                    let (v, legacy) = relay_entries(v, &cfg.device_id);
                    self.legacy_entry |= legacy;
                    self.devices = seen_devices(&v);
                    self.slots = slots_of(&v);
                    self.clash = super::folder::clash(&v, &cfg.device_id, &own_slot);
                    if self.clash {
                        // The copy that moves takes its entry off first, and its stats.
                        let url = format!("{base}/v1/devices/{own_slot}");
                        if let Err(e) = self.call(client.delete(url).bearer_auth(&key), "relay-leave").await {
                            self.clash = false;
                            return self.fail(e);
                        }
                        let _ = call_relay(client.delete(format!("{base}/v1/stats/{own_slot}")).bearer_auth(&key), "relay-stats-leave").await;
                        return;
                    }
                    self.incoming = Some(take_pull(&v, &cfg.device_id, store));
                }
                Err(e) => return self.fail(e),
            }
        }
        if self.clash {
            return; // the refresh loop gives this computer a new id first
        }

        let mut shared = payload(cfg, store);
        shared["device"] = json!(cfg.device_id);
        let changed = self.last_sent.as_ref() != Some(&shared);
        let push_due = match self.last_push.map(|t| now - t) {
            None => true,
            Some(s) => (changed && s >= PUSH_FLOOR) || s >= PUSH_HEARTBEAT,
        };
        if push_due {
            let mut body = shared.clone();
            body["sent_at"] = json!(Utc::now().timestamp());
            let url = format!("{base}/v1/devices/{own_slot}");
            match self.call(client.put(url).bearer_auth(&key).json(&body), "relay-push").await {
                Ok(_) => {
                    if std::mem::take(&mut self.legacy_entry) {
                        // This computer's entry from before slots: replaced now.
                        let url = format!("{base}/v1/devices/{}", cfg.device_id);
                        let _ = self.call(client.delete(url).bearer_auth(&key), "relay-leave").await;
                    }
                    self.last_sent = Some(shared);
                    self.last_push = Some(now);
                    self.pushed_at = Some(Utc::now());
                }
                Err(e) => return self.fail(e),
            }
        }
        self.failures = 0;
        self.last_error = None;
        self.stats_by_relay(cfg, client, &base, &key, &own_slot).await;
    }

    /// Whether stats are due now.
    fn stats_due(&self, now: Instant) -> bool {
        let every = if std::env::var_os("TKN_CONFIG_DIR").is_some_and(|v| !v.is_empty()) { STATS_EVERY_TEST } else { STATS_EVERY };
        self.stats_source.is_some() && self.stats_wait.map_or(true, |t| now >= t) && self.stats_at.map_or(true, |t| now - t >= every)
    }

    /// The stats messages to take: each only from the entry (relay) or file
    /// (folder) of the computer it says it is, never this computer's own.
    fn vouched(&self, entries: impl Iterator<Item = (String, serde_json::Value)>, own_slot: &str, own_device: &str) -> Vec<serde_json::Value> {
        entries
            .filter(|(slot, m)| {
                let device = m["device"].as_str().unwrap_or_default();
                slot != own_slot && device != own_device && self.slots.get(slot).is_some_and(|d| d == device)
            })
            .map(|(_, m)| m)
            .collect()
    }

    /// This computer's message, if it changed since it was last sent there.
    fn stats_to_send(&mut self, cfg: &Config, place: &str, tag: &[u8; 32]) -> Option<serde_json::Value> {
        let msg = (self.stats_source.as_ref()?)(cfg, tag)?;
        let content = serde_json::from_value::<crate::stats::sync::Message>(msg.clone()).ok().map(|m| crate::stats::sync::content(&m))?;
        let same = self.stats_sent.as_ref().is_some_and(|(p, c)| p == place && *c == content);
        (!same).then(|| {
            self.stats_sent = Some((place.to_string(), content));
            msg
        })
    }

    /// Stats through the relay: read the others' first, then send ours.
    /// Never fails the sync: a problem is kept in `stats_note`.
    async fn stats_by_relay(&mut self, cfg: &Config, client: &reqwest::Client, base: &str, key: &str, own_slot: &str) {
        let now = Instant::now();
        if !self.stats_due(now) {
            return;
        }
        self.stats_at = Some(now);
        let tag = crate::stats::sync::tag_key(key);
        self.tag_key = Some(tag);
        match call_relay(client.get(format!("{base}/v1/stats")).bearer_auth(key), "relay-stats-pull").await {
            Ok((200, v)) => {
                let entries = v["entries"].as_array().into_iter().flatten().filter_map(|e| Some((e["slot"].as_str()?.to_string(), e["stats"].clone())));
                self.stats_in = self.vouched(entries, own_slot, &cfg.device_id);
            }
            Ok((404, _)) => {
                // A relay from before stats sync: say so, ask again later.
                self.stats_note = Some(STATS_OLD_RELAY.into());
                self.stats_wait = Some(now + STATS_OLD_RELAY_WAIT);
                return;
            }
            Ok((s, _)) => {
                self.stats_note = Some(format!("Stats couldn't be read from the sync server (HTTP {s})."));
                return;
            }
            Err(e) => {
                self.stats_note = Some(e);
                return;
            }
        }
        if let Some(body) = self.stats_to_send(cfg, &format!("relay {base}"), &tag) {
            match call_relay(client.put(format!("{base}/v1/stats/{own_slot}")).bearer_auth(key).json(&body), "relay-stats-push").await {
                Ok((200, _)) => {}
                Ok((s, _)) => {
                    self.stats_sent = None; // try again next time
                    self.stats_note = Some(if s == 413 {
                        "This computer's stats are too big for the sync server.".into()
                    } else {
                        format!("Stats couldn't be sent to the sync server (HTTP {s}).")
                    });
                    return;
                }
                Err(e) => {
                    self.stats_sent = None;
                    self.stats_note = Some(e);
                    return;
                }
            }
        }
        self.stats_note = None;
    }

    /// Stats through the shared folder: the same, with sealed files.
    async fn stats_by_folder(&mut self, cfg: &Config, dir: &std::path::Path, key: &str, own_slot: &str) {
        let now = Instant::now();
        if !self.stats_due(now) {
            return;
        }
        self.stats_at = Some(now);
        let tag = crate::stats::sync::tag_key(key);
        self.tag_key = Some(tag);
        let (d, k, sl) = (dir.to_path_buf(), key.to_string(), own_slot.to_string());
        match blocking(move || super::folder::pull_stats(&d, &k, &sl)).await {
            Ok(list) => self.stats_in = self.vouched(list.into_iter(), own_slot, &cfg.device_id),
            Err(e) => {
                self.stats_note = Some(e);
                return;
            }
        }
        if let Some(body) = self.stats_to_send(cfg, &format!("folder {}", dir.display()), &tag) {
            let (d, k, sl) = (dir.to_path_buf(), key.to_string(), own_slot.to_string());
            if let Err(e) = blocking(move || super::folder::push_stats(&d, &sl, &k, &body)).await {
                self.stats_sent = None;
                self.stats_note = Some(e);
                return;
            }
        }
        self.stats_note = None;
    }

    /// The same schedule as the relay, with files instead of requests (off
    /// the async workers: a cloud folder can be slow).
    async fn sync_folder(&mut self, cfg: &Config, store: &mut Store, dir: std::path::PathBuf, key: String, active: bool) {
        use super::folder;
        let now = Instant::now();
        if let Err(e) = self.load_memory().await {
            return self.fail(e);
        }
        let secret = blocking(install_secret).await;
        let own_slot = folder::slot(&secret, &key, &cfg.device_id);

        // Read first (see the relay above). What was seen is saved before it
        // is shown, so a restart can't go back to an older file.
        let pull_every = if active { PULL_ACTIVE } else { PULL_IDLE };
        if self.last_pull.map_or(true, |t| now - t >= pull_every) {
            let mut seen = std::mem::take(self.memory.as_mut().unwrap().group(&key));
            let (d, k) = (dir.clone(), key.clone());
            let (result, seen) = blocking(move || {
                folder::expire_offers(&d);
                let r = folder::pull(&d, &k, &mut seen);
                (r, seen)
            })
            .await;
            *self.memory.as_mut().unwrap().group(&key) = seen;
            let v = match result {
                Ok(v) => v,
                Err(e) => return self.fail(e),
            };
            if let Err(e) = self.save_memory().await {
                return self.fail(e);
            }
            self.last_pull = Some(now);
            self.devices = seen_devices(&v);
            self.slots = slots_of(&v);
            if folder::clash(&v, &cfg.device_id, &own_slot) {
                // A copy of this computer's settings is here too, and this
                // one is the one to move: it leaves its file (sealed "left"
                // note), then the refresh loop gives it a new id.
                let seq = match self.next_seq().await {
                    Ok(n) => n,
                    Err(e) => return self.fail(e),
                };
                let (d, k, sl) = (dir.clone(), key.clone(), own_slot.clone());
                if let Err(e) = blocking(move || folder::leave(&d, &sl, &k, seq)).await {
                    return self.fail(e);
                }
                self.clash = true;
                return;
            }
            self.incoming = Some(take_pull(&v, &cfg.device_id, store));
        }
        if self.clash {
            return;
        }

        let mut shared = payload(cfg, store);
        shared["device"] = json!(cfg.device_id);
        let changed = self.last_sent.as_ref() != Some(&shared);
        let push_due = match self.last_push.map(|t| now - t) {
            None => true,
            Some(s) => (changed && s >= PUSH_FLOOR) || s >= PUSH_HEARTBEAT,
        };
        if push_due {
            let mut body = shared.clone();
            body["sent_at"] = json!(Utc::now().timestamp());
            // Saved before the file goes out: a number is never used twice.
            let seq = match self.next_seq().await {
                Ok(n) => n,
                Err(e) => return self.fail(e),
            };
            body["seq"] = json!(seq);
            let (d, k, sl) = (dir.clone(), key.clone(), own_slot.clone());
            match blocking(move || folder::push(&d, &sl, &k, &body)).await {
                Ok(()) => {
                    self.memory.as_mut().unwrap().published(&key, seq);
                    if let Err(e) = self.save_memory().await {
                        return self.fail(e);
                    }
                    self.last_sent = Some(shared);
                    self.last_push = Some(now);
                    self.pushed_at = Some(Utc::now());
                }
                Err(e) => return self.fail(e),
            }
        }
        self.failures = 0;
        self.last_error = None;
        self.stats_by_folder(cfg, &dir, &key, &own_slot).await;
    }

    async fn load_memory(&mut self) -> Result<(), String> {
        if self.memory.is_none() {
            let f = self.state_file.clone();
            self.memory = Some(blocking(move || f.map(|f| super::folder::Memory::load(&f)).unwrap_or(Ok(Default::default()))).await?);
        }
        Ok(())
    }

    /// The next number for this computer's file, saved before use.
    pub async fn next_seq(&mut self) -> Result<i64, String> {
        self.load_memory().await?;
        let n = self.memory.as_mut().unwrap().next_seq();
        self.save_memory().await?;
        Ok(n)
    }

    /// What a new computer in this group starts with.
    pub async fn checkpoint(&mut self, key: &str, own_device: &str) -> Result<std::collections::HashMap<String, i64>, String> {
        self.load_memory().await?;
        let own_slot = super::folder::slot(&blocking(install_secret).await, key, own_device);
        Ok(self.memory.as_mut().unwrap().checkpoint(key, &own_slot))
    }

    /// A new computer takes its inviter's checkpoint (saved before use).
    pub async fn adopt_checkpoint(&mut self, key: &str, checkpoint: std::collections::HashMap<String, i64>) -> Result<(), String> {
        self.load_memory().await?;
        self.memory.as_mut().unwrap().adopt(key, checkpoint);
        self.save_memory().await
    }

    pub fn with_state_file(state_file: Option<std::path::PathBuf>) -> RelayState {
        RelayState { state_file, ..Default::default() }
    }

    async fn save_memory(&self) -> Result<(), String> {
        let (Some(f), Some(m)) = (self.state_file.clone(), self.memory.as_ref()) else { return Ok(()) };
        let text = serde_json::to_string(m).unwrap();
        let m: super::folder::Memory = serde_json::from_str(&text).unwrap();
        blocking(move || m.save(&f)).await
    }

    async fn call(&self, req: reqwest::RequestBuilder, kind: &str) -> Result<reqwest::Response, String> {
        let started = Instant::now();
        let result = req.timeout(Duration::from_secs(10)).send().await;
        let ms = started.elapsed().as_millis() as u64;
        match result {
            Ok(resp) => {
                let status = resp.status().as_u16();
                crate::reqlog::record("relay", kind, json!({ "status": status, "ms": ms }));
                match status {
                    200..=299 => Ok(resp),
                    401 => Err("Relay rejected the key".into()),
                    s => Err(format!("Relay answered HTTP {s}")),
                }
            }
            Err(e) => {
                let kind_err = if e.is_timeout() { "timeout" } else if e.is_connect() { "connect" } else { "network" };
                crate::reqlog::record("relay", kind, json!({ "status": null, "ms": ms, "error": kind_err }));
                Err(format!("Relay unreachable ({kind_err})"))
            }
        }
    }

    /// The cached key, only if it belongs to this relay or folder.
    fn cached_for(&self, place: &str) -> Option<String> {
        self.key.as_ref().filter(|(p, _)| p == place).map(|(_, k)| k.clone())
    }

    /// Start over with this (place, key) (after setup or join), or none (stopped).
    pub fn reset(&mut self, key: Option<(String, String)>) {
        let pending = self.pending.take();
        let offer = self.offer.take();
        let state_file = self.state_file.take();
        // Set once at startup: it outlives every setup, join and stop.
        let stats_source = self.stats_source.take();
        *self = RelayState { key, pending, offer, state_file, stats_source, ..Default::default() };
    }

    /// The key for the relay or folder in the settings, if this computer holds it.
    pub async fn key(&self, cfg: &Config) -> Option<String> {
        self.key_at(&Target::of(cfg)?, &cfg.relay_url).await
    }

    /// The key for this relay or folder, if this computer holds it.
    pub async fn key_at(&self, target: &Target, settings_url: &str) -> Option<String> {
        let place = target.key_place();
        if let Some(k) = self.cached_for(&place) {
            return Some(k);
        }
        let u = settings_url.to_string();
        blocking(move || key_for(&place, &u)).await
    }

    fn fail(&mut self, msg: String) {
        self.failures += 1;
        let wait = Duration::from_secs(30) * 2u32.saturating_pow(self.failures.min(5));
        self.retry_at = Some(Instant::now() + wait.min(MAX_BACKOFF));
        if msg.contains("key") {
            self.key = None; // re-read it next time (it may have been replaced)
        }
        self.last_error = Some(msg);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn future_timestamps_are_capped() {
        let a = SharedAccount {
            id: "abc".into(),
            label: "Personal".into(),
            provider: "claude".into(),
            plan: None,
            free_resets: None,
            extra: None,
            observed_at: Utc::now().timestamp() + 3600,
            session: Some(SharedWindow { used_percent: 10.0, resets_at: None, raised_at: None }),
            weekly: None,
        };
        let r = to_reading(&a, Some("Work MacBook"), "macmac").unwrap();
        assert_eq!(r.remote.as_ref().unwrap().device.as_deref(), Some("Work MacBook"));
        assert!(r.observed_at <= Utc::now());
        assert_eq!(r.account_id(), "abc");
        assert!(r.email.is_empty());
    }

    fn acc(id: &str, label: &str, label_at: i64) -> crate::config::Account {
        crate::config::Account {
            id: id.into(),
            label: label.into(),
            provider: "claude".into(),
            email: None,
            share: true,
            remote: false,
            hidden: false,
            label_at,
            label_by: String::new(),
            source: String::new(),
        }
    }

    fn lbl(id: &str, label: &str, at: i64, by: &str) -> SharedLabel {
        SharedLabel { id: id.into(), label: label.into(), at, by: by.into() }
    }

    fn ids(cfg: &Config) -> Vec<&str> {
        cfg.accounts.iter().map(|a| a.id.as_str()).collect()
    }

    /// One computer's state, for round trips through `prefs_of` -> relay ->
    /// `merge` -> `apply_prefs`, without a network.
    fn computer(device: &str, accounts: Vec<crate::config::Account>) -> Config {
        let mut c = Config::default();
        c.device_id = device.into();
        c.accounts = accounts;
        c
    }

    /// What `to` takes from `from` on its next pull. Returns whether `to` changed.
    fn pull(to: &mut Config, from: &Config) -> bool {
        let mut p = Prefs::default();
        merge(&mut p, prefs_of(from));
        apply_prefs(to, &p)
    }

    #[test]
    fn newest_rename_and_order_win() {
        let mut cfg = computer("me", vec![acc("a", "Claude 1", 0), acc("b", "Mine", 200), acc("c", "GPT", 0)]);
        let mut p = Prefs::default();
        merge(&mut p, Prefs { labels: vec![lbl("a", "Old", 50, "x")], order: None });
        merge(&mut p, Prefs {
            labels: vec![lbl("a", "Work", 100, "x"), lbl("b", "Older", 150, "x")],
            order: Some(SharedOrder { ids: vec!["c".into(), "a".into()], at: 10, by: "x".into() }),
        });
        assert!(apply_prefs(&mut cfg, &p));
        assert_eq!(cfg.accounts[0].label, "Work"); // newer than our default name
        assert_eq!(cfg.accounts[1].label, "Mine"); // ours is newer
        assert_eq!(ids(&cfg), ["a", "b", "c"]); // order sync is off by default
        cfg.sync_order = true;
        assert!(apply_prefs(&mut cfg, &p));
        assert_eq!(ids(&cfg), ["c", "a", "b"]);
        assert!(!apply_prefs(&mut cfg, &p)); // already applied
    }

    #[test]
    fn rename_round_trip_settles_and_never_echoes() {
        let mut a = computer("pc", vec![acc("x", "Claude 1", 0)]);
        let mut b = computer("mac", vec![acc("x", "Claude 1", 0)]);
        a.accounts[0].label = "Home".into();
        a.accounts[0].label_at = 1000;
        a.accounts[0].label_by = "pc".into();
        assert!(pull(&mut b, &a));
        assert_eq!(b.accounts[0].label, "Home");
        assert_eq!(b.accounts[0].label_by, "pc"); // the edit keeps its version
        assert!(!pull(&mut a, &b)); // b relays it back: same version, nothing happens
        assert!(!pull(&mut b, &a));
    }

    #[test]
    fn same_second_renames_end_the_same_on_both_computers() {
        let mut a = computer("pc", vec![acc("x", "PC name", 1000)]);
        let mut b = computer("mac", vec![acc("x", "Mac name", 1000)]);
        a.accounts[0].label_by = "pc".into();
        b.accounts[0].label_by = "mac".into();
        pull(&mut a, &b);
        pull(&mut b, &a);
        assert_eq!(a.accounts[0].label, b.accounts[0].label);
        assert_eq!(a.accounts[0].label, "PC name"); // "pc" > "mac": a fixed tie-breaker
    }

    #[test]
    fn a_fast_clock_applies_once_not_on_every_pull() {
        let future = Utc::now().timestamp() + 600;
        let mut a = computer("pc", vec![acc("x", "Fast", future)]);
        a.accounts[0].label_by = "pc".into();
        let mut b = computer("mac", vec![acc("x", "Claude 1", 0)]);
        assert!(pull(&mut b, &a));
        assert!(!pull(&mut b, &a));
        assert!(!pull(&mut b, &a));
    }

    #[test]
    fn synced_order_waits_for_accounts_not_seen_yet() {
        let mut a = computer("pc", vec![acc("x", "X", 0), acc("y", "Y", 0)]);
        a.sync_order = true;
        a.order_ids = vec!["x".into(), "y".into()];
        a.order_at = 1000;
        a.order_by = "pc".into();
        let mut b = computer("mac", vec![acc("y", "Y", 0)]);
        b.sync_order = true;
        assert!(pull(&mut b, &a));
        assert_eq!(ids(&b), ["y"]);
        // x arrives later: it lands in the synced place, not at the end.
        let mut store = Store::default();
        store.put(Reading {
            provider: "claude".into(),
            email: String::new(),
            source: "relay".into(),
            observed_at: Utc::now(),
            session: None,
            weekly: None,
            plan: None,
            free_resets: None,
            extra: None,
            remote: Some(Remote { id: "x".into(), label: "X".into(), device: None, from: "x".into() }),
        });
        let found = super::super::new_accounts(&b, &store);
        assert!(super::super::adopt(&mut b, found));
        assert_eq!(ids(&b), ["x", "y"]);
        assert!(!pull(&mut a, &b)); // b's copy of a's order changes nothing on a
    }

    #[test]
    fn a_computer_sends_only_its_own_edits() {
        let mut b = computer("mac", vec![acc("x", "From PC", 1000)]);
        b.accounts[0].label_by = "pc".into(); // taken from the PC
        b.sync_order = true;
        b.order_ids = vec!["x".into()];
        b.order_at = 1000;
        b.order_by = "pc".into();
        let p = prefs_of(&b);
        assert!(p.labels.is_empty() && p.order.is_none(), "relayed someone else's edit: {p:?}");
    }

    #[test]
    fn an_order_resent_with_an_account_shared_again_is_taken() {
        let mut a = computer("pc", vec![acc("x", "X", 0), acc("y", "Y", 0)]);
        a.sync_order = true;
        a.order_ids = vec!["x".into(), "y".into()];
        a.order_at = 1000;
        a.order_by = "pc".into();
        a.accounts[0].share = false; // x not shared: the order goes out as [y]
        let mut b = computer("mac", vec![acc("y", "Y", 0), acc("x", "X", 0)]);
        b.sync_order = true;
        assert!(pull(&mut b, &a));
        assert_eq!(b.order_ids, ["y"]);
        a.accounts[0].share = true; // same edit, now with x
        assert!(pull(&mut b, &a));
        assert_eq!(ids(&b), ["x", "y"]);
    }

    fn device(id: &str, snapshot: serde_json::Value) -> serde_json::Value {
        json!({ "device": id, "received_at": Utc::now().timestamp_millis(), "snapshot": snapshot })
    }

    fn shared(id: &str) -> serde_json::Value {
        json!({ "id": id, "label": "L", "provider": "claude", "plan": null, "observed_at": Utc::now().timestamp(),
                "session": { "used_percent": 10.0, "resets_at": null }, "weekly": null })
    }

    #[test]
    fn a_pull_replaces_what_others_shared_before() {
        let mut store = Store::default();
        take_pull(&json!({ "devices": [device("pc", json!({ "accounts": [shared("x"), shared("y")] }))] }), "mac", &mut store);
        assert_eq!(store.all().len(), 2);
        // The PC stopped sharing y.
        take_pull(&json!({ "devices": [device("pc", json!({ "accounts": [shared("x")] }))] }), "mac", &mut store);
        let ids: Vec<String> = store.all().iter().map(|r| r.account_id()).collect();
        assert_eq!(ids, ["x"]);
        // Our own slot is ignored.
        take_pull(&json!({ "devices": [device("mac", json!({ "accounts": [shared("z")] })), device("pc", json!({ "accounts": [shared("x")] }))] }), "mac", &mut store);
        assert_eq!(store.all().len(), 1);
    }

    #[test]
    fn a_bad_entry_on_the_relay_never_blanks_good_numbers() {
        let mut store = Store::default();
        take_pull(&json!({ "devices": [device("pc", json!({ "accounts": [shared("x")] }))] }), "mac", &mut store);
        take_pull(&json!({ "devices": [
            device("pc", json!({ "accounts": "garbage" })),
            device("lap", json!({ "accounts": [shared("y")] })),
        ] }), "mac", &mut store);
        let mut ids: Vec<String> = store.all().iter().map(|r| r.account_id()).collect();
        ids.sort();
        assert_eq!(ids, ["x", "y"]);
    }

    #[test]
    fn one_unreadable_computer_holds_back_only_its_own_numbers() {
        // One bad file mustn't stop every other computer's withdrawn
        // account from going away.
        let mut store = Store::default();
        take_pull(&json!({ "devices": [
            device("pc", json!({ "accounts": [shared("x")] })),
            device("lap", json!({ "accounts": [shared("y"), shared("z")] })),
        ] }), "mac", &mut store);
        // lap stops sharing z; pc's file can't be read this time (keep).
        take_pull(&json!({ "devices": [device("lap", json!({ "accounts": [shared("y")] }))], "keep": ["pc"] }), "mac", &mut store);
        let mut ids: Vec<String> = store.all().iter().map(|r| r.account_id()).collect();
        ids.sort();
        assert_eq!(ids, ["x", "y"], "pc's x kept, lap's z gone");
    }

    #[test]
    fn two_computers_showing_the_same_account_each_keep_theirs() {
        // Readings kept per account only would let one computer leaving
        // take the other's copy too.
        let mut store = Store::default();
        let both = |pc: serde_json::Value, lap: serde_json::Value| json!({ "devices": [device("pc", pc), device("lap", lap)] });
        take_pull(&both(json!({ "accounts": [shared("x")] }), json!({ "accounts": [shared("x")] })), "mac", &mut store);
        assert_eq!(store.all().len(), 2);
        // lap stops sharing x while pc's file can't be read: pc's copy stays.
        take_pull(&json!({ "devices": [device("lap", json!({ "accounts": [] }))], "keep": ["pc"] }), "mac", &mut store);
        assert_eq!(store.all().iter().map(|r| r.account_id()).collect::<Vec<_>>(), ["x"]);
        store.clear_source("relay");
        assert!(store.all().is_empty());
    }

    #[test]
    fn a_test_run_only_counts_a_real_local_address_as_local() {
        assert!(Target::Relay("http://127.0.0.1:8787".into()).is_local_for_tests());
        assert!(Target::Relay("http://localhost:8787/".into()).is_local_for_tests());
        assert!(!Target::Relay("http://127.0.0.1:1@relay.example.com".into()).is_local_for_tests());
        assert!(!Target::Relay("http://127.0.0.1.example.com:80".into()).is_local_for_tests());
        assert!(!Target::Relay("https://relay.example.com".into()).is_local_for_tests());
    }

    #[test]
    fn an_unfinished_stop_is_remembered_for_try_again() {
        for t in [Target::Relay("https://r.dev".into()), Target::Folder("D:\\My Sync\\TKN View sync".into())] {
            let back = Target::from_unfinished(&t.unfinished()).unwrap();
            assert_eq!(back.key_place(), t.key_place());
        }
        assert!(Target::from_unfinished("").is_none());
        assert!(Target::from_unfinished("other x").is_none());
    }

    #[test]
    fn edits_count_only_from_the_computer_that_made_them() {
        let mut store = Store::default();
        let p = take_pull(&json!({ "devices": [device("pc", json!({ "accounts": [], "prefs": {
            "labels": [ { "id": "x", "label": "Mine", "at": 5, "by": "pc" }, { "id": "y", "label": "Forged", "at": 9, "by": "lap" } ],
            "order": { "ids": ["y"], "at": 9, "by": "lap" } } }))] }), "mac", &mut store);
        assert_eq!(p.labels.len(), 1);
        assert_eq!(p.labels[0].label, "Mine");
        assert!(p.order.is_none());
    }

    #[test]
    fn only_renames_are_sent() {
        let mut cfg = computer("pc", vec![acc("a", "Claude 1", 0), acc("b", "Mine", 200)]);
        cfg.accounts[1].label_by = "pc".into();
        cfg.order_at = 300;
        let p = prefs_of(&cfg);
        assert_eq!(p.labels.len(), 1);
        assert!(p.order.is_none()); // sync order off
        cfg.sync_names = false;
        assert!(prefs_of(&cfg).labels.is_empty());
    }

    #[test]
    fn extra_usage_from_another_computer_arrives_checked() {
        let shared = |extra: serde_json::Value| -> SharedAccount {
            serde_json::from_value(serde_json::json!({
                "id": "abc", "label": "", "provider": "claude", "plan": null, "observed_at": 1_700_000_000,
                "session": { "used_percent": 100.0, "resets_at": null }, "weekly": null, "extra": extra
            }))
            .unwrap()
        };
        let good = shared(serde_json::json!({ "enabled": true, "currency": "usd", "spent": 4.2, "limit": 50.0, "used_percent": 8.4 }));
        let x = to_reading(&good, None, "pc").unwrap().extra.unwrap();
        assert_eq!((x.currency.as_str(), x.spent, x.limit, x.used_percent, x.limit_reached), ("USD", Some(4.2), Some(50.0), Some(8.4), false));
        let odd = shared(serde_json::json!({ "enabled": true, "currency": "USD", "spent": -1.0, "limit": 0.0, "used_percent": 900.0 }));
        let x = to_reading(&odd, None, "pc").unwrap().extra.unwrap();
        assert_eq!((x.spent, x.limit, x.used_percent), (None, None, Some(100.0)));
        let bad = shared(serde_json::json!({ "enabled": true, "currency": "a very long currency" }));
        assert!(to_reading(&bad, None, "pc").unwrap().extra.is_none());
        // An older computer sends no "extra" at all.
        let old: SharedAccount = serde_json::from_value(serde_json::json!({
            "id": "abc", "label": "", "provider": "claude", "plan": null, "observed_at": 1_700_000_000, "session": null, "weekly": null
        }))
        .unwrap();
        assert!(old.extra.is_none());
    }

    #[test]
    fn a_raised_limit_and_the_estimates_travel_and_arrive_checked() {
        let now = Utc::now().timestamp();
        let a: SharedAccount = serde_json::from_value(serde_json::json!({
            "id": "abc", "label": "", "provider": "claude", "plan": null, "observed_at": now - 60,
            "session": null,
            "weekly": { "used_percent": 20.0, "resets_at": now + 86400, "raised_at": now + 3600 },
            "extra": { "enabled": true, "currency": "USD", "spent": 4.2, "week_points_per_dollar": 1.2, "tokens_per_dollar": 8e5 }
        }))
        .unwrap();
        let r = to_reading(&a, None, "pc").unwrap();
        // A raise "in the future" (a fast clock) is taken as when it was read.
        assert_eq!(r.weekly.as_ref().unwrap().raised_at.map(|t| t.timestamp()), Some(now - 60));
        let x = r.extra.unwrap();
        assert_eq!((x.week_points_per_dollar, x.tokens_per_dollar), (Some(1.2), Some(8e5)));
        // Sent as it was read; an older computer's message has neither.
        let back = SharedWindow::from(r.weekly.as_ref().unwrap());
        assert_eq!(back.raised_at, Some(now - 60));
        let old: SharedWindow = serde_json::from_value(serde_json::json!({ "used_percent": 5.0, "resets_at": null })).unwrap();
        assert_eq!(old.raised_at, None);
        assert!(!serde_json::to_string(&old).unwrap().contains("raised_at"));
    }

    #[test]
    fn the_relay_never_gets_emails_or_private_accounts() {
        let mut cfg = computer("pc", vec![
            acc("shared", "Home", 100),
            acc("hidden", "Secret", 100),
            acc("unshared", "Private", 100),
            acc("mail", "me@work.test", 100), // a name from before "@" was refused
        ]);
        for a in cfg.accounts.iter_mut() {
            a.label_by = "pc".into(); // renamed here
        }
        cfg.order_by = "pc".into();
        cfg.accounts[1].hidden = true;
        cfg.accounts[2].share = false;
        cfg.sync_order = true;
        cfg.order_ids = vec!["shared".into(), "hidden".into(), "unshared".into(), "mail".into()];
        cfg.order_at = 100;
        let mut store = Store::default();
        for (i, a) in cfg.accounts.iter_mut().enumerate() {
            // local readings for every account
            let email = format!("u{i}@example.com");
            a.id = crate::providers::account_id("claude", &email);
            a.email = Some(email.clone());
            store.put(Reading {
                provider: "claude".into(),
                email,
                source: "statusline".into(),
                observed_at: Utc::now(),
                session: Some(Used { used_percent: 10.0, resets_at: None, raised_at: None }),
                weekly: None,
                plan: None,
                free_resets: None,
                extra: None,
                remote: None,
            });
        }
        cfg.order_ids = cfg.accounts.iter().map(|a| a.id.clone()).collect();
        let body = payload(&cfg, &store);
        let text = body.to_string();
        assert!(!text.contains('@'), "an e-mail (or @) reached the relay: {text}");
        for private in [&cfg.accounts[1].id, &cfg.accounts[2].id] {
            assert!(!text.contains(private.as_str()), "removed / unshared account sent: {text}");
        }
        assert!(!text.contains("Secret") && !text.contains("Private"));
        assert!(text.contains("Home"));
        assert!(body.get("device_name").is_none()); // no name typed: none sent
        cfg.device_name = "Work MacBook".into();
        assert_eq!(payload(&cfg, &store)["device_name"], "Work MacBook");
        cfg.device_name = "me@work.test".into();
        assert!(payload(&cfg, &store).get("device_name").is_none());
        cfg.sync_names = false;
        let text = payload(&cfg, &store).to_string();
        assert!(!text.contains("Home"), "names sent with name sync off: {text}");
    }

    #[test]
    fn device_ids_are_checked() {
        assert!(device_ok("a1b2c3d4e5f6"));
        assert!(!device_ok("bad id"));
        assert!(!device_ok(""));
    }

    #[test]
    fn pairing_codes_are_easy_to_type_back() {
        for _ in 0..50 {
            let c = new_code();
            assert_eq!(c.len(), 14);
            assert_eq!(normalize_code(&c).unwrap(), c.replace('-', ""));
        }
        assert_eq!(normalize_code(" 7q4m k2xp-9rwd ").as_deref(), Some("7Q4MK2XP9RWD"));
        assert_eq!(normalize_code("7Q4M-K2XP-9RWO").as_deref(), Some("7Q4MK2XP9RW0")); // O read as zero
        assert_eq!(normalize_code("IL00-0000-0000").as_deref(), Some("110000000000")); // I and L read as one
        assert!(normalize_code("7Q4M-K2XP").is_none());
        assert!(normalize_code("7Q4M-K2XP-9RW!").is_none());
        assert!(normalize_code("UUUU-UUUU-UUUU").is_none()); // U isn't used
    }

    #[test]
    fn keys_are_long_and_random() {
        let (a, b) = (new_key(), new_key());
        assert_eq!(a.len(), 64);
        assert_ne!(a, b);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn a_key_is_only_used_for_its_own_relay() {
        let v1 = "tknview-relay-v1 https://a.dev k1";
        assert_eq!(key_from(v1, "https://a.dev", "https://b.dev").as_deref(), Some("k1"));
        assert_eq!(key_from(v1, "https://b.dev", "https://b.dev"), None); // never to another relay
        // A key stored by hand before 2026-12-12 belongs to the relay in the settings.
        assert_eq!(key_from(" bare ", "https://a.dev", "https://a.dev/").as_deref(), Some("bare"));
        assert_eq!(key_from("bare", "https://b.dev", "https://a.dev"), None);
        assert_eq!(key_from("bare", "https://a.dev", ""), None);
    }

    #[test]
    fn a_folder_key_is_found_even_with_spaces_in_the_path() {
        let place = r"folder:C:\Users\me\My OneDrive\TKN View sync";
        let v1 = format!("tknview-relay-v1 {place} k1");
        assert_eq!(key_from(&v1, place, "").as_deref(), Some("k1"));
        assert_eq!(key_from(&v1, r"folder:C:\Users\me\Dropbox\TKN View sync", ""), None);
        // A key for a folder is never sent to a relay, nor a bare key read as a folder's.
        assert_eq!(key_from(&v1, "https://a.dev", "https://a.dev"), None);
        assert_eq!(key_from("bare", place, ""), None);
    }

    #[test]
    fn only_https_relay_addresses() {
        assert_eq!(check_url(" https://r.example.workers.dev/ ").unwrap(), "https://r.example.workers.dev");
        assert!(check_url("http://r.example.workers.dev").is_err());
        assert!(check_url("").is_err());
        assert!(check_url("https://a b").is_err());
        assert!(check_url("https://user@evil.test").is_err());
        assert!(check_url("https://a.dev/?x=1").is_err());
        assert!(check_url("https://a.dev#x").is_err());
        assert!(check_url("https://").is_err());
    }

    #[test]
    fn the_computer_list_skips_bad_entries() {
        let v = json!({ "devices": [
            { "device": "abc", "received_at": 5, "snapshot": { "device_name": "Home PC" } },
            { "device": "bad id!", "received_at": 5, "snapshot": {} },
            { "device": "def", "snapshot": {} },
        ]});
        let d = seen_devices(&v);
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].name.as_deref(), Some("Home PC"));
    }

    #[test]
    fn each_computer_tells_the_others_its_version() {
        let sent = payload(&Config::default(), &Store::default());
        assert_eq!(sent["app"], json!(crate::update::CURRENT));
        let v = json!({ "devices": [
            { "device": "abc", "received_at": 5, "snapshot": { "app": "0.3.1" } },
            // From before versions were sent, or not a version: none shown.
            { "device": "def", "received_at": 5, "snapshot": {} },
            { "device": "ghi", "received_at": 5, "snapshot": { "app": "<b>soon</b>" } },
        ]});
        let d = seen_devices(&v);
        let versions: Vec<Option<&str>> = d.iter().map(|x| x.version.as_deref()).collect();
        assert_eq!(versions, vec![Some("0.3.1"), None, None]);
    }

    /// The real credential store, under a separate test name (never the
    /// relay key's). Not run by default: `cargo test -- --ignored credential_store`.
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    #[test]
    #[ignore]
    fn credential_store_round_trip() {
        let service = "TKN View relay-key-test";
        os_delete(service).unwrap();
        assert_eq!(os_load(service), None);
        let v = format!("{KEY_TAG} https://relay.example {}", new_key());
        os_store(service, &v).expect("store");
        assert_eq!(os_load(service).as_deref(), Some(v.as_str()));
        let v2 = format!("{KEY_TAG} https://relay.example {}", new_key());
        os_store(service, &v2).expect("overwrite");
        assert_eq!(os_load(service).as_deref(), Some(v2.as_str()));
        os_delete(service).unwrap();
        assert_eq!(os_load(service), None);
    }

    #[test]
    fn credential_blobs_decode() {
        let utf16: Vec<u8> = "k3y-abc".encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
        assert_eq!(decode_blob(&utf16).as_deref(), Some("k3y-abc"));
        assert_eq!(decode_blob(b"k3y-abcd").as_deref(), Some("k3y-abcd")); // even-length UTF-8
        assert_eq!(decode_blob(b"k3y-abc\n").as_deref(), Some("k3y-abc"));
        assert_eq!(decode_blob(b""), None);
        assert_eq!(decode_blob(b"  "), None);
    }

    #[test]
    fn relay_entries_are_per_installation_and_a_copy_is_noticed() {
        let v = json!({ "devices": [
            { "device": "slotaaaaaaaaaaaa", "received_at": 1, "snapshot": { "device": "samepc" } },
            { "device": "slotbbbbbbbbbbbb", "received_at": 1, "snapshot": { "device": "samepc" } },
            { "device": "samepc", "received_at": 1, "snapshot": {} },
            { "device": "oldpc1", "received_at": 1, "snapshot": {} },
        ]});
        let (v, legacy) = relay_entries(v, "samepc");
        assert!(legacy, "this computer's entry from before slots is noticed (and deleted after the next push)");
        let devs: Vec<(&str, &str)> = v["devices"].as_array().unwrap().iter().map(|d| (d["device"].as_str().unwrap(), d["from"].as_str().unwrap())).collect();
        assert_eq!(devs, [("samepc", "slotaaaaaaaaaaaa"), ("samepc", "slotbbbbbbbbbbbb"), ("oldpc1", "oldpc1")]);
        // Two installations with one id: exactly one moves.
        assert_ne!(super::super::folder::clash(&v, "samepc", "slotaaaaaaaaaaaa"), super::super::folder::clash(&v, "samepc", "slotbbbbbbbbbbbb"));
        let alone = json!({ "devices": [{ "device": "samepc", "from": "samepc", "snapshot": {} }] });
        assert!(!super::super::folder::clash(&alone, "samepc", "slotzzzzzzzzzzzz"), "its own old entry is not a copy");
    }

    #[test]
    fn a_cached_key_is_only_used_where_it_belongs() {
        let mut r = RelayState::default();
        r.reset(Some(("folder:D:\\Sync\\TKN View sync".into(), "k1".into())));
        assert_eq!(r.cached_for("folder:D:\\Sync\\TKN View sync").as_deref(), Some("k1"));
        assert_eq!(r.cached_for("https://old-relay.dev"), None); // a switch never sends it to the old relay
        let mut cfg = Config::default();
        cfg.relay_url = "https://old-relay.dev/".into();
        assert_eq!(Target::of(&cfg).unwrap().key_place(), "https://old-relay.dev");
        cfg.relay_url.clear();
        cfg.sync_folder = "D:\\Sync\\TKN View sync".into();
        assert_eq!(Target::of(&cfg).unwrap().key_place(), "folder:D:\\Sync\\TKN View sync");
    }

    #[test]
    fn stats_are_taken_only_from_the_entry_of_the_computer_they_claim() {
        let mut r = RelayState::default();
        let v = json!({ "devices": [
            { "device": "laptop01", "from": "slotlaptop", "snapshot": {} },
            { "device": "mypc0001", "from": "slotmine", "snapshot": {} },
        ]});
        r.slots = slots_of(&v);
        let m = |d: &str| json!({ "device": d });
        let got = r.vouched(
            [
                ("slotlaptop".to_string(), m("laptop01")), // its own entry: taken
                ("slotlaptop".to_string(), m("tablet01")), // claims another computer: not
                ("slotunknown".to_string(), m("laptop01")), // no live entry: not
                ("slotmine".to_string(), m("mypc0001")), // this computer's own: not
            ]
            .into_iter(),
            "slotmine",
            "mypc0001",
        );
        assert_eq!(got, vec![m("laptop01")]);
    }

    #[test]
    fn a_reset_keeps_the_stats_hook_and_forgets_what_was_sent() {
        let mut r = RelayState::default();
        r.stats_source = Some(std::sync::Arc::new(|_: &Config, _: &[u8; 32]| None));
        r.stats_sent = Some(("relay x".into(), json!({})));
        r.tag_key = Some([1; 32]);
        r.stats_in = vec![json!({})];
        r.reset(None);
        assert!(r.stats_source.is_some());
        assert!(r.stats_sent.is_none() && r.tag_key.is_none() && r.stats_in.is_empty());
        assert!(r.stats_due(Instant::now()));
    }

    #[test]
    fn a_folder_key_with_non_english_letters_survives_a_restart() {
        // A key bound to "C:\Users\José\..." must survive a restart.
        let v = "tknview-relay-v1 folder:C:\\Users\\José\\OneDrive\\TKN View sync k1";
        let utf16: Vec<u8> = v.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
        let back = decode_blob(&utf16).unwrap();
        assert_eq!(back, v);
        assert_eq!(key_from(&back, "folder:C:\\Users\\José\\OneDrive\\TKN View sync", "").as_deref(), Some("k1"));
    }
}
