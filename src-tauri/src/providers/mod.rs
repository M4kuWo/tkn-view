//! Data sources. Each source produces `Reading`s; the `Store` keeps the newest
//! reading per account and source, and `build_snapshot` merges them into what
//! the displays show. No source holds or reads a login.

pub mod claude_cache;
mod codex_server;
pub mod demo;
pub mod folder;
pub mod push_files;
pub mod relay;

use crate::config::{Account, Config};
use crate::model::{AccountUsage, Snapshot, Status, Thresholds, Window};
use chrono::{DateTime, Utc};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

/// One limit window as a source reports it (percent USED).
#[derive(Debug, Clone, PartialEq)]
pub struct Used {
    pub used_percent: f64,
    pub resets_at: Option<DateTime<Utc>>,
}

/// Reset times this close apart are the same window (a source may round).
const SAME_WINDOW: chrono::Duration = chrono::Duration::minutes(10);

/// Is `new` behind `old` for the same limit: an earlier window, or the
/// same window with less used? Within a window usage only goes up, so it
/// is then an old figure reported late. Every open Claude Code terminal
/// redraws its status line with the last numbers *it* saw, so an idle one
/// keeps sending a week's usage from days ago (and a 5-hour window that
/// already ended). Used for Claude only: Codex's numbers come from one
/// place, and a free reset may lower its usage inside a window.
/// showed 97% of the week left instead of 61% and "Session reset"; its
/// status-line readings went 31, 3, 31, 34, 3 within one week.
pub fn behind(new: &Used, old: &Used) -> bool {
    match (new.resets_at, old.resets_at) {
        (Some(n), Some(o)) if n < o - SAME_WINDOW => true,
        (Some(n), Some(o)) if (n - o).abs() <= SAME_WINDOW => new.used_percent < old.used_percent,
        (None, None) => new.used_percent < old.used_percent,
        _ => false,
    }
}

/// What one source saw for one account at one moment.
#[derive(Debug, Clone)]
pub struct Reading {
    /// "claude" | "codex"
    pub provider: String,
    /// The account's e-mail. Stays on this computer; other computers only
    /// ever see `account_id` (an opaque hash of it).
    pub email: String,
    /// "statusline", "usage-cache", "codex-app-server", "relay", "demo"
    pub source: String,
    pub observed_at: DateTime<Utc>,
    pub session: Option<Used>,
    pub weekly: Option<Used>,
    pub plan: Option<String>,
    /// Free resets the account has banked (Codex).
    pub free_resets: Option<crate::model::FreeResets>,
    /// Claude's extra usage, on or off, when the source says (the usage
    /// cache; the status line doesn't).
    pub extra: Option<crate::model::Extra>,
    /// Set for readings from other computers: they carry only the opaque
    /// id and label, never the e-mail (`email` is then empty).
    pub remote: Option<Remote>,
}

#[derive(Debug, Clone)]
pub struct Remote {
    pub id: String,
    pub label: String,
    /// The sending computer's name, if the user gave it one.
    pub device: Option<String>,
    /// The sending computer's id (which readings a pull may replace).
    pub from: String,
}

impl Reading {
    pub fn account_id(&self) -> String {
        match &self.remote {
            Some(r) => r.id.clone(),
            None => account_id(&self.provider, &self.email),
        }
    }
}

/// Opaque, stable id for an account: never reversible to the e-mail.
pub fn account_id(provider: &str, email: &str) -> String {
    let digest = Sha256::digest(format!("{provider}:{}", email.trim().to_lowercase()).as_bytes());
    digest.iter().take(6).map(|b| format!("{b:02x}")).collect()
}

/// The newest reading per (account, source), kept between refreshes.
#[derive(Default)]
pub struct Store {
    readings: HashMap<(String, String), Reading>,
    claude_cache_seen: HashMap<PathBuf, SystemTime>,
    /// Which account each `.claude.json` last gave, so its reading goes
    /// when the folder is no longer read.
    claude_cache_owner: HashMap<PathBuf, String>,
    /// Pay-per-use accounts' spend per day, by account id.
    spend: HashMap<String, push_files::SpendRecord>,
    codex: CodexSchedule,
}

#[derive(Default)]
struct CodexSchedule {
    last_check: Option<Instant>,
    last_hint_at: i64,
    failures: u32,
    retry_at: Option<Instant>,
}

