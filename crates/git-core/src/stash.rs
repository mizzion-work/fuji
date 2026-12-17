//! Stashes: list, save, apply / pop, drop, branch, and changed files.

use crate::error::{Error, Result};
use crate::ops::{OpOutcome, git_error, no_editor, run_checked};
use crate::repo::Repo;
use crate::types::Oid;

/// One stash entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StashEntry {
    /// Position in the stash list (`stash@{index}`).
    pub index: usize,
    /// The stash commit.
    pub oid: Oid,
    /// The message: the custom message for `On <branch>: <msg>` stashes,
    /// the whole reflog subject (`WIP on <branch>: ...`) otherwise.
    pub message: String,
    /// Branch the stash was made on; `None` when made on a detached HEAD.
    pub branch: Option<String>,
    /// Creation time, Unix seconds.
    pub time: i64,
}

/// A file changed by a stash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StashFile {
    /// Path relative to the workdir.
    pub path: String,
    /// Original path for renames / copies.
    pub old_path: Option<String>,
    /// Status letter as in `git diff --name-status` (`M`, `A`, `D`, `R`,
    /// `C`, `T`); `A` for untracked files.
    pub status: char,
    /// The file was untracked when stashed (`--include-untracked`).
    pub untracked: bool,
}

fn stash_ref(index: usize) -> String {
    format!("stash@{{{index}}}")
}

/// Splits a stash reflog subject into (display message, branch).
///
/// `On <branch>: <msg>` (a custom message) gives `<msg>`; `WIP on <branch>:
/// <sha> <subject>` keeps the whole subject. The branch is `None` for a
/// detached HEAD (`(no branch)`) or an unrecognised subject.
pub fn parse_subject(subject: &str) -> (String, Option<String>) {
    let branch_of = |b: &str| (b != "(no branch)").then(|| b.to_string());
    if let Some(rest) = subject.strip_prefix("On ")
        && let Some((b, msg)) = rest.split_once(": ")
    {
        return (msg.to_string(), branch_of(b));
    }
    if let Some(rest) = subject.strip_prefix("WIP on ")
        && let Some((b, _)) = rest.split_once(": ")
    {
        return (subject.to_string(), branch_of(b));
    }
    (subject.to_string(), None)
}

/// The display message of a raw stash subject (see [`parse_subject`]), e.g.
/// the `%gs` / `%s` of a stash commit.
pub fn stash_message(raw: &str) -> String {
    parse_subject(raw.trim_end_matches(['\n', '\r'])).0
}

/// Lists stashes, newest first.
pub fn list(repo: &Repo) -> Result<Vec<StashEntry>> {
    if !repo
        .read()
        .args(["rev-parse", "--verify", "--quiet", "refs/stash"])
        .output()?
        .success()
    {
        return Ok(Vec::new());
    }
    let raw = repo
        .read()
        .args([
            "log",
            "-g",
            "-z",
            "--format=%H%x1f%ct%x1f%gs",
            "refs/stash",
            "--",
        ])
        .run()?;
    let mut out = Vec::new();
    for (index, rec) in crate::cli::split_nul(&raw).enumerate() {
        let mut parts = rec.splitn(3, '\x1f');
        let (Some(oid), Some(time), Some(subject)) = (parts.next(), parts.next(), parts.next())
        else {
            return Err(Error::Parse(format!("stash list record: {rec:?}")));
        };
        let (message, branch) = parse_subject(subject.trim_end_matches('\n'));
        out.push(StashEntry {
            index,
            oid: Oid::from(oid),
            message,
            branch,
            time: time
                .trim()
                .parse()
                .map_err(|_| Error::Parse(format!("stash time: {time}")))?,
        });
    }
    Ok(out)
}

fn top_oid(repo: &Repo) -> Result<Option<Oid>> {
    let out = repo
        .read()
        .args(["rev-parse", "--verify", "--quiet", "refs/stash"])
        .output()?;
    Ok(out.success().then(|| Oid::from(out.stdout_str().as_str())))
}

