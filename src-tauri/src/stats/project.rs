//! Projects: an identity that matches across computers and worktrees
//! ("example.com/owner/name", from the git remote) and a label to show
//! ("name"). A repo without a remote gets a local identity from its folder
//! name. Only the repo's `.git` config is read, and only the derived
//! identity is kept: a remote address can contain a login.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

pub const NO_PROJECT: &str = "No project";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Project {
    pub id: String,
    pub label: String,
}

impl Project {
    pub fn none() -> Project {
        Project { id: String::new(), label: NO_PROJECT.into() }
    }
    fn local(name: String) -> Project {
        Project { id: format!("local/{}", name.to_lowercase()), label: name }
    }
}

/// "https://user:pw@Host/owner/name.git?x#y", "git@host:owner/name.git",
/// "ssh://git@host:22/owner/name" -> "host/owner/name" + "name".
pub fn from_url(url: &str) -> Option<Project> {
    let mut u = url.trim();
    u = u.split(['?', '#']).next().unwrap_or("");
    // A remote that is a folder on some computer ("file://", "/srv/x.git",
    // "C:\\repos\\x", "../x") names no shared identity, only a path:
    // the checkout's own name is used instead.
    let b = u.as_bytes();
    let drive = b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'/' || b[2] == b'\\');
    if u.to_ascii_lowercase().starts_with("file:") || u.starts_with(['/', '\\', '.', '~']) || drive {
        return None;
    }
    let rest = match u.split_once("://") {
        Some((_, r)) => r.to_string(),
        // scp-like "git@host:owner/name"
        None => u.replacen(':', "/", 1),
    };
    let rest = rest.rsplit_once('@').map_or(rest.as_str(), |(_, r)| r); // drop any login
    let mut parts: Vec<&str> = rest.split(['/', '\\']).filter(|p| !p.is_empty()).collect();
    if parts.len() < 2 {
        return None;
    }
    // "host:22" -> "host"
    let host = parts[0].split(':').next().unwrap_or("").to_lowercase();
    parts[0] = "";
    let last = parts.last()?.trim_end_matches(".git").to_string();
    if host.is_empty() || last.is_empty() {
        return None;
    }
    let path: Vec<String> = parts[1..parts.len() - 1].iter().map(|p| p.to_lowercase()).chain([last.to_lowercase()]).collect();
    Some(Project { id: format!("{host}/{}", path.join("/")), label: last })
}

/// The remote addresses in a git config, "origin" first.
fn remote_url(config: &str) -> Option<String> {
    let mut current: Option<String> = None;
    let mut found: Vec<(String, String)> = vec![];
    for line in config.lines() {
        let l = line.trim();
        if l.starts_with('[') {
            current = l.strip_prefix("[remote \"").and_then(|r| r.strip_suffix("\"]")).map(str::to_string);
        } else if let (Some(remote), Some(rest)) = (&current, l.strip_prefix("url")) {
            if let Some(v) = rest.trim_start().strip_prefix('=') {
                found.push((remote.clone(), v.trim().to_string()));
            }
        }
    }
    found.iter().find(|(r, _)| r == "origin").or(found.first()).map(|(_, u)| u.clone())
}

fn normalize(p: PathBuf) -> PathBuf {
    std::fs::canonicalize(&p).unwrap_or(p)
}

/// The folder holding a checkout's git config: `.git` itself, or for a
/// worktree (`.git` is a file) the main repo's `.git`.
fn git_dir(root: &Path) -> Option<PathBuf> {
    let dot = root.join(".git");
    if dot.is_dir() {
        return Some(normalize(dot));
    }
    let text = std::fs::read_to_string(&dot).ok()?;
    let gitdir = PathBuf::from(text.trim().strip_prefix("gitdir:")?.trim());
    let gitdir = normalize(if gitdir.is_absolute() { gitdir } else { root.join(gitdir) });
    // A worktree's own folder names the shared one in `commondir`.
    match std::fs::read_to_string(gitdir.join("commondir")) {
        Ok(c) => {
            let c = PathBuf::from(c.trim());
            Some(normalize(if c.is_absolute() { c } else { gitdir.join(c) }))
        }
        Err(_) => Some(gitdir),
    }
}

fn folder_name(p: &Path) -> Option<String> {
    p.file_name().map(|n| n.to_string_lossy().to_string()).filter(|n| !n.is_empty() && n != "..")
}

pub fn from_folder(cwd: &Path) -> Project {
    for dir in cwd.ancestors() {
        if dir.join(".git").exists() {
            let gd = git_dir(dir);
            let url = gd.as_ref().and_then(|g| std::fs::read_to_string(g.join("config")).ok()).and_then(|c| remote_url(&c));
            if let Some(p) = url.as_deref().and_then(from_url) {
                return p;
            }
            // No remote: named after the main checkout, so worktrees share it.
            let main = gd.as_deref().and_then(Path::parent).and_then(folder_name);
            return main.or_else(|| folder_name(dir)).map(Project::local).unwrap_or_else(Project::none);
        }
    }
    folder_name(cwd).map(Project::local).unwrap_or_else(Project::none)
}

