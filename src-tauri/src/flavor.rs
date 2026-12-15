//! Which app this build is: TKN View, or TKN View Dev (`--features
//! dev-app`, `npm run dev` / `npm run build:dev`): a separate app for
//! testing, with its own name, icons, settings folder, request log,
//! credential entries and sync identity, so it never mixes with the real
//! one. The dev app doesn't connect Claude Code or Codex (it shows what TKN
//! View's connections save), and makes no provider or sync calls while TKN
//! View is checking (`control::take_turn`: never both, TKN View first).

pub const DEV: bool = cfg!(feature = "dev-app");

/// Shown in the tray, windows and messages.
pub const NAME: &str = if DEV { "TKN View Dev" } else { "TKN View" };

/// Must match `identifier` in tauri.conf.json / tauri.dev-app.conf.json:
/// Tauri names the settings and log folders after it, and the command
/// line (`tknview pause`) finds the settings folder through it.
pub const IDENTIFIER: &str = if DEV { "dev.local.tknviewdev" } else { "dev.local.tknview" };

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_and_identifier_match_the_tauri_config() {
        let base: serde_json::Value = serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        let dev: serde_json::Value = serde_json::from_str(include_str!("../tauri.dev-app.conf.json")).unwrap();
        let (name, id) = if DEV { (&dev["productName"], &dev["identifier"]) } else { (&base["productName"], &base["identifier"]) };
        assert_eq!(name, NAME);
        assert_eq!(id, IDENTIFIER);
        assert_ne!(base["identifier"], dev["identifier"], "the two apps never share settings");
        assert_ne!(base["productName"], dev["productName"]);
    }
}
