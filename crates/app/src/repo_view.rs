//! `RepoView`: one repository tab. Owns the [`RepoModel`], the panes, the
//! file watcher and every git write ([`RepoView::run_git_op`]).
//!
//! Panes talk to it through:
//! * reading: `repo_view.read(cx).model()`;
//! * changing the selection: `RepoView::select` / `RepoView::reveal`;
//! * running git: `RepoView::run_git_op` (and `_outcome` / `_then`);
//! * reacting: `cx.subscribe(&repo_view, |this, rv, ev: &RepoEvent, cx| ..)`.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use futures::StreamExt as _;
use futures::channel::mpsc;
use git_core::ops::{OpOutcome, OpState};
use git_core::remote::{FetchOptions, NetOptions, Progress, PullMode, PushOptions};
use git_core::{Oid, Repo};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::{
    ActiveTheme as _, ResizableState, WindowExt as _, h_resizable, resizable_panel, v_flex,
    v_resizable,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnimationExt as _, App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton, ParentElement as _, Render,
    SharedString, Styled as _, Task, Window, div, px,
};

use crate::a11y::Pane;
use crate::actions::*;
use crate::changes_pane::ChangesPane;
use crate::commit_details::CommitDetails;
use crate::dialogs::{self, Field};
use crate::graph_pane::GraphPane;
use crate::model::{self, DetailKind, RepoModel};
use crate::motion::Tween;
use crate::pane_style;
use crate::responsive::{self, PaneFit, Side};
use crate::sidebar::Sidebar;
use crate::watcher::{self, RepoWatcher, WatchRoots};
use crate::{editor::FilesPane, pr::PullRequestsPane, terminal::TerminalPanel};

pub use crate::model::{FileOrigin, RefreshScope, Selection};

/// Events a `RepoView` emits; panes and the workspace subscribe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RepoEvent {
    /// The model was (partly) reloaded: refs, status, commits or worktrees.
    ModelChanged,
    /// `model().selection` changed.
    SelectionChanged,
    /// The centre pane should scroll to (and highlight) this commit.
    Reveal(Oid),
    /// The workspace should open this path in a new tab (worktrees, submodules).
    OpenRepository(PathBuf),
    /// A pane was resized; the workspace persists `pane_sizes`.
    LayoutChanged,
    /// A git operation started or finished (status bar, disabled buttons).
    OperationsChanged,
    /// Commits or pushes made outside Fuji (e.g. by an agent in a terminal):
    /// one line each.
    OutsideActivity(Vec<String>),
    /// An agent (terminal tab or chat) needs the user or finished, and they
    /// aren't looking at it: the workspace notifies.
    AgentAlert(crate::agent_alerts::AgentAlert),
    /// Which agents need the user or finished unseen changed (tab badge,
    /// board cards).
    AgentAttention,
}

/// What the centre pane shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CenterMode {
    #[default]
    Graph,
    Files,
    PullRequests,
    /// The agent worktree board (`crate::board`).
    Worktrees,
    /// Containers, images and volumes of the repository (`crate::containers`).
    Containers,
    /// GitHub Actions runs per branch and worktree (`crate::ci`).
    Ci,
}

impl CenterMode {
    pub const ALL: [CenterMode; 6] = [
        CenterMode::Graph,
        CenterMode::Files,
        CenterMode::PullRequests,
        CenterMode::Worktrees,
        CenterMode::Containers,
        CenterMode::Ci,
    ];
    pub fn label(self) -> &'static str {
        match self {
            CenterMode::Graph => "Graph",
            CenterMode::Files => "Files",
            CenterMode::PullRequests => "Pull Requests",
            CenterMode::Worktrees => "Worktrees",
            CenterMode::Containers => "Containers",
            CenterMode::Ci => "CI",
        }
    }

    /// Full-width modes hide the commit details panel while shown.
    pub fn hides_details(self) -> bool {
        matches!(
            self,
            CenterMode::Worktrees | CenterMode::Containers | CenterMode::Ci
        )
    }
}

/// Describes a write operation for [`RepoView::run_git_op`].
#[derive(Debug, Clone)]
pub struct GitOp {
    /// Shown in the status bar and the undo menu ("Checkout main").
    pub label: String,
    /// Record it in the undo journal (begin before, finish after).
    pub undoable: bool,
    /// What to reload afterwards.
    pub refresh: RefreshScope,
}

impl GitOp {
    /// A non-undoable operation (network ops, undo/redo themselves, ...).
    pub fn new(label: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            undoable: false,
            refresh: RefreshScope::FULL,
        }
    }
    /// An operation recorded in the undo journal.
    pub fn undoable(label: impl Into<String>) -> Self {
        Self {
            undoable: true,
            ..Self::new(label)
        }
    }
    /// Changes what is reloaded afterwards (default: everything).
    #[allow(dead_code)] // shared API for the pane modules
    pub fn refresh(mut self, scope: RefreshScope) -> Self {
        self.refresh = scope;
        self
    }
}

/// What an operation closure gets (on a background thread).
pub struct OpContext {
    pub repo: Repo,
    /// Askpass environment: pass to every fetch/pull/push/clone.
    pub net: Arc<NetOptions>,
    progress: mpsc::UnboundedSender<String>,
}

impl OpContext {
    /// Reports progress text for the status bar.
    #[allow(dead_code)] // shared API for the pane modules
    pub fn report(&self, text: impl Into<String>) {
        let _ = self.progress.unbounded_send(text.into());
    }
    /// A `&mut dyn FnMut(Progress)` sink for git-core's network functions.
    pub fn progress_sink(&self) -> impl FnMut(Progress) + use<> {
        let tx = self.progress.clone();
        move |p: Progress| {
            let text = match p.percent {
                Some(pc) => format!("{} {pc}%", p.phase),
                None => p.phase,
            };
            let _ = tx.unbounded_send(text);
        }
    }
}

/// An operation in flight (status bar).
#[derive(Debug, Clone)]
pub struct RunningOp {
    pub id: u64,
    pub label: SharedString,
    pub progress: Option<SharedString>,
}

/// Pane sizes for persistence.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PaneSizes {
    /// `None` while the sidebar is collapsed.
    pub sidebar: Option<f32>,
    pub detail: Option<f32>,
}

/// Initial layout handed in by the workspace.
#[derive(Debug, Clone, Copy)]
pub struct PaneLayout {
    pub sidebar_width: f32,
    pub detail_width: f32,
    pub sidebar_visible: bool,
    pub detail_visible: bool,
}

pub struct RepoView {
    model: RepoModel,
    net: Arc<NetOptions>,
    focus_handle: FocusHandle,
    layout: Entity<ResizableState>,
    initial: PaneLayout,
    sidebar_visible: bool,
    detail_visible: bool,
    sidebar: Entity<Sidebar>,
    graph: Entity<GraphPane>,
    changes: Entity<ChangesPane>,
    details: Entity<CommitDetails>,
    files: Entity<FilesPane>,
    prs: Entity<PullRequestsPane>,
    board: Entity<crate::board::WorktreeBoard>,
    containers: Entity<crate::containers::ContainersPane>,
    ci: Entity<crate::ci::CiPane>,
    /// Whether the details panel was shown before the Worktrees mode hid
    /// it (the board has its own side panel); restored on leaving.
    detail_before_board: Option<bool>,
    terminal: Entity<TerminalPanel>,
    /// The agent split: the terminal beside a live diff of the worktree its
    /// active tab runs in, in place of the usual panes.
    agent_split: bool,
    live_diff: Entity<crate::live_diff::LiveDiffPane>,
    /// The worktree's dev server beside the live diff (`crate::preview`),
    /// shown in the split when `preview_shown`.
    preview: Entity<crate::preview::PreviewPane>,
    preview_shown: bool,
    preview_layout: Entity<ResizableState>,
    /// The agent chat, shown in the split in place of the terminal when
    /// `chat_shown`.
    chat: Entity<crate::agent_chat::AgentChatPane>,
    chat_shown: bool,
    /// Agents that need the user or finished unseen, as last reported.
    attention: Vec<crate::agent_alerts::AgentAttention>,
    /// The status bar's system stats (CPU, memory, …).
    pub(crate) stats_item: Entity<crate::sysstats::StatsItem>,
    pub(crate) usage_item: Entity<crate::agent_usage::UsageItem>,
    /// The terminals and agents this repository had when it last closed,
    /// offered in a bar until resumed or dismissed (see `resume.rs`).
    resume_offer: Option<crate::resume::RepoSession>,
    /// The agent split's sizes.
    split_layout: Entity<ResizableState>,
    center: CenterMode,
    /// The details/changes diff is shown in the centre pane in place of
    /// `center` (see `diff_focus.rs`).
    diff_expanded: bool,
    /// Bumped on every expand/collapse so the centre's entrance plays again.
    center_gen: usize,
    terminal_visible: bool,
    /// The bottom split's sizes (terminal height).
    terminal_layout: Entity<ResizableState>,
    /// How far each panel has slid in (0 hidden, 1 shown); see `motion`.
    slide: PaneSlide,
    /// The body (between toolbar and status bar) as last measured.
    body_size: crate::ui::Measured,
    /// Where the side panels went last frame (see `responsive`).
    fit: PaneFit,
    /// A side panel that doesn't fit docked, slid in over the centre.
    drawer: Option<Side>,
    running: Vec<RunningOp>,
    next_op_id: u64,
    /// When Fuji's own last git operation finished (its ref moves aren't
    /// outside activity).
    last_op_end: Option<std::time::Instant>,
    loading: bool,
    load_error: Option<SharedString>,
    queued_scope: RefreshScope,
    /// Last quiet background fetch (see `background_fetch.rs`).
    pub(crate) background_fetch: crate::background_fetch::FetchStatus,
    /// How far the toolbar's left group is compacted (measured each frame).
    pub(crate) toolbar_fit: std::rc::Rc<std::cell::RefCell<crate::toolbar::ToolbarFit>>,
    /// Focus regions of the sidebar, centre, details and terminal, for F6
    /// (indexed by `a11y::Pane`).
    pane_regions: [FocusHandle; 4],
    /// Draw the ring around the focused pane: set by F6, cleared by the
    /// next mouse press.
    pane_ring: bool,
    /// The toolbar picker that is open, with its list.
    picker: Option<(
        crate::pickers::PickerKind,
        Entity<crate::picker_list::PickerList>,
    )>,
    _refresh_task: Option<Task<()>>,
    _watcher: Option<RepoWatcher>,
    _watch_task: Task<()>,
}

impl EventEmitter<RepoEvent> for RepoView {}

impl Focusable for RepoView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl RepoView {
    /// The list of the toolbar picker `kind`, when it is open.
    pub fn open_picker(
        &self,
        kind: crate::pickers::PickerKind,
    ) -> Option<Entity<crate::picker_list::PickerList>> {
        self.picker
            .as_ref()
            .filter(|(k, _)| *k == kind)
            .map(|(_, list)| list.clone())
    }

