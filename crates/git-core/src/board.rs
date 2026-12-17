//! The worktree board's engine: every linked worktree compared with a base
//! branch (commits, diff stat, conflicts, work in progress), and landing a
//! worktree's branch on the base (rebase + fast-forward, merge commit or
//! squash) followed by removing the worktree and its branch.
//!
//! Landing never leaves a half-finished operation behind: conflicts are
//! checked first with `git merge-tree`, and a rebase that stops is aborted.

use std::path::{Path, PathBuf};

use crate::cli::Git;
use crate::error::{Error, Result};
use crate::ops::{self, MergeMode, MergeOptions, OpOutcome, OpState, run_checked};
use crate::repo::Repo;
use crate::types::Oid;
use crate::worktree::{self, Worktree};

/// Lines and files changed between two commits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DiffStat {
    pub files: usize,
    pub insertions: usize,
    pub deletions: usize,
}

/// One commit, briefly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitBrief {
    pub oid: Oid,
    pub subject: String,
    pub author: String,
    /// Committer time, seconds since the epoch.
    pub time: i64,
}

/// A linked worktree as the board shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoardEntry {
    /// With `changed_files` and `ahead_behind` against the base.
    pub worktree: Worktree,
    /// Merge base of HEAD and the base branch.
    pub merge_base: Option<Oid>,
    /// Committed changes since the merge base.
    pub stat: DiffStat,
    /// The commit HEAD points at.
    pub head_commit: Option<CommitBrief>,
    /// Commits in HEAD that the base lacks, newest first (at most 100).
    pub commits: Vec<CommitBrief>,
    /// Paths that would conflict when merged into the base. `None` when
    /// unknown (no HEAD, or git too old for `merge-tree --write-tree`).
    pub conflicts: Option<Vec<String>>,
    /// A merge / rebase / cherry-pick stopped in that worktree.
    pub operation: Option<&'static str>,
    /// Full upstream ref of the branch (`refs/remotes/origin/x`), if any.
    pub upstream: Option<String>,
}

impl BoardEntry {
    /// The worktree's branch or, when detached, its directory name.
    pub fn name(&self) -> String {
        self.worktree
            .branch
            .clone()
            .unwrap_or_else(|| self.worktree.display_name())
    }

    pub fn ahead(&self) -> usize {
        self.worktree.ahead_behind.map_or(0, |a| a.ahead)
    }

    pub fn behind(&self) -> usize {
        self.worktree.ahead_behind.map_or(0, |a| a.behind)
    }

    pub fn dirty(&self) -> usize {
        self.worktree.changed_files.unwrap_or(0)
    }

    pub fn has_conflicts(&self) -> bool {
        self.conflicts.as_ref().is_some_and(|c| !c.is_empty())
    }
}

/// The branch the board compares with when none is chosen: the local
/// branch `origin/HEAD` points at, else `main`, else `master`, else the
/// main worktree's branch.
pub fn default_base(repo_path: &Path) -> Result<String> {
    let out = Git::read(repo_path)
        .args([
            "symbolic-ref",
            "--quiet",
            "--short",
            "refs/remotes/origin/HEAD",
        ])
        .output()?;
    if out.success() {
        let s = out.stdout_str();
        let name = s.trim().strip_prefix("origin/").unwrap_or(s.trim());
        if !name.is_empty() && local_branch_exists(repo_path, name)? {
            return Ok(name.to_string());
        }
    }
    for name in ["main", "master"] {
        if local_branch_exists(repo_path, name)? {
            return Ok(name.to_string());
        }
    }
    let main = worktree::list_worktrees_quick(repo_path)?
        .into_iter()
        .find(|w| w.is_main)
        .and_then(|w| w.branch);
    main.ok_or_else(|| Error::Other("no base branch found".into()))
}

/// Local branches, for picking another base.
pub fn local_branches(repo_path: &Path) -> Result<Vec<String>> {
    let out = Git::read(repo_path)
        .args(["for-each-ref", "--format=%(refname:short)", "refs/heads"])
        .run()?;
    Ok(out
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_string)
        .collect())
}

fn local_branch_exists(repo_path: &Path, name: &str) -> Result<bool> {
    Ok(Git::read(repo_path)
        .args(["show-ref", "--verify", "--quiet"])
        .arg(format!("refs/heads/{name}"))
        .output()?
        .success())
}

