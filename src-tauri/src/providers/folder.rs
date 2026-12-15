//! Sync through a folder the user's computers all see (OneDrive, iCloud
//! Drive, Dropbox, Google Drive, Syncthing, a network drive). No server.
//!
//! Inside the chosen folder, a "TKN View sync" folder holds:
//! - `tknview-sync.json`: marks it as set up, with a check value sealed with
//!   the sync key (a joining computer proves it got the right key);
//! - `<device id>.json`: each computer's latest numbers, the same body the
//!   relay gets, sealed with the sync key (XChaCha20-Poly1305), so the cloud
//!   service can't read them;
//! - `pair-<random>.json`: a pairing code's offer (10 minutes, one use): the
//!   key sealed with a key derived from the code by PBKDF2 (slow on purpose:
//!   someone with a copy of the file can't simply try every code).
//!
//! The key lives in the OS credential store (`relay::store_key`), bound to
//! this computer's path of the folder.

use base64::{engine::general_purpose::STANDARD as B64, Engine};
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

use super::relay::{device_ok, normalize_code, new_code};

pub const DIR_NAME: &str = "TKN View sync";
const MARKER: &str = "tknview-sync.json";
const CHECK: &[u8] = b"tknview-sync-check-v1";
const PAIR_TTL_SECS: i64 = 600;
/// A computer's file is a few KB; anything far bigger isn't ours.
const MAX_FILE: u64 = 1 << 20;
const PAD: usize = 4096;
/// Files looked at per pull (a folder full of junk can't stall sync).
const MAX_ENTRIES: usize = 512;
/// File numbers are milliseconds-ish: anything past 2^53 isn't ours.
const MAX_SEQ: i64 = 1 << 53;
const SET_UP_AGAIN: &str = "This shared folder was set up again by another computer (maybe at the same moment as this one). Stop sync here, then join it with a pairing code from a computer that syncs through it.";
/// PBKDF2-HMAC-SHA256 rounds for pairing codes (OWASP 2023: 600,000).
#[cfg(not(test))]
const PAIR_ROUNDS: u32 = 600_000;
#[cfg(test)]
const PAIR_ROUNDS: u32 = 1_000;

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

fn random<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    getrandom::fill(&mut b).expect("random numbers");
    b
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// The 32-byte key from its hex form (`relay::new_key`).
fn key_bytes(key: &str) -> Result<[u8; 32], String> {
    if key.len() != 64 || !key.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("The sync key isn't in the expected form".into());
    }
    let v: Vec<u8> = (0..key.len())
        .step_by(2)
        .filter_map(|i| key.get(i..i + 2).and_then(|h| u8::from_str_radix(h, 16).ok()))
        .collect();
    v.try_into().map_err(|_| "The sync key isn't in the expected form".to_string())
}

/// base64(nonce || ciphertext); `aad` ties it to its place (which file).
fn seal(key: &[u8; 32], plain: &[u8], aad: &[u8]) -> String {
    let cipher = XChaCha20Poly1305::new_from_slice(key).expect("32-byte key");
    let nonce_bytes = random::<24>();
    let nonce = XNonce::try_from(&nonce_bytes[..]).expect("24-byte nonce");
    let ct = cipher.encrypt(&nonce, Payload { msg: plain, aad }).expect("encrypt");
    let mut out = nonce_bytes.to_vec();
    out.extend(ct);
    B64.encode(out)
}

fn open(key: &[u8; 32], sealed: &str, aad: &[u8]) -> Option<Vec<u8>> {
    let raw = B64.decode(sealed.trim()).ok()?;
    if raw.len() < 24 + 16 {
        return None;
    }
    let cipher = XChaCha20Poly1305::new_from_slice(key).ok()?;
    let nonce = XNonce::try_from(&raw[..24]).ok()?;
    cipher.decrypt(&nonce, Payload { msg: &raw[24..], aad }).ok()
}

fn code_key(code: &str, salt: &[u8]) -> [u8; 32] {
    pbkdf2::pbkdf2_hmac_array::<pbkdf2::sha2::Sha256, 32>(code.as_bytes(), salt, PAIR_ROUNDS)
}

/// Replace a file atomically (temp name the readers skip, then rename).
fn write_atomic(path: &Path, text: &str) -> Result<(), String> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let tmp = path.with_file_name(format!(".{name}.{}.tmp", hex(&random::<4>())));
    std::fs::write(&tmp, text).map_err(|e| format!("Couldn't write in the shared folder: {e}"))?;
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("Couldn't write in the shared folder: {e}")
    })
}

/// The sync folder inside what the user picked (picking the sync folder
/// itself works too).
pub fn sync_dir(picked: &str) -> Result<PathBuf, String> {
    let p = PathBuf::from(picked.trim().trim_matches('"'));
    if picked.trim().is_empty() {
        return Err("Pick a folder".into());
    }
    if !p.is_dir() {
        return Err("That folder doesn't exist".into());
    }
    Ok(if p.file_name().map(|n| n == DIR_NAME).unwrap_or(false) { p } else { p.join(DIR_NAME) })
}

/// Inside the system's temp folder, resolved (so ".." or a link can't
/// lead out): where test runs may sync.
pub fn in_temp(p: &Path) -> bool {
    let real = |p: &Path| std::fs::canonicalize(p).ok();
    let (Some(p), Some(t)) = (real(p).or_else(|| p.parent().and_then(real)), real(&std::env::temp_dir())) else { return false };
    p.starts_with(t)
}

/// Where the key is bound in the credential store.
pub fn key_place(dir: &Path) -> String {
    format!("folder:{}", dir.display())
}

fn check_key(dir: &Path, key: &[u8; 32]) -> Result<bool, String> {
    marker_opens(dir, key).ok_or_else(|| "This folder isn't set up for TKN View sync (or its file hasn't arrived yet)".to_string())
}

const ALREADY_SET_UP: &str = "This folder is already set up for TKN View sync. Join it instead: Add a computer on one that syncs through it shows a pairing code.";

/// Does this key open the folder?
pub fn opens(dir: &Path, key: &str) -> bool {
    key_bytes(key).ok().is_some_and(|k| marker_opens(dir, &k) == Some(true))
}

/// Undo a setup that couldn't be finished: only a marker this key opens.
pub fn unmake(dir: &Path, key: &str) -> Result<(), String> {
    if opens(dir, key) {
        remove(&dir.join(MARKER))?;
    }
    Ok(())
}

/// First computer, step 1: is the folder free? (Then the caller makes and
/// stores the key before `setup` marks the folder, so a failed key store
/// never leaves a folder nobody can join.)
pub fn check_free(dir: &Path) -> Result<(), String> {
    if dir.join(MARKER).exists() {
        return Err(ALREADY_SET_UP.into());
    }
    Ok(())
}

/// First computer, step 2: make the sync folder for this key. Never
/// replaces a marker that appeared meanwhile.
pub fn setup(dir: &Path, key: &str) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("Couldn't make the sync folder: {e}"))?;
    let k = key_bytes(key)?;
    let text = serde_json::to_string_pretty(&json!({ "v": 1, "app": "TKN View", "check": seal(&k, CHECK, MARKER.as_bytes()) })).unwrap() + "\n";
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(dir.join(MARKER)).map_err(|e| {
        if e.kind() == std::io::ErrorKind::AlreadyExists {
            ALREADY_SET_UP.to_string()
        } else {
            format!("Couldn't write in the shared folder: {e}")
        }
    })?;
    f.write_all(text.as_bytes()).and_then(|_| f.sync_all()).map_err(|e| {
        let _ = std::fs::remove_file(dir.join(MARKER));
        format!("Couldn't write in the shared folder: {e}")
    })
}

