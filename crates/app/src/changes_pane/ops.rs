//! What the working-copy pane's buttons, keys and menus do. Every git write
//! goes through `RepoView::run_git_op*`; nothing blocks the UI thread.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use git_core::diff::FileDiff;
use git_core::stage::{IgnoreTarget, LineSelection};
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::notification::Notification;
use gpui_kit::{App, AppContext as _, ClipboardItem, Context, Window};

use crate::dialogs;
use crate::diff_view::LineAction;
use crate::repo_view::{GitOp, RefreshScope, RepoView};

type Rv<'a> = &'a mut RepoView;
type Cx<'a, 'b> = &'a mut Context<'b, RepoView>;

fn status_op(label: String) -> GitOp {
    GitOp::new(label).refresh(RefreshScope::STATUS)
}

fn count(n: usize, one: &str, many: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {many}")
    }
}

fn op_label(verb: &str, paths: &[String]) -> String {
    match paths {
        [one] => format!("{verb} {}", super::lists::file_name(one)),
        _ => format!("{verb} {}", count(paths.len(), "file", "files")),
    }
}

pub fn stage(rv: Rv, paths: Vec<String>, window: &mut Window, cx: Cx) {
    if paths.is_empty() {
        return;
    }
    rv.run_git_op(
        status_op(op_label("Stage", &paths)),
        move |ctx| Ok(git_core::stage::stage_paths(&ctx.repo, &paths)?),
        window,
        cx,
    )
    .detach();
}

/// Marks conflicted files as resolved (stages them).
pub fn mark_resolved(rv: Rv, paths: Vec<String>, window: &mut Window, cx: Cx) {
    if paths.is_empty() {
        return;
    }
    rv.run_git_op(
        status_op(op_label("Mark resolved", &paths)),
        move |ctx| Ok(git_core::stage::stage_paths(&ctx.repo, &paths)?),
        window,
        cx,
    )
    .detach();
}

pub fn unstage(rv: Rv, paths: Vec<String>, window: &mut Window, cx: Cx) {
    if paths.is_empty() {
        return;
    }
    rv.run_git_op(
        status_op(op_label("Unstage", &paths)),
        move |ctx| Ok(git_core::stage::unstage_paths(&ctx.repo, &paths)?),
        window,
        cx,
    )
    .detach();
}

pub fn stage_all(rv: Rv, window: &mut Window, cx: Cx) {
    rv.run_git_op(
        status_op("Stage all".into()),
        |ctx| Ok(git_core::stage::stage_all(&ctx.repo)?),
        window,
        cx,
    )
    .detach();
}

pub fn unstage_all(rv: Rv, window: &mut Window, cx: Cx) {
    rv.run_git_op(
        status_op("Unstage all".into()),
        |ctx| Ok(git_core::stage::unstage_all(&ctx.repo)?),
        window,
        cx,
    )
    .detach();
}

/// Title, message and button of the discard confirmation.
pub fn discard_prompt(tracked: &[String], untracked: &[String]) -> (String, String, String) {
    let quoted = |p: &String| format!("“{}”", super::lists::file_name(p));
    let total = tracked.len() + untracked.len();
    if tracked.is_empty() {
        let title = match untracked {
            [one] => format!("Delete {}?", quoted(one)),
            _ => format!(
                "Delete {}?",
                count(untracked.len(), "untracked file", "untracked files")
            ),
        };
        return (
            title,
            "Untracked files are deleted from disk. This cannot be undone.".into(),
            "Delete".into(),
        );
    }
    let title = match (tracked, untracked) {
        ([one], []) => format!("Discard changes to {}?", quoted(one)),
        _ => format!("Discard changes to {}?", count(total, "file", "files")),
    };
    let mut message = "Unstaged changes are lost. This cannot be undone.".to_string();
    if !untracked.is_empty() {
        message.push_str(&format!(
            " {} will be deleted.",
            count(untracked.len(), "untracked file", "untracked files")
        ));
    }
    (title, message, "Discard".into())
}