/// Every linked worktree of the repository containing `repo_path` that
/// isn't the base itself, compared with `base`. Skips the main worktree,
/// bare entries and worktrees whose directory is gone.
pub fn entries(repo_path: &Path, base: &str) -> Result<Vec<BoardEntry>> {
    let list = worktree::list_worktrees_with_base(repo_path, Some(base))?;
    let mut out = Vec::new();
    for wt in list {
        if wt.is_main
            || wt.is_bare
            || wt.prunable.is_some()
            || !wt.path.is_dir()
            || wt.branch.as_deref() == Some(base)
        {
            continue;
        }
        out.push(entry_for(repo_path, wt, base)?);
    }
    Ok(out)
}

fn entry_for(repo_path: &Path, wt: Worktree, base: &str) -> Result<BoardEntry> {
    let mut e = BoardEntry {
        worktree: wt,
        merge_base: None,
        stat: DiffStat::default(),
        head_commit: None,
        commits: Vec::new(),
        conflicts: None,
        operation: None,
        upstream: None,
    };
    if let Some(branch) = &e.worktree.branch {
        let u = Git::read(repo_path)
            .args(["for-each-ref", "--format=%(upstream)"])
            .arg(format!("refs/heads/{branch}"))
            .run()?;
        let u = u.trim();
        if !u.is_empty() {
            e.upstream = Some(u.to_string());
        }
    }
    if let Ok(r) = Repo::open(&e.worktree.path) {
        e.operation = ops::operation_state(&r).ok().flatten().map(|s| match s {
            OpState::Merge { .. } => "merge",
            OpState::Rebase(_) => "rebase",
            OpState::CherryPick { .. } => "cherry-pick",
            OpState::Revert { .. } => "revert",
            OpState::Bisect => "bisect",
        });
    }
    let Some(head) = e.worktree.head.clone() else {
        return Ok(e);
    };
    e.head_commit = log(repo_path, &[&head, "-1"])?.into_iter().next();
    let mb = Git::read(repo_path)
        .args(["merge-base", "--end-of-options", base, &head])
        .output()?;
    if !mb.success() {
        return Ok(e);
    }
    let mb = Oid::from(mb.stdout_str().trim());
    e.stat = diff_stat(repo_path, mb.as_str(), &head)?;
    e.commits = log(
        repo_path,
        &["-n", "100", &format!("{}..{head}", mb.as_str())],
    )?;
    e.merge_base = Some(mb);
    e.conflicts = merge_conflicts(repo_path, base, &head)?;
    Ok(e)
}

/// `git diff --shortstat from to`.
pub fn diff_stat(repo_path: &Path, from: &str, to: &str) -> Result<DiffStat> {
    let out = Git::read(repo_path)
        .args([
            "diff",
            "--no-ext-diff",
            "--shortstat",
            "--end-of-options",
            from,
            to,
        ])
        .run()?;
    Ok(parse_shortstat(&out))
}

/// Parses "3 files changed, 10 insertions(+), 2 deletions(-)".
pub fn parse_shortstat(s: &str) -> DiffStat {
    let mut st = DiffStat::default();
    for part in s.trim().split(',') {
        let mut words = part.split_whitespace();
        let (Some(n), Some(what)) = (words.next(), words.next()) else {
            continue;
        };
        let Ok(n) = n.parse::<usize>() else {
            continue;
        };
        if what.starts_with("file") {
            st.files = n;
        } else if what.starts_with("insertion") {
            st.insertions = n;
        } else if what.starts_with("deletion") {
            st.deletions = n;
        }
    }
    st
}

const SEP: char = '\u{1f}';
const END: char = '\u{1e}';

fn log(repo_path: &Path, args: &[&str]) -> Result<Vec<CommitBrief>> {
    let out = Git::read(repo_path)
        .args(["log", "--no-color", "--format=%H%x1f%s%x1f%an%x1f%ct%x1e"])
        .args(args)
        .arg("--")
        .run()?;
    Ok(parse_log(&out))
}

fn parse_log(raw: &str) -> Vec<CommitBrief> {
    raw.split(END)
        .filter_map(|rec| {
            let rec = rec.trim_start_matches('\n');
            if rec.trim().is_empty() {
                return None;
            }
            let mut f = rec.split(SEP);
            Some(CommitBrief {
                oid: Oid::from(f.next()?.trim()),
                subject: f.next()?.to_string(),
                author: f.next()?.to_string(),
                time: f.next()?.trim().parse().ok()?,
            })
        })
        .collect()
}

