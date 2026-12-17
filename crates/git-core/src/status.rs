//! Working tree status, parsed from `git status --porcelain=v2 -z --branch`.

use crate::error::{Error, Result};
use crate::repo::Repo;
use crate::types::Oid;

/// Options for [`status`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StatusOptions {
    /// Also report ignored files (`--ignored=matching`).
    pub include_ignored: bool,
}

/// State of one side (index or worktree) of a status entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FileState {
    /// No change on this side.
    Unmodified,
    /// Content (or mode) changed.
    Modified,
    /// Newly added.
    Added,
    /// Deleted.
    Deleted,
    /// Renamed (index side only).
    Renamed,
    /// Copied (index side only).
    Copied,
    /// File type changed (e.g. regular file to symlink).
    TypeChanged,
    /// Not tracked by git.
    Untracked,
    /// Ignored by `.gitignore` / excludes.
    Ignored,
}

impl FileState {
    fn from_code(c: u8) -> Result<Self> {
        Ok(match c {
            b'.' => FileState::Unmodified,
            b'M' => FileState::Modified,
            b'A' => FileState::Added,
            b'D' => FileState::Deleted,
            b'R' => FileState::Renamed,
            b'C' => FileState::Copied,
            b'T' => FileState::TypeChanged,
            b'?' => FileState::Untracked,
            b'!' => FileState::Ignored,
            // Unmerged sides are reported through `ConflictKind`.
            b'U' => FileState::Modified,
            other => {
                return Err(Error::Parse(format!(
                    "unknown status code {:?}",
                    other as char
                )));
            }
        })
    }
}

/// Kind of an unmerged (conflicted) entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ConflictKind {
    /// `UU`: both sides modified.
    BothModified,
    /// `AA`: both sides added.
    BothAdded,
    /// `DD`: both sides deleted.
    BothDeleted,
    /// `AU`: added by us.
    AddedByUs,
    /// `UA`: added by them.
    AddedByThem,
    /// `DU`: deleted by us.
    DeletedByUs,
    /// `UD`: deleted by them.
    DeletedByThem,
}

impl ConflictKind {
    fn from_xy(xy: &[u8]) -> Result<Self> {
        Ok(match xy {
            b"UU" => ConflictKind::BothModified,
            b"AA" => ConflictKind::BothAdded,
            b"DD" => ConflictKind::BothDeleted,
            b"AU" => ConflictKind::AddedByUs,
            b"UA" => ConflictKind::AddedByThem,
            b"DU" => ConflictKind::DeletedByUs,
            b"UD" => ConflictKind::DeletedByThem,
            _ => {
                return Err(Error::Parse(format!(
                    "unknown conflict code {}",
                    String::from_utf8_lossy(xy)
                )));
            }
        })
    }
}

/// Submodule state flags from porcelain v2 (`S<c><m><u>`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SubmoduleState {
    /// The submodule's checked-out commit differs from the recorded one.
    pub commit_changed: bool,
    /// The submodule has tracked modifications.
    pub modified: bool,
    /// The submodule has untracked files.
    pub untracked: bool,
}

/// One changed / untracked / ignored path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusEntry {
    /// Path relative to the worktree root (current name for renames).
    pub path: String,
    /// Original path for renames and copies.
    pub orig_path: Option<String>,
    /// State of the index relative to HEAD.
    pub index: FileState,
    /// State of the worktree relative to the index.
    pub worktree: FileState,
    /// Set when the entry is a submodule.
    pub submodule: Option<SubmoduleState>,
    /// Set for unmerged entries.
    pub conflict: Option<ConflictKind>,
    /// Rename/copy similarity score (0-100) when applicable.
    pub score: Option<u8>,
}

impl StatusEntry {
    /// True when the entry is a submodule.
    pub fn is_submodule(&self) -> bool {
        self.submodule.is_some()
    }
    /// True when the index differs from HEAD (not counting conflicts).
    pub fn is_staged(&self) -> bool {
        self.conflict.is_none()
            && !matches!(
                self.index,
                FileState::Unmodified | FileState::Untracked | FileState::Ignored
            )
    }
    /// True when the worktree differs from the index, untracked files included.
    pub fn is_unstaged(&self) -> bool {
        self.conflict.is_none()
            && !matches!(self.worktree, FileState::Unmodified | FileState::Ignored)
    }
}

