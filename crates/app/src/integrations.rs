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
        // Through cmd so `code.cmd` and friends resolve; one argument per
        // word, since cmd would read a quoted "cursor --wait" as a program.
        let mut args: Vec<OsString> = vec!["/C".into()];
        args.extend(editor.split_whitespace().map(OsString::from));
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

/// How an editor's command line takes a line number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LineStyle {
    /// `code -g file:12` (VS Code, Cursor, Windsurf, VSCodium).
    Goto,
    /// `zed file:12` (Zed, Sublime Text, Helix, Kate…).
    Colon,
    /// `idea --line 12 file` (JetBrains IDEs).
    Flag,
    /// `vim +12 file`.
    Plus,
}

fn line_style(editor: &str) -> Option<LineStyle> {
    let program = editor.split_whitespace().next()?;
    let name = Path::new(program)
        .file_stem()?
        .to_string_lossy()
        .to_ascii_lowercase();
    Some(match name.as_str() {
        "code" | "code-insiders" | "cursor" | "windsurf" | "codium" | "vscodium" | "positron" => {
            LineStyle::Goto
        }
        "zed" | "zeditor" | "zed-preview" | "subl" | "sublime_text" | "hx" | "helix" | "kate"
        | "lapce" | "fleet" => LineStyle::Colon,
        "idea" | "idea64" | "webstorm" | "goland" | "rustrover" | "clion" | "pycharm"
        | "phpstorm" | "rubymine" | "rider" => LineStyle::Flag,
        "vim" | "nvim" | "gvim" | "mvim" | "vi" | "nano" | "emacs" | "emacsclient" | "micro" => {
            LineStyle::Plus
        }
        _ => return None,
    })
}

/// [`editor_invocation`] that also puts the cursor on `line` (1-based) in
/// editors whose command line takes one; others just open the file.
pub fn editor_invocation_at(
    editor: &str,
    path: &Path,
    line: Option<u32>,
    os: &str,
    shell: Option<&str>,
) -> (String, Vec<OsString>) {
    let trimmed = editor.trim();
    let (Some(line), Some(style)) = (line.filter(|l| *l > 0), line_style(trimmed)) else {
        return editor_invocation(editor, path, os, shell);
    };
    let at = |p: &Path| PathBuf::from(format!("{}:{line}", p.display()));
    match style {
        LineStyle::Goto => editor_invocation(&format!("{trimmed} -g"), &at(path), os, shell),
        LineStyle::Colon => editor_invocation(trimmed, &at(path), os, shell),
        LineStyle::Flag => {
            editor_invocation(&format!("{trimmed} --line {line}"), path, os, shell)
        }
        LineStyle::Plus => editor_invocation(&format!("{trimmed} +{line}"), path, os, shell),
    }
}

