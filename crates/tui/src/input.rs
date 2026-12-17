//! Small text editors: one line (prompts) and many lines (commit body).
//! Cursor moves by grapheme cluster so Thai and other combining scripts edit
//! as whole characters; widths come from `unicode-width`.

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

/// Byte offset of the grapheme boundary before `at`.
fn prev_boundary(s: &str, at: usize) -> usize {
    s[..at]
        .grapheme_indices(true)
        .next_back()
        .map(|(i, _)| i)
        .unwrap_or(0)
}

/// Byte offset of the grapheme boundary after `at`.
fn next_boundary(s: &str, at: usize) -> usize {
    s[at..]
        .graphemes(true)
        .next()
        .map(|g| at + g.len())
        .unwrap_or(s.len())
}

/// Start of the word before `at` (for ctrl-w / alt-backspace).
fn word_start(s: &str, at: usize) -> usize {
    let before = &s[..at];
    let trimmed = before.trim_end();
    trimmed
        .rfind(char::is_whitespace)
        .map(|i| i + trimmed[i..].chars().next().map_or(1, char::len_utf8))
        .unwrap_or(0)
}

/// What a key did to an editor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edit {
    /// The key changed the text or moved the cursor.
    Handled,
    /// The key means nothing to the editor.
    Ignored,
}

/// A one-line editor.
#[derive(Debug, Clone, Default)]
pub struct LineInput {
    pub text: String,
    /// Byte offset of the cursor.
    pub cursor: usize,
    /// Draw `•` instead of the text (passwords).
    pub secret: bool,
}

impl LineInput {
    pub fn new(text: impl Into<String>) -> Self {
        let text = text.into();
        let cursor = text.len();
        Self {
            text,
            cursor,
            secret: false,
        }
    }

    pub fn secret() -> Self {
        Self {
            secret: true,
            ..Self::default()
        }
    }

    pub fn insert_str(&mut self, s: &str) {
        let s: String = s.chars().filter(|c| *c != '\n' && *c != '\r').collect();
        self.text.insert_str(self.cursor, &s);
        self.cursor += s.len();
    }

    pub fn handle(&mut self, key: KeyEvent) -> Edit {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        match key.code {
            KeyCode::Char('a') if ctrl => self.cursor = 0,
            KeyCode::Char('e') if ctrl => self.cursor = self.text.len(),
            KeyCode::Char('u') if ctrl => {
                self.text.drain(..self.cursor);
                self.cursor = 0;
            }
            KeyCode::Char('k') if ctrl => self.text.truncate(self.cursor),
            KeyCode::Char('w') if ctrl => self.delete_word(),
            KeyCode::Backspace if alt || ctrl => self.delete_word(),
            KeyCode::Char(c) if !ctrl => {
                let mut b = [0u8; 4];
                self.insert_str(c.encode_utf8(&mut b));
            }
            KeyCode::Backspace => {
                if self.cursor > 0 {
                    let p = prev_boundary(&self.text, self.cursor);
                    self.text.drain(p..self.cursor);
                    self.cursor = p;
                }
            }
            KeyCode::Delete => {
                if self.cursor < self.text.len() {
                    let n = next_boundary(&self.text, self.cursor);
                    self.text.drain(self.cursor..n);
                }
            }
            KeyCode::Left => self.cursor = prev_boundary(&self.text, self.cursor),
            KeyCode::Right => self.cursor = next_boundary(&self.text, self.cursor),
            KeyCode::Home => self.cursor = 0,
            KeyCode::End => self.cursor = self.text.len(),
            _ => return Edit::Ignored,
        }
        Edit::Handled
    }

    fn delete_word(&mut self) {
        let s = word_start(&self.text, self.cursor);
        self.text.drain(s..self.cursor);
        self.cursor = s;
    }

    /// Text to draw.
    pub fn display(&self) -> String {
        if self.secret {
            "•".repeat(self.text.graphemes(true).count())
        } else {
            self.text.clone()
        }
    }

    /// Columns from the start of the text to the cursor.
    pub fn cursor_col(&self) -> usize {
        if self.secret {
            self.text[..self.cursor].graphemes(true).count()
        } else {
            self.text[..self.cursor].width()
        }
    }

    /// The visible part of the text for a box `width` columns wide, and the
    /// cursor column inside it.
    pub fn window(&self, width: usize) -> (String, usize) {
        let full = self.display();
        let col = self.cursor_col();
        if width == 0 {
            return (String::new(), 0);
        }
        // Scroll so the cursor stays inside the box.
        let skip = col.saturating_sub(width.saturating_sub(1));
        let mut out = String::new();
        let mut x = 0;
        for g in full.graphemes(true) {
            let w = g.width();
            if x >= skip && x + w - skip <= width {
                out.push_str(g);
            }
            x += w;
        }
        (out, col - skip)
    }
}

/// A multi-line editor (commit description).
#[derive(Debug, Clone)]
pub struct TextArea {
    pub lines: Vec<String>,
    pub row: usize,
    /// Byte offset in `lines[row]`.
    pub col: usize,
    /// First visible line.
    pub scroll: usize,
}

impl Default for TextArea {
    fn default() -> Self {
        Self {
            lines: vec![String::new()],
            row: 0,
            col: 0,
            scroll: 0,
        }
    }
}

impl TextArea {
    pub fn new(text: &str) -> Self {
        let mut lines: Vec<String> = text
            .split('\n')
            .map(|l| l.trim_end_matches('\r').to_string())
            .collect();
        if lines.is_empty() {
            lines.push(String::new());
        }
        let row = lines.len() - 1;
        let col = lines[row].len();
        Self {
            lines,
            row,
            col,
            scroll: 0,
        }
    }

