//! The terminal's emulator: alacritty's, the one Fuji on the computer uses,
//! in place of Native Shell's own.
//!
//! Native Shell's (0.10) leaves out characters without a width, so Thai
//! loses its vowels and tone marks (ที่ shows as ท). The same emulator on
//! both sides also wraps and resizes alike.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use alacritty_terminal::Term;
use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::term::{Config, TermMode};
use alacritty_terminal::vte::ansi::{Color, CursorShape, Processor, Timeout};
use nsh_base::{
    TerminalColor, TerminalCursor, TerminalEmulator, TerminalEmulatorEvent,
    TerminalEmulatorFactory, TerminalLine, TerminalModes, TerminalRun, TerminalSize, TerminalStyle,
};
use nsh_core::prelude::*;

/// The props of [`TerminalEmulation`].
#[derive(Debug, Clone, PartialEq, Props)]
pub struct TerminalEmulationProps {
    /// The 16 ANSI colours as `#rrggbb`, the normal eight first; Native
    /// Shell's own where one is missing.
    pub ansi: Prop<Vec<SharedString>>,
    /// The `Terminal`s, and whatever is around them.
    pub children: Prop<Children>,
}

/// Gives the `Terminal`s inside it Fuji's emulator, which shows Thai and
/// other scripts with combining marks whole.
#[component]
pub fn TerminalEmulation(props: TerminalEmulationProps, _cx: Scope<NoEvent>) -> impl IntoElement {
    let ansi = props.ansi.clone();
    // Read as lines are drawn, so another theme draws them again.
    let palette: Palette =
        Rc::new(move |n| ansi.with(|colors| colors.get(n as usize).and_then(|c| rgb(c))));
    provide_context(TerminalEmulatorFactory::new(move |size, scrollback| {
        Box::new(Emulator::new(size, scrollback, palette.clone()))
    }));
    view().child(props.children)
}

/// The colour of ANSI colour 0 to 15, if the app has one.
type Palette = Rc<dyn Fn(u8) -> Option<TerminalColor>>;

fn rgb(hex: &str) -> Option<TerminalColor> {
    let n = u32::from_str_radix(hex.strip_prefix('#')?, 16).ok()?;
    let [_, r, g, b] = n.to_be_bytes();
    Some(TerminalColor::Rgb(r, g, b))
}

/// What alacritty's terminal reports, kept until it is asked for.
#[derive(Clone, Default)]
struct Events(Rc<RefCell<Vec<TerminalEmulatorEvent>>>);

impl EventListener for Events {
    fn send_event(&self, event: Event) {
        let event = match event {
            Event::Title(t) => TerminalEmulatorEvent::Title(t),
            Event::Bell => TerminalEmulatorEvent::Bell,
            Event::PtyWrite(s) => TerminalEmulatorEvent::Reply(s.into_bytes()),
            // Also the clipboard: a program there has no business in the
            // phone's.
            _ => return,
        };
        self.0.borrow_mut().push(event);
    }
}

/// Shows synchronized updates as they come: nothing here would end one
/// whose program stopped half-way.
#[derive(Default)]
struct NoWait;

impl Timeout for NoWait {
    fn set_timeout(&mut self, _: Duration) {}
    fn clear_timeout(&mut self) {}
    fn pending_timeout(&self) -> bool {
        false
    }
}

struct Grid(TerminalSize);

impl Dimensions for Grid {
    fn total_lines(&self) -> usize {
        self.screen_lines()
    }
    fn screen_lines(&self) -> usize {
        self.0.rows.into()
    }
    fn columns(&self) -> usize {
        // Alacritty has no room for a wide character in less.
        self.0.cols.max(2).into()
    }
}

pub struct Emulator {
    term: Term<Events>,
    parser: Processor<NoWait>,
    events: Events,
    palette: Palette,
}

impl Emulator {
    fn new(size: TerminalSize, scrollback: usize, palette: Palette) -> Self {
        let events = Events::default();
        let config = Config {
            scrolling_history: scrollback,
            ..Config::default()
        };
        Self {
            term: Term::new(config, &Grid(size), events.clone()),
            parser: Processor::new(),
            events,
            palette,
        }
    }
}

impl TerminalEmulator for Emulator {
    fn feed(&mut self, bytes: &[u8]) {
        self.parser.advance(&mut self.term, bytes);
    }

