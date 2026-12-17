//! Branch and tag operations shared by the graph pane and the sidebar
//! (context menus, double-click, drag and drop). Every write goes through
//! `RepoView::run_git_op*`; nothing here touches git on the UI thread.
//!
//! [`drag`] holds drag-to-merge / drag-to-rebase: the dragged value, drop
//! target resolution, the drop menu and the git writes behind it.

pub mod drag;

use git_core::ops::{MergeMode, MergeOptions, OpOutcome};
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::notification::Notification;
use gpui_kit::{App, Context, WeakEntity, Window};

use crate::dialogs;
use crate::repo_view::{GitOp, OpContext, RepoView, Selection};

pub type Rv<'a> = &'a mut RepoView;
pub type Cx<'a, 'b> = &'a mut Context<'b, RepoView>;

fn weak(cx: &Context<RepoView>) -> WeakEntity<RepoView> {
    cx.entity().downgrade()
}

/// Runs `f` on the repo view if it still exists (dialog callbacks).
pub fn run(
    this: &WeakEntity<RepoView>,
    window: &mut Window,
    cx: &mut App,
    f: impl FnOnce(Rv, &mut Window, Cx),
) {
    this.update(cx, |rv, cx| f(rv, window, cx)).ok();
}

/// Full oids shortened for labels; names kept.
pub fn short_rev(rev: &str) -> &str {
    let hex = rev.chars().all(|c| c.is_ascii_hexdigit());
    if hex && (rev.len() == 40 || rev.len() == 64) {
        &rev[..7]
    } else {
        rev
    }
}

// ---------------------------------------------------------------------------
// Checkout

pub fn checkout_branch(rv: Rv, name: String, window: &mut Window, cx: Cx) {
    rv.run_git_op(
        GitOp::undoable(format!("Checkout {name}")),
        move |ctx| Ok(git_core::branch::checkout_branch(&ctx.repo, &name)?),
        window,
        cx,
    )
    .detach();
}

/// Creates (or reuses) the local tracking branch of `remote_branch`
/// (`origin/x`) and checks it out.
pub fn checkout_remote(rv: Rv, remote_branch: String, window: &mut Window, cx: Cx) {
    rv.run_git_op(
        GitOp::undoable(format!("Checkout {remote_branch}")),
        move |ctx| {
            git_core::branch::checkout_remote_branch(&ctx.repo, &remote_branch)?;
            Ok(())
        },
        window,
        cx,
    )
    .detach();
}

/// `rev` may be an oid, a tag or any other revision.
pub fn checkout_detached(rv: Rv, rev: String, window: &mut Window, cx: Cx) {
    let label = short_rev(&rev).to_string();
    rv.run_git_op(
        GitOp::undoable(format!("Checkout {label} (detached)")),
        move |ctx| Ok(git_core::branch::checkout_detached(&ctx.repo, &rev)?),
        window,
        cx,
    )
    .detach();
}

// ---------------------------------------------------------------------------
// Merge / rebase

/// Merges `source` (a branch or an oid) into the checked-out `current`.
pub fn merge_into_current(rv: Rv, source: String, current: String, window: &mut Window, cx: Cx) {
    let shown = short_rev(&source).to_string();
    rv.run_git_op_outcome(
        GitOp::undoable(format!("Merge {shown} into {current}")),
        move |ctx| {
            Ok(git_core::ops::merge(
                &ctx.repo,
                &source,
                &MergeOptions::default(),
            )?)
        },
        window,
        cx,
    )
    .detach();
}

/// Rebases the checked-out `current` onto `onto` (a branch or an oid).
pub fn rebase_current_onto(rv: Rv, current: String, onto: String, window: &mut Window, cx: Cx) {
    let shown = short_rev(&onto).to_string();
    rv.run_git_op_outcome(
        GitOp::undoable(format!("Rebase {current} onto {shown}")),
        move |ctx| Ok(git_core::ops::rebase(&ctx.repo, &onto)?),
        window,
        cx,
    )
    .detach();
}

/// `"Merge stopped with 2 conflicts"` and the like, for an operation that
/// did not complete (`noun` is "Merge", "Rebase", ...).
pub fn outcome_notice(noun: &str, outcome: &OpOutcome) -> Option<String> {
    match outcome {
        OpOutcome::Completed => None,
        OpOutcome::Conflicts(paths) => Some(format!(
            "{noun} stopped with {} conflict{}",
            paths.len(),
            if paths.len() == 1 { "" } else { "s" }
        )),
        OpOutcome::Stopped { reason } => Some(format!("{noun} paused: {reason}")),
    }
}

/// An undoable operation that may stop half-way: on conflicts or a pause it
/// shows [`outcome_notice`] and selects the working copy.
pub fn run_outcome(
    rv: Rv,
    label: String,
    noun: &'static str,
    f: impl FnOnce(&OpContext) -> anyhow::Result<OpOutcome> + Send + 'static,
    window: &mut Window,
    cx: Cx,
) {
    rv.run_git_op_then(
        GitOp::undoable(label.clone()),
        f,
        move |rv, outcome, window, cx| {
            if let Some(text) = outcome_notice(noun, &outcome) {
                let note = match outcome {
                    OpOutcome::Conflicts(_) => Notification::warning(format!(
                        "{text}. Resolve them, then Continue or Abort."
                    )),
                    _ => Notification::info(text),
                };
                window.push_notification(note.title(label), cx);
                rv.select(Selection::WorkingCopy, cx);
            }
            outcome
        },
        window,
        cx,
    )
    .detach();
}

