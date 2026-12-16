//! Line references: which file line a row shows, the row that shows a given
//! line, and per-line annotation labels (review-thread markers of the pull
//! request pane). Pure and unit-tested.

use std::collections::HashMap;

use git_core::diff::{DiffLine, FileDiff, LineKind};
use gpui_kit::SharedString;

use super::rows::{Row, Side};

/// Which version of the file a line number counts in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LineSide {
    /// The old file (removed and context lines, old numbering).
    Old,
    /// The new file (added and context lines, new numbering).
    New,
}

/// One line of one file version.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct LineRef {
    /// Old path for [`LineSide::Old`], new path for [`LineSide::New`].
    pub path: String,
    pub side: LineSide,
    /// 1-based.
    pub line: u32,
}

fn old_ref(f: &FileDiff, l: &DiffLine) -> Option<LineRef> {
    Some(LineRef {
        path: f.old_path.clone(),
        side: LineSide::Old,
        line: l.old_no?,
    })
}

fn new_ref(f: &FileDiff, l: &DiffLine) -> Option<LineRef> {
    Some(LineRef {
        path: f.new_path.clone(),
        side: LineSide::New,
        line: l.new_no?,
    })
}

/// The line row `ix` shows on `side`: removed lines count in the old file,
/// added and context lines in the new one (unified rows and `Side::Both`).
pub fn row_line(files: &[FileDiff], rows: &[Row], ix: usize, side: Side) -> Option<LineRef> {
    let line = |file: usize, hunk: usize, i: usize| files.get(file)?.hunks.get(hunk)?.lines.get(i);
    match *rows.get(ix)? {
        Row::Line {
            file,
            hunk,
            line: i,
        } => {
            let (f, l) = (&files[file], line(file, hunk, i)?);
            match (l.kind, side) {
                (LineKind::Removed, _) | (LineKind::Context, Side::Old) => old_ref(f, l),
                _ => new_ref(f, l),
            }
        }
        Row::Split {
            file,
            hunk,
            left,
            right,
        } => {
            let f = &files[file];
            match side {
                Side::Old => old_ref(f, line(file, hunk, left?)?),
                Side::New => new_ref(f, line(file, hunk, right?)?),
                Side::Both => match right {
                    Some(r) => new_ref(f, line(file, hunk, r)?),
                    None => old_ref(f, line(file, hunk, left?)?),
                },
            }
        }
        _ => None,
    }
}

/// Whether line `l` of `f` is `target`.
fn is_line(f: &FileDiff, l: &DiffLine, target: &LineRef) -> bool {
    match target.side {
        LineSide::Old => l.old_no == Some(target.line) && f.old_path == target.path,
        LineSide::New => l.new_no == Some(target.line) && f.new_path == target.path,
    }
}

/// The first row showing `target`, if the diff contains it.
pub fn find_row(files: &[FileDiff], rows: &[Row], target: &LineRef) -> Option<usize> {
    let line = |file: usize, hunk: usize, i: usize| files.get(file)?.hunks.get(hunk)?.lines.get(i);
    rows.iter().position(|r| match *r {
        Row::Line {
            file,
            hunk,
            line: i,
        } => line(file, hunk, i).is_some_and(|l| is_line(&files[file], l, target)),
        Row::Split {
            file,
            hunk,
            left,
            right,
        } => {
            let pick = match target.side {
                LineSide::Old => left,
                LineSide::New => right,
            };
            pick.and_then(|i| line(file, hunk, i))
                .is_some_and(|l| is_line(&files[file], l, target))
        }
        _ => false,
    })
}

/// Labels shown at the end of annotated lines.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Annotations {
    by_path: HashMap<String, HashMap<(LineSide, u32), SharedString>>,
}

impl Annotations {
    pub fn new(items: impl IntoIterator<Item = (LineRef, SharedString)>) -> Self {
        let mut by_path: HashMap<String, HashMap<(LineSide, u32), SharedString>> = HashMap::new();
        for (r, label) in items {
            by_path
                .entry(r.path)
                .or_default()
                .insert((r.side, r.line), label);
        }
        Self { by_path }
    }

    pub fn is_empty(&self) -> bool {
        self.by_path.is_empty()
    }

    pub fn get(&self, path: &str, side: LineSide, line: u32) -> Option<&SharedString> {
        self.by_path.get(path)?.get(&(side, line))
    }

