//! Fuji in the macOS menu bar: an icon whose click opens a popover with
//! one repository at a glance (see `popover.rs`).
//!
//! GPUI 0.3 has no menu bar API, so the icon itself is native AppKit
//! (`macos.rs`, through objc2). The popover is an ordinary GPUI window of
//! kind `PopUp` (a non-activating panel) placed under the icon, so it shows
//! over whatever app is in front without switching to Fuji. It closes on
//! a click elsewhere, on Escape, on a second click on the icon, and when a
//! row or "Open Fuji" brings Fuji's window forward.
//!
//! Elsewhere than macOS nothing is installed.

mod layout;
#[cfg(target_os = "macos")]
mod macos;
mod popover;

use std::path::PathBuf;
use std::time::{Duration, Instant};

#[cfg(target_os = "macos")]
use futures::StreamExt as _;
use gpui_kit::{AnyWindowHandle, App, Global, KeyBinding, Window};

gpui_kit::actions!(menubar, [DismissPopover]);

/// After the popover closed because the icon was clicked (the click made
/// it lose focus first), that same click must not open it again.
const REOPEN_GUARD: Duration = Duration::from_millis(300);

#[derive(Default)]
struct MenuBar {
    #[cfg(target_os = "macos")]
    _item: Option<macos::StatusItem>,
    popover: Option<AnyWindowHandle>,
    opening: bool,
    closed_at: Option<Instant>,
    /// The repository last picked in the popover's switcher.
    selected: Option<PathBuf>,
    /// Whether the icon should be in the menu bar (the Settings switch).
    shown: bool,
}

impl Global for MenuBar {}

/// Sets up the menu bar icon (macOS only). Call once at startup; the icon
/// shows while Settings ▸ General ▸ "Menu bar icon" is on.
pub fn init(cx: &mut App) {
    cx.bind_keys([KeyBinding::new(
        "escape",
        DismissPopover,
        Some("MenuBarPopover"),
    )]);
    cx.set_global(MenuBar::default());
    set_visible(crate::state::menu_bar_icon(cx), cx);
}

/// Puts the icon in the menu bar or takes it out (closing the popover).
pub fn set_visible(on: bool, cx: &mut App) {
    let Some(mb) = cx.try_global::<MenuBar>() else {
        return;
    };
    if mb.shown == on {
        return;
    }
    cx.global_mut::<MenuBar>().shown = on;
    if !on {
        if let Some(window) = cx.global_mut::<MenuBar>().popover.take() {
            let _ = window.update(cx, |_, window, cx| close(window, cx));
        }
        #[cfg(target_os = "macos")]
        {
            cx.global_mut::<MenuBar>()._item = None;
        }
        return;
    }
    #[cfg(target_os = "macos")]
    {
        let (tx, mut rx) = futures::channel::mpsc::unbounded::<layout::Anchor>();
        let item = macos::install("Fuji", move |anchor| {
            let _ = tx.unbounded_send(anchor);
        });
        cx.global_mut::<MenuBar>()._item = item;
        cx.spawn(async move |cx| {
            while let Some(anchor) = rx.next().await {
                cx.update(|cx| toggle(anchor, cx));
            }
        })
        .detach();
    }
}

/// Whether `window` is the popover (it doesn't keep Fuji running).
pub fn is_popover(window: AnyWindowHandle, cx: &App) -> bool {
    cx.try_global::<MenuBar>()
        .is_some_and(|m| m.popover == Some(window))
}

/// A click on the icon: closes the popover, or opens it under the icon.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn toggle(anchor: layout::Anchor, cx: &mut App) {
    let mb = cx.default_global::<MenuBar>();
    if mb.opening {
        return;
    }
    if let Some(window) = mb.popover.take()
        && window.update(cx, |_, window, cx| close(window, cx)).is_ok()
    {
        return;
    }
    let recently_closed = cx
        .global::<MenuBar>()
        .closed_at
        .is_some_and(|t| t.elapsed() < REOPEN_GUARD);
    if !recently_closed {
        open(anchor, cx);
    }
}

/// Opens the popover under `anchor`.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn open(anchor: layout::Anchor, cx: &mut App) {
    use gpui_kit::{
        AppContext as _, Bounds, DisplayId, WindowBackgroundAppearance, WindowBounds, WindowKind,
        WindowOptions, point, px, size,
    };
    let (x, y) = layout::popover_origin(&anchor);
    let height = layout::popover_height(layout::COMMIT_ROWS + 1);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
            point(px(x), px(y)),
            size(px(layout::WIDTH), px(height)),
        ))),
        titlebar: None,
        focus: true,
        show: true,
        kind: WindowKind::PopUp,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        display_id: Some(DisplayId::new(u64::from(anchor.display_id))),
        window_background: WindowBackgroundAppearance::Blurred,
        ..Default::default()
    };
    let selected = cx.global::<MenuBar>().selected.clone();
    cx.global_mut::<MenuBar>().opening = true;
    let task = gpui_kit::open_window(options, cx, move |window, cx| {
        #[cfg(target_os = "macos")]
        style_native(window);
        cx.new(|cx| popover::MenuBarPopover::new(selected, window, cx))
    });
    cx.spawn(async move |cx| {
        let opened = task.await;
        cx.update(|cx| {
            let mb = cx.global_mut::<MenuBar>();
            mb.opening = false;
            match opened {
                Ok((window, _)) => mb.popover = Some(window),
                Err(e) => eprintln!("fuji: menu bar popover failed to open: {e}"),
            }
        });
    })
    .detach();
}

/// Closes the popover `window`.
fn close(window: &mut Window, cx: &mut App) {
    let handle = window.window_handle();
    let mb = cx.default_global::<MenuBar>();
    if mb.popover.is_none_or(|p| p == handle) {
        mb.popover = None;
    }
    mb.closed_at = Some(Instant::now());
    window.remove_window();
}

/// The switcher's pick, kept for the next time the popover opens.
fn remember_selected(path: PathBuf, cx: &mut App) {
    cx.default_global::<MenuBar>().selected = Some(path);
}

/// Rounded corners and no window buttons on the popover's native window.
#[cfg(target_os = "macos")]
fn style_native(window: &Window) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    // `Window` has its own `window_handle()` (GPUI's handle), so call the
    // raw-window-handle trait explicitly.
    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    if let RawWindowHandle::AppKit(h) = handle.as_raw() {
        // SAFETY: GPUI's own content view, on the main thread (window build).
        unsafe { macos::style_popover(h.ns_view.as_ptr(), 10.0) };
    }
}