/// Stashes local changes. `paths` limits the stash to those paths (empty =
/// everything). Returns the new stash, or `None` when there was nothing to
/// stash.
pub fn save(
    repo: &Repo,
    message: Option<&str>,
    include_untracked: bool,
    keep_index: bool,
    paths: &[&str],
) -> Result<Option<Oid>> {
    let before = top_oid(repo)?;
    let mut g = repo.git().args(["stash", "push", "--quiet"]);
    if let Some(m) = message.map(str::trim).filter(|m| !m.is_empty()) {
        g = g.arg("-m").arg(m);
    }
    if include_untracked {
        g = g.arg("--include-untracked");
    }
    if keep_index {
        g = g.arg("--keep-index");
    }
    if !paths.is_empty() {
        // On stdin so any number of paths fits our command line. git itself
        // passes them on to child gits' command lines, which Windows caps at
        // 32,767 characters, so a long list is folded into folders first.
        let specs: Vec<String> = stash_specs(repo, paths, include_untracked)?
            .iter()
            .map(|p| format!(":(literal){p}"))
            .collect();
        g = g
            .args(["--pathspec-from-file=-", "--pathspec-file-nul"])
            .stdin(crate::cli::nul_join(&specs));
    }
    run_checked(g, "stash push")?;
    let after = top_oid(repo)?;
    Ok(if after != before { after } else { None })
}

/// The pathspecs for stashing `paths`. Short lists are used as given. A
/// long one is folded: a folder whose changed files are all picked becomes
/// one pathspec. On Windows a list that is still too long is refused with a
/// plain message, since git would fail to start its helpers.
fn stash_specs(repo: &Repo, paths: &[&str], include_untracked: bool) -> Result<Vec<String>> {
    let bytes = |v: &[String]| v.iter().map(|p| p.len() + 1).sum::<usize>();
    let given: Vec<String> = paths.iter().map(|p| p.to_string()).collect();
    if bytes(&given) <= crate::cli::MAX_PATH_ARG_BYTES {
        return Ok(given);
    }
    let st = crate::status::status(repo, &crate::status::StatusOptions::default())?;
    let mut changed: Vec<&str> = Vec::new();
    for e in &st.entries {
        if e.worktree == crate::status::FileState::Untracked && !include_untracked {
            continue;
        }
        changed.push(&e.path);
        if let Some(o) = &e.orig_path {
            changed.push(o);
        }
    }
    let folded = fold_paths(paths, &changed);
    if cfg!(windows) && bytes(&folded) > crate::cli::MAX_PATH_ARG_BYTES {
        return Err(Error::Other(format!(
            "Too many files picked to stash at once on Windows ({}). \
             Pick whole folders, fewer files, or stash everything.",
            paths.len()
        )));
    }
    Ok(folded)
}

/// Folds `picked` paths into folders: each path becomes its highest parent
/// folder whose `changed` files are all picked, or stays as it is.
fn fold_paths(picked: &[&str], changed: &[&str]) -> Vec<String> {
    use std::collections::{BTreeSet, HashMap, HashSet};
    let picked_set: HashSet<&str> = picked.iter().copied().collect();
    // Per folder: changed files under it, and how many of those are picked.
    let mut under: HashMap<&str, (usize, usize)> = HashMap::new();
    for c in changed.iter().copied().collect::<HashSet<&str>>() {
        let is_picked = picked_set.contains(c);
        for (i, b) in c.char_indices() {
            if b == '/' {
                let e = under.entry(&c[..i]).or_default();
                e.0 += 1;
                e.1 += usize::from(is_picked);
            }
        }
    }
    let full = |d: &str| under.get(d).is_some_and(|&(all, got)| all == got);
    let mut out = BTreeSet::new();
    for &p in picked {
        let top = p
            .char_indices()
            .filter(|&(_, b)| b == '/')
            .map(|(i, _)| &p[..i])
            .find(|d| full(d));
        out.insert(top.unwrap_or(p).to_string());
    }
    out.into_iter().collect()
}

fn apply_like(repo: &Repo, cmd: &str, index: usize) -> Result<OpOutcome> {
    let out = no_editor(repo.git())
        .args(["stash", cmd, &stash_ref(index)])
        .output()?;
    if out.success() {
        return Ok(OpOutcome::Completed);
    }
    let conflicts = crate::conflict::conflicted_paths(repo)?;
    if !conflicts.is_empty() {
        return Ok(OpOutcome::Conflicts(conflicts));
    }
    Err(git_error(&format!("stash {cmd}"), &out))
}

