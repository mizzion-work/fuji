//! Text zoom (View ▸ Zoom In / Zoom Out / Actual Size, ⌘= / ⌘- and the
//! percentage in the status bar).
//!
//! Zoom scales the theme's UI and code font sizes; gpui-kit sets the
//! window's rem size from the UI font size, so text and rem-based spacing
//! grow while fixed pixel heights (rows, bars) stay. The level is kept in
//! `UiPrefs::zoom` and re-applied after every theme change.

use gpui_kit::component::Theme;
use gpui_kit::{App, Global, Pixels, px};

/// Zoom levels in percent.
pub const STEPS: [u16; 8] = [80, 90, 100, 110, 120, 130, 140, 150];
pub const DEFAULT: u16 = 100;

/// A stored level made valid: unknown values become 100.
pub fn clamp(pct: u16) -> u16 {
    if STEPS.contains(&pct) { pct } else { DEFAULT }
}

/// What `UiPrefs::zoom` keeps: a level, or 0 for 100% (the default).
pub fn stored(pct: u16) -> u16 {
    match clamp(pct) {
        DEFAULT => 0,
        p => p,
    }
}

/// The next level up (`dir > 0`) or down, staying at the ends.
pub fn step(pct: u16, dir: i32) -> u16 {
    let pct = clamp(pct);
    let i = STEPS.iter().position(|s| *s == pct).unwrap_or(2) as i32;
    STEPS[(i + dir.signum()).clamp(0, STEPS.len() as i32 - 1) as usize]
}

/// Unzoomed font sizes, read once from the theme.
#[derive(Clone, Copy)]
struct Base {
    ui: Pixels,
    mono: Pixels,
}

impl Global for Base {}

fn scaled(base: Pixels, pct: u16) -> Pixels {
    px((f32::from(base) * pct as f32 / 100.).round())
}

/// The current level.
pub fn current(cx: &App) -> u16 {
    clamp(crate::state::ui_prefs(cx).zoom)
}

/// Sets the theme's font sizes for the stored level and redraws.
pub fn apply(cx: &mut App) {
    if !cx.has_global::<Base>() {
        let t = Theme::global(cx);
        let base = Base {
            ui: t.font_size,
            mono: t.mono_font_size,
        };
        cx.set_global(base);
    }
    let base = *cx.global::<Base>();
    let pct = current(cx);
    Theme::global_mut(cx).font_size = scaled(base.ui, pct);
    Theme::global_mut(cx).mono_font_size = scaled(base.mono, pct);
    cx.refresh_windows();
}

/// Changes the level by one step (`0` = back to 100%).
pub fn change(dir: i32, cx: &mut App) {
    let next = if dir == 0 {
        DEFAULT
    } else {
        step(current(cx), dir)
    };
    crate::state::update_ui_prefs(cx, |p| p.zoom = stored(next));
    apply(cx);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_and_clamp() {
        assert_eq!(clamp(0), 100);
        assert_eq!(clamp(115), 100);
        assert_eq!(clamp(120), 120);
        assert_eq!(step(100, 1), 110);
        assert_eq!(step(100, -1), 90);
        assert_eq!(step(150, 1), 150, "stays at the top");
        assert_eq!(step(80, -1), 80, "stays at the bottom");
        assert_eq!(step(0, 1), 110, "unset counts as 100");
        assert_eq!(stored(100), 0);
        assert_eq!(stored(77), 0);
        assert_eq!(stored(130), 130);
        assert_eq!(scaled(px(16.), 110), px(18.));
        assert_eq!(scaled(px(13.), 100), px(13.));
    }
}
