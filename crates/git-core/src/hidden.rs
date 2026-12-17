//! Branches hidden from the graph. Kept per repository in git config
//! (`fuji.hiddenRef`, one full ref glob per value, shared by every worktree)
//! so they survive restarts and need no app state.

use crate::Repo;
use crate::error::Result;

const KEY: &str = "fuji.hiddenRef";

/// The hidden ref globs (`refs/heads/wip`, `refs/heads/2024/*`), in config
/// order, without duplicates.
pub fn hidden_refs(repo: &Repo) -> Result<Vec<String>> {
    let out = repo.read().args(["config", "--get-all", KEY]).output()?;
    if !out.success() {
        return Ok(Vec::new()); // exit 1: not set
    }
    let mut v: Vec<String> = Vec::new();
    for line in out.stdout_str().lines().map(str::trim) {
        if !line.is_empty() && !v.iter().any(|x| x == line) {
            v.push(line.to_string());
        }
    }
    Ok(v)
}

/// Hides or shows `pattern` (a full ref or glob from [`branch_glob`] /
/// [`folder_glob`] / [`remote_glob`]).
pub fn set_hidden(repo: &Repo, pattern: &str, hidden: bool) -> Result<()> {
    let present = hidden_refs(repo)?.iter().any(|p| p == pattern);
    if hidden && !present {
        repo.git().args(["config", "--add", KEY, pattern]).run()?;
    } else if !hidden && present {
        repo.git()
            .args(["config", "--fixed-value", "--unset-all", KEY, pattern])
            .run()?;
    }
    Ok(())
}

/// The glob of one local branch (`refs/heads/feature/x`).
pub fn branch_glob(name: &str) -> String {
    format!("refs/heads/{name}")
}

/// The glob of a local branch folder (`refs/heads/2024/*`, all depths).
pub fn folder_glob(folder: &str) -> String {
    format!("refs/heads/{}/*", folder.trim_end_matches('/'))
}

/// The glob of a remote branch (`origin/x` → `refs/remotes/origin/x`), a
/// remote's folder (`origin`, `2024/`) or a whole remote (`origin`, None).
pub fn remote_glob(remote: &str, branch_or_folder: Option<&str>) -> String {
    match branch_or_folder {
        None => format!("refs/remotes/{remote}/*"),
        Some(b) if b.ends_with('/') => {
            format!("refs/remotes/{remote}/{}/*", b.trim_end_matches('/'))
        }
        Some(b) => format!("refs/remotes/{remote}/{b}"),
    }
}

/// Whether `full_ref` is hidden by one of `patterns`: an exact match, or
/// a `prefix/*` glob covering it (at any depth, like `git log --exclude`).
pub fn is_hidden(patterns: &[String], full_ref: &str) -> bool {
    patterns.iter().any(|p| match p.strip_suffix('*') {
        Some(prefix) => full_ref.starts_with(prefix),
        None => p == full_ref,
    })
}

/// The pattern that hides exactly this branch or folder, if any is set
/// (a branch inside a hidden folder is hidden by the folder's pattern).
pub fn covering_pattern<'a>(patterns: &'a [String], full_ref: &str) -> Option<&'a str> {
    patterns
        .iter()
        .find(|p| match p.strip_suffix('*') {
            Some(prefix) => full_ref.starts_with(prefix),
            None => *p == full_ref,
        })
        .map(String::as_str)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::log::{LogOptions, log};
    use crate::testutil::TestRepo;

    #[test]
    fn hide_and_show_round_trip() {
        let t = TestRepo::new();
        t.commit("one", &[("a", "1")]);
        assert!(hidden_refs(&t.repo).unwrap().is_empty());
        set_hidden(&t.repo, &folder_glob("2024"), true).unwrap();
        set_hidden(&t.repo, &folder_glob("2024"), true).unwrap(); // idempotent
        set_hidden(&t.repo, &branch_glob("wip"), true).unwrap();
        assert_eq!(
            hidden_refs(&t.repo).unwrap(),
            vec!["refs/heads/2024/*".to_string(), "refs/heads/wip".to_string()]
        );
        set_hidden(&t.repo, "refs/heads/2024/*", false).unwrap();
        assert_eq!(hidden_refs(&t.repo).unwrap(), vec!["refs/heads/wip".to_string()]);
    }

    #[test]
    fn globs_and_matching() {
        assert_eq!(remote_glob("origin", None), "refs/remotes/origin/*");
        assert_eq!(remote_glob("origin", Some("x")), "refs/remotes/origin/x");
        assert_eq!(remote_glob("origin", Some("2024/")), "refs/remotes/origin/2024/*");
        let p = vec![folder_glob("2024"), branch_glob("wip")];
        assert!(is_hidden(&p, "refs/heads/2024/a/b"));
        assert!(is_hidden(&p, "refs/heads/wip"));
        assert!(!is_hidden(&p, "refs/heads/wip2"));
        assert!(!is_hidden(&p, "refs/heads/2024"));
        assert_eq!(covering_pattern(&p, "refs/heads/2024/x"), Some("refs/heads/2024/*"));
    }

    #[test]
    fn log_excludes_nested_folder_branches() {
        let t = TestRepo::new();
        t.commit("base", &[("a", "1")]);
        t.git(&["checkout", "-q", "-b", "2024/deep/x"]);
        t.commit("hidden tip", &[("b", "1")]);
        t.git(&["checkout", "-q", "-"]);
        let opts = LogOptions {
            hide_refs: vec![folder_glob("2024")],
            ..Default::default()
        };
        let subjects: Vec<String> = log(&t.repo, &opts)
            .unwrap()
            .into_iter()
            .map(|c| c.subject)
            .collect();
        assert!(!subjects.iter().any(|s| s == "hidden tip"), "{subjects:?}");
    }
}
