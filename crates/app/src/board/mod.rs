//! CONTRACT: `WorktreeBoard` is created once per repository tab by
//! `RepoView::new` (`WorktreeBoard::new(repo_view, window, cx)`) and rendered
//! by `RepoView` when the centre mode is Worktrees. Palette entries are in
//! [`commands`] (`actions.rs` lists them); `RepoView`'s render calls
//! [`bind_actions`] so they reach this pane.
//!
//! The board shows every linked worktree of the repository (one per coding
//! agent) against a base branch, grouped by status in the manner of an
//! issue tracker: dense rows, keyboard first, a side panel for one item and
//! a full-width review with line comments. Landing (rebase / merge / squash
//! into the base) and removing a worktree always go through a dialog.
//!
//! Data: git facts come from `git_core::board` (computed on each refresh);
//! what the person and the agents add (priority, labels, notes, reviews,
//! comments, agent reports, activity, saved views, estimates, assignees,
//! cycles and members) lives in
//! `<git common dir>/fuji/board.json` (`git_core::board_store`), which
//! `fuji mcp` writes too. The pane polls that file's mtime while shown.
//! CI comes from the forge (`Forge::commit_checks`) when one is set up for
//! the Pull Requests pane.

mod agent_work;
mod cleanup;
mod issues;
pub mod logic;
mod start;
mod view;

use std::cell::Cell;
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use forge::Forge;
use git_core::board::{self, BoardEntry, LandMethod, LandOutcome};
use git_core::board_store::{
    self, Actor, BoardData, LandedRecord, LineComment, Priority, Reply, ReviewMark, SavedView,
    Verdict,
};
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::input::{InputEvent, InputState, TextareaState};
use gpui_kit::component::notification::Notification;
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, ClipboardItem, Context, Div, Entity, FocusHandle,
    Focusable, InteractiveElement as _, KeyDownEvent, SharedString, Subscription, Task, Window,
};

use crate::actions::CommandEntry;
use crate::diff_view::lines::LineRef;
use crate::diff_view::{DiffSource, DiffView};
use crate::repo_view::{CenterMode, GitOp, RefreshScope, RepoEvent, RepoView};
use logic::{Ci, Row, ViewSel};

gpui_kit::actions!(
    worktree_board,
    [
        RefreshBoard,
        ApproveWorktree,
        RequestWorktreeChanges,
        LandWorktree,
        RemoveWorktree,
        CleanUpWorktrees,
        CopyReviewForAgent,
        ToggleBoardLayout,
        SaveBoardView,
        ShowBoardInbox,
        SetWorktreeLabels,
        ChangeBoardBase,
        CopyMcpSetup,
        AssignWorktree,
        AssignWorktreeToMe,
        CycleWorktreeEstimate,
        ToggleWorktreeInCycle,
        StartBoardCycle,
        EndBoardCycle,
        ShowMyWorktrees,
        ShowCurrentCycle,
        StartAgentFromBoard,
        CompareWorktrees,
        SendReviewToAgent,
        AddBoardIssues,
    ]
);

/// How often the board looks at `board.json` while shown.
const POLL: Duration = Duration::from_secs(3);
/// Every this many polls, the worktrees themselves are reloaded.
const FULL_EVERY: u64 = 5;
/// The line agents use to add the MCP server to Claude Code.
pub const MCP_COMMAND: &str = "claude mcp add fuji -- fuji mcp";

/// Palette entries owned by this module.
pub fn commands() -> Vec<CommandEntry> {
    let e = |name: &'static str, action: fn() -> Box<dyn gpui_kit::Action>| CommandEntry {
        category: "Worktrees",
        name,
        action,
    };
    vec![
        e("Worktrees: Start Agent…", || {
            Box::new(StartAgentFromBoard)
        }),
        e("Worktrees: Add GitHub / Linear Issues…", || {
            Box::new(AddBoardIssues)
        }),
        e("Worktrees: Refresh", || Box::new(RefreshBoard)),
        e("Worktrees: Approve", || Box::new(ApproveWorktree)),
        e("Worktrees: Request Changes", || {
            Box::new(RequestWorktreeChanges)
        }),
        e("Worktrees: Land on Base…", || Box::new(LandWorktree)),
        e("Worktrees: Remove Worktree…", || Box::new(RemoveWorktree)),
        e("Worktrees: Clean Up Merged and Stale…", || {
            Box::new(CleanUpWorktrees)
        }),
        e("Worktrees: Copy Review for Agent", || {
            Box::new(CopyReviewForAgent)
        }),
        e("Worktrees: Send Review to Agent", || {
            Box::new(SendReviewToAgent)
        }),
        e("Worktrees: Compare Two Worktrees", || {
            Box::new(CompareWorktrees)
        }),
        e("Worktrees: Toggle List / Board", || {
            Box::new(ToggleBoardLayout)
        }),
        e("Worktrees: Save View…", || Box::new(SaveBoardView)),
        e("Worktrees: Inbox", || Box::new(ShowBoardInbox)),
        e("Worktrees: Set Labels…", || Box::new(SetWorktreeLabels)),
        e("Worktrees: Change Base Branch…", || {
            Box::new(ChangeBoardBase)
        }),
        e("Worktrees: Copy MCP Setup Command", || {
            Box::new(CopyMcpSetup)
        }),
        e("Worktrees: Assign…", || Box::new(AssignWorktree)),
        e("Worktrees: Assign to Me", || Box::new(AssignWorktreeToMe)),
        e("Worktrees: Change Estimate", || {
            Box::new(CycleWorktreeEstimate)
        }),
        e("Worktrees: Add to / Remove from Current Cycle", || {
            Box::new(ToggleWorktreeInCycle)
        }),
        e("Worktrees: Start Cycle…", || Box::new(StartBoardCycle)),
        e("Worktrees: End Current Cycle", || Box::new(EndBoardCycle)),
        e("Worktrees: My Work", || Box::new(ShowMyWorktrees)),
        e("Worktrees: Current Cycle", || Box::new(ShowCurrentCycle)),
    ]
}

