//! Window chrome. On macOS the system title bar is made transparent and the
//! tab bar sits in its place beside the traffic lights, so the top of the
//! window follows the app theme (light or dark) rather than the system
//! appearance, and the window gains a row of space. Other platforms keep
//! their system title bar.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::{
    Div, InteractiveElement as _, MouseButton, MouseMoveEvent, Pixels, Stateful,
    StatefulInteractiveElement as _, TitlebarOptions, point, px,
};

/// Whether the tab bar is drawn in the title bar's place.
pub const INLINE_TITLEBAR: bool = cfg!(target_os = "macos");

/// Window class / Wayland app id on Linux. Matches `fuji.desktop` (and its
/// `StartupWMClass`) so the desktop shows Fuji's icon and name.
pub const APP_ID: &str = "fuji";

/// Space kept at the start of the tab bar for the traffic lights.
pub fn leading_inset() -> Pixels {
    if INLINE_TITLEBAR { px(76.) } else { px(0.) }
}

/// Title bar options for every Fuji window.
pub fn titlebar_options() -> TitlebarOptions {
    TitlebarOptions {
        title: Some("Fuji".into()),
        appears_transparent: INLINE_TITLEBAR,
        // Centres the 12px traffic lights in the 34px tab bar.
        traffic_light_position: INLINE_TITLEBAR.then(|| point(px(12.), px(11.))),
    }
}

/// Lets an empty stretch of the inline title bar move the window when
/// dragged and zoom it on double click, as the system title bar would.
/// A press that a child (a tab, a button) took is left alone.
pub fn drag_region(el: Stateful<Div>) -> Stateful<Div> {
    if !INLINE_TITLEBAR {
        return el;
    }
    let armed = Rc::new(Cell::new(false));
    let (down, up, moved) = (armed.clone(), armed.clone(), armed);
    el.on_mouse_down(MouseButton::Left, move |_, window, _| {
        down.set(!window.default_prevented());
    })
    .on_mouse_up(MouseButton::Left, move |_, _, _| up.set(false))
    .on_mouse_move(move |ev: &MouseMoveEvent, window, _| {
        if ev.pressed_button != Some(MouseButton::Left) {
            moved.set(false);
        } else if moved.replace(false) {
            window.start_window_move();
        }
    })
    .on_click(|ev, window, _| {
        if ev.click_count() == 2 {
            window.titlebar_double_click();
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titlebar_matches_platform() {
        let o = titlebar_options();
        assert_eq!(o.appears_transparent, INLINE_TITLEBAR);
        assert_eq!(o.traffic_light_position.is_some(), INLINE_TITLEBAR);
        assert_eq!(leading_inset() > px(0.), INLINE_TITLEBAR);
    }
}
