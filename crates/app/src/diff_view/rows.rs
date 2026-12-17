//! Pure (window-free) logic of the diff renderer: the flat row list that the
//! virtual list draws, row selection, the mapping from a row selection to a
//! `git_core::stage::LineSelection`, copy text, hunk navigation and display
//! text preparation. Everything here is unit-tested.

use std::collections::BTreeSet;
use std::ops::Range;

use git_core::diff::{ChangeKind, DiffLine, FileDiff, LineKind, side_by_side};
use git_core::stage::LineSelection;

/// Display width of a tab.
pub const TAB_WIDTH: usize = 4;
/// Lines longer than this (in chars) are cut when shown (not when copied).
pub const MAX_DISPLAY_CHARS: usize = 4000;

/// Unified (one column) or side-by-side layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Layout {
    #[default]
    Unified,
    Split,
}

/// How many context lines to ask git for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ContextLines {
    #[default]
    Three,
    Ten,
    WholeFile,
}

impl ContextLines {
    /// The `-U` value (`u32::MAX` = whole file, see `DiffOptions::context`).
    pub fn value(self) -> u32 {
        match self {
            Self::Three => 3,
            Self::Ten => 10,
            Self::WholeFile => u32::MAX,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Three => "3",
            Self::Ten => "10",
            Self::WholeFile => "All",
        }
    }

    pub const ALL: [ContextLines; 3] = [Self::Three, Self::Ten, Self::WholeFile];
}

/// User preferences of the diff view (shared by all diff views in-process).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DiffPrefs {
    pub layout: Layout,
    pub wrap: bool,
    pub ignore_whitespace: bool,
    pub context: ContextLines,
    /// Syntax-aware diff from difftastic instead of the line diff.
    pub syntax: bool,
}

/// One row of the virtual list. Indices point into the rendered
/// `Vec<FileDiff>` (`file`), `FileDiff::hunks` (`hunk`) and `Hunk::lines`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Row {
    /// File header (only when several files are shown).
    File { file: usize },
    /// One-line notice for a file without displayable hunks (binary, too
    /// large, submodule, rename or mode change only).
    Notice { file: usize },
    /// `@@` hunk header.
    Hunk { file: usize, hunk: usize },
    /// Unified layout: one line of a hunk.
    Line {
        file: usize,
        hunk: usize,
        line: usize,
    },
    /// Side-by-side layout: old line on the left, new line on the right.
    Split {
        file: usize,
        hunk: usize,
        left: Option<usize>,
        right: Option<usize>,
    },
    /// `\ No newline at end of file` for the old (`left`) and/or new
    /// (`right`) side of the row above.
    NoNewline {
        file: usize,
        hunk: usize,
        left: bool,
        right: bool,
    },
}

impl Row {
    pub fn file(&self) -> usize {
        match *self {
            Row::File { file }
            | Row::Notice { file }
            | Row::Hunk { file, .. }
            | Row::Line { file, .. }
            | Row::Split { file, .. }
            | Row::NoNewline { file, .. } => file,
        }
    }

    pub fn hunk(&self) -> Option<usize> {
        match *self {
            Row::Hunk { hunk, .. }
            | Row::Line { hunk, .. }
            | Row::Split { hunk, .. }
            | Row::NoNewline { hunk, .. } => Some(hunk),
            Row::File { .. } | Row::Notice { .. } => None,
        }
    }
}

/// True when a file is shown as a notice instead of hunks.
pub fn shows_notice(file: &FileDiff) -> bool {
    file.binary || file.too_large || file.is_submodule || file.hunks.is_empty()
}