/// Codex checks: after a Codex turn (hint), never more often than this...
const CODEX_HINTED_FLOOR: Duration = Duration::from_secs(180);
/// ...and without a hint (usage in the ChatGPT app or IDE sends none).
const CODEX_UNHINTED_EVERY: Duration = Duration::from_secs(600);
const MAX_BACKOFF: Duration = Duration::from_secs(30 * 60);

impl Store {
    pub fn put(&mut self, r: Reading) {
        // Another computer's reading is kept per computer: two computers
        // showing the same account each keep theirs.
        let source = match &r.remote {
            Some(m) => format!("{}@{}", r.source, m.from),
            None => r.source.clone(),
        };
        let key = (r.account_id(), source);
        let mut r = r;
        match self.readings.get(&key) {
            Some(old) if old.observed_at > r.observed_at => {}
            old => {
                // A window this reading has behind the one kept stays as kept.
                if let Some(old) = old.filter(|_| r.provider == "claude") {
                    for (new_w, old_w) in [(&mut r.session, &old.session), (&mut r.weekly, &old.weekly)] {
                        if let (Some(n), Some(o)) = (new_w.as_ref(), old_w.as_ref()) {
                            if behind(n, o) {
                                *new_w = Some(o.clone());
                            }
                        }
                    }
                }
                self.readings.insert(key, r);
            }
        }
    }

    /// Forget every reading from one source (e.g. "relay" before a pull).
    pub fn clear_source(&mut self, source: &str) {
        self.readings.retain(|_, r| r.source != source);
    }

    /// Forget the other computers' readings, except those from `keep` (whose
    /// latest numbers couldn't be read this time).
    pub fn clear_remote_except(&mut self, keep: &std::collections::HashSet<String>) {
        self.readings.retain(|_, r| r.remote.as_ref().map_or(true, |m| keep.contains(&m.from)));
    }

    /// All readings, newest first.
    pub fn all(&self) -> Vec<&Reading> {
        let mut v: Vec<&Reading> = self.readings.values().collect();
        v.sort_by(|a, b| b.observed_at.cmp(&a.observed_at));
        v
    }

    /// A pay-per-use account: its spend, plus a reading without windows so
    /// the account is found and added like any other.
    pub fn put_spend(&mut self, rec: push_files::SpendRecord, source: &str) {
        let r = Reading {
            provider: "claude-api".into(),
            email: rec.identity.clone(),
            source: source.into(),
            observed_at: rec.updated_at,
            session: None,
            weekly: None,
            plan: None,
            free_resets: None,
            extra: None,
            remote: None,
        };
        self.spend.insert(r.account_id(), rec);
        self.put(r);
    }

    pub fn spend_of(&self, id: &str) -> Option<&push_files::SpendRecord> {
        self.spend.get(id)
    }

    /// Cheap local sources: run on every tick.
    pub fn read_local(&mut self, cfg: &Config) {
        for rec in push_files::read_spend() {
            self.put_spend(rec, "statusline");
        }
        let pushed = push_files::read_all();
        let mut dirs: Vec<PathBuf> = cfg.claude_config_dirs.iter().map(PathBuf::from).collect();
        for (r, dir) in pushed {
            if let Some(d) = dir {
                dirs.push(d);
            }
            self.put(r);
        }
        let files = claude_cache::state_files(&dirs);
        // Folders no longer read (removed in settings): drop what they gave.
        let gone: Vec<PathBuf> = self.claude_cache_owner.keys().filter(|f| !files.contains(f)).cloned().collect();
        for f in gone {
            if let Some(id) = self.claude_cache_owner.remove(&f) {
                // Drop its reading; another folder with the same login (if
                // any) is read again below and gives its own.
                self.readings.remove(&(id.clone(), "usage-cache".to_string()));
                let others: Vec<PathBuf> =
                    self.claude_cache_owner.iter().filter(|(_, v)| **v == id).map(|(k, _)| k.clone()).collect();
                for o in others {
                    self.claude_cache_seen.remove(&o);
                }
            }
            self.claude_cache_seen.remove(&f);
        }
        for file in files {
            let mtime = std::fs::metadata(&file).and_then(|m| m.modified()).ok();
            if mtime.is_some() && self.claude_cache_seen.get(&file) == mtime.as_ref() {
                continue; // unchanged since last read
            }
            if let Some(m) = mtime {
                self.claude_cache_seen.insert(file.clone(), m);
            }
            if let Some(r) = claude_cache::read(&file) {
                self.claude_cache_owner.insert(file.clone(), r.account_id());
                self.put(r);
            }
        }
    }

