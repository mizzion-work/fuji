//! Colours and styles.
//!
//! State is never shown by colour alone: added/removed lines keep their
//! `+`/`-`, file states keep their letter, ahead/behind keep their arrows.
//! Added/removed use blue/orange (safe for red-green colour blindness)
//! instead of green/red. `NO_COLOR` turns every colour off.
//!
//! The active [`Palette`] comes from a Fuji theme (see `themes.rs`) or, with
//! the "terminal" choice, from the terminal's own colours. Themes set the
//! chrome only (background, text, borders, cursor, accent); the colours for
//! git state and graph lanes are the Fuji app's fixed light / dark values,
//! whatever the theme, like in the app.

use std::sync::{OnceLock, RwLock};

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Span;

fn no_color() -> bool {
    static NO: OnceLock<bool> = OnceLock::new();
    *NO.get_or_init(|| std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty()))
}

/// Every colour yama draws with.
#[derive(Debug, Clone, PartialEq)]
pub struct Palette {
    /// Screen background and text; `None` keeps the terminal's own.
    pub bg: Option<Color>,
    pub fg: Option<Color>,
    /// Secondary text.
    pub dim: Color,
    /// Hints and other quiet text.
    pub faint: Color,
    /// Focus, keys, the spinner.
    pub accent: Color,
    pub border: Color,
    pub border_focused: Color,
    /// Row under the cursor (focused / unfocused pane).
    pub cursor_bg: Color,
    pub cursor_unfocused_bg: Color,
    /// Lines picked for line-level staging.
    pub selected_bg: Color,
    /// Active tab.
    pub tab_bg: Color,
    pub tab_fg: Color,
    /// Git state (blue / orange / purple / gold / teal).
    pub added: Color,
    pub removed: Color,
    pub conflict: Color,
    pub modified: Color,
    pub renamed: Color,
    /// Graph lanes (decoration only).
    pub lanes: [Color; 8],
}

impl Palette {
    /// The terminal's own background and text, with indexed 256-colour
    /// palette entries (look the same in every terminal theme that keeps the
    /// standard xterm cube). yama's look before themes.
    pub fn terminal() -> Self {
        Self {
            bg: None,
            fg: None,
            dim: Color::Indexed(245),
            faint: Color::Indexed(240),
            accent: Color::Indexed(75),
            border: Color::Indexed(240),
            border_focused: Color::Indexed(75),
            cursor_bg: Color::Indexed(237),
            cursor_unfocused_bg: Color::Indexed(235),
            selected_bg: Color::Indexed(24),
            tab_bg: Color::Indexed(25),
            tab_fg: Color::Indexed(255),
            added: Color::Indexed(75),
            removed: Color::Indexed(208),
            conflict: Color::Indexed(141),
            modified: Color::Indexed(221),
            renamed: Color::Indexed(80),
            lanes: [
                Color::Indexed(75),
                Color::Indexed(214),
                Color::Indexed(141),
                Color::Indexed(80),
                Color::Indexed(221),
                Color::Indexed(211),
                Color::Indexed(37),
                Color::Indexed(110),
            ],
        }
    }
}

fn store() -> &'static RwLock<Palette> {
    static P: OnceLock<RwLock<Palette>> = OnceLock::new();
    P.get_or_init(|| RwLock::new(Palette::terminal()))
}

/// Makes `p` the palette every style below reads.
pub fn set(p: Palette) {
    *store().write().unwrap_or_else(|e| e.into_inner()) = p;
}

fn with<R>(f: impl FnOnce(&Palette) -> R) -> R {
    f(&store().read().unwrap_or_else(|e| e.into_inner()))
}

/// A colour, or none when `NO_COLOR` is set.
fn c(pick: impl FnOnce(&Palette) -> Color) -> Style {
    if no_color() {
        Style::new()
    } else {
        Style::new().fg(with(pick))
    }
}