// ------------------------------------------------------------- pairing
//
// Live, so "once" and "10 minutes" hold even against someone with a copy
// of the folder:
// 1. The inviter writes `pair-<id>.json`: a check value sealed with a key
//    derived from the code (lets the joiner tell a mistyped code). No key.
// 2. The joiner writes `pair-<id>-req-<r>.json`: a one-time X25519 public
//    key, sealed with the code's key.
// 3. The inviter, while Add a computer is open there and within its own 10
//    minutes, answers the first request only: `pair-<id>-ans-<r>.json`, the
//    sync key (and its rollback memory) sealed with a key from both one-time
//    keys and the code. Then it deletes the offer.
// The one-time secrets never leave memory, so saved copies of all these
// files open nothing later, even with the code.

const PAIR_CHECK: &[u8] = b"tknview-pair-v2";
/// Offers tried per join (each costs a slow key derivation).
const MAX_OFFERS_TRIED: usize = 8;

/// An open invitation on the inviting computer (in memory only).
pub struct Invite {
    pub code: String,
    pub file: PathBuf,
    id: String,
    code_key: [u8; 32],
    started: std::time::Instant,
    /// After answering: (answer file, where the joiner's "saved it" note
    /// will be, the answer key that seals it).
    answered: Option<(PathBuf, PathBuf, [u8; 32])>,
}

#[derive(Debug, PartialEq)]
pub enum PairState {
    /// No request yet.
    Waiting,
    /// Answered; waiting for the other computer to confirm it saved the key.
    Sent,
    /// The other computer confirmed.
    Joined,
    /// 10 minutes passed with no request.
    Expired,
    /// 10 minutes passed after answering, with no confirmation (the other
    /// computer may or may not have joined).
    Unconfirmed,
}

/// The key for the answer and the confirmation: from the shared secret,
/// the code, the offer and both one-time public keys (the whole exchange).
fn answer_key(shared: &[u8; 32], code_key: &[u8; 32], id: &str, request: &str, joiner: &[u8; 32], inviter: &[u8; 32]) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(b"tknview-pair-v4-answer\n");
    h.update(shared);
    h.update(code_key);
    h.update(id.as_bytes());
    h.update(b"\n");
    h.update(request.as_bytes());
    h.update(b"\n");
    h.update(joiner);
    h.update(inviter);
    h.finalize().into()
}

fn x25519_pair() -> (x25519_dalek::StaticSecret, [u8; 32]) {
    let secret = x25519_dalek::StaticSecret::from(random::<32>());
    let public = x25519_dalek::PublicKey::from(&secret).to_bytes();
    (secret, public)
}

/// Start inviting one new computer: returns the invitation (its code is
/// shown). Checks that this computer's key opens the folder first.
pub fn pair(dir: &Path, key: &str) -> Result<Invite, String> {
    let k = key_bytes(key)?;
    if !check_key(dir, &k)? {
        return Err("This computer's key doesn't open this sync folder".into());
    }
    let code = new_code();
    let salt = random::<16>();
    let id = hex(&random::<8>());
    let code_key = code_key(&normalize_code(&code).unwrap(), &salt);
    let file = dir.join(format!("pair-{id}.json"));
    let offer = json!({ "v": 2, "salt": B64.encode(salt), "expires_at": now() + PAIR_TTL_SECS, "check": seal(&code_key, PAIR_CHECK, id.as_bytes()) });
    write_atomic(&file, &serde_json::to_string(&offer).unwrap())?;
    Ok(Invite { code, file, id, code_key, started: std::time::Instant::now(), answered: None })
}

/// Inviter, while the code is shown: answer the first good request. `key`
/// is the sync key; `newest` this computer's rollback memory, handed over
/// so the new computer is protected from its first pull.
pub fn answer(dir: &Path, invite: &mut Invite, key: &str, newest: &std::collections::HashMap<String, i64>) -> Result<PairState, String> {
    let late = invite.started.elapsed().as_secs() > PAIR_TTL_SECS as u64;
    if let Some((ans, ack, ak)) = &invite.answered {
        let confirmed = read_json(ack)
            .filter(|v| v["v"].as_i64() == Some(2))
            .and_then(|v| v["sealed"].as_str().and_then(|s| open(ak, s, format!("ack:{}", invite.id).as_bytes())))
            .is_some_and(|p| p == b"saved");
        if confirmed || late {
            let _ = remove(ans);
            let _ = remove(ack);
        }
        return Ok(if confirmed {
            PairState::Joined
        } else if late {
            PairState::Unconfirmed
        } else {
            PairState::Sent
        });
    }
    if !check_key(dir, &key_bytes(key)?)? {
        return Err(SET_UP_AGAIN.into()); // never hand over a key the folder no longer accepts
    }
    if late {
        let _ = remove(&invite.file);
        for r in requests(dir, &invite.id) {
            let _ = remove(&r);
        }
        return Ok(PairState::Expired);
    }
    for req in requests(dir, &invite.id) {
        let Some(v) = read_json(&req) else { continue }; // still arriving
        if v["v"].as_i64() != Some(2) {
            let _ = remove(&req);
            continue;
        }
        let aad = format!("req:{}", invite.id);
        let joiner: Option<[u8; 32]> = v["sealed"].as_str().and_then(|s| open(&invite.code_key, s, aad.as_bytes())).and_then(|p| p.try_into().ok());
        let Some(joiner) = joiner else {
            let _ = remove(&req); // not made with this code: junk
            continue;
        };
        let (secret, public) = x25519_pair();
        let shared = secret.diffie_hellman(&x25519_dalek::PublicKey::from(joiner));
        if !shared.was_contributory() {
            let _ = remove(&req);
            continue;
        }
        let name = name_of(&req);
        let ak = answer_key(shared.as_bytes(), &invite.code_key, &invite.id, &name, &joiner, &public);
        let body = json!({ "key": key, "newest": newest });
        let ans_file = dir.join(name.replace("-req-", "-ans-"));
        let ack_file = dir.join(name.replace("-req-", "-ack-"));
        let ans = json!({ "v": 2, "from": B64.encode(public), "sealed": seal(&ak, body.to_string().as_bytes(), format!("ans:{}", invite.id).as_bytes()) });
        write_atomic(&ans_file, &serde_json::to_string(&ans).unwrap())?;
        // Once: the offer and every other request go.
        let _ = remove(&invite.file);
        for r in requests(dir, &invite.id) {
            let _ = remove(&r);
        }
        invite.answered = Some((ans_file, ack_file, ak));
        return Ok(PairState::Sent);
    }
    Ok(PairState::Waiting)
}

fn pair_files(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .take(MAX_ENTRIES)
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .map(|e| e.path())
        .filter(|p| p.file_name().map(|n| n.to_string_lossy().starts_with("pair-") && n.to_string_lossy().ends_with(".json")).unwrap_or(false))
        .collect()
}

fn name_of(p: &Path) -> String {
    p.file_name().unwrap_or_default().to_string_lossy().to_string()
}

/// Offers (`pair-<16 hex>.json`), newest first.
fn offers(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<(std::time::SystemTime, PathBuf)> = pair_files(dir)
        .into_iter()
        .filter(|p| {
            let n = name_of(p);
            n.len() == "pair-.json".len() + 16 && n[5..21].bytes().all(|b| b.is_ascii_hexdigit())
        })
        .map(|p| (std::fs::metadata(&p).and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH), p))
        .collect();
    v.sort_by(|a, b| b.0.cmp(&a.0));
    v.into_iter().map(|(_, p)| p).collect()
}

fn requests(dir: &Path, id: &str) -> Vec<PathBuf> {
    let prefix = format!("pair-{id}-req-");
    pair_files(dir).into_iter().filter(|p| name_of(p).starts_with(&prefix)).take(MAX_OFFERS_TRIED).collect()
}

