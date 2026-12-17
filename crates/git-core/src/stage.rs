//! Staging, unstaging and discarding at file, hunk and line granularity,
//! plus adding ignore rules.
//!
//! Partial operations build a patch from a [`FileDiff`] and feed it to
//! `git apply` (`--cached` to stage, `--cached --reverse` to unstage,
//! `--reverse` to discard).

use std::collections::BTreeSet;

use crate::diff::{ChangeKind, FileDiff, Hunk, LineKind};
use crate::error::{Error, Result};
use crate::repo::Repo;

const NO_NEWLINE: &[u8] = b"\\ No newline at end of file\n";

fn nul_list(paths: &[String]) -> Vec<u8> {
    let mut v = Vec::new();
    for p in paths {
        v.extend_from_slice(p.as_bytes());
        v.push(0);
    }
    v
}

fn has_head(repo: &Repo) -> Result<bool> {
    Ok(repo.rev_parse("HEAD")?.is_some())
}

/// Stages the given paths (additions, modifications and deletions).
pub fn stage_paths(repo: &Repo, paths: &[String]) -> Result<()> {
    if paths.is_empty() {
        return Ok(());
    }
    repo.git()
        .env("GIT_LITERAL_PATHSPECS", "1")
        .args(["add", "-A", "--pathspec-from-file=-", "--pathspec-file-nul"])
        .stdin(nul_list(paths))
        .run()?;
    Ok(())
}

/// Unstages the given paths (resets their index entries to HEAD; works on an unborn HEAD).
pub fn unstage_paths(repo: &Repo, paths: &[String]) -> Result<()> {
    if paths.is_empty() {
        return Ok(());
    }
    let g = repo.git().env("GIT_LITERAL_PATHSPECS", "1");
    let g = if has_head(repo)? {
        g.args([
            "reset",
            "-q",
            "--pathspec-from-file=-",
            "--pathspec-file-nul",
            "HEAD",
        ])
    } else {
        g.args([
            "rm",
            "--cached",
            "-r",
            "-q",
            "--ignore-unmatch",
            "--pathspec-from-file=-",
            "--pathspec-file-nul",
        ])
    };
    g.stdin(nul_list(paths)).run()?;
    Ok(())
}

/// Stages every change in the worktree, untracked files included.
pub fn stage_all(repo: &Repo) -> Result<()> {
    repo.git().args(["add", "-A"]).run()?;
    Ok(())
}

/// Unstages everything (index back to HEAD, or empty on an unborn HEAD).
pub fn unstage_all(repo: &Repo) -> Result<()> {
    if has_head(repo)? {
        repo.git().args(["reset", "-q"]).run()?;
    } else {
        repo.git().args(["read-tree", "--empty"]).run()?;
    }
    Ok(())
}

/// Restores tracked files in the worktree from the index (drops unstaged changes).
pub fn discard_paths(repo: &Repo, paths: &[String]) -> Result<()> {
    if paths.is_empty() {
        return Ok(());
    }
    repo.git()
        .env("GIT_LITERAL_PATHSPECS", "1")
        .args([
            "restore",
            "-q",
            "--worktree",
            "--pathspec-from-file=-",
            "--pathspec-file-nul",
        ])
        .stdin(nul_list(paths))
        .run()?;
    Ok(())
}

/// Deletes untracked files / directories. Tracked and ignored files are left alone.
pub fn delete_untracked(repo: &Repo, paths: &[String]) -> Result<()> {
    if paths.is_empty() {
        return Ok(());
    }
    // `git clean` has no --pathspec-from-file: split long lists instead.
    for chunk in crate::cli::path_chunks(paths) {
        repo.git()
            .env("GIT_LITERAL_PATHSPECS", "1")
            .args(["clean", "-f", "-d", "-q", "--"])
            .args(chunk)
            .run()?;
    }
    Ok(())
}

/// Throws away both staged and unstaged changes to `paths`: index and
/// worktree go back to HEAD (`git restore --staged --worktree
/// --source=HEAD`). Files added in the index (not in HEAD) are removed from
/// the index and deleted from disk; staged deletions come back. Untracked
/// files are left alone (see [`delete_untracked`]); paths that are only
/// untracked are skipped rather than failing. On an unborn HEAD every
/// tracked file under `paths` is unstaged and deleted.
pub fn discard_all_changes(repo: &Repo, paths: &[String]) -> Result<()> {
    if paths.is_empty() {
        return Ok(());
    }
    if !has_head(repo)? {
        repo.git()
            .env("GIT_LITERAL_PATHSPECS", "1")
            .args(["rm", "-r", "-f", "-q", "--ignore-unmatch"])
            .args(["--pathspec-from-file=-", "--pathspec-file-nul"])
            .stdin(nul_list(paths))
            .run()?;
        return Ok(());
    }
    // `restore` fails on a pathspec that matches nothing in HEAD or the
    // index, so drop purely untracked paths first. `--with-tree=HEAD` also
    // lists files whose deletion is staged.
    let mut known: BTreeSet<String> = BTreeSet::new();
    for chunk in crate::cli::path_chunks(paths) {
        let out = repo
            .read()
            .env("GIT_LITERAL_PATHSPECS", "1")
            .args(["ls-files", "-z", "--cached", "--with-tree=HEAD", "--"])
            .args(chunk)
            .run_bytes()?;
        known.extend(
            out.split(|&b| b == 0)
                .filter(|f| !f.is_empty())
                .map(|f| String::from_utf8_lossy(f).into_owned()),
        );
    }
    let matches = |p: &str| {
        let p = p.trim_end_matches('/');
        if p.is_empty() || p == "." {
            return !known.is_empty();
        }
        if known.contains(p) {
            return true;
        }
        let dir = format!("{p}/");
        known
            .range(dir.clone()..)
            .next()
            .is_some_and(|k| k.starts_with(&dir))
    };
    let keep: Vec<&String> = paths.iter().filter(|p| matches(p)).collect();
    if keep.is_empty() {
        return Ok(());
    }
    repo.git()
        .env("GIT_LITERAL_PATHSPECS", "1")
        .args(["restore", "-q", "--staged", "--worktree", "--source=HEAD"])
        .args(["--pathspec-from-file=-", "--pathspec-file-nul"])
        .stdin(crate::cli::nul_join(&keep))
        .run()?;
    Ok(())
}