    pub fn text(&self) -> String {
        self.lines.join("\n")
    }

    pub fn insert_str(&mut self, s: &str) {
        for (i, part) in s.split('\n').enumerate() {
            if i > 0 {
                self.newline();
            }
            let part = part.trim_end_matches('\r');
            self.lines[self.row].insert_str(self.col, part);
            self.col += part.len();
        }
    }

    fn newline(&mut self) {
        let rest = self.lines[self.row].split_off(self.col);
        self.lines.insert(self.row + 1, rest);
        self.row += 1;
        self.col = 0;
    }

    /// Byte offset in `line` closest to display column `x`.
    fn col_at(line: &str, x: usize) -> usize {
        let mut w = 0;
        for (i, g) in line.grapheme_indices(true) {
            if w >= x {
                return i;
            }
            w += g.width();
        }
        line.len()
    }

    fn move_vertical(&mut self, down: bool) {
        let x = self.lines[self.row][..self.col].width();
        if down && self.row + 1 < self.lines.len() {
            self.row += 1;
        } else if !down && self.row > 0 {
            self.row -= 1;
        } else {
            return;
        }
        self.col = Self::col_at(&self.lines[self.row], x);
    }

    pub fn handle(&mut self, key: KeyEvent) -> Edit {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        match key.code {
            KeyCode::Enter => self.newline(),
            KeyCode::Char('a') if ctrl => self.col = 0,
            KeyCode::Char('e') if ctrl => self.col = self.lines[self.row].len(),
            KeyCode::Char('k') if ctrl => self.lines[self.row].truncate(self.col),
            KeyCode::Char('u') if ctrl => {
                self.lines[self.row].drain(..self.col);
                self.col = 0;
            }
            KeyCode::Char('w') if ctrl => self.delete_word(),
            KeyCode::Backspace if alt || ctrl => self.delete_word(),
            KeyCode::Char(c) if !ctrl => {
                let mut b = [0u8; 4];
                self.insert_str(c.encode_utf8(&mut b));
            }
            KeyCode::Backspace => {
                if self.col > 0 {
                    let line = &mut self.lines[self.row];
                    let p = prev_boundary(line, self.col);
                    line.drain(p..self.col);
                    self.col = p;
                } else if self.row > 0 {
                    let cur = self.lines.remove(self.row);
                    self.row -= 1;
                    self.col = self.lines[self.row].len();
                    self.lines[self.row].push_str(&cur);
                }
            }
            KeyCode::Delete => {
                let len = self.lines[self.row].len();
                if self.col < len {
                    let line = &mut self.lines[self.row];
                    let n = next_boundary(line, self.col);
                    line.drain(self.col..n);
                } else if self.row + 1 < self.lines.len() {
                    let next = self.lines.remove(self.row + 1);
                    self.lines[self.row].push_str(&next);
                }
            }
            KeyCode::Left => {
                if self.col > 0 {
                    self.col = prev_boundary(&self.lines[self.row], self.col);
                } else if self.row > 0 {
                    self.row -= 1;
                    self.col = self.lines[self.row].len();
                }
            }
            KeyCode::Right => {
                if self.col < self.lines[self.row].len() {
                    self.col = next_boundary(&self.lines[self.row], self.col);
                } else if self.row + 1 < self.lines.len() {
                    self.row += 1;
                    self.col = 0;
                }
            }
            KeyCode::Up => self.move_vertical(false),
            KeyCode::Down => self.move_vertical(true),
            KeyCode::Home => self.col = 0,
            KeyCode::End => self.col = self.lines[self.row].len(),
            _ => return Edit::Ignored,
        }
        Edit::Handled
    }

    fn delete_word(&mut self) {
        let line = &mut self.lines[self.row];
        let s = word_start(line, self.col);
        line.drain(s..self.col);
        self.col = s;
    }

    /// Keeps the cursor row inside a box `height` rows tall.
    pub fn scroll_to_cursor(&mut self, height: usize) {
        if height == 0 {
            return;
        }
        if self.row < self.scroll {
            self.scroll = self.row;
        } else if self.row >= self.scroll + height {
            self.scroll = self.row + 1 - height;
        }
    }

    pub fn cursor_col(&self) -> usize {
        self.lines[self.row][..self.col].width()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn thai_backspace_removes_whole_cluster() {
        let mut i = LineInput::new("กี่");
        // "กี่" is one grapheme: base + two combining marks.
        assert_eq!(i.cursor_col(), 1);
        i.handle(key(KeyCode::Backspace));
        assert_eq!(i.text, "");
    }

    #[test]
    fn ctrl_w_deletes_previous_word() {
        let mut i = LineInput::new("fix the bug");
        i.handle(KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL));
        assert_eq!(i.text, "fix the ");
    }

    #[test]
    fn window_keeps_cursor_visible() {
        let i = LineInput::new("abcdefghij");
        let (shown, col) = i.window(5);
        assert_eq!(shown, "ghij");
        assert_eq!(col, 4);
    }

    #[test]
    fn textarea_joins_lines_on_backspace() {
        let mut t = TextArea::new("one\ntwo");
        t.row = 1;
        t.col = 0;
        t.handle(key(KeyCode::Backspace));
        assert_eq!(t.text(), "onetwo");
        t.handle(key(KeyCode::Enter));
        assert_eq!(t.text(), "one\ntwo");
    }
}
