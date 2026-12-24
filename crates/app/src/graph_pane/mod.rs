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
//! * Drag and drop: local / remote branch pills are drag sources
//!   (`branch_ops::drag::BranchDrag`); pills and commit rows are drop
//!   targets. A drop opens the drag-action menu at the pointer.
//! * Persistence: toolbar toggles and column widths are read from and
//!   written to `state::ui_prefs` (`UiPrefs::graph`).
//!
//! # Structure
//!
//! * `rows.rs`: display rows (working-copy row + commits), ref pills, dates.
//! * `query.rs`: toolbar toggles and the search box → `git log` options; the
//!   pane's own log when the view is not the default one; paging.
//! * `selection.rs`: click / ⌘-click / ⇧-click / ↑↓ selection logic.
//! * `paint.rs`: lane geometry and painting of one row's graph cell.
//! * `ops.rs`: context menus and the git writes behind them.
//!
//! With the default toggles and no search the pane shows the model's log
//! (layout computed with it on the background executor). Otherwise it runs
//! its own `git log` (+ layout) in the background and keeps it in
//! [`LogData`]. Search results are a flat list without the graph column. Only
//! visible rows are built (`uniform_list`); each paints its own graph cell.

pub(crate) mod motion;
mod ops;
pub(crate) mod paint;
mod query;
mod rows;
mod selection;

use std::collections::{HashMap, HashSet};
use std::hash::{Hash as _, Hasher as _};
use std::sync::Arc;

use git_core::Oid;
use git_core::graph::Graph;
use git_core::log::Commit;
use git_core::refs::HeadState;
use gpui_kit::component::button::{Button, ButtonGroup};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Icon, Selectable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, AppContext as _, ClickEvent, ClipboardItem, Context, Entity, FocusHandle,
    Focusable, FontWeight, InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement as _, Render, ScrollStrategy,
    SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Task,
    UniformListScrollHandle, WeakEntity, Window, canvas, div, px, uniform_list,
    TestSupportExt as _,
};

use crate::actions::{SelectNext, SelectPrevious};
use crate::branch_ops::drag::{self, BranchDrag, DropMenu, DropTarget};
use crate::icons::IconName;
use crate::model::RepoModel;
use crate::repo_view::{RepoEvent, RepoView, Selection};
use crate::theme;
use crate::ui::GraphChipFill;
use paint::{Colors, NodeStyle, ROW_H, RowGraph, WcLink};
use query::{LogData, Query, RevealStep, ViewOptions};
use rows::{Pill, PillKind, RowKind, RowMap};
use selection::{ClickMode, MultiSelect};

/// Delay between typing in the search box and running the search.
const SEARCH_DEBOUNCE: std::time::Duration = std::time::Duration::from_millis(250);
/// Selections larger than this are checked through a hash set while drawing.
const SET_THRESHOLD: usize = 32;
/// Graph column width when the user has not resized it: up to this many lanes.
const AUTO_GRAPH_LANES: usize = 14;
/// The Description column never gets narrower than this while another column
/// can still give up width.
const DESC_MIN: f32 = 280.;
/// How far each column may be squeezed for the Description column, in the
/// order they give way. Past that, SHA, Date and Author are hidden in turn.
const REFS_MIN: f32 = 96.;
const GRAPH_MIN_LANES: usize = 3;
const AUTHOR_MIN: f32 = 96.;
const DATE_MIN: f32 = 80.;
/// Room in a row that no column owns (the scrollbar gutter).
const ROW_SLACK: f32 = 12.;

// ---------------------------------------------------------------------------
// Columns

/// A resizable column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Col {
    Refs,
    Graph,
    Author,
    Date,
    Sha,
}

/// Column widths in pixels. The subject column takes the rest.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Columns {
    /// The Branch / Tag column left of the graph.
    refs: f32,
    /// `None`: fit the widest graph (up to [`AUTO_GRAPH_LANES`]).
    graph: Option<f32>,
    author: f32,
    date: f32,
    sha: f32,
}

impl Default for Columns {
    fn default() -> Self {
        Self {
            refs: 190.,
            graph: None,
            author: 156.,
            date: 110.,
            sha: 72.,
        }
    }
}

impl Columns {
    fn width(&self, col: Col, max_lanes: usize) -> f32 {
        match col {
            Col::Refs => self.refs,
            Col::Graph => self
                .graph
                .unwrap_or_else(|| paint::graph_width(max_lanes.min(AUTO_GRAPH_LANES))),
            Col::Author => self.author,
            Col::Date => self.date,
            Col::Sha => self.sha,
        }
    }

    /// Applies a drag of `dx` pixels to a column that was `start` wide. The
    /// graph's and the refs column's handles are on their right edge; the
    /// others' on their left edge.
    fn resize(&mut self, col: Col, start: f32, dx: f32) {
        match col {
            Col::Refs => self.refs = (start + dx).clamp(70., 420.),
            Col::Graph => self.graph = Some((start + dx).clamp(24., 800.)),
            Col::Author => self.author = (start - dx).clamp(50., 400.),
            Col::Date => self.date = (start - dx).clamp(60., 300.),
            Col::Sha => self.sha = (start - dx).clamp(50., 200.),
        }
    }
}

impl Columns {
    /// The widths to draw in a pane `pane_w` wide. When the Description column
    /// would be narrower than [`DESC_MIN`], Branch / Tag gives up width first,
    /// then the graph, then Author and Date. The graph width comes back
    /// resolved. A `pane_w` of 0 (not measured yet) changes nothing.
    fn fit(&self, pane_w: f32, max_lanes: usize, show_graph: bool) -> Columns {
        let graph = self.width(Col::Graph, max_lanes);
        let mut out = Columns {
            graph: Some(graph),
            ..*self
        };
        if pane_w <= 0. {
            return out;
        }
        let used = |c: &Columns| {
            c.refs
                + if show_graph {
                    c.graph.unwrap_or(0.)
                } else {
                    0.
                }
                + c.author
                + c.date
                + c.sha
        };
        let mut short = DESC_MIN - (pane_w - ROW_SLACK - used(&out));
        let give = |w: &mut f32, min: f32, short: &mut f32| {
            if *short > 0. && *w > min {
                let d = (*w - min).min(*short);
                *w -= d;
                *short -= d;
            }
        };
        give(&mut out.refs, REFS_MIN, &mut short);
        if show_graph {
            let mut g = graph;
            give(
                &mut g,
                paint::graph_width(GRAPH_MIN_LANES).min(graph),
                &mut short,
            );
            out.graph = Some(g);
        }
        give(&mut out.author, AUTHOR_MIN, &mut short);
        give(&mut out.date, DATE_MIN, &mut short);
        // Still short: hide SHA, then Date, then Author (a width of 0).
        for w in [&mut out.sha, &mut out.date, &mut out.author] {
            if short > 0. {
                short -= *w;
                *w = 0.;
            }
        }
        out
    }

    fn from_prefs(p: &crate::state::GraphPrefs) -> Self {
        Self {
            refs: p.refs_width,
            graph: p.graph_width,
            author: p.author_width,
            date: p.date_width,
            sha: p.sha_width,
        }
    }

    fn store(&self, p: &mut crate::state::GraphPrefs) {
        p.refs_width = self.refs;
        p.graph_width = self.graph;
        p.author_width = self.author;
        p.date_width = self.date;
        p.sha_width = self.sha;
    }
}

impl ViewOptions {
    fn from_prefs(p: &crate::state::GraphPrefs) -> Self {
        Self {
            show_remotes: p.show_remotes,
            show_tags: p.show_tags,
            show_stashes: p.show_stashes,
            current_branch_only: p.current_branch_only,
        }
    }

    fn store(&self, p: &mut crate::state::GraphPrefs) {
        p.show_remotes = self.show_remotes;
        p.show_tags = self.show_tags;
        p.show_stashes = self.show_stashes;
        p.current_branch_only = self.current_branch_only;
    }
}

