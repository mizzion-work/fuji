//! Per-file history (following renames) and reflogs (recovering lost commits).

use crate::error::{Error, Result};
use crate::log::{
    ChangeStatus, Commit, LOG_FORMAT_ARG, LOG_FORMAT_FIELDS, commit_from_fields, nul_fields,
    parse_i64,
};
use crate::repo::Repo;
use crate::types::{Oid, Signature};

/// One commit in the history of a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileHistoryEntry {
    /// The commit.
    pub commit: Commit,
    /// The file's path in this commit.
    pub path: String,
    /// Previous path when this commit renamed or copied the file.
    pub old_path: Option<String>,
    /// How the file changed (merges are compared with their first parent).
    pub status: ChangeStatus,
}

/// Options for [`file_history_with`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FileHistoryOptions {
    /// Maximum number of entries.
    pub limit: Option<usize>,
    /// Walk every local branch, remote branch and tag (plus HEAD) instead of
    /// HEAD only. Like `--all`, except that the stash and other private ref
    /// namespaces are left out so stash internals never show up as history.
    pub all_refs: bool,
}

/// History of one file, newest first, following renames. `limit` caps the
/// number of entries. For a directory, renames are not followed and `path`
/// is the first changed file under it.
pub fn file_history(
    repo: &Repo,
    path: &str,
    limit: Option<usize>,
) -> Result<Vec<FileHistoryEntry>> {
    file_history_with(
        repo,
        path,
        &FileHistoryOptions {
            limit,
            all_refs: false,
        },
    )
}

/// [`file_history`] with options; see [`FileHistoryOptions`].
pub fn file_history_with(
    repo: &Repo,
    path: &str,
    opts: &FileHistoryOptions,
) -> Result<Vec<FileHistoryEntry>> {
    let limit = opts.limit;
    let head_born = repo.rev_parse("HEAD")?.is_some();
    let mut starts: Vec<&str> = Vec::new();
    if opts.all_refs {
        let any_ref = repo
            .read()
            .args([
                "for-each-ref",
                "--count=1",
                "--format=x",
                "refs/heads",
                "refs/remotes",
                "refs/tags",
            ])
            .run()?
            .contains('x');
        if any_ref {
            starts.extend(["--branches", "--remotes", "--tags"]);
        }
    }
    if head_born {
        starts.push("HEAD");
    }
    if starts.is_empty() {
        return Ok(Vec::new());
    }
    let path = path.trim_end_matches('/');
    let is_dir = repo.workdir.join(path).is_dir();
    let format = LOG_FORMAT_ARG.replacen("--format=", "--format=%x01", 1);
    let mut g = repo.read().args([
        "-c",
        "log.showSignature=false",
        "log",
        "-z",
        "-M",
        "--decorate=full",
        "--no-color",
        "--name-status",
        "--diff-merges=first-parent",
        &format,
    ]);
    if !is_dir {
        g = g.arg("--follow");
    }
    if let Some(n) = limit {
        g = g.arg(format!("--max-count={n}"));
    }
    let raw = g.args(&starts).arg("--").arg(path).run_bytes()?;
    let tokens = nul_fields(&raw);

    let mut entries = Vec::new();
    let mut current = path.to_string();
    let mut i = 0;
    while i < tokens.len() {
        let t = tokens[i].trim_start_matches('\n');
        let Some(first) = t.strip_prefix('\u{1}') else {
            i += 1;
            continue;
        };
        if i + LOG_FORMAT_FIELDS > tokens.len() {
            return Err(Error::Parse("file history: truncated commit record".into()));
        }
        let mut fields: Vec<String> = tokens[i..i + LOG_FORMAT_FIELDS].to_vec();
        fields[0] = first.to_string();
        let commit = commit_from_fields(&fields);
        i += LOG_FORMAT_FIELDS;

        // Name-status entries up to the next commit record.
        let mut change: Option<(String, Option<String>, ChangeStatus)> = None;
        while i < tokens.len() {
            let code = tokens[i].trim_start_matches('\n');
            if code.starts_with('\u{1}') {
                break;
            }
            if code.is_empty() {
                i += 1;
                continue;
            }
            let status = ChangeStatus::parse(code);
            let two = code.starts_with('R') || code.starts_with('C');
            let (old, new) = if two {
                let old = tokens.get(i + 1).cloned();
                let new = tokens.get(i + 2).cloned().unwrap_or_default();
                i += 3;
                (old, new)
            } else {
                let new = tokens.get(i + 1).cloned().unwrap_or_default();
                i += 2;
                (None, new)
            };
            if change.is_none() {
                change = Some((new, old, status));
            }
        }
        let (file, old_path, status) =
            change.unwrap_or_else(|| (current.clone(), None, ChangeStatus::Modified));
        if !is_dir {
            current = old_path.clone().unwrap_or_else(|| file.clone());
        }
        entries.push(FileHistoryEntry {
            commit,
            path: file,
            old_path,
            status,
        });
    }
    Ok(entries)
}

