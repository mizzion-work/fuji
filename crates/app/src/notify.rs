//! Telling the user about something that happened out of view (an agent
//! needs them, finished, or committed in another project).
//!
//! Always an in-app toast; when fuji's window is not the active one, also
//! a system notification:
//! - macOS: `osascript`, which needs nothing installed and no permission
//!   prompt beyond the system's own.
//! - Linux: `notify-send` (libnotify), when it is installed.
//! - Windows: a toast through PowerShell's WinRT bridge, as Fuji when the
//!   installer registered Fuji's app ID, else as Windows PowerShell.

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

/// App ID the Windows installer gives Fuji's Start menu shortcut, so
/// toasts carry Fuji's name and icon.
#[cfg_attr(not(windows), allow(dead_code))]
pub const WINDOWS_APP_ID: &str = "com.mizzion-work.fuji";

/// App ID that always works: Windows PowerShell's own.
#[cfg_attr(not(windows), allow(dead_code))]
const POWERSHELL_APP_ID: &str =
    "{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\\WindowsPowerShell\\v1.0\\powershell.exe";

/// PowerShell that shows a toast with `$env:FUJI_TITLE` / `$env:FUJI_BODY`
/// (the text never goes into the script) as app `app_id`.
#[cfg_attr(not(windows), allow(dead_code))]
fn toast_script(app_id: &str) -> String {
    format!(
        "$ErrorActionPreference='Stop';\
         [Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime] > $null;\
         $t = [Windows.UI.Notifications.ToastNotificationManager]::GetTemplateContent([Windows.UI.Notifications.ToastTemplateType]::ToastText02);\
         $x = $t.GetElementsByTagName('text');\
         $x.Item(0).AppendChild($t.CreateTextNode($env:FUJI_TITLE)) > $null;\
         $x.Item(1).AppendChild($t.CreateTextNode($env:FUJI_BODY)) > $null;\
         [Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier('{app_id}').Show([Windows.UI.Notifications.ToastNotification]::new($t))"
    )
}

/// The command that shows a notification on this system, if there is one.
fn notification_command(title: &str, body: &str) -> Option<std::process::Command> {
    if cfg!(target_os = "macos") {
        let mut c = std::process::Command::new("osascript");
        c.args(["-e", &notification_script(title, body)]);
        Some(c)
    } else if cfg!(windows) {
        let app_id = if windows_shortcut_installed() {
            WINDOWS_APP_ID
        } else {
            POWERSHELL_APP_ID
        };
        let mut c = std::process::Command::new("powershell");
        c.args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            &toast_script(app_id),
        ])
        .env("FUJI_TITLE", title)
        .env("FUJI_BODY", body);
        git_core::tools::no_console_window(&mut c);
        Some(c)
    } else if git_core::tools::find("notify-send").is_some() {
        let mut c = std::process::Command::new("notify-send");
        c.args(["--app-name=Fuji", "--icon=fuji", "--", title, body]);
        Some(c)
    } else {
        None
    }
}

/// Whether the installer's Start menu shortcut (which carries
/// [`WINDOWS_APP_ID`]) is there.
fn windows_shortcut_installed() -> bool {
    if !cfg!(windows) {
        return false;
    }
    std::env::var_os("APPDATA").is_some_and(|d| {
        std::path::Path::new(&d)
            .join("Microsoft\\Windows\\Start Menu\\Programs\\Fuji.lnk")
            .exists()
    })
}

fn system_notification(title: &str, body: &str) {
    let Some(mut cmd) = notification_command(title, body) else {
        return;
    };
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

    #[test]
    fn toast_text_stays_out_of_the_script() {
        let s = toast_script(WINDOWS_APP_ID);
        assert!(s.contains("$env:FUJI_TITLE") && s.contains("$env:FUJI_BODY"));
        assert!(s.contains("CreateToastNotifier('com.mizzion-work.fuji')"));
        assert!(
            toast_script(POWERSHELL_APP_ID).contains("WindowsPowerShell\\v1.0\\powershell.exe")
        );
    }
}