/// A join waiting for its answer (on the joining computer, in memory only).
pub struct JoinRequest {
    id: String,
    code_key: [u8; 32],
    secret: [u8; 32],
    pub req_file: PathBuf,
    ans_file: PathBuf,
    ack_file: PathBuf,
}

/// What the other computer handed over.
#[derive(PartialEq)]
pub struct Answer {
    pub key: String,
    pub newest: std::collections::HashMap<String, i64>,
    ack_key: [u8; 32],
}

/// Never shows the key.
impl std::fmt::Debug for Answer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Answer({} computers known)", self.newest.len())
    }
}

/// Shows the request's file only: never the code's key or the secret.
impl std::fmt::Debug for JoinRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "JoinRequest({})", name_of(&self.req_file))
    }
}

/// New computer, step 1: find the offer this code opens and leave a request.
pub fn request(dir: &Path, typed_code: &str) -> Result<JoinRequest, String> {
    let code = normalize_code(typed_code).ok_or("That pairing code doesn't look right: it's 12 letters and digits, like 7Q4M-K2XP-9RWD")?;
    if !dir.join(MARKER).exists() {
        return Err("This folder isn't set up for TKN View sync (yet). Pick the same folder as on the other computer, and give the cloud service a moment to bring its files here.".into());
    }
    for offer in offers(dir).into_iter().take(MAX_OFFERS_TRIED) {
        let Some(v) = read_json(&offer).filter(|v| v["v"].as_i64() == Some(2)) else { continue };
        let id = name_of(&offer)[5..21].to_string();
        let Some(salt) = v["salt"].as_str().and_then(|s| B64.decode(s).ok()).filter(|s| s.len() == 16) else { continue };
        let ck = code_key(&code, &salt);
        if v["check"].as_str().and_then(|c| open(&ck, c, id.as_bytes())).as_deref() != Some(PAIR_CHECK) {
            continue;
        }
        let secret = random::<32>();
        let public = x25519_dalek::PublicKey::from(&x25519_dalek::StaticSecret::from(secret)).to_bytes();
        let r = hex(&random::<4>());
        let req_file = dir.join(format!("pair-{id}-req-{r}.json"));
        let ans_file = dir.join(format!("pair-{id}-ans-{r}.json"));
        let ack_file = dir.join(format!("pair-{id}-ack-{r}.json"));
        write_atomic(&req_file, &serde_json::to_string(&json!({ "v": 2, "sealed": seal(&ck, &public, format!("req:{id}").as_bytes()) })).unwrap())?;
        return Ok(JoinRequest { id, code_key: ck, secret, req_file, ans_file, ack_file });
    }
    Err("That code is unknown or expired here. Make a new one with Add a computer, or wait a moment for the cloud service to bring it to this computer.".into())
}

/// New computer, step 2 (repeated): the answer once it is here; None while
/// waiting. The answer stays until `confirm` (a failed save can retry).
pub fn collect(dir: &Path, req: &JoinRequest) -> Result<Option<Answer>, String> {
    let Some(v) = read_json(&req.ans_file) else { return Ok(None) };
    if v["v"].as_i64() != Some(2) {
        return Err("The other computer's answer is from another version of TKN View: update both".into());
    }
    let from: [u8; 32] = v["from"].as_str().and_then(|s| B64.decode(s).ok()).and_then(|b| b.try_into().ok()).ok_or("The other computer's answer is damaged")?;
    let secret = x25519_dalek::StaticSecret::from(req.secret);
    let mine = x25519_dalek::PublicKey::from(&secret).to_bytes();
    let shared = secret.diffie_hellman(&x25519_dalek::PublicKey::from(from));
    if !shared.was_contributory() {
        return Err("The other computer's answer is damaged".into());
    }
    let ak = answer_key(shared.as_bytes(), &req.code_key, &req.id, &name_of(&req.req_file), &mine, &from);
    let body: Value = v["sealed"]
        .as_str()
        .and_then(|s| open(&ak, s, format!("ans:{}", req.id).as_bytes()))
        .and_then(|p| serde_json::from_slice(&p).ok())
        .ok_or("The other computer's answer doesn't open with this code")?;
    let key = body["key"].as_str().unwrap_or_default().to_string();
    if !check_key(dir, &key_bytes(&key)?)? {
        return Err("The key from the other computer doesn't open this folder".into());
    }
    let newest = serde_json::from_value(body["newest"].clone()).unwrap_or_default();
    Ok(Some(Answer { key, newest, ack_key: ak }))
}

/// New computer, step 3, once the key and settings are saved: tell the
/// other computer (a sealed "saved" note) and clean up.
pub fn confirm(dir: &Path, req: &JoinRequest, answer: &Answer) -> Result<(), String> {
    let _ = dir;
    write_atomic(&req.ack_file, &serde_json::to_string(&json!({ "v": 2, "sealed": seal(&answer.ack_key, b"saved", format!("ack:{}", req.id).as_bytes()) })).unwrap())?;
    let _ = remove(&req.ans_file);
    let _ = remove(&req.req_file);
    Ok(())
}

/// New computer gave up waiting: take its request away.
pub fn abandon(req: &JoinRequest) {
    let _ = remove(&req.req_file);
}

/// Delete a file; already gone counts as done.
fn remove(file: &Path) -> Result<(), String> {
    match std::fs::remove_file(file) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!("couldn't delete {} ({e})", file.file_name().unwrap_or_default().to_string_lossy())),
        _ => Ok(()),
    }
}

/// Done / Stop: take this computer's invitation back, including an answer
/// already sent (a joiner that hasn't collected it then times out).
pub fn unpair(invite: &Invite) -> Result<(), String> {
    let mut r = remove(&invite.file);
    for f in requests(invite.file.parent().unwrap_or(Path::new(".")), &invite.id) {
        let _ = remove(&f);
    }
    if let Some((ans, ack, _)) = &invite.answered {
        r = r.and(remove(ans)).and(remove(ack));
    }
    r
}

/// Drop pairing leftovers a day old (by the file's time here, never by
/// what a file says: an offer's own expiry is the inviter's business, and a
/// computer with a fast clock must not delete a fresh one).
pub fn expire_offers(dir: &Path) {
    let day = std::time::Duration::from_secs(86_400);
    for f in pair_files(dir).into_iter().take(MAX_ENTRIES) {
        let old = std::fs::metadata(&f).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|age| age > day);
        if old {
            let _ = std::fs::remove_file(f);
        }
    }
}

/// This installation's file in a group: `<slot>.json`, where the slot is a
/// hash of a random value only this installation holds (see
/// `relay::install_secret`), the group and the device id. A copy of the
/// settings on another computer gets another slot, so it can't write over
/// this one's file (files named by device id could be overwritten by a
/// copied settings file before the clash was noticed).
pub fn slot(install_secret: &str, key: &str, device: &str) -> String {
    use sha2::{Digest, Sha256};
    hex(&Sha256::digest(format!("tknview-slot-v1\n{install_secret}\n{}\n{device}", group_id(key)).as_bytes())[..8])
}

/// This computer's numbers, sealed, in `<slot>.json`. Only into a folder
/// this key opens (never into one set up again, or not here yet).
pub fn push(dir: &Path, slot: &str, key: &str, body: &Value) -> Result<(), String> {
    if !device_ok(slot) {
        return Err("Bad file name".into());
    }
    let k = key_bytes(key)?;
    if !check_key(dir, &k)? {
        return Err(SET_UP_AGAIN.into());
    }
    // Padded to a whole number of 4 KB, so the file's size doesn't tell how
    // many accounts or how long the names are (trailing spaces are still
    // valid JSON).
    let mut plain = body.to_string().into_bytes();
    plain.resize(plain.len().div_ceil(PAD) * PAD, b' ');
    let sealed = seal(&k, &plain, slot.as_bytes());
    write_atomic(&dir.join(format!("{slot}.json")), &serde_json::to_string(&json!({ "v": 1, "sealed": sealed })).unwrap())
}