/// Merges `source` into the checked-out `target` with `mode`.
pub fn merge_with_mode(
    rv: Rv,
    source: String,
    target: String,
    mode: MergeMode,
    window: &mut Window,
    cx: Cx,
) {
    let shown = short_rev(&source).to_string();
    let suffix = match mode {
        MergeMode::Default => "",
        MergeMode::NoFf => " (--no-ff)",
        MergeMode::FfOnly => " (--ff-only)",
        MergeMode::Squash => " (squash)",
    };
    run_outcome(
        rv,
        format!("Merge {shown} into {target}{suffix}"),
        "Merge",
        move |ctx| {
            let opts = MergeOptions {
                mode,
                message: None,
            };
            Ok(git_core::ops::merge(&ctx.repo, &source, &opts)?)
        },
        window,
        cx,
    );
}

// ---------------------------------------------------------------------------
// Delete

enum Deleted {
    Yes,
    NotMerged,
}

/// Asks, then deletes a local branch (offering a force delete when it is
/// not fully merged).
pub fn delete_branch(_rv: Rv, name: String, window: &mut Window, cx: Cx) {
    let this = weak(cx);
    dialogs::confirm(
        window,
        cx,
        format!("Delete branch {name}?"),
        crate::ui::keys("The branch is deleted locally. You can undo this with ⌘Z."),
        "Delete",
        true,
        move |window, cx| {
            let name = name.clone();
            let again = this.clone();
            run(&this, window, cx, move |rv, window, cx| {
                let n = name.clone();
                rv.run_git_op_then(
                    GitOp::undoable(format!("Delete branch {name}")),
                    move |ctx| match git_core::branch::delete(&ctx.repo, &n, false) {
                        Ok(()) => Ok(Deleted::Yes),
                        Err(e) if e.stderr().is_some_and(|s| s.contains("not fully merged")) => {
                            Ok(Deleted::NotMerged)
                        }
                        Err(e) => Err(e.into()),
                    },
                    move |_, result, window, cx| {
                        if let Deleted::NotMerged = result {
                            force_delete_branch(again.clone(), name.clone(), window, cx);
                        }
                    },
                    window,
                    cx,
                )
                .detach();
            });
        },
    );
}

fn force_delete_branch(
    this: WeakEntity<RepoView>,
    name: String,
    window: &mut Window,
    cx: &mut App,
) {
    dialogs::confirm(
        window,
        cx,
        format!("{name} is not fully merged"),
        crate::ui::keys(
            "Its commits are not on any other branch. Delete it anyway? You can undo this with ⌘Z.",
        ),
        "Force Delete",
        true,
        move |window, cx| {
            let name = name.clone();
            run(&this, window, cx, move |rv, window, cx| {
                rv.run_git_op(
                    GitOp::undoable(format!("Delete branch {name}")),
                    move |ctx| Ok(git_core::branch::delete(&ctx.repo, &name, true)?),
                    window,
                    cx,
                )
                .detach();
            });
        },
    );
}

/// Asks, then deletes a local tag.
pub fn delete_tag(_rv: Rv, name: String, window: &mut Window, cx: Cx) {
    let this = weak(cx);
    dialogs::confirm(
        window,
        cx,
        format!("Delete tag {name}?"),
        crate::ui::keys("The tag is deleted locally (not on remotes). You can undo this with ⌘Z."),
        "Delete",
        true,
        move |window, cx| {
            let name = name.clone();
            run(&this, window, cx, move |rv, window, cx| {
                rv.run_git_op(
                    GitOp::undoable(format!("Delete tag {name}")),
                    move |ctx| Ok(git_core::branch::delete_tag(&ctx.repo, &name)?),
                    window,
                    cx,
                )
                .detach();
            });
        },
    );
}

// ---------------------------------------------------------------------------
// Tags

/// Asks for a name (and optional message), then tags `rev`.
pub fn create_tag(_rv: Rv, rev: String, window: &mut Window, cx: Cx) {
    let this = weak(cx);
    dialogs::prompt(
        window,
        cx,
        format!("New tag at {}", short_rev(&rev)),
        vec![
            dialogs::Field::new("Name").placeholder("v1.0.0"),
            dialogs::Field::new("Message (optional, makes an annotated tag)"),
        ],
        "Create Tag",
        move |v, window, cx| {
            let (name, message, rev) = (v[0].clone(), v[1].clone(), rev.clone());
            if name.is_empty() {
                return;
            }
            run(&this, window, cx, move |rv, window, cx| {
                rv.run_git_op(
                    GitOp::undoable(format!("Create tag {name}")),
                    move |ctx| {
                        let msg = (!message.is_empty()).then_some(message.as_str());
                        Ok(git_core::branch::create_tag(&ctx.repo, &name, &rev, msg)?)
                    },
                    window,
                    cx,
                )
                .detach();
            });
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_revs_in_labels() {
        assert_eq!(short_rev(&"a".repeat(40)), "aaaaaaa");
        assert_eq!(short_rev(&"b".repeat(64)), "bbbbbbb");
        assert_eq!(short_rev("origin/main"), "origin/main");
        assert_eq!(short_rev("cafe"), "cafe");
    }

    #[test]
    fn outcome_notices() {
        assert_eq!(outcome_notice("Merge", &OpOutcome::Completed), None);
        assert_eq!(
            outcome_notice("Merge", &OpOutcome::Conflicts(vec!["a".into(), "b".into()])),
            Some("Merge stopped with 2 conflicts".into())
        );
        assert_eq!(
            outcome_notice("Rebase", &OpOutcome::Conflicts(vec!["a".into()])),
            Some("Rebase stopped with 1 conflict".into())
        );
        assert_eq!(
            outcome_notice(
                "Rebase",
                &OpOutcome::Stopped {
                    reason: "edit".into()
                }
            ),
            Some("Rebase paused: edit".into())
        );
    }
}
