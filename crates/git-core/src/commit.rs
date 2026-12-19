//! Creating commits, prefilled messages, and rewording existing commits.

use std::collections::HashMap;

use crate::error::{Error, Result};
use crate::ops::{OpOutcome, no_editor, operation_state, run_checked};
use crate::rebase::{TodoAction, plan_inner, run_inner};
use crate::repo::Repo;
use crate::types::Oid;

/// Options for [`commit`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CommitOptions {
    /// First line of the message. Must not be empty.
    pub summary: String,
    /// Body; joined to the summary with a blank line when not empty.
    pub description: String,
    /// Amend HEAD instead of creating a new commit.
    pub amend: bool,
    /// Stage every change first, untracked files included (`git add -A`).
    pub stage_all: bool,
    /// Allow a commit that changes nothing.
    pub allow_empty: bool,
    /// Skip pre-commit and commit-msg hooks.
    pub no_verify: bool,
    /// Add a `Signed-off-by` trailer.
    pub signoff: bool,
}

/// Result of [`reword`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RewordResult {
    /// HEAD after rewriting.
    pub new_head: Oid,
    /// The original commit was already on a remote-tracking branch, so the
    /// rewrite will need a force push.
    pub was_pushed: bool,
}

/// Joins summary and description into a commit message.
fn build_message(summary: &str, description: &str) -> Result<String> {
    let summary = summary.trim();
    if summary.is_empty() {
        return Err(Error::Other("commit summary is empty".into()));
    }
    let description = description.trim_end();
    let description = description.trim_start_matches(['\n', '\r']);
    Ok(if description.trim().is_empty() {
        format!("{summary}\n")
    } else {
        format!("{summary}\n\n{description}\n")
    })
}

/// Creates (or amends) a commit and returns the new HEAD. Concludes a merge,
/// cherry-pick or revert in progress just like `git commit` does.
pub fn commit(repo: &Repo, opts: &CommitOptions) -> Result<Oid> {
    let message = build_message(&opts.summary, &opts.description)?;
    if opts.stage_all {
        run_checked(repo.git().args(["add", "-A"]), "add -A")?;
    }
    let mut g =
        no_editor(repo.git()).args(["commit", "--quiet", "--cleanup=whitespace", "-F", "-"]);
    if opts.amend {
        g = g.arg("--amend");
    }
    if opts.allow_empty {
        g = g.arg("--allow-empty");
    }
    if opts.no_verify {
        g = g.arg("--no-verify");
    }
    if opts.signoff {
        g = g.arg("--signoff");
    }
    run_checked(g.stdin(message), "commit")?;
    head_oid(repo)
}

fn head_oid(repo: &Repo) -> Result<Oid> {
    repo.rev_parse("HEAD")?
        .ok_or_else(|| Error::Other("HEAD does not point to a commit".into()))
}

fn comment_char(repo: &Repo) -> Result<String> {
    Ok(match repo.config_get("core.commentChar")? {
        Some(c) if !c.is_empty() && c != "auto" => c,
        _ => "#".to_string(),
    })
}

fn strip_comments(text: &str, comment: &str) -> String {
    // Git ends a prepared message at the scissors line.
    let scissors = format!("{comment} ------------------------ >8 ------------------------");
    let mut lines = Vec::new();
    for line in text.lines() {
        if line.trim_end() == scissors {
            break;
        }
        if !line.starts_with(comment) {
            lines.push(line.trim_end());
        }
    }
    // Collapse runs of blank lines and trim both ends, like `--cleanup=strip`.
    let mut out: Vec<&str> = Vec::new();
    for l in lines {
        if l.is_empty() && out.last().is_none_or(|p| p.is_empty()) {
            continue;
        }
        out.push(l);
    }
    while out.last().is_some_and(|l| l.is_empty()) {
        out.pop();
    }
    out.join("\n")
}