/// What this computer knows about one file in a group: the newest number
/// seen, when (this computer's clock, ms) it first saw it, and a hash of
/// its contents (the same number with other contents is refused).
#[derive(Debug, Default, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Seen {
    pub seq: i64,
    pub at: i64,
    #[serde(default)]
    pub digest: String,
}

/// Everyone's numbers, in the shape the relay answers with (so the same
/// merge rules apply): { devices: [{ device, from (slot), received_at
/// (ms), snapshot }], keep: [slots] }. `keep` lists files that couldn't be
/// used this time (still arriving, an older copy put back, tampered with
/// after it was known, or not read because there were too many): their
/// readings already shown stay, the others' are replaced. Files sealed for
/// another group are skipped. `newest`: this group's memory
/// (`Memory::group`), updated.
pub fn pull(dir: &Path, key: &str, newest: &mut std::collections::HashMap<String, Seen>) -> Result<Value, String> {
    use sha2::{Digest, Sha256};
    let k = key_bytes(key)?;
    let entries = std::fs::read_dir(dir).map_err(|_| "Can't read the shared folder (is it still there?)".to_string())?;
    // Still our group's folder? Two computers setting it up at once leave
    // one marker (plus a cloud "conflict copy"): the loser learns it here.
    match marker_opens(dir, &k) {
        None => return Ok(json!({ "devices": [], "keep": newest.keys().collect::<Vec<_>>() })), // not here (yet): keep what's shown
        Some(false) => return Err(SET_UP_AGAIN.into()),
        Some(true) => {}
    }
    let now_ms = chrono::Utc::now().timestamp_millis();
    let mut devices = vec![];
    let mut keep: Vec<String> = vec![];
    let mut count = 0;
    for e in entries.flatten() {
        count += 1;
        if count > MAX_ENTRIES {
            // Too many files: the ones not read keep what's shown.
            keep.extend(newest.keys().cloned());
            break;
        }
        let path = e.path();
        let name = path.file_name().unwrap_or_default().to_string_lossy().to_string();
        let Some(from) = name.strip_suffix(".json").filter(|d| device_ok(d) && !d.starts_with("pair-") && name != MARKER) else { continue };
        if !e.file_type().is_ok_and(|t| t.is_file()) {
            continue;
        }
        let known = newest.contains_key(from);
        let Some(v) = read_json(&path) else {
            keep.push(from.to_string()); // still arriving (or too big)
            continue;
        };
        let opened = (v["v"].as_i64() == Some(1)).then(|| v["sealed"].as_str().and_then(|s| open(&k, s, from.as_bytes()))).flatten();
        let Some((snapshot, digest)) = opened.and_then(|p| {
            let d = hex(&Sha256::digest(&p)[..16]);
            serde_json::from_slice::<Value>(&p).ok().map(|v| (v, d))
        }) else {
            if known {
                keep.push(from.to_string()); // a file we know, tampered with: keep its last numbers
            }
            continue; // otherwise another group's file
        };
        let sent_at = snapshot["sent_at"].as_i64().unwrap_or(0);
        // Each computer numbers its files (`seq`, never going back, kept
        // across restarts); an older copy than one already seen is ignored,
        // and so is the same number with other contents.
        let seq = snapshot["seq"].as_i64().unwrap_or(sent_at.saturating_mul(1000));
        if !(0..MAX_SEQ).contains(&seq) {
            continue;
        }
        let first_seen = match newest.get(from) {
            Some(n) if seq < n.seq => {
                keep.push(from.to_string());
                continue;
            }
            Some(n) if seq == n.seq && !n.digest.is_empty() && n.digest != digest => {
                keep.push(from.to_string());
                continue;
            }
            Some(n) if seq == n.seq => n.at,
            _ => now_ms,
        };
        newest.insert(from.to_string(), Seen { seq, at: first_seen, digest });
        if snapshot["withdrawn"].as_bool() == Some(true) {
            continue; // that computer left
        }
        // The computer it speaks for (older files: named after it).
        let device = snapshot["device"].as_str().filter(|d| device_ok(d)).unwrap_or(from).to_string();
        // Received: when it was written by its own clock, but never later
        // than when this computer first saw it (a computer whose clock runs
        // ahead can't make old numbers look fresh).
        let received = sent_at.saturating_mul(1000).min(first_seen);
        devices.push(json!({ "device": device, "from": from, "received_at": received, "snapshot": snapshot }));
    }
    Ok(json!({ "devices": devices, "keep": keep }))
}

/// Another installation in this folder uses this computer's device id (a
/// copied settings file). Only one of the two moves: the one whose slot
/// sorts after the other's, so they never both change.
pub fn clash(v: &Value, own_device: &str, own_slot: &str) -> bool {
    v["devices"].as_array().into_iter().flatten().any(|d| {
        // (An entry named by the device id itself is this computer's own,
        // from before slots: not a copy.)
        d["device"].as_str() == Some(own_device) && d["from"].as_str().is_some_and(|f| f != own_slot && f != own_device && own_slot > f)
    })
}

/// Does the marker open with this key? None: no readable marker (yet).
fn marker_opens(dir: &Path, k: &[u8; 32]) -> Option<bool> {
    let v = read_json(&dir.join(MARKER))?;
    if v["v"].as_i64() != Some(1) {
        return Some(false);
    }
    Some(v["check"].as_str().and_then(|c| open(k, c, MARKER.as_bytes())).as_deref() == Some(CHECK))
}

/// A small JSON file (at most MAX_FILE), or None (missing, arriving, too big).
fn read_json(path: &Path) -> Option<Value> {
    use std::io::Read;
    // Bounded while reading (a file can grow after a size check).
    let mut text = String::new();
    std::fs::File::open(path).ok()?.take(MAX_FILE + 1).read_to_string(&mut text).ok()?;
    if text.len() as u64 > MAX_FILE {
        return None;
    }
    serde_json::from_str(&text).ok()
}

/// The group a key belongs to, for keeping its memory apart from other
/// groups' (a hash of the key: says nothing about it).
pub fn group_id(key: &str) -> String {
    use sha2::{Digest, Sha256};
    hex(&Sha256::digest(format!("tknview-group-v1\n{key}").as_bytes())[..8])
}

/// Stop: replace this computer's numbers with a sealed, numbered "left"
/// note, so an old copy of its file put back later is refused like any
/// older number. Needs the key: Stop keeps it until this has worked.
pub fn leave(dir: &Path, slot: &str, key: &str, seq: i64) -> Result<(), String> {
    push(dir, slot, key, &json!({ "v": 1, "withdrawn": true, "seq": seq, "sent_at": now() })).map_err(|e| format!("this computer's file in the shared folder: {e}"))?;
    // Its stats go too (the others keep what they already have).
    match std::fs::remove_file(dir.join(format!("{slot}{STATS_SUFFIX}"))) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err("this computer's stats file in the shared folder couldn't be removed".into()),
    }
}

/// Each computer's stats (`stats::sync::Message`), next to its numbers in
/// a file of its own: `<slot>.stats.json`, which versions without stats
/// sync never read (a slot has no dot). Sealed like the numbers, with the
/// file's own name as associated data.
const STATS_SUFFIX: &str = ".stats.json";

