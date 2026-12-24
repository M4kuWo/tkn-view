//! A copy of the Stats file from before a new version of the app loads it,
//! so an update that works the numbers out differently, or converts the
//! file, can always be undone. Made once per change of version (an update,
//! or going back to an older version that has this), from the exact bytes
//! the previous version saved, never over another copy; the newest `KEEP`
//! of the app's own copies are kept, and nothing else in the folder is
//! touched.

use serde::Deserialize;
use std::io::Write;
use std::path::{Path, PathBuf};

/// This app's version, written into the file with every save.
pub const APP: &str = env!("CARGO_PKG_VERSION");
/// Copies kept (each is the size of the Stats file, a few MB).
pub const KEEP: usize = 3;
/// The folder for the copies, beside the Stats file.
pub const DIR: &str = "backups";
const PREFIX: &str = "stats-backup-";

#[derive(Debug, PartialEq)]
pub enum Backup {
    /// Saved by this version: nothing to copy.
    NotNeeded,
    /// The bytes are in this copy (made now, or the newest copy already
    /// held exactly them).
    Saved(PathBuf),
    /// Couldn't copy them: nothing may be saved over the file until a copy
    /// is made.
    Failed(String),
}

#[derive(Deserialize)]
struct Head {
    /// Empty in files saved before this field (0.1.6 and older).
    #[serde(default)]
    app: String,
}

/// Which version saved these bytes: `Some("")` for one too old to say,
/// None if they aren't JSON at all.
pub fn saved_by(bytes: &[u8]) -> Option<String> {
    serde_json::from_slice::<Head>(bytes).ok().map(|h| h.app)
}

/// Before this version loads the bytes of the file at `path`: copy them if
/// another version saved them (`from`: `saved_by`).
pub fn before_loading(path: &Path, bytes: &[u8], from: &str) -> Backup {
    if from == APP {
        return Backup::NotNeeded;
    }
    keep(&path.parent().unwrap_or(Path::new(".")).join(DIR), bytes, from)
}

/// The version as part of a file name: only what a version is made of.
fn label(version: &str) -> &str {
    match version {
        "" => "older",
        v if is_version(v) => v,
        _ => "unknown",
    }
}

/// A version as the app's are numbered: three numbers (`0.1.7`), nothing
/// after them (a copy someone renamed `...-from-0.1.7-keep.json` or
/// `...0.1.7.keep.json` is theirs, and stays).
fn is_version(v: &str) -> bool {
    let parts: Vec<&str> = v.split('.').collect();
    parts.len() == 3 && parts.iter().all(|p| (1..=5).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_digit()))
}

/// One of the app's own copies (`.json`) or unfinished ones (`.tmp`): its
/// sequence number, from a name exactly as `keep` makes them:
/// `stats-backup-000004-20261223-201500-from-0.1.6.json` (the version, or
/// `older` or `unknown`). Anything else in the folder is someone else's.
fn own(name: &str) -> Option<(u64, bool)> {
    if !name.is_ascii() {
        return None;
    }
    let (rest, done) = match (name.strip_suffix(".json"), name.strip_suffix(".tmp")) {
        (Some(r), _) => (r, true),
        (_, Some(r)) => (r, false),
        _ => return None,
    };
    let rest = rest.strip_prefix(PREFIX)?;
    let (seq, rest) = (rest.get(..6)?, rest.get(6..)?);
    let (stamp, rest) = (rest.get(..16)?, rest.get(16..)?);
    let from = rest.strip_prefix("-from-")?;
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let stamp_ok = stamp.starts_with('-') && digits(&stamp[1..9]) && &stamp[9..10] == "-" && digits(&stamp[10..]);
    let from_ok = matches!(from, "older" | "unknown") || is_version(from);
    (digits(seq) && stamp_ok && from_ok).then(|| (seq.parse().unwrap_or(0), done))
}

/// The app's own entries in `dir`: (sequence, done, name). Err if the folder
/// couldn't be listed in full (then nothing is numbered or removed by it).
fn entries(dir: &Path) -> std::io::Result<Vec<(u64, bool, String)>> {
    let mut v = vec![];
    for e in std::fs::read_dir(dir)? {
        let name = e?.file_name().to_string_lossy().to_string();
        if let Some((seq, done)) = own(&name) {
            v.push((seq, done, name));
        }
    }
    v.sort();
    Ok(v)
}

