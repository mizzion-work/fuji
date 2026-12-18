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
use gpui_kit::component::{ActiveTheme as _, Theme, ThemeRegistry};
use gpui_kit::{
    AnyElement, App, Hsla, Image, ImageFormat, IntoElement as _, ObjectFit, Pixels, Styled as _,
    StyledImage as _, img, px, rgb,
};

/// fuji's own light and dark palettes ("Fuji Light" / "Fuji Dark"), taken
/// from the app icon (`assets/icon/fuji.svg`): navy `#2D4B6E` for the accent
/// and text, snow `#E4E7EB` greys for light surfaces, deep navy surfaces in
/// dark, and the red sun `#D8432F` as a glow in the window's top-right corner
/// ([`sun_glow`]). Colours for git state stay in the helpers below; these
/// only set the chrome.
pub(crate) const FUJI_THEMES: &str = include_str!("../assets/fuji-theme.json");

/// The other themes that ship with Fuji, offered in Settings ▸ General ▸
/// Light theme / Dark theme next to Fuji's own: each file's theme names and
/// its text. Made by `tools/make-themes.py` from each theme's published
/// palette (Gruvbox is hand-written); licences and credits are in
/// `assets/themes/NOTICE.md`. A user theme file with the same theme name
/// wins over the built-in one.
pub(crate) const BUNDLED_THEMES: &[(&[&str], &str)] = &[
    (
        &["Catppuccin Latte", "Catppuccin Mocha"],
        include_str!("../assets/themes/catppuccin.json"),
    ),
    (&["Dracula"], include_str!("../assets/themes/dracula.json")),
    (
        &["GitHub Light"],
        include_str!("../assets/themes/github-light.json"),
    ),
    (
        &["Gruvbox Dark", "Gruvbox Light"],
        include_str!("../assets/themes/gruvbox.json"),
    ),
    (&["Nord"], include_str!("../assets/themes/nord.json")),
    (
        &["One Dark"],
        include_str!("../assets/themes/one-dark.json"),
    ),
    (
        &["Rosé Pine Dawn"],
        include_str!("../assets/themes/rose-pine-dawn.json"),
    ),
    (
        &["Solarized Light", "Solarized Dark"],
        include_str!("../assets/themes/solarized.json"),
    ),
    (
        &["Tokyo Night"],
        include_str!("../assets/themes/tokyo-night.json"),
    ),
];

/// Registers the Fuji palettes and makes them the light/dark themes that
/// `Theme::change` loads. Call once, right after `gpui_kit::init`.
pub fn install(cx: &mut App) {
    let registry = ThemeRegistry::global_mut(cx);
    if let Err(e) = registry.load_themes_from_str(FUJI_THEMES) {
        eprintln!("fuji: theme file is invalid, using defaults ({e})");
        return;
    }
    let light = registry.themes().get("Fuji Light").cloned();
    let dark = registry.themes().get("Fuji Dark").cloned();
    Theme::update(cx, |theme| {
        if let Some(light) = light {
            theme.light_theme = light;
        }
        if let Some(dark) = dark {
            theme.dark_theme = dark;
        }
    });
    let mode = cx.theme().mode;
    Theme::change(mode, None, cx);
}

// ---- Sun glow ------------------------------------------------------------

/// The icon's red sun as a soft glow, centred on the image's top-right
/// corner. Made by `tools/make-sun-glow.py`.
const SUN_GLOW_PNG: &[u8] = include_bytes!("../assets/sun-glow.png");

/// Size of the glow on screen. The image stretches to it.
pub const SUN_GLOW_W: Pixels = px(760.);
pub const SUN_GLOW_H: Pixels = px(440.);

/// Peak opacity of the glow at the corner. Dark needs more to show on navy;
/// both stay low so text under the corner keeps its contrast.
pub fn sun_glow_opacity(dark: bool) -> f32 {
    if dark { 0.20 } else { 0.13 }
}

/// Whether the active theme is one of Fuji's own (the glow is part of their
/// look; a user theme is left as its author made it).
pub fn is_fuji_theme(cx: &App) -> bool {
    let name = cx.theme().theme_name();
    name == crate::theme_files::FUJI_LIGHT || name == crate::theme_files::FUJI_DARK
}

/// The red tint in the window's top-right corner, for a window's root to
/// add as its last child: drawn over the content at low opacity, takes no
/// clicks. `None` with a user theme.
pub fn sun_glow(cx: &App) -> Option<AnyElement> {
    thread_local! {
        static GLOW: std::sync::Arc<Image> =
            std::sync::Arc::new(Image::from_bytes(ImageFormat::Png, SUN_GLOW_PNG.to_vec()));
    }
    if !is_fuji_theme(cx) {
        return None;
    }
    let image = GLOW.with(|g| g.clone());
    Some(
        img(image)
            .absolute()
            .top_0()
            .right_0()
            .w(SUN_GLOW_W)
            .h(SUN_GLOW_H)
            .object_fit(ObjectFit::Fill)
            .opacity(sun_glow_opacity(is_dark(cx)))
            .into_any_element(),
    )
}

