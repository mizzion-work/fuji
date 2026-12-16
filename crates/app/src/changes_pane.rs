//! CONTRACT: `ChangesPane` is the right-hand detail pane when the selection
//! is the working copy (`Selection::WorkingCopy` or a
//! `Selection::File { origin: FileOrigin::WorkingCopy { .. }, .. }`):
//! staged / unstaged / conflicted file lists, the diff of the selected file
//! and the commit message box.
//!
//! * Construction: `ChangesPane::new(repo: Entity<RepoView>, window, cx)`,
//!   called while `RepoView` is still being built: do not read `repo` in
//!   `new`. It owns a [`DiffView`] created in `new`.
//! * Data: `repo.read(cx).model().status` (`git_core::status::Status`:
//!   `staged()`, `unstaged()`, `conflicted()`, `untracked()`), `op_state`
//!   (merge/rebase in progress), `current_branch()`.
//! * Events: `RepoEvent::ModelChanged` (lists changed),
//!   `RepoEvent::SelectionChanged` (selected file changed → update the
//!   `DiffView` source).
//! * Selection: `RepoView::select(sel.with_file(path, staged).unwrap())` to
//!   select a file, `sel.without_file()` to go back to the list.
//! * Writes (stage, unstage, discard, commit, amend, resolve conflicts) go
//!   through `RepoView::run_git_op*`; stage/unstage use
//!   `GitOp::new(..).refresh(RefreshScope::STATUS)`, commit uses
//!   `GitOp::undoable(..)` (default full refresh).
//! * Colours: status letters via `theme::file_state(state, cx)` plus
//!   `theme::file_state_glyph(state)` (A/M/D/R/U), never colour alone.
//!
//! The current body is a placeholder that shows counts only.

use gpui_kit::component::{ActiveTheme as _, v_flex};
use gpui_kit::{
    AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render, Styled as _,
    Subscription, Window, div,
};

use crate::diff_view::{DiffSource, DiffView};
use crate::repo_view::{FileOrigin, RepoEvent, RepoView};

pub struct ChangesPane {
    repo: Entity<RepoView>,
    diff: Entity<DiffView>,
    _subs: Vec<Subscription>,
}

impl ChangesPane {
    pub fn new(repo: Entity<RepoView>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let diff = cx.new(|cx| DiffView::new(repo.clone(), window, cx));
        let subs = vec![
            cx.subscribe(&repo, |this, rv, ev: &RepoEvent, cx| match ev {
                RepoEvent::SelectionChanged => {
                    let source = match rv.read(cx).selection().file() {
                        Some((FileOrigin::WorkingCopy { staged }, path)) => {
                            Some(DiffSource::WorkingCopy {
                                path: path.to_string(),
                                staged: *staged,
                            })
                        }
                        _ => None,
                    };
                    this.diff.update(cx, |d, cx| d.set_source(source, cx));
                    cx.notify();
                }
                RepoEvent::ModelChanged => cx.notify(),
                _ => {}
            }),
        ];
        Self {
            repo,
            diff,
            _subs: subs,
        }
    }
}

impl Render for ChangesPane {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let model = self.repo.read(cx).model();
        let s = &model.status;
        let line = format!(
            "{} staged, {} unstaged, {} conflicted",
            s.staged().len(),
            s.unstaged().len(),
            s.conflicted().len()
        );
        v_flex()
            .size_full()
            .bg(cx.theme().background)
            .child(
                div()
                    .p_3()
                    .text_sm()
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .child("Working copy"),
            )
            .child(
                div()
                    .px_3()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(line),
            )
            .child(div().flex_1().min_h_0().child(self.diff.clone()))
    }
}
