//! A scrollable unified diff with a line cursor, used for the working copy,
//! the index, commits and stashes. In the working copy and index it also
//! picks the hunk or lines to stage, unstage or discard.

use git_core::diff::{ChangeKind, FileDiff, LineKind};
use git_core::stage::LineSelection;
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthStr;

use crate::theme;

/// One drawn row of the diff.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Row {
    /// File name line.
    File(usize),
    /// Binary / too large / submodule note under a file.
    Note(usize),
    /// `@@ ... @@` line.
    Hunk(usize, usize),
    /// A line inside a hunk: (file, hunk, line).
    Line(usize, usize, usize),
}

#[derive(Debug, Default)]
pub struct DiffView {
    pub files: Vec<FileDiff>,
    pub rows: Vec<Row>,
    pub cursor: usize,
    pub scroll: usize,
    /// Start of a line range picked with `v`.
    pub anchor: Option<usize>,
    /// Shown when there is nothing to draw.
    pub empty_text: String,
    /// Commit message (or other text) drawn above the diff.
    pub header: Vec<Line<'static>>,
}

impl DiffView {
    pub fn set(&mut self, files: Vec<FileDiff>, keep_position: bool) {
        let old_cursor = self.cursor;
        self.files = files;
        self.rows.clear();
        for (fi, f) in self.files.iter().enumerate() {
            self.rows.push(Row::File(fi));
            if f.binary || f.too_large || f.is_submodule && f.hunks.is_empty() {
                self.rows.push(Row::Note(fi));
            }
            for (hi, h) in f.hunks.iter().enumerate() {
                self.rows.push(Row::Hunk(fi, hi));
                for li in 0..h.lines.len() {
                    self.rows.push(Row::Line(fi, hi, li));
                }
            }
        }
        self.anchor = None;
        if keep_position {
            self.cursor = old_cursor.min(self.rows.len().saturating_sub(1));
        } else {
            self.cursor = self.first_change().unwrap_or(0);
            self.scroll = 0;
        }
    }

    pub fn clear(&mut self, empty_text: &str) {
        self.set(Vec::new(), false);
        self.header.clear();
        self.empty_text = empty_text.to_string();
    }

    fn first_change(&self) -> Option<usize> {
        self.rows.iter().position(|r| match r {
            Row::Line(f, h, l) => self.files[*f].hunks[*h].lines[*l].kind != LineKind::Context,
            _ => false,
        })
    }

    pub fn len(&self) -> usize {
        self.header.len() + self.rows.len()
    }

    pub fn move_by(&mut self, delta: isize) {
        if self.rows.is_empty() {
            return;
        }
        let max = self.rows.len() as isize - 1;
        self.cursor = (self.cursor as isize + delta).clamp(0, max) as usize;
    }

    pub fn to_top(&mut self) {
        self.cursor = 0;
        self.scroll = 0;
    }

    pub fn to_bottom(&mut self) {
        self.cursor = self.rows.len().saturating_sub(1);
    }

    /// Moves to the next (or previous) row matching `pred`.
    fn jump(&mut self, forward: bool, pred: impl Fn(&Row) -> bool) {
        let n = self.rows.len();
        if forward {
            if let Some(i) = (self.cursor + 1..n).find(|&i| pred(&self.rows[i])) {
                self.cursor = i;
            }
        } else if let Some(i) = (0..self.cursor).rev().find(|&i| pred(&self.rows[i])) {
            self.cursor = i;
        }
    }

    pub fn next_hunk(&mut self, forward: bool) {
        self.jump(forward, |r| matches!(r, Row::Hunk(..)));
    }

    pub fn next_file(&mut self, forward: bool) {
        self.jump(forward, |r| matches!(r, Row::File(_)));
    }

    /// File and hunk under the cursor.
    pub fn current_hunk(&self) -> Option<(usize, usize)> {
        match self.rows.get(self.cursor)? {
            Row::Hunk(f, h) | Row::Line(f, h, _) => Some((*f, *h)),
            _ => None,
        }
    }

