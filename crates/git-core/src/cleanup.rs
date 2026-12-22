//! Worktree clean-up: which linked worktrees are merged, idle for long or
//! take a lot of disk, what removing each would lose, and removing them
//! together with their branches.
//!
//! Nothing here asks anything: the app shows [`CleanupEntry`] facts, the
//! person picks, and [`remove`] checks again that the worktree hasn't moved
//! on since it was looked at before deleting anything.

use std::path::{Path, PathBuf};

use crate::cli::Git;
use crate::error::{Error, Result};
use crate::repo::Repo;
use crate::worktree::{self, Worktree};

/// Idle for this many days counts as stale.
pub const IDLE_DAYS: i64 = 7;
/// A worktree folder this big (bytes on disk) counts as large.
pub const LARGE_BYTES: u64 = 1_000_000_000;
/// Edited files looked at for "last active" (newest mtime).
const MTIME_FILES: usize = 300;

/// Whether the branch's work is on the base already.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Merged {
    /// Every commit of the branch is on the base, and the branch had
    /// commits of its own at some point.
    Yes,
    /// Nothing ahead of the base and nothing was ever committed on it.
    NoCommits,
    /// Commits the base lacks (or no HEAD / unknown base).
    No,
}

/// One linked worktree, as the clean-up shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleanupEntry {
    /// With `changed_files` and `ahead_behind` against the base.
    pub worktree: Worktree,
    /// The folder is gone; only git's record of it is left.
    pub missing: bool,
    pub merged: Merged,
    /// The branch tracked a remote branch that no longer exists (often a
    /// pull request merged and its branch deleted on the forge).
    pub upstream_gone: bool,
    /// Commits that are neither on the base nor on any remote: deleting
    /// the branch loses them.
    pub unsaved_commits: usize,
    /// Unix seconds of the last sign of work: a commit, a checkout, an
    /// edited file. 0 when unknown.
    pub last_active: i64,
}

impl CleanupEntry {
    /// Branch name or, when detached, the folder name.
    pub fn name(&self) -> String {
        self.worktree
            .branch
            .clone()
            .unwrap_or_else(|| self.worktree.display_name())
    }

    pub fn dirty(&self) -> usize {
        self.worktree.changed_files.unwrap_or(0)
    }

    /// Whole days since the last sign of work.
    pub fn idle_days(&self, now: i64) -> Option<i64> {
        (self.last_active > 0).then(|| ((now - self.last_active).max(0)) / 86_400)
    }

    pub fn is_idle(&self, now: i64) -> bool {
        self.idle_days(now).is_some_and(|d| d >= IDLE_DAYS)
    }

    /// Removing it loses nothing that git knows about: no uncommitted
    /// changes, no commits that live only here, not locked.
    pub fn is_safe(&self) -> bool {
        self.missing
            || (self.dirty() == 0 && self.unsaved_commits == 0 && self.worktree.locked.is_none())
    }

    /// Worth suggesting by itself (before the app adds what runs there):
    /// merged, its remote branch deleted, its folder gone, or never used
    /// and idle.
    pub fn suggested(&self, now: i64) -> bool {
        self.missing
            || self.merged == Merged::Yes
            || self.upstream_gone
            || (self.merged == Merged::NoCommits && self.is_idle(now))
    }
}