    /// Is a Codex check due? `active` = the user isn't idle.
    pub fn codex_due(&mut self, active: bool) -> bool {
        let now = Instant::now();
        if self.codex.retry_at.map_or(false, |t| now < t) {
            return false;
        }
        let since = self.codex.last_check.map(|t| now - t);
        let hint = push_files::codex_hint_at();
        let hinted = hint > self.codex.last_hint_at;
        match since {
            None => true,
            Some(s) if hinted && s >= CODEX_HINTED_FLOOR => true,
            Some(s) => active && s >= CODEX_UNHINTED_EVERY,
        }
    }

    pub async fn read_codex(&mut self) {
        self.codex.last_check = Some(Instant::now());
        self.codex.last_hint_at = push_files::codex_hint_at();
        match codex_server::read().await {
            Ok(Some(r)) => {
                self.codex.failures = 0;
                self.codex.retry_at = None;
                self.put(r);
            }
            Ok(None) => {} // no ChatGPT login in Codex (or API-key mode): nothing to show
            Err(_) => {
                self.codex.failures += 1;
                let wait = CODEX_HINTED_FLOOR * 2u32.saturating_pow(self.codex.failures.min(4));
                self.codex.retry_at = Some(Instant::now() + wait.min(MAX_BACKOFF));
            }
        }
    }

    pub fn put_demo(&mut self) {
        for r in demo::readings() {
            self.put(r);
        }
        if let Some(r) = demo::test_reading() {
            self.put(r);
        }
    }
}

/// An account seen in the data but not in the config yet.
pub struct NewAccount {
    pub id: String,
    pub provider: String,
    /// None for accounts known only from other computers.
    pub email: Option<String>,
    /// The label the other computer uses, if any.
    pub label: Option<String>,
}

/// Local readings come first (newest first), so an account seen both here
/// and remotely is added with its e-mail.
pub fn new_accounts(cfg: &Config, store: &Store) -> Vec<NewAccount> {
    let mut all = store.all();
    all.sort_by_key(|r| r.remote.is_some());
    let mut out: Vec<NewAccount> = vec![];
    for r in all {
        let id = r.account_id();
        if cfg.accounts.iter().any(|a| a.id == id) || out.iter().any(|n| n.id == id) {
            continue;
        }
        out.push(NewAccount {
            id,
            provider: r.provider.clone(),
            email: r.remote.is_none().then(|| r.email.clone()),
            label: r.remote.as_ref().map(|x| x.label.clone()),
        });
    }
    out
}

/// Add newly seen accounts to the config (at the end of the card order).
/// A remote account keeps the other computer's name when names are synced
/// and the name is free here; otherwise it gets a default name ("Claude 1",
/// "GPT"...). New accounts take their place in a synced order. Returns
/// whether anything was added.
pub fn adopt(cfg: &mut Config, found: Vec<NewAccount>) -> bool {
    let mut added = false;
    for n in found {
        if cfg.accounts.iter().any(|a| a.id == n.id) {
            continue;
        }
        let taken: Vec<String> = cfg.accounts.iter().map(|a| a.label.clone()).collect();
        let theirs = n.label.as_deref().filter(|_| cfg.sync_names).filter(|l| !crate::config::has_email(l));
        let label = match theirs.and_then(crate::config::clean_label) {
            Some(l) if !taken.iter().any(|t| t.eq_ignore_ascii_case(&l)) => l,
            _ => crate::config::default_label(&n.provider, &taken),
        };
        cfg.accounts.push(Account {
            id: n.id,
            label,
            provider: n.provider,
            remote: n.email.is_none(),
            email: n.email,
            share: true,
            hidden: false,
            label_at: 0,
            label_by: String::new(),
            source: String::new(),
        });
        added = true;
    }
    if added {
        cfg.apply_order();
    }
    added
}

/// An account first seen from another computer becomes this computer's too
/// once it is read here (same login on both). Otherwise an account that
/// arrived from another computer first stays "remote", and its Share box
/// stays greyed out here.
pub fn mark_local(cfg: &mut Config, store: &Store) -> bool {
    let mut changed = false;
    for acc in cfg.accounts.iter_mut().filter(|a| a.remote) {
        if let Some(r) = store.all().into_iter().find(|r| r.remote.is_none() && r.source != "demo" && r.account_id() == acc.id) {
            acc.remote = false;
            acc.email = Some(r.email.clone());
            changed = true;
        }
    }
    changed
}