/// A set of selected lines of a [`FileDiff`], addressed by (hunk index, line index).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LineSelection {
    /// Individually selected (hunk index, line index) pairs.
    pub lines: BTreeSet<(usize, usize)>,
    /// Hunks selected as a whole.
    pub hunks: BTreeSet<usize>,
}

impl LineSelection {
    /// An empty selection.
    pub fn new() -> Self {
        Self::default()
    }
    /// Selects every line of hunk `i`.
    pub fn whole_hunk(i: usize) -> Self {
        let mut s = Self::new();
        s.hunks.insert(i);
        s
    }
    /// Selects the given (hunk, line) pairs.
    pub fn from_lines(lines: impl IntoIterator<Item = (usize, usize)>) -> Self {
        Self {
            lines: lines.into_iter().collect(),
            hunks: BTreeSet::new(),
        }
    }
    /// Adds one line.
    pub fn add_line(&mut self, hunk: usize, line: usize) {
        self.lines.insert((hunk, line));
    }
    /// Adds a whole hunk.
    pub fn add_hunk(&mut self, hunk: usize) {
        self.hunks.insert(hunk);
    }
    /// True when (hunk, line) is selected.
    pub fn contains(&self, hunk: usize, line: usize) -> bool {
        self.hunks.contains(&hunk) || self.lines.contains(&(hunk, line))
    }
    /// True when nothing is selected.
    pub fn is_empty(&self) -> bool {
        self.lines.is_empty() && self.hunks.is_empty()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Direction {
    /// Patch applied as-is (staging): unselected `+` dropped, unselected `-` kept as context.
    Forward,
    /// Patch applied with `--reverse`: unselected `+` kept as context, unselected `-` dropped.
    Reverse,
}

#[derive(Clone)]
struct PLine<'a> {
    kind: LineKind,
    bytes: &'a [u8],
    nonl: bool,
}

fn in_old(k: LineKind) -> bool {
    k != LineKind::Added
}
fn in_new(k: LineKind) -> bool {
    k != LineKind::Removed
}

/// Makes "no newline at end of file" markers consistent: only the last line
/// of each side may lack a newline. Only the side that isn't the preimage can
/// be affected, so the patch still applies.
fn fix_no_newline(lines: Vec<PLine<'_>>) -> Vec<PLine<'_>> {
    let last_old = lines.iter().rposition(|l| in_old(l.kind));
    let last_new = lines.iter().rposition(|l| in_new(l.kind));
    let mut out = Vec::with_capacity(lines.len() + 1);
    for (j, mut l) in lines.into_iter().enumerate() {
        if !l.nonl {
            out.push(l);
            continue;
        }
        let (lo, ln) = (Some(j) == last_old, Some(j) == last_new);
        match l.kind {
            LineKind::Removed => {
                l.nonl = lo;
                out.push(l);
            }
            LineKind::Added => {
                l.nonl = ln;
                out.push(l);
            }
            LineKind::Context => match (lo, ln) {
                (true, true) => out.push(l),
                (true, false) => {
                    out.push(PLine {
                        kind: LineKind::Removed,
                        bytes: l.bytes,
                        nonl: true,
                    });
                    out.push(PLine {
                        kind: LineKind::Added,
                        bytes: l.bytes,
                        nonl: false,
                    });
                }
                (false, true) => {
                    out.push(PLine {
                        kind: LineKind::Removed,
                        bytes: l.bytes,
                        nonl: false,
                    });
                    out.push(PLine {
                        kind: LineKind::Added,
                        bytes: l.bytes,
                        nonl: true,
                    });
                }
                (false, false) => {
                    l.nonl = false;
                    out.push(l);
                }
            },
        }
    }
    out
}

/// C-quotes a patch path when git would need it.
fn quote_path(prefix: &str, path: &str) -> String {
    let full = format!("{prefix}{path}");
    if !full
        .bytes()
        .any(|b| b == b'"' || b == b'\\' || b == b' ' || b < 0x20 || b == 0x7f)
    {
        return full;
    }
    let mut s = String::from("\"");
    for ch in full.chars() {
        match ch {
            '"' => s.push_str("\\\""),
            '\\' => s.push_str("\\\\"),
            '\n' => s.push_str("\\n"),
            '\t' => s.push_str("\\t"),
            '\r' => s.push_str("\\r"),
            c if (c as u32) < 0x20 || c as u32 == 0x7f => {
                s.push_str(&format!("\\{:03o}", c as u32))
            }
            c => s.push(c),
        }
    }
    s.push('"');
    s
}

fn check_patchable(file: &FileDiff) -> Result<()> {
    if file.binary {
        return Err(Error::Other(format!(
            "{}: binary files can't be staged by line",
            file.path()
        )));
    }
    if file.too_large {
        return Err(Error::Other(format!(
            "{}: file too large to stage by line",
            file.path()
        )));
    }
    if file.is_submodule {
        return Err(Error::Other(format!(
            "{}: submodules can't be staged by line",
            file.path()
        )));
    }
    Ok(())
}

/// Converts one hunk's lines for the selection.
///
/// Each change block (a run of `-` lines followed by a run of `+` lines) is
/// walked row by row, pairing the k-th removed line with the k-th added line
/// as in the side-by-side view. Unselected lines are converted (dropped or
/// turned into context) per direction. Within a row where one side became
/// context, the changed line is emitted first, so staging `-old`/`+new` of
/// one row replaces that line in place and an added line lands where the user
/// saw it.
fn convert_hunk<'a>(
    hi: usize,
    h: &'a Hunk,
    sel: &LineSelection,
    dir: Direction,
) -> (Vec<PLine<'a>>, bool) {
    let conv = |li: usize| -> Option<PLine<'a>> {
        let l = &h.lines[li];
        let kind = match (l.kind, sel.contains(hi, li), dir) {
            (LineKind::Context, _, _) => LineKind::Context,
            (k, true, _) => k,
            (LineKind::Added, false, Direction::Forward) => return None,
            (LineKind::Added, false, Direction::Reverse) => LineKind::Context,
            (LineKind::Removed, false, Direction::Forward) => LineKind::Context,
            (LineKind::Removed, false, Direction::Reverse) => return None,
        };
        Some(PLine {
            kind,
            bytes: l.bytes(),
            nonl: l.no_newline_at_eof,
        })
    };
    let lines = &h.lines;
    let mut out = Vec::with_capacity(lines.len());
    let mut i = 0;
    while i < lines.len() {
        if lines[i].kind == LineKind::Context {
            out.extend(conv(i));
            i += 1;
            continue;
        }
        let rs = i;
        while i < lines.len() && lines[i].kind == LineKind::Removed {
            i += 1;
        }
        let as_ = i;
        while i < lines.len() && lines[i].kind == LineKind::Added {
            i += 1;
        }
        let (nr, na) = (as_ - rs, i - as_);
        for k in 0..nr.max(na) {
            let old = if k < nr { conv(rs + k) } else { None };
            let new = if k < na { conv(as_ + k) } else { None };
            let new_first = match dir {
                Direction::Forward => old.as_ref().is_some_and(|o| o.kind == LineKind::Context),
                Direction::Reverse => false,
            };
            if new_first {
                out.extend(new);
                out.extend(old);
            } else {
                out.extend(old);
                out.extend(new);
            }
        }
    }
    let changed = out.iter().any(|l| l.kind != LineKind::Context);
    (out, changed)
}

