//! Multi-step operations: merge, rebase, drag-and-drop actions, and the
//! continue / skip / abort controls for whatever operation is in progress.
//!
//! Also home of [`OpOutcome`], the shared result type used by `branch`,
//! `rebase` and `stash` for anything that can stop half-way.

use std::path::Path;

use crate::cli::{Git, Output};
use crate::error::{Error, Result};
use crate::repo::Repo;
use crate::types::Oid;

/// How an operation that may stop half-way ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpOutcome {
    /// The operation finished; nothing is in progress any more.
    Completed,
    /// The operation stopped on conflicts in these paths (relative to the workdir).
    Conflicts(Vec<String>),
    /// The operation paused without conflicts (an `edit` stop, an empty
    /// cherry-pick, a failed `exec`, ...). `reason` is human readable.
    Stopped { reason: String },
}

/// How [`merge`] combines histories.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MergeMode {
    /// Fast-forward when possible, otherwise create a merge commit.
    #[default]
    Default,
    /// Always create a merge commit.
    NoFf,
    /// Only fast-forward; fail otherwise.
    FfOnly,
    /// Stage the combined changes without committing (`--squash`).
    Squash,
}

/// Options for [`merge`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MergeOptions {
    /// Merge strategy for history.
    pub mode: MergeMode,
    /// Message for the merge commit (or the prefilled squash message).
    /// `None` uses git's default message.
    pub message: Option<String>,
}

/// Progress of a rebase in progress.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RebaseState {
    /// `rebase -i` (or the merge backend's interactive machinery).
    pub interactive: bool,
    /// 1-based index of the current step (0 when unknown).
    pub step: usize,
    /// Total number of steps (0 when unknown).
    pub total: usize,
    /// Branch being rebased (short name), `None` when rebasing a detached HEAD.
    pub head_name: Option<String>,
    /// Commit the history is being replayed onto.
    pub onto: Option<Oid>,
    /// Commit the rebase stopped at (edit stops and conflicts), if known.
    pub stopped_at: Option<Oid>,
}

/// An operation in progress in a worktree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpState {
    /// A merge waiting to be concluded; `head` is the (first) `MERGE_HEAD`.
    Merge { head: Option<Oid> },
    /// A rebase.
    Rebase(RebaseState),
    /// A cherry-pick; `head` is `CHERRY_PICK_HEAD` when a pick is stopped.
    CherryPick { head: Option<Oid> },
    /// A revert; `head` is `REVERT_HEAD` when a revert is stopped.
    Revert { head: Option<Oid> },
    /// A bisect session.
    Bisect,
}

/// Something dropping one ref onto another can do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DragAction {
    /// Merge `source` into `target`; `target` is the checked-out branch.
    Merge { source: String, target: String },
    /// Rebase `source` (the checked-out branch) onto `onto`.
    Rebase { source: String, onto: String },
    /// Move `branch` forward to `to`. When `checked_out` is true this is a
    /// `merge --ff-only`, otherwise [`crate::branch::fast_forward_branch`].
    FastForward {
        branch: String,
        to: String,
        checked_out: bool,
    },
    /// Push local branch `source` to `remote_branch` on `remote`.
    /// `force` is true when the push is not a fast-forward.
    Push {
        source: String,
        remote: String,
        remote_branch: String,
        force: bool,
    },
}

// ---------------------------------------------------------------------------
// crate-internal helpers shared by my modules
// ---------------------------------------------------------------------------

