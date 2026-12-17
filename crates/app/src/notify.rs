//! Telling the user about something that happened out of view (an agent
//! needs them, finished, or committed in another project).
//!
//! Always an in-app toast; when fuji's window is not the active one, also
//! a system notification (macOS: `osascript`, which needs nothing
//! installed and no permission prompt beyond the system's own).

use gpui_kit::component::WindowExt as _;
use gpui_kit::component::notification::Notification;
use gpui_kit::{App, Window};

/// Shows `title` / `body` in the window and, when the window is in the
/// background, as a system notification.
pub fn notify(title: &str, body: &str, window: &mut Window, cx: &mut App) {
    window.push_notification(
        Notification::info(body.to_string()).title(title.to_string()),
        cx,
    );
    if !window.is_window_active() {
        system_notification(title, body);
    }
}

/// `s` as an AppleScript string literal.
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
fn notification_script(title: &str, body: &str) -> String {
    format!(
        "display notification {} with title {}",
        applescript_string(body),
        applescript_string(title)
    )
}

fn system_notification(title: &str, body: &str) {
    if !cfg!(target_os = "macos") {
        return;
    }
    let script = notification_script(title, body);
    std::thread::spawn(move || {
        let _ = std::process::Command::new("osascript")
            .args(["-e", &script])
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