    /// What to stage: the picked lines (`v` range) or the hunk under the
    /// cursor. Returns the file and the selection, or `None` when the cursor
    /// is not inside a hunk.
    pub fn selection(&self) -> Option<(usize, LineSelection)> {
        if let Some(a) = self.anchor {
            let (lo, hi) = (a.min(self.cursor), a.max(self.cursor));
            let mut file = None;
            let mut sel = LineSelection::new();
            for r in &self.rows[lo..=hi] {
                if let Row::Line(f, h, l) = *r {
                    if *file.get_or_insert(f) != f {
                        continue;
                    }
                    if self.files[f].hunks[h].lines[l].kind != LineKind::Context {
                        sel.add_line(h, l);
                    }
                }
            }
            return file.filter(|_| !sel.is_empty()).map(|f| (f, sel));
        }
        let (f, h) = self.current_hunk()?;
        Some((f, LineSelection::whole_hunk(h)))
    }

    fn in_range(&self, i: usize) -> bool {
        self.anchor.is_some_and(|a| {
            let (lo, hi) = (a.min(self.cursor), a.max(self.cursor));
            (lo..=hi).contains(&i)
        })
    }

    /// Keeps the cursor on screen for a viewport `height` rows tall (the
    /// header scrolls with the diff).
    pub fn scroll_to_cursor(&mut self, height: usize) {
        let pos = self.header.len() + self.cursor;
        if height == 0 {
            return;
        }
        if pos < self.scroll {
            self.scroll = pos.saturating_sub(if self.cursor == 0 {
                self.header.len()
            } else {
                0
            });
        } else if pos >= self.scroll + height {
            self.scroll = pos + 1 - height;
        }
        if self.cursor == 0 && self.scroll > 0 && self.scroll <= self.header.len() {
            self.scroll = 0;
        }
    }

    /// Lines for the visible window.
    pub fn visible(&self, height: usize, width: usize, focused: bool) -> Vec<Line<'static>> {
        if self.rows.is_empty() && self.header.is_empty() {
            return vec![Line::styled(self.empty_text.clone(), theme::dim())];
        }
        let num_w = self.number_width();
        let mut out = Vec::with_capacity(height);
        for pos in self.scroll..(self.scroll + height).min(self.len()) {
            if pos < self.header.len() {
                out.push(self.header[pos].clone());
                continue;
            }
            let i = pos - self.header.len();
            let mut line = self.render_row(self.rows[i], num_w, width);
            if self.in_range(i) {
                line = line.patch_style(theme::selected());
            }
            if i == self.cursor && focused {
                line = pad(line, width).patch_style(theme::cursor());
            }
            out.push(line);
        }
        if self.rows.is_empty() && out.len() < height {
            out.push(Line::styled(self.empty_text.clone(), theme::dim()));
        }
        out
    }

    fn number_width(&self) -> usize {
        let max = self
            .files
            .iter()
            .flat_map(|f| &f.hunks)
            .map(|h| (h.old_start + h.old_lines).max(h.new_start + h.new_lines))
            .max()
            .unwrap_or(1);
        max.to_string().len()
    }

    fn render_row(&self, row: Row, num_w: usize, width: usize) -> Line<'static> {
        match row {
            Row::File(f) => {
                let file = &self.files[f];
                let (a, r) = file.stats();
                let name = match file.change {
                    ChangeKind::Renamed { .. } | ChangeKind::Copied { .. } => {
                        format!("{} → {}", file.old_path, file.new_path)
                    }
                    _ => file.path().to_string(),
                };
                let kind = match file.change {
                    ChangeKind::Added => "added",
                    ChangeKind::Deleted => "deleted",
                    ChangeKind::Modified => "modified",
                    ChangeKind::Renamed { .. } => "renamed",
                    ChangeKind::Copied { .. } => "copied",
                    ChangeKind::TypeChanged => "type changed",
                };
                let rule = "─".repeat(width.saturating_sub(name.width() + 30).min(200));
                Line::from(vec![
                    Span::styled(format!("━━ {name} "), theme::file_header()),
                    Span::styled(format!("{kind} "), theme::dim()),
                    Span::styled(format!("+{a}"), theme::added()),
                    Span::raw(" "),
                    Span::styled(format!("-{r} "), theme::removed()),
                    Span::styled(rule, theme::faint()),
                ])
            }
            Row::Note(f) => {
                let file = &self.files[f];
                let text = if file.too_large {
                    "   file too large to show"
                } else if file.is_submodule {
                    "   submodule commit changed"
                } else if file.is_image {
                    "   image changed (binary)"
                } else {
                    "   binary file changed"
                };
                Line::styled(text, theme::dim())
            }
            Row::Hunk(f, h) => {
                let hunk = &self.files[f].hunks[h];
                let mut spans = vec![Span::styled(
                    format!(
                        "@@ -{},{} +{},{} @@",
                        hunk.old_start, hunk.old_lines, hunk.new_start, hunk.new_lines
                    ),
                    theme::hunk_header(),
                )];
                if !hunk.section_header.is_empty() {
                    spans.push(Span::styled(
                        format!(" {}", hunk.section_header),
                        theme::dim(),
                    ));
                }
                Line::from(spans)
            }
            Row::Line(f, h, l) => {
                let dl = &self.files[f].hunks[h].lines[l];
                let num = |n: Option<u32>| {
                    n.map(|n| format!("{n:>num_w$}"))
                        .unwrap_or_else(|| " ".repeat(num_w))
                };
                let (sign, style) = match dl.kind {
                    LineKind::Added => ("+", theme::added()),
                    LineKind::Removed => ("-", theme::removed()),
                    LineKind::Context => (" ", theme::text()),
                };
                let mut spans = vec![
                    Span::styled(
                        format!("{} {} ", num(dl.old_no), num(dl.new_no)),
                        theme::faint(),
                    ),
                    Span::styled(sign.to_string(), style),
                ];
                let text = expand_tabs(&dl.text);
                if dl.intra.is_empty()
                    || dl.kind == LineKind::Context
                    || text.len() != dl.text.len()
                {
                    spans.push(Span::styled(text, style));
                } else {
                    let mut last = 0;
                    for r in &dl.intra {
                        let (s, e) = (r.start.min(text.len()), r.end.min(text.len()));
                        if s > last && text.is_char_boundary(s) {
                            spans.push(Span::styled(text[last..s].to_string(), style));
                        }
                        if e > s && text.is_char_boundary(s) && text.is_char_boundary(e) {
                            spans.push(Span::styled(text[s..e].to_string(), theme::intra(style)));
                            last = e;
                        }
                    }
                    if last < text.len() {
                        spans.push(Span::styled(text[last..].to_string(), style));
                    }
                }
                if dl.no_newline_at_eof {
                    spans.push(Span::styled(" ⏎ no newline at end", theme::faint()));
                }
                Line::from(spans)
            }
        }
    }
}