/// Remembers each folder's answer: a log names the same few folders often.
#[derive(Default)]
pub struct Resolver {
    seen: HashMap<String, Project>,
}

impl Resolver {
    pub fn project(&mut self, cwd: Option<&str>) -> Project {
        let Some(cwd) = cwd.filter(|c| !c.is_empty()) else { return Project::none() };
        if let Some(p) = self.seen.get(cwd) {
            return p.clone();
        }
        let p = from_folder(Path::new(cwd));
        self.seen.insert(cwd.to_string(), p.clone());
        p
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("tknview-project-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn id(url: &str) -> Option<(String, String)> {
        from_url(url).map(|p| (p.id, p.label))
    }

    #[test]
    fn every_form_of_a_remote_gives_the_same_identity_and_no_login() {
        let want = Some(("example.com/someone/sample-app".to_string(), "sample-app".to_string()));
        for u in [
            "https://example.com/someone/sample-app.git",
            "https://Example.com/Someone/sample-app/",
            "https://user:secret-token@example.com/someone/sample-app.git",
            "git@example.com:someone/sample-app.git",
            "ssh://git@example.com:22/someone/sample-app",
            "https://example.com/someone/sample-app.git?ref=x#frag",
        ] {
            assert_eq!(id(u), want, "{u}");
        }
        // same name, different owner: a different project
        assert_eq!(id("https://example.com/other/sample-app").unwrap().0, "example.com/other/sample-app");
        assert_eq!(id(""), None);
        assert_eq!(id("sample-app"), None);
        // A folder as the remote: no identity (it would be a path).
        for u in ["file:///C:/Users/someone/repos/app.git", "FILE://server/share/app", "/srv/git/app.git", "C:\\repos\\app", "C:/repos/app", "\\\\server\\share\\app", "../app.git", "~/repos/app"] {
            assert_eq!(id(u), None, "{u}");
        }
        // An ssh alias without dots is still a host.
        assert_eq!(id("work-github:someone/app.git").unwrap().0, "work-github/someone/app");
        let cfg = "[core]\n\tbare = false\n[remote \"upstream\"]\n\turl = https://example.com/a/up.git\n[remote \"origin\"]\n\turl = https://example.com/a/mine.git\n";
        assert_eq!(remote_url(cfg).as_deref(), Some("https://example.com/a/mine.git"));
        assert_eq!(remote_url("[remote \"fork\"]\nurl=git@example.com:a/fork.git").as_deref(), Some("git@example.com:a/fork.git"));
    }

    fn make_repo(main: &Path, remote: Option<&str>) {
        std::fs::create_dir_all(main.join(".git/worktrees/wt")).unwrap();
        let cfg = remote.map(|r| format!("[remote \"origin\"]\n\turl = {r}\n")).unwrap_or("[core]\n".into());
        std::fs::write(main.join(".git/config"), cfg).unwrap();
        std::fs::write(main.join(".git/worktrees/wt/commondir"), "../..\n").unwrap();
    }

    fn make_worktree(wt: &Path, main: &Path) {
        std::fs::create_dir_all(wt).unwrap();
        std::fs::write(wt.join(".git"), format!("gitdir: {}\n", main.join(".git/worktrees/wt").display())).unwrap();
    }

    #[test]
    fn a_folder_inside_a_repo_takes_the_repo_identity_and_worktrees_share_it() {
        let d = tmp("repo");
        let main = d.join("checkout-one");
        make_repo(&main, Some("https://example.com/someone/sample-app.git"));
        std::fs::create_dir_all(main.join("src/deep")).unwrap();
        assert_eq!(from_folder(&main.join("src/deep")).id, "example.com/someone/sample-app");
        make_worktree(&d.join("other-folder"), &main);
        assert_eq!(from_folder(&d.join("other-folder")).label, "sample-app");
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn without_a_remote_the_main_checkout_or_folder_names_it() {
        let d = tmp("plain");
        let main = d.join("Local-Only");
        make_repo(&main, None);
        assert_eq!(from_folder(&main), Project { id: "local/local-only".into(), label: "Local-Only".into() });
        // a worktree without a remote: named after the main checkout, never ".."
        make_worktree(&d.join("wt-folder"), &main);
        assert_eq!(from_folder(&d.join("wt-folder")).label, "Local-Only");
        std::fs::create_dir_all(d.join("notes")).unwrap();
        assert_eq!(from_folder(&d.join("notes")).label, "notes");
        assert_eq!(Resolver::default().project(None), Project::none());
        let _ = std::fs::remove_dir_all(d);
    }
}