/// Makes sure git never opens an editor or asks for a merge message.
pub(crate) fn no_editor(g: Git<'_>) -> Git<'_> {
    g.env("GIT_EDITOR", "true")
        .env("GIT_SEQUENCE_EDITOR", "true")
        .env("GIT_MERGE_AUTOEDIT", "no")
}

/// Builds a `Error::Git` from a raw output.
pub(crate) fn git_error(args: &str, out: &Output) -> Error {
    Error::Git {
        args: args.to_string(),
        code: out.code,
        stderr: out.stderr.trim().to_string(),
        stdout: out.stdout_str(),
    }
}

/// Runs, failing on a non-zero exit with a readable error.
pub(crate) fn run_checked(g: Git<'_>, what: &str) -> Result<Output> {
    let out = g.output()?;
    if !out.success() {
        return Err(git_error(what, &out));
    }
    Ok(out)
}

/// Interprets the output of a command that may stop half-way.
pub(crate) fn finish(repo: &Repo, what: &str, out: &Output) -> Result<OpOutcome> {
    let conflicts = crate::conflict::conflicted_paths(repo)?;
    if !conflicts.is_empty() {
        return Ok(OpOutcome::Conflicts(conflicts));
    }
    let state = operation_state(repo)?;
    if out.success() {
        return Ok(match state {
            Some(OpState::Rebase(r)) => OpOutcome::Stopped {
                reason: match r.stopped_at {
                    Some(oid) => format!("Stopped at {} for editing", oid.short()),
                    None => "Rebase paused".to_string(),
                },
            },
            Some(OpState::CherryPick { head: Some(_) })
            | Some(OpState::Revert { head: Some(_) }) => OpOutcome::Stopped {
                reason: first_line_of(out),
            },
            _ => OpOutcome::Completed,
        });
    }
    match state {
        Some(_) => Ok(OpOutcome::Stopped {
            reason: first_line_of(out),
        }),
        None => Err(git_error(what, out)),
    }
}

fn first_line_of(out: &Output) -> String {
    let text = if out.stderr.trim().is_empty() {
        out.stdout_str()
    } else {
        out.stderr.clone()
    };
    let lines: Vec<&str> = text
        .lines()
        .map(|l| l.rsplit('\r').next().unwrap_or(l).trim())
        .filter(|l| !l.is_empty() && !l.starts_with("hint:"))
        .collect();
    let mut s = lines.iter().take(3).copied().collect::<Vec<_>>().join("\n");
    if s.is_empty() {
        s = "Operation paused".to_string();
    }
    s
}

/// `merge-base --is-ancestor a b`.
pub(crate) fn is_ancestor(repo: &Repo, a: &str, b: &str) -> Result<bool> {
    let out = repo
        .read()
        .args(["merge-base", "--is-ancestor", a, b])
        .output()?;
    match out.code {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => Err(git_error("merge-base --is-ancestor", &out)),
    }
}

/// Resolves a ref name to its full name (`refs/heads/x`), or None for a non-ref.
pub(crate) fn full_ref_name(repo: &Repo, name: &str) -> Result<Option<String>> {
    if name.starts_with("refs/") {
        let out = repo
            .read()
            .args(["show-ref", "--verify", "--quiet", name])
            .output()?;
        return Ok(out.success().then(|| name.to_string()));
    }
    let out = repo
        .read()
        .args([
            "rev-parse",
            "--verify",
            "--quiet",
            "--symbolic-full-name",
            name,
        ])
        .output()?;
    let s = out.stdout_str().trim().to_string();
    Ok((out.success() && s.starts_with("refs/")).then_some(s))
}

/// Splits `origin/feature/x` (or `refs/remotes/origin/feature/x`) into
/// `("origin", "feature/x")` using the configured remotes.
pub(crate) fn split_remote_branch(repo: &Repo, name: &str) -> Result<Option<(String, String)>> {
    let rest = name.strip_prefix("refs/remotes/").unwrap_or(name);
    let remotes = repo.read().args(["remote"]).run()?;
    let best = remotes
        .lines()
        .map(str::trim)
        .filter(|r| !r.is_empty() && rest.len() > r.len() + 1 && rest.starts_with(&format!("{r}/")))
        .max_by_key(|r| r.len());
    Ok(best.map(|r| (r.to_string(), rest[r.len() + 1..].to_string())))
}

/// Branches (short names) checked out in any worktree of this repository.
pub(crate) fn checked_out_branches(repo: &Repo) -> Result<Vec<String>> {
    let out = repo
        .read()
        .args(["worktree", "list", "--porcelain", "-z"])
        .output()?;
    if !out.success() {
        return Ok(repo.head_branch()?.into_iter().collect());
    }
    Ok(crate::cli::split_nul(&out.stdout_str())
        .filter_map(|f| f.strip_prefix("branch refs/heads/"))
        .map(str::to_string)
        .collect())
}

fn read_trim(path: &Path) -> Option<String> {
    std::fs::read_to_string(path)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn read_oid(path: &Path) -> Option<Oid> {
    read_trim(path).and_then(|s| s.lines().next().map(Oid::from))
}

// ---------------------------------------------------------------------------
// public API
// ---------------------------------------------------------------------------

/// Merges `source` (any revision) into the checked-out branch.
pub fn merge(repo: &Repo, source: &str, opts: &MergeOptions) -> Result<OpOutcome> {
    let mut g = no_editor(repo.git()).args(["merge", "--no-edit"]);
    g = match opts.mode {
        MergeMode::Default => g,
        MergeMode::NoFf => g.arg("--no-ff"),
        MergeMode::FfOnly => g.arg("--ff-only"),
        MergeMode::Squash => g.arg("--squash"),
    };
    if let (Some(msg), true) = (&opts.message, opts.mode != MergeMode::Squash) {
        g = g.arg("-m").arg(msg);
    }
    let out = g.arg("--").arg(source).output()?;
    let outcome = finish(repo, "merge", &out)?;
    if opts.mode == MergeMode::Squash
        && let Some(msg) = &opts.message
    {
        std::fs::write(repo.git_path("SQUASH_MSG"), format!("{}\n", msg.trim_end()))?;
    }
    Ok(outcome)
}

/// Rebases the checked-out branch onto `onto` (non-interactive).
pub fn rebase(repo: &Repo, onto: &str) -> Result<OpOutcome> {
    let out = no_editor(repo.git()).args(["rebase", onto]).output()?;
    finish(repo, "rebase", &out)
}

/// Detects the operation in progress from files in this worktree's git dir.
pub fn operation_state(repo: &Repo) -> Result<Option<OpState>> {
    let gd = &repo.git_dir;
    let merge_dir = gd.join("rebase-merge");
    let apply_dir = gd.join("rebase-apply");
    if merge_dir.is_dir() {
        let num = |f: &str| {
            read_trim(&merge_dir.join(f))
                .and_then(|s| s.parse().ok())
                .unwrap_or(0)
        };
        return Ok(Some(OpState::Rebase(RebaseState {
            interactive: merge_dir.join("interactive").exists(),
            step: num("msgnum"),
            total: num("end"),
            head_name: read_trim(&merge_dir.join("head-name")).and_then(short_head_name),
            onto: read_oid(&merge_dir.join("onto")),
            stopped_at: read_oid(&merge_dir.join("stopped-sha"))
                .or_else(|| read_oid(&gd.join("REBASE_HEAD"))),
        })));
    }
    if apply_dir.is_dir() && !apply_dir.join("applying").exists() {
        let num = |f: &str| {
            read_trim(&apply_dir.join(f))
                .and_then(|s| s.parse().ok())
                .unwrap_or(0)
        };
        return Ok(Some(OpState::Rebase(RebaseState {
            interactive: false,
            step: num("next"),
            total: num("last"),
            head_name: read_trim(&apply_dir.join("head-name")).and_then(short_head_name),
            onto: read_oid(&apply_dir.join("onto")),
            stopped_at: read_oid(&gd.join("REBASE_HEAD")),
        })));
    }
    if gd.join("MERGE_HEAD").exists() {
        return Ok(Some(OpState::Merge {
            head: read_oid(&gd.join("MERGE_HEAD")),
        }));
    }
    if gd.join("CHERRY_PICK_HEAD").exists() {
        return Ok(Some(OpState::CherryPick {
            head: read_oid(&gd.join("CHERRY_PICK_HEAD")),
        }));
    }
    if gd.join("REVERT_HEAD").exists() {
        return Ok(Some(OpState::Revert {
            head: read_oid(&gd.join("REVERT_HEAD")),
        }));
    }
    // A multi-commit cherry-pick/revert between steps has only the sequencer dir.
    if let Some(todo) = read_trim(&gd.join("sequencer").join("todo")) {
        let first = todo
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty() && !l.starts_with('#'))
            .unwrap_or("");
        if first.starts_with("revert") {
            return Ok(Some(OpState::Revert { head: None }));
        }
        if first.starts_with("pick") || first.starts_with('p') {
            return Ok(Some(OpState::CherryPick { head: None }));
        }
    }
    if gd.join("BISECT_LOG").exists() {
        return Ok(Some(OpState::Bisect));
    }
    Ok(None)
}

fn short_head_name(s: String) -> Option<String> {
    s.strip_prefix("refs/heads/")
        .map(str::to_string)
        .or_else(|| (s != "detached HEAD").then_some(s))
}

fn require_state(repo: &Repo) -> Result<OpState> {
    operation_state(repo)?.ok_or_else(|| Error::Other("no operation in progress".into()))
}

/// Continues the operation in progress (after conflicts were resolved or an
/// edit stop). Never opens an editor: the prepared message is used as is.
pub fn continue_op(repo: &Repo) -> Result<OpOutcome> {
    let state = require_state(repo)?;
    let conflicts = crate::conflict::conflicted_paths(repo)?;
    if !conflicts.is_empty() {
        return Ok(OpOutcome::Conflicts(conflicts));
    }
    let args: &[&str] = match state {
        OpState::Merge { .. } => &["merge", "--continue"],
        OpState::Rebase(_) => &["rebase", "--continue"],
        OpState::CherryPick { .. } => &["cherry-pick", "--continue"],
        OpState::Revert { .. } => &["revert", "--continue"],
        OpState::Bisect => {
            return Err(Error::Other(
                "a bisect cannot be continued; mark commits good or bad".into(),
            ));
        }
    };
    let out = no_editor(repo.git()).args(args).output()?;
    finish(repo, &args.join(" "), &out)
}

/// Skips the current step of the operation in progress (rebase, cherry-pick,
/// revert, or the current bisect candidate).
pub fn skip_op(repo: &Repo) -> Result<OpOutcome> {
    let args: &[&str] = match require_state(repo)? {
        OpState::Merge { .. } => {
            return Err(Error::Other(
                "a merge cannot be skipped; abort it instead".into(),
            ));
        }
        OpState::Rebase(_) => &["rebase", "--skip"],
        OpState::CherryPick { .. } => &["cherry-pick", "--skip"],
        OpState::Revert { .. } => &["revert", "--skip"],
        OpState::Bisect => &["bisect", "skip"],
    };
    let out = no_editor(repo.git()).args(args).output()?;
    finish(repo, &args.join(" "), &out)
}

/// Aborts the operation in progress and restores the state before it began.
pub fn abort_op(repo: &Repo) -> Result<OpOutcome> {
    let args: &[&str] = match require_state(repo)? {
        OpState::Merge { .. } => &["merge", "--abort"],
        OpState::Rebase(_) => &["rebase", "--abort"],
        OpState::CherryPick { .. } => &["cherry-pick", "--abort"],
        OpState::Revert { .. } => &["revert", "--abort"],
        OpState::Bisect => &["bisect", "reset"],
    };
    run_checked(no_editor(repo.git()).args(args), &args.join(" "))?;
    Ok(OpOutcome::Completed)
}

/// What dropping `source_ref` onto `target_ref` can do, given the current
/// checkout. Refs may be short (`main`, `origin/main`) or full names.
/// Returns an empty list when nothing sensible applies.
pub fn drag_actions(repo: &Repo, source_ref: &str, target_ref: &str) -> Result<Vec<DragAction>> {
    let (Some(src), Some(dst)) = (
        full_ref_name(repo, source_ref)?,
        full_ref_name(repo, target_ref)?,
    ) else {
        return Ok(Vec::new());
    };
    if src == dst {
        return Ok(Vec::new());
    }
    let (Some(src_oid), Some(dst_oid)) = (repo.rev_parse(&src)?, repo.rev_parse(&dst)?) else {
        return Ok(Vec::new());
    };
    let short = |r: &str| -> String {
        r.strip_prefix("refs/heads/")
            .or_else(|| r.strip_prefix("refs/remotes/"))
            .or_else(|| r.strip_prefix("refs/tags/"))
            .unwrap_or(r)
            .to_string()
    };
    let current = repo.head_branch()?.map(|b| format!("refs/heads/{b}"));
    let busy = operation_state(repo)?.is_some();
    let same = src_oid == dst_oid;
    let src_in_dst = same || is_ancestor(repo, src_oid.as_str(), dst_oid.as_str())?;
    let dst_in_src = same || is_ancestor(repo, dst_oid.as_str(), src_oid.as_str())?;
    let mut actions = Vec::new();

    let dst_is_current = current.as_deref() == Some(dst.as_str());
    let src_is_current = current.as_deref() == Some(src.as_str());

    // Fast-forward target to source.
    if let Some(dst_branch) = dst.strip_prefix("refs/heads/")
        && !same
        && dst_in_src
    {
        if dst_is_current {
            if !busy {
                actions.push(DragAction::FastForward {
                    branch: short(&dst),
                    to: short(&src),
                    checked_out: true,
                });
            }
        } else if !checked_out_branches(repo)?.iter().any(|b| b == dst_branch) {
            actions.push(DragAction::FastForward {
                branch: short(&dst),
                to: short(&src),
                checked_out: false,
            });
        }
    }
    if !busy {
        // Merge source into target (target checked out).
        if dst_is_current && !src_in_dst {
            actions.push(DragAction::Merge {
                source: short(&src),
                target: short(&dst),
            });
        }
        // Rebase source (checked out) onto target.
        if src_is_current && !dst_in_src {
            actions.push(DragAction::Rebase {
                source: short(&src),
                onto: short(&dst),
            });
        }
    }
    // Push local source to a remote-tracking target.
    if src.starts_with("refs/heads/")
        && dst.starts_with("refs/remotes/")
        && !dst.ends_with("/HEAD")
        && !same
        && let Some((remote, branch)) = split_remote_branch(repo, &dst)?
    {
        actions.push(DragAction::Push {
            source: short(&src),
            remote,
            remote_branch: branch,
            force: !dst_in_src,
        });
    }
    Ok(actions)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TestRepo;

    fn diverged() -> TestRepo {
        let t = TestRepo::new();
        t.commit("base", &[("f.txt", "a\nb\nc\n")]);
        t.git(&["switch", "-q", "-c", "feature"]);
        t.commit("feature", &[("g.txt", "feature\n")]);
        t.git(&["switch", "-q", "main"]);
        t.commit("main", &[("h.txt", "main\n")]);
        t
    }

    fn conflicting() -> TestRepo {
        let t = TestRepo::new();
        t.commit("base", &[("f.txt", "a\nb\nc\n")]);
        t.git(&["switch", "-q", "-c", "feature"]);
        t.commit("feature", &[("f.txt", "a\nFEATURE\nc\n")]);
        t.git(&["switch", "-q", "main"]);
        t.commit("main", &[("f.txt", "a\nMAIN\nc\n")]);
        t
    }

    #[test]
    fn merge_default_creates_merge_commit() {
        let t = diverged();
        let out = merge(&t.repo, "feature", &MergeOptions::default()).unwrap();
        assert_eq!(out, OpOutcome::Completed);
        assert_eq!(
            t.git(&["rev-list", "--count", "--merges", "HEAD"]).trim(),
            "1"
        );
        assert!(t.path().join("g.txt").exists());
        assert_eq!(operation_state(&t.repo).unwrap(), None);
    }

    #[test]
    fn merge_custom_message_and_noff() {
        let t = TestRepo::new();
        t.commit("base", &[("f.txt", "a\n")]);
        t.git(&["switch", "-q", "-c", "feature"]);
        t.commit("feature", &[("g.txt", "x\n")]);
        t.git(&["switch", "-q", "main"]);
        let opts = MergeOptions {
            mode: MergeMode::NoFf,
            message: Some("Merge it nicely".into()),
        };
        assert_eq!(
            merge(&t.repo, "feature", &opts).unwrap(),
            OpOutcome::Completed
        );
        assert_eq!(
            t.git(&["log", "-1", "--format=%s"]).trim(),
            "Merge it nicely"
        );
        assert_eq!(
            t.git(&["rev-list", "--count", "--merges", "HEAD"]).trim(),
            "1"
        );
    }

    #[test]
    fn merge_ff_only() {
        let t = TestRepo::new();
        t.commit("base", &[("f.txt", "a\n")]);
        t.git(&["switch", "-q", "-c", "feature"]);
        let tip = t.commit("feature", &[("g.txt", "x\n")]);
        t.git(&["switch", "-q", "main"]);
        let opts = MergeOptions {
            mode: MergeMode::FfOnly,
            message: None,
        };
        assert_eq!(
            merge(&t.repo, "feature", &opts).unwrap(),
            OpOutcome::Completed
        );
        assert_eq!(t.git(&["rev-parse", "HEAD"]).trim(), tip);

        let d = diverged();
        assert!(merge(&d.repo, "feature", &opts).is_err());
    }

    #[test]
    fn merge_squash_stages_and_sets_message() {
        let t = diverged();
        let head = t.git(&["rev-parse", "HEAD"]);
        let opts = MergeOptions {
            mode: MergeMode::Squash,
            message: Some("Squashed feature".into()),
        };
        assert_eq!(
            merge(&t.repo, "feature", &opts).unwrap(),
            OpOutcome::Completed
        );
        assert_eq!(t.git(&["rev-parse", "HEAD"]), head);
        assert_eq!(t.git(&["diff", "--cached", "--name-only"]).trim(), "g.txt");
        assert_eq!(
            crate::commit::prefill_message(&t.repo).unwrap().as_deref(),
            Some("Squashed feature")
        );
    }

    #[test]
    fn merge_conflict_continue_and_abort() {
        let t = conflicting();
        let out = merge(&t.repo, "feature", &MergeOptions::default()).unwrap();
        assert_eq!(out, OpOutcome::Conflicts(vec!["f.txt".into()]));
        assert!(matches!(
            operation_state(&t.repo).unwrap(),
            Some(OpState::Merge { head: Some(_) })
        ));
        // Continue refuses while conflicts remain.
        assert_eq!(
            continue_op(&t.repo).unwrap(),
            OpOutcome::Conflicts(vec!["f.txt".into()])
        );
        assert!(skip_op(&t.repo).is_err());
        assert_eq!(abort_op(&t.repo).unwrap(), OpOutcome::Completed);
        assert_eq!(operation_state(&t.repo).unwrap(), None);
        assert_eq!(t.read("f.txt"), "a\nMAIN\nc\n");

        merge(&t.repo, "feature", &MergeOptions::default()).unwrap();
        crate::conflict::resolve_with(&t.repo, "f.txt", b"a\nBOTH\nc\n").unwrap();
        assert_eq!(continue_op(&t.repo).unwrap(), OpOutcome::Completed);
        assert_eq!(operation_state(&t.repo).unwrap(), None);
        assert_eq!(
            t.git(&["rev-list", "--count", "--merges", "HEAD"]).trim(),
            "1"
        );
        assert_eq!(t.git(&["show", "HEAD:f.txt"]), "a\nBOTH\nc\n");
    }

    #[test]
    fn rebase_onto_and_conflict_state() {
        let t = diverged();
        t.git(&["switch", "-q", "feature"]);
        assert_eq!(rebase(&t.repo, "main").unwrap(), OpOutcome::Completed);
        assert!(is_ancestor(&t.repo, "main", "HEAD").unwrap());

        let c = conflicting();
        c.commit("main 2", &[("z.txt", "z\n")]);
        c.git(&["switch", "-q", "feature"]);
        c.commit("feature 2", &[("y.txt", "y\n")]);
        let out = rebase(&c.repo, "main").unwrap();
        assert_eq!(out, OpOutcome::Conflicts(vec!["f.txt".into()]));
        let Some(OpState::Rebase(st)) = operation_state(&c.repo).unwrap() else {
            panic!("not rebasing")
        };
        assert_eq!(st.step, 1);
        assert_eq!(st.total, 2);
        assert_eq!(st.head_name.as_deref(), Some("feature"));
        assert_eq!(st.onto, c.repo.rev_parse("main").unwrap());
        assert!(st.stopped_at.is_some());

        // Resolve and continue: finishes the remaining step.
        crate::conflict::take_theirs(&c.repo, "f.txt").unwrap();
        assert_eq!(continue_op(&c.repo).unwrap(), OpOutcome::Completed);
        assert_eq!(operation_state(&c.repo).unwrap(), None);
        assert_eq!(c.read("f.txt"), "a\nFEATURE\nc\n");
        assert_eq!(c.git(&["rev-list", "--count", "main..HEAD"]).trim(), "2");
    }

    #[test]
    fn rebase_skip() {
        let c = conflicting();
        c.git(&["switch", "-q", "feature"]);
        assert!(matches!(
            rebase(&c.repo, "main").unwrap(),
            OpOutcome::Conflicts(_)
        ));
        assert_eq!(skip_op(&c.repo).unwrap(), OpOutcome::Completed);
        assert_eq!(c.git(&["rev-parse", "HEAD"]), c.git(&["rev-parse", "main"]));
    }

    #[test]
    fn cherry_pick_and_revert_states() {
        let t = conflicting();
        let feat = t.git(&["rev-parse", "feature"]).trim().to_string();
        let out = crate::branch::cherry_pick(&t.repo, &[Oid(feat.clone())]).unwrap();
        assert!(matches!(out, OpOutcome::Conflicts(_)));
        assert_eq!(
            operation_state(&t.repo).unwrap(),
            Some(OpState::CherryPick {
                head: Some(Oid(feat))
            })
        );
        abort_op(&t.repo).unwrap();
        assert_eq!(operation_state(&t.repo).unwrap(), None);
        assert_eq!(t.read("f.txt"), "a\nMAIN\nc\n");
    }

    #[test]
    fn bisect_state_and_abort() {
        let t = TestRepo::new();
        t.commit("one", &[("f", "1")]);
        t.commit("two", &[("f", "2")]);
        t.commit("three", &[("f", "3")]);
        t.git(&["bisect", "start", "HEAD", "HEAD~2"]);
        assert_eq!(operation_state(&t.repo).unwrap(), Some(OpState::Bisect));
        assert!(continue_op(&t.repo).is_err());
        abort_op(&t.repo).unwrap();
        assert_eq!(operation_state(&t.repo).unwrap(), None);
    }

    #[test]
    fn no_operation_errors() {
        let t = TestRepo::new();
        t.commit("one", &[("f", "1")]);
        assert_eq!(operation_state(&t.repo).unwrap(), None);
        assert!(continue_op(&t.repo).is_err());
        assert!(skip_op(&t.repo).is_err());
        assert!(abort_op(&t.repo).is_err());
    }

    #[test]
    fn operation_state_in_linked_worktree() {
        let t = conflicting();
        let wt = t.dir.path().join("wt two");
        t.git(&["worktree", "add", "-q", wt.to_str().unwrap(), "feature"]);
        let r = Repo::open(&wt).unwrap();
        assert!(r.is_linked_worktree());
        let out = rebase(&r, "main").unwrap();
        assert!(matches!(out, OpOutcome::Conflicts(_)));
        assert!(matches!(
            operation_state(&r).unwrap(),
            Some(OpState::Rebase(_))
        ));
        // The main worktree is unaffected.
        assert_eq!(operation_state(&t.repo).unwrap(), None);
        abort_op(&r).unwrap();
        assert_eq!(operation_state(&r).unwrap(), None);
    }

    #[test]
    fn drag_actions_cover_cases() {
        let t = diverged();
        // On main: drop feature onto main → merge into main.
        let a = drag_actions(&t.repo, "feature", "main").unwrap();
        assert_eq!(
            a,
            vec![DragAction::Merge {
                source: "feature".into(),
                target: "main".into()
            }]
        );
        // Drop main onto feature while on main → rebase main onto feature.
        let a = drag_actions(&t.repo, "main", "feature").unwrap();
        assert_eq!(
            a,
            vec![DragAction::Rebase {
                source: "main".into(),
                onto: "feature".into()
            }]
        );
        // Same ref → nothing; unknown ref → nothing.
        assert!(drag_actions(&t.repo, "main", "main").unwrap().is_empty());
        assert!(drag_actions(&t.repo, "nope", "main").unwrap().is_empty());

        // Fast-forward a branch that is not checked out.
        t.git(&["branch", "old", "main~1"]);
        let a = drag_actions(&t.repo, "refs/heads/main", "old").unwrap();
        assert_eq!(
            a,
            vec![DragAction::FastForward {
                branch: "old".into(),
                to: "main".into(),
                checked_out: false
            }]
        );

        // Fast-forward the checked-out branch (plus merge, which would ff).
        t.git(&["switch", "-q", "old"]);
        let a = drag_actions(&t.repo, "main", "old").unwrap();
        assert_eq!(
            a,
            vec![
                DragAction::FastForward {
                    branch: "old".into(),
                    to: "main".into(),
                    checked_out: true
                },
                DragAction::Merge {
                    source: "main".into(),
                    target: "old".into()
                },
            ]
        );
        t.git(&["switch", "-q", "main"]);

        // Push to a remote-tracking branch.
        t.add_bare_origin();
        t.git(&["push", "-q", "origin", "main", "feature"]);
        t.commit("more", &[("m.txt", "m\n")]);
        let a = drag_actions(&t.repo, "main", "origin/main").unwrap();
        assert_eq!(
            a,
            vec![DragAction::Push {
                source: "main".into(),
                remote: "origin".into(),
                remote_branch: "main".into(),
                force: false
            }]
        );
        let a = drag_actions(&t.repo, "feature", "origin/main").unwrap();
        assert!(a.contains(&DragAction::Push {
            source: "feature".into(),
            remote: "origin".into(),
            remote_branch: "main".into(),
            force: true
        }));
        // Remote branch onto current: merge it.
        let a = drag_actions(&t.repo, "origin/feature", "main").unwrap();
        assert_eq!(
            a,
            vec![DragAction::Merge {
                source: "origin/feature".into(),
                target: "main".into()
            }]
        );
    }

    #[test]
    fn drag_actions_skip_branch_checked_out_elsewhere() {
        let t = TestRepo::new();
        t.commit("one", &[("f", "1")]);
        t.git(&["branch", "other"]);
        t.commit("two", &[("f", "2")]);
        let wt = t.dir.path().join("wt");
        t.git(&["worktree", "add", "-q", wt.to_str().unwrap(), "other"]);
        assert!(drag_actions(&t.repo, "main", "other").unwrap().is_empty());
    }

    #[test]
    fn split_remote_with_slashes() {
        let t = TestRepo::new();
        t.commit("one", &[("f", "1")]);
        t.git(&["remote", "add", "up", "/nonexistent"]);
        // Git 2.56 refuses `remote add` for a name nested under another
        // remote, but older repositories can still have one.
        t.git(&["config", "remote.up/stream.url", "/nonexistent"]);
        assert_eq!(
            split_remote_branch(&t.repo, "up/stream/feat/x").unwrap(),
            Some(("up/stream".into(), "feat/x".into()))
        );
        assert_eq!(
            split_remote_branch(&t.repo, "refs/remotes/up/a").unwrap(),
            Some(("up".into(), "a".into()))
        );
        assert_eq!(split_remote_branch(&t.repo, "nope/a").unwrap(), None);
    }
}
