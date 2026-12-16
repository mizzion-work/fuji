//! Visual interactive rebase: build a todo list, let the UI edit it, then run
//! it without ever opening an editor.
//!
//! The todo list is written by us and copied in by a tiny `/bin/sh` script
//! set as `GIT_SEQUENCE_EDITOR`. Rewording uses `exec git commit --amend -F
//! <file>` right after the pick, so no message editor is ever needed.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::error::{Error, Result};
use crate::ops::{OpOutcome, finish, no_editor, operation_state};
use crate::repo::Repo;
use crate::types::Oid;

/// What to do with one commit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TodoAction {
    /// Keep the commit.
    Pick,
    /// Keep it with a new message (taken from the `messages` map).
    Reword,
    /// Stop after applying it so the user can amend.
    Edit,
    /// Meld into the previous commit, combining messages.
    Squash,
    /// Meld into the previous commit, discarding this message.
    Fixup,
    /// Remove the commit.
    Drop,
}

impl TodoAction {
    fn keyword(self) -> &'static str {
        match self {
            TodoAction::Pick | TodoAction::Reword => "pick",
            TodoAction::Edit => "edit",
            TodoAction::Squash => "squash",
            TodoAction::Fixup => "fixup",
            TodoAction::Drop => "drop",
        }
    }
}

/// One line of the rebase plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TodoItem {
    /// What to do with the commit.
    pub action: TodoAction,
    /// The commit.
    pub oid: Oid,
    /// Its subject line, for display.
    pub subject: String,
}

/// Lists the commits in `base_rev..HEAD`, oldest first, all as `Pick`.
/// Errors when the range contains merge commits.
pub fn plan(repo: &Repo, base_rev: &str) -> Result<Vec<TodoItem>> {
    let base = repo
        .rev_parse(base_rev)?
        .ok_or_else(|| Error::Other(format!("unknown revision {base_rev}")))?;
    plan_inner(repo, Some(&base))
}

/// `plan` with `None` meaning "from the root commit".
pub(crate) fn plan_inner(repo: &Repo, base: Option<&Oid>) -> Result<Vec<TodoItem>> {
    let range = match base {
        Some(b) => format!("{b}..HEAD"),
        None => "HEAD".to_string(),
    };
    let raw = repo
        .read()
        .args(["log", "-z", "--reverse", "--format=%H%x1f%P%x1f%s"])
        .arg(&range)
        .arg("--")
        .run()?;
    let mut items = Vec::new();
    for rec in crate::cli::split_nul(&raw) {
        let mut parts = rec.splitn(3, '\x1f');
        let (Some(oid), Some(parents), subject) =
            (parts.next(), parts.next(), parts.next().unwrap_or(""))
        else {
            return Err(Error::Parse(format!("log record: {rec:?}")));
        };
        if parents.split_whitespace().count() > 1 {
            return Err(Error::Other(format!(
                "cannot rebase interactively over merge commit {}",
                &oid.trim()[..oid.trim().len().min(7)]
            )));
        }
        items.push(TodoItem {
            action: TodoAction::Pick,
            oid: Oid::from(oid),
            subject: subject.to_string(),
        });
    }
    Ok(items)
}

/// Runs an interactive rebase of HEAD onto `base_rev` following `items`
/// (in the given order; leaving a commit out drops it, like `Drop`).
///
/// `messages` supplies the new message for `Reword` items (required) and the
/// combined message for `Squash` items (optional; git's default combined
/// message otherwise). Edit stops return [`OpOutcome::Stopped`], conflicts
/// return [`OpOutcome::Conflicts`]; resume with [`crate::ops::continue_op`].
pub fn run(
    repo: &Repo,
    base_rev: &str,
    items: &[TodoItem],
    messages: &HashMap<Oid, String>,
) -> Result<OpOutcome> {
    let base = repo
        .rev_parse(base_rev)?
        .ok_or_else(|| Error::Other(format!("unknown revision {base_rev}")))?;
    run_inner(repo, Some(&base), items, messages, false)
}

/// Single-quotes `s` for `/bin/sh`.
fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

fn path_str(p: &Path) -> Result<&str> {
    p.to_str()
        .ok_or_else(|| Error::Other(format!("non UTF-8 path {}", p.display())))
}

