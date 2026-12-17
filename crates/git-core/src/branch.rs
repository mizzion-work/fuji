//! Branch, checkout, reset, cherry-pick / revert and tag writes.

use crate::error::{Error, Result};
use crate::ops::{
    OpOutcome, checked_out_branches, finish, is_ancestor, no_editor, run_checked,
    split_remote_branch,
};
use crate::repo::Repo;
use crate::types::Oid;

/// How far [`reset`] goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResetMode {
    /// Move the branch only; index and worktree untouched.
    Soft,
    /// Move the branch and reset the index; worktree untouched.
    Mixed,
    /// Move the branch and discard all changes to tracked files.
    Hard,
}

/// Validates a branch name with `git check-ref-format --branch`.
pub fn validate_branch_name(repo: &Repo, name: &str) -> Result<()> {
    let invalid = || Error::Other(format!("invalid branch name: {name:?}"));
    if name.is_empty() || name.starts_with('-') || name == "HEAD" || name.contains("@{") {
        return Err(invalid());
    }
    let out = repo
        .read()
        .args(["check-ref-format", "--branch", name])
        .output()?;
    if !out.success() || out.stdout_str().trim() != name {
        return Err(invalid());
    }
    Ok(())
}

fn validate_tag_name(repo: &Repo, name: &str) -> Result<()> {
    let invalid = || Error::Other(format!("invalid tag name: {name:?}"));
    if name.is_empty() || name.starts_with('-') {
        return Err(invalid());
    }
    let out = repo
        .read()
        .args(["check-ref-format"])
        .arg(format!("refs/tags/{name}"))
        .output()?;
    if !out.success() {
        return Err(invalid());
    }
    Ok(())
}

fn branch_exists(repo: &Repo, name: &str) -> Result<bool> {
    Ok(repo
        .read()
        .args(["show-ref", "--verify", "--quiet"])
        .arg(format!("refs/heads/{name}"))
        .output()?
        .success())
}

/// Creates branch `name` at `start` (HEAD when `None`), optionally checking
/// it out. On an unborn branch with `checkout`, renames the unborn branch.
pub fn create(repo: &Repo, name: &str, start: Option<&str>, checkout: bool) -> Result<()> {
    validate_branch_name(repo, name)?;
    if branch_exists(repo, name)? {
        return Err(Error::Other(format!("branch {name} already exists")));
    }
    let g = if checkout {
        repo.git().args(["switch", "--quiet", "-c", name])
    } else {
        repo.git().args(["branch", name])
    };
    let g = match start {
        Some(s) => g.arg(s),
        None => g,
    };
    run_checked(g, "create branch")?;
    Ok(())
}

/// Deletes local branch `name`; without `force`, refuses unmerged branches.
pub fn delete(repo: &Repo, name: &str, force: bool) -> Result<()> {
    if !branch_exists(repo, name)? {
        return Err(Error::Other(format!("no branch named {name}")));
    }
    run_checked(
        repo.git()
            .args(["branch", if force { "-D" } else { "-d" }, name]),
        "branch delete",
    )?;
    Ok(())
}

/// Renames local branch `old` to `new` (works for the checked-out branch).
pub fn rename(repo: &Repo, old: &str, new: &str) -> Result<()> {
    validate_branch_name(repo, new)?;
    if branch_exists(repo, new)? {
        return Err(Error::Other(format!("branch {new} already exists")));
    }
    run_checked(repo.git().args(["branch", "-m", old, new]), "branch rename")?;
    Ok(())
}

/// Switches to local branch `name`.
pub fn checkout_branch(repo: &Repo, name: &str) -> Result<()> {
    if !branch_exists(repo, name)? {
        return Err(Error::Other(format!("no branch named {name}")));
    }
    run_checked(
        repo.git().args(["switch", "--quiet", "--no-guess", name]),
        "switch",
    )?;
    Ok(())
}