/// The name of the computer each remote-only account was last seen on.
pub fn seen_on(store: &Store) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for r in store.all() {
        // newest first: keep the first name found per account
        if let Some(Remote { id, device: Some(d), .. }) = &r.remote {
            out.entry(id.clone()).or_insert_with(|| d.clone());
        }
    }
    out
}

/// What this computer shares: for each shared account, the newest local
/// value of each window (never readings that came from the relay).
pub fn shareable(cfg: &Config, store: &Store) -> Vec<relay::SharedAccount> {
    let local: Vec<&Reading> = store.all().into_iter().filter(|r| r.remote.is_none() && r.source != "demo").collect();
    cfg.accounts
        .iter()
        .filter(|a| a.share && !a.hidden)
        .filter_map(|acc| {
            let rs: Vec<&Reading> = local.iter().copied().filter(|r| r.account_id() == acc.id).collect();
            let s = newest_window(&rs, |r| r.session.as_ref());
            let w = newest_window(&rs, |r| r.weekly.as_ref());
            // The older of the two times, so a shared reading never looks fresher than it is.
            let observed_at = [s.as_ref(), w.as_ref()].into_iter().flatten().map(|(r, _)| r.observed_at).min()?;
            Some(relay::SharedAccount {
                id: acc.id.clone(),
                // Only a suggestion for computers that haven't seen the
                // account yet; empty when names aren't synced.
                label: if cfg.sync_names && !crate::config::has_email(&acc.label) { acc.label.clone() } else { String::new() },
                provider: acc.provider.clone(),
                plan: rs.iter().find_map(|r| r.plan.clone()),
                free_resets: newest_free_resets(&rs),
                extra: newest_extra(&rs),
                observed_at: observed_at.timestamp(),
                session: s.map(|(_, u)| relay::SharedWindow::from(&u)),
                weekly: w.map(|(_, u)| relay::SharedWindow::from(&u)),
            })
        })
        .collect()
}

/// The newest reading's extra usage that says anything about it (on or off).
fn newest_extra(readings: &[&Reading]) -> Option<crate::model::Extra> {
    readings.iter().filter(|r| r.extra.is_some()).max_by_key(|r| r.observed_at).and_then(|r| r.extra.clone())
}

/// The newest reading's free resets that says anything about them.
fn newest_free_resets(readings: &[&Reading]) -> Option<crate::model::FreeResets> {
    readings.iter().filter(|r| r.free_resets.is_some()).max_by_key(|r| r.observed_at).and_then(|r| r.free_resets.clone())
}

/// One window's value across all of an account's readings: the furthest
/// along (latest window, most used in it, `behind`), then the newest.
fn newest_window<'a>(
    readings: &[&'a Reading],
    pick: impl Fn(&Reading) -> Option<&Used>,
) -> Option<(&'a Reading, Used)> {
    let claude = readings.first().is_some_and(|r| r.provider == "claude");
    readings.iter().filter_map(|r| pick(r).map(|u| (*r, u.clone()))).max_by(|(ra, a), (rb, b)| {
        if !claude {
            ra.observed_at.cmp(&rb.observed_at)
        } else if behind(a, b) {
            std::cmp::Ordering::Less
        } else if behind(b, a) {
            std::cmp::Ordering::Greater
        } else {
            ra.observed_at.cmp(&rb.observed_at)
        }
    })
}

/// What the displays show for each configured account.
pub fn build_snapshot(cfg: &Config, store: &Store) -> Snapshot {
    let now = Utc::now();
    let all = store.all();
    let accounts = cfg
        .accounts
        .iter()
        .filter(|a| !a.hidden)
        .map(|acc| {
            let mut out = present(acc, &all.iter().copied().filter(|r| r.account_id() == acc.id).collect::<Vec<_>>(), now);
            if acc.provider == "claude-api" {
                let source = all.iter().find(|r| r.account_id() == acc.id).map(|r| r.source.as_str()).unwrap_or("statusline");
                spend_card(&mut out, store.spend_of(&acc.id), cfg.spend_limits.get(&acc.id).copied(), chrono::Local::now(), source);
            }
            out
        })
        .collect();
    Snapshot {
        updated_at: Some(now),
        poll_seconds: cfg.poll_seconds,
        thresholds: Thresholds { green: cfg.green_above, red: cfg.red_below },
        accounts,
        sync_error: None,
        device_name: Some(cfg.device_name.trim().to_string()).filter(|n| !n.is_empty()),
        paused: None,
    }
}

