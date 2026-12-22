//! The snapshot is the single message every display consumes: the menu bar
//! panel today, the ESP32 / phone screen later. Keep it small and generic.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize)]
pub struct Window {
    /// Percent LEFT (0..=100). Displays show remaining, not used.
    pub left: f64,
    pub resets_at: Option<DateTime<Utc>>,
    /// The limit grew inside this window (an admin's grant or a plan
    /// change): usage dropped with the reset time unchanged, at this time.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub raised_at: Option<DateTime<Utc>>,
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
    /// Pay-per-use accounts (provider "claude-api"): money spent, in place
    /// of `session` / `weekly`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spend: Option<Spend>,
    /// Claude's extra usage, only while it's turned on for the account.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extra: Option<Extra>,
}

/// Claude's "extra usage": money the plan may spend once a window's limit
/// is used up. One monthly budget shared by both windows, in money, on its
/// own clock. Each display decides how to draw it (the panel: on the bar of
/// a used-up window).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Extra {
    /// Turned on for the account. Readings say "off" too, so a newer "off"
    /// replaces an older "on"; the snapshot only carries it when on.
    pub enabled: bool,
    pub currency: String,
    /// Spent this month, in whole units (dollars), if the source says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spent: Option<f64>,
    /// The monthly cap, if one is shown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<f64>,
    /// Percent of the cap used, only when there is a cap.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub used_percent: Option<f64>,
    /// The cap is reached: no extra usage until it resets.
    #[serde(default)]
    pub limit_reached: bool,
    /// Estimates for showing the money another way, learned from the
    /// account's own use on the computer that has its logs (`stats`):
    /// percentage points of the weekly limit a dollar of use moves...
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub week_points_per_dollar: Option<f64>,
    /// ...and tokens per dollar (all of them, re-read context included).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens_per_dollar: Option<f64>,
}

impl Extra {
    /// Only plausible values (another computer's reading included): a short
    /// currency code, money that is a finite amount >= 0, a percent 0..=100.
    pub fn sane(self) -> Option<Extra> {
        let money = |x: Option<f64>| x.filter(|v| v.is_finite() && *v >= 0.0 && *v < 1e9);
        let currency = self.currency.trim().to_ascii_uppercase();
        if currency.is_empty() || currency.len() > 8 || !currency.chars().all(|c| c.is_ascii_alphabetic()) {
            return None;
        }
        Some(Extra {
            enabled: self.enabled,
            currency,
            spent: money(self.spent),
            limit: money(self.limit).filter(|l| *l > 0.0),
            used_percent: self.used_percent.filter(|p| p.is_finite()).map(|p| p.clamp(0.0, 100.0)),
            limit_reached: self.limit_reached,
            week_points_per_dollar: self.week_points_per_dollar.filter(|v| v.is_finite() && *v > 0.0 && *v <= 100.0),
            tokens_per_dollar: self.tokens_per_dollar.filter(|v| v.is_finite() && *v > 0.0 && *v < 1e9),
        })
    }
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

/// Money spent by an account that pays per use (no plan limits): an
/// estimate at list price from Claude Code's own session costs. Displays
/// show it instead of the two windows.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Spend {
    pub currency: String,
    /// This local day so far.
    pub today: f64,
    /// This calendar month so far (local).
    pub month: f64,
    /// Last calendar month, if anything was spent then.
    pub last_month: Option<f64>,
    /// The last 14 local days, oldest first, today last.
    pub days: Vec<f64>,
    /// The user's own monthly limit, if they set one.
    pub monthly_limit: Option<f64>,
    /// Local midnight, and the start of next month.
    pub day_resets_at: DateTime<Utc>,
    pub month_resets_at: DateTime<Utc>,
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
    /// How displays show Claude's extra usage: "money", "percent" or
    /// "tokens" (the last two are estimates where there's no cap).
    pub extra_display: String,
}

/// Convert a provider's "percent used" into our "percent left".
pub fn left_from_used(used: f64) -> f64 {
    (100.0 - used).clamp(0.0, 100.0)
}
