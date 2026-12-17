//! The visible part of a terminal grid as styled runs per line.
//!
//! [`Frame::build`] turns an `alacritty_terminal::Term` into lines of
//! [`Run`]s (cells with the same colours and attributes), so the renderer
//! shapes one string per run instead of one per cell. Plain Rust, unit-tested
//! by feeding ANSI sequences to a `Term`.
//!
//! Combining marks (Thai vowels above/below and tone marks, accents) are
//! zero-width in alacritty's grid: stored on their base cell, not in cells
//! of their own. A run's text is each cell's character followed by its
//! zero-width characters, so `สวัสดี` is one 4-cell run whose marks stack on
//! their bases when shaped (the renderer snaps base glyphs to cells).

use alacritty_terminal::Term;
use alacritty_terminal::grid::Dimensions as _;
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::term::TermMode;
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::term::color::Colors;
use alacritty_terminal::vte::ansi::{Color, CursorShape, NamedColor, Rgb};

/// Colours used when the application did not set its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Palette {
    /// The 16 ANSI colours (8 normal, 8 bright).
    pub ansi: [Rgb; 16],
    pub foreground: Rgb,
    pub background: Rgb,
    pub cursor: Rgb,
    pub selection: Rgb,
}

pub const fn rgb(v: u32) -> Rgb {
    Rgb {
        r: (v >> 16) as u8,
        g: (v >> 8) as u8,
        b: v as u8,
    }
}

/// ANSI colours for dark backgrounds. Red and green lean to vermillion and
/// bluish green (Okabe–Ito hues) so they stay apart for red-green colour
/// blindness.
const ANSI_DARK: [u32; 16] = [
    0x3b3b3b, 0xff7a45, 0x2fb5a0, 0xe8cc4a, 0x5aa9ff, 0xd27ad8, 0x4fc8e0, 0xd4d4d4, //
    0x6e6e6e, 0xffa070, 0x6fe0c8, 0xfff07a, 0x8cc4ff, 0xeaa0ee, 0x8ee4f4, 0xffffff,
];

/// ANSI colours for light backgrounds.
const ANSI_LIGHT: [u32; 16] = [
    0x1a1a1a, 0xc84b00, 0x007a66, 0x8a6a00, 0x1f5fd1, 0xa8329e, 0x00789a, 0x8c8c8c, //
    0x5e5e5e, 0xe0661a, 0x009c84, 0xa88400, 0x4a80e8, 0xc050b8, 0x0096b8, 0x3c3c3c,
];

impl Palette {
    /// The default palette for a light or dark theme with the theme's own
    /// text, background, cursor and selection colours.
    pub fn new(dark: bool, foreground: Rgb, background: Rgb, cursor: Rgb, selection: Rgb) -> Self {
        let src = if dark { &ANSI_DARK } else { &ANSI_LIGHT };
        let mut ansi = [rgb(0); 16];
        for (dst, v) in ansi.iter_mut().zip(src) {
            *dst = rgb(*v);
        }
        Self {
            ansi,
            foreground,
            background,
            cursor,
            selection,
        }
    }

    pub fn dark() -> Self {
        Self::new(
            true,
            rgb(0xd8d8d8),
            rgb(0x1b1b1b),
            rgb(0x5aa9ff),
            rgb(0x2f4a6e),
        )
    }

    /// Colour for an xterm 256-colour index.
    pub fn indexed(&self, index: u8) -> Rgb {
        let i = index as usize;
        match i {
            0..=15 => self.ansi[i],
            16..=231 => {
                const LEVELS: [u8; 6] = [0, 95, 135, 175, 215, 255];
                let n = i - 16;
                Rgb {
                    r: LEVELS[n / 36],
                    g: LEVELS[(n / 6) % 6],
                    b: LEVELS[n % 6],
                }
            }
            _ => {
                let v = 8 + 10 * (i - 232) as u8;
                Rgb { r: v, g: v, b: v }
            }
        }
    }
}

/// Mixes `a` toward `b` by `t` (0 = a, 1 = b).
pub fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb {
    let f = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Rgb {
        r: f(a.r, b.r),
        g: f(a.g, b.g),
        b: f(a.b, b.b),
    }
}