/// The editor's name for buttons: "Zed", "VS Code", or "Editor".
pub fn editor_name(cx: &App) -> String {
    let cmd = ui_prefs(cx).general.editor_command;
    let program = cmd.split_whitespace().next().unwrap_or("");
    let stem = Path::new(program)
        .file_stem()
        .map(|s| s.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    match stem.as_str() {
        "" => "Editor".into(),
        "code" | "code-insiders" => "VS Code".into(),
        "cursor" => "Cursor".into(),
        "zed" | "zeditor" | "zed-preview" => "Zed".into(),
        "subl" | "sublime_text" => "Sublime Text".into(),
        "windsurf" => "Windsurf".into(),
        other => {
            let mut c = other.chars();
            c.next()
                .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
                .unwrap_or_default()
        }
    }
}

/// Opens `path` in the editor from Settings ▸ Integrations, at `line` where
/// the editor takes one.
pub fn open_in_editor_at(path: PathBuf, line: Option<u32>, window: &mut Window, cx: &mut App) {
    let editor = ui_prefs(cx).general.editor_command.clone();
    let shell = std::env::var("SHELL").ok();
    let (program, args) =
        editor_invocation_at(&editor, &path, line, std::env::consts::OS, shell.as_deref());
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

/// Program and arguments that open a terminal window in `dir`. Off macOS
/// the program also runs with `dir` as its working directory.
pub fn terminal_invocation(app: &str, dir: &Path, os: &str) -> (String, Vec<OsString>) {
    let d = dir.as_os_str().to_os_string();
    let app = app.trim();
    let with = |flag: &str| {
        let mut f = OsString::from(flag);
        f.push(&d);
        f
    };
    match os {
        "macos" => {
            let app = if app.is_empty() { "Terminal" } else { app };
            ("open".into(), vec!["-a".into(), app.into(), d])
        }
        "windows" => {
            // `start ""` opens a new console window; the empty argument is
            // the window title `start` insists on.
            let start = |rest: &[&str]| {
                let mut args: Vec<OsString> = vec!["/C".into(), "start".into(), "".into()];
                args.extend(rest.iter().map(OsString::from));
                ("cmd".to_string(), args)
            };
            match app.to_ascii_lowercase().as_str() {
                "" | "windows terminal" | "wt" => ("wt".into(), vec!["-d".into(), d]),
                "powershell" => start(&["powershell", "-NoExit"]),
                "powershell 7" | "pwsh" => start(&["pwsh", "-NoExit"]),
                "command prompt" | "cmd" => {
                    let mut args = start(&["cmd", "/K", "cd", "/d"]);
                    args.1.push(d);
                    args
                }
                _ => start(&[app]),
            }
        }
        _ => match app.to_ascii_lowercase().as_str() {
            "" | "default" => ("x-terminal-emulator".into(), Vec::new()),
            "gnome terminal" | "gnome-terminal" => {
                ("gnome-terminal".into(), vec![with("--working-directory=")])
            }
            "ptyxis" => (
                "ptyxis".into(),
                vec!["--new-window".into(), with("--working-directory=")],
            ),
            "konsole" => ("konsole".into(), vec!["--workdir".into(), d]),
            "alacritty" => ("alacritty".into(), vec!["--working-directory".into(), d]),
            "kitty" => ("kitty".into(), vec!["--directory".into(), d]),
            "wezterm" => ("wezterm".into(), vec!["start".into(), "--cwd".into(), d]),
            "ghostty" => ("ghostty".into(), vec![with("--working-directory=")]),
            // xterm, foot, xfce4-terminal… start in the working directory.
            other => (other.to_string(), Vec::new()),
        },
    }
}

/// The terminal "Default" opens on Linux: Debian's `x-terminal-emulator`,
/// or else the first known terminal that is installed.
fn linux_default_terminal() -> &'static str {
    const KNOWN: [(&str, &str); 8] = [
        ("x-terminal-emulator", "Default"),
        ("gnome-terminal", "GNOME Terminal"),
        ("ptyxis", "Ptyxis"),
        ("konsole", "Konsole"),
        ("xfce4-terminal", "xfce4-terminal"),
        ("kitty", "kitty"),
        ("alacritty", "Alacritty"),
        ("wezterm", "WezTerm"),
    ];
    KNOWN
        .iter()
        .find(|(bin, _)| git_core::tools::find(bin).is_some())
        .map_or("xterm", |(_, app)| app)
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
    let mut app = ui_prefs(cx).general.terminal_app.clone();
    let os = std::env::consts::OS;
    if !matches!(os, "macos" | "windows") && app.trim().eq_ignore_ascii_case("default") {
        app = linux_default_terminal().to_string();
    }
    let (program, args) = terminal_invocation(&app, &dir, os);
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
    let mut cmd = git_core::tools::command(&program);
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
    fn editors_get_the_line_their_way() {
        let p = Path::new("/w/src/main.rs");
        let args = |editor: &str| -> Vec<String> {
            let (_, a) = editor_invocation_at(editor, p, Some(12), "linux", Some("/bin/bash"));
            a.iter().map(|s| s.to_string_lossy().into_owned()).collect()
        };
        assert_eq!(args("code")[2], "code -g \"$1\"");
        assert_eq!(args("code")[4], "/w/src/main.rs:12");
        assert_eq!(args("zed")[2], "zed \"$1\"");
        assert_eq!(args("zed")[4], "/w/src/main.rs:12");
        assert_eq!(args("rustrover")[2], "rustrover --line 12 \"$1\"");
        assert_eq!(args("nvim")[2], "nvim +12 \"$1\"");
        // Unknown editors and the system default just open the file.
        assert_eq!(args("myedit")[4], "/w/src/main.rs");
        let (prog, a) = editor_invocation_at("", p, Some(3), "macos", None);
        assert_eq!(prog, "open");
        assert_eq!(a[1], p.as_os_str());
        // No line: as before.
        assert_eq!(
            editor_invocation_at("code", p, None, "linux", None),
            editor_invocation("code", p, "linux", None)
        );
        // Windows: the words go to cmd one by one.
        let (_, a) = editor_invocation_at("code", p, Some(5), "windows", None);
        let a: Vec<_> = a.iter().map(|s| s.to_string_lossy().into_owned()).collect();
        assert_eq!(a, vec!["/C", "code", "-g", "/w/src/main.rs:5"]);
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

    #[test]
    fn terminal_app_on_linux() {
        let dir = Path::new("/repo");
        let (prog, args) = terminal_invocation("GNOME Terminal", dir, "linux");
        assert_eq!(prog, "gnome-terminal");
        assert_eq!(args, vec![OsString::from("--working-directory=/repo")]);
        let (prog, args) = terminal_invocation("WezTerm", dir, "linux");
        assert_eq!(prog, "wezterm");
        assert_eq!(
            args,
            vec![OsString::from("start"), "--cwd".into(), "/repo".into()]
        );
        let (prog, args) = terminal_invocation("foot", dir, "linux");
        assert_eq!((prog.as_str(), args.len()), ("foot", 0));
        let (prog, _) = terminal_invocation("Default", dir, "linux");
        assert_eq!(prog, "x-terminal-emulator");
    }

    #[test]
    fn terminal_app_on_windows() {
        let dir = Path::new(r"C:\repo");
        let (prog, args) = terminal_invocation("Windows Terminal", dir, "windows");
        assert_eq!(prog, "wt");
        assert_eq!(args, vec![OsString::from("-d"), dir.as_os_str().into()]);
        let (prog, args) = terminal_invocation("PowerShell", dir, "windows");
        assert_eq!(prog, "cmd");
        assert_eq!(
            args,
            vec![
                OsString::from("/C"),
                "start".into(),
                "".into(),
                "powershell".into(),
                "-NoExit".into()
            ]
        );
        let (_, args) = terminal_invocation("Command Prompt", dir, "windows");
        assert_eq!(args.last().unwrap(), dir.as_os_str());
    }

    #[test]
    fn editor_on_windows_splits_words() {
        let p = Path::new(r"C:\repo\a.rs");
        let (prog, args) = editor_invocation("cursor --wait", p, "windows", None);
        assert_eq!(prog, "cmd");
        assert_eq!(
            args,
            vec![
                OsString::from("/C"),
                "cursor".into(),
                "--wait".into(),
                p.as_os_str().into()
            ]
        );
    }
}
