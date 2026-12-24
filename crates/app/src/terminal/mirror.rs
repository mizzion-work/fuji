//! A terminal shown somewhere else too (on a paired phone): the program's
//! output made fit for a second emulator, and the grid as text to start it
//! from.
//!
//! Fuji's own emulator stays the terminal the program talks to. The second
//! one only shows: [`OutputFilter`] leaves out what a terminal answers
//! (cursor position, colours, device attributes), or the program would read
//! every answer twice, as typed text.

use std::fmt::Write as _;
use std::sync::Arc;

use alacritty_terminal::Term;
use alacritty_terminal::grid::Dimensions as _;
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::TermMode;
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::vte::ansi::{Color, NamedColor};
use remote::terminal::{Feed, Size};

/// Scrollback lines a phone gets when it attaches.
const HISTORY: usize = 1000;
/// Longer escape sequences (images, clipboard) are dropped.
const MAX_SEQUENCE: usize = 64 * 1024;

/// One phone showing the terminal.
pub struct Mirror {
    pub feed: Arc<Feed>,
    pub size: Size,
    /// Attached while a full-screen program ran: it hasn't got the normal
    /// screen, and gets it when the program leaves.
    pub lacks_main_screen: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum At {
    #[default]
    Ground,
    /// Inside a character, this many bytes to go.
    Char(u8),
    Escape,
    /// `ESC` and intermediates (`ESC ( B`).
    EscapeMore,
    Csi,
    /// OSC, DCS, APC, PM or SOS, up to its terminator.
    Text,
    /// `ESC` inside [`At::Text`].
    TextEscape,
}

/// Passes output on as whole characters and escape sequences: what is cut
/// off at the end of a read waits for the next one, so another emulator can
/// start between any two calls.
#[derive(Default)]
pub struct OutputFilter {
    at: At,
    held: Vec<u8>,
}

impl OutputFilter {
    pub fn feed(&mut self, bytes: &[u8]) -> String {
        let mut out = Vec::with_capacity(bytes.len());
        for &b in bytes {
            self.byte(b, &mut out);
        }
        match String::from_utf8(out) {
            Ok(s) => s,
            Err(e) => String::from_utf8_lossy(e.as_bytes()).into_owned(),
        }
    }

    fn byte(&mut self, b: u8, out: &mut Vec<u8>) {
        match self.at {
            At::Ground => match b {
                0x1b => self.start(b, At::Escape),
                0xc2..=0xdf => self.start(b, At::Char(1)),
                0xe0..=0xef => self.start(b, At::Char(2)),
                0xf0..=0xf4 => self.start(b, At::Char(3)),
                _ => out.push(b),
            },
            At::Char(left) if b & 0xc0 == 0x80 => {
                self.held.push(b);
                if left == 1 {
                    self.finish(true, out);
                } else {
                    self.at = At::Char(left - 1);
                }
            }
            // A broken character: pass it on (it shows as �) and go on.
            At::Char(_) => {
                self.finish(true, out);
                self.byte(b, out);
            }
            // CAN and SUB abort a sequence, ESC starts another.
            At::Escape | At::EscapeMore | At::Csi if matches!(b, 0x18 | 0x1a) => {
                self.finish(false, out)
            }
            At::EscapeMore | At::Csi if b == 0x1b => self.start(b, At::Escape),
            At::Escape => {
                self.held.push(b);
                match b {
                    0x1b => self.start(b, At::Escape),
                    b'[' => self.at = At::Csi,
                    b']' | b'P' | b'X' | b'^' | b'_' => self.at = At::Text,
                    0x20..=0x2f => self.at = At::EscapeMore,
                    // DECID asks what terminal this is.
                    _ => self.finish(b != b'Z', out),
                }
            }
            At::EscapeMore => {
                self.held.push(b);
                if (0x30..=0x7e).contains(&b) {
                    self.finish(true, out);
                }
            }
            At::Csi => {
                self.hold(b);
                if (0x40..=0x7e).contains(&b) {
                    self.finish(keep_csi(&self.held), out);
                }
            }
            At::Text => match b {
                0x07 if self.held.get(1) == Some(&b']') => {
                    self.hold(b);
                    self.finish(keep_text(&self.held), out);
                }
                0x18 | 0x1a => self.finish(false, out),
                0x1b => self.at = At::TextEscape,
                _ => self.hold(b),
            },
            At::TextEscape => {
                if b == b'\\' {
                    self.held.extend(b"\x1b\\");
                    self.finish(keep_text(&self.held), out);
                } else {
                    // The ESC ended it and starts another sequence.
                    self.finish(false, out);
                    self.start(0x1b, At::Escape);
                    self.byte(b, out);
                }
            }
        }
    }