/// Resolves a cell colour. `bright` maps the 8 normal colours to their
/// bright versions (bold text).
fn resolve(color: Color, colors: &Colors, pal: &Palette, bright: bool) -> Rgb {
    match color {
        Color::Spec(rgb) => rgb,
        Color::Indexed(i) => {
            let i = if bright && i < 8 { i + 8 } else { i };
            colors[i as usize].unwrap_or_else(|| pal.indexed(i))
        }
        Color::Named(named) => {
            let named = if bright && (named as usize) < 8 {
                named.to_bright()
            } else {
                named
            };
            if let Some(c) = colors[named] {
                return c;
            }
            match named {
                NamedColor::Foreground | NamedColor::BrightForeground => pal.foreground,
                NamedColor::Background => pal.background,
                NamedColor::Cursor => pal.cursor,
                NamedColor::DimForeground => mix(pal.foreground, pal.background, 0.4),
                n if (n as usize) < 16 => pal.ansi[n as usize],
                // DimBlack..DimWhite
                n => {
                    let base = n as usize - NamedColor::DimBlack as usize;
                    mix(pal.ansi[base.min(7)], pal.background, 0.4)
                }
            }
        }
    }
}

/// How a run looks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Style {
    pub fg: Rgb,
    /// `None` = the default background (not painted).
    pub bg: Option<Rgb>,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
}

/// Consecutive cells of one line with the same [`Style`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Run {
    /// First column.
    pub col: usize,
    /// Number of cells covered (wide characters count 2).
    pub cells: usize,
    pub text: String,
    pub style: Style,
}

impl Run {
    /// Nothing to draw but the background (spaces without decorations).
    pub fn is_blank(&self) -> bool {
        !self.style.underline && !self.style.strike && self.text.chars().all(|c| c == ' ')
    }
}

/// Where and how to draw the cursor (on top of the runs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CursorInfo {
    /// Viewport line.
    pub line: usize,
    pub col: usize,
    /// 2 on a wide character.
    pub cells: usize,
    pub shape: CursorShape,
    pub color: Rgb,
    /// The block cursor is already drawn into the runs (inverted cell).
    pub in_runs: bool,
}

/// Everything the renderer needs for one frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub cols: usize,
    pub rows: usize,
    pub lines: Vec<Vec<Run>>,
    pub cursor: Option<CursorInfo>,
    /// The terminal cursor's viewport (line, column) even when the cursor
    /// is hidden: where IME preedit text is drawn.
    pub caret: Option<(usize, usize)>,
    pub display_offset: usize,
    pub background: Rgb,
}

fn cell_style(cell: &Cell, colors: &Colors, pal: &Palette) -> Style {
    let flags = cell.flags;
    let bold = flags.contains(Flags::BOLD);
    let mut fg = resolve(cell.fg, colors, pal, bold);
    let default_bg =
        cell.bg == Color::Named(NamedColor::Background) && colors[NamedColor::Background].is_none();
    let bg_rgb = resolve(cell.bg, colors, pal, false);
    if flags.contains(Flags::DIM) {
        fg = mix(fg, bg_rgb, 0.4);
    }
    let mut bg = (!default_bg).then_some(bg_rgb);
    if flags.contains(Flags::INVERSE) {
        let old_fg = fg;
        fg = bg_rgb;
        bg = Some(old_fg);
    }
    if flags.contains(Flags::HIDDEN) {
        fg = bg.unwrap_or(pal.background);
    }
    Style {
        fg,
        bg,
        bold,
        italic: flags.contains(Flags::ITALIC),
        underline: flags.intersects(Flags::ALL_UNDERLINES),
        strike: flags.contains(Flags::STRIKEOUT),
    }
}