/// Discards unstaged changes of `tracked` and deletes `untracked`, after a
/// confirmation.
pub fn discard(_rv: Rv, tracked: Vec<String>, untracked: Vec<String>, window: &mut Window, cx: Cx) {
    if tracked.is_empty() && untracked.is_empty() {
        return;
    }
    let (title, message, ok) = discard_prompt(&tracked, &untracked);
    let label = if tracked.is_empty() {
        op_label("Delete", &untracked)
    } else {
        let all: Vec<String> = tracked.iter().chain(&untracked).cloned().collect();
        op_label("Discard", &all)
    };
    let this = cx.entity().downgrade();
    dialogs::confirm_dangerous(window, cx, title, message, ok, move |window, cx| {
        let (tracked, untracked, label) = (tracked.clone(), untracked.clone(), label.clone());
        this.update(cx, |rv, cx| {
            rv.run_git_op(
                status_op(label),
                move |ctx| {
                    git_core::stage::discard_paths(&ctx.repo, &tracked)?;
                    git_core::stage::delete_untracked(&ctx.repo, &untracked)?;
                    Ok(())
                },
                window,
                cx,
            )
            .detach();
        })
        .ok();
    });
}

pub fn ignore(rv: Rv, pattern: String, target: IgnoreTarget, window: &mut Window, cx: Cx) {
    let label = match target {
        IgnoreTarget::Gitignore => format!("Ignore {pattern}"),
        IgnoreTarget::InfoExclude => format!("Exclude {pattern}"),
    };
    rv.run_git_op(
        status_op(label),
        move |ctx| Ok(git_core::stage::ignore(&ctx.repo, &pattern, target)?),
        window,
        cx,
    )
    .detach();
}

