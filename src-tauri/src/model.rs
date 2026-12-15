//! The snapshot is the single message every display consumes: the menu bar
//! panel today, the ESP32 / phone screen later. Keep it small and generic.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize)]
pub struct Window {
    /// Percent LEFT (0..=100). Displays show remaining, not used.
    pub left: f64,
    pub resets_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Ok,
    /// No live source is connected for this account yet.
    Setup,
    /// Temporary problem (network, unexpected response...).
    #[allow(dead_code)] // relay and background-check errors (later in phase 1)
    Error,
}

#[derive(Debug, Clone, Serialize)]
pub struct AccountUsage {
    pub id: String,
    pub label: String,
    pub provider: String,
    pub status: Status,
    pub message: Option<String>,
    /// Numbers are shown but the latest check failed (e.g. rate limited).
    pub warning: Option<String>,
    /// When the newest shown number was observed.
    pub data_at: Option<DateTime<Utc>>,
    /// Where the newest number came from: "statusline", "usage-cache",
    /// "codex-app-server", "relay", "demo".
    pub source: Option<String>,
    /// For numbers from another computer: its name, if the user named it.
    pub device: Option<String>,
    /// Plan name when the source reports one (e.g. "plus").
    pub plan: Option<String>,
    pub session: Option<Window>,
    pub weekly: Option<Window>,
    /// Free resets of the limits the account has banked (Codex), if the
    /// source says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub free_resets: Option<FreeResets>,
}

/// Free resets of the limits (Codex's "rate limit reset credits"): each one
/// empties the 5-hour and weekly windows once. Shown, never used, by TKN View.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FreeResets {
    pub available: u32,
    /// When the available ones expire, soonest first (those that don't, left out).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub expires: Vec<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Thresholds {
    /// Above this percent left: green.
    pub green: f64,
    /// Below this percent left: red. In between: amber.
    pub red: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Snapshot {
    pub updated_at: Option<DateTime<Utc>>,
    pub poll_seconds: u64,
    pub thresholds: Thresholds,
    pub accounts: Vec<AccountUsage>,
    /// Why syncing with the other computers isn't working, if it isn't.
    pub sync_error: Option<String>,
    /// The name the user gave the computer showing this snapshot, if any
    /// (displays label its own readings with it, else "This computer").
    pub device_name: Option<String>,
    /// Why this computer isn't checking right now ("Paused"), if it isn't:
    /// the numbers shown are the last ones it had.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paused: Option<String>,
}

/// Convert a provider's "percent used" into our "percent left".
pub fn left_from_used(used: f64) -> f64 {
    (100.0 - used).clamp(0.0, 100.0)
}
