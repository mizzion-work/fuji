//! CONTRACT: `CommitDetails` is the right-hand detail pane when the selection
//! is a commit or stash (`Selection::Commit(oid)`, `Selection::Stash { .. }`
//! or `Selection::File { origin: FileOrigin::Commit(_) | FileOrigin::Stash { .. }, .. }`):
//! header (subject, message, author, dates, parents, refs), changed files and
//! the diff of the selected file.
//!
//! * Construction: `CommitDetails::new(repo: Entity<RepoView>, window, cx)`,
//!   called while `RepoView` is still being built: do not read `repo` in
//!   `new`. It owns a [`DiffView`] created in `new`.
//! * Data: `repo.read(cx).selection().detail()` gives
//!   `DetailKind::Commit { oid, file }`. Load the full commit in the
//!   background with `git_core::log::commit_details(repo, oid.as_str())`
//!   (`cx.background_spawn`, apply with `entity.update`); cheap fields are in
//!   `model().commit(&oid)`.
//! * Events: `RepoEvent::SelectionChanged` (reload when the oid changed,
//!   update the `DiffView` when only the file changed),
//!   `RepoEvent::ModelChanged` (refs labels may change).
//! * Selection: clicking a file selects
//!   `sel.with_file(path, false)`; clicking a parent oid calls
//!   `RepoView::reveal(parent)`.
//! * Writes (cherry-pick, revert, checkout file from commit, …) go through
//!   `RepoView::run_git_op*`.
//! * Colours: change letters via `theme::change_status(status, cx)` with
//!   `ChangeStatus::letter()`.
//!
//! The current body is a placeholder showing the subject only.

use gpui_kit::component::{ActiveTheme as _, v_flex};
use gpui_kit::{
    AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render, Styled as _,
    Subscription, Window, div,
};

use crate::diff_view::{DiffSource, DiffView};
use crate::model::DetailKind;
use crate::repo_view::{FileOrigin, RepoEvent, RepoView, Selection};

pub struct CommitDetails {
    repo: Entity<RepoView>,
    diff: Entity<DiffView>,
    _subs: Vec<Subscription>,
}

impl CommitDetails {
    pub fn new(repo: Entity<RepoView>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let diff = cx.new(|cx| DiffView::new(repo.clone(), window, cx));
        let subs = vec![
            cx.subscribe(&repo, |this, rv, ev: &RepoEvent, cx| match ev {
                RepoEvent::SelectionChanged => {
                    let sel = rv.read(cx).selection().clone();
                    let source = match (&sel, sel.detail()) {
                        (Selection::Stash { index, .. }, _) => Some(DiffSource::Stash {
                            index: *index,
                            path: None,
                        }),
                        (
                            Selection::File {
                                origin: FileOrigin::Stash { index, .. },
                                path,
                            },
                            _,
                        ) => Some(DiffSource::Stash {
                            index: *index,
                            path: Some(path.clone()),
                        }),
                        (_, DetailKind::Commit { oid, file }) => {
                            Some(DiffSource::Commit { oid, path: file })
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

impl Render for CommitDetails {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let model = self.repo.read(cx).model();
        let (title, meta) = match model.selection.commit().and_then(|o| model.commit(o)) {
            Some(c) => (
                c.subject.clone(),
                format!("{}  {}", c.oid.short(), c.author.name),
            ),
            None => ("Commit".to_string(), String::new()),
        };
        v_flex()
            .size_full()
            .bg(cx.theme().background)
            .child(
                div()
                    .p_3()
                    .text_sm()
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .child(title),
            )
            .child(
                div()
                    .px_3()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(meta),
            )
            .child(div().flex_1().min_h_0().child(self.diff.clone()))
    }
}
