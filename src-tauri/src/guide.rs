//! The relay setup guide's backend: the relay's code travels inside the app
//! (the repo is private), so a new user can save it and deploy it to their
//! own Cloudflare account. Nothing here talks to the network.

use std::path::{Path, PathBuf};

/// The relay, exactly as tested in `relay/` (bundled at build time).
const INDEX_JS: &str = include_str!("../../relay/src/index.js");
const WRANGLER: &str = include_str!("../../relay/wrangler.jsonc");
const PACKAGE: &str = include_str!("../../relay/package.json");

const README: &str = "TKN View relay\n\
==============\n\
Your own tiny server on your own free Cloudflare account. Your computers\n\
send their usage numbers here and read each other's. Nothing else is in it.\n\
\n\
In this folder (Node.js 22 or newer):\n\
  npm install\n\
  npx wrangler login\n\
  npx wrangler deploy\n\
\n\
Copy the https://...workers.dev address it prints into TKN View:\n\
Settings > Sync > Your own relay > Start syncing. Do that right away: the\n\
first computer to start syncing gives the relay its key.\n";

/// Where the files go: a "TKN View sync server" folder in Downloads (in a test
/// run, inside its throwaway folder).
pub fn relay_folder() -> PathBuf {
    let downloads = match std::env::var_os("TKN_CONFIG_DIR").filter(|v| !v.is_empty()) {
        Some(d) => PathBuf::from(d).join("home").join("Downloads"),
        None => dirs::download_dir().or_else(dirs::home_dir).unwrap_or_default(),
    };
    downloads.join("TKN View sync server")
}

/// package.json for deploying only: the relay's name and its pinned
/// wrangler, without the repo's test scripts (their files aren't shipped).
fn deploy_package() -> String {
    let repo: serde_json::Value = serde_json::from_str(PACKAGE).expect("relay/package.json");
    let pkg = serde_json::json!({
        "name": repo["name"],
        "private": true,
        "description": repo["description"],
        "scripts": { "deploy": "wrangler deploy" },
        "devDependencies": repo["devDependencies"],
    });
    serde_json::to_string_pretty(&pkg).unwrap() + "\n"
}

/// Write the relay's files into `dir` (made if needed; only these files are
/// written, anything else there is left alone).
pub fn save_relay(dir: &Path) -> Result<(), String> {
    let err = |e: std::io::Error| format!("Couldn't save the relay files in {}: {e}", dir.display());
    std::fs::create_dir_all(dir.join("src")).map_err(err)?;
    std::fs::write(dir.join("src").join("index.js"), INDEX_JS).map_err(err)?;
    std::fs::write(dir.join("wrangler.jsonc"), WRANGLER).map_err(err)?;
    std::fs::write(dir.join("package.json"), deploy_package()).map_err(err)?;
    std::fs::write(dir.join("README.txt"), README).map_err(err)?;
    Ok(())
}

/// `tknview relay save`: save the relay's files and print the folder (for
/// an AI assistant doing the guide's steps). None when not started that way.
pub fn run_from_args() -> Option<i32> {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) != Some("relay") {
        return None;
    }
    use std::io::Write;
    let mut out = std::io::stdout();
    Some(match relay_command(&args[2..]) {
        RelayCommand::Save => {
            let dir = relay_folder();
            match save_relay(&dir) {
                Ok(()) => {
                    let _ = writeln!(out, "{}", dir.display());
                    0
                }
                Err(e) => {
                    eprintln!("{e}");
                    1
                }
            }
        }
        RelayCommand::Help => {
            let _ = writeln!(out, "{RELAY_USAGE}");
            0
        }
        RelayCommand::Wrong => {
            eprintln!("{RELAY_USAGE}");
            2
        }
    })
}

const RELAY_USAGE: &str = "usage: tknview relay save   (saves the sync server's files in Downloads and prints the folder)";

#[derive(Debug, PartialEq)]
enum RelayCommand {
    Save,
    Help,
    Wrong,
}

/// What `tknview relay ...` was asked: exactly `save` writes files; help
/// asks only print; anything else (an unknown option, an extra word) does
/// nothing.
fn relay_command(rest: &[String]) -> RelayCommand {
    let rest: Vec<&str> = rest.iter().map(String::as_str).collect();
    let help = |a: &str| matches!(a, "--help" | "-h" | "help" | "/?");
    match rest.as_slice() {
        ["save"] => RelayCommand::Save,
        r if !r.is_empty() && r.iter().all(|a| *a == "save" || help(a)) && r.iter().any(|a| help(a)) => RelayCommand::Help,
        [] => RelayCommand::Help,
        _ => RelayCommand::Wrong,
    }
}

/// The only pages the guide opens in the browser.
pub fn link(name: &str) -> Option<&'static str> {
    match name {
        "cloudflare" => Some("https://dash.cloudflare.com/sign-up"),
        "node" => Some("https://nodejs.org/en/download"),
        _ => None,
    }
}

/// Open a fixed web page or a folder with the system's own handler.
pub fn open_with_system(target: &str) -> Result<(), String> {
    let program = if cfg!(windows) { "explorer" } else { "open" };
    std::process::Command::new(program).arg(target).spawn().map(|_| ()).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relay_save_runs_only_when_asked_exactly() {
        let c = |a: &[&str]| relay_command(&a.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert_eq!(c(&["save"]), RelayCommand::Save);
        assert_eq!(c(&["save", "--help"]), RelayCommand::Help, "never writes files when help is asked");
        assert_eq!(c(&["--help"]), RelayCommand::Help);
        assert_eq!(c(&["-h"]), RelayCommand::Help);
        assert_eq!(c(&[]), RelayCommand::Help);
        assert_eq!(c(&["save", "--force"]), RelayCommand::Wrong);
        assert_eq!(c(&["save", "now"]), RelayCommand::Wrong);
        assert_eq!(c(&["deploy"]), RelayCommand::Wrong);
    }

    #[test]
    fn the_saved_relay_is_the_tested_one_and_deployable() {
        let dir = std::env::temp_dir().join(format!("tknview-guide-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("mine.txt"), "keep").unwrap();
        save_relay(&dir).unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("src/index.js")).unwrap(), INDEX_JS);
        assert!(INDEX_JS.contains("export class Relay") && INDEX_JS.contains("/v1/pair/redeem"));
        assert!(std::fs::read_to_string(dir.join("wrangler.jsonc")).unwrap().contains("new_sqlite_classes"));
        let pkg: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(dir.join("package.json")).unwrap()).unwrap();
        assert_eq!(pkg["scripts"]["deploy"], "wrangler deploy");
        assert!(pkg["devDependencies"]["wrangler"].is_string());
        assert!(pkg["scripts"].get("test").is_none()); // its files aren't shipped
        assert_eq!(std::fs::read_to_string(dir.join("mine.txt")).unwrap(), "keep");
        save_relay(&dir).unwrap(); // saving again is fine
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn only_known_pages_open() {
        assert!(link("cloudflare").unwrap().starts_with("https://dash.cloudflare.com/"));
        assert!(link("node").unwrap().starts_with("https://nodejs.org/"));
        assert!(link("https://evil.example").is_none());
    }
}