/// Every linked worktree of the repository containing `repo_path` except
/// the main one, bare entries and the base branch's own worktree, compared
/// with `base`. Folders that are gone are listed as `missing`.
pub fn entries(repo_path: &Path, base: &str) -> Result<Vec<CleanupEntry>> {
    let list = worktree::list_worktrees_with_base(repo_path, Some(base))?;
    let base_oid = resolve(repo_path, base)?;
    let mut out = Vec::new();
    for wt in list {
        if wt.is_main || wt.is_bare || wt.branch.as_deref() == Some(base) {
            continue;
        }
        let missing = wt.prunable.is_some() || !wt.path.is_dir();
        let mut e = CleanupEntry {
            worktree: wt,
            missing,
            merged: Merged::No,
            upstream_gone: false,
            unsaved_commits: 0,
            last_active: 0,
        };
        if let Some(branch) = e.worktree.branch.clone() {
            e.upstream_gone = upstream_gone(repo_path, &branch)?;
        }
        if let Some(head) = e.worktree.head.clone() {
            e.unsaved_commits = unsaved_commits(repo_path, &head, base_oid.as_deref())?;
            let ahead = e.worktree.ahead_behind.map(|a| a.ahead);
            e.merged = match ahead {
                Some(0) => match &e.worktree.branch {
                    Some(b) if branch_reflog_len(repo_path, b)? <= 1 => Merged::NoCommits,
                    _ => Merged::Yes,
                },
                _ => Merged::No,
            };
            // A commit that's on the base says nothing about this worktree.
            if ahead.is_some_and(|a| a > 0) {
                e.last_active = commit_time(repo_path, &head)?;
            }
        }
        if !e.missing {
            e.last_active = e.last_active.max(local_activity(&e.worktree.path));
        }
        out.push(e);
    }
    Ok(out)
}

/// Full commit id of `rev`, `None` when it doesn't resolve.
fn resolve(repo_path: &Path, rev: &str) -> Result<Option<String>> {
    let out = Git::read(repo_path)
        .args(["rev-parse", "--verify", "--quiet", "--end-of-options"])
        .arg(format!("{rev}^{{commit}}"))
        .output()?;
    Ok(out
        .success()
        .then(|| out.stdout_str().trim().to_string())
        .filter(|s| !s.is_empty()))
}

fn upstream_gone(repo_path: &Path, branch: &str) -> Result<bool> {
    let out = Git::read(repo_path)
        .args(["for-each-ref", "--format=%(upstream)%00%(upstream:track)"])
        .arg(format!("refs/heads/{branch}"))
        .run()?;
    let (upstream, track) = out.trim_end().split_once('\0').unwrap_or(("", ""));
    Ok(!upstream.is_empty() && track.contains("gone"))
}

/// Commits reachable from `head` that are on no remote-tracking branch and
/// not on the base.
fn unsaved_commits(repo_path: &Path, head: &str, base_oid: Option<&str>) -> Result<usize> {
    let mut g = Git::read(repo_path).args(["rev-list", "--count", head]);
    if let Some(b) = base_oid {
        g = g.arg(format!("^{b}"));
    }
    let out = g.args(["--not", "--remotes"]).run()?;
    out.trim()
        .parse()
        .map_err(|_| Error::Parse(format!("rev-list --count: {out:?}")))
}

/// Entries in the branch's reflog (1 = only "Created from …"). Unknown
/// (no reflog) counts as many, so the branch is taken as used.
fn branch_reflog_len(repo_path: &Path, branch: &str) -> Result<usize> {
    let out = Git::read(repo_path)
        .args(["reflog", "show", "--format=%H"])
        .arg(format!("refs/heads/{branch}"))
        .arg("--")
        .output()?;
    if !out.success() {
        return Ok(usize::MAX);
    }
    let n = out.stdout_str().lines().filter(|l| !l.is_empty()).count();
    Ok(if n == 0 { usize::MAX } else { n })
}

fn commit_time(repo_path: &Path, head: &str) -> Result<i64> {
    let out = Git::read(repo_path)
        .args(["log", "-1", "--format=%ct", head])
        .run()?;
    Ok(out.trim().parse().unwrap_or(0))
}

/// Newest mtime among the worktree's own git files (HEAD, its reflog:
/// commits, checkouts, resets) and its uncommitted files.
fn local_activity(wt: &Path) -> i64 {
    let mut newest = 0;
    if let Some(gitdir) = gitdir_of(wt) {
        for p in [gitdir.join("HEAD"), gitdir.join("logs").join("HEAD")] {
            newest = newest.max(mtime(&p));
        }
    }
    let Ok(out) = Git::read(wt)
        .args(["status", "--porcelain=v1", "-z", "--untracked-files=normal"])
        .run()
    else {
        return newest;
    };
    let mut fields = out.split('\0').filter(|f| f.len() > 3);
    let mut seen = 0;
    while let Some(entry) = fields.next() {
        if entry.starts_with('R') || entry.starts_with('C') {
            fields.next();
        }
        let path = &entry[3..];
        newest = newest.max(mtime(&wt.join(path.trim_end_matches('/'))));
        seen += 1;
        if seen >= MTIME_FILES {
            break;
        }
    }
    newest
}