/// The drop target of a commit row: the commit and the branches on it.
fn commit_drop_target(c: &Commit) -> DropTarget {
    let names = |kind: git_core::log::RefKind| {
        c.refs
            .iter()
            .filter(|r| r.kind == kind)
            .map(|r| r.name.clone())
            .collect::<Vec<_>>()
    };
    DropTarget::Commit {
        oid: c.oid.clone(),
        branches: names(git_core::log::RefKind::LocalBranch),
        remotes: names(git_core::log::RefKind::RemoteBranch),
    }
}

/// What dragging a pill carries, and where dropping on it lands.
fn pill_drag(pill: &Pill, oid: &Oid) -> Option<(BranchDrag, DropTarget)> {
    let remote = match pill.kind {
        PillKind::Branch { .. } => false,
        PillKind::Remote => true,
        _ => return None,
    };
    let tip = Some(oid.clone());
    let drag = if remote {
        BranchDrag::remote(pill.name.clone(), tip)
    } else {
        BranchDrag::local(pill.name.clone(), tip)
    };
    let target = DropTarget::Branch {
        name: pill.name.clone(),
        remote,
    };
    Some((drag, target))
}

#[derive(Debug, Clone, Copy)]
struct Resize {
    col: Col,
    start_x: f32,
    start_w: f32,
}

/// Cheap fingerprint of what the pane's own log depends on (refs, stashes,
/// the model's commit list), to reload it only when history changed.
fn fingerprint(model: &RepoModel) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    model.commits.len().hash(&mut h);
    model.commits.first().map(|c| c.oid.as_str()).hash(&mut h);
    if let Some(refs) = &model.refs {
        match &refs.head {
            HeadState::Branch(b) => ("b", b.as_str()).hash(&mut h),
            HeadState::Detached(o) => ("d", o.as_str()).hash(&mut h),
            HeadState::Unborn(b) => ("u", b.as_str()).hash(&mut h),
        }
        for b in &refs.branches {
            (&b.name, b.oid.as_str()).hash(&mut h);
        }
        for r in &refs.remotes {
            for b in &r.branches {
                (&b.full_name, b.oid.as_str()).hash(&mut h);
            }
        }
        for t in &refs.tags {
            (&t.name, t.oid.as_str()).hash(&mut h);
        }
        for s in &refs.stashes {
            s.oid.as_str().hash(&mut h);
        }
    }
    h.finish()
}

// ---------------------------------------------------------------------------
// What is shown

/// The list currently shown: the model's log or the pane's own.
struct Shown<'a> {
    commits: &'a [Commit],
    graph: &'a Graph,
    own_rows: Option<&'a HashMap<Oid, usize>>,
    model: &'a RepoModel,
    /// Search results: flat list, no graph column, no working-copy row.
    search: bool,
    complete: bool,
    map: RowMap,
}

impl Shown<'_> {
    fn find(&self, oid: &Oid) -> Option<usize> {
        match self.own_rows {
            Some(rows) => rows.get(oid).copied(),
            None => self.model.commit_row(oid),
        }
    }

    fn head_row(&self) -> Option<usize> {
        self.model.head_oid().and_then(|h| self.find(&h))
    }

    fn multi(&self, anchor: Option<&Oid>) -> MultiSelect {
        selection::from_selection(&self.model.selection, anchor, |o| self.find(o))
    }

    /// The display row the keyboard continues from.
    fn focused_row(&self, anchor: Option<&Oid>) -> Option<usize> {
        if self.map.working_copy && self.model.selection.is_working_copy() {
            return Some(0);
        }
        self.multi(anchor).focused().map(|i| self.map.row_of(i))
    }

    fn target(&self, i: usize) -> ops::CommitTarget {
        let c = &self.commits[i];
        ops::CommitTarget {
            oid: c.oid.clone(),
            subject: c.subject.clone(),
            stash: rows::commit_stash_index(&c.refs),
            branches: c
                .refs
                .iter()
                .filter(|r| r.kind == git_core::log::RefKind::LocalBranch)
                .map(|r| r.name.clone())
                .collect(),
        }
    }
}

/// What a context menu acts on.
enum MenuTargets {
    One(ops::CommitTarget),
    /// Oldest first.
    Many(Vec<ops::CommitTarget>),
}

// ---------------------------------------------------------------------------
// The pane

pub struct GraphPane {
    repo: Entity<RepoView>,
    scroll: UniformListScrollHandle,
    focus_handle: FocusHandle,
    search: Entity<InputState>,
    /// The parsed search box (applied after a short debounce).
    query: Query,
    view: ViewOptions,
    /// The pane's own log (non-default view or a search).
    own: Option<Arc<LogData>>,
    own_limit: usize,
    own_loading: bool,
    own_error: Option<SharedString>,
    load_seq: u64,
    model_fingerprint: u64,
    /// Lanes drawing in, new commits arriving.
    motion: motion::GraphMotion,
    /// Where a ⇧-range starts.
    anchor: Option<Oid>,
    /// A `Reveal` waiting for more history to load.
    pending_reveal: Option<Oid>,
    columns: Columns,
    /// `columns` fitted to the pane's width; what gets drawn.
    fitted: Columns,
    /// The pane's width as of the last frame (0 before the first).
    pane_w: std::rc::Rc<std::cell::Cell<f32>>,
    resizing: Option<Resize>,
    /// The menu of a branch dropped on this pane.
    drop_menu: Option<DropMenu>,
    _load_task: Option<Task<()>>,
    _debounce: Option<Task<()>>,
    /// Signature badges (Settings ▸ Git ▸ Verify commit signatures).
    sig_on: bool,
    sigs: crate::signatures::SigCache,
    _sig_task: Option<Task<()>>,
    _subs: Vec<Subscription>,
}

impl Focusable for GraphPane {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl GraphPane {
    pub fn new(repo: Entity<RepoView>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| {
            InputState::new(window, cx).placeholder(crate::ui::keys("Search commits  (⌘F)   author:  sha:  path:"))
        });
        let subs = vec![
            // Settings ▸ Graph changes the same toggles as the toolbar.
            cx.observe_global::<crate::state::UiPrefsStore>(|this, cx| {
                let view = ViewOptions::from_prefs(&crate::state::ui_prefs(cx).graph);
                this.set_view(view, cx);
                let sig_on = crate::signatures::enabled(cx);
                if sig_on != this.sig_on {
                    this.sig_on = sig_on;
                    this.sigs.clear();
                    this._sig_task = None;
                    cx.notify();
                }
            }),
            cx.subscribe_in(
                &repo,
                window,
                |this, _, ev: &RepoEvent, window, cx| match ev {
                    RepoEvent::ModelChanged => this.on_model_changed(cx),
                    RepoEvent::SelectionChanged => cx.notify(),
                    RepoEvent::Reveal(oid) => this.reveal_in(oid.clone(), window, cx),
                    _ => {}
                },
            ),
            cx.subscribe_in(
                &search,
                window,
                |this, _, ev: &InputEvent, window, cx| match ev {
                    InputEvent::Change => this.schedule_search(cx),
                    InputEvent::PressEnter { .. } => {
                        this.apply_search(cx);
                        window.focus(&this.focus_handle, cx);
                    }
                    _ => {}
                },
            ),
        ];
        let prefs = crate::state::ui_prefs(cx).graph;
        Self {
            repo,
            scroll: UniformListScrollHandle::new(),
            focus_handle: cx.focus_handle(),
            search,
            query: Query::default(),
            view: ViewOptions::from_prefs(&prefs),
            own: None,
            own_limit: query::page(cx),
            own_loading: false,
            own_error: None,
            load_seq: 0,
            model_fingerprint: 0,
            motion: motion::GraphMotion::default(),
            anchor: None,
            pending_reveal: None,
            columns: Columns::from_prefs(&prefs),
            fitted: Columns::from_prefs(&prefs),
            pane_w: Default::default(),
            resizing: None,
            drop_menu: None,
            _load_task: None,
            _debounce: None,
            sig_on: prefs.verify_signatures,
            sigs: Default::default(),
            _sig_task: None,
            _subs: subs,
        }
    }

    /// Scrolls `oid` into view, loading more history if it is not loaded yet
    /// (up to [`query::REVEAL_MAX_COMMITS`]). The selection itself is set by
    /// `RepoView::reveal`.
    pub fn reveal(&mut self, oid: Oid, cx: &mut Context<Self>) {
        self.anchor = Some(oid.clone());
        self.pending_reveal = Some(oid);
        self.try_reveal(cx);
    }

