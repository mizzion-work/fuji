//! Crash reports and the error log. Nothing here sends anything anywhere:
//! reports stay in `<config>/fuji/logs` until the user copies or opens them.
//!
//! * A panic hook writes `crash-<time>.log` (message, location, thread,
//!   backtrace, version, OS), then runs the default hook.
//! * `errors.log` collects non-fatal errors: `log::error!` from GPUI and
//!   gpui-component, and failed git operations ([`log_error`]).
//! * `session.json` is written at start and marked clean on quit. When the
//!   last run did not quit cleanly, or panicked, the next launch shows a
//!   notice with the report ([`show_pending_notice`]).

use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, ClipboardItem, Global, InteractiveElement as _, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled as _, Window, div, px,
};
use serde::{Deserialize, Serialize};

/// Crash logs kept; older ones are deleted when a new one is written.
const MAX_CRASH_LOGS: usize = 20;
/// `errors.log` is moved to `errors.log.1` past this size.
const MAX_ERROR_LOG: u64 = 512 * 1024;
/// Characters of the report shown in the notice (Copy Report copies all).
const NOTICE_CHARS: usize = 12_000;

/// `<config>/fuji/logs`: `~/Library/Application Support/fuji/logs` on
/// macOS, `~/.config/fuji/logs` on Linux, `%APPDATA%\fuji\logs` on Windows.
pub fn logs_dir() -> Option<PathBuf> {
    git_core::board_agent::config_dir().map(|d| d.join("fuji").join("logs"))
}

fn error_log_path(dir: &Path) -> PathBuf {
    dir.join("errors.log")
}

fn session_path(dir: &Path) -> PathBuf {
    dir.join("session.json")
}

// ---------------------------------------------------------------- reports

/// "macOS 15.2 (aarch64)", read once at start (never from the panic hook).
static OS: OnceLock<String> = OnceLock::new();
/// Where the hook and [`log_error`] write; `None` in tests and when there is
/// no config dir.
static DIR: OnceLock<PathBuf> = OnceLock::new();
/// Serialises writes to `errors.log`.
static ERROR_LOG: Mutex<()> = Mutex::new(());

/// `ProductVersion` from macOS's `SystemVersion.plist`.
fn plist_product_version(plist: &str) -> Option<String> {
    let after = &plist[plist.find("<key>ProductVersion</key>")? + 25..];
    let start = after.find("<string>")? + 8;
    let end = after[start..].find("</string>")? + start;
    Some(after[start..end].trim().to_string())
}

/// `PRETTY_NAME` from `/etc/os-release`.
fn os_release_name(text: &str) -> Option<String> {
    text.lines()
        .find_map(|l| l.strip_prefix("PRETTY_NAME="))
        .map(|v| v.trim().trim_matches('"').to_string())
        .filter(|v| !v.is_empty())
}

fn describe_os() -> String {
    let name = match std::env::consts::OS {
        "macos" => std::fs::read_to_string("/System/Library/CoreServices/SystemVersion.plist")
            .ok()
            .and_then(|p| plist_product_version(&p))
            .map(|v| format!("macOS {v}"))
            .unwrap_or_else(|| "macOS".into()),
        "linux" => std::fs::read_to_string("/etc/os-release")
            .ok()
            .and_then(|t| os_release_name(&t))
            .unwrap_or_else(|| "Linux".into()),
        "windows" => "Windows".into(),
        other => other.to_string(),
    };
    format!("{name} ({})", std::env::consts::ARCH)
}

fn now_text() -> String {
    chrono::Local::now()
        .format("%Y-%m-%d %H:%M:%S %:z")
        .to_string()
}

/// The text of a crash report.
fn crash_report(
    message: &str,
    location: &str,
    thread: &str,
    backtrace: &str,
    os: &str,
    time: &str,
) -> String {
    format!(
        "Fuji crash report\n\
         Version:  {}\n\
         OS:       {os}\n\
         Time:     {time}\n\
         Thread:   {thread}\n\
         Location: {location}\n\
         \n\
         Panic: {message}\n\
         \n\
         Backtrace:\n{backtrace}",
        env!("CARGO_PKG_VERSION"),
    )
}

fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        s.to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "(no message)".into()
    }
}

/// `crash-20261217-143005-123.log`.
fn crash_file_name(now: chrono::DateTime<chrono::Local>) -> String {
    format!("crash-{}.log", now.format("%Y%m%d-%H%M%S-%3f"))
}