/// The per-worktree git dir a linked worktree's `.git` file points at.
fn gitdir_of(wt: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(wt.join(".git")).ok()?;
    let dir = text.trim().strip_prefix("gitdir:")?.trim();
    let p = PathBuf::from(dir);
    Some(if p.is_absolute() { p } else { wt.join(p) })
}

fn mtime(p: &Path) -> i64 {
    std::fs::symlink_metadata(p)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs() as i64)
}

/// Bytes the folder takes on disk (allocated blocks on unix). Doesn't
/// follow symlinks or leave the file system; unreadable parts count as 0.
pub fn disk_usage(path: &Path) -> u64 {
    let Ok(root) = std::fs::symlink_metadata(path) else {
        return 0;
    };
    let dev = device(&root);
    let mut total = 0;
    let mut stack = vec![path.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(read) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in read.flatten() {
            let Ok(meta) = entry.metadata() else { continue };
            total += on_disk(&meta);
            if meta.is_dir() && device(&meta) == dev {
                stack.push(entry.path());
            }
        }
    }
    total
}

#[cfg(unix)]
fn on_disk(m: &std::fs::Metadata) -> u64 {
    use std::os::unix::fs::MetadataExt as _;
    m.blocks() * 512
}

#[cfg(not(unix))]
fn on_disk(m: &std::fs::Metadata) -> u64 {
    if m.is_file() { m.len() } else { 0 }
}

#[cfg(unix)]
fn device(m: &std::fs::Metadata) -> u64 {
    use std::os::unix::fs::MetadataExt as _;
    m.dev()
}

#[cfg(not(unix))]
fn device(_: &std::fs::Metadata) -> u64 {
    0
}

/// What [`remove`] removes, as it was when the person looked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Removal {
    pub path: PathBuf,
    pub branch: Option<String>,
    /// HEAD when looked at: a branch that moved since isn't deleted.
    pub head: Option<String>,
    /// Uncommitted changes were shown and may be thrown away.
    pub discard_changes: bool,
    /// It was locked and the lock may be lifted.
    pub unlock: bool,
    pub missing: bool,
}

/// Removes the worktree and deletes its branch. Refuses when the branch
/// moved since it was looked at, or when uncommitted changes appeared
/// that weren't shown. The worktree goes first: when deleting the branch
/// then fails, the error says so.
pub fn remove(repo: &Repo, r: &Removal) -> Result<()> {
    if let Some(branch) = &r.branch {
        let now = resolve(&repo.workdir, &format!("refs/heads/{branch}"))?;
        if r.head.is_some() && now != r.head {
            return Err(Error::Other(format!(
                "{branch} has new commits since you looked; nothing was removed"
            )));
        }
    }
    if r.unlock {
        worktree::unlock_worktree(repo, &r.path).ok();
    }
    if r.missing {
        worktree::prune_worktrees(repo)?;
    } else {
        worktree::remove_worktree(repo, &r.path, r.discard_changes).map_err(|e| {
            Error::Other(format!("couldn't remove the worktree (new changes?): {e}"))
        })?;
    }
    if let Some(branch) = &r.branch
        && worktree::list_worktrees_quick(&repo.workdir)?
            .iter()
            .all(|w| w.branch.as_deref() != Some(branch.as_str()))
    {
        crate::branch::delete(repo, branch, true).map_err(|e| {
            Error::Other(format!(
                "worktree removed, but deleting {branch} failed: {e}"
            ))
        })?;
    }
    Ok(())
}