/// Writes the todo list, messages and editor script into the git dir.
fn prepare(repo: &Repo, items: &[TodoItem], messages: &HashMap<Oid, String>) -> Result<PathBuf> {
    let dir = repo.git_dir.join("fuji-rebase");
    if dir.exists() {
        std::fs::remove_dir_all(&dir)?;
    }
    std::fs::create_dir_all(&dir)?;

    let mut todo = String::new();
    let mut seen_commit = false;
    for (i, item) in items.iter().enumerate() {
        if matches!(item.action, TodoAction::Squash | TodoAction::Fixup) && !seen_commit {
            return Err(Error::Other(format!(
                "cannot {} {}: there is no previous commit",
                item.action.keyword(),
                item.oid.short()
            )));
        }
        if item.action != TodoAction::Drop {
            seen_commit = true;
        }
        todo.push_str(&format!("{} {}\n", item.action.keyword(), item.oid));
        let message = match item.action {
            TodoAction::Reword => Some(messages.get(&item.oid).ok_or_else(|| {
                Error::Other(format!(
                    "no new message given for reword of {}",
                    item.oid.short()
                ))
            })?),
            TodoAction::Squash => messages.get(&item.oid),
            _ => None,
        };
        if let Some(msg) = message {
            let msg = msg.trim();
            if msg.is_empty() {
                return Err(Error::Other(format!(
                    "empty message for {}",
                    item.oid.short()
                )));
            }
            let file = dir.join(format!("msg-{i}"));
            std::fs::write(&file, format!("{msg}\n"))?;
            todo.push_str(&format!(
                "exec git commit --amend --only --allow-empty --no-verify --cleanup=whitespace --quiet -F {}\n",
                sh_quote(path_str(&file)?)
            ));
        }
    }
    if items.iter().all(|i| i.action == TodoAction::Drop) {
        // An empty todo makes git abort; `break`-free noop keeps it valid.
        todo.push_str("noop\n");
    }
    let todo_path = dir.join("todo");
    std::fs::write(&todo_path, todo)?;

    let script = dir.join("sequence-editor.sh");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\ncat {} > \"$1\"\n",
            sh_quote(path_str(&todo_path)?)
        ),
    )?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))?;
    }
    Ok(script)
}

