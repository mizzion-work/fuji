//! Settings ▸ Integrations: the external editor and terminal app that
//! "Open in Editor" / "Open in Terminal" launch.
//!
//! The editor command is whatever the user typed (`code`, `cursor -n`,
//! `zed`). It runs through the user's login shell so editor CLIs installed
//! under Homebrew or `~/.local/bin` resolve even when Fuji was started from
//! the Dock; the path is passed as `$1`, never spliced into the command.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use gpui_kit::component::WindowExt as _;
use gpui_kit::component::notification::Notification;
use gpui_kit::{App, Window};

use crate::state::ui_prefs;

/// Program and arguments that open `path` in `editor` (the user's command),
/// or in the system default app when `editor` is empty.
pub fn editor_invocation(
    editor: &str,
    path: &Path,
    os: &str,
    shell: Option<&str>,
) -> (String, Vec<OsString>) {
    let editor = editor.trim();
    let p = path.as_os_str().to_os_string();
    if editor.is_empty() {
        return match os {
            "macos" => ("open".into(), vec!["-t".into(), p]),
            "windows" => ("notepad".into(), vec![p]),
            _ => ("xdg-open".into(), vec![p]),
        };
    }
    if os == "windows" {
        let mut args: Vec<OsString> = vec!["/C".into(), editor.into()];
        args.push(p);
        return ("cmd".into(), args);
    }
    let shell = shell
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("/bin/sh")
        .to_string();
    (
        shell,
        vec![
            "-l".into(),
            "-c".into(),
            format!("{editor} \"$1\"").into(),
            "fuji".into(),
            p,
        ],
    )
}

/// Program and arguments that open a terminal window in `dir`.
pub fn terminal_invocation(app: &str, dir: &Path, os: &str) -> (String, Vec<OsString>) {
    let d = dir.as_os_str().to_os_string();
    match os {
        "macos" => {
            let app = if app.trim().is_empty() {
                "Terminal"
            } else {
                app.trim()
            };
            ("open".into(), vec!["-a".into(), app.into(), d])
        }
        "windows" => (
            "cmd".into(),
            vec![
                "/C".into(),
                "start".into(),
                "cmd".into(),
                "/K".into(),
                "cd".into(),
                "/d".into(),
                d,
            ],
        ),
        _ => ("x-terminal-emulator".into(), Vec::new()),
    }
}

/// Opens `path` in the editor from Settings ▸ Integrations.
pub fn open_in_editor(path: PathBuf, window: &mut Window, cx: &mut App) {
    let editor = ui_prefs(cx).general.editor_command.clone();
    let shell = std::env::var("SHELL").ok();
    let (program, args) = editor_invocation(&editor, &path, std::env::consts::OS, shell.as_deref());
    let what = if editor.trim().is_empty() {
        "the default editor".to_string()
    } else {
        format!("`{}`", editor.trim())
    };
    spawn(
        program,
        args,
        None,
        &format!("Open in {what}"),
        &path,
        window,
        cx,
    );
}

/// Opens a terminal window at `dir` in the app from Settings ▸ Integrations.
pub fn open_in_terminal(dir: PathBuf, window: &mut Window, cx: &mut App) {
    let app = ui_prefs(cx).general.terminal_app.clone();
    let (program, args) = terminal_invocation(&app, &dir, std::env::consts::OS);
    let cwd = (std::env::consts::OS != "macos").then(|| dir.clone());
    spawn(
        program,
        args,
        cwd,
        &format!("Open in {app}"),
        &dir,
        window,
        cx,
    );
}

fn spawn(
    program: String,
    args: Vec<OsString>,
    cwd: Option<PathBuf>,
    title: &str,
    path: &Path,
    window: &mut Window,
    cx: &mut App,
) {
    let mut cmd = std::process::Command::new(&program);
    cmd.args(&args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped());
    if let Some(cwd) = cwd {
        cmd.current_dir(cwd);
    }
    match cmd.spawn() {
        Ok(child) => {
            let title = title.to_string();
            let path = path.display().to_string();
            let handle = window.window_handle();
            cx.spawn(async move |cx| {
                let out = cx
                    .background_executor()
                    .spawn(async move { child.wait_with_output() })
                    .await;
                let failed = match out {
                    Ok(o) if o.status.success() => None,
                    Ok(o) => Some(
                        String::from_utf8_lossy(&o.stderr)
                            .lines()
                            .last()
                            .unwrap_or("exited with an error")
                            .trim()
                            .to_string(),
                    ),
                    Err(e) => Some(e.to_string()),
                };
                if let Some(err) = failed {
                    let _ = handle.update(cx, |_, window, cx| {
                        window.push_notification(
                            Notification::error(format!("{path}: {err}")).title(title),
                            cx,
                        );
                    });
                }
            })
            .detach();
        }
        Err(e) => window.push_notification(
            Notification::error(format!("Could not run {program}: {e}")).title(title.to_string()),
            cx,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editor_runs_through_the_login_shell_with_the_path_as_an_argument() {
        let p = Path::new("/repo/it's here.rs");
        let (prog, args) = editor_invocation("cursor -n", p, "macos", Some("/bin/zsh"));
        assert_eq!(prog, "/bin/zsh");
        assert_eq!(
            args,
            vec![
                OsString::from("-l"),
                "-c".into(),
                "cursor -n \"$1\"".into(),
                "fuji".into(),
                "/repo/it's here.rs".into()
            ]
        );
        let (prog, _) = editor_invocation("zed", p, "linux", None);
        assert_eq!(prog, "/bin/sh");
        let (prog, args) = editor_invocation("  ", p, "macos", Some("/bin/zsh"));
        assert_eq!((prog.as_str(), args[0].to_str()), ("open", Some("-t")));
    }

    #[test]
    fn terminal_app_on_macos() {
        let (prog, args) = terminal_invocation("Ghostty", Path::new("/repo"), "macos");
        assert_eq!(prog, "open");
        assert_eq!(
            args,
            vec![OsString::from("-a"), "Ghostty".into(), "/repo".into()]
        );
        let (_, args) = terminal_invocation("", Path::new("/repo"), "macos");
        assert_eq!(args[1], OsString::from("Terminal"));
    }
}