    fn start(&mut self, b: u8, at: At) {
        self.held.clear();
        self.held.push(b);
        self.at = at;
    }

    /// Keeps a byte of a sequence, up to one more than the limit: such a
    /// sequence is dropped when it ends.
    fn hold(&mut self, b: u8) {
        if self.held.len() <= MAX_SEQUENCE {
            self.held.push(b);
        }
    }

    fn finish(&mut self, keep: bool, out: &mut Vec<u8>) {
        if keep && self.held.len() <= MAX_SEQUENCE {
            out.extend_from_slice(&self.held);
        }
        self.held.clear();
        self.at = At::Ground;
    }
}

/// Whether the control sequence only shows something: not a question, and
/// not a keyboard protocol Fuji's own emulator doesn't speak (the phone's
/// keys must be what this terminal's keys are).
fn keep_csi(seq: &[u8]) -> bool {
    let private = seq.get(2).copied().filter(|b| (b'<'..=b'?').contains(b));
    let intermediate = seq.iter().rev().nth(1).copied().unwrap_or(0);
    match seq.last() {
        // Device attributes, status reports, window reports.
        Some(b'c' | b'n' | b't') => false,
        // DECRQM.
        Some(b'p') => intermediate != b'$',
        // XTVERSION, the kitty keyboard, modifyOtherKeys.
        Some(b'q' | b'u' | b'm') => private.is_none(),
        _ => true,
    }
}

/// Of the OSC and DCS strings, titles, links and colours that are set.
fn keep_text(seq: &[u8]) -> bool {
    let Some(body) = seq.strip_prefix(b"\x1b]") else {
        return false;
    };
    let number = body.split(|b| *b == b';').next().unwrap_or(body);
    match number {
        b"0" | b"1" | b"2" | b"8" => true,
        b"4" | b"10" | b"11" | b"12" | b"104" | b"110" | b"111" | b"112" => !body.contains(&b'?'),
        _ => false,
    }
}

/// The terminal as output that draws it on a freshly reset emulator of the
/// same size: scrollback, screen, colours, cursor and modes.
pub fn snapshot<T>(term: &Term<T>) -> String {
    let grid = term.grid();
    let mode = *term.mode();
    let mut out = String::from("\x1bc");
    if mode.contains(TermMode::ALT_SCREEN) {
        out.push_str("\x1b[?1049h");
    }
    // Lines are drawn to end where this terminal wrapped them.
    let history = grid.history_size().min(HISTORY) as i32;
    let last = grid.screen_lines() as i32 - 1;
    let columns = grid.columns();
    let mut pen = Pen::default();
    for l in -history..=last {
        let row = &grid[Line(l)];
        let wraps = row[Column(columns - 1)].flags.contains(Flags::WRAPLINE);
        let len = if wraps {
            columns
        } else {
            (0..columns)
                .rev()
                .find(|c| !is_blank(&row[Column(*c)]))
                .map_or(0, |c| c + 1)
        };
        for c in 0..len {
            put(&row[Column(c)], &mut pen, &mut out);
        }
        if l < last && !wraps {
            // A coloured pen would paint the lines that scroll in.
            pen.set(&Pen::default(), &mut out);
            out.push_str("\r\n");
        }
    }
    let cursor = &grid.cursor;
    let (line, column) = (cursor.point.line, cursor.point.column);
    let _ = write!(out, "\x1b[{};{}H", line.0 + 1, column.0 + 1);
    if cursor.input_needs_wrap {
        // Writing the last cell again makes the next character wrap.
        put(&grid[line][column], &mut pen, &mut out);
    }
    pen.set(&Pen::of(&cursor.template), &mut out);
    for (flag, on) in [
        (TermMode::APP_CURSOR, "\x1b[?1h"),
        (TermMode::APP_KEYPAD, "\x1b="),
        (TermMode::BRACKETED_PASTE, "\x1b[?2004h"),
        (TermMode::MOUSE_REPORT_CLICK, "\x1b[?1000h"),
        (TermMode::MOUSE_DRAG, "\x1b[?1002h"),
        (TermMode::MOUSE_MOTION, "\x1b[?1003h"),
        (TermMode::UTF8_MOUSE, "\x1b[?1005h"),
        (TermMode::SGR_MOUSE, "\x1b[?1006h"),
        (TermMode::FOCUS_IN_OUT, "\x1b[?1004h"),
        (TermMode::INSERT, "\x1b[4h"),
        (TermMode::LINE_FEED_NEW_LINE, "\x1b[20h"),
    ] {
        if mode.contains(flag) {
            out.push_str(on);
        }
    }
    if !mode.contains(TermMode::LINE_WRAP) {
        out.push_str("\x1b[?7l");
    }
    if !mode.contains(TermMode::SHOW_CURSOR) {
        out.push_str("\x1b[?25l");
    }
    out
}

fn is_blank(cell: &Cell) -> bool {
    cell.c == ' ' && cell.zerowidth().is_none() && Pen::of(cell) == Pen::default()
}

fn put(cell: &Cell, pen: &mut Pen, out: &mut String) {
    // The second half of a wide character, or the gap before a wrapped one.
    if cell
        .flags
        .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
    {
        return;
    }
    pen.set(&Pen::of(cell), out);
    out.push(if cell.c == '\t' { ' ' } else { cell.c });
    // Thai vowels and tones sit on their base cell.
    out.extend(cell.zerowidth().into_iter().flatten());
}

/// Colours and attributes of a cell.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Pen {
    fg: Color,
    bg: Color,
    flags: Flags,
}

