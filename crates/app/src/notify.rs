//! Telling the user about something that happened out of view (an agent
//! needs them, finished, or committed in another project).
//!
//! Always an in-app toast; when fuji's window is not the active one, also
//! a system notification through GPUI's own notification center support
//! (`UNUserNotificationCenter` on macOS, XDG notifications over D-Bus on
//! Linux, toasts on Windows). Clicking either one brings the window
//! forward and runs the notification's click handler (for an agent: show
//! that agent).
//!
//! macOS only posts system notifications for a bundled `Fuji.app`; a plain
//! `cargo run` falls back to `osascript`, which can't be clicked through.

use std::rc::Rc;

use gpui_kit::component::WindowExt as _;
use gpui_kit::component::notification::Notification;
use gpui_kit::{App, SharedString, Window};

/// App ID the Windows installer gives Fuji's Start menu shortcut (and the
/// macOS bundle identifier), so toasts carry Fuji's name and icon.
pub const APP_ID: &str = "com.mizzion-work.fuji";

/// Gives the process Fuji's app identity: Windows toasts need it, and Linux
/// notifications show its name. Call once, early in startup.
pub fn set_app_identity(cx: &mut App) {
    cx.set_app_identity(APP_ID, "Fuji");
}

/// Marks fuji's notifications so one with the same key replaces the last.
struct FujiNote;

/// What a notification does when clicked (after its window comes forward).
pub type OnClick = Rc<dyn Fn(&mut Window, &mut App)>;

/// Shows `title` / `body` in the window and, when the window is in the
/// background, as a system notification.
pub fn notify(title: &str, body: &str, window: &mut Window, cx: &mut App) {
    notify_with(title, body, None, None, window, cx);
}

/// [`notify`] with a `key` (a later notification with the same key replaces
/// this one) and a click handler for the toast and the system notification.
pub fn notify_with(
    title: &str,
    body: &str,
    key: Option<&str>,
    on_click: Option<OnClick>,
    window: &mut Window,
    cx: &mut App,
) {
    let background = !window.is_window_active();
    let native = native_available(cx);
    let mut note = Notification::info(body.to_string()).title(title.to_string());
    if let Some(key) = key {
        note = note.id1::<FujiNote>(SharedString::from(key.to_string()));
    }
    if let Some(on_click) = on_click {
        note = note.on_click(move |_, window, cx| on_click(window, cx));
    }
    if background && native {
        note = note.in_app_and_system();
    }
    window.push_notification(note, cx);
    if background && !native {
        fallback_notification(title, body);
    }
}

/// Whether GPUI can post (clickable) system notifications here.
fn native_available(cx: &App) -> bool {
    // macOS needs a bundle: outside one, posts are dropped.
    !cfg!(target_os = "macos") || cx.app_path().is_ok()
}

/// `s` as an AppleScript string literal.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn applescript_string(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' | '\r' => out.push(' '),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The `osascript` program for a notification.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn notification_script(title: &str, body: &str) -> String {
    format!(
        "display notification {} with title {}",
        applescript_string(body),
        applescript_string(title)
    )
}

/// An unbundled macOS build (`cargo run`): `osascript`, not clickable.
fn fallback_notification(title: &str, body: &str) {
    if !cfg!(target_os = "macos") {
        return;
    }
    let mut cmd = std::process::Command::new("osascript");
    cmd.args(["-e", &notification_script(title, body)]);
    std::thread::spawn(move || {
        let _ = cmd
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_applescript() {
        assert_eq!(
            notification_script("Claude Code", "say \"hi\" \\ now\nok"),
            r#"display notification "say \"hi\" \\ now ok" with title "Claude Code""#
        );
    }
}
