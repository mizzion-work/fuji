//! Line-by-line authorship from `git blame --porcelain`.

use std::collections::HashMap;

use crate::error::{Error, Result};
use crate::repo::Repo;
use crate::types::{Oid, Signature};

/// The commit before the blamed one touched these lines (for "blame parent").
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlamePrevious {
    /// The parent commit.
    pub oid: Oid,
    /// The file's path in that commit.
    pub path: String,
}

/// A run of consecutive lines last changed by the same commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlameHunk {
    /// Index of this hunk in [`Blame::hunks`].
    pub id: usize,
    /// Commit that last changed the lines (all zeros when uncommitted).
    pub oid: Oid,
    /// The lines are not committed yet (working-tree blame).
    pub uncommitted: bool,
    /// The commit is a boundary (root commit or edge of a limited range).
    pub boundary: bool,
    /// Author of the commit.
    pub author: Signature,
    /// Committer of the commit.
    pub committer: Signature,
    /// Commit subject.
    pub summary: String,
    /// Path of the file in that commit (differs after a rename).
    pub orig_path: String,
    /// First line number in `orig_path` at that commit (1-based).
    pub orig_start: u32,
    /// First line number in the blamed file (1-based).
    pub final_start: u32,
    /// Number of lines.
    pub lines: u32,
    /// The commit's parent that had these lines before, if any.
    pub previous: Option<BlamePrevious>,
}

/// One line of the blamed file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlameLine {
    /// Line number in the blamed file (1-based).
    pub line: u32,
    /// Line number in the hunk's `orig_path` at the hunk's commit (1-based).
    pub orig_line: u32,
    /// Text without the line ending (`\r\n` and `\n` both stripped).
    pub content: String,
    /// Index into [`Blame::hunks`].
    pub hunk: usize,
}

/// Blame of a whole file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Blame {
    /// The path that was blamed.
    pub path: String,
    /// Every line in order.
    pub lines: Vec<BlameLine>,
    /// Hunks in file order.
    pub hunks: Vec<BlameHunk>,
}

impl Blame {
    /// The hunk owning 1-based line `line`.
    pub fn hunk_for_line(&self, line: u32) -> Option<&BlameHunk> {
        let l = self.lines.get(line.checked_sub(1)? as usize)?;
        self.hunks.get(l.hunk)
    }
}

/// Blames `path` at `rev`, or the working-tree file (including uncommitted
/// lines, marked [`BlameHunk::uncommitted`]) when `rev` is `None`.
pub fn blame(repo: &Repo, path: &str, rev: Option<&str>) -> Result<Blame> {
    let mut g = repo.read().args(["blame", "--porcelain"]);
    if let Some(r) = rev {
        g = g.arg(r);
    }
    let raw = g.arg("--").arg(path).run_bytes()?;
    let (lines, hunks) = parse_porcelain(&raw)?;
    Ok(Blame {
        path: path.to_string(),
        lines,
        hunks,
    })
}

#[derive(Default, Clone)]
struct CommitInfo {
    author: String,
    author_mail: String,
    author_time: i64,
    committer: String,
    committer_mail: String,
    committer_time: i64,
    summary: String,
    boundary: bool,
    previous: Option<BlamePrevious>,
    filename: String,
}

fn strip_mail(s: &str) -> String {
    s.trim()
        .trim_start_matches('<')
        .trim_end_matches('>')
        .to_string()
}