/// "1.2 GB", "340 MB", "12 KB".
pub fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = bytes as f64;
    let mut unit = 0;
    while v >= 1000.0 && unit < UNITS.len() - 1 {
        v /= 1000.0;
        unit += 1;
    }
    if unit == 0 || v >= 10.0 {
        format!("{v:.0} {}", UNITS[unit])
    } else {
        format!("{v:.1} {}", UNITS[unit])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{TestRepo, test_env};
    use crate::worktree::{WorktreeTarget, add_worktree};

    fn commit_in(path: &Path, file: &str) {
        std::fs::write(path.join(file), file).unwrap();
        test_env(Git::new(path)).args(["add", "-A"]).run().unwrap();
        test_env(Git::new(path))
            .args(["commit", "-qm", file])
            .run()
            .unwrap();
    }

    fn new_wt(t: &TestRepo, name: &str) -> PathBuf {
        let p = t.dir.path().join(name);
        add_worktree(
            &t.repo,
            &p,
            WorktreeTarget::NewBranch {
                name: name.into(),
                start: Some("main".into()),
            },
        )
        .unwrap();
        p
    }

    fn find<'a>(list: &'a [CleanupEntry], name: &str) -> &'a CleanupEntry {
        list.iter().find(|e| e.name() == name).unwrap()
    }

    #[test]
    fn classifies_worktrees() {
        let t = TestRepo::new();
        t.commit("init", &[("a.txt", "1")]);
        // merged: a commit, then landed on main.
        let merged = new_wt(&t, "merged");
        commit_in(&merged, "m.txt");
        t.git(&["merge", "-q", "--ff-only", "merged"]);
        // fresh: never committed.
        new_wt(&t, "fresh");
        // work: a commit only here, and an uncommitted file.
        let work = new_wt(&t, "work");
        commit_in(&work, "w.txt");
        std::fs::write(work.join("dirty.txt"), "x").unwrap();
        // gone: folder deleted behind git's back.
        let gone = new_wt(&t, "gone");
        std::fs::remove_dir_all(&gone).unwrap();

        let list = entries(t.path(), "main").unwrap();
        assert_eq!(list.len(), 4, "{list:#?}");
        let now = 2_000_000_000;

        let m = find(&list, "merged");
        assert_eq!(m.merged, Merged::Yes);
        assert_eq!(m.unsaved_commits, 0);
        assert!(m.is_safe() && m.suggested(now));
        assert!(m.last_active > 0);

        let f = find(&list, "fresh");
        assert_eq!(f.merged, Merged::NoCommits);
        assert!(f.is_safe());
        // Just made: not idle by "now"; long after: idle and suggested.
        let real_now = f.last_active;
        assert!(!f.suggested(real_now));
        assert!(f.suggested(real_now + 30 * 86_400));

        let w = find(&list, "work");
        assert_eq!(w.merged, Merged::No);
        assert_eq!(w.unsaved_commits, 1);
        assert_eq!(w.dirty(), 1);
        assert!(!w.is_safe());
        assert!(!w.suggested(now));

        let g = find(&list, "gone");
        assert!(g.missing && g.suggested(now));
    }

    #[test]
    fn pushed_commits_are_not_unsaved_and_gone_upstream_is_seen() {
        let t = TestRepo::new();
        t.commit("init", &[("a.txt", "1")]);
        let wt = new_wt(&t, "pr");
        commit_in(&wt, "p.txt");
        // Fake a push: a remote-tracking ref at the branch tip.
        let tip = t.git(&["rev-parse", "pr"]).trim().to_string();
        t.git(&["update-ref", "refs/remotes/origin/pr", &tip]);
        t.git(&["config", "branch.pr.remote", "origin"]);
        t.git(&["config", "branch.pr.merge", "refs/heads/pr"]);
        t.git(&["config", "remote.origin.url", "/nowhere"]);
        t.git(&[
            "config",
            "remote.origin.fetch",
            "+refs/heads/*:refs/remotes/origin/*",
        ]);
        let e = entries(t.path(), "main").unwrap();
        assert_eq!(e[0].unsaved_commits, 0);
        assert!(!e[0].upstream_gone);
        assert!(e[0].is_safe());

        // The forge deleted the branch after merging the pull request.
        t.git(&["update-ref", "-d", "refs/remotes/origin/pr"]);
        let e = entries(t.path(), "main").unwrap();
        assert!(e[0].upstream_gone);
        assert_eq!(e[0].unsaved_commits, 1, "now only here");
        assert!(e[0].suggested(0));
    }

    #[test]
    fn removes_and_refuses_when_moved() {
        let t = TestRepo::new();
        t.commit("init", &[("a.txt", "1")]);
        let a = new_wt(&t, "a");
        let list = entries(t.path(), "main").unwrap();
        let e = find(&list, "a");
        let r = Removal {
            path: a.clone(),
            branch: Some("a".into()),
            head: e.worktree.head.clone(),
            discard_changes: false,
            unlock: false,
            missing: false,
        };
        // An agent commits after the list was shown.
        commit_in(&a, "late.txt");
        let err = remove(&t.repo, &r).unwrap_err().to_string();
        assert!(err.contains("new commits"), "{err}");
        assert!(a.exists());

        // Looked at again: removed with its branch.
        let list = entries(t.path(), "main").unwrap();
        let r = Removal {
            head: find(&list, "a").worktree.head.clone(),
            ..r
        };
        remove(&t.repo, &r).unwrap();
        assert!(!a.exists());
        assert!(t.git(&["branch", "--list", "a"]).trim().is_empty());

        // Uncommitted changes that weren't shown keep the worktree.
        let b = new_wt(&t, "b");
        let head = t.git(&["rev-parse", "b"]).trim().to_string();
        std::fs::write(b.join("new.txt"), "x").unwrap();
        let rb = Removal {
            path: b.clone(),
            branch: Some("b".into()),
            head: Some(head),
            discard_changes: false,
            unlock: false,
            missing: false,
        };
        assert!(remove(&t.repo, &rb).is_err());
        assert!(b.exists());
        assert!(!t.git(&["branch", "--list", "b"]).trim().is_empty());
        remove(
            &t.repo,
            &Removal {
                discard_changes: true,
                ..rb
            },
        )
        .unwrap();
        assert!(!b.exists());
    }

    #[test]
    fn locked_and_missing() {
        let t = TestRepo::new();
        t.commit("init", &[("a.txt", "1")]);
        let l = new_wt(&t, "locked");
        t.git(&["worktree", "lock", "--reason", "agent", l.to_str().unwrap()]);
        let list = entries(t.path(), "main").unwrap();
        let e = find(&list, "locked");
        assert_eq!(e.worktree.locked.as_deref(), Some("agent"));
        assert!(!e.is_safe());
        let r = Removal {
            path: l.clone(),
            branch: Some("locked".into()),
            head: e.worktree.head.clone(),
            discard_changes: false,
            unlock: false,
            missing: false,
        };
        assert!(remove(&t.repo, &r).is_err());
        remove(&t.repo, &Removal { unlock: true, ..r }).unwrap();
        assert!(!l.exists());

        let m = new_wt(&t, "m");
        std::fs::remove_dir_all(&m).unwrap();
        let list = entries(t.path(), "main").unwrap();
        let e = find(&list, "m");
        remove(
            &t.repo,
            &Removal {
                path: m,
                branch: Some("m".into()),
                head: e.worktree.head.clone(),
                discard_changes: false,
                unlock: false,
                missing: true,
            },
        )
        .unwrap();
        assert!(entries(t.path(), "main").unwrap().is_empty());
        assert!(t.git(&["branch", "--list", "m"]).trim().is_empty());
    }

    #[test]
    fn sizes() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("sub")).unwrap();
        std::fs::write(dir.path().join("sub/big"), vec![7u8; 200_000]).unwrap();
        assert!(disk_usage(dir.path()) >= 200_000);
        assert_eq!(disk_usage(&dir.path().join("nope")), 0);
        assert_eq!(human_size(512), "512 B");
        assert_eq!(human_size(1_500_000), "1.5 MB");
        assert_eq!(human_size(23_000_000_000), "23 GB");
    }
}