/// Paths that conflict when `head` is merged into `base` (empty when it
/// merges cleanly). `None` when git can't tell (older than 2.38).
pub fn merge_conflicts(repo_path: &Path, base: &str, head: &str) -> Result<Option<Vec<String>>> {
    let out = Git::read(repo_path)
        .args([
            "merge-tree",
            "--write-tree",
            "--name-only",
            "--no-messages",
            "--end-of-options",
            base,
            head,
        ])
        .output()?;
    match out.code {
        Some(0) => Ok(Some(Vec::new())),
        Some(1) => {
            let s = out.stdout_str();
            Ok(Some(
                s.lines()
                    .skip(1)
                    .take_while(|l| !l.is_empty())
                    .map(str::to_string)
                    .collect(),
            ))
        }
        _ => Ok(None),
    }
}

// --------------------------------------------------------------- landing

/// How a worktree's branch lands on the base.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LandMethod {
    /// Rebase the branch onto the base, then fast-forward the base.
    #[default]
    Rebase,
    /// A merge commit on the base (`--no-ff`).
    Merge,
    /// One new commit on the base with all the branch's changes.
    Squash,
}

impl LandMethod {
    pub const ALL: [LandMethod; 3] = [LandMethod::Rebase, LandMethod::Merge, LandMethod::Squash];

    pub fn label(self) -> &'static str {
        match self {
            LandMethod::Rebase => "Rebase and fast-forward",
            LandMethod::Merge => "Merge commit",
            LandMethod::Squash => "Squash into one commit",
        }
    }
}

/// How landing ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LandOutcome {
    /// The base now points at `tip`.
    Landed { tip: Oid },
    /// Nothing was changed: these paths conflict. `during` says where
    /// ("merge" or "rebase"); a stopped rebase was aborted.
    Conflicts {
        paths: Vec<String>,
        during: &'static str,
    },
}

/// The worktree that has `branch` checked out, if any.
pub fn worktree_of_branch(repo_path: &Path, branch: &str) -> Result<Option<PathBuf>> {
    Ok(worktree::list_worktrees_quick(repo_path)?
        .into_iter()
        .find(|w| w.branch.as_deref() == Some(branch))
        .map(|w| w.path))
}