    /// [`Self::reveal`], first leaving a search that does not contain `oid`.
    fn reveal_in(&mut self, oid: Oid, window: &mut Window, cx: &mut Context<Self>) {
        let hidden_by_search = self
            .own
            .as_ref()
            .is_some_and(|d| d.is_search() && !d.rows.contains_key(&oid));
        if hidden_by_search {
            self.search.update(cx, |s, cx| s.set_value("", window, cx));
            self.apply_search(cx);
        }
        self.reveal(oid, cx);
    }

    // ------------------------------------------------------------ data

    fn wants_own(&self) -> bool {
        !self.view.is_default() || !self.query.is_empty()
    }

    fn shown<'a>(&'a self, model: &'a RepoModel) -> Shown<'a> {
        let own = self.own.as_deref().filter(|_| self.wants_own());
        let (commits, graph, own_rows, search, complete) = match own {
            Some(d) => (
                &d.commits[..],
                &d.graph,
                Some(&d.rows),
                d.is_search(),
                d.complete,
            ),
            None => (
                &model.commits[..],
                &model.graph,
                None,
                false,
                model.history_complete(),
            ),
        };
        let dirty = !model.status.is_clean() || model.op_state.is_some();
        Shown {
            commits,
            graph,
            own_rows,
            model,
            search,
            complete,
            map: RowMap::new(dirty && !search && model.refs.is_some(), commits.len()),
        }
    }

    fn on_model_changed(&mut self, cx: &mut Context<Self>) {
        let fp = fingerprint(self.repo.read(cx).model());
        if fp != self.model_fingerprint {
            self.model_fingerprint = fp;
            if self.wants_own() {
                self.reload_own(cx);
            }
        }
        self.try_reveal(cx);
        cx.notify();
    }