fn parse_porcelain(raw: &[u8]) -> Result<(Vec<BlameLine>, Vec<BlameHunk>)> {
    let mut infos: HashMap<String, CommitInfo> = HashMap::new();
    // Per hunk: oid, group filename (if given), orig_start, final_start, count.
    let mut groups: Vec<(String, Option<String>, u32, u32, u32)> = Vec::new();
    let mut lines = Vec::new();
    let mut current: Option<(String, u32, u32)> = None;

    let mut rest = raw;
    while !rest.is_empty() {
        let (line, next) = match rest.iter().position(|&b| b == b'\n') {
            Some(p) => (&rest[..p], &rest[p + 1..]),
            None => (rest, &rest[rest.len()..]),
        };
        rest = next;
        if let Some(content) = line.strip_prefix(b"\t") {
            let (_, orig, fin) = current
                .take()
                .ok_or_else(|| Error::Parse("blame: content before header".into()))?;
            let content = content.strip_suffix(b"\r").unwrap_or(content);
            lines.push(BlameLine {
                line: fin,
                orig_line: orig,
                content: String::from_utf8_lossy(content).into_owned(),
                hunk: groups.len().saturating_sub(1),
            });
            continue;
        }
        let text = String::from_utf8_lossy(line);
        if current.is_none() {
            // Header: <oid> <orig line> <final line> [<lines in group>]
            let mut parts = text.split(' ');
            let (Some(oid), Some(orig), Some(fin)) = (parts.next(), parts.next(), parts.next())
            else {
                if text.is_empty() {
                    continue;
                }
                return Err(Error::Parse(format!("blame: bad header {text:?}")));
            };
            let orig: u32 = orig
                .parse()
                .map_err(|_| Error::Parse(format!("blame: bad header {text:?}")))?;
            let fin: u32 = fin
                .parse()
                .map_err(|_| Error::Parse(format!("blame: bad header {text:?}")))?;
            if let Some(count) = parts.next() {
                let count = count.parse().unwrap_or(1);
                groups.push((oid.to_string(), None, orig, fin, count));
                infos.entry(oid.to_string()).or_default();
            }
            current = Some((oid.to_string(), orig, fin));
            continue;
        }
        let oid = &current.as_ref().unwrap().0;
        let info = infos.entry(oid.clone()).or_default();
        let (key, value) = text.split_once(' ').unwrap_or((&text, ""));
        match key {
            "author" => info.author = value.to_string(),
            "author-mail" => info.author_mail = strip_mail(value),
            "author-time" => info.author_time = value.trim().parse().unwrap_or(0),
            "committer" => info.committer = value.to_string(),
            "committer-mail" => info.committer_mail = strip_mail(value),
            "committer-time" => info.committer_time = value.trim().parse().unwrap_or(0),
            "summary" => info.summary = value.to_string(),
            "boundary" => info.boundary = true,
            "previous" => {
                if let Some((o, p)) = value.split_once(' ') {
                    info.previous = Some(BlamePrevious {
                        oid: Oid::from(o),
                        path: p.to_string(),
                    });
                }
            }
            "filename" => {
                info.filename = value.to_string();
                if let Some(g) = groups.last_mut().filter(|g| &g.0 == oid) {
                    g.1 = Some(value.to_string());
                }
            }
            _ => {}
        }
    }

    let hunks = groups
        .into_iter()
        .enumerate()
        .map(|(id, (oid, filename, orig_start, final_start, count))| {
            let info = infos.get(&oid).cloned().unwrap_or_default();
            BlameHunk {
                id,
                uncommitted: oid.bytes().all(|b| b == b'0'),
                oid: Oid(oid),
                boundary: info.boundary,
                author: Signature {
                    name: info.author,
                    email: info.author_mail,
                    time: info.author_time,
                },
                committer: Signature {
                    name: info.committer,
                    email: info.committer_mail,
                    time: info.committer_time,
                },
                summary: info.summary,
                orig_path: filename.unwrap_or(info.filename),
                orig_start,
                final_start,
                lines: count,
                previous: info.previous,
            }
        })
        .collect();
    Ok((lines, hunks))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{TestRepo, test_env};

    fn commit_as(t: &TestRepo, name: &str, date: &str, msg: &str) -> String {
        t.git(&["add", "-A"]);
        test_env(t.repo.git())
            .env("GIT_AUTHOR_NAME", name)
            .env(
                "GIT_AUTHOR_EMAIL",
                format!("{}@example.com", name.to_lowercase()),
            )
            .env("GIT_AUTHOR_DATE", date)
            .args(["commit", "-q", "-m", msg])
            .run()
            .unwrap();
        t.git(&["rev-parse", "HEAD"]).trim().to_string()
    }

    #[test]
    fn blame_committed_and_uncommitted() {
        let t = TestRepo::new();
        t.write("my file.txt", "one\ntwo\nthree\n");
        let c1 = commit_as(&t, "Alice", "2026-01-01T00:00:00Z", "first");
        t.write("my file.txt", "one\nTWO\nthree\nfour\n");
        let c2 = commit_as(&t, "Bob", "2026-01-02T00:00:00Z", "second");

        let b = blame(&t.repo, "my file.txt", Some("HEAD")).unwrap();
        assert_eq!(b.lines.len(), 4);
        assert_eq!(
            b.lines
                .iter()
                .map(|l| l.content.as_str())
                .collect::<Vec<_>>(),
            vec!["one", "TWO", "three", "four"]
        );
        let owners: Vec<_> = b
            .lines
            .iter()
            .map(|l| b.hunks[l.hunk].oid.0.clone())
            .collect();
        assert_eq!(owners, vec![c1.clone(), c2.clone(), c1.clone(), c2.clone()]);
        assert_eq!(b.hunks.len(), 4);
        let h = b.hunk_for_line(2).unwrap();
        assert_eq!(h.author.name, "Bob");
        assert_eq!(h.author.email, "bob@example.com");
        assert_eq!(h.author.time, 1767312000);
        assert_eq!(h.summary, "second");
        assert_eq!(h.orig_path, "my file.txt");
        assert_eq!(h.final_start, 2);
        assert_eq!(h.lines, 1);
        assert_eq!(
            h.previous,
            Some(BlamePrevious {
                oid: Oid(c1.clone()),
                path: "my file.txt".into()
            })
        );
        let first = b.hunk_for_line(1).unwrap();
        assert!(first.boundary);
        assert_eq!(first.author.name, "Alice");
        assert_eq!(first.orig_path, "my file.txt");
        assert!(b.hunk_for_line(0).is_none() && b.hunk_for_line(5).is_none());
        assert!(b.hunks.iter().all(|h| !h.uncommitted));

        // Older revision.
        let old = blame(&t.repo, "my file.txt", Some(&c1)).unwrap();
        assert_eq!(old.lines.len(), 3);
        assert_eq!(old.hunks.len(), 1);
        assert_eq!(old.hunks[0].lines, 3);

        // Working tree with an uncommitted line.
        t.write("my file.txt", "one\nTWO\nthree\nfour\nfive (wip)\n");
        let w = blame(&t.repo, "my file.txt", None).unwrap();
        assert_eq!(w.lines.len(), 5);
        let last = w.hunk_for_line(5).unwrap();
        assert!(last.uncommitted);
        assert_eq!(last.oid.0, "0".repeat(40));
        assert_eq!(w.lines[4].content, "five (wip)");
        assert!(!w.hunk_for_line(4).unwrap().uncommitted);
    }

    #[test]
    fn blame_across_rename() {
        let t = TestRepo::new();
        t.write("old.rs", "fn a() {}\nfn b() {}\nfn c() {}\n");
        let c1 = commit_as(&t, "Alice", "2026-01-01T00:00:00Z", "create");
        std::fs::create_dir_all(t.path().join("src")).unwrap();
        t.git(&["mv", "old.rs", "src/new ü.rs"]);
        commit_as(&t, "Bob", "2026-01-02T00:00:00Z", "move");
        t.write(
            "src/new ü.rs",
            "fn a() {}\nfn b() {}\nfn c() {}\nfn d() {}\n",
        );
        let c3 = commit_as(&t, "Carol", "2026-01-03T00:00:00Z", "add d");
        let b = blame(&t.repo, "src/new ü.rs", None).unwrap();
        assert_eq!(b.lines.len(), 4);
        let h1 = b.hunk_for_line(1).unwrap();
        assert_eq!(h1.oid.0, c1);
        assert_eq!(h1.orig_path, "old.rs");
        assert_eq!(h1.lines, 3);
        let h4 = b.hunk_for_line(4).unwrap();
        assert_eq!(h4.oid.0, c3);
        assert_eq!(h4.orig_path, "src/new ü.rs");
        assert_eq!(b.lines[3].orig_line, 4);
    }

    #[test]
    fn blame_crlf_and_same_commit_in_several_hunks() {
        let t = TestRepo::new();
        t.write("win.txt", "a\r\nb\r\nc\r\n");
        let c1 = commit_as(&t, "Alice", "2026-01-01T00:00:00Z", "crlf");
        t.write("win.txt", "a\r\nB\r\nc\r\n");
        commit_as(&t, "Bob", "2026-01-02T00:00:00Z", "edit");
        let b = blame(&t.repo, "win.txt", Some("HEAD")).unwrap();
        assert_eq!(
            b.lines
                .iter()
                .map(|l| l.content.as_str())
                .collect::<Vec<_>>(),
            vec!["a", "B", "c"]
        );
        assert_eq!(b.hunks.len(), 3);
        assert_eq!(b.hunks[0].oid.0, c1);
        assert_eq!(b.hunks[2].oid.0, c1);
        // Details of a commit repeated in a later hunk are filled in too.
        assert_eq!(b.hunks[2].author.name, "Alice");
        assert_eq!(b.hunks[2].summary, "crlf");
        assert_eq!(b.hunks[2].orig_path, "win.txt");
        assert_eq!(
            b.lines.iter().map(|l| l.hunk).collect::<Vec<_>>(),
            vec![0, 1, 2]
        );
    }

    #[test]
    fn blame_errors() {
        let t = TestRepo::new();
        t.commit("a", &[("a", "1\n")]);
        assert!(blame(&t.repo, "nope.txt", None).is_err());
        assert!(blame(&t.repo, "a", Some("no-such-rev")).is_err());
        let empty = TestRepo::new();
        empty.write("x", "1\n");
        // Unborn repository: nothing to blame against.
        let r = blame(&empty.repo, "x", None);
        if let Ok(b) = r {
            assert!(b.hunks.iter().all(|h| h.uncommitted));
        }
    }
}