/// Lands the branch checked out at `wt_path` on `base`. The worktree must
/// have no uncommitted changes and no operation in progress. `message` is
/// used for merge and squash commits (a default is made otherwise).
pub fn land(
    repo: &Repo,
    wt_path: &Path,
    base: &str,
    method: LandMethod,
    message: Option<&str>,
) -> Result<LandOutcome> {
    let wt_repo = Repo::open(wt_path)?;
    let branch = wt_repo
        .head_branch()?
        .ok_or_else(|| Error::Other("the worktree has no branch checked out".into()))?;
    if branch == base {
        return Err(Error::Other(format!("the worktree is on {base} itself")));
    }
    if ops::operation_state(&wt_repo)?.is_some() {
        return Err(Error::Other(format!(
            "{branch} has a merge or rebase in progress; finish it first"
        )));
    }
    let dirty = worktree::list_worktrees(&repo.workdir)?
        .into_iter()
        .find(|w| same_dir(&w.path, wt_path))
        .and_then(|w| w.changed_files)
        .unwrap_or(0);
    if dirty > 0 {
        return Err(Error::Other(format!(
            "{branch} has {dirty} uncommitted change{}; commit or discard them first",
            if dirty == 1 { "" } else { "s" }
        )));
    }
    if let Some(paths) = merge_conflicts(&repo.workdir, base, &branch)?
        && !paths.is_empty()
    {
        return Ok(LandOutcome::Conflicts {
            paths,
            during: "merge",
        });
    }
    let base_wt = worktree_of_branch(&repo.workdir, base)?;
    let default_msg = |kind: &str| match message.map(str::trim).filter(|m| !m.is_empty()) {
        Some(m) => m.to_string(),
        None => format!("{kind} branch '{branch}'"),
    };
    match method {
        LandMethod::Rebase => {
            match ops::rebase(&wt_repo, base)? {
                OpOutcome::Completed => {}
                OpOutcome::Conflicts(paths) => {
                    let _ = ops::abort_op(&wt_repo);
                    return Ok(LandOutcome::Conflicts {
                        paths,
                        during: "rebase",
                    });
                }
                OpOutcome::Stopped { reason } => {
                    let _ = ops::abort_op(&wt_repo);
                    return Err(Error::Other(format!("rebase stopped: {reason}")));
                }
            }
            let tip = wt_repo
                .rev_parse("HEAD")?
                .ok_or_else(|| Error::Other("no HEAD after rebase".into()))?;
            match base_wt {
                Some(dir) => {
                    let base_repo = Repo::open(&dir)?;
                    run_checked(
                        base_repo.git().args([
                            "merge",
                            "--ff-only",
                            "--end-of-options",
                            tip.as_str(),
                        ]),
                        "merge --ff-only",
                    )?;
                }
                None => {
                    crate::branch::fast_forward_branch(repo, base, tip.as_str())?;
                }
            }
            Ok(LandOutcome::Landed { tip })
        }
        LandMethod::Merge | LandMethod::Squash => {
            let squash = method == LandMethod::Squash;
            let msg = default_msg(if squash { "Squash" } else { "Merge" });
            match base_wt {
                Some(dir) => {
                    let base_repo = Repo::open(&dir)?;
                    let opts = MergeOptions {
                        mode: if squash {
                            MergeMode::Squash
                        } else {
                            MergeMode::NoFf
                        },
                        message: Some(msg.clone()),
                        ..Default::default()
                    };
                    match ops::merge(&base_repo, &branch, &opts)? {
                        OpOutcome::Completed => {}
                        OpOutcome::Conflicts(paths) => {
                            let _ =
                                run_checked(base_repo.git().args(["merge", "--abort"]), "abort");
                            let _ =
                                run_checked(base_repo.git().args(["reset", "--merge"]), "reset");
                            return Ok(LandOutcome::Conflicts {
                                paths,
                                during: "merge",
                            });
                        }
                        OpOutcome::Stopped { reason } => {
                            return Err(Error::Other(reason));
                        }
                    }
                    if squash {
                        run_checked(
                            base_repo
                                .git()
                                .args(["commit", "--no-verify", "-q", "-m", &msg]),
                            "commit",
                        )?;
                    }
                    let tip = base_repo
                        .rev_parse("HEAD")?
                        .ok_or_else(|| Error::Other("no HEAD after merge".into()))?;
                    Ok(LandOutcome::Landed { tip })
                }
                None => {
                    // The base isn't checked out anywhere: build the commit
                    // from merge-tree's result and move the ref.
                    let tip = commit_without_checkout(repo, base, &branch, squash, &msg)?;
                    Ok(LandOutcome::Landed { tip })
                }
            }
        }
    }
}

fn commit_without_checkout(
    repo: &Repo,
    base: &str,
    branch: &str,
    squash: bool,
    msg: &str,
) -> Result<Oid> {
    let old = repo
        .rev_parse(&format!("refs/heads/{base}"))?
        .ok_or_else(|| Error::Other(format!("no branch named {base}")))?;
    let head = repo
        .rev_parse(&format!("refs/heads/{branch}"))?
        .ok_or_else(|| Error::Other(format!("no branch named {branch}")))?;
    let out = run_checked(
        repo.read().args([
            "merge-tree",
            "--write-tree",
            "--end-of-options",
            old.as_str(),
            head.as_str(),
        ]),
        "merge-tree",
    )?;
    let s = out.stdout_str();
    let tree = s.lines().next().unwrap_or("").trim().to_string();
    if tree.is_empty() {
        return Err(Error::Other("merge-tree gave no tree".into()));
    }
    let mut g = repo.git().args(["commit-tree", &tree, "-p", old.as_str()]);
    if !squash {
        g = g.args(["-p", head.as_str()]);
    }
    let out = run_checked(g.args(["-m", msg]), "commit-tree")?;
    let new = Oid::from(out.stdout_str().trim());
    run_checked(
        repo.git()
            .args(["update-ref", "-m"])
            .arg(format!("fuji: land {branch}"))
            .arg(format!("refs/heads/{base}"))
            .args([new.as_str(), old.as_str()]),
        "update-ref",
    )?;
    Ok(new)
}

