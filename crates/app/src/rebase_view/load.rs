//! Background work of the rebase editor: reading the range (with full
//! messages, authors and "pushed" flags), finding a default base, and
//! running the rebase with an optional stash around it. No UI here.

use std::collections::{HashMap, HashSet};

use git_core::ops::OpOutcome;
use git_core::rebase::{self, TodoItem};
use git_core::{Error, Oid, Repo, Result};

use super::plan::PlanCommit;

/// Everything the editor needs, read in one go.
#[derive(Debug, Clone)]
pub struct LoadedRange {
    pub base: Oid,
    pub base_subject: String,
    /// Oldest first.
    pub commits: Vec<PlanCommit>,
    /// Remote-tracking branches that contain pushed commits of the range
    /// (`origin/main`), at most a few.
    pub pushed_to: Vec<String>,
    /// Tracked files have uncommitted changes (git refuses to rebase).
    pub dirty: bool,
    /// Checked-out branch, `None` when detached.
    pub branch: Option<String>,
}

fn other(msg: impl Into<String>) -> Error {
    Error::Other(msg.into())
}

/// `base` is an ancestor of HEAD.
fn is_ancestor(repo: &Repo, base: &Oid) -> Result<bool> {
    let out = repo
        .read()
        .args(["merge-base", "--is-ancestor", base.as_str(), "HEAD"])
        .output()?;
    Ok(out.success())
}

/// Reads the range `base..HEAD`.
pub fn load_range(repo: &Repo, base: &Oid) -> Result<LoadedRange> {
    if repo.rev_parse("HEAD")?.is_none() {
        return Err(other("The current branch has no commits yet."));
    }
    if !is_ancestor(repo, base)? {
        return Err(other(format!(
            "{} is not an ancestor of HEAD, so there is nothing to rebase from it.",
            base.short()
        )));
    }
    let todo = rebase::plan(repo, base.as_str())?;
    let range = format!("{base}..HEAD");

    // Full messages and authors.
    let raw = repo
        .read()
        .args(["log", "-z", "--format=%H%x1f%aN%x1f%at%x1f%B"])
        .arg(&range)
        .arg("--")
        .run()?;
    let mut details: HashMap<String, (String, i64, String)> = HashMap::new();
    for rec in git_core::cli::split_nul(&raw) {
        let mut parts = rec.splitn(4, '\x1f');
        let (Some(oid), Some(author), Some(time), Some(msg)) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        details.insert(
            oid.trim().to_string(),
            (
                author.to_string(),
                time.trim().parse().unwrap_or(0),
                msg.trim_end().to_string(),
            ),
        );
    }

    // Commits not on any remote-tracking branch; the rest were pushed.
    let unpushed: HashSet<String> = repo
        .read()
        .args(["rev-list", &range, "--not", "--remotes"])
        .run()?
        .lines()
        .map(|l| l.trim().to_string())
        .collect();

    let commits: Vec<PlanCommit> = todo
        .into_iter()
        .map(|item: TodoItem| {
            let (author, time, message) = details
                .remove(item.oid.as_str())
                .unwrap_or_else(|| (String::new(), 0, item.subject.clone()));
            PlanCommit {
                pushed: !unpushed.contains(item.oid.as_str()),
                oid: item.oid,
                subject: item.subject,
                message,
                author,
                time,
            }
        })
        .collect();

    let pushed_to = match commits.iter().find(|c| c.pushed) {
        Some(c) => remote_branches_containing(repo, &c.oid)?,
        None => Vec::new(),
    };
    let dirty = !repo
        .read()
        .args(["status", "--porcelain", "--untracked-files=no"])
        .run()?
        .trim()
        .is_empty();
    let base_subject = repo
        .read()
        .args(["log", "-1", "--format=%s", base.as_str(), "--"])
        .run()?
        .trim()
        .to_string();
    Ok(LoadedRange {
        base: base.clone(),
        base_subject,
        commits,
        pushed_to,
        dirty,
        branch: repo.head_branch()?,
    })
}