/// Builds the rows for `files` in the given layout.
pub fn build_rows(files: &[FileDiff], layout: Layout) -> Vec<Row> {
    let mut rows = Vec::new();
    let multi = files.len() > 1;
    for (fi, f) in files.iter().enumerate() {
        if multi {
            rows.push(Row::File { file: fi });
        }
        if shows_notice(f) {
            rows.push(Row::Notice { file: fi });
            continue;
        }
        for (hi, h) in f.hunks.iter().enumerate() {
            rows.push(Row::Hunk { file: fi, hunk: hi });
            match layout {
                Layout::Unified => {
                    for (li, l) in h.lines.iter().enumerate() {
                        rows.push(Row::Line {
                            file: fi,
                            hunk: hi,
                            line: li,
                        });
                        if l.no_newline_at_eof {
                            rows.push(Row::NoNewline {
                                file: fi,
                                hunk: hi,
                                left: l.kind != LineKind::Added,
                                right: l.kind != LineKind::Removed,
                            });
                        }
                    }
                }
                Layout::Split => {
                    for (left, right) in split_indices(h) {
                        rows.push(Row::Split {
                            file: fi,
                            hunk: hi,
                            left,
                            right,
                        });
                        let l_eof = left.is_some_and(|i| h.lines[i].no_newline_at_eof);
                        let r_eof = right.is_some_and(|i| h.lines[i].no_newline_at_eof);
                        if l_eof || r_eof {
                            rows.push(Row::NoNewline {
                                file: fi,
                                hunk: hi,
                                left: l_eof,
                                right: r_eof,
                            });
                        }
                    }
                }
            }
        }
    }
    rows
}

/// Side-by-side alignment of a hunk as line indices: runs
/// `git_core::diff::side_by_side` and maps its rows back to `hunk.lines`
/// (old-side lines appear in order on the left, new-side lines on the right).
pub fn split_indices(hunk: &git_core::diff::Hunk) -> Vec<(Option<usize>, Option<usize>)> {
    if let Some(align) = &hunk.align {
        return align.clone();
    }
    let old: Vec<usize> = (0..hunk.lines.len())
        .filter(|&i| hunk.lines[i].kind != LineKind::Added)
        .collect();
    let new: Vec<usize> = (0..hunk.lines.len())
        .filter(|&i| hunk.lines[i].kind != LineKind::Removed)
        .collect();
    let (mut oi, mut ni) = (0usize, 0usize);
    let mut out = Vec::new();
    for row in side_by_side(hunk) {
        let left = row.left.as_ref().and_then(|_| {
            let ix = old.get(oi).copied();
            oi += 1;
            ix
        });
        let right = row.right.as_ref().and_then(|_| {
            let ix = new.get(ni).copied();
            ni += 1;
            ix
        });
        debug_assert!(
            left.is_none_or(|i| Some(&hunk.lines[i]) == row.left.as_ref())
                && right.is_none_or(|i| Some(&hunk.lines[i]) == row.right.as_ref()),
            "side_by_side order changed"
        );
        out.push((left, right));
    }
    out
}

/// Row indices of the hunk headers, ascending.
pub fn hunk_rows(rows: &[Row]) -> Vec<usize> {
    rows.iter()
        .enumerate()
        .filter(|(_, r)| matches!(r, Row::Hunk { .. }))
        .map(|(i, _)| i)
        .collect()
}

/// The first hunk header after row `from` (`None` = before the first row).
pub fn next_hunk(hunks: &[usize], from: Option<usize>) -> Option<usize> {
    match from {
        None => hunks.first().copied(),
        Some(f) => hunks.iter().copied().find(|&h| h > f),
    }
}

/// The last hunk header before row `from`.
pub fn prev_hunk(hunks: &[usize], from: usize) -> Option<usize> {
    hunks.iter().rev().copied().find(|&h| h < from)
}

/// Which side of a side-by-side row a selection is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Side {
    /// Unified layout: the whole row.
    #[default]
    Both,
    /// Left (old) column.
    Old,
    /// Right (new) column.
    New,
}

/// A selection of rows: the range `anchor..=head` (either order) plus rows
/// toggled individually with ⌘-click.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowSelection {
    pub anchor: usize,
    pub head: usize,
    pub side: Side,
    /// Rows toggled with ⌘-click: selected when outside the range,
    /// deselected when inside it.
    pub toggled: BTreeSet<usize>,
}

impl RowSelection {
    pub fn single(row: usize, side: Side) -> Self {
        Self {
            anchor: row,
            head: row,
            side,
            toggled: BTreeSet::new(),
        }
    }

    /// The contiguous range part.
    pub fn range(&self) -> Range<usize> {
        self.anchor.min(self.head)..self.anchor.max(self.head) + 1
    }