/// Registers this module's actions on the repository tab's root element.
/// Each one shows the Worktrees mode first.
pub fn bind_actions(el: Div, pane: &Entity<WorktreeBoard>) -> Div {
    fn on<A: gpui_kit::Action>(
        el: Div,
        pane: &Entity<WorktreeBoard>,
        f: fn(&mut WorktreeBoard, &mut Window, &mut Context<WorktreeBoard>),
    ) -> Div {
        let pane = pane.clone();
        el.on_action(move |_: &A, window, cx| {
            pane.update(cx, |p, cx| {
                p.show(cx);
                f(p, window, cx)
            })
        })
    }
    let el = on::<StartAgentFromBoard>(el, pane, |p, w, cx| p.open_start_agent(w, cx));
    let el = on::<AddBoardIssues>(el, pane, |p, w, cx| p.open_add_issues(w, cx));
    let el = on::<RefreshBoard>(el, pane, |p, _, cx| p.reload(cx));
    let el = on::<ApproveWorktree>(el, pane, |p, _, cx| p.set_verdict(Verdict::Approved, cx));
    let el = on::<RequestWorktreeChanges>(el, pane, |p, _, cx| {
        p.set_verdict(Verdict::ChangesRequested, cx)
    });
    let el = on::<LandWorktree>(el, pane, |p, w, cx| p.open_land(w, cx));
    let el = on::<RemoveWorktree>(el, pane, |p, w, cx| p.open_remove(w, cx));
    let el = on::<CleanUpWorktrees>(el, pane, |p, w, cx| p.open_cleanup(w, cx));
    let el = on::<CopyReviewForAgent>(el, pane, |p, _, cx| p.copy_review(cx));
    let el = on::<SendReviewToAgent>(el, pane, |p, w, cx| p.send_review(w, cx));
    let el = on::<CompareWorktrees>(el, pane, |p, _, cx| p.compare(cx));
    let el = on::<ToggleBoardLayout>(el, pane, |p, _, cx| p.toggle_layout(cx));
    let el = on::<SaveBoardView>(el, pane, |p, w, cx| p.open_save_view(w, cx));
    let el = on::<ShowBoardInbox>(el, pane, |p, _, cx| p.set_view(ViewSel::Inbox, cx));
    let el = on::<SetWorktreeLabels>(el, pane, |p, w, cx| p.open_labels(w, cx));
    let el = on::<ChangeBoardBase>(el, pane, |p, w, cx| p.open_base(w, cx));
    let el = on::<CopyMcpSetup>(el, pane, |p, _, cx| p.copy_mcp(cx));
    let el = on::<AssignWorktree>(el, pane, |p, w, cx| p.open_assign(w, cx));
    let el = on::<AssignWorktreeToMe>(el, pane, |p, _, cx| {
        let me = p.me.clone();
        p.set_assignee(Some(me), cx)
    });
    let el = on::<CycleWorktreeEstimate>(el, pane, |p, _, cx| p.cycle_estimate(cx));
    let el = on::<ToggleWorktreeInCycle>(el, pane, |p, _, cx| p.toggle_cycle(cx));
    let el = on::<StartBoardCycle>(el, pane, |p, w, cx| p.open_start_cycle(w, cx));
    let el = on::<EndBoardCycle>(el, pane, |p, _, cx| p.end_cycle(cx));
    let el = on::<ShowMyWorktrees>(el, pane, |p, _, cx| p.set_view(ViewSel::Mine, cx));
    on::<ShowCurrentCycle>(el, pane, |p, _, cx| p.set_view(ViewSel::Cycle, cx))
}