/// The whole screen: the theme's background and text (nothing for the
/// terminal's own colours).
pub fn base() -> Style {
    if no_color() {
        return Style::new();
    }
    with(|p| {
        let mut s = Style::new();
        if let Some(bg) = p.bg {
            s = s.bg(bg);
        }
        if let Some(fg) = p.fg {
            s = s.fg(fg);
        }
        s
    })
}

pub fn lane(i: usize) -> Style {
    c(|p| p.lanes[i % p.lanes.len()])
}

pub fn text() -> Style {
    Style::new()
}
pub fn dim() -> Style {
    c(|p| p.dim)
}
pub fn faint() -> Style {
    c(|p| p.faint)
}
pub fn bold() -> Style {
    Style::new().add_modifier(Modifier::BOLD)
}
pub fn accent() -> Style {
    c(|p| p.accent).add_modifier(Modifier::BOLD)
}
pub fn added() -> Style {
    c(|p| p.added)
}
pub fn removed() -> Style {
    c(|p| p.removed)
}
/// Changed characters inside an added/removed line.
pub fn intra(base: Style) -> Style {
    base.add_modifier(Modifier::REVERSED)
}
pub fn hunk_header() -> Style {
    c(|p| p.conflict)
}
pub fn file_header() -> Style {
    c(|p| p.modified).add_modifier(Modifier::BOLD)
}
pub fn warn() -> Style {
    c(|p| p.modified).add_modifier(Modifier::BOLD)
}
pub fn error() -> Style {
    c(|p| p.removed).add_modifier(Modifier::BOLD)
}
pub fn sha() -> Style {
    c(|p| p.modified)
}
pub fn local_branch() -> Style {
    c(|p| p.renamed).add_modifier(Modifier::BOLD)
}
pub fn remote_branch() -> Style {
    c(|p| p.conflict)
}
pub fn tag() -> Style {
    c(|p| p.modified)
}

/// The row under the cursor in the focused pane.
pub fn cursor() -> Style {
    if no_color() {
        Style::new().add_modifier(Modifier::REVERSED)
    } else {
        Style::new()
            .bg(with(|p| p.cursor_bg))
            .add_modifier(Modifier::BOLD)
    }
}
/// The row under the cursor in a pane without focus.
pub fn cursor_unfocused() -> Style {
    if no_color() {
        Style::new().add_modifier(Modifier::UNDERLINED)
    } else {
        Style::new().bg(with(|p| p.cursor_unfocused_bg))
    }
}
/// Lines picked for line-level staging.
pub fn selected() -> Style {
    if no_color() {
        Style::new().add_modifier(Modifier::REVERSED)
    } else {
        Style::new().bg(with(|p| p.selected_bg))
    }
}
pub fn border(focused: bool) -> Style {
    if focused {
        c(|p| p.border_focused)
    } else {
        c(|p| p.border)
    }
}
pub fn key() -> Style {
    c(|p| p.accent).add_modifier(Modifier::BOLD)
}
pub fn tab_active() -> Style {
    if no_color() {
        Style::new().add_modifier(Modifier::REVERSED | Modifier::BOLD)
    } else {
        with(|p| {
            Style::new()
                .bg(p.tab_bg)
                .fg(p.tab_fg)
                .add_modifier(Modifier::BOLD)
        })
    }
}

/// A small preview of `p` for the theme picker: its background with text,
/// then its accent, added and removed colours on that background.
pub fn swatch(p: &Palette) -> Vec<Span<'static>> {
    if no_color() {
        return Vec::new();
    }
    let mut on_bg = Style::new();
    if let Some(bg) = p.bg {
        on_bg = on_bg.bg(bg);
    }
    let mut first = on_bg;
    if let Some(fg) = p.fg {
        first = first.fg(fg);
    }
    vec![
        Span::styled(" Aa ", first),
        Span::styled("██", on_bg.fg(p.accent)),
        Span::styled("██", on_bg.fg(p.added)),
        Span::styled("██ ", on_bg.fg(p.removed)),
    ]
}