fn keep(dir: &Path, bytes: &[u8], from: &str) -> Backup {
    let mine = match std::fs::create_dir_all(dir).and_then(|_| entries(dir)) {
        Ok(m) => m,
        Err(e) => return Backup::Failed(e.to_string()),
    };
    // Already there, as the newest copy (a restart before the first save).
    if let Some((_, _, name)) = mine.iter().rev().find(|e| e.1) {
        if std::fs::read(dir.join(name)).is_ok_and(|b| b == bytes) {
            prune(dir, name);
            return Backup::Saved(dir.join(name));
        }
    }
    // Numbered after every copy there, so the order is the order they were
    // made, whatever the clock or the version says.
    let seq = mine.iter().map(|e| e.0).max().map_or(1, |s| s + 1);
    let stamp = chrono::Utc::now().format("%Y%m%d-%H%M%S");
    let name = format!("{PREFIX}{seq:06}-{stamp}-from-{}.json", label(from));
    let to = dir.join(&name);
    let tmp = to.with_extension("tmp");
    // A name no one else has: this attempt's own unfinished file (only that
    // one is ever removed when the copy fails).
    let mut f = match std::fs::OpenOptions::new().write(true).create_new(true).open(&tmp) {
        Ok(f) => f,
        Err(e) => return Backup::Failed(e.to_string()),
    };
    let written = f.write_all(bytes).and_then(|_| f.sync_all()); // on the disk before the file may change
    drop(f);
    let made = written.and_then(|_| {
        if to.exists() {
            return Err(std::io::Error::other("a copy with that name is already there"));
        }
        std::fs::rename(&tmp, &to)
    });
    match made {
        Ok(()) => {
            prune(dir, &name);
            Backup::Saved(to)
        }
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            Backup::Failed(e.to_string())
        }
    }
}