// ---- Layout rhythm -------------------------------------------------------
//
// Shared sizes so panes line up. Use these instead of ad-hoc numbers.

/// Height of every pane header / toolbar strip under the tab bar.
pub const HEADER_H: Pixels = px(36.);
/// Height of a list row (sidebar, file lists).
pub const ROW_H: Pixels = px(26.);
/// Height of a graph row.
pub const GRAPH_ROW_H: Pixels = px(28.);
/// Horizontal padding inside panes.
pub const PAD_X: Pixels = px(12.);
/// Corner radius for badges and chips.
pub const CHIP_RADIUS: Pixels = px(4.);

// ---- Surfaces --------------------------------------------------------------

/// Background of side panels (sidebar, right-hand panes): one step off the
/// main canvas so panes read as separate.
pub fn surface_side(cx: &App) -> Hsla {
    cx.theme().sidebar
}

/// Background of chrome strips (tab bar, toolbar).
pub fn surface_chrome(cx: &App) -> Hsla {
    cx.theme().title_bar
}

/// Raised elements on a surface: chips, segmented controls, kbd hints.
pub fn surface_raised(cx: &App) -> Hsla {
    cx.theme().secondary
}

/// Hairline between panes and rows.
pub fn hairline(cx: &App) -> Hsla {
    cx.theme().border
}

/// fuji's accent (the icon's navy). Same family as "added", so never use it
/// alone to mean a git state.
pub fn accent(cx: &App) -> Hsla {
    cx.theme().primary
}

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

    #[test]
    fn fuji_themes_parse() {
        let v: serde_json::Value = serde_json::from_str(FUJI_THEMES).unwrap();
        let names: Vec<&str> = v["themes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["Fuji Light", "Fuji Dark"]);
    }

    fn hue(rgb: u32) -> f32 {
        let c: Hsla = gpui_kit::rgb(rgb).into();
        c.h * 360.0
    }

    fn theme_colors(name: &str) -> serde_json::Value {
        let v: serde_json::Value = serde_json::from_str(FUJI_THEMES).unwrap();
        v["themes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == name)
            .unwrap()["colors"]
            .clone()
    }

    fn hex(v: &serde_json::Value, key: &str) -> u32 {
        let s = v[key].as_str().unwrap_or_else(|| panic!("{key} missing"));
        u32::from_str_radix(&s.trim_start_matches('#')[..6], 16).unwrap()
    }

    fn luminance(rgb: u32) -> f64 {
        let ch = |c: u32| {
            let c = c as f64 / 255.0;
            if c <= 0.03928 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * ch(rgb >> 16 & 0xff) + 0.7152 * ch(rgb >> 8 & 0xff) + 0.0722 * ch(rgb & 0xff)
    }

    fn contrast(a: u32, b: u32) -> f64 {
        let (x, y) = (luminance(a), luminance(b));
        (x.max(y) + 0.05) / (x.min(y) + 0.05)
    }

    #[test]
    fn fuji_themes_use_the_icon_navy() {
        let light = theme_colors("Fuji Light");
        assert_eq!(hex(&light, "primary.background"), 0x2d4b6e);
    }

    #[test]
    fn fuji_theme_text_is_readable() {
        // WCAG AA: 4.5 for body text, 3 for muted labels on their surfaces.
        for name in ["Fuji Light", "Fuji Dark"] {
            let c = theme_colors(name);
            for (fg, bg, min) in [
                ("foreground", "background", 7.0),
                ("foreground", "sidebar.background", 7.0),
                ("foreground", "title_bar.background", 7.0),
                ("muted.foreground", "background", 4.5),
                ("muted.foreground", "sidebar.background", 4.5),
                ("tab.foreground", "tab_bar.background", 4.5),
                ("primary.foreground", "primary.background", 4.5),
                ("link", "background", 4.5),
            ] {
                let r = contrast(hex(&c, fg), hex(&c, bg));
                assert!(r >= min, "{name}: {fg} on {bg} is {r:.2}");
            }
        }
    }

    #[test]
    fn sun_glow_image_decodes() {
        assert_eq!(&SUN_GLOW_PNG[1..4], b"PNG");
        assert!(sun_glow_opacity(true) <= 0.25 && sun_glow_opacity(false) <= 0.25);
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