impl Frame {
    /// Builds the visible lines. `focused` draws a block cursor into the
    /// runs (inverted cell); otherwise the renderer draws a hollow box.
    pub fn build<T>(term: &Term<T>, pal: &Palette, focused: bool) -> Frame {
        let grid = term.grid();
        let cols = grid.columns();
        let rows = grid.screen_lines();
        let offset = grid.display_offset();
        let colors = term.colors();
        let selection = term.selection.as_ref().and_then(|s| s.to_range(term));
        let mode = *term.mode();

        // Cursor position in viewport coordinates.
        let mut cursor = None;
        let cur_point = grid.cursor.point;
        let shape = if mode.contains(TermMode::SHOW_CURSOR) {
            term.cursor_style().shape
        } else {
            CursorShape::Hidden
        };
        let cur_line = cur_point.line.0 + offset as i32;
        let caret = (0..rows as i32).contains(&cur_line).then(|| {
            let mut col = cur_point.column.0.min(cols.saturating_sub(1));
            if grid[cur_point].flags.contains(Flags::WIDE_CHAR_SPACER) && col > 0 {
                col -= 1;
            }
            (cur_line as usize, col)
        });
        if shape != CursorShape::Hidden && (0..rows as i32).contains(&cur_line) {
            let cell = &grid[cur_point];
            let mut col = cur_point.column.0;
            if cell.flags.contains(Flags::WIDE_CHAR_SPACER) && col > 0 {
                col -= 1;
            }
            let wide = grid[Point::new(cur_point.line, Column(col))]
                .flags
                .contains(Flags::WIDE_CHAR);
            let color = colors[NamedColor::Cursor].unwrap_or(pal.cursor);
            cursor = Some(CursorInfo {
                line: cur_line as usize,
                col,
                cells: if wide { 2 } else { 1 },
                shape,
                color,
                in_runs: focused && shape == CursorShape::Block,
            });
        }

        let mut lines = Vec::with_capacity(rows);
        for vline in 0..rows {
            let line = Line(vline as i32 - offset as i32);
            let row = &grid[line];
            let mut runs: Vec<Run> = Vec::new();
            let mut col = 0;
            let mut last_wide = false;
            while col < cols {
                let cell = &row[Column(col)];
                if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                    col += 1;
                    continue;
                }
                let wide = cell.flags.contains(Flags::WIDE_CHAR);
                let width = if wide { 2 } else { 1 };
                let mut style = cell_style(cell, colors, pal);
                let point = Point::new(line, Column(col));
                if selection.as_ref().is_some_and(|s| s.contains(point)) {
                    style.bg = Some(pal.selection);
                    if style.fg == pal.selection {
                        style.fg = pal.foreground;
                    }
                }
                if let Some(c) = cursor
                    && c.in_runs
                    && c.line == vline
                    && c.col == col
                {
                    style.fg = style.bg.unwrap_or(pal.background);
                    style.bg = Some(c.color);
                }
                let mut ch = cell.c;
                if ch == '\t' || ch == '\0' || cell.flags.contains(Flags::LEADING_WIDE_CHAR_SPACER)
                {
                    ch = ' ';
                }
                let zerowidth = cell.zerowidth();
                // Wide characters get a run of their own so they sit exactly
                // on their two cells whatever the fallback font's advance.
                let extend = !wide
                    && !last_wide
                    && runs
                        .last()
                        .is_some_and(|r: &Run| r.style == style && r.col + r.cells == col);
                if extend {
                    let r = runs.last_mut().unwrap();
                    r.text.push(ch);
                    if let Some(z) = zerowidth {
                        r.text.extend(z);
                    }
                    r.cells += 1;
                } else {
                    let mut text = String::new();
                    text.push(ch);
                    if let Some(z) = zerowidth {
                        text.extend(z);
                    }
                    runs.push(Run {
                        col,
                        cells: width,
                        text,
                        style,
                    });
                }
                last_wide = wide;
                col += width;
            }
            // Spaces on the default background draw nothing.
            if let Some(last) = runs.last_mut()
                && last.style.bg.is_none()
                && !last.style.underline
                && !last.style.strike
            {
                let trimmed = last.text.trim_end_matches(' ').len();
                let removed = last.text.len() - trimmed;
                if removed < last.cells {
                    last.text.truncate(trimmed);
                    last.cells -= removed;
                }
            }
            runs.retain(|r| !(r.is_blank() && r.style.bg.is_none()));
            lines.push(runs);
        }