/// Up to three remote-tracking branches containing `oid` (`origin/HEAD` skipped).
fn remote_branches_containing(repo: &Repo, oid: &Oid) -> Result<Vec<String>> {
    let out = repo
        .read()
        .args(["for-each-ref", "--format=%(refname)"])
        .arg(format!("--contains={oid}"))
        .arg("refs/remotes")
        .run()?;
    // Full names: the short name of `refs/remotes/origin/HEAD` is just
    // `origin`, which git 2.48+ creates on every fetch.
    Ok(out
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.ends_with("/HEAD"))
        .filter_map(|l| l.strip_prefix("refs/remotes/"))
        .take(3)
        .map(str::to_string)
        .collect())
}

fn merge_base(repo: &Repo, a: &str, b: &str) -> Result<Option<Oid>> {
    let out = repo.read().args(["merge-base", a, b]).output()?;
    Ok(out
        .success()
        .then(|| Oid::from(out.stdout_str().trim()))
        .filter(|o| !o.as_str().is_empty()))
}

/// Default branch candidates, most specific first.
pub fn default_branch_candidates(origin_head: Option<&str>) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(h) = origin_head.map(str::trim).filter(|h| !h.is_empty()) {
        out.push(h.to_string());
    }
    for c in ["main", "master", "trunk", "origin/main", "origin/master"] {
        if !out.iter().any(|o| o == c) {
            out.push(c.to_string());
        }
    }
    out
}

/// The base the palette command uses: the merge-base with the upstream of
/// the current branch when HEAD is ahead of it, else the merge-base with the
/// default branch. Returns the base and a description ("upstream origin/x").
pub fn default_base(repo: &Repo) -> Result<(Oid, String)> {
    let head = repo
        .rev_parse("HEAD")?
        .ok_or_else(|| other("The current branch has no commits yet."))?;
    let upstream = repo
        .read()
        .args([
            "rev-parse",
            "--abbrev-ref",
            "--symbolic-full-name",
            "--verify",
            "--quiet",
            "@{upstream}",
        ])
        .output()?;
    if upstream.success() {
        let name = upstream.stdout_str().trim().to_string();
        if let Some(mb) = merge_base(repo, "HEAD", &name)?
            && mb != head
        {
            return Ok((mb, format!("upstream {name}")));
        }
    }
    let origin_head = repo
        .read()
        .args([
            "symbolic-ref",
            "--quiet",
            "--short",
            "refs/remotes/origin/HEAD",
        ])
        .output()?;
    let origin_head = origin_head
        .success()
        .then(|| origin_head.stdout_str().trim().to_string());
    let current = repo.head_branch()?;
    for cand in default_branch_candidates(origin_head.as_deref()) {
        if current.as_deref() == Some(cand.as_str()) || repo.rev_parse(&cand)?.is_none() {
            continue;
        }
        if let Some(mb) = merge_base(repo, "HEAD", &cand)?
            && mb != head
        {
            return Ok((mb, cand));
        }
    }
    Err(other(
        "No base found: the branch has no commits beyond its upstream or the default branch. \
         Use “Interactive Rebase from Here…” on a commit in the graph.",
    ))
}

/// What happened to local changes stashed before the rebase.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StashNote {
    /// Nothing was stashed.
    #[default]
    None,
    /// Stashed and re-applied.
    Restored,
    /// Stashed and left in `stash@{0}` because the rebase stopped.
    Kept,
    /// Re-applying the stash conflicted; the stash is kept.
    PopConflicts,
}

impl StashNote {
    pub fn text(self) -> Option<&'static str> {
        match self {
            StashNote::None => None,
            StashNote::Restored => Some("Your local changes were stashed and re-applied."),
            StashNote::Kept => Some(
                "Your local changes are saved in the top stash; pop it once the rebase is finished.",
            ),
            StashNote::PopConflicts => Some(
                "Re-applying your stashed changes conflicted; the stash was kept. Resolve the conflicts, then drop it.",
            ),
        }
    }
}