    /// Moves the head (shift-click / drag).
    pub fn extend_to(&mut self, row: usize) {
        self.head = row;
    }

    /// ⌘-click: flips one row.
    pub fn toggle(&mut self, row: usize) {
        if !self.toggled.remove(&row) {
            self.toggled.insert(row);
        }
    }

    pub fn contains(&self, row: usize) -> bool {
        self.range().contains(&row) != self.toggled.contains(&row)
    }

    /// Selected rows in ascending order, clamped to `row_count`.
    pub fn rows(&self, row_count: usize) -> Vec<usize> {
        let r = self.range();
        let mut out: BTreeSet<usize> = (r.start..r.end.min(row_count)).collect();
        for &t in &self.toggled {
            if t >= row_count {
                continue;
            }
            if !out.remove(&t) {
                out.insert(t);
            }
        }
        out.into_iter().collect()
    }
}

/// The changed lines of file `file` covered by `sel`, as (hunk, line)
/// pairs of exactly the rendered `files[file]`.
pub fn line_selection(
    files: &[FileDiff],
    rows: &[Row],
    sel: &RowSelection,
    file: usize,
) -> LineSelection {
    let mut out = LineSelection::new();
    let Some(f) = files.get(file) else {
        return out;
    };
    let changed = |hunk: usize, line: usize| {
        f.hunks
            .get(hunk)
            .and_then(|h| h.lines.get(line))
            .is_some_and(|l| l.kind != LineKind::Context)
    };
    for r in sel.rows(rows.len()) {
        match rows[r] {
            Row::Line {
                file: fi,
                hunk,
                line,
            } if fi == file && changed(hunk, line) => out.add_line(hunk, line),
            Row::Split {
                file: fi,
                hunk,
                left,
                right,
            } if fi == file => {
                if sel.side != Side::New
                    && let Some(l) = left
                    && changed(hunk, l)
                {
                    out.add_line(hunk, l);
                }
                if sel.side != Side::Old
                    && let Some(l) = right
                    && changed(hunk, l)
                {
                    out.add_line(hunk, l);
                }
            }
            _ => {}
        }
    }
    out
}

/// Plain text of the selected rows: line contents without `+`/`-`
/// prefixes, one per line; headers and markers are skipped.
pub fn copy_text(files: &[FileDiff], rows: &[Row], sel: &RowSelection) -> String {
    let line = |file: usize, hunk: usize, line: usize| -> Option<&DiffLine> {
        files.get(file)?.hunks.get(hunk)?.lines.get(line)
    };
    let mut out: Vec<&str> = Vec::new();
    for r in sel.rows(rows.len()) {
        let picked = match rows[r] {
            Row::Line {
                file,
                hunk,
                line: l,
            } => line(file, hunk, l),
            Row::Split {
                file,
                hunk,
                left,
                right,
            } => {
                let side = match sel.side {
                    Side::Old => left,
                    Side::New => right,
                    Side::Both => right.or(left),
                };
                side.and_then(|l| line(file, hunk, l))
            }
            _ => None,
        };
        if let Some(l) = picked {
            out.push(l.text.strip_suffix('\r').unwrap_or(&l.text));
        }
    }
    out.join("\n")
}

/// Prepares a line for display: expands tabs, drops a trailing `\r`, shows
/// other control characters as `·`, cuts it after `max_chars` chars (adding
/// `…`), and remaps the byte ranges `intra` onto the result.
pub fn display_text(
    text: &str,
    intra: &[Range<usize>],
    max_chars: usize,
) -> (String, Vec<Range<usize>>) {
    let body = text.strip_suffix('\r').unwrap_or(text);
    let mut out = String::with_capacity(body.len());
    // (source byte offset, output byte offset) at every char boundary.
    let mut map: Vec<(usize, usize)> = Vec::with_capacity(body.len() + 1);
    let mut col = 0usize;
    let mut cut_at = body.len();
    for (i, c) in body.char_indices() {
        if col >= max_chars {
            cut_at = i;
            break;
        }
        map.push((i, out.len()));
        match c {
            '\t' => {
                let n = TAB_WIDTH - col % TAB_WIDTH;
                out.extend(std::iter::repeat_n(' ', n));
                col += n;
            }
            c if c.is_control() => {
                out.push('·');
                col += 1;
            }
            c => {
                out.push(c);
                col += 1;
            }
        }
    }
    let visible_len = out.len();
    map.push((cut_at, visible_len));
    if cut_at < body.len() {
        out.push('…');
    }
    let lookup = |b: usize| -> usize {
        if b >= cut_at {
            return visible_len;
        }
        match map.binary_search_by_key(&b, |&(s, _)| s) {
            Ok(i) => map[i].1,
            // Not on a char boundary (shouldn't happen): next boundary.
            Err(i) => map.get(i).map_or(visible_len, |m| m.1),
        }
    };
    let ranges = intra
        .iter()
        .map(|r| lookup(r.start)..lookup(r.end))
        .filter(|r| !r.is_empty())
        .collect();
    (out, ranges)
}

