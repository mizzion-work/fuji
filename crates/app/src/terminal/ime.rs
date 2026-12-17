//! Text input for the terminal: which keystrokes the key handler turns into
//! PTY bytes, which are left to the platform's text input system (IME,
//! dead keys, press-and-hold accents, Thai and other non-Latin layouts),
//! and the composition (preedit) state behind GPUI's `InputHandler`.
//!
//! # Routing rule
//!
//! Every key press first reaches `TerminalView::on_key_down`, which asks
//! [`route_key`]:
//!
//! 1. **⌘ held** → [`KeyRoute::Ignore`]. App shortcuts (copy, paste, close
//!    tab) stay actions and never reach the PTY or the IME.
//! 2. **Non-printing keys** (Enter, Backspace, Tab, Escape, arrows,
//!    Home/End, Insert/Delete, PageUp/PageDown, F1–F12), with any
//!    modifiers → [`KeyRoute::Pty`] with the xterm bytes from
//!    [`keys::key_to_bytes`].
//! 3. **Ctrl held** → [`KeyRoute::Pty`] (control codes; ⌥ adds ESC when it
//!    acts as Meta).
//! 4. **⌥ held and Option-as-Meta on** → [`KeyRoute::Pty`] with ESC + the
//!    unmodified key, never the character macOS would compose.
//! 5. **Everything else that produces text** (plain and shifted keys, ⌥
//!    keys when ⌥ is not Meta, dead keys, Thai/other layouts) →
//!    [`KeyRoute::Text`]: the handler does *not* consume it, so GPUI hands
//!    the key to the platform input system, which calls the view's input
//!    handler with committed text (`replace_text_in_range`) or preedit text
//!    (`replace_and_mark_text_in_range`).
//! 6. Anything else (bare modifiers, unknown keys) → [`KeyRoute::Ignore`].
//!
//! A key is therefore either sent by the key handler or by the input
//! handler, never both. On macOS the IME sees non-printing keys first
//! (GPUI sends them through `-[NSTextInputContext handleEvent:]`); while it
//! composes it consumes them, otherwise it hands them back through
//! `doCommandBySelector:` to the key handler, so Enter that commits a
//! Japanese conversion is not also sent as `\r`.
//!
//! Committed text goes to the PTY as UTF-8 exactly as given (Thai
//! combining marks and multi-code-point emoji stay intact; a typed newline
//! becomes `\r` like Enter). Only real pastes use bracketed paste.
//!
//! # Document model
//!
//! The IME sees a tiny "document": the last few characters committed since
//! the key handler last sent something (they are already in the PTY) and
//! the preedit text (not sent). When the IME replaces committed characters
//! (the press-and-hold accent picker turns the typed `e` into `é`), the
//! view erases them with one DEL per spacing character before sending the
//! replacement. Ranges are UTF-16 code units, as GPUI and AppKit use.

use std::ops::Range;

use gpui_kit::Keystroke;

use super::keys::{self, KeyMode};

/// What the key handler does with a key press.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyRoute {
    /// Send these bytes to the PTY and stop the event.
    Pty(Vec<u8>),
    /// Leave the key to the platform text input (IME, layout, dead keys).
    Text,
    /// Not terminal input (⌘ shortcuts, bare modifiers).
    Ignore,
}

/// Decides who handles a key press. See the module docs for the rule.
pub fn route_key(ks: &Keystroke, mode: KeyMode) -> KeyRoute {
    let m = ks.modifiers;
    if m.platform {
        return KeyRoute::Ignore;
    }
    let key = ks.key.as_str();
    if keys::is_special_key(key) || m.control || (m.alt && mode.option_as_meta) {
        return match keys::key_to_bytes(ks, mode) {
            Some(bytes) => KeyRoute::Pty(bytes),
            None => KeyRoute::Ignore,
        };
    }
    let has_text = ks
        .key_char
        .as_deref()
        .is_some_and(|t| !t.is_empty() && !t.chars().any(char::is_control));
    // A dead key has no `key_char`, but the input method still wants it.
    if has_text || key == "space" || key.chars().count() == 1 {
        KeyRoute::Text
    } else {
        KeyRoute::Ignore
    }
}

/// DEL: what Backspace sends (erases one character in a shell).
const DEL: u8 = 0x7f;

/// Bytes for text typed (not pasted): UTF-8, newlines as carriage returns.
pub fn typed_bytes(text: &str) -> Vec<u8> {
    text.replace("\r\n", "\r").replace('\n', "\r").into_bytes()
}