/// Runs the rebase. With `stash_first`, local changes are stashed before
/// and popped after a completed rebase (kept in the stash when it stops).
pub fn execute(
    repo: &Repo,
    base: &Oid,
    items: &[TodoItem],
    messages: &HashMap<Oid, String>,
    stash_first: bool,
) -> Result<(OpOutcome, StashNote)> {
    let stashed = if stash_first {
        git_core::stash::save(
            repo,
            Some("fuji: before interactive rebase"),
            false,
            false,
            &[],
        )?
        .is_some()
    } else {
        false
    };
    let outcome = match rebase::run(repo, base.as_str(), items, messages) {
        Ok(o) => o,
        Err(e) => {
            if stashed {
                let _ = git_core::stash::pop(repo, 0);
            }
            return Err(e);
        }
    };
    if !stashed {
        return Ok((outcome, StashNote::None));
    }
    match outcome {
        OpOutcome::Completed => match git_core::stash::pop(repo, 0)? {
            OpOutcome::Completed => Ok((OpOutcome::Completed, StashNote::Restored)),
            OpOutcome::Conflicts(paths) => {
                Ok((OpOutcome::Conflicts(paths), StashNote::PopConflicts))
            }
            other => Ok((other, StashNote::Kept)),
        },
        other => Ok((other, StashNote::Kept)),
    }
}

#[cfg(test)]
mod tests {
    use super::super::plan::RebasePlan;
    use super::*;
    use crate::testutil::TestRepo;
    use git_core::rebase::TodoAction;

    /// base + c1..c4, each adding its own file.
    fn linear() -> (TestRepo, Oid) {
        let t = TestRepo::new();
        let base = t.commit("base", &[("base.txt", "base\n")]);
        for i in 1..=4 {
            t.commit(
                &format!("c{i}\n\nbody {i}"),
                &[(&format!("f{i}.txt"), &format!("{i}\n"))],
            );
        }
        (t, Oid::from(base.as_str()))
    }

    fn log(t: &TestRepo) -> Vec<String> {
        t.git(&["log", "--reverse", "--format=%s"])
            .lines()
            .map(str::to_string)
            .collect()
    }

    #[test]
    fn loads_range_with_messages_and_flags() {
        let (t, base) = linear();
        let r = load_range(&t.repo, &base).unwrap();
        assert_eq!(r.commits.len(), 4);
        assert_eq!(r.commits[0].subject, "c1");
        assert_eq!(r.commits[0].message, "c1\n\nbody 1");
        assert_eq!(r.commits[0].author, "Tester");
        assert!(r.commits[0].time > 0);
        assert!(r.commits.iter().all(|c| !c.pushed));
        assert!(r.pushed_to.is_empty());
        assert!(!r.dirty);
        assert_eq!(r.base_subject, "base");
        assert_eq!(r.branch.as_deref(), Some("main"));

        // Push the first two commits: they are flagged.
        t.add_bare_origin();
        t.git(&["push", "-q", "origin", "HEAD~2:refs/heads/main"]);
        t.git(&["fetch", "-q", "origin"]);
        t.write("f1.txt", "dirty\n");
        let r = load_range(&t.repo, &base).unwrap();
        let pushed: Vec<bool> = r.commits.iter().map(|c| c.pushed).collect();
        assert_eq!(pushed, [true, true, false, false]);
        assert_eq!(r.pushed_to, ["origin/main"]);
        assert!(r.dirty);

        // A base that is not an ancestor is refused.
        t.git(&["checkout", "-q", "-f", "main"]);
        t.git(&["switch", "-q", "-c", "side", base.as_str()]);
        let side = Oid::from(t.commit("side", &[("s", "s\n")]).as_str());
        t.git(&["switch", "-q", "main"]);
        assert!(load_range(&t.repo, &side).is_err());
    }