/// A pay-per-use card: money spent today and this month (local calendar),
/// the last 14 days, and the user's limit if set.
pub fn spend_card(out: &mut AccountUsage, rec: Option<&push_files::SpendRecord>, limit: Option<f64>, now: chrono::DateTime<chrono::Local>, source: &str) {
    use chrono::{Datelike, Duration as D, NaiveDate, TimeZone};
    let Some(rec) = rec else {
        out.status = Status::Setup;
        out.message = Some("Waiting for the first reply in Claude Code".into());
        return;
    };
    let today = now.date_naive();
    let month_start = NaiveDate::from_ymd_opt(today.year(), today.month(), 1).unwrap();
    let next_month = if today.month() == 12 { NaiveDate::from_ymd_opt(today.year() + 1, 1, 1) } else { NaiveDate::from_ymd_opt(today.year(), today.month() + 1, 1) }.unwrap();
    let last_month_start = if today.month() == 1 { NaiveDate::from_ymd_opt(today.year() - 1, 12, 1) } else { NaiveDate::from_ymd_opt(today.year(), today.month() - 1, 1) }.unwrap();
    let sum = |from: NaiveDate, to: NaiveDate| rec.days.range(from..to).map(|(_, x)| x).sum::<f64>();
    let last_month = sum(last_month_start, month_start);
    let local_midnight = |d: NaiveDate| {
        chrono::Local.from_local_datetime(&d.and_hms_opt(0, 0, 0).unwrap()).earliest().map(|t| t.with_timezone(&Utc)).unwrap_or_else(|| Utc::now())
    };
    out.status = Status::Ok;
    out.message = None;
    out.warning = None;
    out.session = None;
    out.weekly = None;
    out.data_at = Some(rec.updated_at);
    out.source = Some(source.into());
    out.spend = Some(crate::model::Spend {
        currency: "USD".into(),
        today: rec.days.get(&today).copied().unwrap_or(0.0),
        month: sum(month_start, next_month),
        last_month: (last_month > 0.0).then_some(last_month),
        days: (0..14).rev().map(|i| rec.days.get(&(today - D::days(i))).copied().unwrap_or(0.0)).collect(),
        monthly_limit: limit.filter(|l| l.is_finite() && *l > 0.0),
        day_resets_at: local_midnight(today + D::days(1)),
        month_resets_at: local_midnight(next_month),
    });
}