/// One entry of a reflog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReflogEntry {
    /// Selector such as `HEAD@{2}`.
    pub selector: String,
    /// `n` in the selector; 0 is the newest entry.
    pub index: usize,
    /// Value of the ref after this update.
    pub new_oid: Oid,
    /// Value before this update, taken from the next older entry (all zeros
    /// for the oldest entry, e.g. branch creation).
    pub old_oid: Oid,
    /// Reflog message, e.g. `reset: moving to HEAD~1` or `commit: subject`.
    pub message: String,
    /// Who made the update and when (unix seconds).
    pub committer: Signature,
    /// Subject of the commit at `new_oid`.
    pub commit_subject: String,
}

impl ReflogEntry {
    /// When the update happened (unix seconds).
    pub fn time(&self) -> i64 {
        self.committer.time
    }
}

/// Reflog of `refname` (`HEAD`, `main`, `refs/heads/x`...), newest first.
/// Empty when the ref does not exist or has no reflog.
pub fn reflog(repo: &Repo, refname: &str, limit: Option<usize>) -> Result<Vec<ReflogEntry>> {
    if repo.rev_parse(refname)?.is_none() {
        return Ok(Vec::new());
    }
    let mut g = repo.read().args([
        "log",
        "-g",
        "-z",
        "--date=unix",
        "--no-color",
        "--format=%H%x00%gd%x00%gn%x00%ge%x00%gs%x00%s",
    ]);
    if let Some(n) = limit {
        // One extra entry to know the old value of the last one returned.
        g = g.arg(format!("--max-count={}", n + 1));
    }
    let out = g.arg(refname).arg("--").output()?;
    if !out.success() {
        // A ref without a reflog file.
        if out.stderr.contains("no reflog") || out.stderr.contains("does not have any commits") {
            return Ok(Vec::new());
        }
        return Err(Error::Git {
            args: format!("log -g {refname}"),
            code: out.code,
            stderr: out.stderr,
            stdout: String::new(),
        });
    }
    let fields = nul_fields(&out.stdout);
    if !fields.len().is_multiple_of(6) {
        return Err(Error::Parse(format!("reflog: {} fields", fields.len())));
    }
    let recs: Vec<&[String]> = fields.chunks(6).collect();
    let mut entries = Vec::with_capacity(recs.len());
    for (index, f) in recs.iter().enumerate() {
        let new_oid = Oid::from(f[0].as_str());
        let old_oid = match recs.get(index + 1) {
            Some(next) => Oid::from(next[0].as_str()),
            None => Oid("0".repeat(new_oid.0.len().max(40))),
        };
        // With --date=unix the selector reads `ref@{<unix time>}`.
        let time = f[1]
            .rsplit_once("@{")
            .map(|(_, t)| parse_i64(t.trim_end_matches('}')))
            .unwrap_or(0);
        entries.push(ReflogEntry {
            selector: format!("{refname}@{{{index}}}"),
            index,
            new_oid,
            old_oid,
            message: f[4].clone(),
            committer: Signature {
                name: f[2].clone(),
                email: f[3].clone(),
                time,
            },
            commit_subject: f[5].clone(),
        });
    }
    if let Some(n) = limit {
        entries.truncate(n);
    }
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{TestRepo, test_env};

    #[test]
    fn history_across_all_refs() {
        let t = TestRepo::new();
        t.commit("create", &[("f.txt", "1\n")]);
        t.git(&["switch", "-q", "-c", "side"]);
        t.commit("side edit", &[("f.txt", "1\nside\n")]);
        t.git(&["tag", "v-side"]);
        t.git(&["switch", "-q", "main"]);
        t.commit("main edit", &[("f.txt", "main\n1\n")]);
        // A stash touching the file must not show up.
        t.write("f.txt", "stashed\n");
        t.git(&["stash", "push", "-q"]);

        let subjects = |h: Vec<FileHistoryEntry>| -> Vec<String> {
            h.into_iter().map(|e| e.commit.subject).collect()
        };
        let head_only = file_history(&t.repo, "f.txt", None).unwrap();
        assert_eq!(subjects(head_only), vec!["main edit", "create"]);

        let all = FileHistoryOptions {
            limit: None,
            all_refs: true,
        };
        let mut got = subjects(file_history_with(&t.repo, "f.txt", &all).unwrap());
        got.sort();
        assert_eq!(got, vec!["create", "main edit", "side edit"]);
        let limited = FileHistoryOptions {
            limit: Some(2),
            all_refs: true,
        };
        assert_eq!(
            file_history_with(&t.repo, "f.txt", &limited).unwrap().len(),
            2
        );
        assert_eq!(
            file_history_with(&t.repo, "f.txt", &FileHistoryOptions::default())
                .unwrap()
                .len(),
            2
        );

        // On an unborn (orphan) branch only the all-refs walk finds anything.
        t.git(&["switch", "-q", "--orphan", "fresh"]);
        assert!(file_history(&t.repo, "f.txt", None).unwrap().is_empty());
        assert_eq!(file_history_with(&t.repo, "f.txt", &all).unwrap().len(), 3);
        let empty = TestRepo::new();
        assert!(
            file_history_with(&empty.repo, "f.txt", &all)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn follows_renames() {
        let t = TestRepo::new();
        let body = "line one\nline two\nline three\nline four\n";
        t.commit("create", &[("old name.txt", body), ("other", "x")]);
        t.commit("edit", &[("old name.txt", &format!("{body}five\n"))]);
        t.commit("unrelated", &[("other", "y")]);
        std::fs::create_dir_all(t.path().join("dir")).unwrap();
        t.git(&["mv", "old name.txt", "dir/new ü.txt"]);
        t.git(&["commit", "-q", "-m", "rename"]);
        t.commit(
            "edit again",
            &[("dir/new ü.txt", &format!("{body}five\nsix\n"))],
        );

        let h = file_history(&t.repo, "dir/new ü.txt", None).unwrap();
        let summary: Vec<_> = h
            .iter()
            .map(|e| {
                (
                    e.commit.subject.as_str(),
                    e.path.as_str(),
                    e.status.letter(),
                )
            })
            .collect();
        assert_eq!(
            summary,
            vec![
                ("edit again", "dir/new ü.txt", 'M'),
                ("rename", "dir/new ü.txt", 'R'),
                ("edit", "old name.txt", 'M'),
                ("create", "old name.txt", 'A'),
            ]
        );
        assert_eq!(h[1].old_path.as_deref(), Some("old name.txt"));
        assert!(h[0].commit.refs.iter().any(|r| r.name == "main"));

        let limited = file_history(&t.repo, "dir/new ü.txt", Some(2)).unwrap();
        assert_eq!(limited.len(), 2);

        let dir = file_history(&t.repo, "dir", None).unwrap();
        assert_eq!(
            dir.iter()
                .map(|e| e.commit.subject.as_str())
                .collect::<Vec<_>>(),
            vec!["edit again", "rename"]
        );

        assert!(
            file_history(&t.repo, "missing.txt", None)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn history_through_merge_and_unborn() {
        let t = TestRepo::new();
        assert!(file_history(&t.repo, "a", None).unwrap().is_empty());
        t.commit("base", &[("f", "1\n2\n3\n")]);
        t.git(&["checkout", "-q", "-b", "side"]);
        t.commit("side edit", &[("f", "1\n2\n3\nside\n")]);
        t.git(&["checkout", "-q", "main"]);
        t.commit("main edit", &[("f", "main\n1\n2\n3\n")]);
        t.git(&["merge", "-q", "--no-edit", "side"]);
        let h = file_history(&t.repo, "f", None).unwrap();
        let subjects: Vec<_> = h.iter().map(|e| e.commit.subject.as_str()).collect();
        assert!(
            subjects.contains(&"side edit")
                && subjects.contains(&"main edit")
                && subjects.contains(&"base")
        );
        let merge = h
            .iter()
            .find(|e| e.commit.is_merge())
            .expect("merge listed");
        assert_eq!(merge.status, ChangeStatus::Modified);
        assert_eq!(merge.path, "f");
    }

    #[test]
    fn reflog_recovers_reset_commits() {
        let t = TestRepo::new();
        let a = t.commit("a", &[("f", "1")]);
        let b = t.commit("b", &[("f", "2")]);
        test_env(t.repo.git())
            .args(["reset", "-q", "--hard", &a])
            .env("GIT_COMMITTER_DATE", "2026-02-01T00:00:00Z")
            .run()
            .unwrap();

        let log = reflog(&t.repo, "HEAD", None).unwrap();
        assert_eq!(log.len(), 3);
        assert_eq!(log[0].selector, "HEAD@{0}");
        assert_eq!(log[0].new_oid.0, a);
        assert_eq!(log[0].old_oid.0, b);
        assert!(
            log[0].message.starts_with("reset: moving to"),
            "{}",
            log[0].message
        );
        assert_eq!(log[0].time(), 1769904000);
        assert_eq!(log[0].committer.name, "Tester");
        assert_eq!(log[1].new_oid.0, b);
        assert_eq!(log[1].commit_subject, "b");
        assert_eq!(log[1].message, "commit: b");
        assert_eq!(log[2].old_oid.0, "0".repeat(40));
        assert_eq!(log[2].selector, "HEAD@{2}");

        let limited = reflog(&t.repo, "HEAD", Some(1)).unwrap();
        assert_eq!(limited.len(), 1);
        assert_eq!(limited[0].old_oid.0, b);

        let main = reflog(&t.repo, "main", None).unwrap();
        assert_eq!(main.len(), 3);
        assert_eq!(main[0].selector, "main@{0}");

        // A deleted branch's tip is still in HEAD's reflog.
        t.git(&["checkout", "-q", "-b", "tmp"]);
        let lost = t.commit("lost work", &[("f", "lost")]);
        t.git(&["checkout", "-q", "main"]);
        t.git(&["branch", "-q", "-D", "tmp"]);
        assert!(reflog(&t.repo, "tmp", None).unwrap().is_empty());
        let head = reflog(&t.repo, "HEAD", None).unwrap();
        assert!(
            head.iter()
                .any(|e| e.new_oid.0 == lost && e.commit_subject == "lost work")
        );
    }

    #[test]
    fn reflog_of_unborn_and_reflogless_refs() {
        let t = TestRepo::new();
        assert!(reflog(&t.repo, "HEAD", None).unwrap().is_empty());
        let a = t.commit("a", &[("f", "1")]);
        t.git(&["update-ref", "--no-deref", "refs/heads/nolog", &a]);
        std::fs::remove_file(t.repo.common_dir.join("logs/refs/heads/nolog")).ok();
        assert!(reflog(&t.repo, "nolog", None).unwrap().is_empty());
    }
}