fn is_crash_log(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.starts_with("crash-") && n.ends_with(".log"))
}

/// Crash logs in `dir`, oldest first (names sort by time).
fn crash_logs(dir: &Path) -> Vec<PathBuf> {
    let mut logs: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| is_crash_log(p))
        .collect();
    logs.sort();
    logs
}

fn prune_crash_logs(dir: &Path, keep: usize) {
    let logs = crash_logs(dir);
    if logs.len() > keep {
        for old in &logs[..logs.len() - keep] {
            let _ = std::fs::remove_file(old);
        }
    }
}

fn write_crash_log(dir: &Path, report: &str) -> Option<PathBuf> {
    std::fs::create_dir_all(dir).ok()?;
    let path = dir.join(crash_file_name(chrono::Local::now()));
    std::fs::write(&path, report).ok()?;
    prune_crash_logs(dir, MAX_CRASH_LOGS);
    Some(path)
}

/// Installs the panic hook and the `log` error logger. Call once, early.
pub fn install() {
    let _ = OS.set(describe_os());
    if let Some(dir) = logs_dir() {
        let _ = DIR.set(dir);
    }
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if let Some(dir) = DIR.get() {
            let location = info
                .location()
                .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
                .unwrap_or_else(|| "unknown".into());
            let thread = std::thread::current();
            let report = crash_report(
                &panic_message(info.payload()),
                &location,
                thread.name().unwrap_or("unnamed"),
                &std::backtrace::Backtrace::force_capture().to_string(),
                OS.get().map(String::as_str).unwrap_or("unknown"),
                &now_text(),
            );
            if let Some(path) = write_crash_log(dir, &report) {
                eprintln!("fuji: crash report saved to {}", path.display());
            }
        }
        default_hook(info);
    }));
    if log::set_boxed_logger(Box::new(ErrorLogger)).is_ok() {
        log::set_max_level(log::LevelFilter::Error);
    }
}

// ---------------------------------------------------------------- error log

fn error_line(time: &str, context: &str, message: &str) -> String {
    let message = message.trim().replace('\n', "\n    ");
    format!("{time} [{context}] {message}\n")
}

fn append_error(dir: &Path, line: &str) -> std::io::Result<()> {
    let _guard = ERROR_LOG.lock().unwrap_or_else(|e| e.into_inner());
    std::fs::create_dir_all(dir)?;
    let path = error_log_path(dir);
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > MAX_ERROR_LOG) {
        let _ = std::fs::rename(&path, dir.join("errors.log.1"));
    }
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)?
        .write_all(line.as_bytes())
}

/// `https://user:token@host` → `https://***@host`, so a token in a remote
/// URL never lands in a log.
fn redact_userinfo(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find("://") {
        let (head, tail) = rest.split_at(i + 3);
        out.push_str(head);
        let end = tail
            .find(|c: char| c.is_whitespace() || c == '/' || c == '\'' || c == '"')
            .unwrap_or(tail.len());
        match tail[..end].rfind('@') {
            Some(at) => {
                out.push_str("***");
                out.push_str(&tail[at..end]);
            }
            None => out.push_str(&tail[..end]),
        }
        rest = &tail[end..];
    }
    out.push_str(rest);
    out
}

/// Records a non-fatal error in `errors.log` (and on stderr).
pub fn log_error(context: &str, message: &str) {
    let message = redact_userinfo(message);
    eprintln!("fuji: {context}: {}", message.trim());
    if let Some(dir) = DIR.get() {
        let _ = append_error(dir, &error_line(&now_text(), context, &message));
    }
}

/// Sends `log::error!` (GPUI's `log_err`, `detach_and_log_err`…) to
/// [`log_error`].
struct ErrorLogger;

impl log::Log for ErrorLogger {
    fn enabled(&self, metadata: &log::Metadata) -> bool {
        metadata.level() <= log::Level::Error
    }

    fn log(&self, record: &log::Record) {
        if self.enabled(record.metadata()) {
            log_error(record.target(), &record.args().to_string());
        }
    }

    fn flush(&self) {}
}

// ---------------------------------------------------------------- sessions

/// `session.json`: when the running Fuji started and whether it quit
/// cleanly.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct Session {
    /// Unix seconds.
    started: u64,
    pid: u32,
    clean_exit: bool,
}

