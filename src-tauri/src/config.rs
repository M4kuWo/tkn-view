//! User settings, stored as JSON in the app's config folder
//! (macOS: ~/Library/Application Support/dev.local.tknview/config.json).
//! No secrets are stored here (the relay key lives in the OS credential store).

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Never run a provider check (Codex app-server, background /usage) more often than this.
pub const MIN_POLL_SECONDS: u64 = 120;
/// Pause provider checks after this long without keyboard/mouse input.
pub const IDLE_PAUSE_SECONDS: u64 = 10 * 60;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Account {
    /// Opaque id: a hash of provider + e-mail (`providers::account_id`).
    pub id: String,
    /// Short label shown on the card, e.g. "Office". Edit freely.
    pub label: String,
    /// "claude" | "codex" | "claude-api" (pay per use, no plan limits)
    pub provider: String,
    /// The account's e-mail, kept on this computer only (never synced).
    #[serde(default)]
    pub email: Option<String>,
    /// Share this account's numbers with my other computers (via the relay).
    #[serde(default = "yes")]
    pub share: bool,
    /// Known only from another computer (no e-mail here).
    #[serde(default)]
    pub remote: bool,
    /// Removed by the user: kept here so it isn't added again with its next
    /// reading; hidden from the cards and never shared. Settings can restore it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hidden: bool,
    /// When the user last renamed it (unix seconds; 0 = default name). The
    /// newest rename wins across computers when names are synced.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub label_at: i64,
    /// Which computer (`device_id`) made that rename: with `label_at` it is
    /// the edit's version, so the same edit relayed again never re-applies
    /// and two edits in the same second resolve the same way everywhere.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub label_by: String,
    /// Pre-2026-12-06 field; ignored, kept so old files still load.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub source: String,
}

fn yes() -> bool {
    true
}

fn is_zero(n: &i64) -> bool {
    *n == 0
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Seconds between provider checks (Codex app-server); local files are
    /// read every few seconds regardless.
    pub poll_seconds: u64,
    /// Show a "% left" next to the menu bar icon (macOS).
    pub menu_bar_percent: bool,
    /// Whose "% left" (`menubar`): an account id, "" = the first card,
    /// "*" = the lowest of all accounts.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub menu_bar_account: String,
    /// Show sample numbers instead of real data.
    pub demo: bool,
    pub green_above: f64,
    pub red_below: f64,
    /// Extra Claude Code config folders (`CLAUDE_CONFIG_DIR`) to read.
    pub claude_config_dirs: Vec<String>,
    /// Opt-in: run `claude -p "/usage"` when the numbers are stale (off by default).
    pub background_check: bool,
    /// Pause button / `tknview pause`: no provider checks and no sync until
    /// resumed, also after a restart.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub paused: bool,
    /// Relay address, e.g. https://tknview-relay.<you>.workers.dev (empty = no sync).
    pub relay_url: String,
    /// Shared-folder sync: the "TKN View sync" folder inside the user's cloud
    /// folder (empty = not syncing that way). Only one of this and
    /// `relay_url` is set at a time.
    pub sync_folder: String,
    /// A Stop whose cleanup didn't finish ("relay <address>" / "folder
    /// <path>"): Settings offers Try again. Empty normally.
    pub stop_unfinished: String,
    /// Random id for this computer on the relay (not its name).
    pub device_id: String,
    /// What my other computers call this one ("Work MacBook"). Typed by the
    /// user; empty = "Other computer". Never filled from the hostname.
    pub device_name: String,
    /// Take renames made on my other computers (and send mine). On by default.
    pub sync_names: bool,
    /// Take the card order set on my other computers (and send mine). Off by default.
    pub sync_order: bool,
    /// Stats sync sends projects as a keyed hash instead of their names
    /// (`stats::sync`). Off by default (user, 2026-12-13).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub hide_project_names: bool,
    /// Stats sync sends session titles with the sessions, so every computer
    /// shows what each session was about. On by default.
    pub share_session_titles: bool,
    /// Name sessions Claude Code left untitled with a small model, from
    /// their first prompts (`stats::namer`). Off by default.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub model_titles: bool,
    /// How the cards show Claude's extra usage: "money" (default),
    /// "percent" or "tokens" (`EXTRA_DISPLAYS`).
    pub extra_display: String,
    /// When the user last reordered the cards (unix seconds), on which
    /// computer, and the order itself as set then (ids this computer doesn't
    /// know yet included, so they land in place when they arrive).
    #[serde(skip_serializing_if = "is_zero")]
    pub order_at: i64,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub order_by: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub order_ids: Vec<String>,
    /// Pay-per-use accounts: the user's own monthly limit in dollars, by
    /// account id. None set: the card shows money spent, no bar to empty.
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub spend_limits: std::collections::BTreeMap<String, f64>,
    /// Card order = this order.
    pub accounts: Vec<Account>,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            poll_seconds: 180,
            menu_bar_percent: true,
            menu_bar_account: String::new(),
            demo: false,
            green_above: 50.0,
            red_below: 20.0,
            claude_config_dirs: vec![],
            background_check: false,
            paused: false,
            relay_url: String::new(),
            sync_folder: String::new(),
            stop_unfinished: String::new(),
            device_id: String::new(),
            device_name: String::new(),
            sync_names: true,
            sync_order: false,
            hide_project_names: false,
            share_session_titles: true,
            model_titles: false,
            extra_display: "money".into(),
            order_at: 0,
            order_by: String::new(),
            order_ids: vec![],
            spend_limits: Default::default(),
            accounts: vec![],
        }
    }
}