/// Branch information from the `# branch.*` headers.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BranchStatus {
    /// Current commit; None when HEAD is unborn.
    pub oid: Option<Oid>,
    /// Current branch name; None when detached.
    pub head: Option<String>,
    /// True when HEAD is detached.
    pub detached: bool,
    /// Upstream branch (e.g. `origin/main`), if configured.
    pub upstream: Option<String>,
    /// Commits ahead of upstream.
    pub ahead: u32,
    /// Commits behind upstream.
    pub behind: u32,
}

/// Result of [`status`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Status {
    /// Branch header.
    pub branch: BranchStatus,
    /// All entries in git's order.
    pub entries: Vec<StatusEntry>,
}

impl Status {
    /// Entries with staged changes (index differs from HEAD), excluding conflicts.
    pub fn staged(&self) -> Vec<&StatusEntry> {
        self.entries.iter().filter(|e| e.is_staged()).collect()
    }
    /// Entries with unstaged changes, untracked files included, excluding conflicts.
    pub fn unstaged(&self) -> Vec<&StatusEntry> {
        self.entries.iter().filter(|e| e.is_unstaged()).collect()
    }
    /// Unmerged entries.
    pub fn conflicted(&self) -> Vec<&StatusEntry> {
        self.entries
            .iter()
            .filter(|e| e.conflict.is_some())
            .collect()
    }
    /// Untracked entries.
    pub fn untracked(&self) -> Vec<&StatusEntry> {
        self.entries
            .iter()
            .filter(|e| e.worktree == FileState::Untracked)
            .collect()
    }
    /// Ignored entries (only present with `include_ignored`).
    pub fn ignored(&self) -> Vec<&StatusEntry> {
        self.entries
            .iter()
            .filter(|e| e.worktree == FileState::Ignored)
            .collect()
    }
    /// True when nothing is staged, modified, untracked or conflicted.
    pub fn is_clean(&self) -> bool {
        self.entries
            .iter()
            .all(|e| e.worktree == FileState::Ignored)
    }
}

/// Reads the working tree status.
pub fn status(repo: &Repo, opts: &StatusOptions) -> Result<Status> {
    let mut g = repo.read().args([
        "status",
        "--porcelain=v2",
        "-z",
        "--branch",
        "--untracked-files=all",
        "--renames",
    ]);
    if opts.include_ignored {
        g = g.arg("--ignored=matching");
    } else {
        g = g.arg("--ignored=no");
    }
    let out = g.run_bytes()?;
    parse_status(&out)
}

