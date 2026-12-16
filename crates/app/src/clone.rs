//! File ▸ Clone Repository…: asks for a URL and a destination folder
//! (default: the Settings clone directory), clones with askpass and
//! progress (the workspace shows it), then opens the clone in a new tab.

use std::path::{Path, PathBuf};

use gpui_kit::{App, WeakEntity, Window};

use crate::dialogs::{self, Field};
use crate::workspace::Workspace;

/// The repository name a URL clones into, like `git clone` picks it:
/// `https://host/a/b.git` → `b`, `git@host:a/b.git` → `b`, `/srv/b/` → `b`.
pub fn repo_name_from_url(url: &str) -> Option<String> {
    let url = url.trim().trim_end_matches('/');
    let url = url.strip_suffix("/.git").unwrap_or(url);
    let last = url.rsplit(['/', ':', '\\']).next()?;
    let name = last.strip_suffix(".git").unwrap_or(last);
    let name = name.strip_suffix(".bundle").unwrap_or(name);
    (!name.is_empty() && name != "." && name != "..").then(|| name.to_string())
}

/// Expands a leading `~` to the home directory.
pub fn expand_home(path: &str) -> PathBuf {
    let path = path.trim();
    match path.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => dirs::home_dir()
            .map(|h| h.join(rest.trim_start_matches('/')))
            .unwrap_or_else(|| PathBuf::from(path)),
        _ => PathBuf::from(path),
    }
}

/// Where `url` is cloned when the user picked `parent`. Errors if the URL
/// gives no name, `parent` isn't absolute, or the target exists and isn't
/// an empty directory.
pub fn clone_destination(parent: &str, url: &str) -> Result<PathBuf, String> {
    if url.trim().is_empty() {
        return Err("Enter the repository URL.".into());
    }
    let name = repo_name_from_url(url)
        .ok_or_else(|| format!("Can't tell the repository name from “{}”.", url.trim()))?;
    let parent = expand_home(parent);
    if !parent.is_absolute() {
        return Err("Choose an absolute destination folder.".into());
    }
    let dest = parent.join(name);
    check_free(&dest)?;
    Ok(dest)
}

fn check_free(dest: &Path) -> Result<(), String> {
    match std::fs::read_dir(dest) {
        Ok(mut entries) => {
            if entries.next().is_some() {
                Err(format!(
                    "{} already exists and isn't empty.",
                    dest.display()
                ))
            } else {
                Ok(())
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(_) if dest.exists() => Err(format!("{} already exists.", dest.display())),
        Err(_) => Ok(()),
    }
}

/// Shows the Clone dialog; on submit the workspace runs the clone.
pub fn open_dialog(
    workspace: WeakEntity<Workspace>,
    default_dir: &Path,
    window: &mut Window,
    cx: &mut App,
) {
    dialogs::prompt(
        window,
        cx,
        "Clone Repository",
        vec![
            Field::new("Repository URL").placeholder("https://github.com/owner/repo.git"),
            Field::new("Clone into folder").initial(default_dir.display().to_string()),
        ],
        "Clone",
        move |values, window, cx| {
            let url = values.first().cloned().unwrap_or_default();
            let parent = values.get(1).cloned().unwrap_or_default();
            workspace
                .update(cx, |ws, cx| ws.start_clone(url, parent, window, cx))
                .ok();
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_from_urls() {
        for (url, name) in [
            ("https://github.com/zed-industries/zed.git", "zed"),
            ("https://github.com/zed-industries/zed", "zed"),
            ("https://github.com/owner/repo/", "repo"),
            ("git@github.com:owner/repo.git", "repo"),
            ("git@host:repo.git", "repo"),
            ("ssh://git@host:2222/~/proj.git", "proj"),
            ("/srv/git/proj.git/", "proj"),
            ("/srv/git/proj/.git", "proj"),
            ("file:///tmp/x.bundle", "x"),
            ("  https://h/a/b.git  ", "b"),
        ] {
            assert_eq!(repo_name_from_url(url).as_deref(), Some(name), "{url}");
        }
        assert_eq!(repo_name_from_url(""), None);
        assert_eq!(repo_name_from_url("/"), None);
    }

    #[test]
    fn destinations() {
        let tmp = tempfile::tempdir().unwrap();
        let parent = tmp.path().to_str().unwrap();
        assert_eq!(
            clone_destination(parent, "git@h:o/repo.git"),
            Ok(tmp.path().join("repo"))
        );
        // An empty existing folder is fine; a non-empty one isn't.
        std::fs::create_dir(tmp.path().join("repo")).unwrap();
        assert!(clone_destination(parent, "git@h:o/repo.git").is_ok());
        std::fs::write(tmp.path().join("repo/f"), "x").unwrap();
        assert!(clone_destination(parent, "git@h:o/repo.git").is_err());
        assert!(clone_destination("relative/dir", "git@h:o/r.git").is_err());
        assert!(clone_destination(parent, "  ").is_err());
        if let Some(home) = dirs::home_dir() {
            assert_eq!(expand_home("~/code"), home.join("code"));
            assert_eq!(expand_home("~"), home);
        }
        assert_eq!(expand_home("~x/y"), PathBuf::from("~x/y"));
    }
}