impl Default for Pen {
    fn default() -> Self {
        Pen {
            fg: Color::Named(NamedColor::Foreground),
            bg: Color::Named(NamedColor::Background),
            flags: Flags::empty(),
        }
    }
}

impl Pen {
    fn of(cell: &Cell) -> Pen {
        let shown = Flags::INVERSE
            | Flags::BOLD
            | Flags::ITALIC
            | Flags::DIM
            | Flags::HIDDEN
            | Flags::STRIKEOUT
            | Flags::ALL_UNDERLINES;
        Pen {
            fg: cell.fg,
            bg: cell.bg,
            flags: cell.flags & shown,
        }
    }

    fn set(&mut self, to: &Pen, out: &mut String) {
        if self == to {
            return;
        }
        *self = *to;
        out.push_str("\x1b[0");
        for (flag, code) in [
            (Flags::BOLD, "1"),
            (Flags::DIM, "2"),
            (Flags::ITALIC, "3"),
            (Flags::UNDERLINE, "4"),
            (Flags::DOUBLE_UNDERLINE, "4:2"),
            (Flags::UNDERCURL, "4:3"),
            (Flags::DOTTED_UNDERLINE, "4:4"),
            (Flags::DASHED_UNDERLINE, "4:5"),
            (Flags::INVERSE, "7"),
            (Flags::HIDDEN, "8"),
            (Flags::STRIKEOUT, "9"),
        ] {
            if to.flags.contains(flag) {
                out.push(';');
                out.push_str(code);
            }
        }
        color(to.fg, 30, out);
        color(to.bg, 40, out);
        out.push('m');
    }
}