/// Applies stash `index`, keeping it. Conflicts are left in the worktree.
pub fn apply(repo: &Repo, index: usize) -> Result<OpOutcome> {
    apply_like(repo, "apply", index)
}

/// Applies and drops stash `index`. On conflicts the stash is kept (as git
/// does) and [`OpOutcome::Conflicts`] is returned; drop it once resolved.
pub fn pop(repo: &Repo, index: usize) -> Result<OpOutcome> {
    apply_like(repo, "pop", index)
}

/// Deletes stash `index`.
pub fn drop(repo: &Repo, index: usize) -> Result<()> {
    run_checked(
        repo.git()
            .args(["stash", "drop", "--quiet", &stash_ref(index)]),
        "stash drop",
    )?;
    Ok(())
}

/// Creates and checks out branch `name` at the stash's base commit, applies
/// stash `index` there and drops it on success.
pub fn stash_branch(repo: &Repo, index: usize, name: &str) -> Result<OpOutcome> {
    crate::branch::validate_branch_name(repo, name)?;
    let out = repo
        .git()
        .args(["stash", "branch", name, &stash_ref(index)])
        .output()?;
    if out.success() {
        return Ok(OpOutcome::Completed);
    }
    let conflicts = crate::conflict::conflicted_paths(repo)?;
    if !conflicts.is_empty() {
        return Ok(OpOutcome::Conflicts(conflicts));
    }
    Err(git_error("stash branch", &out))
}

