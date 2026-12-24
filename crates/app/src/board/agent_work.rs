//! Reviewing and landing agents' work without leaving Fuji:
//!
//! * [`WorktreeBoard::land_at`]: the land dialog for one worktree (the live
//!   diff's Land… button), on fresh board data.
//! * [`WorktreeBoard::offer_conflict_fix`]: when landing stops on
//!   conflicts, resolve them here (a rebase in the worktree, opened in a tab
//!   with the conflict tools) or ask the agent to rebase.
//! * [`WorktreeBoard::compare`]: two worktrees' branches side by side in a
//!   diff window, to pick the better attempt at the same task.
//! * [`WorktreeBoard::send_review`]: the review (verdict, line comments)
//!   straight to the agent working in the worktree.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use git_core::Oid;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::{
    App, AppContext as _, Context, ParentElement as _, SharedString, Styled as _, Window, div, px,
};

use super::WorktreeBoard;
use super::logic::{self, Row};
use crate::diff_focus::Snapshot;
use crate::diff_view::DiffSource;

fn same_dir(a: &Path, b: &Path) -> bool {
    let c = |p: &Path| git_core::cli::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    c(a) == c(b)
}

/// The message that asks an agent to rebase its branch and fix conflicts.
pub fn rebase_request(branch: &str, base: &str, paths: &[String]) -> String {
    format!(
        "Landing {branch} on {base} stopped: it conflicts with {base} in {}.\n\
         Rebase {branch} onto {base}, resolve the conflicts keeping both sides' intent, \
         run the tests, and commit. Tell me when it rebases cleanly.",
        paths.join(", ")
    )
}

/// What a comparison window says it shows.
pub fn compare_subject(old: &str, new: &str, dirty: &[(String, usize)]) -> String {
    let mut s = format!("− {old}  + {new}: committed work only");
    for (key, n) in dirty {
        s.push_str(&format!(
            "; {key} has {n} uncommitted change{}",
            if *n == 1 { "" } else { "s" }
        ));
    }
    s
}

impl WorktreeBoard {
    /// Reloads the board, then opens the land dialog for the worktree at
    /// `path` (whatever is selected or marked).
    pub(crate) fn land_at(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.pending_land = Some(path);
        self.reload(cx);
    }

    /// After a load: the land dialog [`Self::land_at`] asked for.
    pub(super) fn open_pending_land(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.pending_land.take() else {
            return;
        };
        let rows: Vec<Row> = self
            .rows()
            .into_iter()
            .filter(|r| {
                r.entry
                    .as_ref()
                    .is_some_and(|e| same_dir(&e.worktree.path, &path))
            })
            .collect();
        if rows.is_empty() {
            self.notify_error(
                "Nothing to land",
                format!(
                    "{} isn't a linked worktree of this repository, so it can't land on {}.",
                    path.display(),
                    self.base_name()
                ),
                cx,
            );
            return;
        }
        let handle = self.window;
        let pane = cx.entity().downgrade();
        cx.defer(move |cx| {
            handle
                .update(cx, |_, window, cx| {
                    pane.update(cx, |b, cx| b.open_land_rows(rows, window, cx))
                        .ok();
                })
                .ok();
        });
    }

    // ------------------------------------------------------- conflicts

    /// Landing `key` stopped on conflicts in `paths`: offers to resolve
    /// them here or to ask the agent. Nothing changes until a button.
    pub(super) fn offer_conflict_fix(
        &mut self,
        key: String,
        paths: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        let base = self.base_name();
        let Some(path) = self.entry(&key).map(|e| e.worktree.path.clone()) else {
            self.notify_error(
                &format!("{key} conflicts with {base}"),
                format!("Nothing changed. Conflicts in {}.", paths.join(", ")),
                cx,
            );
            return;
        };
        let handle = self.window;
        let pane = cx.entity().downgrade();
        cx.defer(move |cx| {
            handle
                .update(cx, |_, window, cx| {
                    conflict_dialog(window, cx, key, base, path, paths, pane);
                })
                .ok();
        });
    }