    fn resize(&mut self, size: TerminalSize) {
        self.term.resize(Grid(size));
    }

    fn line_count(&self) -> usize {
        self.term.grid().total_lines()
    }

    fn line(&self, index: usize) -> TerminalLine {
        let grid = self.term.grid();
        if index >= grid.total_lines() {
            return TerminalLine::default();
        }
        let row = &grid[Line(index as i32 - grid.history_size() as i32)];
        let cells = (0..grid.columns()).map(|c| &row[Column(c)]);
        line_of(cells, &self.palette)
    }

    fn cursor(&self) -> Option<TerminalCursor> {
        let shown = self.term.mode().contains(TermMode::SHOW_CURSOR)
            && self.term.cursor_style().shape != CursorShape::Hidden;
        shown.then(|| self.cursor_position())
    }

    fn cursor_position(&self) -> TerminalCursor {
        let at = self.term.grid().cursor.point;
        let mut cursor = TerminalCursor::default();
        cursor.col = at.column.0 as u16;
        cursor.row = at.line.0.max(0) as u16;
        cursor
    }

    fn take_events(&mut self) -> Vec<TerminalEmulatorEvent> {
        self.events.0.take()
    }

    fn modes(&self) -> TerminalModes {
        let on = self.term.mode();
        let mut modes = TerminalModes::default();
        modes.application_cursor = on.contains(TermMode::APP_CURSOR);
        modes.bracketed_paste = on.contains(TermMode::BRACKETED_PASTE);
        modes
    }
}

/// The cells' text in runs of one style, without the blanks at the end.
fn line_of<'a>(cells: impl Iterator<Item = &'a Cell>, palette: &Palette) -> TerminalLine {
    let mut runs: Vec<TerminalRun> = Vec::new();
    // Blanks that count once something follows them.
    let mut blanks = 0;
    for cell in cells {
        // The rest of a wide character, or the gap before one that wrapped.
        if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
            continue;
        }
        let style = style_of(cell, palette);
        let marks = cell.zerowidth().unwrap_or_default();
        let c = if cell.c == '\t' { ' ' } else { cell.c };
        if c == ' ' && marks.is_empty() && style == TerminalStyle::default() {
            blanks += 1;
            continue;
        }
        if blanks > 0 {
            push(&mut runs, &" ".repeat(blanks), TerminalStyle::default());
            blanks = 0;
        }
        push(&mut runs, c.encode_utf8(&mut [0; 4]), style);
        for mark in marks {
            push(&mut runs, mark.encode_utf8(&mut [0; 4]), style);
        }
    }
    TerminalLine::new(runs)
}

fn push(runs: &mut Vec<TerminalRun>, text: &str, style: TerminalStyle) {
    match runs.last_mut() {
        Some(last) if last.style == style => last.text.push_str(text),
        _ => runs.push(TerminalRun::new(text, style)),
    }
}

fn style_of(cell: &Cell, palette: &Palette) -> TerminalStyle {
    let has = |f: Flags| cell.flags.intersects(f);
    let mut style = TerminalStyle::default();
    style.fg = color_of(cell.fg, palette);
    style.bg = color_of(cell.bg, palette);
    style.bold = has(Flags::BOLD);
    style.dim = has(Flags::DIM);
    style.italic = has(Flags::ITALIC);
    style.underline = has(Flags::ALL_UNDERLINES);
    style.strikethrough = has(Flags::STRIKEOUT);
    style.inverse = has(Flags::INVERSE);
    style.hidden = has(Flags::HIDDEN);
    style
}

