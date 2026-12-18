//! Colours and styles.
//!
//! State is never shown by colour alone: added/removed lines keep their
//! `+`/`-`, file states keep their letter, ahead/behind keep their arrows.
//! Added/removed use blue/orange (safe for red-green colour blindness)
//! instead of green/red. `NO_COLOR` turns every colour off.

use std::sync::OnceLock;

use ratatui::style::{Color, Modifier, Style};

fn no_color() -> bool {
    static NO: OnceLock<bool> = OnceLock::new();
    *NO.get_or_init(|| std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty()))
}

/// A colour, or none when `NO_COLOR` is set.
fn c(color: Color) -> Style {
    if no_color() {
        Style::new()
    } else {
        Style::new().fg(color)
    }
}

/// Indexed 256-colour palette entries (look the same in every terminal theme
/// that keeps the standard xterm cube).
pub const BLUE: Color = Color::Indexed(75);
pub const ORANGE: Color = Color::Indexed(208);
pub const YELLOW: Color = Color::Indexed(221);
pub const PURPLE: Color = Color::Indexed(141);
pub const CYAN: Color = Color::Indexed(80);
pub const GRAY: Color = Color::Indexed(245);
pub const DIM: Color = Color::Indexed(240);

/// Lane colours for the commit graph (decoration only).
const LANES: [Color; 8] = [
    Color::Indexed(75),
    Color::Indexed(214),
    Color::Indexed(141),
    Color::Indexed(80),
    Color::Indexed(221),
    Color::Indexed(211),
    Color::Indexed(37),
    Color::Indexed(110),
];

pub fn lane(i: usize) -> Style {
    c(LANES[i % LANES.len()])
}

pub fn text() -> Style {
    Style::new()
}
pub fn dim() -> Style {
    c(GRAY)
}
pub fn faint() -> Style {
    c(DIM)
}
pub fn bold() -> Style {
    Style::new().add_modifier(Modifier::BOLD)
}
pub fn accent() -> Style {
    c(BLUE).add_modifier(Modifier::BOLD)
}
pub fn added() -> Style {
    c(BLUE)
}
pub fn removed() -> Style {
    c(ORANGE)
}
/// Changed characters inside an added/removed line.
pub fn intra(base: Style) -> Style {
    base.add_modifier(Modifier::REVERSED)
}
pub fn hunk_header() -> Style {
    c(PURPLE)
}
pub fn file_header() -> Style {
    c(YELLOW).add_modifier(Modifier::BOLD)
}
pub fn warn() -> Style {
    c(YELLOW).add_modifier(Modifier::BOLD)
}
pub fn error() -> Style {
    c(ORANGE).add_modifier(Modifier::BOLD)
}
pub fn sha() -> Style {
    c(YELLOW)
}
pub fn local_branch() -> Style {
    c(CYAN).add_modifier(Modifier::BOLD)
}
pub fn remote_branch() -> Style {
    c(PURPLE)
}
pub fn tag() -> Style {
    c(YELLOW)
}

/// The row under the cursor in the focused pane.
pub fn cursor() -> Style {
    if no_color() {
        Style::new().add_modifier(Modifier::REVERSED)
    } else {
        Style::new()
            .bg(Color::Indexed(237))
            .add_modifier(Modifier::BOLD)
    }
}
/// The row under the cursor in a pane without focus.
pub fn cursor_unfocused() -> Style {
    if no_color() {
        Style::new().add_modifier(Modifier::UNDERLINED)
    } else {
        Style::new().bg(Color::Indexed(235))
    }
}
/// Lines picked for line-level staging.
pub fn selected() -> Style {
    if no_color() {
        Style::new().add_modifier(Modifier::REVERSED)
    } else {
        Style::new().bg(Color::Indexed(24))
    }
}
pub fn border(focused: bool) -> Style {
    if focused { c(BLUE) } else { c(DIM) }
}
pub fn key() -> Style {
    c(BLUE).add_modifier(Modifier::BOLD)
}
pub fn tab_active() -> Style {
    if no_color() {
        Style::new().add_modifier(Modifier::REVERSED | Modifier::BOLD)
    } else {
        Style::new()
            .bg(Color::Indexed(25))
            .fg(Color::Indexed(255))
            .add_modifier(Modifier::BOLD)
    }
}