    /// Starts a rebase of the worktree's branch onto the base, which stops
    /// on the conflicts, and opens the worktree in a tab to resolve them.
    fn resolve_here(&mut self, key: String, path: PathBuf, cx: &mut Context<Self>) {
        let base = self.base_name();
        self.busy = Some(format!("Rebasing {key} onto {base}…").into());
        cx.notify();
        let onto = base.clone();
        let dir = path.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    let repo = git_core::Repo::open(&dir)?;
                    git_core::ops::rebase(&repo, &onto)
                })
                .await;
            this.update(cx, |this, cx| {
                this.busy = None;
                match result {
                    Ok(git_core::ops::OpOutcome::Conflicts(_)) => {
                        this.notify_info(
                            format!(
                                "{key} is rebasing onto {base} in its own tab. Resolve the conflicts \
                                 there (Resolve Conflicts in the status bar), continue, then land again."
                            ),
                            cx,
                        );
                        this.repo_view
                            .update(cx, |rv, cx| rv.open_repository(path, cx));
                    }
                    Ok(git_core::ops::OpOutcome::Completed) => this.notify_info(
                        format!("{key} rebased onto {base} cleanly. Land it again."),
                        cx,
                    ),
                    Ok(git_core::ops::OpOutcome::Stopped { reason }) => {
                        this.repo_view
                            .update(cx, |rv, cx| rv.open_repository(path, cx));
                        this.notify_error(&format!("Rebase of {key} stopped"), reason, cx);
                    }
                    Err(e) => {
                        this.notify_error(&format!("Couldn't rebase {key}"), e.to_string(), cx)
                    }
                }
                this.reload(cx);
            })
            .ok();
        })
        .detach();
    }

    fn ask_agent_to_rebase(
        &mut self,
        key: String,
        path: PathBuf,
        paths: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = rebase_request(&key, &self.base_name(), &paths);
        let note = self
            .repo_view
            .update(cx, |rv, cx| rv.send_to_agent(&path, &text, window, cx));
        self.notify_info(note, cx);
    }

    // --------------------------------------------------------- compare

    /// Opens a diff window between the two marked worktrees' branches.
    pub(crate) fn compare(&mut self, cx: &mut Context<Self>) {
        let targets = self.targets();
        let live: Vec<(String, Option<String>, usize)> = targets
            .iter()
            .filter_map(|r| {
                let e = r.entry.as_ref()?;
                Some((r.key.clone(), e.worktree.head.clone(), e.dirty()))
            })
            .collect();
        let [(a, Some(head_a), dirty_a), (b, Some(head_b), dirty_b)] = live.as_slice() else {
            self.notify_error(
                "Pick two worktrees",
                if cfg!(target_os = "macos") {
                    "Mark two worktrees with X (or ⌘-click), then Compare.".into()
                } else {
                    "Mark two worktrees with X (or Ctrl-click), then Compare.".into()
                },
                cx,
            );
            return;
        };
        let (a, b) = (a.clone(), b.clone());
        let (head_a, head_b) = (Oid::from(head_a.as_str()), Oid::from(head_b.as_str()));
        let dirty: Vec<(String, usize)> = [(a.clone(), *dirty_a), (b.clone(), *dirty_b)]
            .into_iter()
            .filter(|(_, n)| *n > 0)
            .collect();
        let repo = self.repo_view.read(cx).repo().clone();
        let rv = self.repo_view.clone();
        let (from, to) = (head_a.clone(), head_b.clone());
        cx.spawn(async move |this, cx| {
            let files = cx
                .background_spawn(async move {
                    crate::commit_details::load_range(&repo, Some(&from), &to)
                })
                .await;
            this.update(cx, |this, cx| match files {
                Ok(files) if files.is_empty() => {
                    this.notify_info(format!("{a} and {b} have the same committed content."), cx)
                }
                Ok(files) => {
                    let range = |path: Option<String>| DiffSource::Range {
                        from: Some(head_a.clone()),
                        to: head_b.clone(),
                        path,
                    };
                    let snapshot = Snapshot {
                        context_id: format!("{a} ↔ {b}"),
                        context_subject: compare_subject(&a, &b, &dirty),
                        sources: files.iter().map(|f| range(Some(f.path.clone()))).collect(),
                        files,
                        whole: Some(range(None)),
                        selected: None,
                    };
                    cx.defer(move |cx| crate::diff_focus::open_window(rv, snapshot, cx));
                }
                Err(e) => this.notify_error("Couldn't compare", e.to_string(), cx),
            })
            .ok();
        })
        .detach();
    }

    // ---------------------------------------------------------- review

    /// Sends the selected worktree's review (verdict and open comments) to
    /// the agent working in it; the clipboard when none runs in Fuji.
    pub(crate) fn send_review(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.selected_row().filter(|r| r.entry.is_some()) else {
            return;
        };
        let Some(path) = row.entry.as_ref().map(|e| e.worktree.path.clone()) else {
            return;
        };
        let text = logic::review_prompt(
            &row.key,
            &self.base_name(),
            self.data.item(&row.key),
            row.head(),
        );
        let note = self
            .repo_view
            .update(cx, |rv, cx| rv.send_to_agent(&path, &text, window, cx));
        self.notify_info(note, cx);
    }
}