    /// Opens the toolbar picker `kind` with a fresh list, focusing its
    /// filter field.
    pub fn show_picker(
        &mut self,
        kind: crate::pickers::PickerKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let weak = cx.entity().downgrade();
        let close: crate::picker_list::OnPick = std::rc::Rc::new(move |window, cx| {
            weak.update(cx, |v, cx| v.hide_picker(kind, window, cx))
                .ok();
        });
        let list = crate::pickers::build_list(kind, self, close, window, cx);
        let input = list.read(cx).input.clone();
        input.update(cx, |s, cx| s.focus(window, cx));
        self.picker = Some((kind, list));
        cx.notify();
    }

    /// Closes the toolbar picker `kind` (if open) and gives the focus back
    /// to the tab.
    pub fn hide_picker(
        &mut self,
        kind: crate::pickers::PickerKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.picker.as_ref().is_some_and(|(k, _)| *k == kind) {
            self.picker = None;
            window.focus(&self.focus_handle, cx);
            cx.notify();
        }
    }

    /// Creates the tab for an opened repository and starts loading it.
    pub fn new(
        repo: Repo,
        net: Arc<NetOptions>,
        layout: PaneLayout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let this = cx.entity();
        let sidebar = cx.new(|cx| Sidebar::new(this.clone(), window, cx));
        let graph = cx.new(|cx| GraphPane::new(this.clone(), window, cx));
        let changes = cx.new(|cx| ChangesPane::new(this.clone(), window, cx));
        let details = cx.new(|cx| CommitDetails::new(this.clone(), window, cx));
        let files = cx.new(|cx| FilesPane::new(this.clone(), window, cx));
        let prs = cx.new(|cx| PullRequestsPane::new(this.clone(), window, cx));
        let board = cx.new(|cx| crate::board::WorktreeBoard::new(this.clone(), window, cx));
        let containers = cx.new(|cx| {
            crate::containers::ContainersPane::new(this.clone(), repo.workdir.clone(), window, cx)
        });
        let ci = cx.new(|cx| crate::ci::CiPane::new(this.clone(), window, cx));
        let terminal = cx.new(|cx| TerminalPanel::new(this.clone(), window, cx));
        let live_diff = cx.new(|cx| crate::live_diff::LiveDiffPane::new(this.clone(), window, cx));
        let preview = cx.new(|cx| crate::preview::PreviewPane::new(this.clone(), cx));
        let workdir = repo.workdir.clone();
        let chat =
            cx.new(|cx| crate::agent_chat::AgentChatPane::new(this.clone(), workdir, window, cx));
        // The live diff follows the active terminal tab.
        cx.observe(&terminal, |this: &mut Self, _, cx| {
            if this.agent_split && !this.chat_shown {
                this.update_live_target(cx);
            }
            this.check_attention(cx);
            // The toolbar's Run button shows what runs.
            cx.notify();
        })
        .detach();
        cx.subscribe(&terminal, |_, _, ev: &crate::terminal::PanelEvent, cx| match ev {
            crate::terminal::PanelEvent::Alert(alert) => {
                cx.emit(RepoEvent::AgentAlert(alert.clone()));
            }
        })
        .detach();
        cx.observe(&chat, |this: &mut Self, _, cx| this.check_attention(cx))
            .detach();
        // ... or the chat's worktree.
        cx.subscribe_in(
            &chat,
            window,
            |this: &mut Self, _, ev: &crate::agent_chat::ChatEvent, window, cx| match ev {
                crate::agent_chat::ChatEvent::Workdir => {
                    if this.agent_split && this.chat_shown {
                        this.update_live_target(cx);
                    }
                }
                crate::agent_chat::ChatEvent::Reveal(path) => {
                    let path = path.clone();
                    this.live_diff.update(cx, |p, cx| p.reveal(path, cx));
                }
                crate::agent_chat::ChatEvent::ShowTerminal => {
                    this.chat_shown = false;
                    this.update_live_target(cx);
                    let handle = this.terminal.read(cx).focus_target(cx);
                    window.focus(&handle, cx);
                    cx.notify();
                }
                crate::agent_chat::ChatEvent::Alert(kind, text) => {
                    let chat = this.chat.read(cx);
                    // Looking at it already: nothing to say.
                    if window.is_window_active()
                        && this.agent_chat_shown()
                        && chat.focus_handle(cx).contains_focused(window, cx)
                    {
                        let kind = *kind;
                        this.chat.update(cx, |c, cx| {
                            if kind == crate::agent_alerts::AlertKind::Finished {
                                c.acknowledge(cx)
                            }
                        });
                        return;
                    }
                    let worktree = chat.workdir().clone();
                    let worktrees = &this.model.worktrees;
                    let alert = crate::agent_alerts::AgentAlert {
                        kind: *kind,
                        target: crate::agent_alerts::AgentTarget::Chat,
                        agent: chat.agent_name().to_string(),
                        place: crate::terminal::worktree_label(worktrees, &worktree),
                        worktree: crate::terminal::worktree_root(worktrees, &worktree),
                        text: text.clone(),
                    };
                    cx.emit(RepoEvent::AgentAlert(alert));
                }
            },
        )
        .detach();

        // Review comments and Land… from the live diff.
        cx.subscribe_in(
            &live_diff,
            window,
            |this: &mut Self, pane, ev: &crate::live_diff::LiveDiffEvent, window, cx| match ev {
                crate::live_diff::LiveDiffEvent::SendComment { workdir, text } => {
                    let note = this.send_to_agent(workdir, text, window, cx);
                    pane.update(cx, |p, cx| p.set_sent(note, cx));
                }
                crate::live_diff::LiveDiffEvent::Land(workdir) => {
                    // The board reads this view: not while it is being updated.
                    let (dir, board) = (workdir.clone(), this.board.clone());
                    cx.defer(move |cx| board.update(cx, |b, cx| b.land_at(dir, cx)));
                }
            },
        )
        .detach();

        // File watching, debounced.
        let (tx, mut rx) = mpsc::unbounded::<RefreshScope>();
        let watcher = RepoWatcher::start(WatchRoots::from_repo(&repo), tx).ok();
        let watch_task = cx.spawn(async move |this, cx| {
            while let Some(first) = rx.next().await {
                let mut scope = first;
                cx.background_executor().timer(watcher::DEBOUNCE).await;
                while let Ok(more) = rx.try_recv() {
                    scope = scope.merge(more);
                }
                if this
                    .update(cx, |this, cx| this.on_fs_change(scope, cx))
                    .is_err()
                {
                    break;
                }
            }
        });

        let mut model = RepoModel::empty(repo);
        model.commit_limit = crate::state::ui_prefs(cx).graph.commits_per_page;
        let mut view = Self {
            model,
            net,
            focus_handle: cx.focus_handle(),
            layout: cx.new(|_| ResizableState::default()),
            initial: layout,
            sidebar_visible: layout.sidebar_visible,
            detail_visible: layout.detail_visible,
            sidebar,
            graph,
            changes,
            details,
            files,
            prs,
            board,
            containers,
            ci,
            detail_before_board: None,
            terminal,
            agent_split: false,
            chat,
            chat_shown: false,
            attention: Vec::new(),
            stats_item: cx.new(crate::sysstats::StatsItem::new),
            usage_item: cx.new(crate::agent_usage::UsageItem::new),
            resume_offer: None,
            live_diff,
            preview,
            preview_shown: false,
            preview_layout: cx.new(|_| ResizableState::default()),
            split_layout: cx.new(|_| ResizableState::default()),
            center: CenterMode::Graph,
            diff_expanded: false,
            center_gen: 0,
            terminal_visible: false,
            terminal_layout: cx.new(|_| ResizableState::default()),
            slide: PaneSlide::new(layout),
            body_size: Default::default(),
            fit: PaneFit::unmeasured(layout.sidebar_visible, layout.detail_visible),
            drawer: None,
            running: Vec::new(),
            next_op_id: 1,
            last_op_end: None,
            loading: false,
            load_error: None,
            queued_scope: RefreshScope::NONE,
            background_fetch: Default::default(),
            toolbar_fit: Default::default(),
            pane_regions: std::array::from_fn(|_| cx.focus_handle()),
            pane_ring: false,
            picker: None,
            _refresh_task: None,
            _watcher: watcher,
            _watch_task: watch_task,
        };
        view.refresh(RefreshScope::FULL, cx);
        view
    }

    // ----------------------------------------------------------- accessors

    /// What the centre pane shows.
    #[allow(dead_code)] // shared API for the M5 panes
    pub fn center_mode(&self) -> CenterMode {
        self.center
    }

    /// Shows the CI view, on `branch` when given (else on what it showed
    /// last, or the current branch).
    pub fn show_ci(&mut self, branch: Option<String>, cx: &mut Context<Self>) {
        self.set_center_mode(CenterMode::Ci, cx);
        // Deferred: the pane reads this view, which is being updated now.
        let ci = self.ci.clone();
        cx.defer(move |cx| ci.update(cx, |ci, cx| ci.open_branch(branch, cx)));
    }

    /// Switches the centre pane (Graph / Files / Pull Requests).
    pub fn set_center_mode(&mut self, mode: CenterMode, cx: &mut Context<Self>) {
        // Picking a mode (even the current one) closes an expanded diff.
        if self.diff_expanded {
            self.diff_expanded = false;
            self.center_gen += 1;
            cx.notify();
        }
        if self.center != mode {
            if mode.hides_details() {
                if !self.center.hides_details() {
                    self.detail_before_board = Some(self.detail_visible);
                }
                if self.detail_visible {
                    self.set_detail_visible(false, cx);
                }
            } else if self.center.hides_details()
                && self.detail_before_board.take() == Some(true)
                && !self.detail_visible
            {
                self.set_detail_visible(true, cx);
            }
            self.center = mode;
            cx.emit(RepoEvent::LayoutChanged);
            cx.notify();
        }
    }

    /// Whether the bottom terminal panel is shown.
    #[allow(dead_code)] // shared API for the M5 panes
    pub fn terminal_visible(&self) -> bool {
        self.terminal_visible
    }

    /// Shows or hides the bottom terminal panel.
    pub fn set_terminal_visible(&mut self, visible: bool, cx: &mut Context<Self>) {
        if self.terminal_visible != visible {
            self.terminal_visible = visible;
            if visible && !self.slide.terminal_shown() {
                // A fresh split each time it opens, at the default height.
                self.terminal_layout = cx.new(|_| ResizableState::default());
            }
            self.slide.terminal.slide(visible, Instant::now(), cx.reduce_motion());
            cx.notify();
        }
    }