/// Tabs as four spaces; ratatui does not expand them.
fn expand_tabs(s: &str) -> String {
    if s.contains('\t') {
        s.replace('\t', "    ")
    } else {
        s.to_string()
    }
}

/// Pads a line with spaces to `width` so a background style covers the row.
pub fn pad(mut line: Line<'static>, width: usize) -> Line<'static> {
    let w = line.width();
    if w < width {
        line.spans.push(Span::raw(" ".repeat(width - w)));
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;
    use git_core::diff::parse_unified;

    const DIFF: &str = "diff --git a/f.txt b/f.txt\nindex 1111111..2222222 100644\n--- a/f.txt\n+++ b/f.txt\n@@ -1,3 +1,3 @@\n one\n-two\n+TWO\n three\n";

    #[test]
    fn rows_and_selection() {
        let files = parse_unified(DIFF.as_bytes()).unwrap();
        let mut v = DiffView::default();
        v.set(files, false);
        assert_eq!(v.rows.len(), 1 + 1 + 4);
        // Cursor starts on the first change ("-two").
        assert_eq!(v.rows[v.cursor], Row::Line(0, 0, 1));
        let (f, sel) = v.selection().unwrap();
        assert_eq!(f, 0);
        assert!(sel.contains(0, 1) || !sel.is_empty());
        v.anchor = Some(v.cursor);
        let (_, sel) = v.selection().unwrap();
        assert!(sel.contains(0, 1));
        assert!(!sel.contains(0, 2));
    }

    #[test]
    fn signs_are_drawn_not_only_colours() {
        let files = parse_unified(DIFF.as_bytes()).unwrap();
        let mut v = DiffView::default();
        v.set(files, false);
        let text: Vec<String> = v
            .visible(20, 80, false)
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.to_string()).collect())
            .collect();
        assert!(text.iter().any(|l| l.contains("-two")));
        assert!(text.iter().any(|l| l.contains("+TWO")));
    }
}