/// The message git prepared for the commit that concludes an operation:
/// `MERGE_MSG` while a merge / cherry-pick / revert / rebase is in progress,
/// or `SQUASH_MSG` after `merge --squash`. Comment lines are stripped.
pub fn prefill_message(repo: &Repo) -> Result<Option<String>> {
    let comment = comment_char(repo)?;
    let candidates: &[&str] = if operation_state(repo)?.is_some() {
        &["MERGE_MSG", "SQUASH_MSG"]
    } else {
        &["SQUASH_MSG"]
    };
    for name in candidates {
        if let Ok(raw) = std::fs::read(repo.git_path(name)) {
            let text = strip_comments(&String::from_utf8_lossy(&raw), &comment);
            if !text.is_empty() {
                return Ok(Some(text));
            }
        }
    }
    Ok(None)
}

/// Full message of HEAD (for prefilling an amend), `None` on an unborn branch.
pub fn head_message(repo: &Repo) -> Result<Option<String>> {
    if repo.rev_parse("HEAD")?.is_none() {
        return Ok(None);
    }
    let msg = repo
        .read()
        .args(["log", "-1", "--format=%B", "HEAD"])
        .run()?;
    Ok(Some(msg.trim_end().to_string()))
}

/// Changes the message of `oid`, a commit reachable from HEAD.
///
/// HEAD itself is amended (`commit --amend --only`, staged changes stay
/// staged). Older commits are rewritten with an interactive rebase that
/// never opens an editor; this is refused when merge commits lie between
/// `oid` and HEAD, when changes are staged, or when another operation is in
/// progress. Unstaged changes are auto-stashed.
pub fn reword(repo: &Repo, oid: &Oid, new_message: &str) -> Result<RewordResult> {
    let message = new_message.trim();
    if message.is_empty() {
        return Err(Error::Other("commit message is empty".into()));
    }
    let message = format!("{message}\n");
    let head = head_oid(repo)?;
    let target = repo
        .rev_parse(oid.as_str())?
        .ok_or_else(|| Error::Other(format!("unknown commit {oid}")))?;
    if operation_state(repo)?.is_some() {
        return Err(Error::Other("another operation is in progress".into()));
    }
    if !crate::ops::is_ancestor(repo, target.as_str(), head.as_str())? {
        return Err(Error::Other(format!(
            "{} is not on the current branch",
            target.short()
        )));
    }
    let was_pushed = !repo
        .read()
        .args([
            "for-each-ref",
            "--format=%(refname)",
            "--contains",
            target.as_str(),
            "refs/remotes/",
        ])
        .run()?
        .trim()
        .is_empty();

    if target == head {
        run_checked(
            no_editor(repo.git())
                .args([
                    "commit",
                    "--quiet",
                    "--amend",
                    "--only",
                    "--allow-empty",
                    "--cleanup=whitespace",
                    "-F",
                    "-",
                ])
                .stdin(message),
            "commit --amend",
        )?;
        return Ok(RewordResult {
            new_head: head_oid(repo)?,
            was_pushed,
        });
    }

    let merges = repo
        .read()
        .args(["rev-list", "--merges"])
        .arg(format!("{}..{}", target, head))
        .run()?;
    let parents = repo
        .read()
        .args(["rev-list", "--parents", "-n", "1", target.as_str()])
        .run()?;
    let parent_count = parents.split_whitespace().count().saturating_sub(1);
    if !merges.trim().is_empty() || parent_count > 1 {
        return Err(Error::Other(
            "cannot reword: merge commits lie between this commit and HEAD".into(),
        ));
    }
    let staged = repo.read().args(["diff", "--cached", "--quiet"]).output()?;
    if staged.code != Some(0) {
        return Err(Error::Other(
            "cannot reword an older commit while changes are staged".into(),
        ));
    }

    let base = if parent_count == 0 {
        None
    } else {
        Some(Oid(format!("{}~1", target)))
    };
    let base = match base {
        Some(b) => Some(
            repo.rev_parse(b.as_str())?
                .ok_or_else(|| Error::Other("parent not found".into()))?,
        ),
        None => None,
    };
    let mut items = plan_inner(repo, base.as_ref())?;
    let item = items
        .iter_mut()
        .find(|i| i.oid == target)
        .ok_or_else(|| Error::Other(format!("{} not found in history", target.short())))?;
    item.action = TodoAction::Reword;
    let messages = HashMap::from([(target.clone(), message)]);
    match run_inner(repo, base.as_ref(), &items, &messages, true)? {
        OpOutcome::Completed => Ok(RewordResult {
            new_head: head_oid(repo)?,
            was_pushed,
        }),
        other => {
            let _ = crate::ops::abort_op(repo);
            Err(Error::Other(format!("reword did not complete: {other:?}")))
        }
    }
}