pub fn push_stats(dir: &Path, slot: &str, key: &str, body: &Value) -> Result<(), String> {
    if !device_ok(slot) {
        return Err("Bad file name".into());
    }
    let k = key_bytes(key)?;
    if !check_key(dir, &k)? {
        return Err(SET_UP_AGAIN.into());
    }
    let name = format!("{slot}{STATS_SUFFIX}");
    let mut plain = body.to_string().into_bytes();
    plain.resize(plain.len().div_ceil(PAD) * PAD, b' ');
    let sealed = seal(&k, &plain, name.as_bytes());
    write_atomic(&dir.join(&name), &serde_json::to_string(&json!({ "v": 1, "sealed": sealed })).unwrap())
}

/// The other computers' stats files this key opens, with the slot each is
/// named by (others are skipped; which message is newest is the stats
/// side's to judge, by `rev`).
pub fn pull_stats(dir: &Path, key: &str, own_slot: &str) -> Result<Vec<(String, Value)>, String> {
    let k = key_bytes(key)?;
    if marker_opens(dir, &k) != Some(true) {
        return Ok(vec![]);
    }
    let entries = std::fs::read_dir(dir).map_err(|_| "Can't read the shared folder (is it still there?)".to_string())?;
    let mut out = vec![];
    for e in entries.flatten().take(MAX_ENTRIES) {
        let path = e.path();
        let name = path.file_name().unwrap_or_default().to_string_lossy().to_string();
        let Some(slot) = name.strip_suffix(STATS_SUFFIX).filter(|s| device_ok(s) && *s != own_slot).map(String::from) else { continue };
        if !e.file_type().is_ok_and(|t| t.is_file()) {
            continue;
        }
        let Some(v) = read_json(&path) else { continue };
        let opened = (v["v"].as_i64() == Some(1)).then(|| v["sealed"].as_str().and_then(|s| open(&k, s, name.as_bytes()))).flatten();
        if let Some(m) = opened.and_then(|p| serde_json::from_slice::<Value>(&p).ok()) {
            out.push((slot, m));
        }
    }
    Ok(out)
}

/// What this computer remembers about shared folders, kept across
/// restarts (`sync-state.json` in the settings folder; no secrets): the
/// number of its own last file, and per group the newest number seen from
/// each other computer.
#[derive(Debug, Default, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct Memory {
    pub seq: i64,
    #[serde(default)]
    pub groups: std::collections::HashMap<String, std::collections::HashMap<String, Seen>>,
    /// Per group: the number of this computer's last file that went out.
    #[serde(default)]
    pub published: std::collections::HashMap<String, i64>,
}

impl Memory {
    /// A damaged file is set aside (`sync-state.bad.json`) and memory starts
    /// over: numbers then start from the clock, never below the old ones.
    /// A file that can't be read (other than missing) is an error, never
    /// a silent fresh start.
    pub fn load(file: &Path) -> Result<Memory, String> {
        let text = match std::fs::read_to_string(file) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Memory::default()),
            Err(e) => return Err(format!("Couldn't read what sync has seen ({e})")),
        };
        Ok(match serde_json::from_str(&text) {
            Ok(m) => m,
            Err(_) => {
                let _ = std::fs::rename(file, file.with_file_name("sync-state.bad.json"));
                Memory::default()
            }
        })
    }

    pub fn save(&self, file: &Path) -> Result<(), String> {
        write_atomic(file, &serde_json::to_string(self).unwrap()).map_err(|e| format!("Couldn't save what sync has seen ({e})"))
    }

    pub fn group(&mut self, key: &str) -> &mut std::collections::HashMap<String, Seen> {
        self.groups.entry(group_id(key)).or_default()
    }

    /// The next file's number: up by one, and at least the time in ms (so
    /// it stays ahead even if this memory is lost), never going back.
    pub fn next_seq(&mut self) -> i64 {
        self.seq = (self.seq + 1).max(chrono::Utc::now().timestamp_millis());
        self.seq
    }

    /// This computer's file `seq` went out in this group.
    pub fn published(&mut self, key: &str, seq: i64) {
        let e = self.published.entry(group_id(key)).or_default();
        *e = (*e).max(seq);
    }

    /// What a new computer in this group starts with: the newest numbers
    /// seen here, plus this computer's own last file in this group.
    pub fn checkpoint(&mut self, key: &str, own_slot: &str) -> std::collections::HashMap<String, i64> {
        let own = self.published.get(&group_id(key)).copied().unwrap_or(0);
        let mut out: std::collections::HashMap<String, i64> = self.group(key).iter().map(|(d, n)| (d.clone(), n.seq)).collect();
        if own > 0 {
            out.insert(own_slot.to_string(), own);
        }
        out
    }

    /// Take an inviter's checkpoint (never going back).
    pub fn adopt(&mut self, key: &str, checkpoint: std::collections::HashMap<String, i64>) {
        let now_ms = chrono::Utc::now().timestamp_millis();
        let g = self.group(key);
        for (d, n) in checkpoint {
            if !(0..MAX_SEQ).contains(&n) {
                continue;
            }
            let e = g.entry(d).or_insert(Seen { seq: n, at: now_ms, digest: String::new() });
            if n > e.seq {
                *e = Seen { seq: n, at: now_ms, digest: String::new() };
            }
        }
    }
}