/// Old and new commit of a submodule change (from the `Subproject commit`
/// lines, falling back to the `index` line).
pub fn submodule_commits(file: &FileDiff) -> (Option<String>, Option<String>) {
    let mut old = None;
    let mut new = None;
    for l in file.hunks.iter().flat_map(|h| &h.lines) {
        let Some(rest) = l.text.strip_prefix("Subproject commit ") else {
            continue;
        };
        match l.kind {
            LineKind::Removed => old = Some(rest.trim().to_string()),
            LineKind::Added => new = Some(rest.trim().to_string()),
            LineKind::Context => {
                old.get_or_insert_with(|| rest.trim().to_string());
                new.get_or_insert_with(|| rest.trim().to_string());
            }
        }
    }
    let null = |o: &Option<String>| o.clone().filter(|s| s.bytes().any(|b| b != b'0'));
    (
        old.or_else(|| null(&file.old_oid)),
        new.or_else(|| null(&file.new_oid)),
    )
}

/// Short label for a change kind.
pub fn change_label(kind: ChangeKind) -> String {
    match kind {
        ChangeKind::Added => "Added".into(),
        ChangeKind::Deleted => "Deleted".into(),
        ChangeKind::Modified => "Modified".into(),
        ChangeKind::Renamed { similarity } => format!("Renamed ({similarity}%)"),
        ChangeKind::Copied { similarity } => format!("Copied ({similarity}%)"),
        ChangeKind::TypeChanged => "Type changed".into(),
    }
}

/// One-letter label that goes with the change colour.
pub fn change_letter(kind: ChangeKind) -> &'static str {
    match kind {
        ChangeKind::Added => "A",
        ChangeKind::Deleted => "D",
        ChangeKind::Modified => "M",
        ChangeKind::Renamed { .. } => "R",
        ChangeKind::Copied { .. } => "C",
        ChangeKind::TypeChanged => "T",
    }
}

/// The path to show: `old → new` for renames and copies.
pub fn display_path(file: &FileDiff) -> String {
    match file.change {
        ChangeKind::Renamed { .. } | ChangeKind::Copied { .. }
            if file.old_path != file.new_path =>
        {
            format!("{} → {}", file.old_path, file.new_path)
        }
        _ => file.path().to_string(),
    }
}

/// The one-line notice text for a file shown without hunks.
pub fn notice_text(file: &FileDiff) -> String {
    if file.too_large {
        "File too large to show".into()
    } else if file.is_submodule {
        match submodule_commits(file) {
            (Some(o), Some(n)) => format!("Submodule {} → {}", short(&o), short(&n)),
            (None, Some(n)) => format!("Submodule added at {}", short(&n)),
            (Some(o), None) => format!("Submodule removed (was {})", short(&o)),
            (None, None) => "Submodule changed".into(),
        }
    } else if file.binary {
        if file.is_image {
            "Image changed".into()
        } else {
            "Binary file changed".into()
        }
    } else if let (Some(a), Some(b)) = (file.old_mode, file.new_mode)
        && a != b
    {
        format!("Mode changed {a:o} → {b:o}")
    } else {
        match file.change {
            ChangeKind::Renamed { .. } => "Renamed without content changes".into(),
            ChangeKind::Copied { .. } => "Copied without content changes".into(),
            ChangeKind::Added => "Empty file added".into(),
            ChangeKind::Deleted => "Empty file deleted".into(),
            _ => "No content changes".into(),
        }
    }
}