/// Detaches HEAD at `rev`.
pub fn checkout_detached(repo: &Repo, rev: &str) -> Result<()> {
    let oid = repo
        .rev_parse(rev)?
        .ok_or_else(|| Error::Other(format!("unknown revision {rev}")))?;
    run_checked(
        repo.git()
            .args(["switch", "--quiet", "--detach", oid.as_str()]),
        "switch --detach",
    )?;
    Ok(())
}

/// Checks out remote branch `remote/branch` (or `refs/remotes/...`): switches
/// to the local branch of the same name if it exists, otherwise creates it
/// tracking the remote branch. Returns the local branch name.
pub fn checkout_remote_branch(repo: &Repo, remote_branch: &str) -> Result<String> {
    let (remote, branch) = split_remote_branch(repo, remote_branch)?
        .ok_or_else(|| Error::Other(format!("{remote_branch} is not a remote branch")))?;
    let full = format!("refs/remotes/{remote}/{branch}");
    if repo.rev_parse(&full)?.is_none() {
        return Err(Error::Other(format!(
            "remote branch {remote}/{branch} not found"
        )));
    }
    if branch_exists(repo, &branch)? {
        checkout_branch(repo, &branch)?;
    } else {
        validate_branch_name(repo, &branch)?;
        run_checked(
            repo.git()
                .args(["switch", "--quiet", "--track", "-c", &branch, &full]),
            "switch --track",
        )?;
    }
    Ok(branch)
}

/// Sets the upstream of local `branch` to `upstream` (e.g. `origin/main`).
pub fn set_upstream(repo: &Repo, branch: &str, upstream: &str) -> Result<()> {
    run_checked(
        repo.git()
            .arg("branch")
            .arg(format!("--set-upstream-to={upstream}"))
            .arg(branch),
        "set upstream",
    )?;
    Ok(())
}

/// Removes the upstream of local `branch`.
pub fn unset_upstream(repo: &Repo, branch: &str) -> Result<()> {
    run_checked(
        repo.git().args(["branch", "--unset-upstream", branch]),
        "unset upstream",
    )?;
    Ok(())
}

/// Fast-forwards local `branch`, which must not be checked out in any
/// worktree, to `to`. Verifies ancestry and updates the ref atomically
/// against its old value. Returns the new tip.
pub fn fast_forward_branch(repo: &Repo, branch: &str, to: &str) -> Result<Oid> {
    let full = format!("refs/heads/{branch}");
    let old = repo
        .rev_parse(&full)?
        .ok_or_else(|| Error::Other(format!("no branch named {branch}")))?;
    let new = repo
        .rev_parse(to)?
        .ok_or_else(|| Error::Other(format!("unknown revision {to}")))?;
    if checked_out_branches(repo)?.iter().any(|b| b == branch) {
        return Err(Error::Other(format!(
            "{branch} is checked out; merge with --ff-only instead"
        )));
    }
    if old == new {
        return Ok(new);
    }
    if !is_ancestor(repo, old.as_str(), new.as_str())? {
        return Err(Error::Other(format!(
            "{branch} cannot be fast-forwarded to {to}"
        )));
    }
    run_checked(
        repo.git()
            .args(["update-ref", "-m"])
            .arg(format!("fast-forward to {to}"))
            .args([&full, new.as_str(), old.as_str()]),
        "update-ref",
    )?;
    Ok(new)
}

/// Resets the current branch (or detached HEAD) to `rev`.
pub fn reset(repo: &Repo, rev: &str, mode: ResetMode) -> Result<()> {
    let oid = repo
        .rev_parse(rev)?
        .ok_or_else(|| Error::Other(format!("unknown revision {rev}")))?;
    let flag = match mode {
        ResetMode::Soft => "--soft",
        ResetMode::Mixed => "--mixed",
        ResetMode::Hard => "--hard",
    };
    run_checked(
        repo.git().args(["reset", "--quiet", flag, oid.as_str()]),
        "reset",
    )?;
    Ok(())
}

