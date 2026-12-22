//! The number next to the menu bar icon and in its tooltip (macOS only):
//! one account the user picks (`Config::menu_bar_account`), its lower
//! window, marked S (5-hour) or W (weekly), so it doesn't jump between
//! accounts and windows. "" = the first card; "*" = the lowest of all.

use crate::model::{AccountUsage, Snapshot, Status};

/// Every account, lowest first (the old behaviour, still a choice).
pub const LOWEST: &str = "*";

#[derive(Debug, Clone, PartialEq)]
pub struct Shown {
    pub label: String,
    /// "S" or "W".
    pub window: &'static str,
    pub left: f64,
}

impl Shown {
    /// Next to the icon: "W 61%".
    pub fn title(&self) -> String {
        format!("{} {:.0}%", self.window, self.left)
    }

    /// In the tooltip: "Office: weekly 61% left".
    pub fn tooltip(&self) -> String {
        let w = if self.window == "S" { "5-hour" } else { "weekly" };
        format!("{}: {w} {:.0}% left", self.label, self.left)
    }
}

/// An account's lower window.
fn lower(a: &AccountUsage) -> Option<Shown> {
    let s = a.session.as_ref().map(|w| ("S", w.left));
    let w = a.weekly.as_ref().map(|w| ("W", w.left));
    let (window, left) = match (s, w) {
        (Some(s), Some(w)) => if s.1 < w.1 { s } else { w },
        (x, y) => x.or(y)?,
    };
    Some(Shown { label: a.label.clone(), window, left })
}

/// What to show for the setting `choice`; None: nothing to show.
pub fn pick(snap: &Snapshot, choice: &str) -> Option<Shown> {
    let ok: Vec<&AccountUsage> = snap.accounts.iter().filter(|a| matches!(a.status, Status::Ok)).collect();
    if choice == LOWEST {
        return ok.iter().filter_map(|a| lower(a)).min_by(|a, b| a.left.total_cmp(&b.left));
    }
    // The chosen account; if it has no numbers now, the first card that has.
    ok.iter()
        .find(|a| a.id == choice)
        .and_then(|a| lower(a))
        .or_else(|| ok.iter().find_map(|a| lower(a)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Window;

    fn acc(id: &str, session: Option<f64>, weekly: Option<f64>) -> AccountUsage {
        let w = |left| Window { left, resets_at: None, raised_at: None };
        AccountUsage {
            id: id.into(),
            label: id.to_uppercase(),
            provider: "claude".into(),
            status: Status::Ok,
            message: None,
            warning: None,
            data_at: None,
            source: None,
            device: None,
            plan: None,
            session: session.map(w),
            weekly: weekly.map(w),
            free_resets: None,
            extra: None,
            spend: None,
        }
    }

    fn snap(accounts: Vec<AccountUsage>) -> Snapshot {
        Snapshot {
            updated_at: None,
            poll_seconds: 180,
            thresholds: crate::model::Thresholds { green: 50.0, red: 20.0 },
            accounts,
            sync_error: None,
            device_name: None,
            paused: None,
            extra_display: "money".into(),
        }
    }

    #[test]
    fn the_chosen_account_shows_its_lower_window_marked() {
        let s = snap(vec![acc("coder", Some(100.0), Some(91.0)), acc("office", Some(80.0), Some(61.0)), acc("personal", Some(40.0), Some(96.0))]);
        let p = pick(&s, "office").unwrap();
        assert_eq!((p.title(), p.tooltip()), ("W 61%".to_string(), "OFFICE: weekly 61% left".to_string()));
        assert_eq!(pick(&s, "personal").unwrap().title(), "S 40%");
        assert_eq!(pick(&s, LOWEST).unwrap().tooltip(), "PERSONAL: 5-hour 40% left");
    }

    #[test]
    fn unset_or_missing_falls_back_to_the_first_card_with_numbers() {
        let mut waiting = acc("office", None, None);
        waiting.status = Status::Setup;
        let s = snap(vec![waiting, acc("coder", None, Some(91.0))]);
        assert_eq!(pick(&s, "").unwrap().title(), "W 91%");
        assert_eq!(pick(&s, "office").unwrap().label, "CODER");
        assert_eq!(pick(&s, "gone").unwrap().label, "CODER");
        assert_eq!(pick(&snap(vec![]), ""), None);
    }
}
