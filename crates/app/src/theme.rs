//! Colours for git state, safe for red-green colour blindness.
//!
//! Rules (see `docs/app-architecture.md`):
//! * additions are **blue**, deletions **orange**, conflicts **magenta**,
//!   modifications **gold**; never red vs green;
//! * a colour is never the only signal: pair it with a glyph or text
//!   ([`file_state_glyph`], `+`/`-`, `↑`/`↓`);
//! * every helper picks a light or dark variant from the active theme.
//!
//! Not every helper is used by the shell yet; the pane modules use the rest.
#![allow(dead_code)]
//!
//! The graph lane palette is built from the Okabe-Ito set, which stays
//! distinguishable for deuteranopia and protanopia.

use git_core::log::ChangeStatus;
use git_core::status::FileState;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::{App, Hsla, rgb};

/// Number of distinct graph lane colours; lane `n` uses `n % LANE_COUNT`.
pub const LANE_COUNT: usize = 8;

/// Lane colours for light backgrounds: blue, orange, purple, yellow, teal,
/// pink, brown, grey.
const LANES_LIGHT: [u32; LANE_COUNT] = [
    0x0072b2, 0xd55e00, 0x7b4fb0, 0xb59400, 0x00897b, 0xc2508e, 0x8c5a3c, 0x6b6b6b,
];

/// Lane colours for dark backgrounds (lighter versions of the same hues).
const LANES_DARK: [u32; LANE_COUNT] = [
    0x56b4e9, 0xf0a040, 0xb48ee6, 0xf0e442, 0x3cc6b4, 0xe58bc4, 0xc49a78, 0xa8a8a8,
];

fn pick(light: u32, dark: u32, cx: &App) -> Hsla {
    rgb(if cx.theme().is_dark() { dark } else { light }).into()
}

/// Is the active theme dark?
pub fn is_dark(cx: &App) -> bool {
    cx.theme().is_dark()
}

/// Added lines / files (blue).
pub fn added(cx: &App) -> Hsla {
    pick(0x1f6fd1, 0x5aa9ff, cx)
}

/// Removed lines / files (orange).
pub fn removed(cx: &App) -> Hsla {
    pick(0xc85a00, 0xf29b4b, cx)
}

/// Merge conflicts (magenta / purple).
pub fn conflict(cx: &App) -> Hsla {
    pick(0xa8329e, 0xe07ad8, cx)
}

/// Modified files (gold).
pub fn modified(cx: &App) -> Hsla {
    pick(0x9a7400, 0xe3c35a, cx)
}

/// Renamed / copied files (teal).
pub fn renamed(cx: &App) -> Hsla {
    pick(0x00796b, 0x4fd1c0, cx)
}

/// Untracked / ignored / unknown: the theme's muted text colour.
pub fn neutral(cx: &App) -> Hsla {
    cx.theme().muted_foreground
}

/// "Ahead of upstream" badge (blue, always shown with `↑`).
pub fn ahead(cx: &App) -> Hsla {
    added(cx)
}

/// "Behind upstream" badge (orange, always shown with `↓`).
pub fn behind(cx: &App) -> Hsla {
    removed(cx)
}

/// Background tint for added diff lines.
pub fn added_bg(cx: &App) -> Hsla {
    added(cx).opacity(if is_dark(cx) { 0.18 } else { 0.12 })
}

/// Background tint for removed diff lines.
pub fn removed_bg(cx: &App) -> Hsla {
    removed(cx).opacity(if is_dark(cx) { 0.18 } else { 0.12 })
}

/// Colour of graph lane `index` (any index; it wraps).
pub fn lane(index: usize, cx: &App) -> Hsla {
    rgb(lane_rgb(index, is_dark(cx))).into()
}

/// The raw RGB value of lane `index` for a light or dark background.
pub fn lane_rgb(index: usize, dark: bool) -> u32 {
    let palette = if dark { &LANES_DARK } else { &LANES_LIGHT };
    palette[index % LANE_COUNT]
}

/// Colour for a working-copy file state.
pub fn file_state(state: FileState, cx: &App) -> Hsla {
    match state {
        FileState::Added => added(cx),
        FileState::Deleted => removed(cx),
        FileState::Modified | FileState::TypeChanged => modified(cx),
        FileState::Renamed | FileState::Copied => renamed(cx),
        FileState::Untracked | FileState::Ignored | FileState::Unmodified => neutral(cx),
    }
}

/// One-letter label that must accompany [`file_state`]'s colour.
pub fn file_state_glyph(state: FileState) -> &'static str {
    match state {
        FileState::Added => "A",
        FileState::Deleted => "D",
        FileState::Modified => "M",
        FileState::TypeChanged => "T",
        FileState::Renamed => "R",
        FileState::Copied => "C",
        FileState::Untracked => "?",
        FileState::Ignored => "!",
        FileState::Unmodified => " ",
    }
}

/// Colour for a file changed by a commit (label: [`ChangeStatus::letter`]).
pub fn change_status(status: ChangeStatus, cx: &App) -> Hsla {
    match status {
        ChangeStatus::Added => added(cx),
        ChangeStatus::Deleted => removed(cx),
        ChangeStatus::Modified | ChangeStatus::TypeChanged => modified(cx),
        ChangeStatus::Renamed(_) | ChangeStatus::Copied(_) => renamed(cx),
        ChangeStatus::Other(_) => conflict(cx),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hue(rgb: u32) -> f32 {
        let c: Hsla = gpui_kit::rgb(rgb).into();
        c.h * 360.0
    }

    #[test]
    fn lanes_wrap_and_are_distinct() {
        for dark in [false, true] {
            assert_eq!(lane_rgb(0, dark), lane_rgb(LANE_COUNT, dark));
            let mut all: Vec<u32> = (0..LANE_COUNT).map(|i| lane_rgb(i, dark)).collect();
            all.sort();
            all.dedup();
            assert_eq!(all.len(), LANE_COUNT);
        }
    }

    #[test]
    fn lanes_avoid_pure_green_and_red() {
        // No lane may sit in the green band (90°..150°) that deuteranopes
        // confuse with red/orange, and no pure red (345°..15°).
        for dark in [false, true] {
            for i in 0..LANE_COUNT {
                let rgb = lane_rgb(i, dark);
                let c: Hsla = gpui_kit::rgb(rgb).into();
                if c.s < 0.15 {
                    continue; // grey
                }
                let h = hue(rgb);
                assert!(!(90.0..150.0).contains(&h), "lane {i} is green-ish ({h})");
                assert!(!(h >= 345.0 || h < 15.0), "lane {i} is red ({h})");
            }
        }
    }

    #[test]
    fn glyphs_label_every_state() {
        for s in [
            FileState::Added,
            FileState::Deleted,
            FileState::Modified,
            FileState::TypeChanged,
            FileState::Renamed,
            FileState::Copied,
            FileState::Untracked,
            FileState::Ignored,
        ] {
            assert!(!file_state_glyph(s).trim().is_empty());
        }
    }
}