/// How many cells `c` takes in the grid (an estimate good enough to place
/// the IME window: combining marks 0, East Asian wide and emoji 2).
pub fn char_cells(c: char) -> usize {
    let u = c as u32;
    let zero = matches!(u,
        0x0300..=0x036F // combining diacritics
        | 0x0E31 | 0x0E34..=0x0E3A | 0x0E47..=0x0E4E // Thai vowels above/below, tone marks
        | 0x0EB1 | 0x0EB4..=0x0EBC | 0x0EC8..=0x0ECD // Lao
        | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF
        | 0x200B..=0x200F | 0x2060..=0x2064 // zero-width space/joiners, marks
        | 0x3099 | 0x309A // kana voicing marks
        | 0xFE00..=0xFE0F | 0xFE20..=0xFE2F // variation selectors, half marks
        | 0x1F3FB..=0x1F3FF // emoji skin tones
        | 0xE0100..=0xE01EF);
    if zero {
        return 0;
    }
    let wide = matches!(u,
        0x1100..=0x115F | 0x2E80..=0x303E | 0x3041..=0x33FF | 0x3400..=0x4DBF
        | 0x4E00..=0x9FFF | 0xA000..=0xA4CF | 0xAC00..=0xD7A3 | 0xF900..=0xFAFF
        | 0xFE30..=0xFE4F | 0xFF00..=0xFF60 | 0xFFE0..=0xFFE6
        | 0x1F300..=0x1F64F | 0x1F900..=0x1F9FF | 0x20000..=0x3FFFD);
    if wide { 2 } else { 1 }
}

/// Cells `s` takes.
pub fn text_cells(s: &str) -> usize {
    s.chars().map(char_cells).sum()
}

/// Characters a shell's Backspace removes one at a time (a base character
/// takes its combining marks with it).
fn spacing_chars(s: &str) -> usize {
    s.chars().filter(|&c| char_cells(c) > 0).count()
}

fn len_utf16(s: &str) -> usize {
    s.chars().map(char::len_utf16).sum()
}

/// Byte offset of UTF-16 offset `ix` in `s`, clamped to the end. An offset
/// inside a character rounds down (`up` = false) or up.
fn byte_at_utf16(s: &str, ix: usize, up: bool) -> usize {
    let mut units = 0;
    for (b, c) in s.char_indices() {
        if units >= ix {
            return b;
        }
        units += c.len_utf16();
        if units > ix {
            return if up { b + c.len_utf8() } else { b };
        }
    }
    s.len()
}

/// What to send to the PTY after an input-handler call.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Edit {
    /// Characters to erase first (one DEL each).
    pub erase: usize,
    /// Text to send after erasing.
    pub text: String,
}

impl Edit {
    pub fn is_empty(&self) -> bool {
        self.erase == 0 && self.text.is_empty()
    }

    pub fn bytes(&self) -> Vec<u8> {
        let mut out = vec![DEL; self.erase];
        out.extend(typed_bytes(&self.text));
        out
    }
}

/// Committed characters the IME may still replace.
const KEEP_CHARS: usize = 32;

/// The composition state (see "Document model" above). Plain data, no
/// window needed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImeState {
    /// Recently committed text, already sent to the PTY.
    committed: String,
    /// Preedit text: drawn at the cursor, not sent.
    marked: String,
    /// Caret inside the preedit, UTF-16 offset from its start.
    marked_caret: Option<usize>,
}

impl ImeState {
    fn doc(&self) -> String {
        let mut d = self.committed.clone();
        d.push_str(&self.marked);
        d
    }

    /// The preedit text, when composing.
    pub fn marked_text(&self) -> Option<&str> {
        (!self.marked.is_empty()).then_some(self.marked.as_str())
    }

    pub fn is_composing(&self) -> bool {
        !self.marked.is_empty()
    }

    /// Byte offset of the caret in the preedit text.
    pub fn marked_caret_byte(&self) -> usize {
        match self.marked_caret {
            Some(ix) => byte_at_utf16(&self.marked, ix, false),
            None => self.marked.len(),
        }
    }

    pub fn len_utf16(&self) -> usize {
        len_utf16(&self.committed) + len_utf16(&self.marked)
    }

    /// The preedit's range in the document.
    pub fn marked_range(&self) -> Option<Range<usize>> {
        let start = len_utf16(&self.committed);
        self.is_composing()
            .then(|| start..start + len_utf16(&self.marked))
    }