        Frame {
            cols,
            rows,
            lines,
            cursor,
            caret,
            display_offset: offset,
            background: colors[NamedColor::Background].unwrap_or(pal.background),
        }
    }

    /// The text of a viewport line (runs joined, gaps as spaces). For tests
    /// and debugging.
    #[cfg(test)]
    pub fn line_text(&self, line: usize) -> String {
        let mut out = String::new();
        let mut col = 0;
        for run in &self.lines[line] {
            while col < run.col {
                out.push(' ');
                col += 1;
            }
            out.push_str(&run.text);
            col += run.cells;
        }
        out.trim_end().to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::index::Side;
    use alacritty_terminal::selection::{Selection, SelectionType};
    use alacritty_terminal::term::Config;
    use alacritty_terminal::term::test::TermSize;
    use alacritty_terminal::vte::ansi::Processor;

    fn term(cols: usize, rows: usize, input: &str) -> Term<VoidListener> {
        let mut t = Term::new(Config::default(), &TermSize::new(cols, rows), VoidListener);
        let mut p: Processor = Processor::new();
        p.advance(&mut t, input.as_bytes());
        t
    }

    fn pal() -> Palette {
        Palette::dark()
    }

    #[test]
    fn plain_text_is_one_run_per_line() {
        let t = term(20, 3, "hello world\r\nsecond");
        let f = Frame::build(&t, &pal(), false);
        assert_eq!(f.cols, 20);
        assert_eq!(f.rows, 3);
        assert_eq!(f.lines[0].len(), 1);
        assert_eq!(f.lines[0][0].text, "hello world");
        assert_eq!(f.lines[0][0].col, 0);
        assert_eq!(f.lines[0][0].style.fg, pal().foreground);
        assert_eq!(f.lines[0][0].style.bg, None);
        assert_eq!(f.line_text(1), "second");
        assert!(f.lines[2].is_empty());
    }

    #[test]
    fn sgr_colours_split_runs() {
        // red "ab", default "cd", 256-colour 196, truecolor bg, bold blue.
        let t = term(
            40,
            2,
            "\x1b[31mab\x1b[0mcd\x1b[38;5;196mX\x1b[0m\x1b[48;2;1;2;3mY\x1b[0m\x1b[1;34mZ\x1b[0m",
        );
        let f = Frame::build(&t, &pal(), false);
        let runs = &f.lines[0];
        let texts: Vec<_> = runs.iter().map(|r| r.text.as_str()).collect();
        assert_eq!(texts, ["ab", "cd", "X", "Y", "Z"]);
        assert_eq!(runs[0].style.fg, pal().ansi[1]);
        assert_eq!(runs[1].style.fg, pal().foreground);
        assert_eq!(runs[1].col, 2);
        assert_eq!(runs[2].style.fg, rgb(0xff0000));
        assert_eq!(runs[3].style.bg, Some(Rgb { r: 1, g: 2, b: 3 }));
        // Bold normal colour is drawn bright.
        assert!(runs[4].style.bold);
        assert_eq!(runs[4].style.fg, pal().ansi[12]);
    }

    #[test]
    fn attributes_inverse_and_gaps() {
        let t = term(
            30,
            1,
            "\x1b[3mit\x1b[0m \x1b[4mun\x1b[0m \x1b[7minv\x1b[0m    \x1b[9mst\x1b[0m",
        );
        let f = Frame::build(&t, &pal(), false);
        let runs = &f.lines[0];
        // Spaces on the default background are dropped; columns stay right.
        let texts: Vec<_> = runs.iter().map(|r| (r.col, r.text.as_str())).collect();
        assert_eq!(texts, [(0, "it"), (3, "un"), (6, "inv"), (13, "st")]);
        assert!(runs[0].style.italic);
        assert!(runs[1].style.underline);
        assert_eq!(runs[2].style.fg, pal().background);
        assert_eq!(runs[2].style.bg, Some(pal().foreground));
        assert!(runs[3].style.strike);
        assert_eq!(f.line_text(0), "it un inv    st");
    }

    #[test]
    fn wide_chars_get_their_own_run() {
        let t = term(10, 1, "a漢b");
        let f = Frame::build(&t, &pal(), false);
        let runs: Vec<_> = f.lines[0]
            .iter()
            .map(|r| (r.col, r.cells, r.text.as_str()))
            .collect();
        assert_eq!(runs, [(0, 1, "a"), (1, 2, "漢"), (3, 1, "b")]);
    }

    /// Thai combining marks are zero-width in the grid: they must stay in
    /// the run with their base so they render stacked, not dropped.
    #[test]
    fn thai_marks_stay_with_their_base() {
        let t = term(20, 3, "สวัสดี\r\nที่นี่\r\nก\x1b[31mกั้\x1b[0mx");
        let f = Frame::build(&t, &pal(), false);
        let runs: Vec<_> = f.lines[0]
            .iter()
            .map(|r| (r.col, r.cells, r.text.as_str()))
            .collect();
        assert_eq!(runs, [(0, 4, "สวัสดี")]);
        let runs: Vec<_> = f.lines[1]
            .iter()
            .map(|r| (r.col, r.cells, r.text.as_str()))
            .collect();
        assert_eq!(runs, [(0, 2, "ที่นี่")]);
        // A style change splits runs at cells, never between a base and
        // its marks.
        let texts: Vec<_> = f.lines[2]
            .iter()
            .map(|r| (r.col, r.text.as_str()))
            .collect();
        assert_eq!(texts, [(0, "ก"), (1, "กั้"), (2, "x")]);
        // The cursor follows the cell count (4 cells, not 6 characters).
        let t = term(20, 2, "สวัสดี");
        let f = Frame::build(&t, &pal(), true);
        assert_eq!(f.caret, Some((0, 4)));
        assert_eq!(f.cursor.unwrap().col, 4);
    }

    #[test]
    fn caret_is_known_even_when_the_cursor_is_hidden() {
        let t = term(10, 2, "ab\x1b[?25l");
        let f = Frame::build(&t, &pal(), true);
        assert!(f.cursor.is_none());
        assert_eq!(f.caret, Some((0, 2)));
    }

    #[test]
    fn cursor_block_is_inverted_when_focused() {
        let t = term(10, 2, "ab");
        let unfocused = Frame::build(&t, &pal(), false);
        let c = unfocused.cursor.unwrap();
        assert_eq!((c.line, c.col, c.in_runs), (0, 2, false));
        let focused = Frame::build(&t, &pal(), true);
        let c = focused.cursor.unwrap();
        assert!(c.in_runs);
        let cursor_run = focused.lines[0].iter().find(|r| r.col == 2).unwrap();
        assert_eq!(cursor_run.style.bg, Some(pal().cursor));
        assert_eq!(cursor_run.style.fg, pal().background);
        // Hidden cursor (DECTCEM off).
        let hidden = term(10, 2, "ab\x1b[?25l");
        assert!(Frame::build(&hidden, &pal(), true).cursor.is_none());
    }

    #[test]
    fn selection_is_highlighted() {
        let mut t = term(10, 1, "abcdef");
        let mut sel = Selection::new(
            SelectionType::Simple,
            Point::new(Line(0), Column(1)),
            Side::Left,
        );
        sel.update(Point::new(Line(0), Column(3)), Side::Right);
        t.selection = Some(sel);
        let f = Frame::build(&t, &pal(), false);
        let runs: Vec<_> = f.lines[0]
            .iter()
            .map(|r| (r.text.as_str(), r.style.bg))
            .collect();
        assert_eq!(
            runs,
            [("a", None), ("bcd", Some(pal().selection)), ("ef", None)]
        );
        assert_eq!(t.selection_to_string().as_deref(), Some("bcd"));
    }

    #[test]
    fn scrollback_moves_the_viewport() {
        use alacritty_terminal::grid::Scroll;
        let mut t = term(10, 2, "one\r\ntwo\r\nthree\r\nfour");
        assert_eq!(Frame::build(&t, &pal(), false).line_text(0), "three");
        t.scroll_display(Scroll::Delta(2));
        let f = Frame::build(&t, &pal(), false);
        assert_eq!(f.display_offset, 2);
        assert_eq!(f.line_text(0), "one");
        assert_eq!(f.line_text(1), "two");
        // The cursor is below the viewport now.
        assert!(f.cursor.is_none());
    }

    #[test]
    fn palette_256_and_greys() {
        let p = pal();
        assert_eq!(p.indexed(1), p.ansi[1]);
        assert_eq!(p.indexed(16), rgb(0x000000));
        assert_eq!(p.indexed(231), rgb(0xffffff));
        assert_eq!(p.indexed(232), rgb(0x080808));
        assert_eq!(p.indexed(255), rgb(0xeeeeee));
    }
}