// ---------------------------------------------------------------- state

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Layout {
    #[default]
    List,
    Board,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Tab {
    #[default]
    Overview,
    Activity,
}

enum ForgeLink {
    Idle,
    Connecting,
    Ready(Arc<dyn Forge>),
    /// Not available (no forge remote, no credentials); CI shows nothing.
    Off,
}

struct Inputs {
    search: Entity<InputState>,
    note: Entity<TextareaState>,
    comment: Entity<TextareaState>,
    reply: Entity<TextareaState>,
}

/// One worktree being landed.
#[derive(Debug, Clone)]
struct LandItem {
    key: String,
    path: PathBuf,
    title: String,
    commits: usize,
    cleanup: bool,
    /// The issue the work is for; closed after landing when asked.
    issue: Option<board_store::IssueRef>,
}

/// What landing one worktree came to.
enum Landed {
    Done {
        key: String,
        tip: String,
        removed: Option<String>,
        issue: Option<Box<board_store::IssueRef>>,
    },
    Conflicts {
        key: String,
        paths: Vec<String>,
    },
    Failed {
        key: String,
        error: String,
    },
}

pub struct WorktreeBoard {
    repo_view: Entity<RepoView>,
    window: AnyWindowHandle,
    focus_handle: FocusHandle,
    base: Option<String>,
    entries: Vec<BoardEntry>,
    data: BoardData,
    /// The person using the board: git `user.name` ("You" when unset).
    pub(crate) me: String,
    stamp: Option<SystemTime>,
    loading: bool,
    queued: bool,
    loaded: bool,
    error: Option<SharedString>,
    ci: HashMap<String, Ci>,
    ci_running: bool,
    forge: ForgeLink,
    view: ViewSel,
    layout: Layout,
    selected: Option<String>,
    marked: BTreeSet<String>,
    /// The side panel is open on the selected row.
    panel: bool,
    /// The full-width review (diff + comments) is open on the selected row.
    review: bool,
    tab: Tab,
    diff: Entity<DiffView>,
    /// (key, head) the diff shows.
    diff_for: Option<(String, String)>,
    inputs: Inputs,
    /// Key whose note is in the note field.
    note_for: Option<String>,
    replying_to: Option<u64>,
    show_resolved: bool,
    busy: Option<SharedString>,
    /// The worktree whose land dialog opens after the next load (the live
    /// diff's Land…).
    pending_land: Option<PathBuf>,
    visible: bool,
    tick: u64,
    _subs: Vec<Subscription>,
    _poll: Task<()>,
}

impl WorktreeBoard {
    pub fn new(repo_view: Entity<RepoView>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let textarea = |rows: usize,
                        placeholder: &'static str,
                        window: &mut Window,
                        cx: &mut Context<Self>| {
            cx.new(|cx| {
                TextareaState::new(window, cx)
                    .auto_grow(rows, 10)
                    .placeholder(placeholder)
            })
        };
        let inputs = Inputs {
            search: cx.new(|cx| {
                InputState::new(window, cx).placeholder("Filter by title, branch, label")
            }),
            note: textarea(3, "Notes for yourself", window, cx),
            comment: textarea(2, "Comment on the selected line", window, cx),
            reply: textarea(2, "Reply", window, cx),
        };
        let diff = cx.new(|cx| DiffView::new(repo_view.clone(), window, cx));
        let subs = vec![
            cx.subscribe_in(
                &inputs.search,
                window,
                |this, _, ev: &InputEvent, window, cx| match ev {
                    InputEvent::Change => cx.notify(),
                    InputEvent::PressEnter { .. } => window.focus(&this.focus_handle, cx),
                    _ => {}
                },
            ),
            cx.observe(&diff, |this, _, cx| {
                this.sync_annotations(cx);
                cx.notify();
            }),
            cx.subscribe(&repo_view, |this, rv, ev: &RepoEvent, cx| {
                let visible = rv.read(cx).center_mode() == CenterMode::Worktrees;
                let became = visible && !this.visible;
                this.visible = visible;
                match ev {
                    RepoEvent::ModelChanged | RepoEvent::OutsideActivity(_) if visible => {
                        this.reload(cx)
                    }
                    RepoEvent::LayoutChanged if became => this.reload(cx),
                    // Cards show which agents need you.
                    RepoEvent::AgentAttention if visible => cx.notify(),
                    _ => {}
                }
            }),
        ];
        let poll = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(POLL).await;
                if this.update(cx, |this, cx| this.on_tick(cx)).is_err() {
                    break;
                }
            }
        });
        Self {
            repo_view,
            window: window.window_handle(),
            focus_handle: cx.focus_handle(),
            base: None,
            entries: Vec::new(),
            data: BoardData::default(),
            me: "You".into(),
            stamp: None,
            loading: false,
            queued: false,
            loaded: false,
            error: None,
            ci: HashMap::new(),
            ci_running: false,
            forge: ForgeLink::Idle,
            view: ViewSel::All,
            layout: Layout::List,
            selected: None,
            marked: BTreeSet::new(),
            panel: false,
            review: false,
            tab: Tab::Overview,
            diff,
            diff_for: None,
            inputs,
            note_for: None,
            replying_to: None,
            show_resolved: false,
            busy: None,
            pending_land: None,
            visible: false,
            tick: 0,
            _subs: subs,
            _poll: poll,
        }
    }

    // ------------------------------------------------------------ helpers

    fn common_dir(&self, cx: &App) -> PathBuf {
        self.repo_view.read(cx).repo().common_dir.clone()
    }

    fn workdir(&self, cx: &App) -> PathBuf {
        self.repo_view.read(cx).repo().workdir.clone()
    }

    fn base_name(&self) -> String {
        self.base.clone().unwrap_or_else(|| "main".into())
    }

    /// Switches the repository tab to the Worktrees mode.
    fn show(&mut self, cx: &mut Context<Self>) {
        self.repo_view
            .update(cx, |rv, cx| rv.set_center_mode(CenterMode::Worktrees, cx));
        self.visible = true;
        if !self.loaded && !self.loading {
            self.reload(cx);
        }
    }

    fn push(&self, notification: Notification, cx: &mut App) {
        let handle = self.window;
        cx.defer(move |cx| {
            handle
                .update(cx, |_, window, cx| {
                    window.push_notification(notification, cx)
                })
                .ok();
        });
    }

    fn notify_error(&self, title: &str, message: String, cx: &mut App) {
        let title = SharedString::from(title.to_string());
        self.push(Notification::error(message).title(title), cx);
    }

    fn notify_info(&self, message: String, cx: &mut App) {
        self.push(Notification::info(message), cx);
    }

    pub(crate) fn rows(&self) -> Vec<Row> {
        let mut rows = logic::rows(&self.entries, &self.data);
        rows.extend(logic::issue_rows(&self.data));
        rows
    }

    fn search_text(&self, cx: &App) -> String {
        self.inputs.search.read(cx).value().to_string()
    }

    pub(crate) fn ctx(&self) -> logic::Ctx {
        logic::Ctx::new(&self.data, &self.me, board_store::now())
    }

    fn filter(&self, cx: &App) -> logic::Filter {
        logic::filter_for(self.view, &self.search_text(cx), &self.data.views, &self.ctx())
    }

    fn selected_row(&self) -> Option<Row> {
        let key = self.selected.as_deref()?;
        self.rows().into_iter().find(|r| r.key == key)
    }

    fn entry(&self, key: &str) -> Option<&BoardEntry> {
        self.entries.iter().find(|e| e.name() == key)
    }

    /// Live rows an action applies to: the marked ones, else the selection.
    fn targets(&self) -> Vec<Row> {
        let rows = self.rows();
        let keys: Vec<&str> = if self.marked.is_empty() {
            self.selected.iter().map(String::as_str).collect()
        } else {
            self.marked.iter().map(String::as_str).collect()
        };
        rows.into_iter()
            .filter(|r| r.entry.is_some() && keys.contains(&r.key.as_str()))
            .collect()
    }

    fn is_current_tab(&self, path: &Path, cx: &App) -> bool {
        let c = |p: &Path| git_core::cli::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
        c(path) == c(&self.workdir(cx))
    }

    // ------------------------------------------------------------ loading

    fn on_tick(&mut self, cx: &mut Context<Self>) {
        self.visible = self.repo_view.read(cx).center_mode() == CenterMode::Worktrees;
        if !self.visible {
            return;
        }
        self.tick += 1;
        if self.tick.is_multiple_of(FULL_EVERY) {
            self.reload(cx);
            return;
        }
        let stamp = board_store::stamp(&self.common_dir(cx));
        if stamp != self.stamp {
            self.reload_data(cx);
        }
        if self.tick.is_multiple_of(2) && self.ci.values().any(|c| c.stale()) {
            self.fetch_ci(cx);
        }
    }

    /// Reloads the worktrees and the stored data.
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        if self.loading {
            self.queued = true;
            return;
        }
        self.loading = true;
        let path = self.workdir(cx);
        let common = self.common_dir(cx);
        let chosen = self.base.clone();
        let repo = self.repo_view.read(cx).repo().clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    let now = board_store::now();
                    let mut data = board_store::load(&common)?;
                    // A cycle ended: carry its unfinished work into the next.
                    if data.needs_roll_over(now) {
                        data = board_store::update(&common, |d| d.roll_over(now))?.1;
                    }
                    let stamp = board_store::stamp(&common);
                    let me = repo
                        .config_get("user.name")
                        .ok()
                        .flatten()
                        .filter(|n| !n.trim().is_empty())
                        .unwrap_or_else(|| "You".into());
                    let base = match chosen.or_else(|| data.base.clone()) {
                        Some(b) => b,
                        None => board::default_base(&path)?,
                    };
                    let entries = board::entries(&path, &base)?;
                    Ok::<_, git_core::Error>((base, entries, data, stamp, me))
                })
                .await;
            this.update(cx, |this, cx| {
                this.loading = false;
                this.loaded = true;
                match result {
                    Ok((base, entries, data, stamp, me)) => {
                        this.me = me;
                        this.base = Some(base);
                        this.entries = entries;
                        this.data = data;
                        this.stamp = stamp;
                        this.error = None;
                        this.after_load(cx);
                    }
                    Err(e) => this.error = Some(e.to_string().into()),
                }
                if std::mem::take(&mut this.queued) {
                    this.reload(cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Reloads only `board.json` (an agent reported, a comment changed).
    fn reload_data(&mut self, cx: &mut Context<Self>) {
        let common = self.common_dir(cx);
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    let stamp = board_store::stamp(&common);
                    board_store::load(&common).map(|d| (d, stamp))
                })
                .await;
            this.update(cx, |this, cx| {
                if let Ok((data, stamp)) = result {
                    this.data = data;
                    this.stamp = stamp;
                    this.sync_annotations(cx);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn after_load(&mut self, cx: &mut Context<Self>) {
        let live: Vec<String> = self.entries.iter().map(BoardEntry::name).collect();
        if let Some(sel) = &self.selected
            && !live.contains(sel)
            && !sel.starts_with("landed:")
            && self.data.issue_card(sel).is_none()
        {
            self.selected = None;
            self.review = false;
        }
        self.marked.retain(|k| live.contains(k));
        if self.selected.is_none() {
            let rows = self.rows();
            let groups = logic::group(&rows, &self.filter(cx));
            self.selected = logic::order(&rows, &groups).into_iter().next();
        }
        self.sync_diff(cx);
        self.open_pending_land(cx);
        if matches!(self.forge, ForgeLink::Idle) {
            self.connect_forge(cx);
        } else {
            self.fetch_ci(cx);
        }
    }

    /// Persists a change: applied here at once, then to `board.json` under
    /// its lock (other writers, `fuji mcp`, may have changed it meanwhile).
    fn mutate(
        &mut self,
        f: impl Fn(&mut BoardData) + Send + Sync + 'static,
        cx: &mut Context<Self>,
    ) {
        let f = Arc::new(f);
        f(&mut self.data);
        cx.notify();
        let common = self.common_dir(cx);
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    let (_, data) = board_store::update(&common, |d| f(d))?;
                    Ok::<_, git_core::Error>((data, board_store::stamp(&common)))
                })
                .await;
            this.update(cx, |this, cx| {
                match result {
                    Ok((data, stamp)) => {
                        this.data = data;
                        this.stamp = stamp;
                    }
                    Err(e) => this.notify_error("Couldn't save the board", e.to_string(), cx),
                }
                this.sync_annotations(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    // ---------------------------------------------------------------- CI

    fn connect_forge(&mut self, cx: &mut Context<Self>) {
        self.forge = ForgeLink::Connecting;
        let repo = self.repo_view.read(cx).repo().clone();
        cx.spawn(async move |this, cx| {
            let found = cx
                .background_spawn(async move {
                    let overrides = crate::pr::git_ops::read_overrides(&repo);
                    let target = forge::detect::detect_all(&repo, &overrides)
                        .into_iter()
                        .next()?;
                    let saved = crate::pr::token_store::load(target.kind, &target.host);
                    let (creds, _) = forge::auth::find(
                        target.kind,
                        &target.host,
                        saved.as_deref(),
                        Some(&repo.workdir),
                    )
                    .ok()
                    .flatten()?;
                    let f: Arc<dyn Forge> = Arc::from(forge::connect(target, creds));
                    Some(f)
                })
                .await;
            this.update(cx, |this, cx| {
                this.forge = match found {
                    Some(f) => ForgeLink::Ready(f),
                    None => ForgeLink::Off,
                };
                this.fetch_ci(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Asks the forge for the checks of every head it hasn't answered for
    /// (or that were still running).
    fn fetch_ci(&mut self, cx: &mut Context<Self>) {
        let mut ask: Vec<String> = Vec::new();
        for e in &self.entries {
            let Some(head) = e.worktree.head.clone() else {
                continue;
            };
            if e.upstream.is_none() {
                self.ci.insert(head, Ci::NotPushed);
                continue;
            }
            let known = self.ci.get(&head).copied();
            if known.is_none_or(Ci::stale) {
                ask.push(head);
            }
        }
        let ForgeLink::Ready(forge) = &self.forge else {
            return;
        };
        if ask.is_empty() || self.ci_running {
            return;
        }
        for h in &ask {
            self.ci.entry(h.clone()).or_insert(Ci::Loading);
        }
        self.ci_running = true;
        let forge = forge.clone();
        cx.spawn(async move |this, cx| {
            let results = cx
                .background_spawn(async move {
                    let mut out = Vec::new();
                    for sha in ask {
                        let ci = match forge.commit_checks(&sha) {
                            Ok(checks) => logic::ci_from_checks(&checks),
                            Err(forge::Error::NotFound(_)) => Ci::NotPushed,
                            Err(forge::Error::Http {
                                status: 404 | 422, ..
                            }) => Ci::NotPushed,
                            Err(forge::Error::Unsupported(_)) => {
                                out.push((sha, Ci::Unknown));
                                return (out, true);
                            }
                            Err(_) => Ci::Unknown,
                        };
                        out.push((sha, ci));
                    }
                    (out, false)
                })
                .await;
            this.update(cx, |this, cx| {
                this.ci_running = false;
                let (results, unsupported) = results;
                for (sha, ci) in results {
                    this.ci.insert(sha, ci);
                }
                if unsupported {
                    this.forge = ForgeLink::Off;
                    for c in this.ci.values_mut() {
                        if *c == Ci::Loading {
                            *c = Ci::Unknown;
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn ci_of(&self, row: &Row) -> Ci {
        match row.head() {
            Some(h) => self.ci.get(h).copied().unwrap_or_default(),
            None => Ci::Unknown,
        }
    }

    // --------------------------------------------------------- selection

    fn order(&self, cx: &App) -> Vec<String> {
        let rows = self.rows();
        let groups = logic::group(&rows, &self.filter(cx));
        logic::order(&rows, &groups)
    }

    pub(crate) fn select(&mut self, key: String, cx: &mut Context<Self>) {
        if self.selected.as_deref() != Some(key.as_str()) {
            self.replying_to = None;
        }
        self.selected = Some(key.clone());
        if self.panel || self.review {
            self.mark_read(&key, cx);
        }
        self.sync_diff(cx);
        cx.notify();
    }

    fn step(&mut self, down: bool, cx: &mut Context<Self>) {
        let order = self.order(cx);
        if let Some(k) = logic::step(&order, self.selected.as_deref(), down) {
            self.select(k, cx);
        }
    }

    pub(crate) fn open_panel(&mut self, key: String, cx: &mut Context<Self>) {
        self.panel = true;
        self.select(key.clone(), cx);
        self.mark_read(&key, cx);
    }

    pub(crate) fn open_review(&mut self, cx: &mut Context<Self>) {
        let Some(row) = self.selected_row() else {
            return;
        };
        if row.entry.is_none() {
            self.panel = true;
            cx.notify();
            return;
        }
        self.review = true;
        self.mark_read(&row.key, cx);
        self.sync_diff(cx);
        cx.notify();
    }

    pub(crate) fn close(&mut self, cx: &mut Context<Self>) {
        if self.review {
            self.review = false;
        } else if self.panel {
            self.panel = false;
        } else if !self.marked.is_empty() {
            self.marked.clear();
        }
        cx.notify();
    }

    pub(crate) fn toggle_mark(&mut self, key: String, cx: &mut Context<Self>) {
        if key.starts_with("landed:") || key.starts_with("issue:") {
            return;
        }
        if !self.marked.remove(&key) {
            self.marked.insert(key);
        }
        cx.notify();
    }

    pub(crate) fn set_view(&mut self, view: ViewSel, cx: &mut Context<Self>) {
        self.view = view;
        cx.notify();
    }

    pub(crate) fn toggle_layout(&mut self, cx: &mut Context<Self>) {
        self.layout = match self.layout {
            Layout::List => Layout::Board,
            Layout::Board => Layout::List,
        };
        cx.notify();
    }

    fn on_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // Typing in a field: the field gets the keys.
        if !self.focus_handle.is_focused(window) {
            return;
        }
        let k = &ev.keystroke;
        if k.modifiers.platform || k.modifiers.control || k.modifiers.alt {
            return;
        }
        // An issue card: Enter starts an agent on it, D takes it off the
        // board, O opens it in the browser.
        if let Some(card) = self
            .selected
            .as_deref()
            .and_then(|k| self.data.issue_card(k))
            .cloned()
        {
            match k.key.as_str() {
                "enter" => {
                    self.open_start_agent_for(Some(card), window, cx);
                    cx.stop_propagation();
                    return;
                }
                "d" => {
                    self.remove_issue_card(&card.card_key(), cx);
                    cx.stop_propagation();
                    return;
                }
                "o" => {
                    cx.open_url(&card.url);
                    cx.stop_propagation();
                    return;
                }
                _ => {}
            }
        }
        match k.key.as_str() {
            "j" | "down" => self.step(true, cx),
            "k" | "up" => self.step(false, cx),
            "enter" => self.open_review(cx),
            "space" => {
                self.panel = !self.panel;
                if self.panel
                    && let Some(k) = self.selected.clone()
                {
                    self.mark_read(&k, cx);
                }
                cx.notify();
            }
            "escape" => self.close(cx),
            "x" => {
                if let Some(k) = self.selected.clone() {
                    self.toggle_mark(k, cx);
                }
            }
            "a" => self.set_verdict(Verdict::Approved, cx),
            "r" => self.set_verdict(Verdict::ChangesRequested, cx),
            "m" => self.open_land(window, cx),
            "d" => self.open_remove(window, cx),
            "l" => self.open_labels(window, cx),
            "u" => self.toggle_read(cx),
            "c" => self.copy_review(cx),
            "s" => self.send_review(window, cx),
            "=" => self.compare(cx),
            "v" => self.toggle_layout(cx),
            "i" => self.set_view(ViewSel::Inbox, cx),
            "w" => self.open_assign(window, cx),
            "p" => self.cycle_estimate(cx),
            "y" => self.toggle_cycle(cx),
            "o" => self.open_in_tab(cx),
            "e" => self.open_in_editor(window, cx),
            "t" => self.open_in_terminal(window, cx),
            "n" => self.open_start_agent(window, cx),
            "/" => self.inputs.search.update(cx, |s, cx| s.focus(window, cx)),
            key => {
                let Some(p) = Priority::from_key(key) else {
                    return;
                };
                self.set_priority(p, cx);
            }
        }
        cx.stop_propagation();
    }

    // ---------------------------------------------------------- triage

    fn mark_read(&mut self, key: &str, cx: &mut Context<Self>) {
        let Some(head) = self.entry(key).and_then(|e| e.worktree.head.clone()) else {
            return;
        };
        let meta = self.data.item(key);
        if meta.is_some_and(|m| !m.unread(Some(&head))) {
            return;
        }
        let key = key.to_string();
        self.mutate(
            move |d| {
                let it = d.item_mut(&key);
                it.seen_head = Some(head.clone());
                it.seen_report_at = it.agent.as_ref().map(|a| a.at);
            },
            cx,
        );
    }

    pub(crate) fn toggle_read(&mut self, cx: &mut Context<Self>) {
        let targets = self.targets();
        if targets.is_empty() {
            return;
        }
        let make_read = targets.iter().any(|r| r.unread);
        let items: Vec<(String, Option<String>)> = targets
            .iter()
            .map(|r| (r.key.clone(), r.head().map(str::to_string)))
            .collect();
        self.mutate(
            move |d| {
                for (k, head) in &items {
                    let it = d.item_mut(k);
                    if make_read {
                        it.seen_head = head.clone();
                        it.seen_report_at = it.agent.as_ref().map(|a| a.at);
                    } else {
                        it.seen_head = None;
                        it.seen_report_at = None;
                    }
                }
            },
            cx,
        );
    }

    /// Approve / request changes for the head of each target; pressing the
    /// same verdict again clears it.
    pub(crate) fn set_verdict(&mut self, verdict: Verdict, cx: &mut Context<Self>) {
        let targets = self.targets();
        if targets.is_empty() {
            return;
        }
        let items: Vec<(String, String)> = targets
            .iter()
            .filter_map(|r| Some((r.key.clone(), r.head()?.to_string())))
            .collect();
        let clear = items.iter().all(|(k, h)| {
            self.data
                .item(k)
                .and_then(|m| m.review.as_ref())
                .is_some_and(|r| r.verdict == verdict && &r.head == h)
        });
        self.mutate(
            move |d| {
                for (k, h) in &items {
                    let it = d.item_mut(k);
                    if clear {
                        it.review = None;
                        it.log(Actor::You, "Cleared the review");
                    } else {
                        it.review = Some(ReviewMark {
                            verdict,
                            head: h.clone(),
                            at: board_store::now(),
                        });
                        it.log(
                            Actor::You,
                            match verdict {
                                Verdict::Approved => "Approved",
                                Verdict::ChangesRequested => "Requested changes",
                            },
                        );
                    }
                }
            },
            cx,
        );
    }

    pub(crate) fn set_priority(&mut self, p: Priority, cx: &mut Context<Self>) {
        let keys: Vec<String> = self.targets().into_iter().map(|r| r.key).collect();
        if keys.is_empty() {
            return;
        }
        self.mutate(
            move |d| {
                for k in &keys {
                    let it = d.item_mut(k);
                    if it.priority != p {
                        it.priority = p;
                        it.log(Actor::You, format!("Priority: {}", p.label()));
                    }
                }
            },
            cx,
        );
    }

    /// Assign each target to `who` (None = unassigned). People typed in
    /// join the board's members.
    pub(crate) fn set_assignee(&mut self, who: Option<String>, cx: &mut Context<Self>) {
        let keys: Vec<String> = self.targets().into_iter().map(|r| r.key).collect();
        if keys.is_empty() {
            return;
        }
        self.mutate(
            move |d| {
                let who = who
                    .as_deref()
                    .map(str::trim)
                    .filter(|w| !w.is_empty())
                    .map(|w| d.add_member(w, board_store::MemberKind::Person));
                for k in &keys {
                    let it = d.item_mut(k);
                    if it.assignee != who {
                        it.assignee = who.clone();
                        it.log(
                            Actor::You,
                            match &who {
                                Some(w) => format!("Assigned to {w}"),
                                None => "Unassigned".to_string(),
                            },
                        );
                    }
                }
            },
            cx,
        );
    }

    /// Asks who to assign the targets to.
    pub(crate) fn open_assign(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let targets = self.targets();
        let Some(first) = targets.first() else { return };
        let title = if targets.len() == 1 {
            format!("Assign {}", first.key)
        } else {
            format!("Assign {} worktrees", targets.len())
        };
        let mut known: Vec<String> = vec![self.me.clone()];
        for m in &self.data.members {
            if !known.iter().any(|k| k.eq_ignore_ascii_case(&m.name)) {
                known.push(m.name.clone());
            }
        }
        let pane = cx.entity().downgrade();
        let me = self.me.clone();
        crate::dialogs::prompt(
            window,
            cx,
            title,
            vec![
                crate::dialogs::Field::new("Person or agent (empty to unassign)")
                    .initial(first.assignee.clone().unwrap_or_default())
                    .placeholder(known.join(", ")),
            ],
            "Assign",
            move |values, _, cx| {
                let v = values.first().cloned().unwrap_or_default();
                let who = match v.trim() {
                    "" => None,
                    w if w.eq_ignore_ascii_case("me") => Some(me.clone()),
                    w => Some(w.to_string()),
                };
                pane.update(cx, |this, cx| this.set_assignee(who, cx)).ok();
            },
        );
    }

    pub(crate) fn set_estimate(&mut self, e: Option<u8>, cx: &mut Context<Self>) {
        let keys: Vec<String> = self.targets().into_iter().map(|r| r.key).collect();
        if keys.is_empty() {
            return;
        }
        self.mutate(
            move |d| {
                for k in &keys {
                    let it = d.item_mut(k);
                    if it.estimate != e {
                        it.estimate = e;
                        it.log(
                            Actor::You,
                            match e {
                                Some(v) => format!("Estimate: {v} pts"),
                                None => "Cleared the estimate".to_string(),
                            },
                        );
                    }
                }
            },
            cx,
        );
    }

    /// The next estimate after the first target's (P).
    pub(crate) fn cycle_estimate(&mut self, cx: &mut Context<Self>) {
        let Some(first) = self.targets().into_iter().next() else {
            return;
        };
        self.set_estimate(board_store::next_estimate(first.estimate), cx);
    }

    /// Plans the targets into `cycle` (None = no cycle).
    pub(crate) fn set_cycle(&mut self, cycle: Option<u32>, cx: &mut Context<Self>) {
        let keys: Vec<String> = self.targets().into_iter().map(|r| r.key).collect();
        if keys.is_empty() {
            return;
        }
        self.mutate(
            move |d| {
                let name = cycle.and_then(|c| d.cycle(c)).map(|c| c.name.clone());
                for k in &keys {
                    let it = d.item_mut(k);
                    if it.cycle != cycle {
                        it.cycle = cycle;
                        it.log(
                            Actor::You,
                            match &name {
                                Some(n) => format!("Added to {n}"),
                                None => "Removed from the cycle".to_string(),
                            },
                        );
                    }
                }
            },
            cx,
        );
    }

    /// Y: into the running cycle (starting one when none runs), or out of
    /// it when every target is already in.
    pub(crate) fn toggle_cycle(&mut self, cx: &mut Context<Self>) {
        let targets = self.targets();
        if targets.is_empty() {
            return;
        }
        let now = board_store::now();
        let current = match self.data.current_cycle(now) {
            Some(c) => c.id,
            None => {
                let days = self.data.cycle_days;
                let id = self.data.plan_cycle(now, days);
                self.mutate(move |d| {
                    if d.current_cycle(now).is_none() {
                        d.plan_cycle(now, days);
                    }
                }, cx);
                id
            }
        };
        let all_in = targets.iter().all(|r| r.cycle == Some(current));
        self.set_cycle(if all_in { None } else { Some(current) }, cx);
    }

    /// Asks how long the new cycle runs and starts it (now when none
    /// runs, else after the last planned one).
    pub(crate) fn open_start_cycle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let days = self
            .data
            .cycle_days
            .unwrap_or(board_store::DEFAULT_CYCLE_DAYS);
        let now = board_store::now();
        let when = if self.data.current_cycle(now).is_some() {
            "after the current one"
        } else {
            "today"
        };
        let pane = cx.entity().downgrade();
        crate::dialogs::prompt(
            window,
            cx,
            format!("Start a cycle {when}"),
            vec![
                crate::dialogs::Field::new("Length in days (1–90)")
                    .initial(days.to_string())
                    .placeholder("7"),
            ],
            "Start Cycle",
            move |values, _, cx| {
                let days = values
                    .first()
                    .and_then(|v| v.trim().parse::<u32>().ok())
                    .unwrap_or(days);
                pane.update(cx, |this, cx| {
                    this.mutate(
                        move |d| {
                            d.plan_cycle(board_store::now(), Some(days));
                        },
                        cx,
                    );
                })
                .ok();
            },
        );
    }

    /// Ends the running cycle now and carries unfinished work over.
    pub(crate) fn end_cycle(&mut self, cx: &mut Context<Self>) {
        let now = board_store::now();
        let Some(cur) = self.data.current_cycle(now).cloned() else {
            self.notify_info("No cycle is running.".into(), cx);
            return;
        };
        let open = self
            .rows()
            .iter()
            .filter(|r| r.cycle == Some(cur.id) && r.entry.is_some())
            .count();
        let next = self.data.next_cycle(now).map(|c| c.name.clone());
        self.mutate(move |d| {
            d.end_cycle(board_store::now());
        }, cx);
        let msg = match (open, next) {
            (0, _) => format!("Ended {}.", cur.name),
            (n, Some(next)) => format!(
                "Ended {}. {n} unfinished worktree{} moved to {next}.",
                cur.name,
                if n == 1 { "" } else { "s" }
            ),
            (n, None) => format!(
                "Ended {}. {n} unfinished worktree{} stay{} in it until you start a new cycle.",
                cur.name,
                if n == 1 { "" } else { "s" },
                if n == 1 { "s" } else { "" }
            ),
        };
        self.notify_info(msg, cx);
    }

    pub(crate) fn open_labels(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let targets = self.targets();
        let Some(first) = targets.first() else { return };
        let keys: Vec<String> = targets.iter().map(|r| r.key.clone()).collect();
        let known = self.data.all_labels();
        let title = if keys.len() == 1 {
            format!("Labels for {}", first.key)
        } else {
            format!("Labels for {} worktrees", keys.len())
        };
        let pane = cx.entity().downgrade();
        crate::dialogs::prompt(
            window,
            cx,
            title,
            vec![
                crate::dialogs::Field::new("Labels, separated by commas")
                    .initial(first.labels.join(", "))
                    .placeholder(if known.is_empty() {
                        "ui, backend, docs".to_string()
                    } else {
                        known.join(", ")
                    }),
            ],
            "Save",
            move |values, _, cx| {
                let labels = logic::parse_labels(values.first().map_or("", String::as_str));
                let keys = keys.clone();
                pane.update(cx, |this, cx| {
                    this.mutate(
                        move |d| {
                            for k in &keys {
                                let it = d.item_mut(k);
                                if it.labels != labels {
                                    it.labels = labels.clone();
                                    it.log(
                                        Actor::You,
                                        if labels.is_empty() {
                                            "Cleared labels".to_string()
                                        } else {
                                            format!("Labels: {}", labels.join(", "))
                                        },
                                    );
                                }
                            }
                        },
                        cx,
                    )
                })
                .ok();
            },
        );
    }

    pub(crate) fn save_note(&mut self, cx: &mut Context<Self>) {
        let Some(key) = self.note_for.clone() else {
            return;
        };
        let note = self.inputs.note.read(cx).value().to_string();
        if self.data.item(&key).map_or("", |m| m.note.as_str()) == note.trim_end() {
            return;
        }
        self.mutate(
            move |d| {
                d.item_mut(&key).note = note.trim_end().to_string();
            },
            cx,
        );
    }

    fn sync_note(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(key) = self.selected.clone() else {
            return;
        };
        if self.note_for.as_deref() == Some(key.as_str()) {
            return;
        }
        let note = self
            .data
            .item(&key)
            .map(|m| m.note.clone())
            .unwrap_or_default();
        self.inputs
            .note
            .update(cx, |s, cx| s.set_value(note, window, cx));
        self.note_for = Some(key);
    }

    pub(crate) fn open_save_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The typed words are kept as typed, so `@me` and `cycle:current`
        // still mean the running cycle when the view is opened later.
        let mut filter =
            logic::filter_for(self.view, "", &self.data.views, &self.ctx());
        filter.search = self.search_text(cx).trim().to_string();
        let pane = cx.entity().downgrade();
        crate::dialogs::prompt(
            window,
            cx,
            "Save View",
            vec![crate::dialogs::Field::new("Name").placeholder("Urgent UI work")],
            "Save",
            move |values, _, cx| {
                let name = values.first().cloned().unwrap_or_default();
                if name.is_empty() {
                    return;
                }
                let view = SavedView {
                    name,
                    search: filter.search.clone(),
                    labels: filter.labels.clone(),
                    priorities: filter.priorities.clone(),
                    statuses: filter.statuses.clone(),
                    unread_only: filter.unread_only,
                };
                pane.update(cx, |this, cx| {
                    let index = this.data.views.len();
                    this.mutate(move |d| d.views.push(view.clone()), cx);
                    this.inputs.search.update(cx, |_, cx| cx.notify());
                    this.view = ViewSel::Saved(index);
                })
                .ok();
            },
        );
    }

    pub(crate) fn delete_view(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.view == ViewSel::Saved(index) {
            self.view = ViewSel::All;
        }
        self.mutate(
            move |d| {
                if index < d.views.len() {
                    d.views.remove(index);
                }
            },
            cx,
        );
    }

    pub(crate) fn open_base(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let pane = cx.entity().downgrade();
        crate::dialogs::prompt(
            window,
            cx,
            "Compare Worktrees With",
            vec![
                crate::dialogs::Field::new("Base branch")
                    .initial(self.base_name())
                    .placeholder("main"),
            ],
            "Use Branch",
            move |values, _, cx| {
                let base = values.first().cloned().unwrap_or_default();
                if base.is_empty() {
                    return;
                }
                pane.update(cx, |this, cx| {
                    this.base = Some(base.clone());
                    this.mutate(move |d| d.base = Some(base.clone()), cx);
                    this.reload(cx);
                })
                .ok();
            },
        );
    }

    // ----------------------------------------------------------- review

    fn sync_diff(&mut self, cx: &mut Context<Self>) {
        let want = if self.review {
            self.selected.as_deref().and_then(|k| {
                let e = self.entry(k)?;
                Some((
                    k.to_string(),
                    e.worktree.head.clone()?,
                    e.merge_base.clone(),
                ))
            })
        } else {
            None
        };
        let key = want.as_ref().map(|(k, h, _)| (k.clone(), h.clone()));
        if key == self.diff_for {
            return;
        }
        self.diff_for = key;
        let source = want.map(|(_, head, mb)| DiffSource::Range {
            from: mb,
            to: head.as_str().into(),
            path: None,
        });
        self.diff.update(cx, |d, cx| d.set_source(source, cx));
        self.sync_annotations(cx);
    }

    /// Labels the diff lines that carry comments.
    fn sync_annotations(&mut self, cx: &mut Context<Self>) {
        let Some((key, _)) = self.diff_for.clone() else {
            self.diff
                .update(cx, |d, cx| d.set_line_annotations(Vec::new(), cx));
            return;
        };
        let mut counts: HashMap<LineRef, (usize, bool)> = HashMap::new();
        if let Some(m) = self.data.item(&key) {
            for c in &m.comments {
                let r = LineRef {
                    path: c.path.clone(),
                    side: logic::from_store_side(c.side),
                    line: c.line,
                };
                let e = counts.entry(r).or_insert((0, true));
                e.0 += 1 + c.replies.len();
                e.1 &= c.resolved;
            }
        }
        let labels: Vec<(LineRef, SharedString)> = counts
            .into_iter()
            .map(|(r, (n, resolved))| {
                let text = if resolved {
                    format!("✓ resolved ({n})")
                } else {
                    format!("◆ {n} comment{}", if n == 1 { "" } else { "s" })
                };
                (r, text.into())
            })
            .collect();
        self.diff
            .update(cx, |d, cx| d.set_line_annotations(labels, cx));
    }

    pub(crate) fn add_comment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((key, head)) = self.diff_for.clone() else {
            return;
        };
        let Some(target) = self.diff.read(cx).selected_line() else {
            return;
        };
        let body = self.inputs.comment.read(cx).value().trim().to_string();
        if body.is_empty() {
            return;
        }
        let code = logic::line_text(self.diff.read(cx).files(), &target).unwrap_or_default();
        self.inputs
            .comment
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.mutate(
            move |d| {
                let id = d.next_comment_id();
                let it = d.item_mut(&key);
                let side = logic::to_store_side(target.side);
                it.log(
                    Actor::You,
                    format!(
                        "Commented on {}",
                        logic::location(&target.path, side, target.line)
                    ),
                );
                it.comments.push(LineComment {
                    id,
                    path: target.path.clone(),
                    side,
                    line: target.line,
                    body: body.clone(),
                    code: code.clone(),
                    head: head.clone(),
                    author: Actor::You,
                    at: board_store::now(),
                    resolved: false,
                    replies: Vec::new(),
                });
            },
            cx,
        );
    }

    pub(crate) fn send_reply(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some((key, _)) = self.diff_for.clone() else {
            return;
        };
        let body = self.inputs.reply.read(cx).value().trim().to_string();
        if body.is_empty() {
            return;
        }
        self.inputs
            .reply
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.replying_to = None;
        self.mutate(
            move |d| {
                let it = d.item_mut(&key);
                if let Some(c) = it.comments.iter_mut().find(|c| c.id == id) {
                    c.replies.push(Reply {
                        author: Actor::You,
                        body: body.clone(),
                        at: board_store::now(),
                    });
                }
            },
            cx,
        );
    }

    pub(crate) fn set_resolved(&mut self, id: u64, resolved: bool, cx: &mut Context<Self>) {
        let Some((key, _)) = self.diff_for.clone() else {
            return;
        };
        self.mutate(
            move |d| {
                let it = d.item_mut(&key);
                if let Some(c) = it.comments.iter_mut().find(|c| c.id == id) {
                    c.resolved = resolved;
                }
            },
            cx,
        );
    }

    pub(crate) fn delete_comment(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some((key, _)) = self.diff_for.clone() else {
            return;
        };
        self.mutate(
            move |d| d.item_mut(&key).comments.retain(|c| c.id != id),
            cx,
        );
    }

    pub(crate) fn reveal(&mut self, r: LineRef, cx: &mut Context<Self>) {
        self.diff.update(cx, |d, cx| {
            d.reveal_line(&r, cx);
        });
    }

    pub(crate) fn copy_review(&mut self, cx: &mut Context<Self>) {
        let Some(row) = self.selected_row().filter(|r| r.entry.is_some()) else {
            return;
        };
        let text = logic::review_prompt(
            &row.key,
            &self.base_name(),
            self.data.item(&row.key),
            row.head(),
        );
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.notify_info(
            format!(
                "Review of {} copied. Paste it into the agent's terminal.",
                row.key
            ),
            cx,
        );
    }

    pub(crate) fn copy_mcp(&mut self, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(MCP_COMMAND.to_string()));
        self.notify_info(
            format!("Copied: {MCP_COMMAND}. Run it once; agents in any worktree can then report to the board."),
            cx,
        );
    }

    // ----------------------------------------------------- open elsewhere

    pub(crate) fn selected_path(&self) -> Option<PathBuf> {
        let k = self.selected.as_deref()?;
        Some(self.entry(k)?.worktree.path.clone())
    }

    pub(crate) fn open_in_tab(&mut self, cx: &mut Context<Self>) {
        if let Some(p) = self.selected_path() {
            self.repo_view
                .update(cx, |rv, cx| rv.open_repository(p, cx));
        }
    }

    pub(crate) fn open_in_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(p) = self.selected_path() {
            crate::integrations::open_in_editor(p, window, cx);
        }
    }

    pub(crate) fn open_in_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(p) = self.selected_path() {
            crate::integrations::open_in_terminal(p, window, cx);
        }
    }

    /// The selected worktree's terminal beside a live diff of it.
    pub(crate) fn watch_live(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(p) = self.selected_path() {
            self.repo_view
                .update(cx, |rv, cx| rv.watch_live(p, window, cx));
        }
    }

    // ------------------------------------------------------ land, remove

    /// The land dialog: method, cleanup, and what will happen. Nothing
    /// changes until its button is pressed.
    pub(crate) fn open_land(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let targets = self.targets();
        self.open_land_rows(targets, window, cx);
    }

    /// The land dialog for `targets`.
    pub(crate) fn open_land_rows(
        &mut self,
        targets: Vec<Row>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if targets.is_empty() {
            return;
        }
        let base = self.base_name();
        let mut items = Vec::new();
        let mut lines: Vec<String> = Vec::new();
        let mut blocked: Vec<String> = Vec::new();
        let mut in_tab = false;
        for r in &targets {
            let e = r.entry.as_ref().expect("live row");
            if e.worktree.branch.is_none() {
                blocked.push(format!("{} has no branch checked out.", r.key));
                continue;
            }
            if e.dirty() > 0 {
                blocked.push(format!(
                    "{} has {} uncommitted change{}; ask the agent to commit first.",
                    r.key,
                    e.dirty(),
                    if e.dirty() == 1 { "" } else { "s" }
                ));
                continue;
            }
            if let Some(op) = e.operation {
                blocked.push(format!("{} has a {op} in progress.", r.key));
                continue;
            }
            if e.ahead() == 0 {
                blocked.push(format!("{} has nothing to land.", r.key));
                continue;
            }
            let current = self.is_current_tab(&e.worktree.path, cx);
            in_tab |= current;
            let mut line = format!(
                "{}: {} commit{}",
                r.key,
                e.ahead(),
                if e.ahead() == 1 { "" } else { "s" }
            );
            if let Some(paths) = e.conflicts.as_ref().filter(|p| !p.is_empty()) {
                line += &format!(
                    ". ⚠ Conflicts with {base} in {}: landing will stop and offer to resolve them",
                    paths.join(", ")
                );
            }
            if !matches!(r.status, board_store::Status::Approved) {
                line += ". Not approved yet";
            }
            lines.push(line);
            items.push(LandItem {
                key: r.key.clone(),
                path: e.worktree.path.clone(),
                title: r.title.clone(),
                commits: e.ahead(),
                cleanup: !current,
                issue: self.data.item(&r.key).and_then(|m| m.issue.clone()),
            });
        }
        if items.is_empty() {
            self.notify_error("Nothing to land", blocked.join("\n"), cx);
            return;
        }
        let method = Rc::new(Cell::new(LandMethod::Rebase));
        let cleanup = Rc::new(Cell::new(true));
        let issues: Vec<String> = items
            .iter()
            .filter_map(|i| i.issue.as_ref())
            .map(|i| format!("{} on {}", i.ident, i.source.label()))
            .collect();
        let close_issues = Rc::new(Cell::new(true));
        let close = close_issues.clone();
        let done = Rc::new(Cell::new(false));
        let pane = cx.entity().downgrade();
        let title: SharedString = if items.len() == 1 {
            format!("Land {} on {base}", items[0].key).into()
        } else {
            format!("Land {} worktrees on {base}", items.len()).into()
        };
        view::land_dialog(
            window,
            cx,
            view::LandDialog {
                title,
                base,
                lines,
                blocked,
                in_tab,
                method,
                cleanup,
                done,
                issues,
                close_issues,
                on_ok: Rc::new(move |m, clean, window, cx| {
                    let mut items = items.clone();
                    if !close.get() {
                        for i in &mut items {
                            i.issue = None;
                        }
                    }
                    pane.update(cx, |this, cx| this.land(items, m, clean, window, cx))
                        .ok();
                }),
            },
        );
    }

    fn land(
        &mut self,
        items: Vec<LandItem>,
        method: LandMethod,
        cleanup: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let base = self.base_name();
        let common = self.common_dir(cx);
        let label = if items.len() == 1 {
            format!("Land {}", items[0].key)
        } else {
            format!("Land {} worktrees", items.len())
        };
        self.busy = Some(format!("{label}…").into());
        cx.notify();
        let base2 = base.clone();
        let task = self.repo_view.update(cx, |rv, cx| {
            rv.run_git_op(
                GitOp::new(label).refresh(RefreshScope::FULL),
                move |ctx| Ok(land_all(&ctx.repo, &common, &base2, method, cleanup, items)),
                window,
                cx,
            )
        });
        cx.spawn(async move |this, cx| {
            let results = task.await.unwrap_or_default();
            this.update(cx, |this, cx| {
                this.busy = None;
                this.report_landed(&base, results, cx);
                this.review = false;
                this.reload(cx);
            })
            .ok();
        })
        .detach();
    }

    fn report_landed(&mut self, base: &str, results: Vec<Landed>, cx: &mut Context<Self>) {
        let mut done = Vec::new();
        let mut close = Vec::new();
        for r in results {
            match r {
                Landed::Done {
                    key,
                    tip,
                    removed,
                    issue,
                } => {
                    close.extend(issue.map(|i| *i));
                    let short: String = tip.chars().take(8).collect();
                    let mut s = format!("{key} → {base} ({short})");
                    if let Some(e) = removed {
                        s += &format!("; couldn't remove the worktree: {e}");
                    }
                    done.push(s);
                }
                Landed::Conflicts { key, paths } => {
                    self.offer_conflict_fix(key, paths, cx);
                }
                Landed::Failed { key, error } => {
                    self.notify_error(&format!("Couldn't land {key}"), error, cx);
                }
            }
        }
        if !done.is_empty() {
            self.notify_info(format!("Landed {}.", done.join(", ")), cx);
        }
        if !close.is_empty() {
            self.close_issues(close, cx);
        }
    }

    pub(crate) fn open_remove(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let targets = self.targets();
        let base = self.base_name();
        let mut items: Vec<(String, PathBuf, Option<String>, bool)> = Vec::new();
        let mut lines = Vec::new();
        for r in &targets {
            let e = r.entry.as_ref().expect("live row");
            if self.is_current_tab(&e.worktree.path, cx) {
                self.notify_error(
                    "Can't remove this worktree here",
                    format!("{} is open in this tab. Remove it from another tab.", r.key),
                    cx,
                );
                continue;
            }
            let mut line = format!("{} at {}", r.key, e.worktree.path.display());
            let mut force = false;
            if e.dirty() > 0 {
                line += &format!(
                    ". {} uncommitted change{} will be lost",
                    e.dirty(),
                    if e.dirty() == 1 { "" } else { "s" }
                );
                force = true;
            }
            if e.ahead() > 0 {
                line += &format!(
                    ". {} commit{} not on {base} will be deleted{}",
                    e.ahead(),
                    if e.ahead() == 1 { "" } else { "s" },
                    if e.upstream.is_some() {
                        " locally (the remote branch stays)"
                    } else {
                        " and were never pushed"
                    }
                );
                force = true;
            }
            lines.push(line);
            items.push((
                r.key.clone(),
                e.worktree.path.clone(),
                e.worktree.branch.clone(),
                force,
            ));
        }
        if items.is_empty() {
            return;
        }
        let title = if items.len() == 1 {
            format!("Remove {}?", items[0].0)
        } else {
            format!("Remove {} worktrees?", items.len())
        };
        let message = format!(
            "Deletes the worktree folder and its branch:\n{}",
            lines
                .iter()
                .map(|l| format!("• {l}."))
                .collect::<Vec<_>>()
                .join("\n")
        );
        let pane = cx.entity().downgrade();
        crate::dialogs::confirm(
            window,
            cx,
            title,
            message,
            "Remove",
            true,
            move |window, cx| {
                let items = items.clone();
                pane.update(cx, |this, cx| this.remove(items, window, cx))
                    .ok();
            },
        );
    }

    fn remove(
        &mut self,
        items: Vec<(String, PathBuf, Option<String>, bool)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let label = if items.len() == 1 {
            format!("Remove worktree {}", items[0].0)
        } else {
            format!("Remove {} worktrees", items.len())
        };
        let common = self.common_dir(cx);
        let task = self.repo_view.update(cx, |rv, cx| {
            rv.run_git_op(
                GitOp::new(label).refresh(RefreshScope::FULL),
                move |ctx| {
                    let mut errors = Vec::new();
                    for (key, path, branch, force) in items {
                        match board::remove_worktree_and_branch(
                            &ctx.repo,
                            &path,
                            branch.as_deref(),
                            force,
                        ) {
                            Ok(()) => {
                                board_store::update(&common, |d| {
                                    d.items.remove(&key);
                                })
                                .ok();
                            }
                            Err(e) => errors.push(format!("{key}: {e}")),
                        }
                    }
                    Ok(errors)
                },
                window,
                cx,
            )
        });
        cx.spawn(async move |this, cx| {
            let errors = task.await.unwrap_or_default();
            this.update(cx, |this, cx| {
                if !errors.is_empty() {
                    this.notify_error("Couldn't remove", errors.join("\n"), cx);
                }
                this.marked.clear();
                this.review = false;
                this.reload(cx);
            })
            .ok();
        })
        .detach();
    }
}

/// Lands each item in turn (background thread). Stops at the first one
/// that conflicts or fails; the ones before it stay landed.
fn land_all(
    repo: &git_core::Repo,
    common: &Path,
    base: &str,
    method: LandMethod,
    cleanup: bool,
    items: Vec<LandItem>,
) -> Vec<Landed> {
    let mut out = Vec::new();
    for it in items {
        match board::land(repo, &it.path, base, method, None) {
            Ok(LandOutcome::Landed { tip }) => {
                let mut removed = None;
                let clean = cleanup && it.cleanup;
                if clean
                    && let Err(e) = board::remove_worktree_and_branch(
                        repo,
                        &it.path,
                        Some(&it.key),
                        method == LandMethod::Squash,
                    )
                {
                    removed = Some(e.to_string());
                }
                let gone = clean && removed.is_none();
                let tip_s = tip.as_str().to_string();
                let record = LandedRecord {
                    branch: it.key.clone(),
                    base: base.to_string(),
                    method: method.label().to_string(),
                    tip: tip_s.clone(),
                    at: board_store::now(),
                    title: it.title.clone(),
                    commits: it.commits,
                    estimate: None,
                    assignee: None,
                    cycle: None,
                    issue: None,
                };
                board_store::record_landed(common, record, gone).ok();
                out.push(Landed::Done {
                    key: it.key,
                    tip: tip_s,
                    removed,
                    issue: it.issue.map(Box::new),
                });
            }
            Ok(LandOutcome::Conflicts { paths, .. }) => {
                out.push(Landed::Conflicts { key: it.key, paths });
                break;
            }
            Err(e) => {
                out.push(Landed::Failed {
                    key: it.key,
                    error: e.to_string(),
                });
                break;
            }
        }
    }
    out
}

impl Focusable for WorktreeBoard {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}