/// Keep the newest `KEEP` of the app's own copies, and always `newest` (the
/// copy just made); take out older ones and unfinished ones left by an
/// earlier attempt. If the folder can't be listed in full, or a file can't
/// be removed, it stays until the next copy (one copy too many is better
/// than one lost).
fn prune(dir: &Path, newest: &str) {
    let Ok(mine) = entries(dir) else { return };
    let done = mine.iter().filter(|e| e.1).count();
    let mut extra = done.saturating_sub(KEEP);
    for (_, is_done, name) in &mine {
        if name == newest {
            continue;
        }
        if !is_done {
            let _ = std::fs::remove_file(dir.join(name));
        } else if extra > 0 {
            extra -= 1;
            let _ = std::fs::remove_file(dir.join(name));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("tknview-backup-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(dir.join(DIR))
            .map(|r| r.flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect())
            .unwrap_or_default();
        v.sort();
        v
    }

    fn copy(path: &Path, bytes: &str) -> Backup {
        let from = saved_by(bytes.as_bytes()).unwrap();
        before_loading(path, bytes.as_bytes(), &from)
    }

    #[test]
    fn bytes_another_version_saved_are_copied_exactly() {
        let d = folder("copy");
        let path = d.join("stats.json");
        // As 0.1.6 saved it (no version), with spacing and text kept as is.
        let old = "{\"version\":2,  \"prices\":1,\n \"stats\":{\"titles\":{\"s1\":\"Caf\u{e9} \u{2014} r\u{e9}sum\u{e9}\"}}}";
        assert_eq!(saved_by(old.as_bytes()).as_deref(), Some(""));
        let Backup::Saved(to) = copy(&path, old) else { panic!() };
        assert!(to.file_name().unwrap().to_string_lossy().ends_with("-from-older.json"), "{to:?}");
        assert_eq!(std::fs::read(&to).unwrap(), old.as_bytes());
        // Saved by this version: nothing to copy. Not JSON: no version.
        assert_eq!(copy(&path, &format!(r#"{{"app":"{APP}"}}"#)), Backup::NotNeeded);
        assert_eq!(saved_by(b"{ not json"), None);
        assert_eq!(names(&d).len(), 1);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn copies_keep_the_order_they_were_made_in_and_the_newest_three_stay() {
        let d = folder("order");
        let path = d.join("stats.json");
        // Within one second, versions that would sort otherwise by name.
    // (Tests use 0.0.x: never this app's own version, which needs no copy.)
        let mut made = vec![];
        for v in ["0.0.7", "0.0.8", "0.0.9", "0.0.6", "0.0.6-b"] {
            let Backup::Saved(to) = copy(&path, &format!(r#"{{"app":"{v}"}}"#)) else { panic!() };
            assert!(to.exists(), "{to:?}"); // what's returned is really there
            made.push(to);
        }
        let left = names(&d);
        assert_eq!(left.len(), KEEP, "{left:?}");
        for (name, v) in left.iter().zip(["0.0.9", "0.0.6", "0.0.6-b"]) {
            assert_eq!(std::fs::read_to_string(d.join(DIR).join(name)).unwrap(), format!(r#"{{"app":"{v}"}}"#));
        }
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_clock_set_back_doesnt_lose_the_new_copy() {
        let d = folder("clock");
        let path = d.join("stats.json");
        std::fs::create_dir_all(d.join(DIR)).unwrap();
        for seq in 1..=3 {
            std::fs::write(d.join(DIR).join(format!("{PREFIX}{seq:06}-20991231-235959-from-0.0.{seq}.json")), "later date").unwrap();
        }
        let Backup::Saved(to) = copy(&path, r#"{"app":"0.0.4"}"#) else { panic!() };
        assert!(to.exists());
        assert!(to.file_name().unwrap().to_string_lossy().starts_with(&format!("{PREFIX}000004-")));
        assert_eq!(names(&d).len(), KEEP);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn only_the_apps_own_copies_are_ever_removed() {
        let d = folder("own");
        let path = d.join("stats.json");
        let dir = d.join(DIR);
        std::fs::create_dir_all(&dir).unwrap();
        let theirs = [
            "stats-2020-manual.json",
            "stats-personal.tmp",
            "notes.txt",
            "stats-backup-mine.json",
            "stats-backup-000001-copy.json",
            "stats-backup-000001-20261223-201500-from-older-copy.json",
        ];
        for n in theirs {
            std::fs::write(dir.join(n), "keep me").unwrap();
        }
        // An unfinished copy from an attempt that didn't end.
        std::fs::write(dir.join(format!("{PREFIX}000001-20261223-100000-from-0.0.5.tmp")), "half").unwrap();
        for v in ["0.0.1", "0.0.2", "0.0.3", "0.0.4"] {
            assert!(matches!(copy(&path, &format!(r#"{{"app":"{v}"}}"#)), Backup::Saved(_)));
        }
        let left = names(&d);
        for n in theirs {
            assert_eq!(std::fs::read_to_string(dir.join(n)).unwrap(), "keep me", "{n}");
        }
        assert!(!left.iter().any(|n| n.ends_with("-from-0.0.5.tmp")), "{left:?}");
        assert_eq!(left.iter().filter(|n| own(n).is_some()).count(), KEEP, "{left:?}");
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn the_same_bytes_again_reuse_the_newest_copy() {
        let d = folder("same");
        let path = d.join("stats.json");
        let old = r#"{"app":"0.0.6","stats":{}}"#;
        let Backup::Saved(first) = copy(&path, old) else { panic!() };
        let Backup::Saved(again) = copy(&path, old) else { panic!() }; // restarted before the first save
        assert_eq!(first, again);
        assert_eq!(names(&d).len(), 1);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_copy_that_cant_be_made_says_so_and_leaves_nothing_behind() {
        let d = folder("fail");
        let path = d.join("stats.json");
        std::fs::write(d.join(DIR), "a file where the folder goes").unwrap();
        assert!(matches!(copy(&path, r#"{"app":"0.0.1"}"#), Backup::Failed(_)));
        assert_eq!(std::fs::read_to_string(d.join(DIR)).unwrap(), "a file where the folder goes");
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn only_a_plain_version_goes_into_the_name() {
        assert_eq!(label(""), "older");
        assert_eq!(label("0.1.7"), "0.1.7");
        assert_eq!(label("0.2.0-beta.1+abc"), "unknown");
        assert_eq!(label("../../x"), "unknown");
        assert_eq!(label("a/b"), "unknown");
        assert_eq!(label(&"9".repeat(40)), "unknown");
        assert_eq!(own("stats-backup-000012-20261223-201500-from-0.1.6.json"), Some((12, true)));
        assert_eq!(own("stats-backup-000012-20261223-201500-from-0.1.6.tmp"), Some((12, false)));
        assert_eq!(own("stats-backup-00001-20261223-201500-from-0.1.6.json"), None);
        assert_eq!(own("stats-backup-000012-2026122x-201500-from-0.1.6.json"), None);
        assert_eq!(own("stats-backup-000012-20261223-201500-from-a/b.json"), None);
        assert_eq!(own("stats-backup-000001-20261223-201500-from-older-copy.json"), None);
        assert_eq!(own("stats-backup-000001-20261223-201500-from-0.1.6 - Copy.json"), None);
        assert_eq!(own("stats-backup-000001-20261223\u{e9}01500-from-older.json"), None); // no panic either
        assert_eq!(own("stats-backup-000001-20261223-201500-from-unknown.json"), Some((1, true)));
        // Kept by hand under a name like the app's: not the app's to remove.
        assert_eq!(own("stats-backup-000001-20270103-120000-from-0.1.7.keep.json"), None);
        assert_eq!(own("stats-backup-000001-20270103-120000-from-0.1.7-keep.json"), None);
        assert_eq!(own("stats-backup-000001-20270103-120000-from-0.1.7+keep.json"), None);
    }
}