    /// Loads (or reloads) the pane's own log in the background.
    fn reload_own(&mut self, cx: &mut Context<Self>) {
        if !self.wants_own() {
            self.own = None;
            self.own_loading = false;
            self.load_seq += 1;
            self._load_task = None;
            cx.notify();
            return;
        }
        self.load_seq += 1;
        let seq = self.load_seq;
        self.own_loading = true;
        let repo = self.repo.read(cx).repo().clone();
        let (view, q, limit) = (self.view, self.query.clone(), self.own_limit);
        self._load_task = Some(cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { query::load(&repo, view, q, limit) })
                .await;
            this.update(cx, |this, cx| {
                if this.load_seq != seq {
                    return;
                }
                this.own_loading = false;
                match result {
                    Ok(data) => {
                        this.own = Some(Arc::new(data));
                        this.own_error = None;
                    }
                    Err(e) => this.own_error = Some(e.to_string().into()),
                }
                this.try_reveal(cx);
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// Asks for the next page of whatever is shown.
    fn load_more(&mut self, cap: usize, cx: &mut Context<Self>) {
        if self.wants_own() {
            if self.own_loading {
                return;
            }
            if let Some(next) = query::next_limit_by(self.own_limit, query::page(cx), cap) {
                self.own_limit = next;
                self.reload_own(cx);
            }
        } else {
            let limit = self.repo.read(cx).model().commit_limit;
            if limit < cap {
                self.repo.update(cx, |rv, cx| rv.load_more_commits(cx));
            }
        }
    }

    fn try_reveal(&mut self, cx: &mut Context<Self>) {
        let Some(oid) = self.pending_reveal.clone() else {
            return;
        };
        if self.wants_own() && (self.own_loading || self.own.is_none()) {
            return; // retried when the load finishes
        }
        let rv = self.repo.read(cx);
        let shown = self.shown(rv.model());
        let step = query::reveal_step(shown.find(&oid), shown.commits.len(), shown.complete);
        let map = shown.map;
        match step {
            RevealStep::Found(i) => {
                self.pending_reveal = None;
                self.scroll
                    .scroll_to_item(map.row_of(i), ScrollStrategy::Center);
                cx.notify();
            }
            RevealStep::LoadMore => self.load_more(query::REVEAL_MAX_COMMITS, cx),
            RevealStep::GiveUp => self.pending_reveal = None,
        }
    }

    // ------------------------------------------------------------ search / view

    fn schedule_search(&mut self, cx: &mut Context<Self>) {
        self._debounce = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SEARCH_DEBOUNCE).await;
            this.update(cx, |this, cx| this.apply_search(cx)).ok();
        }));
    }

    fn apply_search(&mut self, cx: &mut Context<Self>) {
        self._debounce = None;
        let q = query::parse_query(&self.search.read(cx).value());
        if q == self.query {
            return;
        }
        self.query = q;
        self.own_limit = query::page(cx);
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        self.reload_own(cx);
    }

    fn set_view(&mut self, view: ViewOptions, cx: &mut Context<Self>) {
        if view == self.view {
            return;
        }
        self.view = view;
        crate::state::update_ui_prefs(cx, |p| view.store(&mut p.graph));
        self.own_limit = query::page(cx);
        self.reload_own(cx);
        // Keep the selection in view in the new list.
        if let Some(oid) = self.repo.read(cx).model().selection.commit().cloned() {
            self.pending_reveal = Some(oid);
            self.try_reveal(cx);
        }
    }

    // ------------------------------------------------------------ selection

    fn click_row(&mut self, row: usize, mode: ClickMode, cx: &mut Context<Self>) {
        let rv = self.repo.read(cx);
        let shown = self.shown(rv.model());
        let (sel, anchor) = match shown.map.kind(row) {
            None => return,
            Some(RowKind::WorkingCopy) => (Selection::WorkingCopy, None),
            Some(RowKind::Commit(i)) => {
                let current = if shown.model.selection.is_working_copy() {
                    MultiSelect::default()
                } else {
                    shown.multi(self.anchor.as_ref())
                };
                let next = current.click(i, mode);
                let anchor = next.anchor.map(|a| shown.commits[a].oid.clone());
                (selection::to_selection(&next, shown.commits), anchor)
            }
        };
        self.anchor = anchor;
        self.repo.update(cx, |rv, cx| rv.select(sel, cx));
        cx.notify();
    }

    fn step(&mut self, delta: isize, extend: bool, cx: &mut Context<Self>) {
        let rv = self.repo.read(cx);
        let shown = self.shown(rv.model());
        let count = shown.map.len();
        if count == 0 {
            return;
        }
        let next = selection::step_row(shown.focused_row(self.anchor.as_ref()), delta, count);
        let both_commits =
            !shown.model.selection.is_working_copy() && shown.map.commit_index(next).is_some();
        let mode = if extend && both_commits {
            ClickMode::Range
        } else {
            ClickMode::Replace
        };
        self.click_row(next, mode, cx);
        self.scroll.scroll_to_item(next, ScrollStrategy::Nearest);
    }

    fn right_click(&mut self, row: usize, cx: &mut Context<Self>) {
        let rv = self.repo.read(cx);
        let shown = self.shown(rv.model());
        let selected = match shown.map.kind(row) {
            Some(RowKind::Commit(i)) => shown.multi(self.anchor.as_ref()).contains(i),
            Some(RowKind::WorkingCopy) => shown.model.selection.is_working_copy(),
            None => true,
        };
        if !selected {
            self.click_row(row, ClickMode::Replace, cx);
        }
    }

    fn menu_targets(&self, oid: &Oid, cx: &App) -> Option<MenuTargets> {
        let shown = self.shown(self.repo.read(cx).model());
        let i = shown.find(oid)?;
        let ms = shown.multi(self.anchor.as_ref());
        if ms.rows.len() > 1 && ms.contains(i) {
            let many = ms
                .oldest_first()
                .into_iter()
                .map(|j| shown.target(j))
                .collect();
            Some(MenuTargets::Many(many))
        } else {
            Some(MenuTargets::One(shown.target(i)))
        }
    }

    fn row_menu(
        pane: &WeakEntity<Self>,
        oid: &Oid,
        menu: PopupMenu,
        window: &mut Window,
        cx: &mut Context<PopupMenu>,
    ) -> PopupMenu {
        let Some(pane) = pane.upgrade() else {
            return menu;
        };
        let repo = pane.read(cx).repo.clone();
        let targets = pane.read(cx).menu_targets(oid, cx);
        let state = ops::RepoState::read(repo.read(cx));
        match targets {
            Some(MenuTargets::One(t)) => ops::commit_menu(&repo, t, state, menu, window, cx),
            Some(MenuTargets::Many(ts)) => ops::multi_menu(&repo, ts, state, menu),
            None => menu,
        }
    }

    /// A branch was dropped on a pill or a commit row.
    fn drop_branch(
        &mut self,
        drag: &BranchDrag,
        target: DropTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        drag::drop_on(
            self.repo.clone(),
            drag.clone(),
            target,
            |this: &mut Self| &mut this.drop_menu,
            window,
            cx,
        );
    }

    fn copy_selection(&self, cx: &mut Context<Self>) {
        let shas: Vec<String> = selection::selected_commits(self.repo.read(cx).selection())
            .into_iter()
            .map(|o| o.0.clone())
            .collect();
        if !shas.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(shas.join("\n")));
        }
    }

    fn on_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let ks = &ev.keystroke;
        let m = ks.modifiers;
        let list_focused = self.focus_handle.is_focused(window);
        match ks.key.as_str() {
            "f" if m.secondary(cx) && !m.shift && !m.alt => {
                self.search.update(cx, |s, cx| s.focus(window, cx));
                cx.stop_propagation();
            }
            "escape"
                if self.search.focus_handle(cx).is_focused(window)
                    && !self.search.read(cx).is_composing() =>
            {
                self.search.update(cx, |s, cx| s.set_value("", window, cx));
                self.apply_search(cx);
                window.focus(&self.focus_handle, cx);
                cx.stop_propagation();
            }
            "up" | "down" if list_focused && m.shift && !m.secondary(cx) => {
                self.step(if ks.key == "up" { -1 } else { 1 }, true, cx);
                cx.stop_propagation();
            }
            "c" if list_focused && m.secondary(cx) => {
                self.copy_selection(cx);
                cx.stop_propagation();
            }
            _ => {}
        }
    }

    // ------------------------------------------------------------ rendering

    fn colors(cx: &App) -> Colors {
        Colors {
            lanes: std::array::from_fn(|i| theme::lane(i, cx)),
            background: cx.theme().background,
            working_copy: theme::modified(cx),
        }
    }

    fn render_rows(
        &mut self,
        range: std::ops::Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut looks = self.row_looks(range.clone(), window, cx).into_iter();
        let rv = self.repo.read(cx);
        let shown = self.shown(rv.model());
        let in_flight = if shown.own_rows.is_some() {
            self.own_loading
        } else {
            rv.is_loading()
        };
        let need_more = query::wants_more(range.end, shown.map.len(), shown.complete, in_flight);

        let model = shown.model;
        let colors = Self::colors(cx);
        let now = rows::now();
        let graph_w = (!shown.search).then(|| self.fitted.width(Col::Graph, shown.graph.max_lanes));
        let selected = selection::selected_commits(&model.selection);
        let selected_set: Option<HashSet<&Oid>> =
            (selected.len() > SET_THRESHOLD).then(|| selected.iter().copied().collect());
        let is_selected = |oid: &Oid| match &selected_set {
            Some(set) => set.contains(oid),
            None => selected.contains(&oid),
        };
        let head_row = shown.head_row();
        let pane = cx.entity().downgrade();
        let repo = self.sig_on.then(|| rv.repo().clone());
        let mut visible: Vec<Oid> = Vec::new();

        let mut out = Vec::with_capacity(range.len());
        for row in range {
            let el = match shown.map.kind(row) {
                Some(RowKind::WorkingCopy) => {
                    let look = looks.next();
                    let graph = graph_w.map(|w| {
                        let lane = head_row
                            .and_then(|r| shown.graph.rows.get(r))
                            .map_or(0, |r| r.lane);
                        let rg = RowGraph {
                            segments: Vec::new(),
                            node_lane: lane,
                            node_color: 0,
                            node: NodeStyle::WorkingCopy,
                            wc_link: if head_row == Some(0) {
                                WcLink::Down
                            } else {
                                WcLink::None
                            },
                            ref_link: false,
                            root: false,
                            draw: 1.,
                            node_scale: 1.,
                        }
                        .moving(look.as_ref().map(|l| l.motion));
                        (w, rg)
                    });
                    self.working_copy_row(
                        row,
                        look,
                        model,
                        graph,
                        &colors,
                        model.selection.is_working_copy(),
                        cx,
                    )
                }
                Some(RowKind::Commit(i)) => {
                    let c = &shown.commits[i];
                    let look = looks.next();
                    let pills = rows::group_pills(&c.refs, &self.view);
                    let graph = graph_w.and_then(|w| {
                        let gr = shown.graph.rows.get(i)?;
                        let style = if rows::commit_stash_index(&c.refs).is_some() {
                            NodeStyle::Stash
                        } else if head_row == Some(i) {
                            NodeStyle::Head
                        } else if c.is_merge() {
                            NodeStyle::Merge
                        } else {
                            NodeStyle::Commit
                        };
                        let mut rg = RowGraph::from_row(gr, style);
                        if i == 0 && head_row == Some(0) && shown.map.working_copy {
                            rg.wc_link = WcLink::Up;
                        }
                        rg.ref_link = !pills.is_empty();
                        rg.root = c.parents.is_empty();
                        Some((w, rg.moving(look.as_ref().map(|l| l.motion))))
                    });
                    let lane_color = shown.graph.rows.get(i).map_or(0, |r| r.color);
                    if repo.is_some() {
                        visible.push(c.oid.clone());
                    }
                    self.commit_row(
                        row,
                        look,
                        c,
                        pills,
                        graph,
                        &colors,
                        lane_color,
                        is_selected(&c.oid),
                        now,
                        &pane,
                        cx,
                    )
                }
                None => {
                    looks.next();
                    div().into_any_element()
                }
            };
            out.push(el);
        }
        if need_more {
            let this = cx.entity().downgrade();
            cx.defer(move |cx| {
                this.update(cx, |this, cx| this.load_more(usize::MAX, cx))
                    .ok();
            });
        }
        if let Some(repo) = repo {
            self.verify_visible(repo, &visible, cx);
        }
        out
    }

    /// Checks the signatures of the commits on screen that are not known
    /// yet, one batch at a time; the next render asks for the rest.
    fn verify_visible(&mut self, repo: git_core::Repo, visible: &[Oid], cx: &mut Context<Self>) {
        let wanted = self.sigs.take_wanted(visible);
        if wanted.is_empty() {
            return;
        }
        self._sig_task = Some(cx.spawn(async move |this, cx| {
            let asked = wanted.clone();
            let result = cx
                .background_spawn(async move { crate::signatures::verify_batch(repo, wanted) })
                .await;
            this.update(cx, |this, cx| {
                if this.sig_on {
                    this.sigs.finish(asked, result);
                    cx.notify();
                }
            })
            .ok();
        }));
    }

    /// How each row in `range` looks this frame: its background (the
    /// selection and the hover fade rather than snap) and its part in the
    /// graph's own motion (lanes drawing in, new commits arriving).
    fn row_looks(
        &mut self,
        range: std::ops::Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<RowLook> {
        let now = std::time::Instant::now();
        let mut graph_motion = std::mem::take(&mut self.motion);
        let (selected, moves): (Vec<bool>, Vec<motion::RowMotion>) = {
            let rv = self.repo.read(cx);
            let shown = self.shown(rv.model());
            graph_motion.observe(shown.commits, self.motion_view_key(shown.search), now);
            let n = range.len();
            let moves = range
                .clone()
                .enumerate()
                .map(|(k, row)| {
                    let oid = match shown.map.kind(row) {
                        Some(RowKind::Commit(i)) => Some(&shown.commits[i].oid),
                        _ => None,
                    };
                    graph_motion.row(oid, k, n, now)
                })
                .collect();
            let sel = selection::selected_commits(&shown.model.selection);
            let set: Option<HashSet<&Oid>> =
                (sel.len() > SET_THRESHOLD).then(|| sel.iter().copied().collect());
            let selected = range
                .clone()
                .map(|row| match shown.map.kind(row) {
                    Some(RowKind::WorkingCopy) => shown.model.selection.is_working_copy(),
                    Some(RowKind::Commit(i)) => {
                        let oid = &shown.commits[i].oid;
                        match &set {
                            Some(set) => set.contains(oid),
                            None => sel.contains(&oid),
                        }
                    }
                    None => false,
                })
                .collect::<Vec<bool>>();
            (selected, moves)
        };
        if graph_motion.tick(now, cx.reduce_motion()) {
            window.request_animation_frame();
        }
        self.motion = graph_motion;
        let (active, hover) = (cx.theme().list_active, cx.theme().list_hover);
        range
            .zip(selected.into_iter().zip(moves))
            .map(|(row, (sel, motion))| RowLook {
                fade: crate::motion::fade(
                    ("graph-row-bg", row),
                    sel.then_some(active),
                    (!sel).then_some(hover),
                    window,
                    cx,
                ),
                motion,
            })
            .collect()
    }

    /// Changes whenever the graph shows a different picture (view toggles,
    /// a search), which draws its lanes in afresh.
    fn motion_view_key(&self, search: bool) -> u64 {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        let v = self.view;
        (v.show_remotes, v.show_tags, v.show_stashes, v.current_branch_only).hash(&mut h);
        search.hash(&mut h);
        if search {
            format!("{:?}", self.query).hash(&mut h);
        }
        h.finish()
    }

    fn row_base(
        &self,
        row: usize,
        selected: bool,
        look: Option<RowLook>,
        cx: &Context<Self>,
    ) -> gpui_kit::base::ObservedElement<gpui_kit::Stateful<gpui_kit::Div>> {
        let theme = cx.theme();
        let hover = theme.list_hover;
        let base = h_flex()
            .id(("graph-row", row))
            .role(gpui_kit::Role::ListItem)
            .aria_selected(selected)
            .relative()
            .h(px(ROW_H))
            .w_full()
            .flex_none()
            .items_center()
            .overflow_hidden()
            .text_sm()
            .when(selected, |d| d.child(crate::ui::graph_selection_bar(cx).w(px(3.))));
        let base = match look {
            Some(RowLook { fade, motion }) => fade
                .apply(base)
                .when(motion.opacity < 1., |d| d.opacity(motion.opacity)),
            None => base
                .when(selected, |d| d.bg(theme.list_active))
                .when(!selected, |d| d.hover(move |s| s.bg(hover))),
        };
        base.on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                    window.focus(&this.focus_handle, cx);
                    this.right_click(row, cx);
                }),
            )
            .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                if ev.is_right_click() {
                    return;
                }
                window.focus(&this.focus_handle, cx);
                let m = ev.modifiers();
                let mode = if m.shift {
                    ClickMode::Range
                } else if m.secondary(cx) {
                    ClickMode::Toggle
                } else {
                    ClickMode::Replace
                };
                this.click_row(row, mode, cx);
            }))
            .test_support()
    }

    /// Ends a column resize and remembers the widths.
    fn end_resize(&mut self, cx: &mut Context<Self>) {
        if self.resizing.take().is_some() {
            let columns = self.columns;
            crate::state::update_ui_prefs(cx, |p| columns.store(&mut p.graph));
        }
    }

    fn graph_cell(width: f32, rg: RowGraph, colors: &Colors) -> AnyElement {
        let colors = colors.clone();
        div()
            .w(px(width))
            .h_full()
            .flex_none()
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, (), window, cx| {
                        paint::paint_row(bounds, &rg, &colors, window, cx)
                    },
                )
                .size_full(),
            )
            .into_any_element()
    }

    fn working_copy_row(
        &self,
        row: usize,
        look: Option<RowLook>,
        model: &RepoModel,
        graph: Option<(f32, RowGraph)>,
        colors: &Colors,
        selected: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let n = model.status.entries.len();
        let op = model
            .op_state
            .is_some()
            .then(|| crate::repo_view::op_state_name(model.op_state.as_ref()));
        let pending = theme::modified(cx);
        self.row_base(row, selected, look, cx)
            .aria_label(rows::working_copy_a11y_label(n, op))
            .child(div().w(px(self.fitted.refs)).h_full().flex_none())
            .when_some(graph, |d, (w, rg)| d.child(Self::graph_cell(w, rg, colors)))
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .pl_2()
                    .gap_2()
                    .items_center()
                    .when_some(op, |d, op| {
                        d.child(
                            div()
                                .flex_none()
                                .px_1p5()
                                .rounded(theme::CHIP_RADIUS)
                                .border_1()
                                .border_color(theme::conflict(cx))
                                .text_xs()
                                .text_color(theme::conflict(cx))
                                .child(format!("{} in progress", capitalize(op))),
                        )
                    })
                    .child(
                        div()
                            .flex_none()
                            .italic()
                            .text_color(theme.muted_foreground)
                            .child("Uncommitted changes"),
                    )
                    .child(
                        h_flex()
                            .flex_none()
                            .h(px(18.))
                            .px_1p5()
                            .gap_1()
                            .items_center()
                            .rounded(px(9.))
                            .border_1()
                            .border_dashed()
                            .border_color(pending.opacity(0.7))
                            .text_xs()
                            .text_color(theme.foreground)
                            .child(format!("{n} file{}", if n == 1 { "" } else { "s" })),
                    ),
            )
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn commit_row(
        &self,
        row: usize,
        look: Option<RowLook>,
        c: &Commit,
        pills: Vec<Pill>,
        graph: Option<(f32, RowGraph)>,
        colors: &Colors,
        lane_color: usize,
        selected: bool,
        now: i64,
        pane: &WeakEntity<Self>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let current = pills.iter().any(Pill::is_current_branch);
        let stash = rows::commit_stash_index(&c.refs).is_some();
        let time = c.committer.time;
        let author_time = c.author.time;
        let oid = c.oid.clone();
        let menu_pane = pane.clone();
        let menu_oid = oid.clone();
        let row_target = commit_drop_target(c);
        let drop_bg = theme.drop_target;
        let initials = crate::commit_details::initials(&c.author.name, &c.author.email);
        let slot = crate::commit_details::avatar_slot(&c.author.email, &c.author.name);
        let author_tip = if c.author.email.is_empty() {
            c.author.name.clone()
        } else {
            format!("{} <{}>", c.author.name, c.author.email)
        };

        let a11y = rows::commit_a11y_label(
            &c.subject,
            &c.author.name,
            &rows::date_label(now, time),
            c.oid.short(),
            &pills,
            c.is_merge(),
        );
        let refs_cell = self.refs_cell(pills, &oid, colors.lane(lane_color), graph.is_some(), cx);

        self.row_base(row, selected, look, cx)
            .aria_label(a11y)
            .child(refs_cell)
            .when_some(graph, |d, (w, rg)| d.child(Self::graph_cell(w, rg, colors)))
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .pl_2()
                    .pr_2()
                    .gap_1p5()
                    .items_center()
                    .overflow_hidden()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .when(current, |d| d.font_weight(FontWeight::SEMIBOLD))
                            .when(stash, |d| d.italic().text_color(muted))
                            .child(SharedString::from(c.subject.clone())),
                    )
                    .when_some(
                        self.sig_on.then(|| self.sigs.get(&oid)).flatten(),
                        |d, sig| {
                            let tip = sig.details();
                            d.child(
                                div()
                                    .id("signature")
                                    .flex_none()
                                    .child(crate::signatures::badge(sig, cx))
                                    .tooltip(move |window, cx| {
                                        Tooltip::new(tip.clone()).build(window, cx)
                                    }),
                            )
                        },
                    ),
            )
            .when(self.fitted.author > 0., |d| {
                d.child(
                    h_flex()
                        .id("author")
                        .w(px(self.fitted.author))
                        .h_full()
                        .flex_none()
                        .px_2()
                        .gap_1p5()
                        .items_center()
                        .overflow_hidden()
                        .child(crate::ui::graph_avatar(initials, slot, px(20.), cx))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_color(theme.foreground.opacity(0.85))
                                .child(SharedString::from(c.author.name.clone())),
                        )
                        .tooltip(move |window, cx| {
                            Tooltip::new(author_tip.clone()).build(window, cx)
                        }),
                )
            })
            .when(self.fitted.date > 0., |d| {
                d.child(
                    div()
                        .id("date")
                        .w(px(self.fitted.date))
                        .flex_none()
                        .px_2()
                        .truncate()
                        .text_color(muted)
                        .child(rows::date_label(now, time))
                        .tooltip(move |window, cx| {
                            let mut text = format!("Committed {}", rows::absolute_time(time));
                            if author_time != time {
                                text.push_str(&format!(
                                    "\nAuthored {}",
                                    rows::absolute_time(author_time)
                                ));
                            }
                            Tooltip::new(text).build(window, cx)
                        }),
                )
            })
            .when(self.fitted.sha > 0., |d| {
                d.child(
                    div()
                        .w(px(self.fitted.sha))
                        .flex_none()
                        .pl_2()
                        .pr(theme::PAD_X)
                        .truncate()
                        .text_xs()
                        .font_family(theme.mono_font_family.clone())
                        .text_color(muted)
                        .child(SharedString::from(c.oid.short().to_string())),
                )
            })
            .drag_over::<BranchDrag>(move |style, _, _, _| style.bg(drop_bg))
            .on_drop(cx.listener(move |this, drag: &BranchDrag, window, cx| {
                this.drop_branch(drag, row_target.clone(), window, cx)
            }))
            .context_menu(move |menu, window, cx| {
                Self::row_menu(&menu_pane, &menu_oid, menu, window, cx)
            })
            .into_any_element()
    }

    /// The Branch / Tag cell: the leading ref as a pill, "+N" for the rest,
    /// and a connector in the lane's colour running on to the graph node.
    fn refs_cell(
        &self,
        mut pills: Vec<Pill>,
        oid: &Oid,
        lane: gpui_kit::Hsla,
        link: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let width = self.fitted.refs;
        let cell = h_flex()
            .w(px(width))
            .h_full()
            .flex_none()
            .pl(theme::PAD_X - px(4.))
            .items_center()
            .overflow_hidden();
        if pills.is_empty() {
            return cell.into_any_element();
        }
        let hidden = pills.split_off(1);
        let first = pills.pop().expect("one pill");
        let max_w = rows::lead_pill_width(width, hidden.len());
        let more = (!hidden.is_empty()).then(|| {
            let tip = rows::hidden_pills_tooltip(&hidden);
            let repo = self.repo.clone();
            let menu_oid = oid.clone();
            div()
                .id("more-refs")
                .flex_none()
                .ml_1()
                .h(px(18.))
                .px_1()
                .rounded(px(4.))
                .border_1()
                .border_color(theme::hairline(cx))
                .bg(theme::surface_raised(cx))
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(format!("+{}", hidden.len()))
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                .context_menu(move |mut menu, _, cx| {
                    let state = ops::RepoState::read(repo.read(cx));
                    for (k, p) in hidden.iter().enumerate() {
                        if k > 0 {
                            menu = menu.separator();
                        }
                        menu = menu.label(p.name.clone());
                        menu =
                            ops::pill_menu(&repo, p.clone(), menu_oid.clone(), state.clone(), menu);
                    }
                    menu
                })
        });
        cell.child(self.pill(0, first, oid, lane, max_w, cx))
            .children(more)
            .when(link, |d| {
                d.child(
                    div()
                        .flex_1()
                        .min_w(px(6.))
                        .ml_1()
                        .h(px(paint::REF_LINK_W))
                        .bg(lane.opacity(0.85)),
                )
            })
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn pill(
        &self,
        k: usize,
        pill: Pill,
        oid: &Oid,
        lane: gpui_kit::Hsla,
        max_w: f32,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let style = pill_style(&pill.kind);
        let tooltip = pill.tooltip();
        let remotes = match &pill.kind {
            PillKind::Branch { remotes, .. } => remotes.len(),
            _ => 0,
        };
        let marker = match style.fill {
            GraphChipFill::Solid => crate::ui::graph_on_color(lane),
            GraphChipFill::Lane => lane,
            GraphChipFill::Neutral => theme.muted_foreground,
        };
        let repo = self.repo.clone();
        let menu_pill = pill.clone();
        let menu_oid = oid.clone();
        let dbl_branch = match &pill.kind {
            PillKind::Branch { is_head: false, .. } => Some(pill.name.clone()),
            _ => None,
        };
        let dnd = pill_drag(&pill, oid);
        // While a branch is dragged, outline every pill it could go to.
        let candidate = match (&dnd, drag::active(cx)) {
            (Some((_, target)), Some(active)) => drag::is_valid_target(&active, target),
            _ => false,
        };
        let (drop_bg, ring) = (theme.drop_target, theme.ring);
        crate::ui::graph_ref_chip(
            style.icon,
            pill.name.clone(),
            lane,
            style.fill,
            style.dashed,
            cx,
        )
        .max_w(px(max_w))
        .id(("pill", k))
        .when(remotes > 0, |d| {
            d.child(
                h_flex()
                    .flex_none()
                    .gap_0p5()
                    .items_center()
                    .pl_1()
                    .ml_0p5()
                    .border_l_1()
                    .border_color(marker.opacity(0.35))
                    .text_color(marker)
                    .child(Icon::new(IconName::Cloud).size(px(11.)))
                    .when(remotes > 1, |d| d.child(remotes.to_string())),
            )
        })
        .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
        .when(candidate, |d| d.border_color(ring).bg(drop_bg))
        .when_some(dnd, |d, (value, target)| {
            d.on_drag(value, drag::drag_chip)
                .drag_over::<BranchDrag>(move |style, _, _, _| {
                    style.bg(drop_bg).border_color(ring).border_2()
                })
                .on_drop(cx.listener(move |this, drag: &BranchDrag, window, cx| {
                    this.drop_branch(drag, target.clone(), window, cx)
                }))
        })
        .when_some(dbl_branch, |d, name| {
            let repo = self.repo.clone();
            d.on_click(move |ev: &ClickEvent, window, cx| {
                if ev.click_count() == 2 {
                    let name = name.clone();
                    repo.update(cx, |rv, cx| ops::checkout_branch(rv, name, window, cx));
                }
            })
        })
        .context_menu(move |menu, _, cx| {
            let state = ops::RepoState::read(repo.read(cx));
            ops::pill_menu(&repo, menu_pill.clone(), menu_oid.clone(), state, menu)
        })
        .into_any_element()
    }

    fn header(&self, show_graph: bool, max_lanes: usize, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let cell = |label: &'static str| {
            div()
                .px_2()
                .truncate()
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .text_color(muted)
                .child(label)
        };
        let line = theme::hairline(cx);
        let accent = theme::accent(cx);
        // A 7px grab area with a 1px hairline in its middle; accent on hover.
        let handle = |col: Col, cx: &Context<Self>| {
            let start_w = self.fitted.width(col, max_lanes);
            h_flex()
                .id(match col {
                    Col::Refs => "resize-refs",
                    Col::Graph => "resize-graph",
                    Col::Author => "resize-author",
                    Col::Date => "resize-date",
                    Col::Sha => "resize-sha",
                })
                .w(px(7.))
                .h_full()
                .flex_none()
                .justify_center()
                .items_center()
                .cursor_col_resize()
                .group("col-handle")
                .child(
                    div()
                        .w(px(1.))
                        .h(px(12.))
                        .bg(line)
                        .group_hover("col-handle", move |s| s.bg(accent).h_full()),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                        this.resizing = Some(Resize {
                            col,
                            start_x: f32::from(ev.position.x),
                            start_w,
                        });
                        cx.stop_propagation();
                    }),
                )
        };
        h_flex()
            .h(px(24.))
            .w_full()
            .flex_none()
            .items_center()
            .border_b_1()
            .border_color(line)
            .bg(theme.background)
            .child(
                cell("Branch / Tag")
                    .pl(theme::PAD_X - px(4.))
                    .w(px(self.fitted.refs - 7.))
                    .flex_none(),
            )
            .child(handle(Col::Refs, cx))
            .when(show_graph, |d| {
                d.child(
                    cell("Graph")
                        .w(px(self.fitted.width(Col::Graph, max_lanes) - 7.))
                        .flex_none(),
                )
                .child(handle(Col::Graph, cx))
            })
            .child(cell("Description").flex_1().min_w_0())
            .when(self.fitted.author > 0., |d| {
                d.child(handle(Col::Author, cx))
                    .child(cell("Author").w(px(self.fitted.author - 7.)).flex_none())
            })
            .when(self.fitted.date > 0., |d| {
                d.child(handle(Col::Date, cx))
                    .child(cell("Date").w(px(self.fitted.date - 7.)).flex_none())
            })
            .when(self.fitted.sha > 0., |d| {
                d.child(handle(Col::Sha, cx))
                    .child(cell("SHA").w(px(self.fitted.sha - 7.)).flex_none())
            })
            .into_any_element()
    }

    fn toggle_group(
        &self,
        toggles: [(&'static str, &'static str, &'static str, bool); 4],
        cx: &Context<Self>,
    ) -> AnyElement {
        ButtonGroup::new("graph-view-toggles")
            .outline()
            .xsmall()
            .multiple(true)
            .children(toggles.into_iter().map(|(id, label, tip, on)| {
                let b = Button::new(id).label(label).tooltip(tip).selected(on);
                if on { b.icon(IconName::Check) } else { b }
            }))
            .on_click(cx.listener(|this, on: &Vec<usize>, _, cx| {
                let v = view_from_toggles(on);
                this.set_view(v, cx);
            }))
            .into_any_element()
    }

    fn toolbar(&self, matches: Option<usize>, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let toggles: [(&'static str, &'static str, &'static str, bool); 4] = [
            (
                "view-remotes",
                "Remotes",
                "Show remote branches",
                self.view.show_remotes,
            ),
            ("view-tags", "Tags", "Show tags", self.view.show_tags),
            (
                "view-stashes",
                "Stashes",
                "Show stashes",
                self.view.show_stashes,
            ),
            (
                "view-current",
                "Current Branch",
                "Only history reachable from HEAD",
                self.view.current_branch_only,
            ),
        ];
        // In a narrow pane the four toggles take the search field's room:
        // fold them into one View menu.
        let pane_w = self.pane_w.get();
        let narrow = pane_w > 0. && pane_w < VIEW_MENU_BELOW;
        let group = if narrow {
            let this = cx.entity().downgrade();
            let on: Vec<bool> = toggles.iter().map(|t| t.3).collect();
            let count = on.iter().filter(|o| **o).count();
            Button::new("graph-view-menu")
                .outline()
                .xsmall()
                .icon(IconName::Eye)
                .label(if count > 0 { format!("View · {count}") } else { "View".into() })
                .tooltip("Show remotes, tags, stashes, current branch only")
                .dropdown_caret(true)
                .dropdown_menu(move |mut menu, _, _| {
                    for (i, (_, label, _, checked)) in toggles.iter().enumerate() {
                        let t = this.clone();
                        let mut next = on.clone();
                        next[i] = !next[i];
                        menu = menu.item(
                            PopupMenuItem::new(*label).checked(*checked).on_click(
                                move |_, _, cx| {
                                    let picked: Vec<usize> = next
                                        .iter()
                                        .enumerate()
                                        .filter_map(|(i, o)| o.then_some(i))
                                        .collect();
                                    t.update(cx, |this, cx| {
                                        this.set_view(view_from_toggles(&picked), cx)
                                    })
                                    .ok();
                                },
                            ),
                        );
                    }
                    menu
                })
                .into_any_element()
        } else {
            self.toggle_group(toggles, cx)
        };
        let busy = self.own_loading && self.wants_own();
        let status: Option<SharedString> = if busy {
            Some("Searching…".into())
        } else {
            matches.map(|n| format!("{n} match{}", if n == 1 { "" } else { "es" }).into())
        };
        h_flex()
            .h(theme::HEADER_H)
            .w_full()
            .flex_none()
            .gap_2()
            .px(theme::PAD_X)
            .items_center()
            .border_b_1()
            .border_color(theme::hairline(cx))
            .bg(theme.background)
            .child(
                div().flex_1().min_w(px(160.)).child(
                    Input::new(&self.search).aria_label("Search commits")
                        .small()
                        .cleanable(true)
                        .prefix(Icon::new(IconName::Search).size(px(14.)).text_color(muted)),
                ),
            )
            .when_some(status, |d, s| d.child(crate::ui::chip(s, cx).flex_none()))
            .child(group)
            .into_any_element()
    }
}

/// Graph pane width under which the view toggles fold into a menu.
const VIEW_MENU_BELOW: f32 = 700.;

/// How a ref pill looks (shape cues first: fill, dash, icon).
struct PillStyle {
    icon: IconName,
    fill: GraphChipFill,
    dashed: bool,
}

fn pill_style(kind: &PillKind) -> PillStyle {
    let (icon, fill, dashed) = match kind {
        PillKind::DetachedHead => (IconName::CircleDot, GraphChipFill::Solid, false),
        PillKind::Branch { is_head: true, .. } => {
            (IconName::GitBranch, GraphChipFill::Solid, false)
        }
        PillKind::Branch { .. } => (IconName::GitBranch, GraphChipFill::Lane, false),
        PillKind::Remote => (IconName::Cloud, GraphChipFill::Lane, true),
        PillKind::Tag => (IconName::Tag, GraphChipFill::Neutral, false),
        PillKind::Stash => (IconName::Archive, GraphChipFill::Neutral, true),
    };
    PillStyle { icon, fill, dashed }
}

/// The view toggles from the selected buttons of the toolbar group
/// (0 remotes, 1 tags, 2 stashes, 3 current branch).
fn view_from_toggles(on: &[usize]) -> ViewOptions {
    ViewOptions {
        show_remotes: on.contains(&0),
        show_tags: on.contains(&1),
        show_stashes: on.contains(&2),
        current_branch_only: on.contains(&3),
    }
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

impl Render for GraphPane {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rv = self.repo.read(cx);
        let loaded = rv.model().refs.is_some();
        let shown = self.shown(rv.model());
        let count = shown.map.len();
        let search = shown.search;
        let max_lanes = shown.graph.max_lanes;
        let matches = search.then_some(shown.commits.len());
        self.fitted = self.columns.fit(self.pane_w.get(), max_lanes, !search);
        let measured = self.pane_w.clone();
        let this = cx.entity().downgrade();
        let theme = cx.theme();
        let empty: Option<(IconName, SharedString, Option<SharedString>)> =
            if let Some(e) = &self.own_error {
                Some((
                    IconName::TriangleAlert,
                    "Could not load the history".into(),
                    Some(e.clone()),
                ))
            } else if count > 0 || !loaded || (self.wants_own() && self.own_loading) {
                None
            } else if search {
                Some((
                    IconName::Search,
                    "No commits match".into(),
                    Some("Try fewer words, or author:, sha:, path:".into()),
                ))
            } else {
                Some((
                    IconName::GitCommitHorizontal,
                    "No commits yet".into(),
                    Some("Commit your changes to start the history.".into()),
                ))
            };

        v_flex()
            .key_context("GraphPane")
            .track_focus(&self.focus_handle)
            .size_full()
            .bg(theme.background)
            .on_action(cx.listener(|this, _: &SelectPrevious, _, cx| this.step(-1, false, cx)))
            .on_action(cx.listener(|this, _: &SelectNext, _, cx| this.step(1, false, cx)))
            .on_key_down(cx.listener(Self::on_key))
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                let Some(r) = this.resizing else { return };
                if ev.pressed_button != Some(MouseButton::Left) {
                    this.end_resize(cx);
                    return;
                }
                let dx = f32::from(ev.position.x) - r.start_x;
                this.columns.resize(r.col, r.start_w, dx);
                cx.notify();
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, cx| this.end_resize(cx)),
            )
            .relative()
            .child(
                // Measures the pane so the columns can be fitted to it.
                canvas(
                    move |bounds, _, cx| {
                        let w = f32::from(bounds.size.width);
                        if (measured.get() - w).abs() > 0.5 {
                            measured.set(w);
                            // Drawing ignores notifications: re-render once
                            // this frame is done.
                            cx.defer(move |cx| {
                                this.update(cx, |_, cx| cx.notify()).ok();
                            });
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            )
            .children(drag::render_drop_menu(&self.drop_menu))
            .child(self.toolbar(matches, cx))
            .child(self.header(!search, max_lanes, cx))
            .child(
                div()
                    .id("graph-list")
                    .role(gpui_kit::Role::List)
                    .aria_label("Commit history")
                    .flex_1()
                    .min_h_0()
                    .when_some(empty, |d, (icon, title, hint)| {
                        d.child(crate::ui::empty_state(icon, title, hint, cx))
                    })
                    .when(count > 0, |d| {
                        d.child(
                            uniform_list(
                                "graph-rows",
                                count,
                                cx.processor(|this, range: std::ops::Range<usize>, window, cx| {
                                    this.render_rows(range, window, cx)
                                }),
                            )
                            .size_full()
                            .track_scroll(&self.scroll),
                        )
                    }),
            )
    }
}

/// One graph row's background and motion for this frame.
struct RowLook {
    fade: crate::motion::Fade,
    motion: motion::RowMotion,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn column_resizing_clamps_and_drags_the_right_way() {
        let mut c = Columns::default();
        assert_eq!(c.width(Col::Graph, 3), paint::graph_width(3));
        assert_eq!(
            c.width(Col::Graph, 100),
            paint::graph_width(AUTO_GRAPH_LANES)
        );
        c.resize(Col::Graph, 50., 30.);
        assert_eq!(c.width(Col::Graph, 3), 80.);
        c.resize(Col::Graph, 50., -100.);
        assert_eq!(c.graph, Some(24.));
        // Handles left of the fixed columns: dragging right shrinks them.
        c.resize(Col::Author, 140., 20.);
        assert_eq!(c.author, 120.);
        c.resize(Col::Sha, 72., 1000.);
        assert_eq!(c.sha, 50.);
        c.resize(Col::Date, 110., -1000.);
        assert_eq!(c.date, 300.);
        // The Branch / Tag handle is on its right edge, like the graph's.
        c.resize(Col::Refs, 190., 40.);
        assert_eq!(c.refs, 230.);
        c.resize(Col::Refs, 190., -1000.);
        assert_eq!(c.refs, 70.);
    }

    #[test]
    fn description_keeps_its_width_before_other_columns() {
        let c = Columns::default();
        let desc = |f: &Columns, pane: f32, graph: bool| {
            pane - ROW_SLACK
                - f.refs
                - if graph { f.graph.unwrap() } else { 0. }
                - f.author
                - f.date
                - f.sha
        };
        // Not measured yet, or wide enough: nothing changes.
        let f = c.fit(0., 8, true);
        assert_eq!((f.refs, f.graph), (190., Some(paint::graph_width(8))));
        let f = c.fit(2000., 8, true);
        assert_eq!((f.refs, f.author), (190., 156.));
        // A little short: only Branch / Tag gives way.
        let wide = 190. + paint::graph_width(8) + 156. + 110. + 72. + ROW_SLACK + DESC_MIN;
        let f = c.fit(wide - 50., 8, true);
        assert_eq!(f.refs, 140.);
        assert_eq!(f.graph, Some(paint::graph_width(8)));
        assert_eq!(desc(&f, wide - 50., true), DESC_MIN);
        // Shorter: Branch / Tag hits its floor, then the graph narrows.
        let f = c.fit(wide - 150., 8, true);
        assert_eq!(f.refs, REFS_MIN);
        assert_eq!(f.graph, Some(paint::graph_width(8) - 56.));
        assert_eq!(f.author, 156.);
        assert_eq!(desc(&f, wide - 150., true), DESC_MIN);
        // Every column at its floor, and still short: SHA goes, then Date,
        // then Author.
        let floors = REFS_MIN
            + paint::graph_width(GRAPH_MIN_LANES)
            + AUTHOR_MIN
            + DATE_MIN
            + 72.
            + ROW_SLACK
            + DESC_MIN;
        let f = c.fit(floors, 8, true);
        assert_eq!(f.refs, REFS_MIN);
        assert_eq!(f.graph, Some(paint::graph_width(GRAPH_MIN_LANES)));
        assert_eq!((f.author, f.date, f.sha), (AUTHOR_MIN, DATE_MIN, 72.));
        let f = c.fit(floors - 10., 8, true);
        assert_eq!((f.author, f.date, f.sha), (AUTHOR_MIN, DATE_MIN, 0.));
        let f = c.fit(floors - 100., 8, true);
        assert_eq!((f.author, f.date, f.sha), (AUTHOR_MIN, 0., 0.));
        let f = c.fit(400., 8, true);
        assert_eq!((f.author, f.date, f.sha), (0., 0., 0.));
        // A graph already narrower than the floor is not widened, and a hidden
        // graph (search) gives nothing.
        let f = c.fit(500., 1, true);
        assert_eq!(f.graph, Some(paint::graph_width(1)));
        let f = c.fit(wide - 50. - paint::graph_width(8), 8, false);
        assert_eq!(f.refs, 140.);
        assert_eq!(
            desc(&f, wide - 50. - paint::graph_width(8), false),
            DESC_MIN
        );
    }

    #[test]
    fn fingerprint_follows_refs_not_status() {
        let t = crate::testutil::TestRepo::new();
        t.commit("one", &[("a", "1")]);
        let m = RepoModel::open(t.path()).unwrap();
        let f0 = fingerprint(&m);
        t.write("a", "dirty");
        let m2 = RepoModel::open(t.path()).unwrap();
        assert_eq!(fingerprint(&m2), f0);
        t.git(&["tag", "v1"]);
        let m3 = RepoModel::open(t.path()).unwrap();
        assert_ne!(fingerprint(&m3), f0);
    }

    #[test]
    fn columns_and_toggles_round_trip_through_prefs() {
        let mut p = crate::state::GraphPrefs::default();
        assert_eq!(Columns::from_prefs(&p), Columns::default());
        assert_eq!(ViewOptions::from_prefs(&p), ViewOptions::default());
        let mut c = Columns::default();
        c.resize(Col::Graph, 50., 30.);
        c.resize(Col::Sha, 72., 10.);
        c.resize(Col::Refs, 190., 25.);
        c.store(&mut p);
        assert_eq!(Columns::from_prefs(&p), c);
        let v = ViewOptions {
            show_tags: false,
            current_branch_only: true,
            ..ViewOptions::default()
        };
        v.store(&mut p);
        assert_eq!(ViewOptions::from_prefs(&p), v);
    }

    #[test]
    fn drag_and_drop_targets_of_pills_and_rows() {
        let oid = Oid("a".repeat(40));
        let branch = Pill {
            kind: PillKind::Branch {
                is_head: false,
                remotes: vec![],
            },
            name: "feature".into(),
        };
        let (d, t) = pill_drag(&branch, &oid).unwrap();
        assert_eq!(d, BranchDrag::local("feature", Some(oid.clone())));
        assert_eq!(
            t,
            DropTarget::Branch {
                name: "feature".into(),
                remote: false
            }
        );
        let remote = Pill {
            kind: PillKind::Remote,
            name: "origin/main".into(),
        };
        let (d, _) = pill_drag(&remote, &oid).unwrap();
        assert!(d.remote);
        let tag = Pill {
            kind: PillKind::Tag,
            name: "v1".into(),
        };
        assert!(pill_drag(&tag, &oid).is_none());

        let t = crate::testutil::TestRepo::new();
        t.commit("one", &[("a", "1")]);
        t.git(&["branch", "feature"]);
        let m = RepoModel::open(t.path()).unwrap();
        match commit_drop_target(&m.commits[0]) {
            DropTarget::Commit {
                branches, remotes, ..
            } => {
                let mut branches = branches;
                branches.sort();
                assert_eq!(branches, vec!["feature".to_string(), "main".to_string()]);
                assert!(remotes.is_empty());
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn capitalizes_op_names() {
        assert_eq!(capitalize("rebase"), "Rebase");
        assert_eq!(capitalize(""), "");
    }
}