fn lossy(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

/// Splits `s` into at most `n` space-separated fields (the last keeps spaces).
fn fields(s: &[u8], n: usize) -> Result<Vec<&[u8]>> {
    let v: Vec<&[u8]> = s.splitn(n, |&b| b == b' ').collect();
    if v.len() != n {
        return Err(Error::Parse(format!(
            "malformed status record: {}",
            lossy(s)
        )));
    }
    Ok(v)
}

fn parse_sub(f: &[u8]) -> Option<SubmoduleState> {
    if f.first() != Some(&b'S') || f.len() < 4 {
        return None;
    }
    Some(SubmoduleState {
        commit_changed: f[1] == b'C',
        modified: f[2] == b'M',
        untracked: f[3] == b'U',
    })
}

/// Parses raw `--porcelain=v2 -z --branch` output.
pub fn parse_status(out: &[u8]) -> Result<Status> {
    let mut st = Status::default();
    let mut recs = out.split(|&b| b == 0).peekable();
    while let Some(rec) = recs.next() {
        if rec.is_empty() {
            continue;
        }
        match rec[0] {
            b'#' => parse_header(rec, &mut st.branch),
            b'1' => {
                let f = fields(rec, 9)?;
                let xy = f[1];
                if xy.len() != 2 {
                    return Err(Error::Parse(format!("bad XY in {}", lossy(rec))));
                }
                st.entries.push(StatusEntry {
                    path: lossy(f[8]),
                    orig_path: None,
                    index: FileState::from_code(xy[0])?,
                    worktree: FileState::from_code(xy[1])?,
                    submodule: parse_sub(f[2]),
                    conflict: None,
                    score: None,
                });
            }
            b'2' => {
                let f = fields(rec, 10)?;
                let xy = f[1];
                if xy.len() != 2 {
                    return Err(Error::Parse(format!("bad XY in {}", lossy(rec))));
                }
                let score = std::str::from_utf8(&f[8][1.min(f[8].len())..])
                    .ok()
                    .and_then(|s| s.parse().ok());
                let orig = recs
                    .next()
                    .ok_or_else(|| Error::Parse("missing rename origin".into()))?;
                st.entries.push(StatusEntry {
                    path: lossy(f[9]),
                    orig_path: Some(lossy(orig)),
                    index: FileState::from_code(xy[0])?,
                    worktree: FileState::from_code(xy[1])?,
                    submodule: parse_sub(f[2]),
                    conflict: None,
                    score,
                });
            }
            b'u' => {
                let f = fields(rec, 11)?;
                st.entries.push(StatusEntry {
                    path: lossy(f[10]),
                    orig_path: None,
                    index: FileState::Modified,
                    worktree: FileState::Modified,
                    submodule: parse_sub(f[2]),
                    conflict: Some(ConflictKind::from_xy(f[1])?),
                    score: None,
                });
            }
            b'?' | b'!' => {
                let path = rec
                    .get(2..)
                    .ok_or_else(|| Error::Parse("short record".into()))?;
                let state = if rec[0] == b'?' {
                    FileState::Untracked
                } else {
                    FileState::Ignored
                };
                st.entries.push(StatusEntry {
                    path: lossy(path),
                    orig_path: None,
                    index: state,
                    worktree: state,
                    submodule: None,
                    conflict: None,
                    score: None,
                });
            }
            _ => {
                return Err(Error::Parse(format!(
                    "unknown status record: {}",
                    lossy(rec)
                )));
            }
        }
    }
    Ok(st)
}

fn parse_header(rec: &[u8], b: &mut BranchStatus) {
    let s = lossy(rec);
    let Some(rest) = s.strip_prefix("# ") else {
        return;
    };
    let (key, val) = rest.split_once(' ').unwrap_or((rest, ""));
    match key {
        "branch.oid" => {
            b.oid = if val == "(initial)" {
                None
            } else {
                Some(Oid::from(val))
            }
        }
        "branch.head" => {
            if val == "(detached)" {
                b.detached = true;
                b.head = None;
            } else {
                b.head = Some(val.to_string());
            }
        }
        "branch.upstream" => b.upstream = Some(val.to_string()),
        "branch.ab" => {
            for part in val.split(' ') {
                if let Some(n) = part.strip_prefix('+') {
                    b.ahead = n.parse().unwrap_or(0);
                } else if let Some(n) = part.strip_prefix('-') {
                    b.behind = n.parse().unwrap_or(0);
                }
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TestRepo;

    fn st(t: &TestRepo) -> Status {
        status(&t.repo, &StatusOptions::default()).unwrap()
    }

    fn find<'a>(s: &'a Status, p: &str) -> &'a StatusEntry {
        s.entries
            .iter()
            .find(|e| e.path == p)
            .unwrap_or_else(|| panic!("no entry {p}: {:?}", s.entries))
    }

    #[test]
    fn unborn_repo() {
        let t = TestRepo::new();
        let s = st(&t);
        assert_eq!(s.branch.oid, None);
        assert_eq!(s.branch.head.as_deref(), Some("main"));
        assert!(!s.branch.detached);
        assert!(s.is_clean());

        t.write("a.txt", "a\n");
        t.git(&["add", "a.txt"]);
        t.write("b.txt", "b\n");
        let s = st(&t);
        assert!(!s.is_clean());
        let a = find(&s, "a.txt");
        assert_eq!(
            (a.index, a.worktree),
            (FileState::Added, FileState::Unmodified)
        );
        let b = find(&s, "b.txt");
        assert_eq!(b.worktree, FileState::Untracked);
        assert_eq!(s.staged().len(), 1);
        assert_eq!(s.unstaged().len(), 1);
    }

    /// Unix only: uses file names Windows doesn't allow (`*`, `"`, `:`, tabs).
    #[cfg(unix)]
    #[test]
    fn modified_deleted_untracked_with_odd_names() {
        let t = TestRepo::new();
        t.commit(
            "init",
            &[("a.txt", "1\n"), ("del.txt", "x\n"), ("sp ace.txt", "s\n")],
        );
        t.write("a.txt", "2\n");
        std::fs::remove_file(t.path().join("del.txt")).unwrap();
        t.write("sp ace.txt", "changed\n");
        t.git(&["add", "sp ace.txt"]);
        t.write("dir/ünï cødé \"q\".txt", "u\n");
        let s = st(&t);
        assert!(s.branch.oid.is_some());
        assert_eq!(find(&s, "a.txt").worktree, FileState::Modified);
        assert_eq!(find(&s, "del.txt").worktree, FileState::Deleted);
        let sp = find(&s, "sp ace.txt");
        assert_eq!(
            (sp.index, sp.worktree),
            (FileState::Modified, FileState::Unmodified)
        );
        assert_eq!(
            find(&s, "dir/ünï cødé \"q\".txt").worktree,
            FileState::Untracked
        );
        assert_eq!(s.untracked().len(), 1);
        assert_eq!(s.staged().len(), 1);
        assert_eq!(s.unstaged().len(), 3);
        assert!(s.conflicted().is_empty());
    }

    #[test]
    fn staged_rename() {
        let t = TestRepo::new();
        t.commit("init", &[("old name.txt", "hello world\nline2\nline3\n")]);
        t.git(&["mv", "old name.txt", "new name.txt"]);
        let s = st(&t);
        let e = find(&s, "new name.txt");
        assert_eq!(e.index, FileState::Renamed);
        assert_eq!(e.orig_path.as_deref(), Some("old name.txt"));
        assert_eq!(e.score, Some(100));
        assert_eq!(s.entries.len(), 1);
    }

    #[test]
    fn ignored_only_when_asked() {
        let t = TestRepo::new();
        t.commit("init", &[(".gitignore", "*.log\n")]);
        t.write("x.log", "l\n");
        assert!(st(&t).is_clean());
        let s = status(
            &t.repo,
            &StatusOptions {
                include_ignored: true,
            },
        )
        .unwrap();
        assert_eq!(find(&s, "x.log").worktree, FileState::Ignored);
        assert_eq!(s.ignored().len(), 1);
        assert!(s.is_clean());
    }

    #[test]
    fn detached_and_upstream() {
        let t = TestRepo::new();
        let c1 = t.commit("one", &[("a", "1\n")]);
        t.add_bare_origin();
        t.git(&["push", "-q", "-u", "origin", "main"]);
        t.commit("two", &[("a", "2\n")]);
        t.commit("three", &[("a", "3\n")]);
        let s = st(&t);
        assert_eq!(s.branch.upstream.as_deref(), Some("origin/main"));
        assert_eq!((s.branch.ahead, s.branch.behind), (2, 0));
        t.git(&["checkout", "-q", "--detach", &c1]);
        let s = st(&t);
        assert!(s.branch.detached);
        assert_eq!(s.branch.head, None);
        assert_eq!(s.branch.oid.unwrap().as_str(), c1);
    }

    #[test]
    fn conflicts() {
        let t = TestRepo::new();
        t.commit("base", &[("both.txt", "base\n"), ("deleted.txt", "d\n")]);
        t.git(&["checkout", "-q", "-b", "other"]);
        t.commit(
            "theirs",
            &[
                ("both.txt", "theirs\n"),
                ("added.txt", "theirs\n"),
                ("deleted.txt", "changed\n"),
            ],
        );
        t.git(&["checkout", "-q", "main"]);
        t.write("added.txt", "ours\n");
        t.write("both.txt", "ours\n");
        std::fs::remove_file(t.path().join("deleted.txt")).unwrap();
        t.git(&["add", "-A"]);
        t.git(&["commit", "-q", "-m", "ours"]);
        let out = crate::cli::Git::new(t.path())
            .args(["merge", "other"])
            .output()
            .unwrap();
        assert!(!out.success());
        let s = st(&t);
        assert_eq!(
            find(&s, "both.txt").conflict,
            Some(ConflictKind::BothModified)
        );
        assert_eq!(
            find(&s, "added.txt").conflict,
            Some(ConflictKind::BothAdded)
        );
        assert_eq!(
            find(&s, "deleted.txt").conflict,
            Some(ConflictKind::DeletedByUs)
        );
        assert_eq!(s.conflicted().len(), 3);
        assert!(s.staged().is_empty());
        assert!(!s.is_clean());
    }

    #[test]
    fn type_change_and_parse_samples() {
        let raw = b"# branch.oid (initial)\0# branch.head (detached)\0\
1 .T N... 100644 100644 120000 aaaa bbbb link\0\
1 A. SC.U 000000 160000 160000 0000 cccc sub\0\
u DD N... 100644 000000 000000 000000 a b c gone file\0\
? new file\0";
        let s = parse_status(raw).unwrap();
        assert!(s.branch.detached);
        assert_eq!(s.branch.oid, None);
        assert_eq!(s.entries[0].worktree, FileState::TypeChanged);
        let sub = s.entries[1].submodule.unwrap();
        assert!(sub.commit_changed && !sub.modified && sub.untracked);
        assert_eq!(s.entries[2].conflict, Some(ConflictKind::BothDeleted));
        assert_eq!(s.entries[2].path, "gone file");
        assert_eq!(s.entries[3].path, "new file");
    }
}
