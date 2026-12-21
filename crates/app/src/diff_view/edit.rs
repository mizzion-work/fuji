//! Where "Edit" in a diff goes: the file and line of the selected row, or
//! of the current hunk, or the first change.

use git_core::diff::{ChangeKind, FileDiff, Hunk};

use super::rows::Row;

/// The new-side line a hunk starts at (its first line that exists in the
/// new file, else where it would be).
fn hunk_line(h: &Hunk) -> u32 {
    h.lines
        .iter()
        .find_map(|l| l.new_no)
        .unwrap_or(h.new_start)
        .max(1)
}

/// The file (index) and new-side line (1-based) that `row` points at. A
/// removed line points at the new line after it.
pub fn row_target(files: &[FileDiff], rows: &[Row], row: usize) -> Option<(usize, u32)> {
    let r = rows.get(row)?;
    let file = r.file();
    let f = files.get(file)?;
    let in_hunk = |hunk: usize, line: Option<usize>| -> u32 {
        let Some(h) = f.hunks.get(hunk) else {
            return 1;
        };
        match line.and_then(|i| h.lines.get(i..)) {
            Some(rest) => rest
                .iter()
                .find_map(|l| l.new_no)
                .unwrap_or_else(|| (h.new_start + h.new_lines).max(1)),
            None => hunk_line(h),
        }
    };
    let line = match *r {
        Row::File { .. } | Row::Notice { .. } => f.hunks.first().map_or(1, hunk_line),
        Row::Hunk { hunk, .. } | Row::NoNewline { hunk, .. } => in_hunk(hunk, None),
        Row::Line { hunk, line, .. } => in_hunk(hunk, Some(line)),
        Row::Split {
            hunk, left, right, ..
        } => in_hunk(hunk, right.or(left)),
    };
    Some((file, line))
}

/// The file and line to edit: the selected row's, else the current hunk's,
/// else the first hunk's (or line 1 of a lone file). Deleted files have
/// nothing to edit.
pub fn target(
    files: &[FileDiff],
    rows: &[Row],
    selected: Option<usize>,
    hunk_cursor: Option<usize>,
    first_hunk: Option<usize>,
) -> Option<(usize, u32)> {
    let found = selected
        .or(hunk_cursor)
        .or(first_hunk)
        .and_then(|r| row_target(files, rows, r))
        .or_else(|| (files.len() == 1).then_some((0, 1)))?;
    let f = files.get(found.0)?;
    (f.change != ChangeKind::Deleted && !f.binary && !f.is_submodule).then_some(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    use git_core::diff::parse_unified;

    const DIFF: &str = "\
diff --git a/a.txt b/a.txt
index 1111111..2222222 100644
--- a/a.txt
+++ b/a.txt
@@ -1,4 +1,4 @@
 one
-two
+TWO
 three
 four
@@ -10,3 +10,2 @@ fn x
 ten
-eleven
 twelve
";

    #[test]
    fn rows_point_at_new_lines() {
        let files = parse_unified(DIFF.as_bytes()).unwrap();
        let rows = super::super::rows::build_rows(&files, super::super::rows::Layout::Unified);
        let at = |pred: &dyn Fn(&Row) -> bool| rows.iter().position(|r| pred(r)).unwrap();
        // The first hunk header: its first line.
        let h0 = at(&|r| matches!(r, Row::Hunk { hunk: 0, .. }));
        assert_eq!(row_target(&files, &rows, h0), Some((0, 1)));
        // "+TWO" is line 2; "-two" points at the line that took its place.
        let minus = at(&|r| {
            matches!(
                r,
                Row::Line {
                    hunk: 0,
                    line: 1,
                    ..
                }
            )
        });
        let plus = at(&|r| {
            matches!(
                r,
                Row::Line {
                    hunk: 0,
                    line: 2,
                    ..
                }
            )
        });
        assert_eq!(row_target(&files, &rows, minus), Some((0, 2)));
        assert_eq!(row_target(&files, &rows, plus), Some((0, 2)));
        // "-eleven" in the second hunk: "twelve", now line 11.
        let eleven = at(&|r| {
            matches!(
                r,
                Row::Line {
                    hunk: 1,
                    line: 1,
                    ..
                }
            )
        });
        assert_eq!(row_target(&files, &rows, eleven), Some((0, 11)));
        // Nothing selected: the current hunk, then the first.
        let h1 = at(&|r| matches!(r, Row::Hunk { hunk: 1, .. }));
        assert_eq!(
            target(&files, &rows, None, Some(h1), Some(h0)),
            Some((0, 10))
        );
        assert_eq!(target(&files, &rows, None, None, Some(h0)), Some((0, 1)));
    }

    #[test]
    fn deleted_files_have_nothing_to_edit() {
        let gone = "\
diff --git a/old.txt b/old.txt
deleted file mode 100644
index 1111111..0000000
--- a/old.txt
+++ /dev/null
@@ -1 +0,0 @@
-bye
";
        let files = parse_unified(gone.as_bytes()).unwrap();
        let rows = super::super::rows::build_rows(&files, super::super::rows::Layout::Unified);
        assert_eq!(target(&files, &rows, None, None, Some(0)), None);
    }
}