    /// Whether the agent split (terminal | live diff) is shown.
    pub fn agent_split(&self) -> bool {
        self.agent_split
    }

    /// Shows or leaves the agent split. Leaving it keeps the terminal open
    /// at the bottom.
    pub fn set_agent_split(&mut self, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.agent_split == on {
            return;
        }
        self.agent_split = on;
        self.chat_shown = false;
        if on {
            self.drawer = None;
            self.update_live_target(cx);
            // The terminal is part of the split; it stays when the split
            // closes, without sliding in again.
            self.terminal_visible = true;
            self.slide.terminal.slide(true, Instant::now(), true);
            let handle = self.terminal.read(cx).focus_target(cx);
            window.focus(&handle, cx);
        } else {
            self.live_diff.update(cx, |p, cx| p.stop(cx));
            self.preview.update(cx, |p, cx| p.stop(cx));
        }
        cx.emit(RepoEvent::LayoutChanged);
        cx.notify();
    }

    /// The agent split on `worktree`: its terminal tab (an agent's first),
    /// or a new shell there when none runs in it.
    pub fn watch_live(&mut self, worktree: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let panel = self.terminal.clone();
        let found = panel.update(cx, |p, cx| p.activate_tab_in(&worktree, cx));
        if !found {
            panel.update(cx, |p, cx| {
                p.open(worktree, None, None, window, cx);
            });
        }
        if self.agent_split {
            self.update_live_target(cx);
        } else {
            self.set_agent_split(true, window, cx);
        }
    }

    /// The agent chat pane of this repository tab.
    pub fn agent_chat(&self) -> &Entity<crate::agent_chat::AgentChatPane> {
        &self.chat
    }

    /// Agents of this tab that need the user or finished unseen.
    pub fn agent_attention(&self) -> &[crate::agent_alerts::AgentAttention] {
        &self.attention
    }

    /// Recomputes [`Self::agent_attention`]; says so when it changed.
    fn check_attention(&mut self, cx: &mut Context<Self>) {
        let mut now = self.terminal.read(cx).attention(cx);
        let chat = self.chat.read(cx);
        if let Some(kind) = chat.attention() {
            now.push(crate::agent_alerts::AgentAttention {
                kind,
                target: crate::agent_alerts::AgentTarget::Chat,
                worktree: chat.workdir().clone(),
            });
        }
        if now != self.attention {
            self.attention = now;
            cx.emit(RepoEvent::AgentAttention);
            cx.notify();
        }
    }

    /// Shows the Worktrees board with the card of `key` selected.
    pub fn show_board_item(&mut self, key: String, cx: &mut Context<Self>) {
        self.set_center_mode(CenterMode::Worktrees, cx);
        self.board.update(cx, |b, cx| b.select(key, cx));
    }

    /// Shows an agent (its terminal tab, or the chat) and focuses it.
    pub fn show_agent(
        &mut self,
        target: crate::agent_alerts::AgentTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::agent_alerts::AgentTarget;
        match target {
            AgentTarget::Terminal(id) => {
                if !self.terminal.update(cx, |p, cx| p.show_tab(id, cx)) {
                    return;
                }
                if self.agent_split && self.chat_shown {
                    self.chat_shown = false;
                    self.update_live_target(cx);
                }
                if !self.agent_split {
                    self.set_terminal_visible(true, cx);
                }
                let handle = self.terminal.read(cx).focus_target(cx);
                window.focus(&handle, cx);
                cx.notify();
            }
            AgentTarget::Chat => {
                if !self.agent_chat_shown() {
                    self.toggle_agent_chat(window, cx);
                } else {
                    let handle = self.chat.read(cx).input_focus(cx);
                    window.focus(&handle, cx);
                }
                self.chat.update(cx, |c, cx| c.acknowledge(cx));
            }
        }
    }

    /// Whether the split shows the agent chat (else the terminal).
    pub fn agent_chat_shown(&self) -> bool {
        self.agent_split && self.chat_shown
    }

