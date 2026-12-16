//! CONTRACT: `GraphPane` is the centre pane of a repository tab: the commit
//! graph / history list.
//!
//! * Construction: `GraphPane::new(repo: Entity<RepoView>, window, cx)`,
//!   called by `RepoView::new` while `RepoView` is still being built: do not
//!   read `repo` in `new`; data arrives with the first
//!   `RepoEvent::ModelChanged`.
//! * Data: `repo.read(cx).model()`: `commits: Vec<git_core::log::Commit>`
//!   (newest first, stashes included), `graph: git_core::graph::Graph`
//!   (`rows[i]` belongs to `commits[i]`, `max_lanes`), `commit_row(&oid)`,
//!   `head_oid()`, `history_complete()`, `selection`. Call
//!   `RepoView::load_more_commits` when the user scrolls near the end.
//! * Events it must handle (`cx.subscribe(&repo, ..)`):
//!   `RepoEvent::ModelChanged` (rebuild rows), `RepoEvent::SelectionChanged`
//!   (re-highlight), `RepoEvent::Reveal(oid)` (scroll `oid` into view; same as
//!   [`GraphPane::reveal`]).
//! * Selection it sets: `RepoView::select(Selection::Commit(oid))`,
//!   `Selection::Commits(vec)` for ⌘/⇧-click, `Selection::WorkingCopy` for the
//!   "uncommitted changes" row, `Selection::Stash { index, oid }` for stashes.
//! * Writes (cherry-pick, revert, reset, branch/tag here, …) go through
//!   `RepoView::run_git_op*`; never call git on the UI thread.
//! * Colours: lanes via `theme::lane(ix, cx)`; never red-vs-green only.
//! * Public API other code relies on: `new`, `reveal`. Keep both.
//!
//! The current body is a placeholder list (no lanes) so the shell is usable.

use git_core::Oid;
use gpui_kit::component::{ActiveTheme as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, ClickEvent, Context, Entity, FocusHandle, Focusable, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, ScrollStrategy, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, UniformListScrollHandle, Window,
    div, px, uniform_list,
};

use crate::actions::{SelectNext, SelectPrevious};
use crate::repo_view::{RepoEvent, RepoView, Selection};
use crate::theme;

pub struct GraphPane {
    repo: Entity<RepoView>,
    scroll: UniformListScrollHandle,
    focus_handle: FocusHandle,
    _subs: Vec<Subscription>,
}

impl Focusable for GraphPane {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl GraphPane {
    pub fn new(repo: Entity<RepoView>, _window: &mut Window, cx: &mut Context<Self>) -> Self {
        let subs = vec![cx.subscribe(&repo, |this, _, ev: &RepoEvent, cx| match ev {
            RepoEvent::ModelChanged | RepoEvent::SelectionChanged => cx.notify(),
            RepoEvent::Reveal(oid) => this.reveal(oid.clone(), cx),
            _ => {}
        })];
        Self {
            repo,
            scroll: UniformListScrollHandle::new(),
            focus_handle: cx.focus_handle(),
            _subs: subs,
        }
    }

    /// Scrolls `oid` into view (no-op when it is not loaded).
    pub fn reveal(&mut self, oid: Oid, cx: &mut Context<Self>) {
        if let Some(row) = self.repo.read(cx).model().commit_row(&oid) {
            // Row 0 is the working-copy row.
            self.scroll.scroll_to_item(row + 1, ScrollStrategy::Center);
            cx.notify();
        }
    }

    fn select_row(&mut self, ix: usize, cx: &mut Context<Self>) {
        let sel = if ix == 0 {
            Selection::WorkingCopy
        } else {
            match self.repo.read(cx).model().commits.get(ix - 1) {
                Some(c) => Selection::Commit(c.oid.clone()),
                None => return,
            }
        };
        self.repo.update(cx, |rv, cx| rv.select(sel, cx));
        self.scroll.scroll_to_item(ix, ScrollStrategy::Top);
    }

    fn selected_row(&self, cx: &App) -> Option<usize> {
        let model = self.repo.read(cx).model();
        match &model.selection {
            s if s.is_working_copy() => Some(0),
            s => s.commit().and_then(|o| model.commit_row(o)).map(|r| r + 1),
        }
    }

    fn step(&mut self, delta: isize, cx: &mut Context<Self>) {
        let count = self.repo.read(cx).model().commits.len() + 1;
        let next = match self.selected_row(cx) {
            Some(ix) => (ix as isize + delta).clamp(0, count as isize - 1) as usize,
            None => 0,
        };
        self.select_row(next, cx);
    }

    fn render_row(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let model = self.repo.read(cx).model();
        let theme = cx.theme();
        let selected = self.selected_row(cx) == Some(ix);
        let (dot, text, meta): (gpui_kit::Hsla, SharedString, SharedString) = if ix == 0 {
            let n = model.status.entries.len();
            (
                theme::modified(cx),
                "Uncommitted changes".into(),
                format!("{n} changed").into(),
            )
        } else {
            let c = &model.commits[ix - 1];
            let lane = model.graph.rows.get(ix - 1).map(|r| r.color).unwrap_or(0);
            (
                theme::lane(lane, cx),
                c.subject.clone().into(),
                format!("{}  {}", c.oid.short(), c.author.name).into(),
            )
        };
        h_flex()
            .id(("graph-row", ix))
            .h(px(26.))
            .px_2()
            .gap_2()
            .text_sm()
            .when(selected, |d| d.bg(theme.list_active))
            .child(div().size(px(8.)).rounded_full().bg(dot))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(text),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(meta),
            )
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                window.focus(&this.focus_handle, cx);
                this.select_row(ix, cx);
            }))
            .into_any_element()
    }
}

impl Render for GraphPane {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let model = self.repo.read(cx).model();
        let count = model.commits.len() + 1;
        let more = !model.history_complete();
        v_flex()
            .key_context("GraphPane")
            .track_focus(&self.focus_handle)
            .size_full()
            .bg(cx.theme().background)
            .on_action(cx.listener(|this, _: &SelectPrevious, _, cx| this.step(-1, cx)))
            .on_action(cx.listener(|this, _: &SelectNext, _, cx| this.step(1, cx)))
            .child(
                uniform_list(
                    "graph-rows",
                    count,
                    cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                        if more && range.end + 50 >= count {
                            let repo = this.repo.clone();
                            cx.defer(move |cx| repo.update(cx, |rv, cx| rv.load_more_commits(cx)));
                        }
                        range.map(|ix| this.render_row(ix, cx)).collect::<Vec<_>>()
                    }),
                )
                .flex_1()
                .track_scroll(&self.scroll),
            )
    }
}