fn any_merge(repo: &Repo, oids: &[Oid]) -> Result<bool> {
    for o in oids {
        let p = repo
            .read()
            .args(["rev-list", "--parents", "-n", "1", o.as_str()])
            .run()?;
        if p.split_whitespace().count() > 2 {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Cherry-picks `oids` onto HEAD in the given order. Merge commits are
/// picked relative to their first parent.
pub fn cherry_pick(repo: &Repo, oids: &[Oid]) -> Result<OpOutcome> {
    sequence(repo, "cherry-pick", oids)
}

/// Reverts `oids` in the given order, one commit each.
pub fn revert(repo: &Repo, oids: &[Oid]) -> Result<OpOutcome> {
    sequence(repo, "revert", oids)
}

fn sequence(repo: &Repo, cmd: &str, oids: &[Oid]) -> Result<OpOutcome> {
    if oids.is_empty() {
        return Ok(OpOutcome::Completed);
    }
    let mut g = no_editor(repo.git()).args([cmd, "--no-edit"]);
    if any_merge(repo, oids)? {
        g = g.args(["-m", "1"]);
    }
    let out = g.args(oids.iter().map(|o| o.as_str())).output()?;
    finish(repo, cmd, &out)
}

/// Creates tag `name` at `rev`; annotated when `message` is given.
pub fn create_tag(repo: &Repo, name: &str, rev: &str, message: Option<&str>) -> Result<()> {
    validate_tag_name(repo, name)?;
    let oid = repo
        .rev_parse(rev)?
        .ok_or_else(|| Error::Other(format!("unknown revision {rev}")))?;
    let g = match message {
        Some(m) => repo
            .git()
            .args([
                "tag",
                "-a",
                "--cleanup=whitespace",
                "-F",
                "-",
                name,
                oid.as_str(),
            ])
            .stdin(format!("{}\n", m.trim_end())),
        None => repo.git().args(["tag", name, oid.as_str()]),
    };
    run_checked(no_editor(g), "tag")?;
    Ok(())
}

/// Deletes tag `name` locally.
pub fn delete_tag(repo: &Repo, name: &str) -> Result<()> {
    run_checked(repo.git().args(["tag", "-d", name]), "tag -d")?;
    Ok(())
}

/// Branches whose history contains `rev` (`--contains`): local branches
/// first (`main`), then remote branches (`origin/main`), each sorted by
/// name. Remote `HEAD` symrefs are skipped.
pub fn branches_containing(repo: &Repo, rev: &str) -> Result<Vec<String>> {
    let oid = repo
        .rev_parse(rev)?
        .ok_or_else(|| Error::Other(format!("unknown revision {rev}")))?;
    let out = repo
        .read()
        .args(["for-each-ref", "--format=%(refname)%00%(symref)%00"])
        .arg(format!("--contains={}", oid.as_str()))
        .args(["refs/heads", "refs/remotes"])
        .run_bytes()?;
    let fields: Vec<String> = out
        .split(|&b| b == 0)
        .map(|f| {
            String::from_utf8_lossy(f)
                .trim_start_matches('\n')
                .to_string()
        })
        .collect();
    let mut names = Vec::new();
    for rec in fields.chunks(2) {
        let [refname, symref] = rec else { break };
        if !symref.is_empty() {
            continue;
        }
        if let Some(n) = refname
            .strip_prefix("refs/heads/")
            .or_else(|| refname.strip_prefix("refs/remotes/"))
        {
            names.push(n.to_string());
        }
    }
    Ok(names)
}

/// Replaces `paths` in the index and the worktree with their version at
/// `rev` (`git checkout <rev> -- <paths>`); the change is left staged.
/// Directories restore every file under them. Fails, changing nothing, when
/// a path does not exist at `rev`. Paths are passed on stdin, so any number
/// of them works.
pub fn checkout_file_version(repo: &Repo, rev: &str, paths: &[String]) -> Result<()> {
    if paths.is_empty() {
        return Ok(());
    }
    let oid = repo
        .rev_parse(rev)?
        .ok_or_else(|| Error::Other(format!("unknown revision {rev}")))?;
    run_checked(
        repo.git()
            .env("GIT_LITERAL_PATHSPECS", "1")
            .args(["checkout", "--quiet", oid.as_str()])
            .args(["--pathspec-from-file=-", "--pathspec-file-nul"])
            .stdin(crate::cli::nul_join(paths)),
        "checkout file version",
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TestRepo;

    fn head_branch(t: &TestRepo) -> Option<String> {
        t.repo.head_branch().unwrap()
    }

    #[test]
    fn create_checkout_rename_delete() {
        let t = TestRepo::new();
        let first = t.commit("one", &[("a", "1\n")]);
        t.commit("two", &[("a", "2\n")]);
        create(&t.repo, "feature/x", Some("HEAD~1"), false).unwrap();
        assert_eq!(t.git(&["rev-parse", "feature/x"]).trim(), first);
        assert_eq!(head_branch(&t).as_deref(), Some("main"));
        assert!(create(&t.repo, "feature/x", None, false).is_err(), "exists");

        create(&t.repo, "ünï-branch", None, true).unwrap();
        assert_eq!(head_branch(&t).as_deref(), Some("ünï-branch"));

        checkout_branch(&t.repo, "feature/x").unwrap();
        assert_eq!(t.read("a"), "1\n");
        assert!(checkout_branch(&t.repo, "nope").is_err());

        rename(&t.repo, "feature/x", "feature/y").unwrap();
        assert_eq!(head_branch(&t).as_deref(), Some("feature/y"));
        assert!(rename(&t.repo, "feature/y", "bad name").is_err());
        assert!(rename(&t.repo, "feature/y", "main").is_err());

        checkout_branch(&t.repo, "main").unwrap();
        // ünï-branch is merged (same as main): plain delete works.
        delete(&t.repo, "ünï-branch", false).unwrap();
        // feature/y is behind main: merged, delete works too; make an unmerged one.
        create(&t.repo, "wip", None, true).unwrap();
        t.commit("wip", &[("w", "w\n")]);
        checkout_branch(&t.repo, "main").unwrap();
        assert!(delete(&t.repo, "wip", false).is_err());
        delete(&t.repo, "wip", true).unwrap();
        assert!(delete(&t.repo, "wip", true).is_err());
    }

    #[test]
    fn invalid_names_rejected() {
        let t = TestRepo::new();
        t.commit("one", &[("a", "1\n")]);
        for bad in [
            "", "-x", "a b", "a..b", "a~1", "x^", "a:b", "HEAD", "@{-1}", "end.lock", "/x", "x/",
            "a\\b", "x?",
        ] {
            assert!(
                validate_branch_name(&t.repo, bad).is_err(),
                "{bad:?} should be invalid"
            );
            assert!(create(&t.repo, bad, None, false).is_err());
        }
        for good in ["a", "feature/x-1", "v1.2", "ünï"] {
            validate_branch_name(&t.repo, good).unwrap();
        }
    }

    #[test]
    fn unborn_branch_create_with_checkout() {
        let t = TestRepo::new();
        create(&t.repo, "fresh", None, true).unwrap();
        assert_eq!(head_branch(&t).as_deref(), Some("fresh"));
        assert!(
            create(&t.repo, "x", None, false).is_err(),
            "no commit to point at"
        );
    }

    #[test]
    fn detached_and_remote_checkout_and_upstream() {
        let t = TestRepo::new();
        t.add_bare_origin();
        let one = t.commit("one", &[("a", "1\n")]);
        t.git(&["switch", "-q", "-c", "feature/remote"]);
        t.commit("f", &[("f", "f\n")]);
        t.git(&["push", "-q", "origin", "main", "feature/remote"]);
        t.git(&["switch", "-q", "main"]);
        t.git(&["branch", "-D", "feature/remote"]);

        checkout_detached(&t.repo, &one).unwrap();
        assert_eq!(head_branch(&t), None);
        assert_eq!(t.git(&["rev-parse", "HEAD"]).trim(), one);
        assert!(checkout_detached(&t.repo, "nope").is_err());

        let name = checkout_remote_branch(&t.repo, "origin/feature/remote").unwrap();
        assert_eq!(name, "feature/remote");
        assert_eq!(head_branch(&t).as_deref(), Some("feature/remote"));
        assert_eq!(
            t.git(&["rev-parse", "--abbrev-ref", "@{upstream}"]).trim(),
            "origin/feature/remote"
        );
        checkout_branch(&t.repo, "main").unwrap();
        // Existing local branch: just switch.
        assert_eq!(
            checkout_remote_branch(&t.repo, "refs/remotes/origin/feature/remote").unwrap(),
            "feature/remote"
        );
        assert_eq!(head_branch(&t).as_deref(), Some("feature/remote"));
        assert!(checkout_remote_branch(&t.repo, "origin/missing").is_err());
        assert!(checkout_remote_branch(&t.repo, "nowhere/x").is_err());

        unset_upstream(&t.repo, "feature/remote").unwrap();
        assert!(
            t.repo
                .config_get("branch.feature/remote.merge")
                .unwrap()
                .is_none()
        );
        set_upstream(&t.repo, "feature/remote", "origin/main").unwrap();
        assert_eq!(
            t.repo
                .config_get("branch.feature/remote.merge")
                .unwrap()
                .as_deref(),
            Some("refs/heads/main")
        );
        assert!(set_upstream(&t.repo, "feature/remote", "origin/missing").is_err());
    }

    #[test]
    fn fast_forward_non_checked_out_branch() {
        let t = TestRepo::new();
        t.commit("one", &[("a", "1\n")]);
        t.git(&["branch", "behind"]);
        let tip = t.commit("two", &[("a", "2\n")]);
        let new = fast_forward_branch(&t.repo, "behind", "main").unwrap();
        assert_eq!(new.as_str(), tip);
        assert_eq!(t.git(&["rev-parse", "behind"]).trim(), tip);
        assert!(t.git(&["reflog", "-1", "behind"]).contains("fast-forward"));
        // Already there: no-op.
        fast_forward_branch(&t.repo, "behind", "main").unwrap();
        // Checked-out branch is refused.
        assert!(fast_forward_branch(&t.repo, "main", "behind").is_err());
        // Diverged is refused.
        t.git(&["switch", "-q", "-c", "side", "HEAD~1"]);
        t.commit("side", &[("s", "s\n")]);
        t.git(&["switch", "-q", "main"]);
        assert!(fast_forward_branch(&t.repo, "side", "main").is_err());
        assert!(fast_forward_branch(&t.repo, "nope", "main").is_err());
    }

    #[test]
    fn reset_modes() {
        let t = TestRepo::new();
        t.commit("one", &[("a", "1\n")]);
        t.commit("two", &[("a", "2\n")]);
        reset(&t.repo, "HEAD~1", ResetMode::Soft).unwrap();
        assert_eq!(t.git(&["diff", "--cached", "--name-only"]).trim(), "a");
        reset(&t.repo, "HEAD", ResetMode::Mixed).unwrap();
        assert_eq!(t.git(&["diff", "--cached", "--name-only"]).trim(), "");
        assert_eq!(t.git(&["diff", "--name-only"]).trim(), "a");
        reset(&t.repo, "HEAD", ResetMode::Hard).unwrap();
        assert_eq!(t.read("a"), "1\n");
        assert!(reset(&t.repo, "nope", ResetMode::Hard).is_err());
    }

    #[test]
    fn cherry_pick_and_revert() {
        let t = TestRepo::new();
        t.commit("base", &[("a", "a\n")]);
        t.git(&["switch", "-q", "-c", "feature"]);
        let f1 = t.commit("f1", &[("f1", "1\n")]);
        let f2 = t.commit("f2", &[("f2", "2\n")]);
        t.git(&["switch", "-q", "main"]);
        let out = cherry_pick(&t.repo, &[Oid(f1.clone()), Oid(f2.clone())]).unwrap();
        assert_eq!(out, OpOutcome::Completed);
        assert_eq!(t.git(&["log", "--format=%s", "-2"]), "f2\nf1\n");

        let head = t.git(&["rev-parse", "HEAD"]).trim().to_string();
        assert_eq!(revert(&t.repo, &[Oid(head)]).unwrap(), OpOutcome::Completed);
        assert!(!t.path().join("f2").exists());
        assert!(
            t.git(&["log", "-1", "--format=%s"])
                .starts_with("Revert \"f2\"")
        );
        assert_eq!(cherry_pick(&t.repo, &[]).unwrap(), OpOutcome::Completed);
    }

    #[test]
    fn cherry_pick_merge_commit_and_empty_stop() {
        let t = TestRepo::new();
        t.commit("base", &[("a", "a\n")]);
        t.git(&["switch", "-q", "-c", "feature"]);
        t.commit("f", &[("f", "f\n")]);
        t.git(&["switch", "-q", "main"]);
        t.commit("m", &[("m", "m\n")]);
        t.git(&["merge", "-q", "--no-ff", "--no-edit", "feature"]);
        let merge_oid = t.git(&["rev-parse", "HEAD"]).trim().to_string();
        t.git(&["switch", "-q", "-c", "other", "HEAD~1"]);
        assert_eq!(
            cherry_pick(&t.repo, &[Oid(merge_oid)]).unwrap(),
            OpOutcome::Completed
        );
        assert!(t.path().join("f").exists());

        // Picking a commit whose change is already present stops (empty pick).
        let m = t.git(&["rev-parse", "main~1"]).trim().to_string();
        let out = cherry_pick(&t.repo, &[Oid(m)]).unwrap();
        assert!(matches!(out, OpOutcome::Stopped { .. }), "{out:?}");
        assert!(crate::ops::operation_state(&t.repo).unwrap().is_some());
        assert_eq!(crate::ops::skip_op(&t.repo).unwrap(), OpOutcome::Completed);
        assert_eq!(crate::ops::operation_state(&t.repo).unwrap(), None);
    }

    #[test]
    fn revert_conflict_then_continue_multi() {
        let t = TestRepo::new();
        t.commit("base", &[("a", "1\n")]);
        let c2 = t.commit("two", &[("a", "2\n")]);
        t.commit("three", &[("a", "3\n")]);
        let c4 = t.commit("four", &[("b", "b\n")]);
        // Reverting two conflicts because three changed the same line.
        let out = revert(&t.repo, &[Oid(c2), Oid(c4)]).unwrap();
        assert_eq!(out, OpOutcome::Conflicts(vec!["a".into()]));
        assert!(matches!(
            crate::ops::operation_state(&t.repo).unwrap(),
            Some(crate::ops::OpState::Revert { head: Some(_) })
        ));
        crate::conflict::resolve_with(&t.repo, "a", b"1\n").unwrap();
        // Continue commits the first revert and runs the second one cleanly.
        assert_eq!(
            crate::ops::continue_op(&t.repo).unwrap(),
            OpOutcome::Completed
        );
        assert_eq!(crate::ops::operation_state(&t.repo).unwrap(), None);
        assert_eq!(t.read("a"), "1\n");
        assert!(!t.path().join("b").exists());
        assert_eq!(t.git(&["rev-list", "--count", "HEAD"]).trim(), "6");
    }

    #[test]
    fn tags() {
        let t = TestRepo::new();
        let one = t.commit("one", &[("a", "1\n")]);
        t.commit("two", &[("a", "2\n")]);
        create_tag(&t.repo, "v1", &one, None).unwrap();
        assert_eq!(t.git(&["cat-file", "-t", "v1"]).trim(), "commit");
        create_tag(&t.repo, "v2", "HEAD", Some("Release 2\n\nnotes")).unwrap();
        assert_eq!(t.git(&["cat-file", "-t", "v2"]).trim(), "tag");
        assert_eq!(
            t.git(&["tag", "-l", "--format=%(contents)", "v2"])
                .trim_end(),
            "Release 2\n\nnotes"
        );
        assert!(create_tag(&t.repo, "v1", "HEAD", None).is_err(), "exists");
        assert!(create_tag(&t.repo, "bad tag", "HEAD", None).is_err());
        assert!(create_tag(&t.repo, "v3", "nope", None).is_err());
        delete_tag(&t.repo, "v1").unwrap();
        assert!(t.git(&["tag", "-l"]).lines().all(|l| l != "v1"));
        assert!(delete_tag(&t.repo, "v1").is_err());
    }

    #[test]
    fn branches_containing_local_and_remote() {
        let t = TestRepo::new();
        let c1 = t.commit("one", &[("a", "1\n")]);
        t.add_bare_origin();
        t.git(&["push", "-q", "origin", "main"]);
        t.git(&["remote", "set-head", "origin", "main"]);
        let c2 = t.commit("two", &[("a", "2\n")]);
        create(&t.repo, "feature", None, false).unwrap();
        create(&t.repo, "old", Some(&c1), false).unwrap();
        assert_eq!(
            branches_containing(&t.repo, &c1).unwrap(),
            vec!["feature", "main", "old", "origin/main"]
        );
        assert_eq!(
            branches_containing(&t.repo, &c2).unwrap(),
            vec!["feature", "main"]
        );
        // A commit on no branch.
        checkout_detached(&t.repo, &c2).unwrap();
        let c3 = t.commit("three", &[("a", "3\n")]);
        assert!(branches_containing(&t.repo, &c3).unwrap().is_empty());
        assert!(branches_containing(&t.repo, "nope").is_err());
    }

    /// Unix only: uses file names Windows doesn't allow (`*`, `"`, `:`, tabs).
    #[cfg(unix)]
    #[test]
    fn checkout_file_version_restores_and_stages() {
        let t = TestRepo::new();
        let c1 = t.commit("one", &[("a b.txt", "1\n"), ("d/x", "x1\n"), ("*", "s1\n")]);
        t.commit(
            "two",
            &[
                ("a b.txt", "2\n"),
                ("d/x", "x2\n"),
                ("*", "s2\n"),
                ("new", "n\n"),
            ],
        );
        t.write("d/x", "dirty\n");
        checkout_file_version(&t.repo, &c1, &["a b.txt".into(), "d".into(), "*".into()]).unwrap();
        assert_eq!(t.read("a b.txt"), "1\n");
        assert_eq!(t.read("d/x"), "x1\n");
        // The literal "*" path only, not a glob.
        assert_eq!(t.read("*"), "s1\n");
        assert_eq!(t.read("new"), "n\n");
        assert_eq!(
            t.git(&["diff", "--cached", "--name-only"]),
            "*\na b.txt\nd/x\n"
        );
        assert_eq!(t.git(&["diff", "--name-only"]), "");
        // Missing at that revision: error, nothing changed.
        assert!(checkout_file_version(&t.repo, &c1, &["new".into()]).is_err());
        assert_eq!(t.read("new"), "n\n");
        assert!(checkout_file_version(&t.repo, "nope", &["new".into()]).is_err());
        checkout_file_version(&t.repo, &c1, &[]).unwrap();
    }
}