/// Stage / unstage / discard selected lines from the diff view.
pub fn line_action(
    rv: Rv,
    file: FileDiff,
    selection: LineSelection,
    action: LineAction,
    window: &mut Window,
    cx: Cx,
) {
    if selection.is_empty() {
        return;
    }
    let name = super::lists::file_name(&file.new_path).to_string();
    match action {
        LineAction::Stage => {
            rv.run_git_op(
                status_op(format!("Stage lines of {name}")),
                move |ctx| Ok(git_core::stage::stage_lines(&ctx.repo, &file, &selection)?),
                window,
                cx,
            )
            .detach();
        }
        LineAction::Unstage => {
            rv.run_git_op(
                status_op(format!("Unstage lines of {name}")),
                move |ctx| {
                    Ok(git_core::stage::unstage_lines(
                        &ctx.repo, &file, &selection,
                    )?)
                },
                window,
                cx,
            )
            .detach();
        }
        LineAction::Discard => {
            let this = cx.entity().downgrade();
            dialogs::confirm(
                window,
                cx,
                format!("Discard the selected lines of “{name}”?"),
                "These unstaged lines are lost. This cannot be undone.",
                "Discard",
                true,
                move |window, cx| {
                    let (file, selection, name) = (file.clone(), selection.clone(), name.clone());
                    this.update(cx, |rv, cx| {
                        rv.run_git_op(
                            status_op(format!("Discard lines of {name}")),
                            move |ctx| {
                                Ok(git_core::stage::discard_lines(
                                    &ctx.repo, &file, &selection,
                                )?)
                            },
                            window,
                            cx,
                        )
                        .detach();
                    })
                    .ok();
                },
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Files outside git

/// Open with the default app, or show in the file manager.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenKind {
    /// Only tests use it now (files open in the editor from Settings).
    #[cfg_attr(not(test), allow(dead_code))]
    Open,
    Reveal,
}

/// Menu label for revealing a file on this platform.
pub fn reveal_label() -> &'static str {
    if cfg!(target_os = "macos") {
        "Reveal in Finder"
    } else if cfg!(target_os = "windows") {
        "Show in Explorer"
    } else {
        "Show in File Manager"
    }
}

/// The command that opens / reveals `path` on `os` (`std::env::consts::OS`).
pub fn open_command(kind: OpenKind, path: &Path, os: &str) -> (String, Vec<OsString>) {
    let p = path.as_os_str().to_os_string();
    match (os, kind) {
        ("macos", OpenKind::Open) => ("open".into(), vec![p]),
        ("macos", OpenKind::Reveal) => ("open".into(), vec!["-R".into(), p]),
        ("windows", OpenKind::Open) => ("explorer".into(), vec![p]),
        ("windows", OpenKind::Reveal) => {
            let mut arg = OsString::from("/select,");
            arg.push(&p);
            ("explorer".into(), vec![arg])
        }
        (_, OpenKind::Open) => ("xdg-open".into(), vec![p]),
        (_, OpenKind::Reveal) => {
            let dir = path
                .parent()
                .map(|d| d.as_os_str().to_os_string())
                .unwrap_or(p);
            ("xdg-open".into(), vec![dir])
        }
    }
}

/// Opens or reveals a file; failures become a notification.
pub fn open_path(kind: OpenKind, path: PathBuf, window: &mut Window, cx: &mut App) {
    let (program, args) = open_command(kind, &path, std::env::consts::OS);
    let result = std::process::Command::new(&program)
        .args(&args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
    match result {
        // Reap the child in the background so it doesn't linger as a zombie.
        Ok(mut child) => cx
            .background_spawn(async move {
                let _ = child.wait();
            })
            .detach(),
        Err(e) => window.push_notification(
            Notification::error(format!("Could not run {program}: {e}"))
                .title(format!("Open {}", path.display())),
            cx,
        ),
    }
}

/// Copies `text` (one path per line) to the clipboard.
pub fn copy_text(text: String, cx: &mut App) {
    cx.write_to_clipboard(ClipboardItem::new_string(text));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn discard_prompts() {
        let (t, m, ok) = discard_prompt(&s(&["src/a.rs"]), &[]);
        assert_eq!(t, "Discard changes to “a.rs”?");
        assert!(m.contains("cannot be undone"));
        assert_eq!(ok, "Discard");
        let (t, m, _) = discard_prompt(&s(&["a", "b"]), &s(&["c"]));
        assert_eq!(t, "Discard changes to 3 files?");
        assert!(m.contains("1 untracked file will be deleted"));
        let (t, _, ok) = discard_prompt(&[], &s(&["x/new.txt"]));
        assert_eq!(t, "Delete “new.txt”?");
        assert_eq!(ok, "Delete");
        let (t, _, _) = discard_prompt(&[], &s(&["a", "b"]));
        assert_eq!(t, "Delete 2 untracked files?");
    }

    #[test]
    fn op_labels() {
        assert_eq!(op_label("Stage", &s(&["dir/x.txt"])), "Stage x.txt");
        assert_eq!(op_label("Stage", &s(&["a", "b"])), "Stage 2 files");
    }

    #[test]
    fn open_commands_per_platform() {
        let p = Path::new("/repo/src/a.rs");
        let (prog, args) = open_command(OpenKind::Reveal, p, "macos");
        assert_eq!(prog, "open");
        assert_eq!(
            args,
            vec![OsString::from("-R"), OsString::from("/repo/src/a.rs")]
        );
        let (prog, args) = open_command(OpenKind::Open, p, "macos");
        assert_eq!((prog.as_str(), args.len()), ("open", 1));
        let (prog, args) = open_command(OpenKind::Reveal, p, "linux");
        assert_eq!(prog, "xdg-open");
        assert_eq!(args, vec![OsString::from("/repo/src")]);
        let (prog, args) = open_command(OpenKind::Reveal, p, "windows");
        assert_eq!(prog, "explorer");
        assert_eq!(args, vec![OsString::from("/select,/repo/src/a.rs")]);
    }
}