/// What went wrong last time, shown once at launch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LastRun {
    /// The last run didn't quit cleanly (crash, force quit, power loss).
    pub abnormal: bool,
    /// The newest crash log written during the last run.
    pub crash_log: Option<PathBuf>,
    /// The report text (the crash log, or the errors logged last run).
    pub report: String,
}

fn unix_secs(t: SystemTime) -> u64 {
    t.duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// The newest crash log written at or after `since` (unix seconds).
fn crash_since(dir: &Path, since: u64) -> Option<PathBuf> {
    crash_logs(dir).into_iter().rev().find(|p| {
        std::fs::metadata(p)
            .and_then(|m| m.modified())
            .is_ok_and(|t| unix_secs(t + Duration::from_secs(1)) >= since)
    })
}

/// `errors.log` lines written at or after `since` (local time text), last
/// `max` of them.
fn errors_since(text: &str, since: &str, max: usize) -> String {
    let mut entries: Vec<String> = Vec::new();
    for line in text.lines() {
        if line.starts_with("    ") {
            if let Some(last) = entries.last_mut() {
                last.push('\n');
                last.push_str(line);
            }
        } else if line.get(..since.len()).is_some_and(|t| t >= since) {
            entries.push(line.to_string());
        }
    }
    let skip = entries.len().saturating_sub(max);
    entries[skip..].join("\n")
}

/// Reads the last run's session and starts this one. Returns what to tell
/// the user, if anything. Call once, after the single-instance check.
pub fn start_session() -> Option<LastRun> {
    let dir = logs_dir()?;
    let last = start_session_in(&dir, SystemTime::now(), std::process::id());
    if let Some(last) = &last {
        log_error(
            "launch",
            if last.crash_log.is_some() {
                "the last run crashed"
            } else {
                "the last run didn't quit cleanly"
            },
        );
    }
    last
}

fn start_session_in(dir: &Path, now: SystemTime, pid: u32) -> Option<LastRun> {
    let previous: Option<Session> = std::fs::read_to_string(session_path(dir))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok());
    let _ = std::fs::create_dir_all(dir);
    let session = Session {
        started: unix_secs(now),
        pid,
        clean_exit: false,
    };
    if let Ok(text) = serde_json::to_string(&session) {
        let _ = std::fs::write(session_path(dir), text);
    }

    let previous = previous?;
    let crash_log = crash_since(dir, previous.started);
    let abnormal = !previous.clean_exit;
    if !abnormal && crash_log.is_none() {
        return None;
    }
    let report = match &crash_log {
        Some(path) => std::fs::read_to_string(path).unwrap_or_default(),
        None => {
            let since = chrono::DateTime::from_timestamp(previous.started as i64, 0)
                .map(|t| {
                    t.with_timezone(&chrono::Local)
                        .format("%Y-%m-%d %H:%M:%S")
                        .to_string()
                })
                .unwrap_or_default();
            let errors = std::fs::read_to_string(error_log_path(dir)).unwrap_or_default();
            let errors = errors_since(&errors, &since, 30);
            let mut r = String::new();
            let _ = writeln!(r, "Fuji {}", env!("CARGO_PKG_VERSION"));
            let _ = writeln!(r, "OS: {}", OS.get().cloned().unwrap_or_else(describe_os));
            let _ = writeln!(r, "Last run started: {since}");
            let _ = writeln!(r, "No crash report was written.");
            if errors.is_empty() {
                let _ = writeln!(r, "No errors were logged.");
            } else {
                let _ = writeln!(r, "\nErrors logged during that run:\n{errors}");
            }
            r
        }
    };
    Some(LastRun {
        abnormal,
        crash_log,
        report,
    })
}

/// Marks this run as having quit cleanly (from `on_app_quit`).
pub fn end_session() {
    let Some(dir) = logs_dir() else { return };
    let path = session_path(&dir);
    let Some(mut session) = std::fs::read_to_string(&path)
        .ok()
        .and_then(|t| serde_json::from_str::<Session>(&t).ok())
    else {
        return;
    };
    // Another Fuji may have started since (single-instance fallback).
    if session.pid != std::process::id() {
        return;
    }
    session.clean_exit = true;
    if let Ok(text) = serde_json::to_string(&session) {
        let _ = std::fs::write(path, text);
    }
}

// ---------------------------------------------------------------- notice

/// The notice waiting for the first window.
pub struct PendingNotice(Option<LastRun>);

impl Global for PendingNotice {}