/// Landing stopped on conflicts: resolve here, ask the agent, or leave it.
fn conflict_dialog(
    window: &mut Window,
    cx: &mut App,
    key: String,
    base: String,
    path: PathBuf,
    paths: Vec<String>,
    pane: gpui_kit::WeakEntity<WorktreeBoard>,
) {
    let done = Rc::new(Cell::new(false));
    let title: SharedString = format!("{key} conflicts with {base}").into();
    window.open_dialog(cx, move |dialog, _window, cx| {
        let muted = cx.theme().muted_foreground;
        let here = {
            let (pane, key, path, done) = (pane.clone(), key.clone(), path.clone(), done.clone());
            move |window: &mut Window, cx: &mut App| {
                if done.replace(true) {
                    return;
                }
                window.close_dialog(cx);
                pane.update(cx, |b, cx| b.resolve_here(key.clone(), path.clone(), cx))
                    .ok();
            }
        };
        let ask = {
            let (pane, key, path, paths, done) = (
                pane.clone(),
                key.clone(),
                path.clone(),
                paths.clone(),
                done.clone(),
            );
            move |window: &mut Window, cx: &mut App| {
                if done.replace(true) {
                    return;
                }
                window.close_dialog(cx);
                pane.update(cx, |b, cx| {
                    b.ask_agent_to_rebase(key.clone(), path.clone(), paths.clone(), window, cx)
                })
                .ok();
            }
        };
        dialog
            .title(title.clone())
            .w(px(560.))
            .child(
                v_flex()
                    .gap_2()
                    .text_sm()
                    .child(div().child(format!(
                        "Nothing was landed. These files conflict with {base}:"
                    )))
                    .child(
                        v_flex()
                            .gap_0p5()
                            .children(paths.iter().map(|p| div().child(format!("• {p}")))),
                    )
                    .child(div().text_xs().text_color(muted).child(format!(
                        "Resolve here starts a rebase of {key} onto {base} in its worktree and \
                         opens it in a tab with the conflict tools. It rewrites the agent's \
                         branch: stop the agent first. Ask the agent sends it the files to fix."
                    ))),
            )
            .footer(
                h_flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("conflict-cancel")
                            .label("Not now")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("conflict-ask")
                            .label("Ask the agent")
                            .on_click(move |_, window, cx| ask(window, cx)),
                    )
                    .child(
                        Button::new("conflict-here")
                            .primary()
                            .label("Resolve here")
                            .on_click(move |_, window, cx| here(window, cx)),
                    ),
            )
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rebase_request_names_branch_base_and_files() {
        let m = rebase_request("agent-1", "main", &["a.rs".into(), "b.rs".into()]);
        assert!(m.starts_with("Landing agent-1 on main stopped"));
        assert!(m.contains("in a.rs, b.rs."));
        assert!(m.contains("Rebase agent-1 onto main"));
    }

    #[test]
    fn compare_subject_mentions_uncommitted_work() {
        assert_eq!(
            compare_subject("a", "b", &[]),
            "− a  + b: committed work only"
        );
        assert_eq!(
            compare_subject("a", "b", &[("b".into(), 1), ("a".into(), 3)]),
            "− a  + b: committed work only; b has 1 uncommitted change; a has 3 uncommitted changes"
        );
    }
}
