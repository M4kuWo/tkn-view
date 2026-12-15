//! Request log: one JSON line per request or check the app makes on a
//! provider's behalf (phase 1: background /usage runs, relay calls), to learn
//! how often checks hit rate limits. Never contains tokens or response bodies.
//!
//! macOS: ~/Library/Logs/dev.local.tknview/requests.jsonl
//! Rotated to requests.1.jsonl at 5 MB.

use serde_json::json;
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

static PATH: OnceLock<PathBuf> = OnceLock::new();
static WRITE: Mutex<()> = Mutex::new(());
const MAX_BYTES: u64 = 5 * 1024 * 1024;

pub fn init(log_dir: PathBuf) {
    let _ = std::fs::create_dir_all(&log_dir);
    let _ = PATH.set(log_dir.join("requests.jsonl"));
}

pub fn path() -> Option<PathBuf> {
    PATH.get().cloned()
}

/// Log one request or check. `kind` is e.g. "usage-probe" or "relay";
/// `fields` adds outcome details (status, ms, error) and never secrets.
#[allow(dead_code)] // first callers arrive in phase 1
pub fn record(account: &str, kind: &str, fields: serde_json::Value) {
    let mut line = json!({
        "ts": chrono::Local::now().to_rfc3339(),
        "account": account,
        "kind": kind,
    });
    if let (Some(obj), Some(extra)) = (line.as_object_mut(), fields.as_object()) {
        obj.extend(extra.clone());
    }
    append(&line.to_string());
}

fn append(line: &str) {
    let Some(path) = PATH.get() else { return };
    let _guard = WRITE.lock().unwrap();
    if std::fs::metadata(path).map(|m| m.len() > MAX_BYTES).unwrap_or(false) {
        let _ = std::fs::rename(path, path.with_file_name("requests.1.jsonl"));
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "{line}");
    }
}