/// Longest alias (it has to fit under the icon on the card).
pub const MAX_LABEL: usize = 12;

/// The ways the cards can show Claude's extra usage.
pub const EXTRA_DISPLAYS: [&str; 3] = ["money", "percent", "tokens"];

/// A known display mode, or the default (an older or hand-edited config).
pub fn extra_display(mode: &str) -> &'static str {
    EXTRA_DISPLAYS.iter().find(|m| **m == mode).copied().unwrap_or("money")
}

/// Default alias for a new account: "Claude 1", "Claude 2", ... and "GPT",
/// "GPT 2", ... (the first free one).
pub fn default_label(provider: &str, taken: &[String]) -> String {
    let free = |l: &String| !taken.iter().any(|t| t.eq_ignore_ascii_case(l));
    if provider == "claude-api" {
        return ["Claude API".to_string()].into_iter().chain((2..).map(|n| format!("API {n}"))).find(|l| free(l)).unwrap();
    }
    if provider == "codex" {
        let first = "GPT".to_string();
        if free(&first) {
            return first;
        }
        return (2..).map(|n| format!("GPT {n}")).find(|l| free(l)).unwrap();
    }
    (1..).map(|n| format!("Claude {n}")).find(|l| free(l)).unwrap()
}

/// Names never carry an e-mail address: they go to the relay, e-mails never
/// leave the computer. Any "@" counts.
pub fn has_email(s: &str) -> bool {
    s.contains('@')
}

/// For names the user types: why it can't be used, if it can't.
pub fn check_name(s: &str) -> Result<(), String> {
    if has_email(s) {
        return Err("Names can't contain \"@\" (keeps e-mail addresses off the relay)".into());
    }
    Ok(())
}

/// Longest computer name.
pub const MAX_DEVICE_NAME: usize = 32;

/// A user-typed computer name: trimmed, at most `MAX_DEVICE_NAME` characters.
pub fn clean_device_name(s: &str) -> String {
    let s: String = s.trim().chars().filter(|c| !c.is_control()).take(MAX_DEVICE_NAME).collect();
    s.trim().to_string()
}

/// A user-typed alias: trimmed, at most `MAX_LABEL` characters; None if empty.
pub fn clean_label(s: &str) -> Option<String> {
    let s: String = s.trim().chars().filter(|c| !c.is_control()).take(MAX_LABEL).collect();
    let s = s.trim().to_string();
    (!s.is_empty()).then_some(s)
}

/// A test run's throwaway settings folder: `TKN_CONFIG_DIR`, only when it
/// is inside the system's temp folder and sample data is on (TKN_DEMO=1).
/// Test-only switches (a fixture account, the folder picker, files in
/// place of the credential store) work only then. The app refuses to start
/// with `TKN_CONFIG_DIR` anywhere else (lib.rs `check_test_isolation`).
pub fn test_dir() -> Option<std::path::PathBuf> {
    let d = std::path::PathBuf::from(std::env::var_os("TKN_CONFIG_DIR").filter(|v| !v.is_empty())?);
    let demo = std::env::var("TKN_DEMO").is_ok_and(|v| v == "1");
    (demo && crate::providers::folder::in_temp(&d)).then_some(d)
}

pub fn new_device_id() -> String {
    random_id()
}

fn random_id() -> String {
    let mut b = [0u8; 6];
    let _ = getrandom::fill(&mut b);
    b.iter().map(|x| format!("{x:02x}")).collect()
}

impl Config {
    /// Put the cards in `order_ids` order (accounts not in it keep their
    /// relative order, after the others).
    pub fn apply_order(&mut self) {
        if self.order_ids.is_empty() {
            return;
        }
        let ids = &self.order_ids;
        self.accounts.sort_by_key(|a| ids.iter().position(|x| *x == a.id).unwrap_or(usize::MAX));
    }

    pub fn path(config_dir: PathBuf) -> PathBuf {
        config_dir.join("config.json")
    }