    /// The caret (an empty range): in the preedit while composing, else at
    /// the end.
    pub fn selected_range(&self) -> Range<usize> {
        let ix = match (self.marked_range(), self.marked_caret) {
            (Some(r), Some(c)) => (r.start + c).min(r.end),
            _ => self.len_utf16(),
        };
        ix..ix
    }

    /// Text in `range` and the range actually returned (whole characters).
    pub fn text_for_range(&self, range: Range<usize>) -> (String, Range<usize>) {
        let doc = self.doc();
        let s = byte_at_utf16(&doc, range.start, false);
        let e = byte_at_utf16(&doc, range.end, true).max(s);
        let start = len_utf16(&doc[..s]);
        (doc[s..e].to_string(), start..start + len_utf16(&doc[s..e]))
    }

    /// Replaces `range` (default: the preedit, else the caret) with
    /// `text`. Returns the new document, how many bytes of the committed
    /// text survive, the UTF-16 start of `text` and the erased text.
    fn splice(&self, range: Option<Range<usize>>, text: &str) -> (String, usize, usize, String) {
        let doc = self.doc();
        let range = range
            .or_else(|| self.marked_range())
            .unwrap_or_else(|| self.selected_range());
        let s = byte_at_utf16(&doc, range.start, false);
        let e = byte_at_utf16(&doc, range.end, true).max(s);
        let keep = s.min(self.committed.len());
        let erased = self.committed[keep..].to_string();
        let mut new_doc = String::with_capacity(doc.len() + text.len());
        new_doc.push_str(&doc[..s]);
        new_doc.push_str(text);
        new_doc.push_str(&doc[e..]);
        (new_doc, keep, len_utf16(&doc[..s]), erased)
    }

    /// `replace_text_in_range`: commits `text` (and ends any composition).
    pub fn commit(&mut self, range: Option<Range<usize>>, text: &str) -> Edit {
        let (new_doc, keep, _, erased) = self.splice(range, text);
        let edit = Edit {
            erase: spacing_chars(&erased),
            text: new_doc[keep..].to_string(),
        };
        self.committed = new_doc;
        self.marked.clear();
        self.marked_caret = None;
        self.trim();
        edit
    }

    /// `replace_and_mark_text_in_range`: `text` becomes (part of) the
    /// preedit; `selected` is the caret relative to `text`. Committed
    /// characters it replaces are erased from the PTY.
    pub fn mark(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selected: Option<Range<usize>>,
    ) -> Edit {
        let (new_doc, keep, text_start, erased) = self.splice(range, text);
        self.committed = new_doc[..keep].to_string();
        self.marked = new_doc[keep..].to_string();
        let marked_start = len_utf16(&self.committed);
        self.marked_caret = if self.marked.is_empty() {
            None
        } else {
            let caret = text_start + selected.map_or(len_utf16(text), |r| r.end);
            Some(
                caret
                    .saturating_sub(marked_start)
                    .min(len_utf16(&self.marked)),
            )
        };
        Edit {
            erase: spacing_chars(&erased),
            text: String::new(),
        }
    }

    /// `unmark_text`: the preedit is accepted as typed (AppKit's meaning).
    pub fn unmark(&mut self) -> Edit {
        let text = std::mem::take(&mut self.marked);
        self.marked_caret = None;
        self.committed.push_str(&text);
        self.trim();
        Edit { erase: 0, text }
    }

    /// Forgets the committed text (the key handler, a paste or a click
    /// moved on, so the IME may no longer edit it).
    pub fn reset(&mut self) {
        self.committed.clear();
    }

    /// Grid cells from the terminal cursor to UTF-16 offset `ix`: negative
    /// inside committed text (already echoed left of the cursor), positive
    /// inside the preedit (drawn right of it).
    pub fn cell_offset(&self, ix: usize) -> isize {
        let doc = self.doc();
        let b = byte_at_utf16(&doc, ix, false);
        let clen = self.committed.len();
        if b >= clen {
            text_cells(&doc[clen..b]) as isize
        } else {
            -(text_cells(&doc[b..clen]) as isize)
        }
    }