/// Cloud folders found on this computer, to offer first. Only checks that
/// the usual folders exist; reads nothing inside them.
pub fn cloud_folders(home: &Path, test: bool) -> Vec<(String, PathBuf)> {
    let mut out: Vec<(String, PathBuf)> = vec![];
    let mut add = |name: &str, p: PathBuf| {
        if p.is_dir() && !out.iter().any(|(_, q)| *q == p) {
            out.push((name.to_string(), p));
        }
    };
    if !test {
        for (var, name) in [("OneDriveConsumer", "OneDrive"), ("OneDrive", "OneDrive"), ("OneDriveCommercial", "OneDrive (work)")] {
            if let Some(p) = std::env::var_os(var).filter(|v| !v.is_empty()) {
                add(name, PathBuf::from(p));
            }
        }
    }
    add("OneDrive", home.join("OneDrive"));
    add("iCloud Drive", home.join("Library/Mobile Documents/com~apple~CloudDocs"));
    add("iCloud Drive", home.join("iCloudDrive"));
    add("Dropbox", home.join("Dropbox"));
    add("Google Drive", home.join("Google Drive"));
    if let Ok(entries) = std::fs::read_dir(home.join("Library/CloudStorage")) {
        for e in entries.flatten() {
            let n = e.file_name().to_string_lossy().to_string();
            if n.starts_with("GoogleDrive-") {
                add("Google Drive", e.path().join("My Drive"));
            } else if n.starts_with("OneDrive") {
                add("OneDrive", e.path());
            } else if n.starts_with("Dropbox") {
                add("Dropbox", e.path());
            }
        }
    }
    if cfg!(windows) && !test {
        for letter in 'D'..='Z' {
            add("Google Drive", PathBuf::from(format!("{letter}:\\My Drive")));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp() -> PathBuf {
        let d = std::env::temp_dir().join(format!("tknview-folder-{}", hex(&random::<6>())));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn new_setup(dir: &Path) -> String {
        check_free(dir).unwrap();
        let key = super::super::relay::new_key();
        setup(dir, &key).unwrap();
        key
    }

    fn body(n: f64) -> Value {
        json!({ "v": 2, "sent_at": now(), "device_name": "PC", "accounts": [{ "id": "a1", "provider": "claude", "observed_at": now(), "session": { "used_percent": n } }] })
    }

    #[test]
    fn set_up_pair_join_and_sync_both_ways() {
        let cloud = temp();
        let dir = sync_dir(cloud.to_str().unwrap()).unwrap();
        assert_eq!(dir, cloud.join(DIR_NAME));
        let key = new_setup(&dir);
        assert!(check_free(&dir).is_err(), "set up twice");
        assert!(setup(&dir, &super::super::relay::new_key()).unwrap_err().contains("already set up"), "a marker is never replaced");
        push(&dir, "pcpcpc", &key, &body(30.0)).unwrap();

        let mut invite = pair(&dir, &key).unwrap();
        let newest: std::collections::HashMap<String, i64> = [("pcpcpc".to_string(), 42)].into();
        assert_eq!(answer(&dir, &mut invite, &key, &newest).unwrap(), PairState::Waiting);
        let req = request(&dir, &invite.code.to_lowercase()).unwrap();
        assert_eq!(collect(&dir, &req).unwrap(), None, "no answer yet");
        assert_eq!(answer(&dir, &mut invite, &key, &newest).unwrap(), PairState::Sent);
        assert!(!invite.file.exists(), "the offer goes once answered");
        let got = collect(&dir, &req).unwrap().unwrap();
        assert_eq!(collect(&dir, &req).unwrap().unwrap(), got, "the answer stays until confirmed (a failed save can retry)");
        assert_eq!(answer(&dir, &mut invite, &key, &newest).unwrap(), PairState::Sent, "not joined until confirmed");
        confirm(&dir, &req, &got).unwrap();
        assert_eq!(answer(&dir, &mut invite, &key, &newest).unwrap(), PairState::Joined);
        assert!(!req.req_file.exists() && !req.ans_file.exists() && !req.ack_file.exists(), "all cleaned up");
        let (joined, checkpoint) = (got.key, got.newest);
        assert_eq!(joined, key);
        assert_eq!(checkpoint, newest, "the new computer gets the rollback memory");
        assert!(request(&dir, &invite.code).is_err(), "a code works once");

        push(&dir, "macmac", &joined, &body(55.0)).unwrap();
        let all = pull(&dir, &key, &mut Default::default()).unwrap();
        let devs: Vec<&str> = all["devices"].as_array().unwrap().iter().map(|d| d["device"].as_str().unwrap()).collect();
        assert_eq!(devs.len(), 2);
        assert!(devs.contains(&"pcpcpc") && devs.contains(&"macmac"));
        let mut mem = Memory::default();
        let mut b = body(55.0);
        b["seq"] = json!(mem.next_seq());
        push(&dir, "macmac", &joined, &b).unwrap();
        let mut newest = Default::default();
        assert_eq!(pull(&dir, &key, &mut newest).unwrap()["devices"].as_array().unwrap().len(), 2);
        let last = std::fs::read(dir.join("macmac.json")).unwrap();
        leave(&dir, "macmac", &joined, mem.next_seq()).unwrap();
        assert_eq!(pull(&dir, &key, &mut newest).unwrap()["devices"].as_array().unwrap().len(), 1, "left");
        // Its last file put back (a saved copy, a late replica): still gone.
        std::fs::write(dir.join("macmac.json"), &last).unwrap();
        assert_eq!(pull(&dir, &key, &mut newest).unwrap()["devices"].as_array().unwrap().len(), 1, "an old copy doesn't bring it back");
        let _ = std::fs::remove_dir_all(cloud);
    }

    #[test]
    fn the_cloud_sees_nothing_readable() {
        let cloud = temp();
        let dir = sync_dir(cloud.to_str().unwrap()).unwrap();
        let key = new_setup(&dir);
        push(&dir, "pcpcpc", &key, &body(30.0)).unwrap();
        let mut invite = pair(&dir, &key).unwrap();
        let req = request(&dir, &invite.code).unwrap();
        // Every file, including the request: nothing readable.
        let code = invite.code.clone();
        let check = |dir: &Path| {
            for f in std::fs::read_dir(dir).unwrap().flatten() {
                let text = std::fs::read_to_string(f.path()).unwrap();
                for secret in [key.as_str(), "claude", "device_name", "used_percent", code.as_str(), &code.replace('-', "")] {
                    assert!(!text.contains(secret), "{secret} readable in {:?}", f.file_name());
                }
            }
        };
        check(&dir);
        // Keep a copy of the offer and request, as a cloud service or a
        // backup could. After the answer, the answer is there too.
        let saved_offer = std::fs::read(&invite.file).unwrap();
        let saved_req = std::fs::read(&req.req_file).unwrap();
        answer(&dir, &mut invite, &key, &Default::default()).unwrap();
        check(&dir);
        let saved_ans: Vec<(PathBuf, Vec<u8>)> = std::fs::read_dir(&dir).unwrap().flatten().filter(|e| name_of(&e.path()).contains("-ans-")).map(|e| (e.path(), std::fs::read(e.path()).unwrap())).collect();
        assert_eq!(saved_ans.len(), 1);
        let got = collect(&dir, &req).unwrap().unwrap();
        confirm(&dir, &req, &got).unwrap();
        check(&dir);
        // Later, someone with every copy AND the code: put them all back and
        // join with a fresh request. Nobody answers (the inviter is gone),
        // and the old answer opens only with the old request's secret.
        std::fs::write(&invite.file, &saved_offer).unwrap();
        std::fs::write(&req.req_file, &saved_req).unwrap();
        std::fs::write(&saved_ans[0].0, &saved_ans[0].1).unwrap();
        let thief = request(&dir, &invite.code).unwrap();
        assert_eq!(collect(&dir, &thief).unwrap(), None);
        let stolen_answer = JoinRequest { id: thief.id.clone(), code_key: thief.code_key, secret: random::<32>(), req_file: thief.req_file.clone(), ans_file: saved_ans[0].0.clone(), ack_file: thief.ack_file.clone() };
        assert!(collect(&dir, &stolen_answer).is_err(), "an old answer doesn't open without the one-time secret");
        let _ = std::fs::remove_dir_all(cloud);
    }

    #[test]
    fn wrong_keys_codes_and_files_are_refused_or_skipped() {
        let cloud = temp();
        let dir = sync_dir(cloud.to_str().unwrap()).unwrap();
        let key = new_setup(&dir);
        let other = super::super::relay::new_key();
        assert!(pair(&dir, &other).is_err(), "a key that doesn't open the folder can't make codes");
        push(&dir, "pcpcpc", &key, &body(30.0)).unwrap();
        // Another group's file (its own folder's marker would let it write).
        std::fs::write(dir.join("intruder.json"), json!({ "v": 1, "sealed": seal(&key_bytes(&other).unwrap(), body(99.0).to_string().as_bytes(), b"intruder") }).to_string()).unwrap();
        assert!(push(&dir, "intruder", &other, &body(99.0)).unwrap_err().contains("set up again"), "never writes where its key doesn't open the marker");
        std::fs::write(dir.join("broken.json"), "{not json").unwrap();
        // A file renamed to look like another computer: sealed for its own name, so it doesn't open.
        std::fs::copy(dir.join("pcpcpc.json"), dir.join("fakepc.json")).unwrap();
        let devs: Vec<String> = pull(&dir, &key, &mut Default::default()).unwrap()["devices"].as_array().unwrap().iter().map(|d| d["device"].as_str().unwrap().to_string()).collect();
        assert_eq!(devs, vec!["pcpcpc".to_string()]);
        let mut invite = pair(&dir, &key).unwrap();
        let code = invite.code.clone();
        let code = &code;
        let wrong = if code.starts_with('0') { code.replacen('0', "1", 1) } else { format!("0{}", &code[1..]) };
        assert!(request(&dir, &wrong).unwrap_err().contains("unknown or expired"));
        assert!(request(&dir, "short").is_err());
        // A request not made with the code is thrown away, not answered.
        std::fs::write(dir.join(format!("pair-{}-req-junk.json", invite.id)), r#"{"v":2,"sealed":"AAAA"}"#).unwrap();
        assert_eq!(answer(&dir, &mut invite, &key, &Default::default()).unwrap(), PairState::Waiting);
        assert!(!dir.join(format!("pair-{}-req-junk.json", invite.id)).exists());
        // Two requests with the right code: only the first is answered.
        let a = request(&dir, code).unwrap();
        let b = request(&dir, code).unwrap();
        assert_eq!(answer(&dir, &mut invite, &key, &Default::default()).unwrap(), PairState::Sent);
        let got = [collect(&dir, &a).unwrap().is_some(), collect(&dir, &b).unwrap().is_some()];
        assert_eq!(got.iter().filter(|x| **x).count(), 1, "once");
        let _ = std::fs::remove_dir_all(cloud);
    }

    #[test]
    fn an_old_copy_or_a_half_arrived_file_keeps_the_newer_readings() {
        let cloud = temp();
        let dir = sync_dir(cloud.to_str().unwrap()).unwrap();
        let key = new_setup(&dir);
        let mut newest: std::collections::HashMap<String, Seen> = Default::default();
        let mut old = body(10.0);
        old["sent_at"] = json!(now() - 100);
        push(&dir, "macmac", &key, &old).unwrap();
        let saved_old = std::fs::read(dir.join("macmac.json")).unwrap();
        assert_eq!(pull(&dir, &key, &mut newest).unwrap()["keep"], json!([]));
        push(&dir, "macmac", &key, &body(20.0)).unwrap();
        assert_eq!(pull(&dir, &key, &mut newest).unwrap()["devices"].as_array().unwrap().len(), 1);
        std::fs::write(dir.join("macmac.json"), &saved_old).unwrap(); // put back by someone
        push(&dir, "pcpcpc", &key, &body(5.0)).unwrap(); // another computer, fine
        let v = pull(&dir, &key, &mut newest).unwrap();
        assert_eq!(v["keep"], json!(["macmac"]), "only that computer's numbers are held");
        assert_eq!(v["devices"].as_array().unwrap().len(), 1, "the other computer still updates");
        std::fs::write(dir.join("macmac.json"), "{\"v\":1,\"sea").unwrap(); // still arriving
        assert!(pull(&dir, &key, &mut newest).unwrap()["keep"].as_array().unwrap().contains(&json!("macmac")));
        // Valid JSON but tampered with: a known computer is held, an unknown one skipped.
        std::fs::write(dir.join("macmac.json"), r#"{"v":1,"sealed":"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"}"#).unwrap();
        std::fs::write(dir.join("strngr.json"), r#"{"v":1,"sealed":"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"}"#).unwrap();
        let keep = pull(&dir, &key, &mut newest).unwrap()["keep"].clone();
        assert!(keep.as_array().unwrap().contains(&json!("macmac")) && !keep.as_array().unwrap().contains(&json!("strngr")));
        let _ = std::fs::remove_dir_all(cloud);
    }

    #[test]
    fn numbered_files_survive_a_restart_and_a_clock_going_back() {
        let cloud = temp();
        let dir = sync_dir(cloud.to_str().unwrap()).unwrap();
        let key = new_setup(&dir);
        let mem_file = cloud.join("sync-state.json");
        let ahead = chrono::Utc::now().timestamp_millis() + 10 * 86_400_000;
        let mut sender = Memory { seq: ahead, ..Default::default() }; // numbered while the clock was 10 days ahead
        let mut b = body(10.0);
        b["seq"] = json!(sender.next_seq());
        push(&dir, "macmac", &key, &b).unwrap();
        let first = std::fs::read(dir.join("macmac.json")).unwrap();
        b["seq"] = json!(sender.next_seq());
        assert!(b["seq"].as_i64().unwrap() > ahead, "never goes back");
        push(&dir, "macmac", &key, &b).unwrap();
        let mut receiver = Memory::default();
        pull(&dir, &key, receiver.group(&key)).unwrap();
        receiver.save(&mem_file).unwrap();
        // Restart: the memory comes back from disk, and the old file is still refused.
        let mut again = Memory::load(&mem_file).unwrap();
        assert_eq!(again, receiver);
        std::fs::write(dir.join("macmac.json"), &first).unwrap();
        assert_eq!(pull(&dir, &key, again.group(&key)).unwrap()["keep"], json!(["macmac"]));
        // Another group's memory is kept apart.
        assert!(again.group(&super::super::relay::new_key()).is_empty());
        // A file number past the valid range is ignored, not trusted.
        let mut wild = body(1.0);
        wild["seq"] = json!(i64::MAX / 2);
        push(&dir, "wildpc", &key, &wild).unwrap();
        assert!(!pull(&dir, &key, again.group(&key)).unwrap()["devices"].as_array().unwrap().iter().any(|d| d["device"] == "wildpc"));
        // A damaged memory file is set aside, not trusted.
        std::fs::write(&mem_file, "{damaged").unwrap();
        assert_eq!(Memory::load(&mem_file).unwrap(), Memory::default());
        assert!(cloud.join("sync-state.bad.json").exists());
        // One that can't be read at all is an error, not a fresh start.
        assert!(Memory::load(&cloud).is_err());
        let _ = std::fs::remove_dir_all(cloud);
    }

    #[test]
    fn a_computer_with_a_fast_clock_cant_look_fresh_and_checkpoints_carry_over() {
        let cloud = temp();
        let dir = sync_dir(cloud.to_str().unwrap()).unwrap();
        let key = new_setup(&dir);
        let mut b = body(1.0);
        b["sent_at"] = json!(now() + 3600); // an hour ahead
        push(&dir, "fastpc", &key, &b).unwrap();
        let mut newest = Default::default();
        let first = pull(&dir, &key, &mut newest).unwrap()["devices"][0]["received_at"].as_i64().unwrap();
        assert!(first <= chrono::Utc::now().timestamp_millis());
        std::thread::sleep(std::time::Duration::from_millis(20));
        let again = pull(&dir, &key, &mut newest).unwrap()["devices"][0]["received_at"].as_i64().unwrap();
        assert_eq!(again, first, "same file: same age, it doesn't get fresher each pull");
        // Checkpoints: the inviter's view plus its own last number; never going back.
        let mut inviter = Memory { groups: [(group_id(&key), newest)].into(), ..Default::default() };
        let own = inviter.next_seq();
        inviter.published(&key, own);
        let cp = inviter.checkpoint(&key, "invite");
        assert!(Memory { seq: 5, ..Default::default() }.checkpoint(&key, "invite").get("invite").is_none(), "only what went out in this group");
        assert_eq!(cp["invite"], own);
        assert!(cp.contains_key("fastpc"));
        let mut joiner = Memory::default();
        joiner.group(&key).insert("fastpc".into(), Seen { seq: i64::MAX / 4, ..Default::default() });
        joiner.adopt(&key, cp.clone());
        assert_eq!(joiner.group(&key)["fastpc"].seq, i64::MAX / 4, "never going back");
        assert_eq!(joiner.group(&key)["invite"].seq, own);
        let _ = std::fs::remove_dir_all(cloud);
    }

    #[test]
    fn files_are_padded_so_their_size_tells_nothing() {
        let cloud = temp();
        let dir = sync_dir(cloud.to_str().unwrap()).unwrap();
        let key = new_setup(&dir);
        let mut big = body(1.0);
        big["device_name"] = json!("A much longer computer name than the other one");
        push(&dir, "aaaaaa", &key, &body(1.0)).unwrap();
        push(&dir, "bbbbbb", &key, &big).unwrap();
        let size = |n: &str| std::fs::metadata(dir.join(n)).unwrap().len();
        assert_eq!(size("aaaaaa.json"), size("bbbbbb.json"));
        assert_eq!(pull(&dir, &key, &mut Default::default()).unwrap()["devices"].as_array().unwrap().len(), 2, "padding still reads");
        let _ = std::fs::remove_dir_all(cloud);
    }

    #[test]
    fn a_folder_set_up_again_by_another_computer_says_so() {
        let cloud = temp();
        let dir = sync_dir(cloud.to_str().unwrap()).unwrap();
        let mine = new_setup(&dir);
        // The other computer's marker won (its setup reached the cloud first).
        std::fs::remove_file(dir.join(MARKER)).unwrap();
        let theirs = new_setup(&dir);
        assert!(pull(&dir, &theirs, &mut Default::default()).is_ok());
        assert!(pull(&dir, &mine, &mut Default::default()).unwrap_err().contains("set up again"));
        // A marker not here yet (cloud still bringing it) changes nothing shown.
        std::fs::remove_file(dir.join(MARKER)).unwrap();
        let mut known: std::collections::HashMap<String, Seen> = [("macmac".to_string(), Seen { seq: 1, at: 1, ..Default::default() })].into();
        assert_eq!(pull(&dir, &theirs, &mut known).unwrap()["keep"], json!(["macmac"]), "nothing shown is dropped");
        let _ = std::fs::remove_dir_all(cloud);
    }

    #[test]
    fn expired_offers_dont_work_and_are_cleaned_up() {
        let cloud = temp();
        let dir = sync_dir(cloud.to_str().unwrap()).unwrap();
        let key = new_setup(&dir);
        let mut invite = pair(&dir, &key).unwrap();
        let offer = invite.file.clone();
        // The inviter's own clock decides: after 10 minutes it answers nobody.
        let Some(past) = std::time::Instant::now().checked_sub(std::time::Duration::from_secs(601)) else { return };
        invite.started = past;
        let late = request(&dir, &invite.code).unwrap();
        assert_eq!(answer(&dir, &mut invite, &key, &Default::default()).unwrap(), PairState::Expired);
        // Answered but never confirmed: after 10 minutes it says so and cleans up.
        let mut answered = pair(&dir, &key).unwrap();
        let r = request(&dir, &answered.code).unwrap();
        assert_eq!(answer(&dir, &mut answered, &key, &Default::default()).unwrap(), PairState::Sent);
        answered.started = past;
        assert_eq!(answer(&dir, &mut answered, &key, &Default::default()).unwrap(), PairState::Unconfirmed);
        assert!(!r.ans_file.exists());
        assert!(!offer.exists() && !late.req_file.exists());
        assert_eq!(collect(&dir, &late).unwrap(), None);
        // Leftovers are swept by their age here, never by what they say: an
        // offer claiming it expired long ago (or a fast clock) stays a day.
        std::fs::write(&offer, json!({ "v": 2, "expires_at": 0 }).to_string()).unwrap();
        expire_offers(&dir);
        assert!(offer.exists(), "what a file says doesn't decide");
        let f = std::fs::File::options().write(true).open(&offer).unwrap();
        f.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(86_401)).unwrap();
        drop(f);
        expire_offers(&dir);
        assert!(!offer.exists(), "a day old: gone");
        let _ = std::fs::remove_dir_all(cloud);
    }

    #[test]
    fn a_copied_settings_file_gets_its_own_file_and_only_one_moves() {
        let cloud = temp();
        let dir = sync_dir(cloud.to_str().unwrap()).unwrap();
        let key = new_setup(&dir);
        // Same device id, two installations (different secrets): two files.
        let (a, b) = (slot("secret-a", &key, "samepc"), slot("secret-b", &key, "samepc"));
        assert_ne!(a, b);
        assert_ne!(slot("secret-a", &super::super::relay::new_key(), "samepc"), a, "differs per group");
        let mut one = body(10.0);
        one["device"] = json!("samepc");
        push(&dir, &a, &key, &one).unwrap();
        let mut two = body(90.0);
        two["device"] = json!("samepc");
        push(&dir, &b, &key, &two).unwrap();
        let v = pull(&dir, &key, &mut Default::default()).unwrap();
        assert_eq!(v["devices"].as_array().unwrap().len(), 2, "neither wrote over the other");
        // Exactly one of the two sees a clash and moves.
        assert_ne!(clash(&v, "samepc", &a), clash(&v, "samepc", &b));
        assert!(!clash(&v, "otherpc", &a));
        let _ = std::fs::remove_dir_all(cloud);
    }

    #[test]
    fn the_same_number_with_other_contents_is_refused() {
        let cloud = temp();
        let dir = sync_dir(cloud.to_str().unwrap()).unwrap();
        let key = new_setup(&dir);
        let mut b = body(10.0);
        b["seq"] = json!(1_000);
        push(&dir, "macmac", &key, &b).unwrap();
        let mut newest = Default::default();
        assert_eq!(pull(&dir, &key, &mut newest).unwrap()["devices"].as_array().unwrap().len(), 1);
        assert_eq!(pull(&dir, &key, &mut newest).unwrap()["keep"], json!([]), "the same file again is fine");
        b["accounts"][0]["session"]["used_percent"] = json!(99.0);
        push(&dir, "macmac", &key, &b).unwrap();
        let v = pull(&dir, &key, &mut newest).unwrap();
        assert_eq!(v["keep"], json!(["macmac"]));
        assert!(v["devices"].as_array().unwrap().is_empty());
        // A file bigger than the limit isn't read (it may still be growing).
        std::fs::write(dir.join("bigbig.json"), vec![b' '; (MAX_FILE + 1) as usize]).unwrap();
        assert!(read_json(&dir.join("bigbig.json")).is_none());
        let _ = std::fs::remove_dir_all(cloud);
    }

    #[test]
    fn done_takes_back_an_answer_already_sent() {
        let cloud = temp();
        let dir = sync_dir(cloud.to_str().unwrap()).unwrap();
        let key = new_setup(&dir);
        let mut invite = pair(&dir, &key).unwrap();
        let req = request(&dir, &invite.code).unwrap();
        assert_eq!(answer(&dir, &mut invite, &key, &Default::default()).unwrap(), PairState::Sent);
        assert!(req.ans_file.exists());
        unpair(&invite).unwrap();
        assert!(!req.ans_file.exists() && !invite.file.exists());
        assert_eq!(collect(&dir, &req).unwrap(), None, "the joiner then times out");
        let _ = std::fs::remove_dir_all(cloud);
    }

    #[test]
    fn joining_a_folder_that_isnt_set_up_says_so() {
        let cloud = temp();
        let dir = sync_dir(cloud.to_str().unwrap()).unwrap();
        assert!(request(&dir, "7Q4M-K2XP-9RWD").unwrap_err().contains("isn't set up"));
        assert!(sync_dir(cloud.join("missing").to_str().unwrap()).is_err());
        let _ = std::fs::remove_dir_all(cloud);
    }

    #[test]
    fn test_runs_only_sync_inside_the_temp_folder() {
        let d = temp();
        assert!(in_temp(&d));
        assert!(in_temp(&d.join("TKN View sync")), "not made yet: its parent decides");
        let escape = d.join("..").join("..").join("..").join("..").join("..").join("..");
        assert!(!in_temp(&escape), ".. can't lead out");
        assert!(!in_temp(Path::new(env!("CARGO_MANIFEST_DIR"))));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn cloud_folders_are_found_by_name_only() {
        let home = temp();
        std::fs::create_dir_all(home.join("OneDrive")).unwrap();
        std::fs::create_dir_all(home.join("Library/CloudStorage/GoogleDrive-x@y.test/My Drive")).unwrap();
        let found = cloud_folders(&home, true);
        let names: Vec<&str> = found.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, vec!["OneDrive", "Google Drive"]);
        let _ = std::fs::remove_dir_all(home);
    }
}