/// Builds the patch for `sel`. None when the selection changes nothing.
fn build_patch(file: &FileDiff, sel: &LineSelection, dir: Direction) -> Option<Vec<u8>> {
    let full = file.hunks.iter().enumerate().all(|(hi, h)| {
        h.lines
            .iter()
            .enumerate()
            .all(|(li, l)| l.kind == LineKind::Context || sel.contains(hi, li))
    });
    let mut body = Vec::new();
    let mut delta: i64 = 0;
    for (hi, h) in file.hunks.iter().enumerate() {
        let (lines, changed) = convert_hunk(hi, h, sel, dir);
        if !changed {
            continue;
        }
        let lines = fix_no_newline(lines);
        let old_count = lines.iter().filter(|l| in_old(l.kind)).count() as i64;
        let new_count = lines.iter().filter(|l| in_new(l.kind)).count() as i64;
        let (old_start, new_start) = match dir {
            Direction::Forward => {
                let old_start = h.old_start as i64;
                let before = if old_count == 0 {
                    old_start
                } else {
                    old_start - 1
                };
                let nb = before + delta;
                (old_start, if new_count == 0 { nb } else { nb + 1 })
            }
            Direction::Reverse => {
                let new_start = h.new_start as i64;
                let before = if new_count == 0 {
                    new_start
                } else {
                    new_start - 1
                };
                let ob = before - delta;
                (if old_count == 0 { ob } else { ob + 1 }, new_start)
            }
        };
        delta += new_count - old_count;
        body.extend_from_slice(
            format!(
                "@@ -{},{} +{},{} @@\n",
                old_start.max(0),
                old_count,
                new_start.max(0),
                new_count
            )
            .as_bytes(),
        );
        for l in &lines {
            body.push(match l.kind {
                LineKind::Context => b' ',
                LineKind::Added => b'+',
                LineKind::Removed => b'-',
            });
            body.extend_from_slice(l.bytes);
            body.push(b'\n');
            if l.nonl {
                body.extend_from_slice(NO_NEWLINE);
            }
        }
    }
    if body.is_empty() {
        return None;
    }

    // Whole-file creation/deletion only when every line is selected; renames
    // and mode changes are not lines, so they are never part of the patch and
    // only the content of the path that exists in the preimage is touched.
    let added = file.change == ChangeKind::Added;
    let deleted = file.change == ChangeKind::Deleted;
    let new_header = added && (dir == Direction::Forward || full);
    let del_header = deleted && (dir == Direction::Reverse || full);
    let p = if dir == Direction::Forward {
        &file.old_path
    } else {
        &file.new_path
    };
    let (a, b) = (p.as_str(), p.as_str());
    let mut head = format!(
        "diff --git {} {}\n",
        quote_path("a/", a),
        quote_path("b/", b)
    );
    if new_header {
        head += &format!("new file mode {:o}\n", file.new_mode.unwrap_or(0o100644));
    } else if del_header {
        head += &format!(
            "deleted file mode {:o}\n",
            file.old_mode.unwrap_or(0o100644)
        );
    }
    head += &format!(
        "--- {}\n+++ {}\n",
        if new_header {
            "/dev/null".to_string()
        } else {
            quote_path("a/", a)
        },
        if del_header {
            "/dev/null".to_string()
        } else {
            quote_path("b/", b)
        }
    );
    let mut patch = head.into_bytes();
    patch.extend_from_slice(&body);
    Some(patch)
}

fn apply(repo: &Repo, file: &FileDiff, patch: Vec<u8>, args: &[&str]) -> Result<()> {
    let zero_context = !matches!(file.change, ChangeKind::Added | ChangeKind::Deleted)
        && file
            .hunks
            .iter()
            .any(|h| h.lines.iter().all(|l| l.kind != LineKind::Context));
    let mut g = repo.git().args(["apply", "--whitespace=nowarn"]).args(args);
    if zero_context {
        g = g.arg("--unidiff-zero");
    }
    g.arg("-").stdin(patch).run()?;
    Ok(())
}

fn in_index(repo: &Repo, path: &str) -> Result<bool> {
    let out = repo
        .read()
        .env("GIT_LITERAL_PATHSPECS", "1")
        .args(["ls-files", "-z", "--", path])
        .run_bytes()?;
    Ok(!out.is_empty())
}

/// Stages the selected lines of an unstaged (index → worktree) diff.
/// Untracked files are first marked intent-to-add.
pub fn stage_lines(repo: &Repo, file: &FileDiff, selection: &LineSelection) -> Result<()> {
    check_patchable(file)?;
    let Some(patch) = build_patch(file, selection, Direction::Forward) else {
        return Ok(());
    };
    let mut marked = false;
    if file.change == ChangeKind::Added && !in_index(repo, &file.new_path)? {
        repo.git()
            .env("GIT_LITERAL_PATHSPECS", "1")
            .args(["add", "--intent-to-add", "--", &file.new_path])
            .run()?;
        marked = true;
    }
    let r = apply(repo, file, patch, &["--cached"]);
    if r.is_err() && marked {
        let _ = repo
            .git()
            .env("GIT_LITERAL_PATHSPECS", "1")
            .args(["rm", "--cached", "-q", "--", &file.new_path])
            .run();
    }
    r
}

/// Unstages the selected lines of a staged (HEAD → index) diff.
pub fn unstage_lines(repo: &Repo, file: &FileDiff, selection: &LineSelection) -> Result<()> {
    check_patchable(file)?;
    let Some(patch) = build_patch(file, selection, Direction::Reverse) else {
        return Ok(());
    };
    apply(repo, file, patch, &["--cached", "--reverse"])
}