/// `base` is 30 for the text colour, 40 for the background.
fn color(c: Color, base: u8, out: &mut String) {
    let _ = match c {
        Color::Named(n) => match n as usize {
            i @ 0..=7 => write!(out, ";{}", base as usize + i),
            i @ 8..=15 => write!(out, ";{}", base as usize + 60 + i - 8),
            _ => Ok(()),
        },
        Color::Indexed(i) => write!(out, ";{};5;{i}", base + 8),
        Color::Spec(c) => write!(out, ";{};2;{};{};{}", base + 8, c.r, c.g, c.b),
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::Config;
    use alacritty_terminal::term::test::TermSize;
    use alacritty_terminal::vte::ansi::Processor;

    fn term(cols: usize, rows: usize, input: &str) -> Term<VoidListener> {
        let mut t = Term::new(Config::default(), &TermSize::new(cols, rows), VoidListener);
        write(&mut t, input);
        t
    }

    fn write(t: &mut Term<VoidListener>, input: &str) {
        Processor::<alacritty_terminal::vte::ansi::StdSyncHandler>::new()
            .advance(t, input.as_bytes());
    }

    /// Draws the snapshot on another terminal and compares everything.
    fn assert_same(a: &Term<VoidListener>, what: &str) -> Term<VoidListener> {
        let (cols, rows) = (a.grid().columns(), a.grid().screen_lines());
        let b = term(cols, rows, &snapshot(a));
        assert_eq!(a.grid().history_size(), b.grid().history_size(), "{what}");
        for l in -(a.grid().history_size() as i32)..rows as i32 {
            for c in 0..cols {
                let (x, y) = (&a.grid()[Line(l)][Column(c)], &b.grid()[Line(l)][Column(c)]);
                assert_eq!(x.c, y.c, "{what}: {l}:{c}");
                assert_eq!(x.zerowidth(), y.zerowidth(), "{what}: {l}:{c}");
                assert!(Pen::of(x) == Pen::of(y), "{what}: colours of {l}:{c}");
            }
        }
        assert_eq!(a.grid().cursor.point, b.grid().cursor.point, "{what}");
        assert_eq!(a.mode(), b.mode(), "{what}");
        b
    }

    #[test]
    fn a_snapshot_draws_the_same_terminal() {
        for (what, input) in [
            ("empty", ""),
            ("prompt", "$ ls\r\na b\r\n$ "),
            (
                "colours",
                "\x1b[1;31mred\x1b[0m \x1b[94;48;5;200mx\x1b[38;2;1;2;3;4:3my\x1b[0m\r\n\x1b[42m  \x1b[0m",
            ),
            (
                "scrollback",
                "1\r\n2\r\n\x1b[44m3\x1b[0m\r\n4\r\n5\r\n6\r\n7\r\n8",
            ),
            ("wrapped", "abcdefghijklmnopqrstuvwxyz0123456789"),
            ("thai", "สวัสดี ที่นี่\r\nน้ำ"),
            ("wide", "abcdefghijk日本語"),
            (
                "modes",
                "\x1b[?1h\x1b=\x1b[?2004h\x1b[?1002h\x1b[?1006h\x1b[?25l",
            ),
            (
                "full screen",
                "shell\x1b[?1049h\x1b[2J\x1b[2;3Hvim\x1b[7m--\x1b[0m",
            ),
        ] {
            assert_same(&term(12, 5, input), what);
        }
    }

    #[test]
    fn output_goes_on_after_a_snapshot_as_in_the_terminal() {
        // The cursor waits after the last column, with a colour set.
        let mut a = term(6, 4, "\x1b[35mabcdef");
        let mut b = assert_same(&a, "at the edge");
        for t in [&mut a, &mut b] {
            write(t, "gh");
        }
        let row = |t: &Term<VoidListener>, l: i32| -> String {
            (0..6).map(|c| t.grid()[Line(l)][Column(c)].c).collect()
        };
        assert_eq!(row(&b, 0), "abcdef");
        assert_eq!(row(&b, 1), "gh    ");
        assert!(Pen::of(&a.grid()[Line(1)][Column(0)]) == Pen::of(&b.grid()[Line(1)][Column(0)]));
    }

    #[test]
    fn questions_and_foreign_keyboards_are_left_out() {
        let filter = |s: &str| OutputFilter::default().feed(s.as_bytes());
        for asks in [
            "\x1b[c",
            "\x1b[>c",
            "\x1b[=c",
            "\x1b[5n",
            "\x1b[6n",
            "\x1b[?6n",
            "\x1b[18t",
            "\x1b[?2026$p",
            "\x1b[>q",
            "\x1b[?u",
            "\x1b[>1u",
            "\x1b[<u",
            "\x1b[>4;2m",
            "\x1bZ",
            "\x1b]10;?\x07",
            "\x1b]11;?\x1b\\",
            "\x1b]4;1;?\x07",
            "\x1b]52;c;aGk=\x07",
            "\x1bP+q544e\x1b\\",
            "\x1bP$qm\x1b\\",
            "\x1b_Gi=1,a=q;AAAA\x1b\\",
            "\x1b]9;done\x07",
        ] {
            assert_eq!(filter(&format!("a{asks}b")), "ab", "{asks:?}");
        }
        for shows in [
            "\x1b[1;31m",
            "\x1b[u",
            "\x1b[2 q",
            "\x1b[!p",
            "\x1b[?2026h",
            "\x1b(B",
            "\x1b7",
            "\x1b]0;title\x07",
            "\x1b]8;;https://x.y\x1b\\",
            "\x1b]11;#000000\x07",
            "ที่",
            "日",
            "🎉",
        ] {
            let s = format!("a{shows}b");
            assert_eq!(filter(&s), s, "{shows:?}");
        }
    }

    #[test]
    fn cut_reads_come_out_whole() {
        let text = "ที่\x1b[1;32mนี่\x1b]0;ชื่อ\x07\x1b[6n🎉\x1b(B.\x1b]8;;u\x1b\\k";
        let whole = OutputFilter::default().feed(text.as_bytes());
        assert!(!whole.contains("\x1b[6n") && whole.contains("ชื่อ"));
        for cut in 1..text.len() {
            let (a, b) = text.as_bytes().split_at(cut);
            let mut f = OutputFilter::default();
            let first = f.feed(a);
            assert!(!first.contains('\u{fffd}'), "cut at {cut}");
            assert_eq!(first + &f.feed(b), whole, "cut at {cut}");
        }
    }

    #[test]
    fn broken_and_endless_input_does_not_stick() {
        let mut f = OutputFilter::default();
        assert_eq!(f.feed(b"\xe0\xb8x"), "\u{fffd}x");
        assert_eq!(f.feed(b"\x1b[12\x18y"), "y");
        f.feed(b"\x1b]0;");
        for _ in 0..40 {
            assert_eq!(f.feed(&[b'a'; 8 * 1024]), "");
        }
        assert!(f.held.len() <= MAX_SEQUENCE + 1);
        assert_eq!(f.feed(b"\x07z"), "z");
    }
}