    fn trim(&mut self) {
        let n = self.committed.chars().count();
        if n > 2 * KEEP_CHARS {
            let cut = self
                .committed
                .char_indices()
                .nth(n - KEEP_CHARS)
                .map_or(0, |(b, _)| b);
            self.committed.drain(..cut);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::Modifiers;

    fn ks(key: &str, ch: Option<&str>, f: impl FnOnce(&mut Modifiers)) -> Keystroke {
        let mut modifiers = Modifiers::default();
        f(&mut modifiers);
        Keystroke {
            modifiers,
            key: key.into(),
            key_char: ch.map(Into::into),
        }
    }

    fn route(k: &Keystroke) -> KeyRoute {
        route_key(k, KeyMode::default())
    }

    const META: KeyMode = KeyMode {
        app_cursor: false,
        option_as_meta: true,
    };

    #[test]
    fn printable_keys_go_to_text_input() {
        assert_eq!(route(&ks("a", Some("a"), |_| {})), KeyRoute::Text);
        assert_eq!(
            route(&ks("a", Some("A"), |m| m.shift = true)),
            KeyRoute::Text
        );
        assert_eq!(route(&ks("space", Some(" "), |_| {})), KeyRoute::Text);
        // Thai Kedmanee: the layout composes the character.
        assert_eq!(route(&ks("q", Some("ๆ"), |_| {})), KeyRoute::Text);
        assert_eq!(route(&ks("y", Some("ั"), |_| {})), KeyRoute::Text);
        // ⌥ composes when it is not Meta (∫, and the ´ dead key).
        assert_eq!(route(&ks("b", Some("∫"), |m| m.alt = true)), KeyRoute::Text);
        assert_eq!(route(&ks("e", None, |m| m.alt = true)), KeyRoute::Text);
    }

    #[test]
    fn special_and_control_keys_go_to_the_pty() {
        let pty = |k: &Keystroke, mode| match route_key(k, mode) {
            KeyRoute::Pty(b) => b,
            other => panic!("{k:?} routed to {other:?}"),
        };
        let d = KeyMode::default();
        assert_eq!(pty(&ks("enter", None, |_| {}), d), b"\r");
        // A platform may report a key_char for Enter/Tab; still the PTY path.
        assert_eq!(pty(&ks("enter", Some("\r"), |_| {}), d), b"\r");
        assert_eq!(pty(&ks("tab", Some("\t"), |_| {}), d), b"\t");
        assert_eq!(pty(&ks("backspace", None, |_| {}), d), b"\x7f");
        assert_eq!(pty(&ks("escape", None, |_| {}), d), b"\x1b");
        assert_eq!(pty(&ks("left", None, |_| {}), d), b"\x1b[D");
        assert_eq!(pty(&ks("up", None, |m| m.alt = true), d), b"\x1b[1;3A");
        assert_eq!(pty(&ks("f5", None, |_| {}), d), b"\x1b[15~");
        assert_eq!(pty(&ks("c", Some("c"), |m| m.control = true), d), [3]);
        assert_eq!(pty(&ks("space", Some(" "), |m| m.control = true), d), [0]);
        // Option as Meta wins over the composed character.
        assert_eq!(pty(&ks("b", Some("∫"), |m| m.alt = true), META), b"\x1bb");
        assert_eq!(pty(&ks("e", None, |m| m.alt = true), META), b"\x1be");
        let ctrl_meta = ks("x", None, |m| {
            m.alt = true;
            m.control = true
        });
        assert_eq!(pty(&ctrl_meta, META), [0x1b, 0x18]);
    }

    #[test]
    fn shortcuts_and_modifiers_are_ignored() {
        assert_eq!(
            route(&ks("c", Some("c"), |m| m.platform = true)),
            KeyRoute::Ignore
        );
        assert_eq!(
            route(&ks("v", Some("v"), |m| m.platform = true)),
            KeyRoute::Ignore
        );
        assert_eq!(
            route(&ks("enter", None, |m| m.platform = true)),
            KeyRoute::Ignore
        );
        assert_eq!(
            route(&ks("shift", None, |m| m.shift = true)),
            KeyRoute::Ignore
        );
        assert_eq!(
            route(&ks("=", None, |m| m.control = true)),
            KeyRoute::Ignore
        );
    }

    #[test]
    fn committed_text_reaches_the_pty_intact() {
        for s in ["สวัสดี", "ก้", "ที่นี่", "👍🏽", "👨‍👩‍👧", "日本語", "é"]
        {
            let mut ime = ImeState::default();
            let edit = ime.commit(None, s);
            assert_eq!(edit.bytes(), s.as_bytes(), "{s}");
        }
        // Each keystroke of a Thai syllable arrives separately; base and
        // marks are sent in order and never merged or dropped.
        let mut ime = ImeState::default();
        let mut sent = Vec::new();
        for s in ["ก", "\u{0E31}", "\u{0E49}"] {
            sent.extend(ime.commit(None, s).bytes());
        }
        assert_eq!(sent, "กั้".as_bytes());
        assert_eq!(ImeState::default().commit(None, "a\nb").bytes(), b"a\rb");
    }

    #[test]
    fn preedit_mark_replace_unmark_commit() {
        let mut ime = ImeState::default();
        // mark: nothing is sent while composing.
        assert!(ime.mark(None, "n", None).is_empty());
        assert_eq!(ime.marked_text(), Some("n"));
        assert_eq!(ime.marked_range(), Some(0..1));
        assert_eq!(ime.selected_range(), 1..1);
        // replace the preedit (no range = the marked range).
        assert!(ime.mark(None, "に", Some(1..1)).is_empty());
        assert_eq!(ime.marked_text(), Some("に"));
        assert!(ime.mark(None, "にほ", Some(1..1)).is_empty());
        assert_eq!(ime.selected_range(), 1..1);
        assert_eq!(ime.marked_caret_byte(), "に".len());
        // unmark accepts the preedit as typed.
        let e = ime.unmark();
        assert_eq!(e.bytes(), "にほ".as_bytes());
        assert!(!ime.is_composing());
        assert_eq!(ime.marked_range(), None);
        // commit after a new composition replaces only the preedit.
        ime.mark(None, "ほん", None);
        assert_eq!(ime.marked_range(), Some(2..4));
        let e = ime.commit(None, "本");
        assert_eq!(
            e,
            Edit {
                erase: 0,
                text: "本".into()
            }
        );
        assert_eq!(ime.text_for_range(0..3).0, "にほ本");
        assert_eq!(ime.selected_range(), 3..3);
    }

    #[test]
    fn dead_key_and_cancelled_composition() {
        let mut ime = ImeState::default();
        ime.mark(None, "´", Some(1..1));
        assert_eq!(ime.commit(None, "é").bytes(), "é".as_bytes());
        // Linux backends cancel by committing "" over the preedit.
        let mut ime = ImeState::default();
        ime.mark(None, "abc", None);
        let r = ime.marked_range();
        assert!(ime.commit(r, "").is_empty());
        assert!(!ime.is_composing());
    }

    #[test]
    fn press_and_hold_replaces_the_typed_character() {
        let mut ime = ImeState::default();
        assert_eq!(ime.commit(None, "e").bytes(), b"e");
        assert_eq!(ime.text_for_range(0..1).0, "e");
        // The accent picker replaces the "e" already in the PTY.
        assert_eq!(ime.commit(Some(0..1), "é").bytes(), "\x7fé".as_bytes());
        // Or turns it into preedit first, then commits.
        let mut ime = ImeState::default();
        ime.commit(None, "xe");
        let e = ime.mark(Some(1..2), "e", Some(1..1));
        assert_eq!(e.bytes(), b"\x7f");
        assert_eq!(ime.marked_range(), Some(1..2));
        assert_eq!(ime.commit(None, "è").bytes(), "è".as_bytes());
        assert_eq!(ime.text_for_range(0..2).0, "xè");
        // Once the key handler sent something the IME cannot reach back.
        ime.reset();
        assert_eq!(ime.len_utf16(), 0);
        assert_eq!(ime.commit(Some(0..1), "z").bytes(), b"z");
    }

    #[test]
    fn erasing_counts_base_characters_not_marks() {
        let mut ime = ImeState::default();
        ime.commit(None, "กั้");
        assert_eq!(ime.commit(Some(0..3), "ก").erase, 1);
    }

    #[test]
    fn utf16_ranges_and_cell_offsets() {
        let mut ime = ImeState::default();
        ime.commit(None, "😀e");
        assert_eq!(ime.len_utf16(), 3);
        assert_eq!(ime.text_for_range(0..2), ("😀".to_string(), 0..2));
        // Half a surrogate pair widens to the whole character.
        assert_eq!(ime.text_for_range(1..2), ("😀".to_string(), 0..2));
        assert_eq!(ime.cell_offset(2), -1);
        assert_eq!(ime.cell_offset(0), -3);
        ime.mark(None, "日本", None);
        assert_eq!(ime.cell_offset(3), 0);
        assert_eq!(ime.cell_offset(4), 2);
        assert_eq!(text_cells("สวัสดี"), 4);
        assert_eq!(text_cells("ที่นี่"), 2);
    }

    #[test]
    fn committed_history_is_bounded() {
        let mut ime = ImeState::default();
        for _ in 0..200 {
            ime.commit(None, "ก");
        }
        assert!(ime.len_utf16() <= 2 * KEEP_CHARS);
    }
}