/// Removes the worktree at `wt_path` and then deletes `branch`. `force`
/// discards uncommitted changes and deletes the branch even when it isn't
/// merged (needed after a squash).
pub fn remove_worktree_and_branch(
    repo: &Repo,
    wt_path: &Path,
    branch: Option<&str>,
    force: bool,
) -> Result<()> {
    worktree::remove_worktree(repo, wt_path, force)?;
    if let Some(b) = branch {
        crate::branch::delete(repo, b, force)?;
    }
    Ok(())
}

fn same_dir(a: &Path, b: &Path) -> bool {
    let c = |p: &Path| crate::cli::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    c(a) == c(b)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TestRepo;

    fn add_wt(t: &TestRepo, name: &str) -> PathBuf {
        let wt = t.dir.path().join(name);
        t.git(&["worktree", "add", "-q", "-b", name, wt.to_str().unwrap()]);
        wt
    }

    fn commit_in(t: &TestRepo, dir: &Path, file: &str, content: &str, msg: &str) {
        std::fs::write(dir.join(file), content).unwrap();
        crate::testutil::test_env(Git::new(dir))
            .args(["add", "-A"])
            .run()
            .unwrap();
        crate::testutil::test_env(Git::new(dir))
            .args(["commit", "-q", "-m", msg])
            .run()
            .unwrap();
        let _ = t;
    }

    #[test]
    fn shortstat_parses() {
        let s = parse_shortstat(" 3 files changed, 10 insertions(+), 2 deletions(-)\n");
        assert_eq!(
            s,
            DiffStat {
                files: 3,
                insertions: 10,
                deletions: 2
            }
        );
        let s = parse_shortstat(" 1 file changed, 1 deletion(-)");
        assert_eq!((s.files, s.insertions, s.deletions), (1, 0, 1));
        assert_eq!(parse_shortstat(""), DiffStat::default());
    }

    #[test]
    fn default_base_prefers_main() {
        let t = TestRepo::new();
        t.commit("init", &[("a", "1\n")]);
        assert_eq!(default_base(t.path()).unwrap(), "main");
    }

    #[test]
    fn entries_compare_with_base() {
        let t = TestRepo::new();
        t.commit("init", &[("a", "1\n")]);
        let wt = add_wt(&t, "agent-1");
        commit_in(&t, &wt, "b", "x\ny\n", "add b");
        std::fs::write(wt.join("c"), "dirty").unwrap();
        let _idle = add_wt(&t, "agent-2");
        let list = entries(t.path(), "main").unwrap();
        assert_eq!(list.len(), 2);
        let e = list.iter().find(|e| e.name() == "agent-1").unwrap();
        assert_eq!(e.ahead(), 1);
        assert_eq!(e.behind(), 0);
        assert_eq!(e.dirty(), 1);
        assert_eq!(e.stat.files, 1);
        assert_eq!(e.stat.insertions, 2);
        assert_eq!(e.commits.len(), 1);
        assert_eq!(e.commits[0].subject, "add b");
        assert_eq!(e.conflicts, Some(Vec::new()));
        let idle = list.iter().find(|e| e.name() == "agent-2").unwrap();
        assert_eq!(idle.ahead(), 0);
        assert!(idle.commits.is_empty());
    }

    #[test]
    fn conflicts_are_found_without_touching_anything() {
        let t = TestRepo::new();
        t.commit("init", &[("a", "1\n")]);
        let wt = add_wt(&t, "agent");
        commit_in(&t, &wt, "a", "agent\n", "agent edit");
        t.commit("main edit", &[("a", "main\n")]);
        let e = entries(t.path(), "main").unwrap().remove(0);
        assert_eq!(e.conflicts, Some(vec!["a".to_string()]));
        let before = t.git(&["rev-parse", "main"]);
        let out = land(&t.repo, &wt, "main", LandMethod::Merge, None).unwrap();
        assert!(matches!(out, LandOutcome::Conflicts { .. }));
        assert_eq!(t.git(&["rev-parse", "main"]), before);
        assert!(ops::operation_state(&t.repo).unwrap().is_none());
    }

    #[test]
    fn land_rebase_fast_forwards_checked_out_base() {
        let t = TestRepo::new();
        t.commit("init", &[("a", "1\n")]);
        let wt = add_wt(&t, "agent");
        commit_in(&t, &wt, "b", "b\n", "agent work");
        t.commit("main work", &[("c", "c\n")]);
        let out = land(&t.repo, &wt, "main", LandMethod::Rebase, None).unwrap();
        let LandOutcome::Landed { tip } = out else {
            panic!("{out:?}")
        };
        assert_eq!(t.git(&["rev-parse", "main"]).trim(), tip.as_str());
        // Linear history, working tree updated.
        assert_eq!(t.read("b"), "b\n");
        assert_eq!(t.git(&["rev-list", "--count", "main"]).trim(), "3");
        remove_worktree_and_branch(&t.repo, &wt, Some("agent"), false).unwrap();
        assert!(!wt.exists());
        assert!(t.git(&["branch", "--list", "agent"]).trim().is_empty());
    }

    #[test]
    fn land_merge_and_squash_on_checked_out_base() {
        let t = TestRepo::new();
        t.commit("init", &[("a", "1\n")]);
        let wt = add_wt(&t, "m");
        commit_in(&t, &wt, "b", "b\n", "one");
        commit_in(&t, &wt, "b", "bb\n", "two");
        land(&t.repo, &wt, "main", LandMethod::Merge, None).unwrap();
        assert_eq!(
            t.git(&["log", "-1", "--format=%s", "main"]).trim(),
            "Merge branch 'm'"
        );
        assert_eq!(
            t.git(&["rev-list", "--count", "--merges", "main"]).trim(),
            "1"
        );

        let wt2 = add_wt(&t, "s");
        commit_in(&t, &wt2, "d", "d\n", "one");
        commit_in(&t, &wt2, "d", "dd\n", "two");
        land(&t.repo, &wt2, "main", LandMethod::Squash, Some("Add d")).unwrap();
        assert_eq!(t.git(&["log", "-1", "--format=%s", "main"]).trim(), "Add d");
        assert_eq!(t.read("d"), "dd\n");
        // Squashed: the branch isn't merged, so it needs a forced delete.
        remove_worktree_and_branch(&t.repo, &wt2, Some("s"), true).unwrap();
    }

    #[test]
    fn land_without_base_checked_out() {
        let t = TestRepo::new();
        t.commit("init", &[("a", "1\n")]);
        t.git(&["branch", "dev"]);
        let wt = add_wt(&t, "x");
        commit_in(&t, &wt, "b", "b\n", "x work");
        let LandOutcome::Landed { tip } =
            land(&t.repo, &wt, "dev", LandMethod::Merge, None).unwrap()
        else {
            panic!()
        };
        assert_eq!(t.git(&["rev-parse", "dev"]).trim(), tip.as_str());
        assert_eq!(t.git(&["show", "dev:b"]), "b\n");
        // main (checked out) is untouched.
        assert!(t.git(&["ls-tree", "--name-only", "main"]).trim() == "a");

        let wt2 = add_wt(&t, "y");
        commit_in(&t, &wt2, "c", "c\n", "y work");
        land(&t.repo, &wt2, "dev", LandMethod::Rebase, None).unwrap();
        assert_eq!(t.git(&["show", "dev:c"]), "c\n");
    }

    #[test]
    fn land_refuses_dirty_worktree() {
        let t = TestRepo::new();
        t.commit("init", &[("a", "1\n")]);
        let wt = add_wt(&t, "d");
        commit_in(&t, &wt, "b", "b\n", "work");
        std::fs::write(wt.join("b"), "changed").unwrap();
        let err = land(&t.repo, &wt, "main", LandMethod::Rebase, None).unwrap_err();
        assert!(err.to_string().contains("uncommitted"), "{err}");
    }

    #[test]
    fn rebase_conflict_is_aborted() {
        let t = TestRepo::new();
        t.commit("init", &[("a", "1\n")]);
        let wt = add_wt(&t, "r");
        // The first commit conflicts with main, the second puts it back, so
        // the final merge is clean but replaying commit one is not.
        commit_in(&t, &wt, "a", "agent\n", "change a");
        commit_in(&t, &wt, "a", "main\n", "match main");
        t.commit("main edit", &[("a", "main\n")]);
        let out = land(&t.repo, &wt, "main", LandMethod::Rebase, None).unwrap();
        assert!(
            matches!(
                out,
                LandOutcome::Conflicts {
                    during: "rebase",
                    ..
                }
            ),
            "{out:?}"
        );
        let wr = Repo::open(&wt).unwrap();
        assert!(ops::operation_state(&wr).unwrap().is_none());
    }
}