/// Which changes a generated commit message has to describe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageScope {
    /// What is staged (the usual commit).
    Staged,
    /// Every change, untracked files included ("Stage all & commit").
    All,
    /// HEAD's own changes plus what is staged (amending HEAD).
    Amend,
}

/// What an AI needs to write a commit message: the diff of the commit to
/// be, its `--stat`, and the repository's recent subjects (to copy their
/// style).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MessageContext {
    pub branch: Option<String>,
    pub stat: String,
    pub diff: String,
    /// Untracked files that `All` would add (names only).
    pub untracked: Vec<String>,
    /// Newest first.
    pub recent_subjects: Vec<String>,
}

impl MessageContext {
    pub fn is_empty(&self) -> bool {
        self.diff.trim().is_empty() && self.untracked.is_empty()
    }
}

/// Collects [`MessageContext`] for `scope`. Diffs never run external diff
/// tools or textconv drivers and have no colour.
pub fn message_context(repo: &Repo, scope: MessageScope, recent: usize) -> Result<MessageContext> {
    let head = repo.rev_parse("HEAD")?;
    // The tree the new commit is compared with, and whether to compare the
    // index (`--cached`) or the worktree.
    let (base, cached): (Option<String>, bool) = match scope {
        MessageScope::Staged => (head.as_ref().map(|_| "HEAD".to_string()), true),
        MessageScope::All => (head.as_ref().map(|_| "HEAD".to_string()), false),
        MessageScope::Amend => (
            repo.rev_parse("HEAD~1")?.map(|_| "HEAD~1".to_string()),
            true,
        ),
    };
    let diff_args = |extra: &[&str]| {
        let mut args: Vec<String> = ["diff", "--no-ext-diff", "--no-textconv", "--no-color"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        args.extend(extra.iter().map(|s| s.to_string()));
        if cached {
            args.push("--cached".into());
        }
        if let Some(b) = &base {
            args.push(b.clone());
        }
        args
    };
    let run = |args: Vec<String>| repo.read().args(args).run();
    let mut stat = run(diff_args(&["--stat=100"]))?;
    let mut diff = run(diff_args(&["-U3", "--find-renames"]))?;
    // Unborn HEAD with "stage all": what is staged so far is not in the
    // worktree-vs-index diff above.
    if scope == MessageScope::All && base.is_none() {
        stat.push_str(
            &repo
                .read()
                .args(["diff", "--no-color", "--cached", "--stat=100"])
                .run()?,
        );
        diff.push_str(
            &repo
                .read()
                .args([
                    "diff",
                    "--no-ext-diff",
                    "--no-textconv",
                    "--no-color",
                    "--cached",
                ])
                .run()?,
        );
    }
    let untracked = if scope == MessageScope::All {
        let out = repo
            .read()
            .args(["ls-files", "-z", "--others", "--exclude-standard"])
            .run()?;
        crate::cli::split_nul(&out).map(str::to_string).collect()
    } else {
        Vec::new()
    };
    let recent_subjects = if head.is_some() && recent > 0 {
        repo.read()
            .args(["log", "--no-merges", "--format=%s"])
            .arg(format!("-{recent}"))
            .run()?
            .lines()
            .map(str::to_string)
            .filter(|s| !s.trim().is_empty())
            .collect()
    } else {
        Vec::new()
    };
    let branch = repo
        .read()
        .args(["symbolic-ref", "--quiet", "--short", "HEAD"])
        .output()?;
    let branch = branch
        .success()
        .then(|| branch.stdout_str().trim().to_string())
        .filter(|b| !b.is_empty());
    Ok(MessageContext {
        branch,
        stat,
        diff,
        untracked,
        recent_subjects,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::{MergeOptions, merge};
    use crate::testutil::TestRepo;

    fn opts(summary: &str, description: &str) -> CommitOptions {
        CommitOptions {
            summary: summary.into(),
            description: description.into(),
            ..Default::default()
        }
    }

    #[test]
    fn commit_message_and_flags() {
        let t = TestRepo::new();
        t.write("a.txt", "a\n");
        t.git(&["add", "a.txt"]);
        let oid = commit(&t.repo, &opts("Add a", "Longer body\n\n# not a comment")).unwrap();
        assert_eq!(oid.as_str(), t.git(&["rev-parse", "HEAD"]).trim());
        assert_eq!(
            t.git(&["log", "-1", "--format=%B"]),
            "Add a\n\nLonger body\n\n# not a comment\n\n"
        );
        assert_eq!(
            head_message(&t.repo).unwrap().as_deref(),
            Some("Add a\n\nLonger body\n\n# not a comment")
        );

        // Empty summary is refused; nothing staged is refused unless allow_empty.
        assert!(commit(&t.repo, &opts("  ", "")).is_err());
        assert!(commit(&t.repo, &opts("nothing", "")).is_err());
        let o = CommitOptions {
            allow_empty: true,
            signoff: true,
            ..opts("Empty", "")
        };
        commit(&t.repo, &o).unwrap();
        assert_eq!(
            t.git(&["log", "-1", "--format=%B"]).trim(),
            "Empty\n\nSigned-off-by: Tester <tester@example.com>"
        );

        // Amend replaces HEAD.
        let before = t.git(&["rev-list", "--count", "HEAD"]);
        let o = CommitOptions {
            amend: true,
            allow_empty: true,
            ..opts("Amended", "")
        };
        commit(&t.repo, &o).unwrap();
        assert_eq!(t.git(&["rev-list", "--count", "HEAD"]), before);
        assert_eq!(t.git(&["log", "-1", "--format=%s"]).trim(), "Amended");
    }

    #[test]
    fn stage_all_includes_untracked_and_no_verify() {
        let t = TestRepo::new();
        t.commit("init", &[("a.txt", "a\n")]);
        t.write("a.txt", "changed\n");
        t.write("new file.txt", "new\n");
        let hook = t.repo.git_dir.join("hooks/pre-commit");
        std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
        std::fs::write(&hook, "#!/bin/sh\nexit 1\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let o = CommitOptions {
            stage_all: true,
            ..opts("All", "")
        };
        assert!(commit(&t.repo, &o).is_err(), "hook should block");
        let o = CommitOptions {
            stage_all: true,
            no_verify: true,
            ..opts("All", "")
        };
        commit(&t.repo, &o).unwrap();
        assert_eq!(
            t.git(&["show", "--format=", "--name-only", "HEAD"]),
            "a.txt\nnew file.txt\n"
        );
        assert_eq!(t.git(&["status", "--porcelain"]), "");
    }

    #[test]
    fn first_commit_on_unborn_branch() {
        let t = TestRepo::new();
        assert_eq!(head_message(&t.repo).unwrap(), None);
        assert_eq!(prefill_message(&t.repo).unwrap(), None);
        t.write("x", "x");
        t.git(&["add", "x"]);
        commit(&t.repo, &opts("Root", "")).unwrap();
        assert_eq!(head_message(&t.repo).unwrap().as_deref(), Some("Root"));
    }

    #[test]
    fn prefill_during_merge_conflict_and_conclude() {
        let t = TestRepo::new();
        t.commit("base", &[("f", "1\n")]);
        t.git(&["switch", "-q", "-c", "feature"]);
        t.commit("feature", &[("f", "2\n")]);
        t.git(&["switch", "-q", "main"]);
        t.commit("main", &[("f", "3\n")]);
        merge(&t.repo, "feature", &MergeOptions::default()).unwrap();
        let msg = prefill_message(&t.repo).unwrap().unwrap();
        assert_eq!(msg, "Merge branch 'feature'");
        crate::conflict::take_ours(&t.repo, "f").unwrap();
        commit(&t.repo, &opts(&msg, "")).unwrap();
        assert_eq!(operation_state(&t.repo).unwrap(), None);
        assert_eq!(
            t.git(&["rev-list", "--count", "--merges", "HEAD"]).trim(),
            "1"
        );
        assert_eq!(prefill_message(&t.repo).unwrap(), None);
    }

    #[test]
    fn strip_comment_lines_with_custom_char() {
        assert_eq!(strip_comments("a\n# c\n\n\nb\n#\n\n", "#"), "a\n\nb");
        assert_eq!(strip_comments("x\n; y\n# z", ";"), "x\n# z");
        assert_eq!(
            strip_comments(
                "msg\n# ------------------------ >8 ------------------------\ndiff",
                "#"
            ),
            "msg"
        );
    }

    #[test]
    fn reword_head_keeps_staged_changes() {
        let t = TestRepo::new();
        t.commit("one", &[("a", "1\n")]);
        t.write("a", "staged\n");
        t.git(&["add", "a"]);
        let old = t.repo.rev_parse("HEAD").unwrap().unwrap();
        let r = reword(&t.repo, &old, "One, better\n\nwith body").unwrap();
        assert!(!r.was_pushed);
        assert_ne!(r.new_head, old);
        assert_eq!(
            t.git(&["log", "-1", "--format=%B"]).trim_end(),
            "One, better\n\nwith body"
        );
        assert_eq!(t.git(&["show", "HEAD:a"]), "1\n");
        assert_eq!(t.git(&["diff", "--cached", "--name-only"]).trim(), "a");
    }

    #[test]
    fn reword_older_commit_preserves_trees_and_detects_push() {
        let t = TestRepo::new();
        t.add_bare_origin();
        t.commit("one", &[("a", "1\n")]);
        let two = t.commit("two", &[("b", "2\n")]);
        t.git(&["push", "-q", "origin", "main"]);
        t.commit("three", &[("c", "3\n")]);
        t.commit("four", &[("d", "4\n")]);
        let tree_before = t.git(&["rev-parse", "HEAD^{tree}"]);
        t.write("d", "unstaged edit\n");

        let r = reword(&t.repo, &Oid(two.clone()), "two (reworded)").unwrap();
        assert!(r.was_pushed);
        assert_eq!(r.new_head.as_str(), t.git(&["rev-parse", "HEAD"]).trim());
        assert_eq!(
            t.git(&["log", "--format=%s"]),
            "four\nthree\ntwo (reworded)\none\n"
        );
        assert_eq!(t.git(&["rev-parse", "HEAD^{tree}"]), tree_before);
        assert_eq!(t.read("d"), "unstaged edit\n", "autostash restored");
        assert_eq!(operation_state(&t.repo).unwrap(), None);
        assert_eq!(t.git(&["symbolic-ref", "--short", "HEAD"]).trim(), "main");

        // Root commit.
        let root = t
            .git(&["rev-list", "--max-parents=0", "HEAD"])
            .trim()
            .to_string();
        let r = reword(&t.repo, &Oid(root), "root!").unwrap();
        assert!(r.was_pushed);
        assert_eq!(
            t.git(&["log", "--format=%s"]),
            "four\nthree\ntwo (reworded)\nroot!\n"
        );
    }

    #[test]
    fn reword_refusals() {
        let t = TestRepo::new();
        let one = t.commit("one", &[("a", "1\n")]);
        t.git(&["switch", "-q", "-c", "side"]);
        t.commit("side", &[("s", "s\n")]);
        t.git(&["switch", "-q", "main"]);
        t.commit("two", &[("b", "2\n")]);
        t.git(&["merge", "-q", "--no-edit", "side"]);
        // Merge between one and HEAD.
        assert!(reword(&t.repo, &Oid(one.clone()), "x").is_err());
        // Not on current branch.
        let side = t.git(&["rev-parse", "side"]).trim().to_string();
        t.git(&["switch", "-q", "-c", "lin", "main~1"]);
        assert!(reword(&t.repo, &Oid(side), "x").is_err());
        // Staged changes.
        t.commit("three", &[("c", "3\n")]);
        t.write("c", "staged\n");
        t.git(&["add", "c"]);
        assert!(reword(&t.repo, &Oid(one.clone()), "x").is_err());
        // Empty message.
        t.git(&["reset", "-q", "--hard"]);
        assert!(reword(&t.repo, &Oid(one), " ").is_err());
    }

    #[test]
    fn reword_on_detached_head() {
        let t = TestRepo::new();
        let one = t.commit("one", &[("a", "1\n")]);
        t.commit("two", &[("b", "2\n")]);
        t.git(&["switch", "-q", "--detach"]);
        reword(&t.repo, &Oid(one), "uno").unwrap();
        assert_eq!(t.git(&["log", "--format=%s"]), "two\nuno\n");
        assert_eq!(t.git(&["log", "--format=%s", "main"]), "two\none\n");
    }

    #[test]
    fn message_context_for_staged_all_and_amend() {
        let t = TestRepo::new();
        t.commit("Add a", &[("a", "1\n")]);
        t.commit("Add b", &[("b", "1\n")]);
        t.write("a", "2\n");
        t.git(&["add", "a"]);
        t.write("b", "unstaged\n");
        t.write("new.txt", "x\n");

        let c = message_context(&t.repo, MessageScope::Staged, 10).unwrap();
        assert!(c.diff.contains("+2") && !c.diff.contains("unstaged"));
        assert!(c.stat.contains("a |"));
        assert!(c.untracked.is_empty());
        assert_eq!(c.recent_subjects, vec!["Add b", "Add a"]);
        assert_eq!(c.branch.as_deref(), Some("main"));

        let c = message_context(&t.repo, MessageScope::All, 1).unwrap();
        assert!(c.diff.contains("+2") && c.diff.contains("+unstaged"));
        assert_eq!(c.untracked, vec!["new.txt"]);
        assert_eq!(c.recent_subjects, vec!["Add b"]);

        // Amend: HEAD's own change (b added) plus the staged a.
        let c = message_context(&t.repo, MessageScope::Amend, 0).unwrap();
        assert!(c.diff.contains("b/b") && c.diff.contains("+2"));
        assert!(c.recent_subjects.is_empty());
    }

    #[test]
    fn message_context_on_an_unborn_branch() {
        let t = TestRepo::new();
        t.write("a", "1\n");
        t.git(&["add", "a"]);
        t.write("b", "2\n");
        let c = message_context(&t.repo, MessageScope::Staged, 10).unwrap();
        assert!(c.diff.contains("b/a") && c.recent_subjects.is_empty());
        let c = message_context(&t.repo, MessageScope::All, 10).unwrap();
        assert!(c.diff.contains("b/a"));
        assert_eq!(c.untracked, vec!["b"]);
        assert!(!c.is_empty());
    }
}