fn present(acc: &Account, readings: &[&Reading], now: DateTime<Utc>) -> AccountUsage {
    let mut out = AccountUsage {
        id: acc.id.clone(),
        label: acc.label.clone(),
        provider: acc.provider.clone(),
        status: Status::Ok,
        message: None,
        warning: None,
        data_at: None,
        source: None,
        device: None,
        plan: readings.iter().find_map(|r| r.plan.clone()),
        session: None,
        weekly: None,
        free_resets: newest_free_resets(readings),
        spend: None,
        extra: newest_extra(readings).filter(|x| x.enabled),
    };
    let session = newest_window(readings, |r| r.session.as_ref());
    let weekly = newest_window(readings, |r| r.weekly.as_ref());
    if session.is_none() && weekly.is_none() {
        out.status = Status::Setup;
        out.message = Some("Waiting for the first reading".into());
        return out;
    }
    let mut expired = vec![];
    let mut to_window = |name: &str, w: Option<(&Reading, Used)>| -> Option<Window> {
        let (_, u) = w?;
        if u.resets_at.map_or(false, |t| t <= now) {
            expired.push(name.to_string()); // reset since we last heard: unknown, not 100%
            return None;
        }
        Some(Window { left: crate::model::left_from_used(u.used_percent), resets_at: u.resets_at })
    };
    out.session = to_window("Session", session.clone());
    out.weekly = to_window("Weekly", weekly.clone());
    let newest = [session, weekly].into_iter().flatten().max_by_key(|(r, _)| r.observed_at);
    if let Some((r, _)) = newest {
        out.data_at = Some(r.observed_at);
        out.source = Some(r.source.clone());
        out.device = r.remote.as_ref().and_then(|x| x.device.clone());
    }
    if !expired.is_empty() {
        // Short: it fills one slot at the bottom right of the card.
        out.warning = Some(format!("{} reset", expired.join(" + ")));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reading(email: &str, source: &str, mins_ago: i64, used: f64) -> Reading {
        let at = Utc::now() - chrono::Duration::minutes(mins_ago);
        Reading {
            provider: "claude".into(),
            email: email.into(),
            source: source.into(),
            observed_at: at,
            session: Some(Used { used_percent: used, resets_at: Some(Utc::now() + chrono::Duration::hours(1)) }),
            weekly: None,
            plan: None,
            free_resets: None,
            extra: None,
            remote: None,
        }
    }

    #[test]
    fn spend_card_counts_today_the_month_and_last_month() {
        use chrono::TimeZone;
        let d = |s: &str| chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap();
        let rec = push_files::SpendRecord {
            identity: "C:/x/.claude".into(),
            config_dir: None,
            days: [("2026-11-30", 4.0), ("2026-12-01", 1.0), ("2026-12-17", 2.0), ("2026-12-18", 0.5), ("2027-01-01", 9.0)]
                .into_iter()
                .map(|(k, v)| (d(k), v))
                .collect(),
            updated_at: Utc::now(),
        };
        let now = chrono::Local.with_ymd_and_hms(2026, 12, 18, 15, 0, 0).unwrap();
        let mut out = AccountUsage {
            id: "x".into(), label: "Claude API".into(), provider: "claude-api".into(), status: Status::Setup,
            message: Some("x".into()), warning: None, data_at: None, source: None, device: None, plan: None,
            session: None, weekly: None, free_resets: None, spend: None, extra: None,
        };
        spend_card(&mut out, Some(&rec), Some(50.0), now, "statusline");
        let s = out.spend.clone().unwrap();
        assert!(matches!(out.status, Status::Ok) && out.message.is_none());
        assert_eq!((s.today, s.month, s.last_month), (0.5, 3.5, Some(4.0)));
        assert_eq!(s.days.len(), 14);
        assert_eq!((s.days[13], s.days[12], s.days[0]), (0.5, 2.0, 0.0));
        assert_eq!(s.monthly_limit, Some(50.0));
        assert_eq!(s.month_resets_at, chrono::Local.with_ymd_and_hms(2027, 1, 1, 0, 0, 0).unwrap().with_timezone(&Utc));
        assert_eq!(s.day_resets_at, chrono::Local.with_ymd_and_hms(2026, 12, 19, 0, 0, 0).unwrap().with_timezone(&Utc));
        // No spend file yet: waiting, like any new account.
        let mut empty = out.clone();
        empty.spend = None;
        spend_card(&mut empty, None, None, now, "statusline");
        assert!(matches!(empty.status, Status::Setup) && empty.spend.is_none());
    }

    #[test]
    fn a_pay_per_use_account_is_found_by_its_spend_and_never_shared() {
        let mut store = Store::default();
        store.put_spend(
            push_files::SpendRecord { identity: "C:/x/.claude".into(), config_dir: None, days: Default::default(), updated_at: Utc::now() },
            "statusline",
        );
        let mut cfg = Config::default();
        let found = new_accounts(&cfg, &store);
        adopt(&mut cfg, found);
        assert_eq!(cfg.accounts.len(), 1);
        assert_eq!((cfg.accounts[0].provider.as_str(), cfg.accounts[0].label.as_str()), ("claude-api", "Claude API"));
        assert!(shareable(&cfg, &store).is_empty(), "spend stays on this computer");
        assert!(build_snapshot(&cfg, &store).accounts[0].spend.is_some());
    }

    #[test]
    fn id_is_stable_and_case_insensitive() {
        assert_eq!(account_id("claude", "A@x.test"), account_id("claude", " a@x.test"));
        assert_ne!(account_id("claude", "a@x.test"), account_id("codex", "a@x.test"));
        assert_eq!(account_id("claude", "a@x.test").len(), 12);
    }

    #[test]
    fn newest_reading_wins_across_sources() {
        let mut s = Store::default();
        s.put(reading("a@x.test", "statusline", 10, 50.0));
        s.put(reading("a@x.test", "usage-cache", 2, 60.0));
        let mut cfg = Config::default();
        cfg.accounts = vec![Account {
            id: account_id("claude", "a@x.test"),
            label: "A".into(),
            provider: "claude".into(),
            email: Some("a@x.test".into()),
            share: true,
            remote: false,
            hidden: false,
            label_at: 0,
            label_by: String::new(),
            source: String::new(),
        }];
        let snap = build_snapshot(&cfg, &s);
        let a = &snap.accounts[0];
        assert_eq!(a.session.as_ref().unwrap().left, 40.0);
        assert_eq!(a.source.as_deref(), Some("usage-cache"));
    }

    #[test]
    fn new_accounts_get_default_names_and_removed_ones_stay_removed() {
        let mut s = Store::default();
        s.put(reading("a@x.test", "statusline", 1, 10.0));
        s.put(reading("b@x.test", "statusline", 2, 10.0));
        let mut cfg = Config::default();
        let found = new_accounts(&cfg, &s);
        assert!(adopt(&mut cfg, found));
        let names: Vec<&str> = cfg.accounts.iter().map(|a| a.label.as_str()).collect();
        assert_eq!(names, ["Claude 1", "Claude 2"]);
        cfg.accounts[0].hidden = true;
        let found = new_accounts(&cfg, &s);
        assert!(found.is_empty());
        assert!(!adopt(&mut cfg, found));
        let snap = build_snapshot(&cfg, &s);
        assert_eq!(snap.accounts.len(), 1);
        assert_eq!(snap.accounts[0].label, "Claude 2");
        assert!(shareable(&cfg, &s).iter().all(|a| a.label != "Claude 1"));
    }

    #[test]
    fn remote_account_becomes_local_when_read_here() {
        let mut s = Store::default();
        let mut cfg = Config::default();
        cfg.accounts = vec![Account {
            id: account_id("claude", "a@x.test"),
            label: "Coder".into(),
            provider: "claude".into(),
            email: None,
            share: true,
            remote: true,
            hidden: false,
            label_at: 0,
            label_by: String::new(),
            source: String::new(),
        }];
        assert!(!mark_local(&mut cfg, &s));
        s.put(reading("a@x.test", "statusline", 1, 10.0));
        assert!(mark_local(&mut cfg, &s));
        assert!(!cfg.accounts[0].remote);
        assert_eq!(cfg.accounts[0].email.as_deref(), Some("a@x.test"));
    }

    #[test]
    fn with_name_sync_off_new_accounts_get_default_names() {
        let mut s = Store::default();
        let mut r = reading("", "relay", 1, 10.0);
        r.remote = Some(Remote { id: "x".into(), label: "Their name".into(), device: None, from: "x".into() });
        s.put(r);
        let mut cfg = Config::default();
        cfg.sync_names = false;
        let found = new_accounts(&cfg, &s);
        adopt(&mut cfg, found);
        assert_eq!(cfg.accounts[0].label, "Claude 1");
        let mut cfg = Config::default();
        let found = new_accounts(&cfg, &s);
        adopt(&mut cfg, found);
        assert_eq!(cfg.accounts[0].label, "Their name");
    }

    #[test]
    fn an_account_another_computer_stops_sharing_goes_away() {
        let mut s = Store::default();
        let mut r = reading("", "relay", 1, 10.0);
        r.remote = Some(Remote { id: "x".into(), label: "X".into(), device: None, from: "x".into() });
        s.put(r);
        s.put(reading("a@x.test", "statusline", 1, 10.0));
        s.clear_source("relay"); // what a pull does before taking the new list
        assert_eq!(s.all().len(), 1);
        assert_eq!(s.all()[0].source, "statusline");
    }

    #[test]
    fn an_idle_terminals_old_numbers_never_lower_the_card() {
        // As seen 2026-12-15: an idle terminal reports the week at 3% and a
        // 5-hour window that already ended, minutes after the real 31%.
        let week_end = Utc::now() + chrono::Duration::days(3);
        let w = |used: f64| Some(Used { used_percent: used, resets_at: Some(week_end) });
        let mut good = reading("a@x.test", "statusline", 5, 20.0);
        good.weekly = w(31.0);
        let mut stale = reading("a@x.test", "statusline", 1, 50.0);
        stale.session = Some(Used { used_percent: 50.0, resets_at: Some(Utc::now() - chrono::Duration::hours(3)) });
        stale.weekly = w(3.0);
        let mut s = Store::default();
        s.put(good);
        s.put(stale);
        let snap = build_snapshot(&cfg_with("a@x.test"), &s);
        let a = &snap.accounts[0];
        assert_eq!(a.weekly.as_ref().unwrap().left, 69.0);
        assert_eq!(a.session.as_ref().unwrap().left, 80.0);
        assert_eq!(a.warning, None, "no \"Session reset\" from an old window");

        // From another source too: the furthest-along figure wins.
        let mut cache = reading("a@x.test", "usage-cache", 0, 20.0);
        cache.weekly = w(3.0);
        s.put(cache);
        assert_eq!(build_snapshot(&cfg_with("a@x.test"), &s).accounts[0].weekly.as_ref().unwrap().left, 69.0);
    }

    #[test]
    fn a_real_reset_still_shows_at_once() {
        let mut s = Store::default();
        s.put(reading("a@x.test", "statusline", 10, 90.0));
        let mut next = reading("a@x.test", "statusline", 0, 2.0);
        next.session = Some(Used { used_percent: 2.0, resets_at: Some(Utc::now() + chrono::Duration::hours(5)) });
        s.put(next);
        assert_eq!(build_snapshot(&cfg_with("a@x.test"), &s).accounts[0].session.as_ref().unwrap().left, 98.0);
        // Same window, more used: the newer figure, as always.
        let mut more = reading("a@x.test", "statusline", 0, 4.0);
        more.session = Some(Used { used_percent: 4.0, resets_at: Some(Utc::now() + chrono::Duration::hours(5)) });
        s.put(more);
        assert_eq!(build_snapshot(&cfg_with("a@x.test"), &s).accounts[0].session.as_ref().unwrap().left, 96.0);
    }

    #[test]
    fn codex_takes_its_newest_figure_even_if_lower() {
        let mut s = Store::default();
        let mut a = reading("c@x.test", "codex-app-server", 5, 40.0);
        a.provider = "codex".into();
        let mut b = reading("c@x.test", "codex-app-server", 0, 0.0); // a free reset
        b.provider = "codex".into();
        s.put(a);
        s.put(b);
        assert_eq!(s.all()[0].session.as_ref().unwrap().used_percent, 0.0);
    }

    fn cfg_with(email: &str) -> Config {
        let mut cfg = Config::default();
        cfg.accounts = vec![Account {
            id: account_id("claude", email),
            label: "A".into(),
            provider: "claude".into(),
            email: Some(email.into()),
            share: true,
            remote: false,
            hidden: false,
            label_at: 0,
            label_by: String::new(),
            source: String::new(),
        }];
        cfg
    }

    fn extra_on(spent: f64) -> crate::model::Extra {
        crate::model::Extra { enabled: true, currency: "USD".into(), spent: Some(spent), limit: None, used_percent: None, limit_reached: false }
    }

    #[test]
    fn extra_usage_reaches_the_card_and_the_other_computers_only_while_on() {
        let cfg = cfg_with("a@x.test");
        let mut s = Store::default();
        let mut cache = reading("a@x.test", "usage-cache", 30, 100.0);
        cache.extra = Some(extra_on(4.2));
        s.put(cache);
        s.put(reading("a@x.test", "statusline", 1, 100.0)); // the status line says nothing about it
        assert_eq!(build_snapshot(&cfg, &s).accounts[0].extra, Some(extra_on(4.2)));
        assert_eq!(shareable(&cfg, &s)[0].extra, Some(extra_on(4.2)));
        // A newer reading saying "off" wins over an older "on", from any source.
        let mut off = reading("a@x.test", "test", 0, 100.0);
        off.extra = Some(crate::model::Extra { enabled: false, ..extra_on(0.0) });
        s.put(off);
        assert_eq!(build_snapshot(&cfg, &s).accounts[0].extra, None);
        assert_eq!(shareable(&cfg, &s)[0].extra.as_ref().map(|x| x.enabled), Some(false));
    }

    #[test]
    fn older_reading_never_replaces_newer() {
        let mut s = Store::default();
        s.put(reading("a@x.test", "statusline", 1, 70.0));
        s.put(reading("a@x.test", "statusline", 30, 10.0));
        assert_eq!(s.all()[0].session.as_ref().unwrap().used_percent, 70.0);
    }

    #[test]
    fn expired_window_is_unknown_not_full() {
        let mut r = reading("a@x.test", "statusline", 1, 90.0);
        r.session.as_mut().unwrap().resets_at = Some(Utc::now() - chrono::Duration::minutes(5));
        r.weekly = Some(Used { used_percent: 20.0, resets_at: Some(Utc::now() + chrono::Duration::days(2)) });
        let mut s = Store::default();
        s.put(r);
        let mut cfg = Config::default();
        cfg.accounts = vec![Account {
            id: account_id("claude", "a@x.test"),
            label: "A".into(),
            provider: "claude".into(),
            email: None,
            share: true,
            remote: false,
            hidden: false,
            label_at: 0,
            label_by: String::new(),
            source: String::new(),
        }];
        let a = &build_snapshot(&cfg, &s).accounts[0];
        assert!(a.session.is_none());
        assert!(a.warning.as_deref().unwrap().contains("Session"));
    }
}
