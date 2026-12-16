//! File-system watching: which changes matter, and the `notify` watcher.
//!
//! [`classify`] is pure and tested: it maps one changed path to the part of
//! the model that needs reloading. `RepoView` debounces what [`RepoWatcher`]
//! sends (~300 ms) and merges the scopes before refreshing.

use std::path::{Component, Path, PathBuf};

use futures::channel::mpsc::UnboundedSender;
use notify::{RecursiveMode, Watcher as _};

use crate::model::RefreshScope;

/// Debounce window for watcher-triggered refreshes.
pub const DEBOUNCE: std::time::Duration = std::time::Duration::from_millis(300);

/// The directories of one repository tab.
#[derive(Debug, Clone)]
pub struct WatchRoots {
    pub workdir: PathBuf,
    /// This worktree's git dir.
    pub git_dir: PathBuf,
    /// Shared git dir (refs, objects, config).
    pub common_dir: PathBuf,
}

impl WatchRoots {
    pub fn from_repo(repo: &git_core::Repo) -> Self {
        Self {
            workdir: repo.workdir.clone(),
            git_dir: repo.git_dir.clone(),
            common_dir: repo.common_dir.clone(),
        }
    }

    /// The same roots with symlinks resolved (macOS reports `/private/var/..`
    /// for `/var/..`); unresolvable paths are kept as they are.
    pub fn canonical(&self) -> Self {
        let c = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
        Self {
            workdir: c(&self.workdir),
            git_dir: c(&self.git_dir),
            common_dir: c(&self.common_dir),
        }
    }

    /// Directories to watch recursively (the common dir only when it is not
    /// inside the workdir already).
    pub fn watch_dirs(&self) -> Vec<PathBuf> {
        let mut dirs = vec![self.workdir.clone()];
        if !self.common_dir.starts_with(&self.workdir) {
            dirs.push(self.common_dir.clone());
        }
        if !self.git_dir.starts_with(&self.workdir) && !self.git_dir.starts_with(&self.common_dir) {
            dirs.push(self.git_dir.clone());
        }
        dirs
    }
}

fn first(rel: &Path) -> Option<&str> {
    rel.components().next().and_then(|c| match c {
        Component::Normal(s) => s.to_str(),
        _ => None,
    })
}

/// Classifies a path relative to a git dir.
fn classify_git_path(rel: &Path, is_own_git_dir: bool) -> RefreshScope {
    if rel.extension().is_some_and(|e| e == "lock") {
        return RefreshScope::NONE;
    }
    let Some(top) = first(rel) else {
        return RefreshScope::NONE;
    };
    match top {
        // Noise: object writes, reflogs, our own journal, fetch bookkeeping.
        "objects" | "logs" | "fuji" | "hooks" | "info" | "FETCH_HEAD" | "ORIG_HEAD"
        | "COMMIT_EDITMSG" | "description" | "gc.log" | "modules" | "lfs" => RefreshScope::NONE,
        "index" if is_own_git_dir => RefreshScope::STATUS,
        "refs" | "packed-refs" | "config" => RefreshScope::REFS,
        "HEAD" | "MERGE_HEAD" | "MERGE_MSG" | "CHERRY_PICK_HEAD" | "REVERT_HEAD"
        | "REBASE_HEAD" | "rebase-merge" | "rebase-apply" | "sequencer" | "BISECT_LOG"
            if is_own_git_dir =>
        {
            RefreshScope::REFS
        }
        "worktrees" => RefreshScope {
            worktrees: true,
            ..RefreshScope::NONE
        },
        _ => RefreshScope::NONE,
    }
}

/// What to reload after `path` changed. `roots` should hold both the plain
/// and the canonical roots' answers merged by the caller, or use
/// [`classify_any`].
pub fn classify(path: &Path, roots: &WatchRoots) -> RefreshScope {
    // This worktree's own git dir (linked worktrees: inside the common dir).
    if roots.git_dir != roots.common_dir
        && let Ok(rel) = path.strip_prefix(&roots.git_dir)
    {
        return classify_git_path(rel, true);
    }
    if let Ok(rel) = path.strip_prefix(&roots.common_dir) {
        if first(rel) == Some("worktrees") {
            // Another worktree's private files: only adds/removes matter.
            return if rel.components().count() <= 2 {
                RefreshScope {
                    worktrees: true,
                    ..RefreshScope::NONE
                }
            } else {
                RefreshScope::NONE
            };
        }
        return classify_git_path(rel, roots.git_dir == roots.common_dir);
    }
    if let Ok(rel) = path.strip_prefix(&roots.workdir) {
        // Nested repositories / submodule git dirs.
        if rel.components().any(|c| c.as_os_str() == ".git") {
            return RefreshScope::NONE;
        }
        return RefreshScope::STATUS;
    }
    RefreshScope::NONE
}