/// Files changed by stash `index`, tracked changes first, then untracked
/// files when the stash included them.
pub fn changed_files(repo: &Repo, index: usize) -> Result<Vec<StashFile>> {
    let r = stash_ref(index);
    let raw = repo
        .read()
        .args([
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--name-status",
            "-z",
            "-M",
        ])
        .arg(format!("{r}^1"))
        .arg(&r)
        .arg("--")
        .run()?;
    let mut files = Vec::new();
    let mut fields = crate::cli::split_nul(&raw);
    while let Some(status) = fields.next() {
        let letter = status
            .chars()
            .next()
            .ok_or_else(|| Error::Parse("empty status".into()))?;
        let first = fields
            .next()
            .ok_or_else(|| Error::Parse(format!("missing path after {status}")))?;
        let (path, old_path) = if matches!(letter, 'R' | 'C') {
            let second = fields
                .next()
                .ok_or_else(|| Error::Parse(format!("missing new path after {status}")))?;
            (second.to_string(), Some(first.to_string()))
        } else {
            (first.to_string(), None)
        };
        files.push(StashFile {
            path,
            old_path,
            status: letter,
            untracked: false,
        });
    }
    let third = format!("{r}^3");
    if repo
        .read()
        .args(["rev-parse", "--verify", "--quiet", &third])
        .output()?
        .success()
    {
        let raw = repo
            .read()
            .args(["ls-tree", "-r", "-z", "--name-only", &third])
            .run()?;
        files.extend(crate::cli::split_nul(&raw).map(|p| StashFile {
            path: p.to_string(),
            old_path: None,
            status: 'A',
            untracked: true,
        }));
    }
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TestRepo;

    fn repo() -> TestRepo {
        let t = TestRepo::new();
        t.commit("init", &[("a.txt", "a\n"), ("b.txt", "b\n")]);
        t
    }

    #[test]
    fn empty_list_and_nothing_to_save() {
        let t = repo();
        assert!(list(&t.repo).unwrap().is_empty());
        assert_eq!(save(&t.repo, None, false, false, &[]).unwrap(), None);
        assert!(list(&t.repo).unwrap().is_empty());
    }

    #[test]
    fn save_list_apply_pop_drop() {
        let t = repo();
        t.write("a.txt", "A1\n");
        let s0 = save(&t.repo, None, false, false, &[]).unwrap().unwrap();
        t.write("b.txt", "B2\n");
        let s1 = save(&t.repo, Some("my message"), false, false, &[])
            .unwrap()
            .unwrap();
        assert_eq!(t.read("a.txt"), "a\n");

        let l = list(&t.repo).unwrap();
        assert_eq!(l.len(), 2);
        assert_eq!(l[0].index, 0);
        assert_eq!(l[0].oid, s1);
        assert_eq!(l[0].message, "my message");
        assert_eq!(l[0].branch.as_deref(), Some("main"));
        assert_eq!(l[1].oid, s0);
        assert!(
            l[1].message.starts_with("WIP on main: "),
            "{}",
            l[1].message
        );
        assert_eq!(l[1].branch.as_deref(), Some("main"));
        assert!(l[1].time > 1_600_000_000);

        assert_eq!(apply(&t.repo, 1).unwrap(), OpOutcome::Completed);
        assert_eq!(t.read("a.txt"), "A1\n");
        assert_eq!(list(&t.repo).unwrap().len(), 2);
        t.git(&["checkout", "--", "a.txt"]);

        assert_eq!(pop(&t.repo, 0).unwrap(), OpOutcome::Completed);
        assert_eq!(t.read("b.txt"), "B2\n");
        assert_eq!(list(&t.repo).unwrap().len(), 1);
        drop(&t.repo, 0).unwrap();
        assert!(list(&t.repo).unwrap().is_empty());
        assert!(drop(&t.repo, 0).is_err());
        assert!(apply(&t.repo, 3).is_err());
    }

    #[test]
    fn untracked_keep_index_and_paths() {
        let t = repo();
        t.write("a.txt", "staged\n");
        t.git(&["add", "a.txt"]);
        t.write("new file ü.txt", "new\n");
        save(&t.repo, Some("with untracked"), true, true, &[])
            .unwrap()
            .unwrap();
        // keep_index: staged change stays; untracked file was stashed.
        assert_eq!(t.read("a.txt"), "staged\n");
        assert!(!t.path().join("new file ü.txt").exists());
        let files = changed_files(&t.repo, 0).unwrap();
        assert_eq!(
            files,
            vec![
                StashFile {
                    path: "a.txt".into(),
                    old_path: None,
                    status: 'M',
                    untracked: false
                },
                StashFile {
                    path: "new file ü.txt".into(),
                    old_path: None,
                    status: 'A',
                    untracked: true
                },
            ]
        );
        t.git(&["reset", "-q", "--hard"]);

        // Path-limited stash.
        t.write("a.txt", "A\n");
        t.write("b.txt", "B\n");
        save(&t.repo, None, false, false, &["b.txt"])
            .unwrap()
            .unwrap();
        assert_eq!(t.read("a.txt"), "A\n");
        assert_eq!(t.read("b.txt"), "b\n");
        let files = changed_files(&t.repo, 0).unwrap();
        assert_eq!(
            files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(),
            ["b.txt"]
        );
        t.git(&["reset", "-q", "--hard"]);

        // Paths are literal, not globs. (Windows has no `*` in file names.)
        if cfg!(unix) {
            t.commit("globby", &[("x*.txt", "1\n"), ("xy.txt", "1\n")]);
            t.write("x*.txt", "2\n");
            t.write("xy.txt", "2\n");
            save(&t.repo, None, false, false, &["x*.txt"])
                .unwrap()
                .unwrap();
            assert_eq!(t.read("xy.txt"), "2\n");
            assert_eq!(t.read("x*.txt"), "1\n");
        }
    }

    #[test]
    fn renames_in_changed_files() {
        let t = repo();
        t.git(&["mv", "a.txt", "moved.txt"]);
        save(&t.repo, None, false, false, &[]).unwrap().unwrap();
        let files = changed_files(&t.repo, 0).unwrap();
        assert_eq!(
            files,
            vec![StashFile {
                path: "moved.txt".into(),
                old_path: Some("a.txt".into()),
                status: 'R',
                untracked: false
            }]
        );
    }

    #[test]
    fn pop_conflict_keeps_stash() {
        let t = repo();
        t.write("a.txt", "stashed\n");
        save(&t.repo, None, false, false, &[]).unwrap().unwrap();
        t.commit("change", &[("a.txt", "committed\n")]);
        let out = pop(&t.repo, 0).unwrap();
        assert_eq!(out, OpOutcome::Conflicts(vec!["a.txt".into()]));
        assert_eq!(list(&t.repo).unwrap().len(), 1, "stash kept on conflict");
    }

    #[test]
    fn branch_from_stash_and_detached() {
        let t = repo();
        t.write("a.txt", "wip\n");
        save(&t.repo, None, false, false, &[]).unwrap().unwrap();
        t.commit("more", &[("a.txt", "other\n")]);
        assert!(stash_branch(&t.repo, 0, "bad name").is_err());
        assert_eq!(
            stash_branch(&t.repo, 0, "from-stash").unwrap(),
            OpOutcome::Completed
        );
        assert_eq!(t.repo.head_branch().unwrap().as_deref(), Some("from-stash"));
        assert_eq!(t.read("a.txt"), "wip\n");
        assert!(list(&t.repo).unwrap().is_empty());

        t.git(&["switch", "-q", "--detach"]);
        t.write("b.txt", "detached\n");
        save(&t.repo, Some("on detached"), false, false, &[])
            .unwrap()
            .unwrap();
        let l = list(&t.repo).unwrap();
        assert_eq!(l[0].branch, None);
        assert_eq!(l[0].message, "on detached");
    }

    #[test]
    fn subject_parsing() {
        assert_eq!(
            parse_subject("On main: hello: world"),
            ("hello: world".into(), Some("main".into()))
        );
        assert_eq!(
            parse_subject("WIP on feat/x: abc123 msg"),
            ("WIP on feat/x: abc123 msg".into(), Some("feat/x".into()))
        );
        assert_eq!(parse_subject("On (no branch): x"), ("x".into(), None));
        assert_eq!(parse_subject("weird"), ("weird".into(), None));
    }

    #[test]
    fn stash_message_helper() {
        assert_eq!(stash_message("On main: fix: it\n"), "fix: it");
        assert_eq!(
            stash_message("WIP on main: abc123 subj"),
            "WIP on main: abc123 subj"
        );
        assert_eq!(stash_message("whatever"), "whatever");
        let t = repo();
        t.write("a.txt", "changed\n");
        save(&t.repo, Some("my message"), false, false, &[]).unwrap();
        let subject = t.git(&["log", "-1", "--format=%s", "refs/stash"]);
        assert_eq!(stash_message(&subject), "my message");
        assert_eq!(list(&t.repo).unwrap()[0].message, stash_message(&subject));
    }

    #[test]
    fn fold_paths_keeps_partly_picked_folders() {
        let changed = ["a/x", "a/y", "b/c/x", "b/c/y", "b/z", "top"];
        let got = fold_paths(&["a/x", "a/y", "b/c/x", "b/c/y", "top"], &changed);
        // b/z isn't picked, so b stays split but b/c folds.
        assert_eq!(got, ["a", "b/c", "top"]);
        assert_eq!(fold_paths(&["a/x"], &changed), ["a/x"]);
    }

    #[test]
    fn save_many_paths_via_stdin() {
        let t = repo();
        let mut files = Vec::new();
        // Short enough for Windows' 260-character path limit, numerous
        // enough to pass the command line limit.
        // No trailing space: Windows drops it from folder names.
        let dir = "long directory name_".repeat(4);
        let n = crate::cli::MAX_PATH_ARG_BYTES / dir.len() + 100;
        for i in 0..n {
            files.push(format!("{dir}/file number {i:04}.txt"));
        }
        // More path bytes than fit on one command line.
        let refs: Vec<(&str, &str)> = files.iter().map(|f| (f.as_str(), "1\n")).collect();
        t.commit("many", &refs);
        for f in &files {
            t.write(f, "2\n");
        }
        t.write("a.txt", "dirty\n");
        let paths: Vec<&str> = files.iter().map(String::as_str).collect();
        assert!(paths.iter().map(|p| p.len()).sum::<usize>() > crate::cli::MAX_PATH_ARG_BYTES);
        assert!(save(&t.repo, None, false, false, &paths).unwrap().is_some());
        assert_eq!(t.read(&files[0]), "1\n");
        // Not in the list: left alone.
        assert_eq!(t.read("a.txt"), "dirty\n");
        assert_eq!(changed_files(&t.repo, 0).unwrap().len(), files.len());
    }
}