/// First 10 characters of a commit id (keeps suffixes like `-dirty`).
pub fn short(oid: &str) -> String {
    let (id, rest) = oid.split_at(
        oid.find(|c: char| !c.is_ascii_hexdigit())
            .unwrap_or(oid.len()),
    );
    format!("{}{rest}", &id[..id.len().min(10)])
}

/// `1.2 KB`-style size.
pub fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut v = bytes as f64 / 1024.0;
    let mut u = 0;
    while v >= 1024.0 && u + 1 < UNITS.len() {
        v /= 1024.0;
        u += 1;
    }
    format!("{v:.1} {}", UNITS[u])
}

/// Digits needed for the largest line number in `files`.
pub fn line_number_digits(files: &[FileDiff]) -> usize {
    let max = files
        .iter()
        .flat_map(|f| &f.hunks)
        .map(|h| (h.old_start + h.old_lines).max(h.new_start + h.new_lines))
        .max()
        .unwrap_or(1);
    max.max(1).to_string().len()
}

/// The row with the longest text (used to size the horizontally scrolling list).
pub fn longest_row(files: &[FileDiff], rows: &[Row]) -> usize {
    let len = |file: usize, hunk: usize, line: Option<usize>| -> usize {
        line.and_then(|l| files[file].hunks[hunk].lines.get(l))
            .map_or(0, |l| l.text.len().min(MAX_DISPLAY_CHARS * 4))
    };
    let mut best = (0usize, 0usize);
    for (i, r) in rows.iter().enumerate() {
        let n = match *r {
            Row::Line { file, hunk, line } => len(file, hunk, Some(line)),
            Row::Split {
                file,
                hunk,
                left,
                right,
            } => len(file, hunk, left).max(len(file, hunk, right)),
            Row::Hunk { file, hunk } => files[file].hunks[hunk].section_header.len() + 30,
            Row::File { file } => display_path(&files[file]).len() + 20,
            _ => 0,
        };
        if n > best.1 {
            best = (i, n);
        }
    }
    best.0
}