fn color_of(color: Color, palette: &Palette) -> Option<TerminalColor> {
    let indexed = |n| match n {
        0..16 => palette(n).unwrap_or(TerminalColor::Indexed(n)),
        _ => TerminalColor::Indexed(n),
    };
    match color {
        Color::Spec(c) => Some(TerminalColor::Rgb(c.r, c.g, c.b)),
        Color::Indexed(n) => Some(indexed(n)),
        Color::Named(n) if (n as usize) < 16 => Some(indexed(n as u8)),
        // The default text and background.
        Color::Named(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn term(cols: u16, rows: u16) -> Emulator {
        Emulator::new(TerminalSize::new(cols, rows), 100, Rc::new(|_| None))
    }

    fn lines(t: &Emulator) -> Vec<String> {
        (0..t.line_count()).map(|i| t.line(i).text()).collect()
    }

    #[test]
    fn thai_keeps_its_vowels_and_tone_marks() {
        let mut t = term(20, 2);
        // Also cut inside a character, as output comes.
        let text = "ที่นี่ น้ำ|".as_bytes();
        t.feed(&text[..4]);
        t.feed(&text[4..]);
        assert_eq!(t.line(0).text(), "ที่นี่ น้ำ|");
        // Two letters, a space, น้ำ in two cells, the bar.
        assert_eq!(t.cursor().unwrap().col, 6);
    }

    #[test]
    fn wide_characters_take_two_cells_and_show_once() {
        let mut t = term(6, 2);
        t.feed("a中b".as_bytes());
        assert_eq!(t.line(0).text(), "a中b");
        assert_eq!(t.cursor().unwrap().col, 4);
    }

    #[test]
    fn styles_make_runs_and_plain_blanks_at_the_end_are_left_out() {
        let mut t = term(20, 1);
        t.feed(b"\x1b[1;31mred\x1b[0m  \x1b[7mx\x1b[0m   ");
        let line = t.line(0);
        let text: Vec<&str> = line.runs.iter().map(|r| r.text.as_str()).collect();
        assert_eq!(text, ["red", "  ", "x"]);
        assert_eq!(line.runs[0].style.fg, Some(TerminalColor::Indexed(1)));
        assert!(line.runs[0].style.bold && line.runs[2].style.inverse);
        // A coloured blank is part of the picture.
        t.feed(b"\r\x1b[2K\x1b[44m  \x1b[0m");
        assert_eq!(t.line(0).runs.len(), 1);
        assert_eq!(t.line(0).text(), "  ");
    }

    #[test]
    fn the_apps_palette_colours_the_ansi_colours() {
        let red = rgb("#ff7a45");
        assert_eq!(red, Some(TerminalColor::Rgb(0xff, 0x7a, 0x45)));
        assert_eq!(rgb("red"), None);
        let palette: Palette = Rc::new(move |n| red.filter(|_| n == 1));
        let mut t = Emulator::new(TerminalSize::new(20, 1), 0, palette);
        t.feed(b"\x1b[31ma\x1b[38;5;1mb\x1b[32mc\x1b[38;5;200md");
        let colors: Vec<_> = t.line(0).runs.iter().map(|r| r.style.fg).collect();
        let indexed = |n| Some(TerminalColor::Indexed(n));
        // `a` and `b` are one run.
        assert_eq!(colors, [red, indexed(2), indexed(200)]);
    }

    #[test]
    fn scrollback_comes_first_and_a_reset_clears_it() {
        let mut t = term(10, 2);
        t.feed(b"1\r\n2\r\n3\r\n4");
        assert_eq!(lines(&t), ["1", "2", "3", "4"]);
        assert_eq!(t.cursor().unwrap().row, 1);
        assert_eq!(t.line(9), TerminalLine::default());
        t.feed(b"\x1bcnew");
        assert_eq!(lines(&t), ["new", ""]);
    }

    #[test]
    fn a_narrower_screen_wraps_again() {
        let mut t = term(8, 3);
        t.feed(b"abcdefgh");
        t.resize(TerminalSize::new(4, 3));
        assert_eq!(&lines(&t)[..2], ["abcd", "efgh"]);
        t.resize(TerminalSize::new(1, 1));
        t.feed("中".as_bytes());
    }

    #[test]
    fn modes_the_cursor_and_answers() {
        let mut t = term(8, 2);
        assert_eq!(t.modes(), TerminalModes::default());
        t.feed(b"\x1b[?1h\x1b[?2004h\x1b[?25l\x1b[6n\x07");
        assert!(t.modes().application_cursor && t.modes().bracketed_paste);
        assert_eq!(t.cursor(), None);
        assert_eq!(
            t.take_events(),
            [
                TerminalEmulatorEvent::Reply(b"\x1b[1;1R".to_vec()),
                TerminalEmulatorEvent::Bell
            ]
        );
        assert!(t.take_events().is_empty());
    }

    #[test]
    fn a_synchronized_update_never_holds_the_screen() {
        let mut t = term(8, 1);
        t.feed(b"\x1b[?2026hhalf");
        assert_eq!(t.line(0).text(), "half");
    }
}