/// [`classify`] against the plain roots and their canonical form.
pub fn classify_any(path: &Path, roots: &[WatchRoots]) -> RefreshScope {
    roots
        .iter()
        .fold(RefreshScope::NONE, |acc, r| acc.merge(classify(path, r)))
}

/// A running `notify` watcher; dropping it stops watching.
pub struct RepoWatcher {
    _watcher: notify::RecommendedWatcher,
}

impl RepoWatcher {
    /// Starts watching `roots`, sending one scope per relevant event.
    pub fn start(roots: WatchRoots, tx: UnboundedSender<RefreshScope>) -> notify::Result<Self> {
        let both = vec![roots.clone(), roots.canonical()];
        let mut watcher =
            notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
                let Ok(event) = res else { return };
                if event.kind.is_access() {
                    return;
                }
                let scope = event.paths.iter().fold(RefreshScope::NONE, |acc, p| {
                    acc.merge(classify_any(p, &both))
                });
                if !scope.is_empty() {
                    let _ = tx.unbounded_send(scope);
                }
            })?;
        for dir in roots.watch_dirs() {
            watcher.watch(&dir, RecursiveMode::Recursive)?;
        }
        Ok(Self { _watcher: watcher })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn main_roots() -> WatchRoots {
        WatchRoots {
            workdir: "/r".into(),
            git_dir: "/r/.git".into(),
            common_dir: "/r/.git".into(),
        }
    }

    fn linked_roots() -> WatchRoots {
        WatchRoots {
            workdir: "/wt".into(),
            git_dir: "/r/.git/worktrees/wt".into(),
            common_dir: "/r/.git".into(),
        }
    }

    fn c(p: &str, r: &WatchRoots) -> RefreshScope {
        classify(Path::new(p), r)
    }

    #[test]
    fn ignores_noise() {
        let r = main_roots();
        for p in [
            "/r/.git/objects/ab/cdef",
            "/r/.git/objects/pack/x.pack",
            "/r/.git/index.lock",
            "/r/.git/refs/heads/main.lock",
            "/r/.git/logs/HEAD",
            "/r/.git/fuji/journal-main.json",
            "/r/.git/FETCH_HEAD",
            "/r/.git/hooks/pre-commit",
            "/r/sub/.git/index",
            "/elsewhere/file",
        ] {
            assert!(c(p, &r).is_empty(), "{p} should be ignored");
        }
    }

    #[test]
    fn worktree_files_refresh_status() {
        let r = main_roots();
        assert_eq!(c("/r/src/main.rs", &r), RefreshScope::STATUS);
        assert_eq!(c("/r", &r), RefreshScope::STATUS);
        assert_eq!(c("/r/.git/index", &r), RefreshScope::STATUS);
        // A file merely named like a lock outside .git is real content.
        assert_eq!(c("/r/Cargo.lock", &r), RefreshScope::STATUS);
    }

    #[test]
    fn ref_changes_refresh_refs() {
        let r = main_roots();
        for p in [
            "/r/.git/HEAD",
            "/r/.git/refs/heads/main",
            "/r/.git/packed-refs",
            "/r/.git/refs/stash",
            "/r/.git/MERGE_HEAD",
            "/r/.git/rebase-merge/msgnum",
            "/r/.git/config",
        ] {
            assert_eq!(c(p, &r), RefreshScope::REFS, "{p}");
        }
        assert!(c("/r/.git/worktrees/other", &r).worktrees);
    }

    #[test]
    fn linked_worktree_rules() {
        let r = linked_roots();
        assert_eq!(c("/wt/a.txt", &r), RefreshScope::STATUS);
        assert_eq!(c("/r/.git/worktrees/wt/index", &r), RefreshScope::STATUS);
        assert_eq!(c("/r/.git/worktrees/wt/HEAD", &r), RefreshScope::REFS);
        assert_eq!(c("/r/.git/refs/heads/x", &r), RefreshScope::REFS);
        // The main worktree's index and HEAD are not ours.
        assert!(c("/r/.git/index", &r).is_empty());
        assert!(c("/r/.git/HEAD", &r).is_empty());
        // Another linked worktree's internals are ignored.
        assert!(c("/r/.git/worktrees/other/index", &r).is_empty());
        assert_eq!(
            r.watch_dirs(),
            vec![PathBuf::from("/wt"), PathBuf::from("/r/.git")]
        );
        assert_eq!(main_roots().watch_dirs(), vec![PathBuf::from("/r")]);
    }

    #[test]
    fn watcher_reports_real_changes() {
        let t = crate::testutil::TestRepo::new();
        t.commit("first", &[("a", "1")]);
        let (tx, mut rx) = futures::channel::mpsc::unbounded();
        let _w = RepoWatcher::start(WatchRoots::from_repo(&t.repo), tx).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(100));
        t.write("a", "2");
        let mut got = RefreshScope::NONE;
        for _ in 0..50 {
            while let Ok(scope) = rx.try_recv() {
                got = got.merge(scope);
            }
            if got.status {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        assert!(got.status, "no status refresh after a file write");
    }
}