/// The `@@ -a,b +c,d @@` text of a hunk header.
pub fn hunk_header_text(h: &git_core::diff::Hunk) -> String {
    let mut s = format!(
        "@@ -{},{} +{},{} @@",
        h.old_start, h.old_lines, h.new_start, h.new_lines
    );
    if !h.section_header.is_empty() {
        s.push(' ');
        s.push_str(&h.section_header);
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use git_core::diff::parse_unified;

    fn sample() -> Vec<FileDiff> {
        let p = b"diff --git a/f.txt b/f.txt\nindex 1111111..2222222 100644\n--- a/f.txt\n+++ b/f.txt\n@@ -1,4 +1,4 @@ fn main\n a\n-b\n-c\n+B\n d\n@@ -10,2 +10,3 @@\n x\n+y\n z\n\\ No newline at end of file\n";
        parse_unified(p).unwrap()
    }

    #[test]
    fn unified_rows() {
        let files = sample();
        let rows = build_rows(&files, Layout::Unified);
        use Row::*;
        assert_eq!(
            rows,
            vec![
                Hunk { file: 0, hunk: 0 },
                Line {
                    file: 0,
                    hunk: 0,
                    line: 0
                },
                Line {
                    file: 0,
                    hunk: 0,
                    line: 1
                },
                Line {
                    file: 0,
                    hunk: 0,
                    line: 2
                },
                Line {
                    file: 0,
                    hunk: 0,
                    line: 3
                },
                Line {
                    file: 0,
                    hunk: 0,
                    line: 4
                },
                Hunk { file: 0, hunk: 1 },
                Line {
                    file: 0,
                    hunk: 1,
                    line: 0
                },
                Line {
                    file: 0,
                    hunk: 1,
                    line: 1
                },
                Line {
                    file: 0,
                    hunk: 1,
                    line: 2
                },
                NoNewline {
                    file: 0,
                    hunk: 1,
                    left: true,
                    right: true
                },
            ]
        );
        assert_eq!(hunk_rows(&rows), vec![0, 6]);
    }

    #[test]
    fn split_rows_pair_removed_with_added() {
        let files = sample();
        let rows = build_rows(&files, Layout::Split);
        use Row::*;
        let s = |hunk, left, right| Split {
            file: 0,
            hunk,
            left,
            right,
        };
        assert_eq!(
            rows,
            vec![
                Hunk { file: 0, hunk: 0 },
                s(0, Some(0), Some(0)),
                s(0, Some(1), Some(3)),
                s(0, Some(2), None),
                s(0, Some(4), Some(4)),
                Hunk { file: 0, hunk: 1 },
                s(1, Some(0), Some(0)),
                s(1, None, Some(1)),
                s(1, Some(2), Some(2)),
                NoNewline {
                    file: 0,
                    hunk: 1,
                    left: true,
                    right: true
                },
            ]
        );
    }

    #[test]
    fn multi_file_rows_have_headers_and_notices() {
        let p = b"diff --git a/a b/a\nindex 1111111..2222222 100644\n--- a/a\n+++ b/a\n@@ -1 +1 @@\n-x\n+y\ndiff --git a/bin b/bin\nindex 3333333..4444444 100644\nBinary files a/bin and b/bin differ\n";
        let files = parse_unified(p).unwrap();
        let rows = build_rows(&files, Layout::Unified);
        use Row::*;
        assert_eq!(
            rows,
            vec![
                File { file: 0 },
                Hunk { file: 0, hunk: 0 },
                Line {
                    file: 0,
                    hunk: 0,
                    line: 0
                },
                Line {
                    file: 0,
                    hunk: 0,
                    line: 1
                },
                File { file: 1 },
                Notice { file: 1 },
            ]
        );
        assert_eq!(notice_text(&files[1]), "Binary file changed");
    }

    #[test]
    fn selection_maps_to_exact_lines_unified() {
        let files = sample();
        let rows = build_rows(&files, Layout::Unified);
        // Rows 1..=4: context a, -b, -c, +B -> only changed lines.
        let mut sel = RowSelection::single(1, Side::Both);
        sel.extend_to(4);
        let ls = line_selection(&files, &rows, &sel, 0);
        assert_eq!(ls, LineSelection::from_lines([(0, 1), (0, 2), (0, 3)]));
        // ⌘-click adds the `+y` line (row 8) and removes `-c` (row 3).
        sel.toggle(8);
        sel.toggle(3);
        let ls = line_selection(&files, &rows, &sel, 0);
        assert_eq!(ls, LineSelection::from_lines([(0, 1), (0, 3), (1, 1)]));
        // Header and marker rows contribute nothing.
        let sel = RowSelection::single(10, Side::Both);
        assert!(line_selection(&files, &rows, &sel, 0).is_empty());
        let sel = RowSelection::single(0, Side::Both);
        assert!(line_selection(&files, &rows, &sel, 0).is_empty());
    }

    #[test]
    fn selection_maps_to_exact_lines_split() {
        let files = sample();
        let rows = build_rows(&files, Layout::Split);
        let mut sel = RowSelection::single(2, Side::Old);
        sel.extend_to(3);
        assert_eq!(
            line_selection(&files, &rows, &sel, 0),
            LineSelection::from_lines([(0, 1), (0, 2)])
        );
        sel.side = Side::New;
        assert_eq!(
            line_selection(&files, &rows, &sel, 0),
            LineSelection::from_lines([(0, 3)])
        );
        sel.side = Side::Both;
        assert_eq!(
            line_selection(&files, &rows, &sel, 0),
            LineSelection::from_lines([(0, 1), (0, 2), (0, 3)])
        );
        // Wrong file index selects nothing.
        assert!(line_selection(&files, &rows, &sel, 1).is_empty());
    }

    #[test]
    fn selection_rows_and_toggles() {
        let mut s = RowSelection::single(5, Side::Both);
        s.extend_to(2);
        assert_eq!(s.range(), 2..6);
        assert_eq!(s.rows(100), vec![2, 3, 4, 5]);
        s.toggle(3);
        s.toggle(9);
        assert!(!s.contains(3) && s.contains(9) && s.contains(4));
        assert_eq!(s.rows(100), vec![2, 4, 5, 9]);
        assert_eq!(s.rows(5), vec![2, 4]);
        s.toggle(9);
        assert!(!s.contains(9));
    }

    #[test]
    fn copy_text_without_prefixes() {
        let files = sample();
        let rows = build_rows(&files, Layout::Unified);
        let mut sel = RowSelection::single(0, Side::Both);
        sel.extend_to(5);
        assert_eq!(copy_text(&files, &rows, &sel), "a\nb\nc\nB\nd");

        let rows = build_rows(&files, Layout::Split);
        let mut sel = RowSelection::single(1, Side::Old);
        sel.extend_to(4);
        assert_eq!(copy_text(&files, &rows, &sel), "a\nb\nc\nd");
        sel.side = Side::New;
        assert_eq!(copy_text(&files, &rows, &sel), "a\nB\nd");
    }

    #[test]
    fn hunk_navigation() {
        let h = vec![0, 6, 20];
        assert_eq!(next_hunk(&h, None), Some(0));
        assert_eq!(next_hunk(&h, Some(0)), Some(6));
        assert_eq!(next_hunk(&h, Some(3)), Some(6));
        assert_eq!(next_hunk(&h, Some(20)), None);
        assert_eq!(prev_hunk(&h, 20), Some(6));
        assert_eq!(prev_hunk(&h, 7), Some(6));
        assert_eq!(prev_hunk(&h, 0), None);
        assert_eq!(next_hunk(&[], None), None);
    }

    #[test]
    fn display_text_expands_tabs_and_remaps() {
        let (s, r) = display_text("\tab\tc\r", &[1..3, 4..5], 100);
        assert_eq!(s, "    ab  c");
        assert_eq!(r, vec![4..6, 8..9]);
        // Multi-byte chars keep their ranges.
        let (s, r) = display_text("é=ü", &[0..2, 3..5], 100);
        assert_eq!(s, "é=ü");
        assert_eq!(r, vec![0..2, 3..5]);
        // Cut long lines; ranges past the cut are clamped or dropped.
        let (s, r) = display_text("abcdefgh", &[2..6, 6..8], 4);
        assert_eq!(s, "abcd…");
        assert_eq!(r, vec![2..4]);
        let (s, _) = display_text("a\u{7}b", &[], 10);
        assert_eq!(s, "a·b");
    }

    #[test]
    fn submodule_and_labels() {
        let p = b"diff --git a/sm b/sm\nindex 1234567..89abcde 160000\n--- a/sm\n+++ b/sm\n@@ -1 +1 @@\n-Subproject commit 1234567890abcdef1234567890abcdef12345678\n+Subproject commit 89abcdef0123456789abcdef0123456789abcdef-dirty\n";
        let f = &parse_unified(p).unwrap()[0];
        assert!(f.is_submodule);
        let (o, n) = submodule_commits(f);
        assert_eq!(
            o.as_deref(),
            Some("1234567890abcdef1234567890abcdef12345678")
        );
        assert!(n.unwrap().ends_with("-dirty"));
        assert_eq!(notice_text(f), "Submodule 1234567890 → 89abcdef01-dirty");
        assert_eq!(
            build_rows(std::slice::from_ref(f), Layout::Unified),
            vec![Row::Notice { file: 0 }]
        );
        assert_eq!(human_size(10), "10 B");
        assert_eq!(human_size(1536), "1.5 KB");
        assert_eq!(human_size(3 * 1024 * 1024), "3.0 MB");
        assert_eq!(
            change_label(ChangeKind::Renamed { similarity: 90 }),
            "Renamed (90%)"
        );
    }

    #[test]
    fn hunk_header_and_digits() {
        let files = sample();
        assert_eq!(
            hunk_header_text(&files[0].hunks[0]),
            "@@ -1,4 +1,4 @@ fn main"
        );
        assert_eq!(line_number_digits(&files), 2);
        let rows = build_rows(&files, Layout::Unified);
        let longest = longest_row(&files, &rows);
        assert!(matches!(rows[longest], Row::Hunk { .. }));
    }
}