pub fn set_pending(last: Option<LastRun>, cx: &mut App) {
    cx.set_global(PendingNotice(last));
}

fn truncated(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((i, _)) => format!("{}\n… (Copy Report copies all of it)", &text[..i]),
        None => text.to_string(),
    }
}

/// Shows the last-run notice in `window`, once per launch.
pub fn show_pending_notice(window: &mut Window, cx: &mut App) {
    let Some(last) = cx
        .try_global::<PendingNotice>()
        .is_some()
        .then(|| cx.global_mut::<PendingNotice>().0.take())
        .flatten()
    else {
        return;
    };
    let title: SharedString = if last.abnormal {
        "Fuji quit unexpectedly".into()
    } else {
        "Fuji hit an internal error last time".into()
    };
    let intro: SharedString = match (&last.crash_log, last.abnormal) {
        (Some(_), _) => "Fuji saved a crash report. Nothing was sent anywhere; \
                         copy it if you want to share it."
            .into(),
        (None, _) => "No crash report was written, so Fuji was probably force quit, \
                      ran out of memory or crashed outside its own code."
            .into(),
    };
    let report: SharedString = last.report.clone().into();
    let shown: SharedString = truncated(&last.report, NOTICE_CHARS).into();
    let file: Option<SharedString> = last
        .crash_log
        .as_ref()
        .and_then(|p| p.file_name())
        .map(|n| n.to_string_lossy().to_string().into());
    window.open_dialog(cx, move |dialog, _, cx| {
        let theme = cx.theme();
        let (fg, muted, mono) = (
            theme.foreground,
            theme.muted_foreground,
            theme.mono_font_family.clone(),
        );
        let report = report.clone();
        dialog
            .title(title.clone())
            .w(px(640.))
            .child(
                v_flex()
                    .gap_3()
                    .pt_1()
                    .pb_2()
                    .child(div().text_sm().text_color(fg).child(intro.clone()))
                    .child(
                        div()
                            .id("crash-report")
                            .max_h(px(300.))
                            .overflow_y_scroll()
                            .p_2()
                            .rounded(px(6.))
                            .bg(crate::theme::surface_raised(cx))
                            .border_1()
                            .border_color(crate::theme::hairline(cx))
                            .font_family(mono)
                            .text_xs()
                            .text_color(fg)
                            .child(shown.clone()),
                    )
                    .when_some(file.clone(), |d, f| {
                        d.child(
                            div()
                                .text_xs()
                                .text_color(muted)
                                .child(format!("Saved as logs/{f}")),
                        )
                    }),
            )
            .footer(
                h_flex()
                    .w_full()
                    .gap_2()
                    .child(Button::new("open-logs").label("Open Logs Folder").on_click(
                        |_, _, cx| {
                            if let Some(dir) = logs_dir() {
                                let _ = std::fs::create_dir_all(&dir);
                                cx.open_with_system(&dir);
                            }
                        },
                    ))
                    .child(Button::new("copy-report").label("Copy Report").on_click(
                        move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(report.to_string()))
                        },
                    ))
                    .child(div().flex_1())
                    .child(
                        Button::new("close")
                            .primary()
                            .label("Close")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    ),
            )
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    #[test]
    fn reads_os_versions() {
        let plist = "<dict>\n\t<key>ProductName</key>\n\t<string>macOS</string>\n\t\
                     <key>ProductVersion</key>\n\t<string>15.2</string>\n</dict>";
        assert_eq!(plist_product_version(plist).as_deref(), Some("15.2"));
        assert_eq!(plist_product_version("<dict/>"), None);
        let rel = "NAME=\"Ubuntu\"\nPRETTY_NAME=\"Ubuntu 24.04 LTS\"\n";
        assert_eq!(os_release_name(rel).as_deref(), Some("Ubuntu 24.04 LTS"));
    }

    #[test]
    fn report_has_every_field() {
        let r = crash_report(
            "boom",
            "src/a.rs:1:2",
            "main",
            "  0: f",
            "macOS 15.2 (aarch64)",
            "t",
        );
        for part in [
            "Version:  ",
            "macOS 15.2",
            "Thread:   main",
            "src/a.rs:1:2",
            "Panic: boom",
            "0: f",
        ] {
            assert!(r.contains(part), "{part} missing in {r}");
        }
        assert_eq!(panic_message(&"x"), "x");
        assert_eq!(panic_message(&String::from("y")), "y");
        assert_eq!(panic_message(&5u8), "(no message)");
    }

    #[test]
    fn keeps_only_newest_crash_logs() {
        let dir = tmp();
        for i in 0..5 {
            std::fs::write(
                dir.path().join(format!("crash-2026121{i}-000000-000.log")),
                "x",
            )
            .unwrap();
        }
        std::fs::write(dir.path().join("errors.log"), "x").unwrap();
        prune_crash_logs(dir.path(), 2);
        let left: Vec<String> = crash_logs(dir.path())
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            left,
            [
                "crash-20261213-000000-000.log",
                "crash-20261214-000000-000.log"
            ]
        );
        assert!(dir.path().join("errors.log").exists());
    }

    #[test]
    fn error_lines_indent_continuations() {
        assert_eq!(
            error_line("2026-12-17 10:00:00 +07:00", "Push", "fatal: no\nhint: x\n"),
            "2026-12-17 10:00:00 +07:00 [Push] fatal: no\n    hint: x\n"
        );
        let log = "2026-12-16 09:00:00 +07:00 [a] old\n\
                   2026-12-17 10:00:00 +07:00 [b] new\n    more\n\
                   2026-12-17 11:00:00 +07:00 [c] newer\n";
        assert_eq!(
            errors_since(log, "2026-12-17 00:00:00", 10),
            "2026-12-17 10:00:00 +07:00 [b] new\n    more\n2026-12-17 11:00:00 +07:00 [c] newer"
        );
        assert_eq!(
            errors_since(log, "2026-12-17 00:00:00", 1),
            "2026-12-17 11:00:00 +07:00 [c] newer"
        );
    }

    #[test]
    fn hides_credentials_in_urls() {
        assert_eq!(
            redact_userinfo("fatal: https://me:ghp_x@github.com/a/b.git and http://h/x"),
            "fatal: https://***@github.com/a/b.git and http://h/x"
        );
        assert_eq!(redact_userinfo("no url"), "no url");
    }

    #[test]
    fn error_log_rotates() {
        let dir = tmp();
        let big = "x".repeat(MAX_ERROR_LOG as usize + 1);
        std::fs::write(error_log_path(dir.path()), &big).unwrap();
        append_error(dir.path(), "line\n").unwrap();
        assert_eq!(
            std::fs::read_to_string(error_log_path(dir.path())).unwrap(),
            "line\n"
        );
        assert!(dir.path().join("errors.log.1").exists());
    }

    #[test]
    fn sessions_detect_abnormal_exits_and_crashes() {
        let dir = tmp();
        let t0 = SystemTime::now() - Duration::from_secs(100);
        // First launch: nothing to report.
        assert_eq!(start_session_in(dir.path(), t0, 1), None);
        // The run never quit cleanly: abnormal, no crash log.
        let last = start_session_in(dir.path(), t0, 2).unwrap();
        assert!(last.abnormal);
        assert_eq!(last.crash_log, None);
        assert!(last.report.contains("No crash report was written"));

        // Clean quit with no crash since: nothing.
        let mut s: Session =
            serde_json::from_str(&std::fs::read_to_string(session_path(dir.path())).unwrap())
                .unwrap();
        s.clean_exit = true;
        s.started = unix_secs(SystemTime::now()) + 10;
        std::fs::write(session_path(dir.path()), serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(start_session_in(dir.path(), SystemTime::now(), 4), None);

        // Clean quit after a panic during that run (a background thread):
        // the crash is shown.
        let crash = write_crash_log(dir.path(), "Fuji crash report\nPanic: boom").unwrap();
        let mut s: Session =
            serde_json::from_str(&std::fs::read_to_string(session_path(dir.path())).unwrap())
                .unwrap();
        s.clean_exit = true;
        s.started = unix_secs(t0);
        std::fs::write(session_path(dir.path()), serde_json::to_string(&s).unwrap()).unwrap();
        let last = start_session_in(dir.path(), SystemTime::now(), 5).unwrap();
        assert!(!last.abnormal);
        assert_eq!(last.crash_log.as_deref(), Some(crash.as_path()));
        assert!(last.report.contains("Panic: boom"));
    }

    #[test]
    fn long_reports_are_cut_for_display() {
        assert_eq!(truncated("abc", 5), "abc");
        assert!(truncated(&"é".repeat(10), 3).starts_with("ééé\n…"));
    }
}