    /// Shows the agent chat beside the live diff, or leaves the split when
    /// the chat is already showing.
    pub fn toggle_agent_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.agent_chat_shown() {
            self.set_agent_split(false, window, cx);
            return;
        }
        // A chat not started yet works where the terminal does.
        let root = self.terminal_root(cx);
        self.chat.update(cx, |c, cx| {
            if c.is_idle() {
                c.set_workdir(root, cx);
            }
        });
        if !self.agent_split {
            self.set_agent_split(true, window, cx);
        }
        self.chat_shown = true;
        self.update_live_target(cx);
        self.chat.update(cx, |c, cx| c.start_if_idle(cx));
        let handle = self.chat.read(cx).input_focus(cx);
        window.focus(&handle, cx);
        cx.notify();
    }

    /// The worktree the active terminal tab runs in (the repository's own
    /// when no tab is open).
    pub(crate) fn terminal_root(&self, cx: &App) -> PathBuf {
        let cwd = self.terminal.read(cx).active_cwd(cx);
        cwd.as_deref()
            .and_then(|cwd| {
                self.model
                    .worktrees
                    .iter()
                    .filter(|w| cwd.starts_with(&w.path))
                    .max_by_key(|w| w.path.components().count())
                    .map(|w| w.path.clone())
            })
            .unwrap_or_else(|| self.model.repo.workdir.clone())
    }

    /// Points the live diff at the chat's worktree when the chat shows,
    /// else at the one the active terminal tab runs in.
    fn update_live_target(&mut self, cx: &mut Context<Self>) {
        let root = if self.chat_shown {
            self.chat.read(cx).workdir().clone()
        } else {
            self.terminal_root(cx)
        };
        let label = crate::terminal::worktree_label(&self.model.worktrees, &root);
        if self.preview_shown {
            let port = crate::run::port(self, &root, cx);
            let (r, l) = (root.clone(), label.clone());
            self.preview.update(cx, |p, cx| p.watch(r, l, port, cx));
        }
        self.live_diff.update(cx, |p, cx| p.watch(root, label, cx));
    }

    /// Shows or hides the preview of the live diff's worktree (opening the
    /// agent split when it is closed).
    pub fn toggle_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let on = !(self.agent_split && self.preview_shown);
        self.preview_shown = on;
        self.live_diff
            .update(cx, |p, cx| p.set_preview_shown(on, cx));
        if on {
            if self.agent_split {
                self.update_live_target(cx);
            } else {
                self.set_agent_split(true, window, cx);
            }
        } else {
            self.preview.update(cx, |p, cx| p.stop(cx));
        }
        cx.notify();
    }

    /// Gives `text` to the agent working in `worktree`: the agent chat
    /// when it runs there (shown first), else a terminal tab running an
    /// agent there, else the clipboard. Returns what happened, in words.
    pub fn send_to_agent(
        &mut self,
        worktree: &Path,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> String {
        let canon = |p: &Path| git_core::cli::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
        let chat_here = {
            let chat = self.chat.read(cx);
            !chat.is_idle() && canon(chat.workdir()) == canon(worktree)
        };
        let to_chat = |this: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
            let name = this.chat.read(cx).agent_name().to_string();
            let now = this.chat.update(cx, |c, cx| c.send_text(text, window, cx));
            if now {
                format!("Sent to {name} in the agent chat.")
            } else {
                format!("{name} is busy: the comment waits in the chat box. Send it when the turn ends.")
            }
        };
        if chat_here && self.chat_shown {
            return to_chat(self, window, cx);
        }
        let sent = self
            .terminal
            .update(cx, |p, cx| p.send_to_agent_in(worktree, text, cx));
        if let Some(name) = sent {
            if self.agent_split && self.chat_shown {
                self.chat_shown = false;
                self.update_live_target(cx);
                cx.notify();
            }
            return format!("Sent to {name} in its terminal tab.");
        }
        if chat_here {
            return to_chat(self, window, cx);
        }
        cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(text.to_string()));
        let label = crate::terminal::worktree_label(&self.model.worktrees, worktree);
        format!(
            "No agent runs in {label} inside Fuji, so the comment was copied. Paste it where the agent runs."
        )
    }

    // ------------------------------------------- closing and resuming

    /// What closing this tab would stop: terminal tabs that still run a
    /// program (agents included) and a chat turn in progress, one label each.
    pub fn running_work(&self, cx: &App) -> Vec<String> {
        let mut out = self.terminal.read(cx).running_labels(cx);
        let chat = self.chat.read(cx);
        if chat.is_working() {
            out.push(format!("Agent chat · {}", chat.agent_name()));
        }
        out
    }

    /// The terminals, agents and chat as they would be resumed.
    pub fn session_snapshot(&self, cx: &App) -> crate::resume::RepoSession {
        let (terminals, active) = self.terminal.read(cx).saved(cx);
        crate::resume::RepoSession {
            terminals,
            active,
            terminal_visible: self.terminal_visible,
            agent_split: self.agent_split,
            chat: self
                .chat
                .read(cx)
                .saved(self.agent_split && self.chat_shown),
            saved_at: crate::resume::now_secs(),
        }
    }

    /// Offers to resume `session` (the bar under the toolbar).
    pub fn set_resume_offer(
        &mut self,
        session: Option<crate::resume::RepoSession>,
        cx: &mut Context<Self>,
    ) {
        self.resume_offer = session.filter(|s| !s.is_empty());
        cx.notify();
    }

    /// The offer to resume is still up (not resumed or dismissed).
    pub fn resume_offer(&self) -> Option<&crate::resume::RepoSession> {
        self.resume_offer.as_ref()
    }

    /// Opens the offered terminals and agents again, the agent chat and
    /// the layout they were in.
    pub fn resume_session(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(saved) = self.resume_offer.take() else {
            return;
        };
        let root = self.model.repo.workdir.clone();
        let panel = self.terminal.clone();
        let mut fresh = Vec::new();
        panel.update(cx, |p, cx| {
            let before = p.tab_count();
            for t in &saved.terminals {
                let resumes = p.open_saved(t, &root, window, cx);
                if t.is_agent() && !resumes && !fresh.contains(&t.name) {
                    fresh.push(t.name.clone());
                }
            }
            if !saved.terminals.is_empty() {
                let ix = before + saved.active.min(saved.terminals.len() - 1);
                p.activate(ix, cx);
            }
        });
        if let Some(chat) = &saved.chat {
            self.chat.update(cx, |c, cx| c.resume(chat, &root, cx));
        }
        if saved.agent_split {
            self.set_agent_split(true, window, cx);
            if saved.chat.as_ref().is_some_and(|c| c.shown) {
                self.chat_shown = true;
                self.update_live_target(cx);
                let handle = self.chat.read(cx).input_focus(cx);
                window.focus(&handle, cx);
            }
        } else if saved.terminal_visible && !saved.terminals.is_empty() {
            self.set_terminal_visible(true, cx);
        }
        if !fresh.is_empty() {
            window.push_notification(
                Notification::info(format!(
                    "Fuji doesn't know how to pick up {}'s conversation, so it started again.",
                    crate::resume::join_and(&fresh)
                )),
                cx,
            );
        }
        cx.emit(RepoEvent::LayoutChanged);
        cx.notify();
    }

    /// The bar offering to resume the last session.
    fn render_resume_bar(&self, cx: &mut Context<Self>) -> Option<gpui_kit::AnyElement> {
        use gpui_kit::component::button::{Button, ButtonVariants as _};
        use gpui_kit::component::{Icon, Sizable as _, h_flex};
        let saved = self.resume_offer.as_ref()?;
        let muted = cx.theme().muted_foreground;
        Some(
            h_flex()
                .id("resume-bar")
                .flex_none()
                .w_full()
                .px_3()
                .py_1()
                .gap_2()
                .items_center()
                .bg(crate::theme::surface_chrome(cx))
                .border_b_1()
                .border_color(crate::theme::hairline(cx))
                .child(
                    Icon::new(crate::icons::IconName::Bot)
                        .small()
                        .text_color(muted),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_sm()
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .child(format!(
                            "Last time this repository had {} open.",
                            saved.summary()
                        )),
                )
                .child(
                    Button::new("resume-session")
                        .small()
                        .primary()
                        .label("Resume")
                        .tooltip(
                            "Agents pick up their last conversation where they can; \
                             shells start again in the same folders",
                        )
                        .on_click(
                            cx.listener(|this, _, window, cx| this.resume_session(window, cx)),
                        ),
                )
                .child(
                    Button::new("dismiss-session")
                        .small()
                        .ghost()
                        .label("Dismiss")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.resume_offer = None;
                            cx.emit(RepoEvent::LayoutChanged);
                            cx.notify();
                        })),
                )
                .into_any_element(),
        )
    }

    #[allow(dead_code)] // shared API for the M5 panes
    pub fn files_pane(&self) -> &Entity<FilesPane> {
        &self.files
    }

    #[allow(dead_code)] // shared API for the M5 panes
    pub fn pull_requests_pane(&self) -> &Entity<PullRequestsPane> {
        &self.prs
    }

    #[allow(dead_code)] // shared API for the M5 panes
    pub fn terminal_panel(&self) -> &Entity<TerminalPanel> {
        &self.terminal
    }

    /// The repository model (read-only; reload via `refresh`).
    pub fn model(&self) -> &RepoModel {
        &self.model
    }

    pub fn repo(&self) -> &Repo {
        &self.model.repo
    }

    /// Current selection (shortcut for `model().selection`).
    pub fn selection(&self) -> &Selection {
        &self.model.selection
    }

    /// Askpass environment for network operations.
    #[allow(dead_code)] // shared API for the pane modules
    pub fn net_options(&self) -> Arc<NetOptions> {
        self.net.clone()
    }

    /// Operations in flight.
    pub fn running_ops(&self) -> &[RunningOp] {
        &self.running
    }

    pub fn is_loading(&self) -> bool {
        self.loading
    }

    /// Last refresh error, if the last refresh failed.
    pub fn load_error(&self) -> Option<&SharedString> {
        self.load_error.as_ref()
    }

    pub fn title(&self) -> String {
        self.model.display_name()
    }

    #[allow(dead_code)] // shared API for the pane modules
    pub fn sidebar(&self) -> &Entity<Sidebar> {
        &self.sidebar
    }

    #[allow(dead_code)] // shared API for the pane modules
    pub fn graph_pane(&self) -> &Entity<GraphPane> {
        &self.graph
    }

    /// Current pane sizes (for persistence).
    pub fn pane_sizes(&self, cx: &App) -> PaneSizes {
        let sizes = self.layout.read(cx).sizes();
        let get = |i: usize| sizes.get(i).map(|p| f32::from(*p)).filter(|w| *w > 0.0);
        PaneSizes {
            sidebar: if self.sidebar_visible { get(0) } else { None },
            detail: if self.detail_visible { get(2) } else { None },
        }
    }

    pub fn set_sidebar_visible(&mut self, visible: bool, cx: &mut Context<Self>) {
        if self.drawer == Some(Side::Left) {
            self.drawer = None;
        }
        self.sidebar_visible = visible;
        self.slide.sidebar.slide(visible, Instant::now(), cx.reduce_motion());
        cx.notify();
    }

    pub fn set_detail_visible(&mut self, visible: bool, cx: &mut Context<Self>) {
        if self.drawer == Some(Side::Right) {
            self.drawer = None;
        }
        self.detail_visible = visible;
        self.slide.detail.slide(visible, Instant::now(), cx.reduce_motion());
        cx.notify();
    }

    /// The body's width as last laid out (0 before the first layout).
    pub fn body_width(&self) -> f32 {
        self.body_size.get().0
    }

    /// Whether `side`'s panel is too wide for the window to dock: its
    /// toggle opens a drawer instead (see `responsive`).
    pub fn panel_compact(&self, side: Side) -> bool {
        self.fit.compact(side)
    }

    /// Whether `side`'s panel is on screen, docked or as a drawer (toolbar
    /// toggle state).
    pub fn panel_shown(&self, side: Side) -> bool {
        if self.drawer == Some(side) {
            return true;
        }
        match side {
            Side::Left => self.sidebar_visible && self.fit.dock_sidebar,
            Side::Right => self.detail_visible && self.fit.dock_detail,
        }
    }

    /// Opens `side`'s drawer, or closes it when it's the one open.
    pub fn toggle_drawer(&mut self, side: Side, cx: &mut Context<Self>) {
        self.drawer = if self.drawer == Some(side) { None } else { Some(side) };
        cx.notify();
    }

    /// Whether a text field in the side panels is composing input-method text.
    fn drawer_input_composing(&self, cx: &App) -> bool {
        self.sidebar.read(cx).composing(cx)
            || self.details.read(cx).composing(cx)
            || self.changes.read(cx).composing(cx)
    }

    pub fn close_drawer(&mut self, cx: &mut Context<Self>) {
        if self.drawer.take().is_some() {
            cx.notify();
        }
    }

    // ----------------------------------------------------------- selection

    /// Changes the selection; emits `SelectionChanged` when it differs.
    pub fn select(&mut self, selection: Selection, cx: &mut Context<Self>) {
        if self.model.selection != selection {
            self.model.selection = selection;
            // Nothing left to show in the centre: back to the graph.
            if self.diff_expanded && self.diff_owner().is_none() {
                self.diff_expanded = false;
                self.center_gen += 1;
            }
            cx.emit(RepoEvent::SelectionChanged);
            cx.notify();
        }
    }

    /// Selects `oid` and asks the centre pane to scroll to it.
    pub fn reveal(&mut self, oid: Oid, cx: &mut Context<Self>) {
        self.select(Selection::Commit(oid.clone()), cx);
        cx.emit(RepoEvent::Reveal(oid));
    }

    /// Asks the workspace to open `path` in a new tab.
    pub fn open_repository(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        cx.emit(RepoEvent::OpenRepository(path));
    }

    // ----------------------------------------------------------- loading

    /// Emits [`RepoEvent::OutsideActivity`] for commits / pushes that moved
    /// branches since `before`, unless Fuji itself is (or just was) running
    /// a git operation.
    fn report_outside_activity(
        &mut self,
        before: &crate::outside_activity::Tips,
        cx: &mut Context<Self>,
    ) {
        use crate::outside_activity::{Activity, Tips, diff};
        use std::time::Duration;
        let Some(refs) = self.model.refs.as_ref() else {
            return;
        };
        let recent = |t: Option<std::time::Instant>, secs| {
            t.is_some_and(|t| t.elapsed() < Duration::from_secs(secs))
        };
        if !self.running.is_empty() || recent(self.last_op_end, 5) {
            return;
        }
        let fetched =
            self.background_fetch.running || recent(self.background_fetch.last_success, 10);
        let lines: Vec<String> = diff(before, &Tips::of(refs))
            .into_iter()
            .filter_map(|a| match a {
                Activity::Committed { branch, oid } => {
                    let subject = self
                        .model
                        .commits
                        .iter()
                        .find(|c| c.oid == oid)
                        .map(|c| c.subject.clone());
                    Some(match subject {
                        Some(s) => format!("New commit on {branch}: {s}"),
                        None => format!("New commit on {branch}"),
                    })
                }
                Activity::Pushed { branch, remote } => {
                    (!fetched).then(|| format!("Pushed {branch} to {remote}"))
                }
            })
            .collect();
        if !lines.is_empty() {
            cx.emit(RepoEvent::OutsideActivity(lines));
        }
    }

    /// Reloads `scope` in the background. Calls while a load runs are merged
    /// into one follow-up load.
    pub fn refresh(&mut self, scope: RefreshScope, cx: &mut Context<Self>) {
        if scope.is_empty() {
            return;
        }
        if self.loading {
            self.queued_scope = self.queued_scope.merge(scope);
            return;
        }
        self.loading = true;
        let repo = self.model.repo.clone();
        let limit = self.model.commit_limit;
        let first_load = self.model.refs.is_none();
        self._refresh_task = Some(cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { model::load(&repo, scope, limit) })
                .await;
            this.update(cx, |this, cx| {
                this.loading = false;
                match result {
                    Ok(loaded) => {
                        let before = this.model.selection.clone();
                        let tips_before = this
                            .model
                            .refs
                            .as_ref()
                            .map(crate::outside_activity::Tips::of);
                        this.model.apply(loaded);
                        if let Some(tips) = tips_before {
                            this.report_outside_activity(&tips, cx);
                        }
                        if first_load {
                            this.model.selection = Selection::initial(&this.model);
                        }
                        this.load_error = None;
                        cx.emit(RepoEvent::ModelChanged);
                        if this.agent_split {
                            this.update_live_target(cx);
                        }
                        if this.model.selection != before {
                            cx.emit(RepoEvent::SelectionChanged);
                        }
                    }
                    Err(e) => this.load_error = Some(error_text_core(&e).into()),
                }
                cx.notify();
                let queued = std::mem::take(&mut this.queued_scope);
                if !queued.is_empty() && this.running.is_empty() {
                    this.refresh(queued, cx);
                } else {
                    this.queued_scope = queued;
                }
            })
            .ok();
        }));
    }

    /// Loads another page of history for the graph.
    pub fn load_more_commits(&mut self, cx: &mut Context<Self>) {
        if self.loading || self.model.history_complete() {
            return;
        }
        self.model.commit_limit += crate::state::ui_prefs(cx).graph.commits_per_page;
        self.refresh(
            RefreshScope {
                commits: true,
                ..RefreshScope::NONE
            },
            cx,
        );
    }

    fn on_fs_change(&mut self, scope: RefreshScope, cx: &mut Context<Self>) {
        if self.running.is_empty() {
            self.refresh(scope, cx);
        } else {
            // The operation refreshes when done; don't show half-states.
            self.queued_scope = self.queued_scope.merge(scope);
        }
    }

    /// Called by the workspace when the window regains focus.
    pub fn on_window_activated(&mut self, cx: &mut Context<Self>) {
        self.on_fs_change(RefreshScope::REFS, cx);
    }

    // ----------------------------------------------------------- git ops

    /// Runs `f` on the background executor as one user-visible operation:
    /// spinner + progress in the status bar, undo journal for undoable ops,
    /// errors as notifications, then a refresh of `op.refresh`. Resolves to
    /// `Some(value)` on success.
    pub fn run_git_op<T, F>(
        &mut self,
        op: GitOp,
        f: F,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<Option<T>>
    where
        T: Send + 'static,
        F: FnOnce(&OpContext) -> anyhow::Result<T> + Send + 'static,
    {
        self.run_git_op_then(op, f, |_, value, _, _| value, window, cx)
    }

    /// Like [`Self::run_git_op`], then runs `then` on the UI thread with the
    /// result (before the refresh finishes).
    pub fn run_git_op_then<T, R, F, G>(
        &mut self,
        op: GitOp,
        f: F,
        then: G,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<Option<R>>
    where
        T: Send + 'static,
        R: 'static,
        F: FnOnce(&OpContext) -> anyhow::Result<T> + Send + 'static,
        G: FnOnce(&mut Self, T, &mut Window, &mut Context<Self>) -> R + 'static,
    {
        let id = self.next_op_id;
        self.next_op_id += 1;
        let label: SharedString = op.label.clone().into();
        self.running.push(RunningOp {
            id,
            label: label.clone(),
            progress: None,
        });
        cx.emit(RepoEvent::OperationsChanged);
        cx.notify();

        let (ptx, mut prx) = mpsc::unbounded::<String>();
        let progress_task = cx.spawn(async move |this, cx| {
            while let Some(text) = prx.next().await {
                let ok = this
                    .update(cx, |this, cx| {
                        if let Some(r) = this.running.iter_mut().find(|r| r.id == id) {
                            r.progress = Some(text.into());
                            cx.notify();
                        }
                    })
                    .is_ok();
                if !ok {
                    break;
                }
            }
        });

        let ctx = OpContext {
            repo: self.model.repo.clone(),
            net: self.net.clone(),
            progress: ptx,
        };
        let undoable = op.undoable;
        let journal_label = op.label.clone();
        let work = cx.background_spawn(async move {
            let pending = if undoable {
                git_core::undo::Journal::open(&ctx.repo)
                    .and_then(|j| j.begin(&ctx.repo, &journal_label))
                    .ok()
            } else {
                None
            };
            let result = f(&ctx);
            if let Some(p) = pending {
                // Records only if something changed and nothing is half-done.
                let _ = p.finish(&ctx.repo);
            }
            result
        });

        let refresh = op.refresh;
        cx.spawn_in(window, async move |this, cx| {
            let result = work.await;
            drop(progress_task);
            this.update_in(cx, |this, window, cx| {
                this.running.retain(|r| r.id != id);
                this.last_op_end = Some(std::time::Instant::now());
                cx.emit(RepoEvent::OperationsChanged);
                let out = match result {
                    Ok(value) => {
                        crate::a11y::announce(crate::a11y::op_announcement(&label, None), cx);
                        Some(then(this, value, window, cx))
                    }
                    Err(e) => {
                        crate::a11y::announce(
                            crate::a11y::op_announcement(&label, Some(&error_text(&e))),
                            cx,
                        );
                        crate::crash::log_error(&label, &error_text(&e));
                        window.push_notification(
                            Notification::error(error_text(&e)).title(label.clone()),
                            cx,
                        );
                        None
                    }
                };
                let scope = refresh.merge(std::mem::take(&mut this.queued_scope));
                this.refresh(scope, cx);
                cx.notify();
                out
            })
            .ok()
            .flatten()
        })
    }

    /// [`Self::run_git_op`] for operations that can stop half-way: shows a
    /// notice on conflicts / stops and selects the working copy.
    pub fn run_git_op_outcome<F>(
        &mut self,
        op: GitOp,
        f: F,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<Option<OpOutcome>>
    where
        F: FnOnce(&OpContext) -> anyhow::Result<OpOutcome> + Send + 'static,
    {
        let label = op.label.clone();
        self.run_git_op_then(
            op,
            f,
            move |this, outcome, window, cx| {
                match &outcome {
                    OpOutcome::Completed => {}
                    OpOutcome::Conflicts(paths) => {
                        let text = format!(
                            "Stopped with conflicts in {} file(s). Resolve them, then Continue or Abort.",
                            paths.len()
                        );
                        crate::a11y::announce(format!("{label}: {text}"), cx);
                        window.push_notification(Notification::warning(text).title(label), cx);
                        this.select(Selection::WorkingCopy, cx);
                    }
                    OpOutcome::Stopped { reason } => {
                        crate::a11y::announce(format!("{label}: {reason}"), cx);
                        window.push_notification(Notification::info(reason.clone()).title(label), cx);
                        this.select(Selection::WorkingCopy, cx);
                    }
                }
                outcome
            },
            window,
            cx,
        )
    }

    // ----------------------------------------------------------- actions

    pub(crate) fn fetch(&mut self, _: &Fetch, window: &mut Window, cx: &mut Context<Self>) {
        self.run_git_op(
            GitOp::new("Fetch"),
            |ctx| {
                let opts = FetchOptions {
                    remote: None,
                    prune: true,
                    tags: false,
                };
                git_core::remote::fetch(&ctx.repo, &opts, &ctx.net, &mut ctx.progress_sink())?;
                Ok(())
            },
            window,
            cx,
        )
        .detach();
    }

    pub(crate) fn pull(&mut self, _: &Pull, window: &mut Window, cx: &mut Context<Self>) {
        self.pull_with(None, window, cx);
    }

    /// Pulls the current branch with `mode`, or as configured (`pull.rebase`,
    /// `pull.ff`) when `None` (the toolbar's Pull options menu).
    pub fn pull_with(
        &mut self,
        mode: Option<git_core::remote::PullMode>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let label = match self.model.current_branch() {
            Some(b) => format!("Pull {b}"),
            None => "Pull".into(),
        };
        let pref = crate::state::ui_prefs(cx).general.pull;
        self.run_git_op(
            GitOp::undoable(label),
            move |ctx| {
                // The toolbar's Pull menu picks a mode; the button follows
                // Settings ▸ General ▸ Pull button.
                let mode = mode.unwrap_or_else(|| pull_mode_for(pref, &ctx.repo));
                git_core::remote::pull(&ctx.repo, mode, &ctx.net, &mut ctx.progress_sink())?;
                Ok(())
            },
            window,
            cx,
        )
        .detach();
    }

    pub(crate) fn push(&mut self, _: &Push, window: &mut Window, cx: &mut Context<Self>) {
        let Some(branch) = self.model.current_branch().map(str::to_string) else {
            window.push_notification(
                Notification::warning("HEAD is detached: check out a branch to push."),
                cx,
            );
            return;
        };
        push_branch(self, branch, window, cx);
    }

    fn stash(&mut self, _: &Stash, window: &mut Window, cx: &mut Context<Self>) {
        self.run_git_op_then(
            GitOp::undoable("Stash changes"),
            |ctx| Ok(git_core::stash::save(&ctx.repo, None, true, false, &[])?),
            |_, oid, window, cx| {
                if oid.is_none() {
                    window.push_notification(
                        Notification::info("There are no local changes to stash."),
                        cx,
                    );
                }
            },
            window,
            cx,
        )
        .detach();
    }

    fn new_branch(&mut self, _: &NewBranch, window: &mut Window, cx: &mut Context<Self>) {
        let start = self.model.selection.commit().cloned();
        let at = start
            .as_ref()
            .map(|o| o.short().to_string())
            .unwrap_or_else(|| "HEAD".into());
        let this = cx.entity().downgrade();
        dialogs::prompt(
            window,
            cx,
            format!("New branch at {at}"),
            vec![Field::new("Name").placeholder("feature/name")],
            "Create & Checkout",
            move |values, window, cx| {
                let name = values[0].clone();
                if name.is_empty() {
                    return;
                }
                let start = start.clone();
                this.update(cx, |this, cx| {
                    this.run_git_op(
                        GitOp::undoable(format!("Create branch {name}")),
                        move |ctx| {
                            git_core::branch::validate_branch_name(&ctx.repo, &name)?;
                            let start = start.as_ref().map(|o| o.as_str());
                            git_core::branch::create(&ctx.repo, &name, start, true)?;
                            Ok(())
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

    fn undo(&mut self, _: &Undo, window: &mut Window, cx: &mut Context<Self>) {
        let Some(label) = self.model.undo.undo_label.clone() else {
            window.push_notification(Notification::info("Nothing to undo."), cx);
            return;
        };
        self.run_git_op_then(
            GitOp::new(format!("Undo {label}")),
            |ctx| Ok(git_core::undo::Journal::open(&ctx.repo)?.undo(&ctx.repo)?),
            |_, label, window, cx| {
                window.push_notification(Notification::info(format!("Undid: {label}")), cx)
            },
            window,
            cx,
        )
        .detach();
    }

    fn redo(&mut self, _: &Redo, window: &mut Window, cx: &mut Context<Self>) {
        let Some(label) = self.model.undo.redo_label.clone() else {
            window.push_notification(Notification::info("Nothing to redo."), cx);
            return;
        };
        self.run_git_op_then(
            GitOp::new(format!("Redo {label}")),
            |ctx| Ok(git_core::undo::Journal::open(&ctx.repo)?.redo(&ctx.repo)?),
            |_, label, window, cx| {
                window.push_notification(Notification::info(format!("Redid: {label}")), cx)
            },
            window,
            cx,
        )
        .detach();
    }

    /// Continue the merge/rebase/cherry-pick in progress.
    pub fn continue_operation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let label = format!("Continue {}", op_state_name(self.model.op_state.as_ref()));
        self.run_git_op_outcome(
            GitOp::new(label),
            |ctx| Ok(git_core::ops::continue_op(&ctx.repo)?),
            window,
            cx,
        )
        .detach();
    }

    /// Skip the current commit of the rebase/cherry-pick in progress.
    pub fn skip_operation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.run_git_op_outcome(
            GitOp::new("Skip commit"),
            |ctx| Ok(git_core::ops::skip_op(&ctx.repo)?),
            window,
            cx,
        )
        .detach();
    }

    /// Abort the operation in progress.
    pub fn abort_operation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = op_state_name(self.model.op_state.as_ref());
        let this = cx.entity().downgrade();
        dialogs::confirm(
            window,
            cx,
            format!("Abort {name}?"),
            "The repository returns to where it was before the operation started.",
            "Abort",
            true,
            move |window, cx| {
                this.update(cx, |this, cx| {
                    this.run_git_op_outcome(
                        GitOp::new(format!("Abort {name}")),
                        |ctx| Ok(git_core::ops::abort_op(&ctx.repo)?),
                        window,
                        cx,
                    )
                    .detach();
                })
                .ok();
            },
        );
    }

    // ------------------------------------------------------ expanded diff

    /// Which panel's diff the details side shows now, if any.
    pub fn diff_owner(&self) -> Option<crate::diff_focus::DiffOwner> {
        use crate::diff_focus::DiffOwner;
        match self.model.selection.detail() {
            DetailKind::Changes { .. } => Some(DiffOwner::Changes),
            DetailKind::Commit { .. } | DetailKind::MultipleCommits(_) => Some(DiffOwner::Details),
            DetailKind::Empty => None,
        }
    }

    pub fn details_pane(&self) -> &Entity<CommitDetails> {
        &self.details
    }

    pub fn changes_pane(&self) -> &Entity<ChangesPane> {
        &self.changes
    }

    /// The diff shows in the centre pane instead of the details panel.
    pub fn diff_expanded(&self) -> bool {
        self.diff_expanded && self.diff_owner().is_some()
    }

    /// Moves the details diff into the centre pane (`true`) or back.
    pub fn set_diff_expanded(&mut self, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        let on = on && self.diff_owner().is_some();
        if self.diff_expanded == on {
            return;
        }
        self.diff_expanded = on;
        self.center_gen += 1;
        if on && let Some(owner) = self.diff_owner() {
            let diff = owner.diff(self, cx);
            window.focus(&diff.focus_handle(cx), cx);
        } else {
            window.focus(&self.focus_handle, cx);
        }
        cx.emit(RepoEvent::LayoutChanged);
        cx.notify();
    }

    pub fn toggle_diff_expanded(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let on = !self.diff_expanded();
        self.set_diff_expanded(on, window, cx);
    }

    /// Opens what the details diff shows in a window of its own.
    pub fn pop_out_diff(&mut self, cx: &mut Context<Self>) {
        let Some(owner) = self.diff_owner() else {
            return;
        };
        let Some(snapshot) = owner.snapshot(self, cx) else {
            return;
        };
        // Outside this update: the new window's diff view reads this view.
        let repo = cx.entity();
        cx.defer(move |cx| crate::diff_focus::open_window(repo, snapshot, cx));
    }

    fn render_detail(&self, cx: &mut Context<Self>) -> gpui_kit::AnyElement {
        match self.model.selection.detail() {
            DetailKind::Changes { .. } => self.changes.clone().into_any_element(),
            DetailKind::Commit { .. } => self.details.clone().into_any_element(),
            DetailKind::MultipleCommits(_) => self.details.clone().into_any_element(),
            DetailKind::Empty => placeholder("Nothing selected", cx),
        }
    }
}

impl RepoView {
    /// The centre pane: the graph, the file browser/editor or the pull
    /// requests. The mode switch lives in the toolbar (`toolbar.rs`).
    fn render_center(&self, cx: &mut Context<Self>) -> gpui_kit::AnyElement {
        if self.diff_expanded
            && let Some(active) = self.diff_owner()
        {
            // The diff grows out of the details panel: it slides in from
            // the right edge and fades up.
            let frame = crate::diff_focus::render_expanded(self, active, cx);
            return div()
                .size_full()
                .bg(cx.theme().background)
                .child(div().relative().size_full().child(frame).with_animation(
                    ("center-diff-in", self.center_gen),
                    crate::motion::animation(crate::motion::PANEL, crate::motion::GROW_CURVE),
                    |el, t| el.opacity(t).left(px(28. * (1. - t))),
                ))
                .into_any_element();
        }
        let content = match self.center {
            CenterMode::Graph => self.graph.clone().into_any_element(),
            CenterMode::Files => self.files.clone().into_any_element(),
            CenterMode::PullRequests => self.prs.clone().into_any_element(),
            CenterMode::Worktrees => self.board.clone().into_any_element(),
            CenterMode::Containers => self.containers.clone().into_any_element(),
            CenterMode::Ci => self.ci.clone().into_any_element(),
        };
        // Switching Graph / Files / Pull requests (or closing an expanded
        // diff) fades the view in and lifts it a few pixels into place.
        let mode = self.center as usize;
        div()
            .size_full()
            .bg(cx.theme().background)
            .child(div().relative().size_full().child(content).with_animation(
                ("center-in", mode * 1_000_000 + self.center_gen),
                crate::motion::animation(crate::motion::TOGGLE, crate::motion::SWAP_CURVE),
                |el, t| el.opacity(t).top(px(6. * (1. - t))),
            ))
            .into_any_element()
    }
}

impl RepoView {
    /// A side panel that doesn't fit docked, over the centre pane. A click
    /// beside it, Escape or its toolbar toggle closes it.
    fn render_drawer(
        &self,
        side: Side,
        detail: Option<gpui_kit::AnyElement>,
        body_w: f32,
        rings: [Option<gpui_kit::Hsla>; 4],
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let (content, width) = match side {
            Side::Left => (
                self.sidebar.clone().into_any_element(),
                responsive::drawer_width(self.slide.sidebar_width, responsive::SIDEBAR_MIN, body_w),
            ),
            Side::Right => (
                detail.unwrap_or_else(|| self.render_detail(cx)),
                responsive::drawer_width(self.slide.detail_width, responsive::DETAIL_MIN, body_w),
            ),
        };
        let pane = match side {
            Side::Left => Pane::Sidebar,
            Side::Right => Pane::Detail,
        };
        let content = pane_region(
            pane,
            &self.pane_regions[pane as usize],
            rings[pane as usize],
            content,
        );
        let shift = match side {
            Side::Left => -width,
            Side::Right => width,
        };
        div()
            .absolute()
            .inset_0()
            .child(
                div()
                    .id("drawer-scrim")
                    .absolute()
                    .inset_0()
                    .bg(gpui_kit::black().opacity(0.12))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| this.close_drawer(cx)),
                    ),
            )
            .child(
                div()
                    .id(match side {
                        Side::Left => "drawer-left",
                        Side::Right => "drawer-right",
                    })
                    .occlude()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .w(px(width))
                    .map(|el| match side {
                        Side::Left => el.left_0().border_r_1(),
                        Side::Right => el.right_0().border_l_1(),
                    })
                    .border_color(crate::theme::hairline(cx))
                    .bg(crate::theme::surface_side(cx))
                    .shadow_lg()
                    .overflow_hidden()
                    .child(content)
                    .with_animation(
                        ("drawer-in", side as usize),
                        crate::motion::animation(crate::motion::PANEL, crate::motion::GROW_CURVE),
                        move |el, t| el.ml(px(shift * (1. - t))),
                    ),
            )
    }
}

impl RepoView {
    /// The panes on screen, in F6 order, each with where focus lands in it.
    fn focus_panes(&self, cx: &App) -> Vec<(Pane, FocusHandle, &'static str)> {
        let mut out = Vec::new();
        if self.agent_split {
            out.push(if self.chat_shown {
                (Pane::Terminal, self.chat.focus_handle(cx), "Agent chat")
            } else {
                (
                    Pane::Terminal,
                    self.terminal.read(cx).focus_target(cx),
                    "Terminal",
                )
            });
            out.push((Pane::Center, self.live_diff.focus_handle(cx), "Live diff"));
            return out;
        }
        if self.drawer == Some(Side::Left) || (self.sidebar_visible && self.fit.dock_sidebar) {
            out.push((Pane::Sidebar, self.sidebar.focus_handle(cx), "Sidebar"));
        }
        let center = if self.diff_expanded && self.diff_owner().is_some() {
            (self.pane_regions[Pane::Center as usize].clone(), "Diff")
        } else {
            match self.center {
                CenterMode::Graph => (self.graph.focus_handle(cx), "Commit graph"),
                CenterMode::Files => (self.files.focus_handle(cx), "Files"),
                CenterMode::PullRequests => (self.prs.focus_handle(cx), "Pull requests"),
                CenterMode::Worktrees => (self.board.focus_handle(cx), "Worktrees"),
                CenterMode::Containers => (self.containers.focus_handle(cx), "Containers"),
                CenterMode::Ci => (self.ci.focus_handle(cx), "CI"),
            }
        };
        out.push((Pane::Center, center.0, center.1));
        if self.drawer == Some(Side::Right) || (self.detail_visible && self.fit.dock_detail) {
            match self.model.selection.detail() {
                DetailKind::Changes { .. } => {
                    out.push((Pane::Detail, self.changes.focus_handle(cx), "Changes"))
                }
                DetailKind::Commit { .. } | DetailKind::MultipleCommits(_) => {
                    out.push((Pane::Detail, self.details.read(cx).list_focus(), "Details"))
                }
                DetailKind::Empty => {}
            }
        }
        if self.terminal_visible {
            out.push((Pane::Terminal, self.terminal.read(cx).focus_target(cx), "Terminal"));
        }
        out
    }

    /// F6 / ⇧F6: moves focus to the next (previous) pane on screen and
    /// rings it.
    fn cycle_pane(&mut self, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        let panes = self.focus_panes(cx);
        let open: Vec<Pane> = panes.iter().map(|(p, _, _)| *p).collect();
        let current = open
            .iter()
            .copied()
            .find(|p| self.pane_regions[*p as usize].contains_focused(window, cx));
        let Some(next) = crate::a11y::cycle(&open, current, back) else {
            return;
        };
        if let Some((_, handle, name)) = panes.into_iter().find(|(p, _, _)| *p == next) {
            window.focus(&handle, cx);
            crate::a11y::announce(name, cx);
            self.pane_ring = true;
            cx.notify();
        }
    }
}

impl RepoView {
    /// The agent split: the terminal on the left, the live diff of its
    /// worktree on the right.
    fn render_agent_split(
        &self,
        rings: [Option<gpui_kit::Hsla>; 4],
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        // With the preview: its own layout state (three panes, not two).
        let (id, state) = if self.preview_shown {
            ("agent-split-preview", &self.preview_layout)
        } else {
            ("agent-split", &self.split_layout)
        };
        pane_style::group(h_resizable(id), cx)
            .with_state(state)
            .child(
                resizable_panel()
                    .size_range(px(responsive::SPLIT_MIN)..gpui_kit::Pixels::MAX)
                    .child(pane_style::pane(
                        pane_region(
                            Pane::Terminal,
                            &self.pane_regions[Pane::Terminal as usize],
                            rings[Pane::Terminal as usize],
                            if self.chat_shown {
                                self.chat.clone().into_any_element()
                            } else {
                                self.terminal.clone().into_any_element()
                            },
                        ),
                        cx,
                    )),
            )
            .child(
                resizable_panel()
                    .size_range(px(responsive::SPLIT_MIN)..gpui_kit::Pixels::MAX)
                    .child(pane_style::pane(
                        pane_region(
                            Pane::Center,
                            &self.pane_regions[Pane::Center as usize],
                            rings[Pane::Center as usize],
                            self.live_diff.clone(),
                        ),
                        cx,
                    )),
            )
            .when(self.preview_shown, |group| {
                group.child(
                    resizable_panel()
                        .size_range(px(responsive::SPLIT_MIN)..gpui_kit::Pixels::MAX)
                        .child(pane_style::pane(self.preview.clone(), cx)),
                )
            })
            .into_any_element()
    }
}

/// A pane's content inside its F6 focus region, with the focus ring on top
/// when `ring` is set.
fn pane_region(
    pane: Pane,
    region: &FocusHandle,
    ring: Option<gpui_kit::Hsla>,
    content: impl IntoElement,
) -> gpui_kit::Div {
    let anchor = match pane {
        Pane::Sidebar => crate::tour::Anchor::Sidebar,
        Pane::Center => crate::tour::Anchor::Center,
        Pane::Detail => crate::tour::Anchor::Detail,
        Pane::Terminal => crate::tour::Anchor::Terminal,
    };
    div()
        .size_full()
        .relative()
        .track_focus(region)
        .child(content)
        .child(crate::tour::anchor(anchor))
        .when_some(ring, |d, color| {
            d.child(div().absolute().inset_0().border_2().border_color(color))
        })
}

fn placeholder(text: impl Into<SharedString>, cx: &App) -> gpui_kit::AnyElement {
    crate::ui::empty_state(
        crate::icons::IconName::GitCommitHorizontal,
        text,
        Some(
            "Pick a commit in the graph, or the working copy to review and commit changes.".into(),
        ),
        cx,
    )
    .into_any_element()
}

/// Push `branch`, setting the upstream when it has none.
pub fn push_branch(
    view: &mut RepoView,
    branch: String,
    window: &mut Window,
    cx: &mut Context<RepoView>,
) {
    view.run_git_op(
        GitOp::new(format!("Push {branch}")),
        move |ctx| {
            let has_upstream = ctx
                .repo
                .config_get(&format!("branch.{branch}.remote"))?
                .is_some();
            let opts = PushOptions {
                local_branch: Some(branch),
                set_upstream: !has_upstream,
                ..Default::default()
            };
            git_core::remote::push(&ctx.repo, &opts, &ctx.net, &mut ctx.progress_sink())?;
            Ok(())
        },
        window,
        cx,
    )
    .detach();
}

/// Settings ▸ General ▸ Default pull, or git's config when it says so.
fn pull_mode_for(pref: crate::state::PullPref, repo: &Repo) -> PullMode {
    use crate::state::PullPref;
    match pref {
        PullPref::GitConfig => pull_mode(repo),
        PullPref::FfOnly => PullMode::FfOnly,
        PullPref::Merge => PullMode::Merge,
        PullPref::Rebase => PullMode::Rebase,
    }
}

/// `pull.rebase` / `pull.ff` decide how to integrate, like `git pull`.
fn pull_mode(repo: &Repo) -> PullMode {
    let rebase = repo.config_get("pull.rebase").ok().flatten();
    if matches!(
        rebase.as_deref(),
        Some("true" | "merges" | "interactive" | "i" | "m")
    ) {
        return PullMode::Rebase;
    }
    if repo.config_get("pull.ff").ok().flatten().as_deref() == Some("only") {
        return PullMode::FfOnly;
    }
    PullMode::Merge
}

/// Human name of an operation in progress.
pub fn op_state_name(state: Option<&OpState>) -> &'static str {
    match state {
        Some(OpState::Merge { .. }) => "merge",
        Some(OpState::Rebase(_)) => "rebase",
        Some(OpState::CherryPick { .. }) => "cherry-pick",
        Some(OpState::Revert { .. }) => "revert",
        Some(OpState::Bisect) => "bisect",
        None => "operation",
    }
}

/// The text to show for an error: git's stderr when there is one.
pub fn error_text(e: &anyhow::Error) -> String {
    if let Some(core) = e.downcast_ref::<git_core::Error>() {
        return error_text_core(core);
    }
    if let Some(net) = e.downcast_ref::<git_core::remote::NetworkError>() {
        return net.to_string();
    }
    format!("{e:#}")
}

fn error_text_core(e: &git_core::Error) -> String {
    match e.stderr() {
        Some(s) if !s.trim().is_empty() => s.trim().to_string(),
        _ => e.to_string(),
    }
}

impl Render for RepoView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let weak = cx.entity().downgrade();
        let detail = self.render_detail(cx);
        let (body_w, body_h) = self.body_size.get();
        let fit = responsive::fit(
            body_w,
            self.sidebar_visible,
            self.detail_visible,
            self.slide.detail_width,
        );
        self.fit = fit;
        // A drawer whose panel fits again goes back to the split.
        if self.drawer.is_some_and(|side| !fit.compact(side)) {
            self.drawer = None;
        }
        // The split's saved sizes, capped to what the window lays out, so a
        // slide covers the width the panel really has.
        let mut sizes = self.layout.read(cx).sizes().clone();
        if let Some(s) = sizes.get_mut(0) {
            *s = (*s).min(px(fit.sidebar_max));
        }
        if let Some(d) = sizes.get_mut(2) {
            *d = (*d).min(px(fit.detail_max));
        }
        let mut frame =
            self.slide
                .frame(&sizes, self.terminal_layout.read(cx).sizes(), cx.reduce_motion());
        if frame.moving {
            window.request_animation_frame();
        }
        if !fit.dock_sidebar {
            frame.sidebar_shown = false;
            frame.left = 0.;
        }
        if !fit.dock_detail {
            frame.detail_shown = false;
            frame.right = 0.;
        }
        let drawer = self.drawer;
        let accent = crate::theme::accent(cx);
        let rings = [Pane::Sidebar, Pane::Center, Pane::Detail, Pane::Terminal].map(|p| {
            (self.pane_ring && self.pane_regions[p as usize].contains_focused(window, cx))
                .then_some(accent)
        });
        let (detail, drawer_detail) = if drawer == Some(Side::Right) {
            (None, Some(detail))
        } else {
            (Some(detail), None)
        };
        let panes = pane_style::group(h_resizable("repo-panes"), cx)
            .with_state(&self.layout)
            .on_resize(move |_, _, cx| {
                weak.update(cx, |_, cx| cx.emit(RepoEvent::LayoutChanged))
                    .ok();
            })
            .child(
                resizable_panel()
                    .size(px(self.initial.sidebar_width))
                    .size_range(px(responsive::SIDEBAR_MIN)..px(fit.sidebar_max))
                    .fixed()
                    .visible(frame.sidebar_shown)
                    .when(frame.sidebar_shown, |p| {
                        p.child(pane_style::pane(
                            div().size_full().bg(crate::theme::surface_side(cx)).child(
                                pane_region(
                                    Pane::Sidebar,
                                    &self.pane_regions[Pane::Sidebar as usize],
                                    rings[Pane::Sidebar as usize],
                                    self.sidebar.clone(),
                                ),
                            ),
                            cx,
                        ))
                    }),
            )
            .child(
                resizable_panel()
                    .size_range(px(responsive::CENTER_MIN)..gpui_kit::Pixels::MAX)
                    .child(pane_style::pane(
                        pane_region(
                            Pane::Center,
                            &self.pane_regions[Pane::Center as usize],
                            rings[Pane::Center as usize],
                            self.render_center(cx),
                        ),
                        cx,
                    )),
            )
            .child(
                resizable_panel()
                    .size(px(self.initial.detail_width))
                    .size_range(px(responsive::DETAIL_MIN)..px(fit.detail_max))
                    .fixed()
                    .visible(frame.detail_shown)
                    .when_some(detail.filter(|_| frame.detail_shown), |p, detail| {
                        p.child(pane_style::pane(
                            div().size_full().bg(crate::theme::surface_side(cx)).child(
                                pane_region(
                                    Pane::Detail,
                                    &self.pane_regions[Pane::Detail as usize],
                                    rings[Pane::Detail as usize],
                                    detail,
                                ),
                            ),
                            cx,
                        ))
                    }),
            );

        // The panes slide by moving the whole split: a panel on its way in
        // or out sits partly past the edge (clipped), and the centre widens
        // or narrows with it frame by frame.
        let panes = slide_frame(panes.into_any_element(), frame.left, frame.right, 0.);
        let body = if self.agent_split {
            self.render_agent_split(rings, cx)
        } else if frame.terminal_shown {
            let split = pane_style::group(v_resizable("repo-terminal"), cx)
                .with_state(&self.terminal_layout)
                .child(resizable_panel().child(panes))
                .child(
                    resizable_panel()
                        .size(px(TERMINAL_HEIGHT))
                        .size_range(
                            px(responsive::TERMINAL_MIN_H)..px(responsive::terminal_max(body_h)),
                        )
                        // Keeps its height while it slides and when the
                        // window resizes; the panes above take the change.
                        .fixed()
                        .child(pane_style::pane(
                            pane_region(
                                Pane::Terminal,
                                &self.pane_regions[Pane::Terminal as usize],
                                rings[Pane::Terminal as usize],
                                self.terminal.clone(),
                            ),
                            cx,
                        )),
                );
            slide_frame(split.into_any_element(), 0., 0., frame.bottom).into_any_element()
        } else {
            panes.into_any_element()
        };

        v_flex()
            .key_context("RepoView")
            .track_focus(&self.focus_handle)
            .size_full()
            .on_action(cx.listener(|this, _: &Refresh, _, cx| this.refresh(RefreshScope::FULL, cx)))
            .on_action(cx.listener(Self::fetch))
            .on_action(cx.listener(Self::pull))
            .on_action(cx.listener(Self::push))
            .on_action(cx.listener(Self::stash))
            .on_action(cx.listener(Self::new_branch))
            .on_action(cx.listener(Self::undo))
            .on_action(cx.listener(Self::redo))
            .on_action(
                cx.listener(|this, _: &ContinueOperation, w, cx| this.continue_operation(w, cx)),
            )
            .on_action(cx.listener(|this, _: &SkipOperation, w, cx| this.skip_operation(w, cx)))
            .on_action(cx.listener(|this, _: &AbortOperation, w, cx| this.abort_operation(w, cx)))
            .on_action(cx.listener(|_, _: &FileHistory, w, cx| {
                crate::file_history::open_for_selection(cx.entity(), w, cx);
            }))
            .on_action(cx.listener(|_, _: &InteractiveRebase, w, cx| {
                crate::rebase_view::open_default(cx.entity(), w, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenInEditor, w, cx| {
                crate::integrations::open_in_editor(this.model.repo.workdir.clone(), w, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenInTerminal, w, cx| {
                crate::integrations::open_in_terminal(this.model.repo.workdir.clone(), w, cx);
            }))
            .on_action(cx.listener(|_, _: &ResolveConflicts, w, cx| {
                crate::conflict_view::open(cx.entity(), None, w, cx);
            }))
            .on_action(
                cx.listener(|this, _: &ShowGraph, _, cx| {
                    this.set_center_mode(CenterMode::Graph, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &ShowFiles, _, cx| {
                    this.set_center_mode(CenterMode::Files, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &ShowPullRequests, _, cx| {
                this.set_center_mode(CenterMode::PullRequests, cx)
            }))
            .on_action(cx.listener(|this, _: &ShowWorktrees, _, cx| {
                this.set_center_mode(CenterMode::Worktrees, cx)
            }))
            .on_action(cx.listener(|this, _: &ShowCi, _, cx| this.show_ci(None, cx)))
            .on_action(cx.listener(|this, _: &ShowContainers, _, cx| {
                this.set_center_mode(CenterMode::Containers, cx)
            }))
            .on_action(cx.listener(|this, _: &ExpandDiff, w, cx| this.toggle_diff_expanded(w, cx)))
            .on_action(cx.listener(|this, _: &PopOutDiff, _, cx| this.pop_out_diff(cx)))
            .on_action(cx.listener(|this, _: &ToggleTerminal, w, cx| {
                if this.agent_split {
                    // Hiding the terminal closes the split it is half of.
                    this.set_agent_split(false, w, cx);
                    this.set_terminal_visible(false, cx);
                    return;
                }
                let v = !this.terminal_visible;
                this.set_terminal_visible(v, cx)
            }))
            .on_action(cx.listener(|this, _: &FocusNextPane, w, cx| this.cycle_pane(false, w, cx)))
            .on_action(cx.listener(|this, _: &FocusPreviousPane, w, cx| {
                this.cycle_pane(true, w, cx)
            }))
            .capture_any_mouse_down(cx.listener(|this, _, _, cx| {
                if this.pane_ring {
                    this.pane_ring = false;
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|_, _: &CommandPalette, w, cx| {
                crate::palette::open(cx.entity(), w, cx);
            }))
            .map(|el| crate::pr::bind_actions(el, &self.prs))
            .map(|el| crate::board::bind_actions(el, &self.board))
            .map(|el| crate::containers::bind_actions(el, &self.containers))
            .map(|d| crate::terminal::repo_view_actions(d, cx))
            .map(|el| crate::editor::register_repo_actions(el, cx))
            .map(|el| crate::lfs::bind_actions(el, cx))
            .map(|el| crate::run::bind_actions(el, cx))
            .map(|el| crate::preview::bind_actions(el, cx))
            .bg(cx.theme().background)
            .child(crate::toolbar::render(self, window, cx))
            .when_some(self.render_resume_bar(cx), |el, bar| el.child(bar))
            .when(drawer.is_some(), |el| {
                el.on_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                    // Esc during input-method composition cancels the
                    // composition, not the drawer.
                    if ev.keystroke.key == "escape" && !this.drawer_input_composing(cx) {
                        this.close_drawer(cx);
                        cx.stop_propagation();
                    }
                }))
            })
            .child(
                pane_style::frame(div().flex_1().min_h_0().relative(), cx)
                    .child(body)
                    .child(crate::ui::measure(&self.body_size, cx.entity().downgrade()))
                    .child(crate::tour::anchor(crate::tour::Anchor::Body))
                    .child(crate::a11y::live_region(cx))
                    .when_some(drawer, |el, side| {
                        el.child(self.render_drawer(side, drawer_detail, body_w, rings, cx))
                    }),
            )
            .child(
                div()
                    .relative()
                    .flex_none()
                    .w_full()
                    .child(crate::status_bar::render(self, window, cx))
                    .child(crate::tour::anchor(crate::tour::Anchor::StatusBar)),
            )
    }
}

/// Default height of the bottom terminal.
const TERMINAL_HEIGHT: f32 = 260.;

/// The side and bottom panels sliding in and out.
struct PaneSlide {
    sidebar: Tween,
    detail: Tween,
    terminal: Tween,
    /// Last measured sizes, for sliding a panel whose split hasn't laid it
    /// out yet (just revealed) or has already let it go.
    sidebar_width: f32,
    detail_width: f32,
    terminal_height: f32,
}

/// One frame of [`PaneSlide`]: which panels are in the layout and how far
/// past each edge the split reaches.
#[derive(Debug, Clone, Copy, PartialEq)]
struct SlideFrame {
    sidebar_shown: bool,
    detail_shown: bool,
    terminal_shown: bool,
    left: f32,
    right: f32,
    bottom: f32,
    moving: bool,
}

impl PaneSlide {
    fn new(layout: PaneLayout) -> Self {
        let at = |shown: bool| Tween::settled(if shown { 1. } else { 0. });
        Self {
            sidebar: at(layout.sidebar_visible),
            detail: at(layout.detail_visible),
            terminal: at(false),
            sidebar_width: layout.sidebar_width,
            detail_width: layout.detail_width,
            terminal_height: TERMINAL_HEIGHT,
        }
    }

    /// Whether the terminal is on screen at all (shown or sliding).
    fn terminal_shown(&self) -> bool {
        self.terminal.target() > 0. || self.terminal.is_running_at(Instant::now(), false)
    }

    fn frame(
        &mut self,
        panes: &[gpui_kit::Pixels],
        split: &[gpui_kit::Pixels],
        reduce: bool,
    ) -> SlideFrame {
        self.frame_at(
            panes.iter().map(|p| f32::from(*p)).collect::<Vec<_>>().as_slice(),
            split.iter().map(|p| f32::from(*p)).collect::<Vec<_>>().as_slice(),
            Instant::now(),
            reduce,
        )
    }

    fn frame_at(&mut self, panes: &[f32], split: &[f32], now: Instant, reduce: bool) -> SlideFrame {
        let measured = |sizes: &[f32], i: usize| sizes.get(i).copied().filter(|v| *v > 0.);
        let (s, d, t) = (
            self.sidebar.value_at(now, reduce),
            self.detail.value_at(now, reduce),
            self.terminal.value_at(now, reduce),
        );
        // Remember sizes while a panel is fully in, so its slide out (and
        // the next slide in) covers exactly its width.
        if s >= 1. {
            if let Some(w) = measured(panes, 0) {
                self.sidebar_width = w;
            }
        }
        if d >= 1. {
            if let Some(w) = measured(panes, 2) {
                self.detail_width = w;
            }
        }
        if t >= 1. {
            if let Some(h) = measured(split, 1) {
                self.terminal_height = h;
            }
        }
        let moving = [&self.sidebar, &self.detail, &self.terminal]
            .iter()
            .any(|tw| tw.is_running_at(now, reduce));
        // On screen while heading in or still on its way out.
        let on = |v: f32, tw: &Tween| v > 0. || tw.target() > 0.;
        let (son, don, ton) = (
            on(s, &self.sidebar),
            on(d, &self.detail),
            on(t, &self.terminal),
        );
        SlideFrame {
            sidebar_shown: son,
            detail_shown: don,
            terminal_shown: ton,
            left: if son { self.sidebar_width * (1. - s) } else { 0. },
            right: if don { self.detail_width * (1. - d) } else { 0. },
            bottom: if ton { self.terminal_height * (1. - t) } else { 0. },
            moving,
        }
    }
}

/// `inner` laid out `left`/`right`/`bottom` pixels past this box's edges
/// and clipped to it.
fn slide_frame(inner: gpui_kit::AnyElement, left: f32, right: f32, bottom: f32) -> gpui_kit::Div {
    div().relative().size_full().overflow_hidden().child(
        div()
            .absolute()
            .top_0()
            .left(px(-left))
            .right(px(-right))
            .bottom(px(-bottom))
            .child(inner),
    )
}

#[cfg(test)]
mod slide_tests {
    use super::*;
    use crate::motion::PANEL;

    fn layout(sidebar: bool, detail: bool) -> PaneLayout {
        PaneLayout {
            sidebar_width: 240.,
            detail_width: 400.,
            sidebar_visible: sidebar,
            detail_visible: detail,
        }
    }

    #[test]
    fn settled_panels_sit_flush() {
        let mut slide = PaneSlide::new(layout(true, false));
        let f = slide.frame_at(&[250., 800., 0.], &[], Instant::now(), false);
        assert!(f.sidebar_shown && !f.detail_shown && !f.terminal_shown && !f.moving);
        assert_eq!((f.left, f.right, f.bottom), (0., 0., 0.));
    }

    #[test]
    fn hiding_the_sidebar_slides_it_past_the_left_edge_then_drops_it() {
        let mut slide = PaneSlide::new(layout(true, true));
        let t0 = Instant::now();
        // Measured at its dragged width.
        slide.frame_at(&[250., 600., 400.], &[], t0, false);
        slide.sidebar.slide(false, t0, false);
        let mid = slide.frame_at(&[250., 600., 400.], &[], t0 + PANEL / 2, false);
        assert!(mid.sidebar_shown && mid.moving);
        assert!(mid.left > 0. && mid.left < 250., "{}", mid.left);
        assert_eq!(mid.right, 0.);
        let end = slide.frame_at(&[250., 600., 400.], &[], t0 + PANEL, false);
        assert!(!end.sidebar_shown && !end.moving);
        assert_eq!(end.left, 0.);
        // Coming back starts fully off screen, at the remembered width.
        let t1 = t0 + PANEL * 2;
        slide.sidebar.slide(true, t1, false);
        let start = slide.frame_at(&[0., 850., 400.], &[], t1, false);
        assert!(start.sidebar_shown);
        assert_eq!(start.left, 250.);
    }

    #[test]
    fn terminal_rises_from_the_bottom() {
        let mut slide = PaneSlide::new(layout(true, true));
        let t0 = Instant::now();
        slide.terminal.slide(true, t0, false);
        let f = slide.frame_at(&[], &[], t0, false);
        assert!(f.terminal_shown);
        assert_eq!(f.bottom, TERMINAL_HEIGHT);
        let f = slide.frame_at(&[], &[500., 260.], t0 + PANEL, false);
        assert_eq!(f.bottom, 0.);
    }

    #[test]
    fn reduce_motion_snaps() {
        let mut slide = PaneSlide::new(layout(false, false));
        let t0 = Instant::now();
        slide.detail.slide(true, t0, true);
        let f = slide.frame_at(&[], &[], t0, true);
        assert!(f.detail_shown && !f.moving);
        assert_eq!(f.right, 0.);
    }
}