    /// Write the config back, keeping the user's file format readable.
    pub fn save(&self, config_dir: PathBuf) -> Result<(), String> {
        let mut out = self.clone();
        if std::env::var("TKN_DEMO").map(|v| v == "1").unwrap_or(false) {
            out.demo = false; // don't persist the env-var override
        }
        std::fs::create_dir_all(&config_dir).map_err(|e| e.to_string())?;
        let path = Self::path(config_dir);
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(&out).unwrap()).map_err(|e| e.to_string())?;
        std::fs::rename(tmp, path).map_err(|e| e.to_string())
    }

    /// Load the config, creating or upgrading it as needed.
    pub fn load_or_create(config_dir: PathBuf) -> Config {
        let path = Self::path(config_dir.clone());
        let mut cfg = match std::fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_else(|e| {
                eprintln!("config.json is invalid ({e}); using defaults");
                Config::default()
            }),
            Err(_) => Config::default(),
        };
        let mut changed = !path.exists();
        // Placeholder cards from the sign-in era (no e-mail) can never match a
        // reading; real accounts are discovered from the data instead.
        let before = cfg.accounts.len();
        cfg.accounts.retain(|a| a.email.is_some() || a.remote);
        changed |= cfg.accounts.len() != before;
        // An empty name (taken from a computer with name sync off by an
        // older version) gets a default one.
        for i in 0..cfg.accounts.len() {
            if clean_label(&cfg.accounts[i].label).is_none() {
                let taken: Vec<String> = cfg.accounts.iter().map(|a| a.label.clone()).collect();
                cfg.accounts[i].label = default_label(&cfg.accounts[i].provider.clone(), &taken);
                changed = true;
            }
        }
        if cfg.device_id.is_empty() {
            cfg.device_id = random_id();
            changed = true;
        }
        // `npm run demo` (TKN_DEMO) must not write to the settings it reads.
        let demo_env = std::env::var("TKN_DEMO").map(|v| v == "1").unwrap_or(false);
        if changed && !demo_env {
            let _ = cfg.save(config_dir);
        }
        if std::env::var("TKN_DEMO").map(|v| v == "1").unwrap_or(false) {
            cfg.demo = true;
        }
        cfg.poll_seconds = cfg.poll_seconds.max(MIN_POLL_SECONDS); // be polite to the providers
        cfg
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_labels_are_unique() {
        let taken = vec!["Claude 1".to_string(), "gpt".to_string()];
        assert_eq!(default_label("claude", &[]), "Claude 1");
        assert_eq!(default_label("claude", &taken), "Claude 2");
        assert_eq!(default_label("codex", &[]), "GPT");
        assert_eq!(default_label("codex", &taken), "GPT 2");
        assert_eq!(default_label("claude-api", &[]), "Claude API");
        assert_eq!(default_label("claude-api", &["claude api".into()]), "API 2");
    }

    #[test]
    fn labels_are_cleaned() {
        assert_eq!(clean_label("  Work  ").as_deref(), Some("Work"));
        assert_eq!(clean_label("   "), None);
        assert_eq!(clean_label("abcdefghijklmnop").unwrap().chars().count(), MAX_LABEL);
    }

    #[test]
    fn names_with_email_are_refused() {
        assert!(check_name("me@work.test").is_err());
        assert!(check_name("Work MacBook").is_ok());
    }

    #[test]
    fn empty_names_get_a_default_on_load() {
        let dir = std::env::temp_dir().join(format!("tknview-cfg-test-{}", random_id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            Config::path(dir.clone()),
            r#"{"accounts":[{"id":"a","label":"","provider":"codex","remote":true}]}"#,
        )
        .unwrap();
        let cfg = Config::load_or_create(dir.clone());
        assert_eq!(cfg.accounts[0].label, "GPT");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn sync_defaults() {
        let cfg: Config = serde_json::from_str("{}").unwrap();
        assert!(cfg.sync_names);
        assert!(!cfg.sync_order);
        assert!(cfg.share_session_titles, "a settings file from before the option shares titles");
        assert!(!cfg.model_titles, "model titles only when asked for");
        assert_eq!(cfg.extra_display, "money");
        assert_eq!(extra_display("tokens"), "tokens");
        assert_eq!(extra_display("bitcoin"), "money", "an unknown mode shows money");
    }

    #[test]
    fn old_config_loads_and_drops_placeholders() {
        let dir = std::env::temp_dir().join(format!("tknview-cfg-test-{}", random_id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            Config::path(dir.clone()),
            r#"{"poll_seconds":60,"accounts":[{"id":"claude-own","label":"Office","provider":"claude","source":"app"}]}"#,
        )
        .unwrap();
        let cfg = Config::load_or_create(dir.clone());
        assert!(cfg.accounts.is_empty());
        assert_eq!(cfg.poll_seconds, MIN_POLL_SECONDS);
        assert_eq!(cfg.device_id.len(), 12);
        let _ = std::fs::remove_dir_all(dir);
    }
}