    /// The label for a rendered line: its new-side line first, then its
    /// old-side line. `only` restricts to one side (split columns).
    pub fn for_line(
        &self,
        f: &FileDiff,
        l: &DiffLine,
        only: Option<LineSide>,
    ) -> Option<&SharedString> {
        if self.is_empty() {
            return None;
        }
        let new = (only != Some(LineSide::Old))
            .then(|| {
                l.new_no
                    .and_then(|n| self.get(&f.new_path, LineSide::New, n))
            })
            .flatten();
        new.or_else(|| {
            (only != Some(LineSide::New))
                .then(|| {
                    l.old_no
                        .and_then(|n| self.get(&f.old_path, LineSide::Old, n))
                })
                .flatten()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::rows::{Layout, build_rows};
    use super::*;
    use git_core::diff::parse_unified;

    fn sample() -> Vec<FileDiff> {
        let p = b"diff --git a/old.txt b/new.txt\nsimilarity index 80%\nrename from old.txt\nrename to new.txt\nindex 1111111..2222222 100644\n--- a/old.txt\n+++ b/new.txt\n@@ -1,4 +1,4 @@\n a\n-b\n-c\n+B\n d\n";
        parse_unified(p).unwrap()
    }

    fn r(path: &str, side: LineSide, line: u32) -> LineRef {
        LineRef {
            path: path.into(),
            side,
            line,
        }
    }

    #[test]
    fn unified_rows_map_to_lines() {
        let files = sample();
        let rows = build_rows(&files, Layout::Unified);
        // rows: hunk, " a", "-b", "-c", "+B", " d"
        assert_eq!(row_line(&files, &rows, 0, Side::Both), None);
        assert_eq!(
            row_line(&files, &rows, 1, Side::Both),
            Some(r("new.txt", LineSide::New, 1))
        );
        assert_eq!(
            row_line(&files, &rows, 1, Side::Old),
            Some(r("old.txt", LineSide::Old, 1))
        );
        assert_eq!(
            row_line(&files, &rows, 3, Side::Both),
            Some(r("old.txt", LineSide::Old, 3))
        );
        assert_eq!(
            row_line(&files, &rows, 4, Side::Both),
            Some(r("new.txt", LineSide::New, 2))
        );
        assert_eq!(
            find_row(&files, &rows, &r("new.txt", LineSide::New, 2)),
            Some(4)
        );
        assert_eq!(
            find_row(&files, &rows, &r("old.txt", LineSide::Old, 2)),
            Some(2)
        );
        assert_eq!(
            find_row(&files, &rows, &r("new.txt", LineSide::New, 3)),
            Some(5)
        );
        assert_eq!(
            find_row(&files, &rows, &r("old.txt", LineSide::New, 3)),
            None
        );
        assert_eq!(
            find_row(&files, &rows, &r("new.txt", LineSide::New, 99)),
            None
        );
    }

    #[test]
    fn split_rows_map_to_lines() {
        let files = sample();
        let rows = build_rows(&files, Layout::Split);
        // rows: hunk, (a|a), (b|B), (c|-), (d|d)
        assert_eq!(
            row_line(&files, &rows, 2, Side::Old),
            Some(r("old.txt", LineSide::Old, 2))
        );
        assert_eq!(
            row_line(&files, &rows, 2, Side::New),
            Some(r("new.txt", LineSide::New, 2))
        );
        assert_eq!(row_line(&files, &rows, 3, Side::New), None);
        assert_eq!(
            row_line(&files, &rows, 3, Side::Both),
            Some(r("old.txt", LineSide::Old, 3))
        );
        assert_eq!(
            find_row(&files, &rows, &r("old.txt", LineSide::Old, 3)),
            Some(3)
        );
        assert_eq!(
            find_row(&files, &rows, &r("new.txt", LineSide::New, 3)),
            Some(4)
        );
    }

    #[test]
    fn annotations_look_up_by_side() {
        let files = sample();
        let a = Annotations::new([
            (r("new.txt", LineSide::New, 2), "2 comments".into()),
            (r("old.txt", LineSide::Old, 1), "old".into()),
        ]);
        let h = &files[0].hunks[0];
        // "+B" is new line 2.
        assert_eq!(
            a.for_line(&files[0], &h.lines[3], None).map(|s| s.as_ref()),
            Some("2 comments")
        );
        // " a" has no new-side label but an old-side one.
        assert_eq!(
            a.for_line(&files[0], &h.lines[0], None).map(|s| s.as_ref()),
            Some("old")
        );
        assert_eq!(
            a.for_line(&files[0], &h.lines[0], Some(LineSide::New)),
            None
        );
        assert!(
            Annotations::default()
                .for_line(&files[0], &h.lines[0], None)
                .is_none()
        );
    }
}