/// `run` with `None` base meaning `--root`, and optional autostash.
pub(crate) fn run_inner(
    repo: &Repo,
    base: Option<&Oid>,
    items: &[TodoItem],
    messages: &HashMap<Oid, String>,
    autostash: bool,
) -> Result<OpOutcome> {
    if operation_state(repo)?.is_some() {
        return Err(Error::Other("another operation is in progress".into()));
    }
    if repo.rev_parse("HEAD")?.is_none() {
        return Err(Error::Other("nothing to rebase on an unborn branch".into()));
    }
    let script = prepare(repo, items, messages)?;
    let mut g = no_editor(repo.git())
        .env("GIT_SEQUENCE_EDITOR", sh_quote(path_str(&script)?))
        .args([
            "rebase",
            "--interactive",
            "--no-autosquash",
            "--no-update-refs",
        ]);
    g = g.arg(if autostash {
        "--autostash"
    } else {
        "--no-autostash"
    });
    g = match base {
        Some(b) => g.arg(b.as_str()),
        None => g.arg("--root"),
    };
    let out = g.output()?;
    let outcome = finish(repo, "rebase --interactive", &out)?;
    if outcome == OpOutcome::Completed {
        let _ = std::fs::remove_dir_all(repo.git_dir.join("fuji-rebase"));
    }
    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::{OpState, abort_op, continue_op};
    use crate::testutil::TestRepo;

    /// base + c1..c4, each adding its own file.
    fn linear() -> (TestRepo, String) {
        let t = TestRepo::new();
        let base = t.commit("base", &[("base.txt", "base\n")]);
        for i in 1..=4 {
            t.commit(
                &format!("c{i}"),
                &[(&format!("f{i}.txt"), &format!("{i}\n"))],
            );
        }
        (t, base)
    }

    fn subjects(t: &TestRepo) -> Vec<String> {
        t.git(&["log", "--reverse", "--format=%s"])
            .lines()
            .map(str::to_string)
            .collect()
    }

    fn set(items: &mut [TodoItem], idx: usize, a: TodoAction) {
        items[idx].action = a;
    }

    #[test]
    fn plan_lists_oldest_first_and_rejects_merges() {
        let (t, base) = linear();
        let p = plan(&t.repo, &base).unwrap();
        assert_eq!(
            p.iter().map(|i| i.subject.as_str()).collect::<Vec<_>>(),
            ["c1", "c2", "c3", "c4"]
        );
        assert!(p.iter().all(|i| i.action == TodoAction::Pick));
        assert_eq!(p[3].oid.as_str(), t.git(&["rev-parse", "HEAD"]).trim());
        assert!(plan(&t.repo, "HEAD").unwrap().is_empty());
        assert!(plan(&t.repo, "nope").is_err());

        t.git(&["switch", "-q", "-c", "side", "HEAD~2"]);
        t.commit("side", &[("s", "s\n")]);
        t.git(&["switch", "-q", "main"]);
        t.git(&["merge", "-q", "--no-edit", "side"]);
        assert!(plan(&t.repo, &base).is_err());
    }

    #[test]
    fn reorder_and_drop() {
        let (t, base) = linear();
        let mut p = plan(&t.repo, &base).unwrap();
        p.swap(0, 3); // c4 c2 c3 c1
        set(&mut p, 2, TodoAction::Drop); // drop c3
        assert_eq!(
            run(&t.repo, &base, &p, &HashMap::new()).unwrap(),
            OpOutcome::Completed
        );
        assert_eq!(subjects(&t), ["base", "c4", "c2", "c1"]);
        assert!(!t.path().join("f3.txt").exists());
        assert!(
            !t.repo.git_dir.join("fuji-rebase").exists(),
            "scratch files cleaned up"
        );

        // Omitting an item also drops it.
        let p = plan(&t.repo, &base).unwrap();
        assert_eq!(
            run(&t.repo, &base, &p[..1], &HashMap::new()).unwrap(),
            OpOutcome::Completed
        );
        assert_eq!(subjects(&t), ["base", "c4"]);
    }

    #[test]
    fn drop_everything() {
        let (t, base) = linear();
        let mut p = plan(&t.repo, &base).unwrap();
        for i in 0..p.len() {
            set(&mut p, i, TodoAction::Drop);
        }
        assert_eq!(
            run(&t.repo, &base, &p, &HashMap::new()).unwrap(),
            OpOutcome::Completed
        );
        assert_eq!(subjects(&t), ["base"]);
    }

    #[test]
    fn squash_default_and_custom_message() {
        let (t, base) = linear();
        let mut p = plan(&t.repo, &base).unwrap();
        set(&mut p, 1, TodoAction::Squash);
        assert_eq!(
            run(&t.repo, &base, &p, &HashMap::new()).unwrap(),
            OpOutcome::Completed
        );
        assert_eq!(subjects(&t), ["base", "c1", "c3", "c4"]);
        let msg = t.git(&["log", "-1", "--format=%B", "HEAD~2"]);
        assert!(msg.contains("c1") && msg.contains("c2"), "{msg}");
        assert!(!msg.contains('#'), "comments stripped: {msg}");
        assert!(
            t.git(&["show", "--name-only", "--format=", "HEAD~2"])
                .contains("f2.txt")
        );

        let p = plan(&t.repo, &base).unwrap();
        let mut p = p.clone();
        set(&mut p, 1, TodoAction::Squash);
        set(&mut p, 2, TodoAction::Squash);
        let m = HashMap::from([(p[2].oid.clone(), "All in one\n\nbody".to_string())]);
        assert_eq!(run(&t.repo, &base, &p, &m).unwrap(), OpOutcome::Completed);
        assert_eq!(subjects(&t), ["base", "All in one"]);
        assert_eq!(
            t.git(&["log", "-1", "--format=%B"]).trim_end(),
            "All in one\n\nbody"
        );
        assert_eq!(
            t.git(&["ls-tree", "--name-only", "HEAD"]).lines().count(),
            5
        );
    }

    #[test]
    fn fixup_keeps_first_message() {
        let (t, base) = linear();
        let mut p = plan(&t.repo, &base).unwrap();
        set(&mut p, 3, TodoAction::Fixup);
        set(&mut p, 2, TodoAction::Fixup);
        assert_eq!(
            run(&t.repo, &base, &p, &HashMap::new()).unwrap(),
            OpOutcome::Completed
        );
        assert_eq!(subjects(&t), ["base", "c1", "c2"]);
        assert_eq!(t.git(&["log", "-1", "--format=%B"]).trim_end(), "c2");
        assert_eq!(
            t.git(&["show", "--name-only", "--format=", "HEAD"]),
            "f2.txt\nf3.txt\nf4.txt\n"
        );
    }

    #[test]
    fn squash_without_previous_commit_is_refused() {
        let (t, base) = linear();
        let mut p = plan(&t.repo, &base).unwrap();
        set(&mut p, 0, TodoAction::Fixup);
        assert!(run(&t.repo, &base, &p, &HashMap::new()).is_err());
        assert_eq!(operation_state(&t.repo).unwrap(), None);
    }

    #[test]
    fn reword_with_tricky_message() {
        let (t, base) = linear();
        let mut p = plan(&t.repo, &base).unwrap();
        set(&mut p, 1, TodoAction::Reword);
        set(&mut p, 3, TodoAction::Reword);
        let tricky = "It's \"quoted\" $HOME `x`\n\n# kept line\nünï";
        let m = HashMap::from([
            (p[1].oid.clone(), tricky.to_string()),
            (p[3].oid.clone(), "last".to_string()),
        ]);
        assert_eq!(run(&t.repo, &base, &p, &m).unwrap(), OpOutcome::Completed);
        assert_eq!(
            subjects(&t),
            ["base", "c1", "It's \"quoted\" $HOME `x`", "c3", "last"]
        );
        assert_eq!(
            t.git(&["log", "-1", "--format=%B", "HEAD~2"]).trim_end(),
            tricky
        );
        // Reword without a message is refused up front.
        let mut p = plan(&t.repo, &base).unwrap();
        set(&mut p, 0, TodoAction::Reword);
        assert!(run(&t.repo, &base, &p, &HashMap::new()).is_err());
        assert_eq!(operation_state(&t.repo).unwrap(), None);
    }

    #[test]
    fn edit_stops_then_continue() {
        let (t, base) = linear();
        let mut p = plan(&t.repo, &base).unwrap();
        set(&mut p, 1, TodoAction::Edit);
        let c2 = p[1].oid.clone();
        let out = run(&t.repo, &base, &p, &HashMap::new()).unwrap();
        assert!(matches!(out, OpOutcome::Stopped { .. }), "{out:?}");
        let Some(OpState::Rebase(st)) = operation_state(&t.repo).unwrap() else {
            panic!()
        };
        assert_eq!(st.stopped_at, Some(c2));
        assert_eq!((st.step, st.total), (2, 4));
        assert!(st.interactive);
        assert_eq!(st.head_name.as_deref(), Some("main"));
        // Amend while stopped.
        t.write("f2.txt", "edited\n");
        t.git(&["commit", "-q", "-a", "--amend", "--no-edit"]);
        assert_eq!(continue_op(&t.repo).unwrap(), OpOutcome::Completed);
        assert_eq!(operation_state(&t.repo).unwrap(), None);
        assert_eq!(subjects(&t), ["base", "c1", "c2", "c3", "c4"]);
        assert_eq!(t.git(&["show", "HEAD:f2.txt"]), "edited\n");
    }

    #[test]
    fn conflict_then_abort_and_conflict_then_continue() {
        let t = TestRepo::new();
        let base = t.commit("base", &[("f", "0\n")]);
        t.commit("a", &[("f", "1\n")]);
        t.commit("b", &[("f", "2\n")]);
        let orig = t.git(&["rev-parse", "HEAD"]);
        let mut p = plan(&t.repo, &base).unwrap();
        p.swap(0, 1); // b before a → conflict
        let out = run(&t.repo, &base, &p, &HashMap::new()).unwrap();
        assert_eq!(out, OpOutcome::Conflicts(vec!["f".into()]));
        assert_eq!(abort_op(&t.repo).unwrap(), OpOutcome::Completed);
        assert_eq!(t.git(&["rev-parse", "HEAD"]), orig);
        assert_eq!(t.read("f"), "2\n");

        // Conflict on a reworded commit: the reword still applies after continue.
        let mut p = plan(&t.repo, &base).unwrap();
        p.swap(0, 1);
        set(&mut p, 0, TodoAction::Reword);
        let m = HashMap::from([(p[0].oid.clone(), "b first".to_string())]);
        assert!(matches!(
            run(&t.repo, &base, &p, &m).unwrap(),
            OpOutcome::Conflicts(_)
        ));
        crate::conflict::resolve_with(&t.repo, "f", b"2\n").unwrap();
        let out = continue_op(&t.repo).unwrap();
        assert!(matches!(out, OpOutcome::Conflicts(_)), "{out:?}");
        crate::conflict::resolve_with(&t.repo, "f", b"1\n").unwrap();
        assert_eq!(continue_op(&t.repo).unwrap(), OpOutcome::Completed);
        assert_eq!(subjects(&t), ["base", "b first", "a"]);
    }

    #[test]
    fn refuses_while_operation_in_progress_and_on_unborn() {
        let (t, base) = linear();
        let mut p = plan(&t.repo, &base).unwrap();
        set(&mut p, 0, TodoAction::Edit);
        run(&t.repo, &base, &p, &HashMap::new()).unwrap();
        assert!(run(&t.repo, &base, &p, &HashMap::new()).is_err());
        abort_op(&t.repo).unwrap();

        let e = TestRepo::new();
        assert!(
            plan_inner(&e.repo, None).is_err() || plan_inner(&e.repo, None).unwrap().is_empty()
        );
        assert!(run_inner(&e.repo, None, &[], &HashMap::new(), false).is_err());
    }

    #[test]
    fn sh_quote_escapes() {
        assert_eq!(sh_quote("a b"), "'a b'");
        assert_eq!(sh_quote("it's"), "'it'\\''s'");
    }
}