/// Discards the selected lines of an unstaged (index → worktree) diff from the worktree.
pub fn discard_lines(repo: &Repo, file: &FileDiff, selection: &LineSelection) -> Result<()> {
    check_patchable(file)?;
    let Some(patch) = build_patch(file, selection, Direction::Reverse) else {
        return Ok(());
    };
    apply(repo, file, patch, &["--reverse"])
}

/// Which ignore file [`ignore`] writes to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IgnoreTarget {
    /// `.gitignore` at the worktree root (shared via commits).
    Gitignore,
    /// `.git/info/exclude` (local only).
    InfoExclude,
}

/// Appends `pattern` to an ignore file, creating it if needed. A pattern
/// already present is not added again.
pub fn ignore(repo: &Repo, pattern: &str, target: IgnoreTarget) -> Result<()> {
    let pattern = pattern.trim_end_matches(['\r', '\n']);
    if pattern.is_empty() || pattern.contains('\n') {
        return Err(Error::Other(format!("invalid ignore pattern {pattern:?}")));
    }
    let path = match target {
        IgnoreTarget::Gitignore => repo.workdir.join(".gitignore"),
        IgnoreTarget::InfoExclude => repo.common_dir.join("info").join("exclude"),
    };
    let existing = match std::fs::read(&path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => return Err(e.into()),
    };
    let text = String::from_utf8_lossy(&existing);
    if text.lines().any(|l| l.trim_end_matches('\r') == pattern) {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut out = existing.clone();
    if !out.is_empty() && !out.ends_with(b"\n") {
        out.push(b'\n');
    }
    out.extend_from_slice(pattern.as_bytes());
    out.push(b'\n');
    std::fs::write(&path, out)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diff::{DiffOptions, diff_staged, diff_unstaged};
    use crate::status::{StatusOptions, status};
    use crate::testutil::TestRepo;

    fn udiff(t: &TestRepo, path: &str) -> FileDiff {
        let mut d = diff_unstaged(&t.repo, &[path.to_string()], &DiffOptions::default()).unwrap();
        assert_eq!(d.len(), 1, "{d:#?}");
        d.remove(0)
    }

    fn sdiff(t: &TestRepo, path: &str) -> FileDiff {
        let mut d = diff_staged(&t.repo, &[path.to_string()], &DiffOptions::default()).unwrap();
        assert_eq!(d.len(), 1, "{d:#?}");
        d.remove(0)
    }

    /// Selects lines by (kind, text) across all hunks.
    fn pick(f: &FileDiff, want: &[(LineKind, &str)]) -> LineSelection {
        let mut s = LineSelection::new();
        for &(k, txt) in want {
            let mut found = false;
            for (hi, h) in f.hunks.iter().enumerate() {
                for (li, l) in h.lines.iter().enumerate() {
                    if l.kind == k && l.text == txt {
                        s.add_line(hi, li);
                        found = true;
                    }
                }
            }
            assert!(found, "line {k:?} {txt:?} not in diff");
        }
        s
    }

    fn index_content(t: &TestRepo, path: &str) -> String {
        t.git(&["show", &format!(":0:{path}")])
    }

    fn cached(t: &TestRepo) -> String {
        t.git(&["diff", "--cached", "--no-color", "-U0"])
    }

    fn changes(diff: &str) -> Vec<&str> {
        diff.lines()
            .filter(|l| {
                (l.starts_with('+') || l.starts_with('-') || l.starts_with('\\'))
                    && !l.starts_with("+++")
                    && !l.starts_with("---")
            })
            .collect()
    }

    const TEN: &str = "l1\nl2\nl3\nl4\nl5\nl6\nl7\nl8\nl9\nl10\n";

    #[test]
    fn stage_one_line_of_modified_block() {
        let t = TestRepo::new();
        t.commit("init", &[("f.txt", TEN)]);
        t.write("f.txt", &TEN.replace("l4\nl5\n", "A\nB\n"));
        let f = udiff(&t, "f.txt");
        stage_lines(
            &t.repo,
            &f,
            &pick(&f, &[(LineKind::Removed, "l4"), (LineKind::Added, "A")]),
        )
        .unwrap();
        assert_eq!(index_content(&t, "f.txt"), TEN.replace("l4\n", "A\n"));
        assert_eq!(changes(&cached(&t)), vec!["-l4", "+A"]);
        // Remaining unstaged change is exactly l5 -> B.
        assert_eq!(changes(&t.git(&["diff", "-U0"])), vec!["-l5", "+B"]);

        // Only an added line: inserted, nothing removed.
        t.git(&["reset", "-q"]);
        let f = udiff(&t, "f.txt");
        stage_lines(&t.repo, &f, &pick(&f, &[(LineKind::Added, "B")])).unwrap();
        assert_eq!(changes(&cached(&t)), vec!["+B"]);
        // B is paired with l5 and lands in its row, before the kept l5.
        assert_eq!(index_content(&t, "f.txt"), TEN.replace("l5\n", "B\nl5\n"));

        // Only a removed line.
        t.git(&["reset", "-q"]);
        let f = udiff(&t, "f.txt");
        stage_lines(&t.repo, &f, &pick(&f, &[(LineKind::Removed, "l5")])).unwrap();
        assert_eq!(changes(&cached(&t)), vec!["-l5"]);
        // Worktree untouched.
        assert_eq!(t.read("f.txt"), TEN.replace("l4\nl5\n", "A\nB\n"));
    }

    #[test]
    fn stage_one_hunk_of_two_and_multi_hunk_offsets() {
        let t = TestRepo::new();
        let base: String = (1..=30).map(|i| format!("l{i}\n")).collect();
        t.commit("init", &[("f", &base)]);
        let new = base.replace("l3\n", "l3\nX1\nX2\n").replace("l25\n", "Y\n");
        t.write("f", &new);
        let f = udiff(&t, "f");
        assert_eq!(f.hunks.len(), 2);
        stage_lines(&t.repo, &f, &LineSelection::whole_hunk(1)).unwrap();
        assert_eq!(changes(&cached(&t)), vec!["-l25", "+Y"]);
        assert_eq!(changes(&t.git(&["diff", "-U0"])), vec!["+X1", "+X2"]);

        // Partial selections in both hunks of a fresh diff: header offsets must line up.
        t.git(&["reset", "-q"]);
        let f = udiff(&t, "f");
        stage_lines(
            &t.repo,
            &f,
            &pick(&f, &[(LineKind::Added, "X2"), (LineKind::Added, "Y")]),
        )
        .unwrap();
        assert_eq!(changes(&cached(&t)), vec!["+X2", "+Y"]);
        assert_eq!(
            index_content(&t, "f"),
            base.replace("l3\n", "l3\nX2\n")
                .replace("l25\n", "Y\nl25\n")
        );

        // Unstage the first hunk's line from the staged diff (reverse offsets).
        let s = sdiff(&t, "f");
        unstage_lines(&t.repo, &s, &pick(&s, &[(LineKind::Added, "X2")])).unwrap();
        assert_eq!(changes(&cached(&t)), vec!["+Y"]);
    }

    /// Unix only: uses file names Windows doesn't allow (`*`, `"`, `:`, tabs).
    #[cfg(unix)]
    #[test]
    fn stage_part_of_new_untracked_file() {
        let t = TestRepo::new();
        t.commit("init", &[("keep", "k\n")]);
        t.write("new dir/neu \"file\".txt", "a\nb\nc\n");
        let f = udiff(&t, "new dir/neu \"file\".txt");
        assert_eq!(f.change, ChangeKind::Added);
        stage_lines(&t.repo, &f, &pick(&f, &[(LineKind::Added, "b")])).unwrap();
        assert_eq!(index_content(&t, "new dir/neu \"file\".txt"), "b\n");
        let c = cached(&t);
        assert!(c.contains("new file mode 100644"), "{c}");
        assert_eq!(changes(&c), vec!["+b"]);
        assert_eq!(t.read("new dir/neu \"file\".txt"), "a\nb\nc\n");
        // The rest is now an unstaged modification of the tracked file.
        let f = udiff(&t, "new dir/neu \"file\".txt");
        assert_eq!(f.change, ChangeKind::Modified);
        stage_lines(&t.repo, &f, &LineSelection::whole_hunk(0)).unwrap();
        assert_eq!(index_content(&t, "new dir/neu \"file\".txt"), "a\nb\nc\n");
    }

    #[test]
    fn stage_whole_new_file_by_lines_and_unstage_it() {
        let t = TestRepo::new();
        t.write("n.txt", "x\ny\n");
        let f = udiff(&t, "n.txt");
        stage_lines(&t.repo, &f, &LineSelection::whole_hunk(0)).unwrap();
        assert_eq!(index_content(&t, "n.txt"), "x\ny\n");
        // Unstage one line of the staged new file.
        let s = sdiff(&t, "n.txt");
        assert_eq!(s.change, ChangeKind::Added);
        unstage_lines(&t.repo, &s, &pick(&s, &[(LineKind::Added, "x")])).unwrap();
        assert_eq!(index_content(&t, "n.txt"), "y\n");
        // Unstage the rest: the file leaves the index entirely.
        let s = sdiff(&t, "n.txt");
        unstage_lines(&t.repo, &s, &LineSelection::whole_hunk(0)).unwrap();
        assert_eq!(t.git(&["ls-files"]), "");
        assert_eq!(t.read("n.txt"), "x\ny\n");
    }

    #[test]
    fn untracked_file_stays_untracked_when_apply_fails() {
        let t = TestRepo::new();
        t.commit("init", &[("keep", "k\n")]);
        t.write("u.txt", "a\n");
        // A diff whose context can't match the (empty) intent-to-add entry.
        let mut bad = udiff(&t, "u.txt");
        bad.hunks[0].old_start = 5;
        bad.hunks[0].old_lines = 1;
        bad.hunks[0].lines.insert(
            0,
            crate::diff::DiffLine {
                kind: LineKind::Context,
                old_no: Some(5),
                new_no: Some(5),
                text: "nope".into(),
                raw: None,
                no_newline_at_eof: false,
                intra: vec![],
            },
        );
        assert!(stage_lines(&t.repo, &bad, &LineSelection::whole_hunk(0)).is_err());
        assert_eq!(t.git(&["ls-files"]), "keep\n");
    }

    #[test]
    fn eof_without_newline() {
        let t = TestRepo::new();
        t.commit("init", &[("f", "a\nb")]);
        t.write("f", "a\nc");
        // Only the added line: c takes b's row and gets a newline, b stays last without one.
        let f = udiff(&t, "f");
        stage_lines(&t.repo, &f, &pick(&f, &[(LineKind::Added, "c")])).unwrap();
        assert_eq!(index_content(&t, "f"), "a\nc\nb");
        // Only the removed line.
        t.git(&["reset", "-q"]);
        let f = udiff(&t, "f");
        stage_lines(&t.repo, &f, &pick(&f, &[(LineKind::Removed, "b")])).unwrap();
        assert_eq!(index_content(&t, "f"), "a\n");
        // Both.
        t.git(&["reset", "-q"]);
        let f = udiff(&t, "f");
        stage_lines(&t.repo, &f, &LineSelection::whole_hunk(0)).unwrap();
        assert_eq!(index_content(&t, "f"), "a\nc");
        assert!(cached(&t).contains("\\ No newline at end of file"));

        // Unstage only the removal of b: index gets b back (with newline), keeps c.
        let s = sdiff(&t, "f");
        unstage_lines(&t.repo, &s, &pick(&s, &[(LineKind::Removed, "b")])).unwrap();
        assert_eq!(index_content(&t, "f"), "a\nb\nc");
        // Unstage only the addition of c from a fresh full stage.
        t.git(&["add", "f"]);
        let s = sdiff(&t, "f");
        unstage_lines(&t.repo, &s, &pick(&s, &[(LineKind::Added, "c")])).unwrap();
        assert_eq!(index_content(&t, "f"), "a\n");
    }

    #[test]
    fn append_after_line_without_newline() {
        let t = TestRepo::new();
        t.commit("init", &[("f", "a")]);
        t.write("f", "a\nb\n");
        let f = udiff(&t, "f");
        stage_lines(&t.repo, &f, &pick(&f, &[(LineKind::Added, "b")])).unwrap();
        assert_eq!(index_content(&t, "f"), "a\nb\n");
        // Discard only the newline fix + b from the worktree.
        t.git(&["reset", "-q"]);
        let f = udiff(&t, "f");
        discard_lines(&t.repo, &f, &pick(&f, &[(LineKind::Added, "b")])).unwrap();
        assert_eq!(t.read("f"), "a\n");
    }

    #[test]
    fn first_and_last_line_of_file() {
        let t = TestRepo::new();
        t.commit("init", &[("f", TEN)]);
        t.write(
            "f",
            &format!("first\n{}last\n", TEN.replace("l1\n", "L1\n")),
        );
        let f = udiff(&t, "f");
        stage_lines(
            &t.repo,
            &f,
            &pick(&f, &[(LineKind::Added, "first"), (LineKind::Added, "last")]),
        )
        .unwrap();
        assert_eq!(index_content(&t, "f"), format!("first\n{TEN}last\n"));
        let f = udiff(&t, "f");
        stage_lines(&t.repo, &f, &pick(&f, &[(LineKind::Removed, "l1")])).unwrap();
        assert_eq!(
            index_content(&t, "f"),
            format!("first\n{}last\n", &TEN[3..])
        );
    }

    #[test]
    fn unstage_one_line() {
        let t = TestRepo::new();
        t.commit("init", &[("f.txt", TEN)]);
        t.write("f.txt", &TEN.replace("l4\nl5\n", "A\nB\n"));
        t.git(&["add", "f.txt"]);
        let s = sdiff(&t, "f.txt");
        unstage_lines(&t.repo, &s, &pick(&s, &[(LineKind::Added, "A")])).unwrap();
        // A no longer staged, l4/l5 removals still staged, B still staged.
        assert_eq!(changes(&cached(&t)), vec!["-l4", "-l5", "+B"]);
        assert_eq!(changes(&t.git(&["diff", "-U0"])), vec!["+A"]);
        let s = sdiff(&t, "f.txt");
        unstage_lines(&t.repo, &s, &pick(&s, &[(LineKind::Removed, "l5")])).unwrap();
        assert_eq!(changes(&cached(&t)), vec!["-l4", "+B"]);
        assert_eq!(t.read("f.txt"), TEN.replace("l4\nl5\n", "A\nB\n"));
    }

    #[test]
    fn discard_one_line() {
        let t = TestRepo::new();
        t.commit("init", &[("f.txt", TEN)]);
        t.write("f.txt", &TEN.replace("l4\nl5\n", "A\nB\n"));
        let f = udiff(&t, "f.txt");
        discard_lines(&t.repo, &f, &pick(&f, &[(LineKind::Added, "A")])).unwrap();
        assert_eq!(t.read("f.txt"), TEN.replace("l4\nl5\n", "B\n"));
        assert_eq!(changes(&t.git(&["diff", "-U0"])), vec!["-l4", "-l5", "+B"]);
        let f = udiff(&t, "f.txt");
        discard_lines(&t.repo, &f, &pick(&f, &[(LineKind::Removed, "l4")])).unwrap();
        assert_eq!(t.read("f.txt"), TEN.replace("l5\n", "B\n"));
        assert_eq!(cached(&t), "");
        // Discard a whole hunk.
        let f = udiff(&t, "f.txt");
        discard_lines(&t.repo, &f, &LineSelection::whole_hunk(0)).unwrap();
        assert_eq!(t.read("f.txt"), TEN);
    }

    #[test]
    fn discard_part_of_untracked_file() {
        let t = TestRepo::new();
        t.commit("init", &[("k", "k\n")]);
        t.write("u", "1\n2\n3\n");
        let f = udiff(&t, "u");
        discard_lines(&t.repo, &f, &pick(&f, &[(LineKind::Added, "2")])).unwrap();
        assert_eq!(t.read("u"), "1\n3\n");
        assert_eq!(t.git(&["ls-files"]), "k\n");
    }

    #[test]
    fn deleted_file_partial_and_full() {
        let t = TestRepo::new();
        t.commit("init", &[("d", "1\n2\n3\n")]);
        std::fs::remove_file(t.path().join("d")).unwrap();
        let f = udiff(&t, "d");
        assert_eq!(f.change, ChangeKind::Deleted);
        stage_lines(&t.repo, &f, &pick(&f, &[(LineKind::Removed, "2")])).unwrap();
        assert_eq!(index_content(&t, "d"), "1\n3\n");
        let f = udiff(&t, "d");
        stage_lines(&t.repo, &f, &LineSelection::whole_hunk(0)).unwrap();
        assert_eq!(t.git(&["ls-files"]), "");
        assert!(cached(&t).contains("deleted file mode"));
        // Unstage part of the staged deletion: file comes back with that line only.
        let s = sdiff(&t, "d");
        unstage_lines(&t.repo, &s, &pick(&s, &[(LineKind::Removed, "3")])).unwrap();
        assert_eq!(index_content(&t, "d"), "3\n");
    }

    #[test]
    fn crlf_and_odd_names() {
        let t = TestRepo::new();
        t.commit("init", &[("wïn dows.txt", "a\r\nb\r\nc\r\n")]);
        t.write("wïn dows.txt", "a\r\nB\r\nc\r\nd\r\n");
        let f = udiff(&t, "wïn dows.txt");
        stage_lines(
            &t.repo,
            &f,
            &pick(&f, &[(LineKind::Removed, "b\r"), (LineKind::Added, "B\r")]),
        )
        .unwrap();
        assert_eq!(index_content(&t, "wïn dows.txt"), "a\r\nB\r\nc\r\n");
    }

    #[test]
    fn zero_context_diff() {
        let t = TestRepo::new();
        t.commit("init", &[("f", TEN)]);
        t.write("f", &TEN.replace("l5\n", "X\n").replace("l8\n", "Y\n"));
        let mut d = diff_unstaged(
            &t.repo,
            &[],
            &DiffOptions {
                context: 0,
                ..Default::default()
            },
        )
        .unwrap();
        let f = d.remove(0);
        assert_eq!(f.hunks.len(), 2);
        stage_lines(&t.repo, &f, &LineSelection::whole_hunk(1)).unwrap();
        assert_eq!(index_content(&t, "f"), TEN.replace("l8\n", "Y\n"));
    }

    #[test]
    fn rename_partial_unstage() {
        let t = TestRepo::new();
        t.commit("init", &[("a.txt", TEN)]);
        t.git(&["mv", "a.txt", "b.txt"]);
        t.write("b.txt", &TEN.replace("l2\n", "TWO\n"));
        t.git(&["add", "b.txt"]);
        // Rename detection needs both paths, so diff without a path filter.
        let s = diff_staged(&t.repo, &[], &DiffOptions::default())
            .unwrap()
            .remove(0);
        assert!(matches!(s.change, ChangeKind::Renamed { .. }), "{s:#?}");
        unstage_lines(&t.repo, &s, &LineSelection::whole_hunk(0)).unwrap();
        assert_eq!(index_content(&t, "b.txt"), TEN);
        let st = status(&t.repo, &StatusOptions::default()).unwrap();
        assert!(
            st.entries
                .iter()
                .any(|e| e.path == "b.txt" && e.orig_path.as_deref() == Some("a.txt"))
        );
    }

    #[test]
    fn nothing_selected_is_noop_and_binary_rejected() {
        let t = TestRepo::new();
        t.commit("init", &[("f", "a\n")]);
        t.write("f", "b\n");
        let f = udiff(&t, "f");
        stage_lines(&t.repo, &f, &LineSelection::new()).unwrap();
        // Selecting only context does nothing either.
        stage_lines(&t.repo, &f, &LineSelection::from_lines([(5, 5)])).unwrap();
        assert_eq!(cached(&t), "");
        std::fs::write(t.path().join("bin"), b"\0\x01\x02").unwrap();
        let b = udiff(&t, "bin");
        assert!(stage_lines(&t.repo, &b, &LineSelection::whole_hunk(0)).is_err());
    }

    /// Unix only: uses file names Windows doesn't allow (`*`, `"`, `:`, tabs).
    #[cfg(unix)]
    #[test]
    fn file_level_operations() {
        let t = TestRepo::new();
        // Unborn HEAD.
        t.write("sp ace.txt", "1\n");
        t.write("ü/*star*.txt", "2\n");
        t.write("other", "o\n");
        stage_paths(&t.repo, &["sp ace.txt".into(), "ü/*star*.txt".into()]).unwrap();
        assert_eq!(t.git(&["ls-files"]), "sp ace.txt\nü/*star*.txt\n");
        unstage_paths(&t.repo, &["sp ace.txt".into()]).unwrap();
        assert_eq!(t.git(&["ls-files"]), "ü/*star*.txt\n");
        stage_all(&t.repo).unwrap();
        assert_eq!(t.git(&["ls-files"]).lines().count(), 3);
        unstage_all(&t.repo).unwrap();
        assert_eq!(t.git(&["ls-files"]), "");

        // With a HEAD.
        stage_all(&t.repo).unwrap();
        t.git(&["commit", "-q", "-m", "c"]);
        t.write("sp ace.txt", "changed\n");
        std::fs::remove_file(t.path().join("other")).unwrap();
        stage_paths(&t.repo, &["sp ace.txt".into(), "other".into()]).unwrap();
        let st = status(&t.repo, &StatusOptions::default()).unwrap();
        assert_eq!(st.staged().len(), 2);
        unstage_paths(&t.repo, &["other".into()]).unwrap();
        assert_eq!(
            status(&t.repo, &StatusOptions::default())
                .unwrap()
                .staged()
                .len(),
            1
        );
        unstage_all(&t.repo).unwrap();
        assert!(
            status(&t.repo, &StatusOptions::default())
                .unwrap()
                .staged()
                .is_empty()
        );

        discard_paths(&t.repo, &["sp ace.txt".into(), "other".into()]).unwrap();
        assert_eq!(t.read("sp ace.txt"), "1\n");
        assert_eq!(t.read("other"), "o\n");
        assert!(
            status(&t.repo, &StatusOptions::default())
                .unwrap()
                .is_clean()
        );

        t.write("junk dir/a", "a\n");
        t.write("junk2", "b\n");
        delete_untracked(
            &t.repo,
            &["junk dir".into(), "junk2".into(), "other".into()],
        )
        .unwrap();
        assert!(!t.path().join("junk dir").exists());
        assert!(!t.path().join("junk2").exists());
        assert!(t.path().join("other").exists());
        stage_paths(&t.repo, &[]).unwrap();
    }

    #[test]
    fn ignore_files() {
        let t = TestRepo::new();
        ignore(&t.repo, "*.log", IgnoreTarget::Gitignore).unwrap();
        ignore(&t.repo, "*.log", IgnoreTarget::Gitignore).unwrap();
        assert_eq!(t.read(".gitignore"), "*.log\n");
        t.write(".gitignore", "a\nb");
        ignore(&t.repo, "c/", IgnoreTarget::Gitignore).unwrap();
        ignore(&t.repo, "b", IgnoreTarget::Gitignore).unwrap();
        assert_eq!(t.read(".gitignore"), "a\nb\nc/\n");

        ignore(&t.repo, "secret.txt", IgnoreTarget::InfoExclude).unwrap();
        ignore(&t.repo, "secret.txt", IgnoreTarget::InfoExclude).unwrap();
        let ex = std::fs::read_to_string(t.repo.common_dir.join("info/exclude")).unwrap();
        assert_eq!(ex.matches("secret.txt").count(), 1);
        assert!(ex.ends_with("secret.txt\n"));
        t.write("secret.txt", "s");
        let st = status(&t.repo, &StatusOptions::default()).unwrap();
        assert!(!st.entries.iter().any(|e| e.path == "secret.txt"));
        assert!(ignore(&t.repo, "a\nb", IgnoreTarget::Gitignore).is_err());
    }

    /// Random edits and random line selections: every partial stage, unstage
    /// and discard must apply, and staging the rest must converge.
    #[test]
    fn randomized_partial_operations_apply() {
        let mut seed: u64 = 0x5eed;
        let mut rnd = move |n: u64| {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 33) % n
        };
        let t = TestRepo::new();
        for round in 0..40 {
            let mut old: Vec<String> = (0..1 + rnd(14)).map(|i| format!("o{i}")).collect();
            if rnd(3) == 0 {
                old.clear();
            }
            let mut new = Vec::new();
            for l in &old {
                match rnd(5) {
                    0 => {}
                    1 => new.push(format!("{l}x")),
                    2 => {
                        new.push(l.clone());
                        new.push(format!("n{}", rnd(100)));
                    }
                    _ => new.push(l.clone()),
                }
            }
            if rnd(2) == 0 {
                new.push("tail".into());
            }
            let join = |v: &[String], nl: bool| {
                let mut s = v.join("\n");
                if nl && !v.is_empty() {
                    s.push('\n');
                }
                s
            };
            let old_s = join(&old, rnd(3) != 0);
            let new_s = join(&new, rnd(3) != 0);
            if old_s == new_s {
                continue;
            }
            t.commit(&format!("r{round}"), &[("f", &old_s)]);
            t.write("f", &new_s);
            let f = udiff(&t, "f");
            let mut sel = LineSelection::new();
            for (hi, h) in f.hunks.iter().enumerate() {
                for li in 0..h.lines.len() {
                    if rnd(2) == 0 {
                        sel.add_line(hi, li);
                    }
                }
            }
            stage_lines(&t.repo, &f, &sel)
                .unwrap_or_else(|e| panic!("stage {old_s:?} -> {new_s:?}: {e}"));
            // Unstage a random part of what is staged, then stage everything left by hunks.
            if let Some(s) = diff_staged(&t.repo, &[], &DiffOptions::default())
                .unwrap()
                .pop()
            {
                let mut us = LineSelection::new();
                for (hi, h) in s.hunks.iter().enumerate() {
                    for li in 0..h.lines.len() {
                        if rnd(2) == 0 {
                            us.add_line(hi, li);
                        }
                    }
                }
                unstage_lines(&t.repo, &s, &us)
                    .unwrap_or_else(|e| panic!("unstage {old_s:?} -> {new_s:?}: {e}"));
            }
            // Discard a random part of the remaining unstaged change on a copy of the
            // worktree state, then restore it.
            if let Some(u) = diff_unstaged(&t.repo, &[], &DiffOptions::default())
                .unwrap()
                .pop()
            {
                let mut ds = LineSelection::new();
                for (hi, h) in u.hunks.iter().enumerate() {
                    for li in 0..h.lines.len() {
                        if rnd(2) == 0 {
                            ds.add_line(hi, li);
                        }
                    }
                }
                discard_lines(&t.repo, &u, &ds)
                    .unwrap_or_else(|e| panic!("discard {old_s:?} -> {new_s:?}: {e}"));
                t.write("f", &new_s);
            }
            if let Some(u) = diff_unstaged(&t.repo, &[], &DiffOptions::default())
                .unwrap()
                .pop()
            {
                let all = LineSelection {
                    hunks: (0..u.hunks.len()).collect(),
                    ..Default::default()
                };
                stage_lines(&t.repo, &u, &all).unwrap();
            }
            assert_eq!(index_content(&t, "f"), new_s, "round {round}");
        }
    }

    #[test]
    fn quoting() {
        assert_eq!(quote_path("a/", "plain/ü.txt"), "a/plain/ü.txt");
        assert_eq!(quote_path("a/", "sp ace"), "\"a/sp ace\"");
        assert_eq!(quote_path("b/", "q\"\\\t\x01"), "\"b/q\\\"\\\\\\t\\001\"");
    }

    #[test]
    fn discard_all_changes_staged_and_unstaged() {
        let t = TestRepo::new();
        t.commit(
            "base",
            &[
                ("m.txt", "1\n"),
                ("dir/a", "a\n"),
                ("del.txt", "d\n"),
                ("sp ace", "s\n"),
            ],
        );
        // Staged + unstaged modification.
        t.write("m.txt", "2\n");
        t.git(&["add", "m.txt"]);
        t.write("m.txt", "3\n");
        // New file in the index, then edited again.
        t.write("new.txt", "n\n");
        t.git(&["add", "new.txt"]);
        t.write("new.txt", "n2\n");
        // Staged deletion.
        t.git(&["rm", "-q", "del.txt"]);
        // Unstaged change inside a directory, plus an untracked file there.
        t.write("dir/a", "changed\n");
        t.write("dir/untracked", "u\n");
        t.write("only-untracked", "u\n");
        t.write("sp ace", "changed\n");
        let paths: Vec<String> = ["m.txt", "new.txt", "del.txt", "dir", "only-untracked"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        discard_all_changes(&t.repo, &paths).unwrap();
        assert_eq!(t.read("m.txt"), "1\n");
        assert!(!t.path().join("new.txt").exists());
        assert_eq!(t.read("del.txt"), "d\n");
        assert_eq!(t.read("dir/a"), "a\n");
        // Untracked files stay; other paths untouched.
        assert_eq!(t.read("dir/untracked"), "u\n");
        assert_eq!(t.read("only-untracked"), "u\n");
        assert_eq!(t.read("sp ace"), "changed\n");
        assert_eq!(t.git(&["diff", "--cached", "--name-only"]), "");
        assert_eq!(t.git(&["diff", "--name-only"]), "sp ace\n");
        // Only untracked paths, or nothing: no-op, no error.
        discard_all_changes(&t.repo, &["only-untracked".into()]).unwrap();
        discard_all_changes(&t.repo, &[]).unwrap();
        discard_all_changes(&t.repo, &["sp ace".into()]).unwrap();
        assert!(
            status(&t.repo, &StatusOptions::default())
                .unwrap()
                .staged()
                .is_empty()
        );
        assert_eq!(t.read("sp ace"), "s\n");
    }

    #[test]
    fn discard_all_changes_unborn_and_many_paths() {
        let t = TestRepo::new();
        t.write("a", "a\n");
        t.write("b", "b\n");
        t.git(&["add", "a", "b"]);
        t.write("c", "untracked\n");
        discard_all_changes(&t.repo, &["a".into(), "c".into()]).unwrap();
        assert!(!t.path().join("a").exists());
        assert_eq!(t.git(&["ls-files"]), "b\n");
        assert_eq!(t.read("c"), "untracked\n");

        // Many long paths: goes through stdin / chunked listing.
        let u = TestRepo::new();
        let long = "a fairly long directory name/".repeat(6);
        let files: Vec<String> = (0..600).map(|i| format!("{long}file-{i:05}.txt")).collect();
        let refs: Vec<(&str, &str)> = files.iter().map(|f| (f.as_str(), "1\n")).collect();
        u.commit("many", &refs);
        for f in &files {
            u.write(f, "2\n");
        }
        u.git(&["add", "-A"]);
        assert!(crate::cli::path_chunks(&files).len() > 1);
        discard_all_changes(&u.repo, &files).unwrap();
        assert_eq!(u.read(&files[599]), "1\n");
        assert!(
            status(&u.repo, &StatusOptions::default())
                .unwrap()
                .is_clean()
        );

        // delete_untracked with a list longer than one command line.
        let junk: Vec<String> = (0..600)
            .map(|i| format!("junk/{long}file-{i:05}.tmp"))
            .collect();
        for j in &junk {
            u.write(j, "x");
        }
        delete_untracked(&u.repo, &junk).unwrap();
        assert!(
            status(&u.repo, &StatusOptions::default())
                .unwrap()
                .is_clean()
        );
    }
}