    #[test]
    fn default_base_prefers_upstream_then_default_branch() {
        let (t, base) = linear();
        // On main with no upstream: nothing to find.
        assert!(default_base(&t.repo).is_err());
        // A feature branch off main: merge-base with main.
        t.git(&["switch", "-q", "-c", "feature"]);
        t.commit("f1", &[("x", "1\n")]);
        let main_tip = t.git(&["rev-parse", "main"]).trim().to_string();
        let (b, why) = default_base(&t.repo).unwrap();
        assert_eq!((b.as_str(), why.as_str()), (main_tip.as_str(), "main"));
        // With an upstream at c2 of main, the upstream wins.
        t.add_bare_origin();
        t.git(&["push", "-q", "origin", "HEAD~3:refs/heads/feature"]);
        t.git(&["fetch", "-q", "origin"]);
        t.git(&["branch", "-q", "--set-upstream-to=origin/feature"]);
        let up = t.git(&["rev-parse", "HEAD~3"]).trim().to_string();
        let (b, why) = default_base(&t.repo).unwrap();
        assert_eq!(b.as_str(), up);
        assert_eq!(why, "upstream origin/feature");
        let _ = base;
        assert_eq!(
            default_branch_candidates(Some("origin/develop"))[..2],
            ["origin/develop".to_string(), "main".to_string()]
        );
    }

    /// Drives the plan model like the UI does, then runs the rebase.
    #[test]
    fn end_to_end_reorder_squash_reword() {
        let (t, base) = linear();
        let range = load_range(&t.repo, &base).unwrap();
        let mut plan = RebasePlan::new(range.commits);
        // Move c4 to the top (oldest first): c4 c1 c2 c3.
        let at = plan.move_by(3, -3);
        assert_eq!(at, 0);
        // Reword c4.
        plan.set_action(0, TodoAction::Reword);
        plan.set_reword_message(0, "Four, reworded\n\nwith a body");
        // Squash c2 into c1 with an edited combined message, fixup c3 too.
        plan.set_action(2, TodoAction::Squash);
        plan.set_action(3, TodoAction::Fixup);
        let g = plan.group_of(2).unwrap();
        assert_eq!(g.head, 1);
        let prefill = plan.default_combined_message(&g);
        assert_eq!(prefill, "c1\n\nbody 1\n\nc2\n\nbody 2");
        plan.set_squash_message(g.head, Some(format!("One+Two\n\n{prefill}")));
        assert!(plan.can_start());

        // Dirty tracked file: stash around the rebase.
        t.write("base.txt", "local edit\n");
        let (items, messages) = plan.to_todo();
        let (outcome, note) = execute(&t.repo, &base, &items, &messages, true).unwrap();
        assert_eq!(outcome, OpOutcome::Completed);
        assert_eq!(note, StashNote::Restored);
        assert_eq!(log(&t), ["base", "Four, reworded", "One+Two"]);
        assert_eq!(
            t.git(&["log", "-1", "--format=%B"]).trim_end(),
            "One+Two\n\nc1\n\nbody 1\n\nc2\n\nbody 2"
        );
        assert_eq!(
            t.git(&["show", "--name-only", "--format=", "HEAD"]),
            "f1.txt\nf2.txt\nf3.txt\n"
        );
        assert_eq!(t.read("base.txt"), "local edit\n");
        assert!(t.git(&["stash", "list"]).trim().is_empty());
    }

    #[test]
    fn edit_stop_keeps_the_stash() {
        let (t, base) = linear();
        let range = load_range(&t.repo, &base).unwrap();
        let mut plan = RebasePlan::new(range.commits);
        plan.set_action(1, TodoAction::Edit);
        t.write("base.txt", "local edit\n");
        let (items, messages) = plan.to_todo();
        let (outcome, note) = execute(&t.repo, &base, &items, &messages, true).unwrap();
        assert!(matches!(outcome, OpOutcome::Stopped { .. }), "{outcome:?}");
        assert_eq!(note, StashNote::Kept);
        assert_eq!(t.git(&["stash", "list"]).lines().count(), 1);
        git_core::ops::abort_op(&t.repo).unwrap();

        // A refused plan restores the stash.
        let mut plan = RebasePlan::new(load_range(&t.repo, &base).unwrap().commits);
        plan.set_action(0, TodoAction::Reword);
        let (mut items, _) = plan.to_todo();
        items[0].action = TodoAction::Reword; // no message given → refused
        git_core::stash::pop(&t.repo, 0).unwrap();
        assert!(execute(&t.repo, &base, &items, &HashMap::new(), true).is_err());
        assert_eq!(t.read("base.txt"), "local edit\n");
        assert!(t.git(&["stash", "list"]).trim().is_empty());
    }
}
