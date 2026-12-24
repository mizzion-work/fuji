//! `Workspace`: the window root. Owns the repository tabs and their tab
//! groups, the persisted [`AppState`], the askpass server, the theme, the
//! background fetch schedule, clones in progress and the window title.
//!
//! Handles Fuji/File/View/tab actions; Repository/Edit actions are handled
//! by the active [`RepoView`] (deeper key context).
//!
//! The primary window (the first one) restores and saves state.json and
//! receives paths from later `fuji` invocations ([`open_in_primary`]).
//!
//! Unsaved editor files are never dropped silently: closing repository
//! tabs ([`Workspace::close_tab`] and every other path), closing the window
//! (`on_window_should_close`) and Quit ([`request_quit`]) first ask about
//! each tab whose Files pane has unsaved changes (see
//! [`crate::editor::unsaved`]).

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::StreamExt as _;
use git_core::Repo;
use git_core::remote::NetOptions;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{
    ActiveTheme as _, Sizable as _, Theme, ThemeMode, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, AsyncWindowContext, Context, Entity, FocusHandle,
    Focusable, Global, InteractiveElement as _, IntoElement, MouseButton, MouseDownEvent,
    ParentElement as _, PathPromptOptions, Render, SharedString, StatefulInteractiveElement as _,
    Styled as _, Subscription, Task, WeakEntity, Window, div, px,
    TestSupportExt as _,
};

use crate::actions::*;
use crate::askpass::{self, AskpassBridge};
use crate::background_fetch::{self, FetchScheduler};
use crate::dialogs::{self, Field};
use crate::editor::FilesEvent;
use crate::editor::unsaved::{self, ConfirmQueue, Confirmed, Resolution, UnsavedChoice};
use crate::repo_view::{CenterMode, PaneLayout, RepoEvent, RepoView};
use crate::running::{self, BusyRepo, Closing};
use crate::state::{AppState, Settings, TabGroupState, ThemePref, WindowGeometry};
use crate::tab_groups::{self, BarItem, GroupId, GroupSet, Member};
use crate::theme;

const SAVE_DEBOUNCE: Duration = Duration::from_millis(500);

/// Height of the repository tab bar.
const TAB_BAR_H: gpui_kit::Pixels = px(34.);

struct OpenTab {
    view: Entity<RepoView>,
    /// Workdir, the identity of the tab (no duplicates).
    path: PathBuf,
    group: Option<GroupId>,
    _subs: Vec<Subscription>,
}

impl Member for OpenTab {
    fn group(&self) -> Option<GroupId> {
        self.group
    }
    fn set_group(&mut self, group: Option<GroupId>) {
        self.group = group;
    }
}

/// A clone in progress (shown next to the tabs).
struct CloneJob {
    id: u64,
    name: String,
    progress: Option<String>,
}

pub struct Workspace {
    tabs: Vec<OpenTab>,
    active: usize,
    groups: GroupSet,
    /// Restored group memberships of tabs still being opened.
    pending_groups: Vec<(PathBuf, GroupId)>,
    state: AppState,
    state_path: Option<PathBuf>,
    net: Arc<NetOptions>,
    focus_handle: FocusHandle,
    opening: usize,
    fetch: FetchScheduler,
    clones: Vec<CloneJob>,
    next_clone_id: u64,
    window_title: String,
    /// An unsaved-files question is up (closing tabs, the window or quitting).
    prompting: bool,
    /// The window may close without asking (its tabs were confirmed).
    close_confirmed: bool,
    /// File, Repository, View… for Linux and Windows, which have no global
    /// menu bar for GPUI's menus (macOS shows them at the top of the screen).
    menu_bar: Option<Entity<gpui_kit::component::menu::AppMenuBar>>,
    /// The in-app tour, while it runs in this window.
    pub(crate) tour: Option<crate::tour::Tour>,
    /// The first-run tour is waiting for the restored tabs to settle.
    tour_pending: bool,
    /// A "New Tab" (the Welcome page) sits after the repository tabs.
    welcome_tab: bool,
    /// ... and is the one in front.
    welcome_active: bool,
    /// The tour's sample repository (Welcome ▸ Take the Tour): the tour
    /// starts once it opens, and its tab closes when the tour ends.
    tour_sample: Option<PathBuf>,
    /// The sample is being built.
    building_sample: bool,
    _askpass: AskpassBridge,
    _askpass_task: Task<()>,
    _save_task: Option<Task<()>>,
    _fetch_task: Task<()>,
    _subs: Vec<Subscription>,
}

/// The primary window's workspace (receives `fuji` command line requests).
struct PrimaryWorkspace {
    window: AnyWindowHandle,
    workspace: WeakEntity<Workspace>,
}

impl Global for PrimaryWorkspace {}

/// Every window's workspace, for Quit.
#[derive(Default)]
struct OpenWorkspaces {
    list: Vec<(AnyWindowHandle, WeakEntity<Workspace>)>,
    /// A Quit is asking about unsaved files.
    quitting: bool,
}

impl Global for OpenWorkspaces {}

/// The Quit action (⌘Q, Fuji ▸ Quit Fuji, File ▸ Quit, the palette): asks
/// about unsaved files in every window, one dirty tab at a time, then quits
/// unless a question was cancelled (or a save failed).
pub fn request_quit(cx: &mut App) {
    let open = cx.default_global::<OpenWorkspaces>();
    if open.quitting {
        return;
    }
    open.list.retain(|(_, ws)| ws.upgrade().is_some());
    let list = open.list.clone();
    let needs_prompt = list.iter().any(|(_, ws)| {
        ws.upgrade()
            .is_some_and(|ws| ws.read(cx).needs_close_question(cx))
    });
    if !needs_prompt {
        cx.quit();
        return;
    }
    // A hidden Fuji (closed with "keep running") shows its questions.
    cx.activate(true);
    cx.default_global::<OpenWorkspaces>().quitting = true;
    cx.spawn(async move |cx| {
        let mut proceed = true;
        for (handle, ws) in list {
            let task = handle.update(cx, |_, window, cx| {
                ws.update(cx, |ws, cx| {
                    if ws.needs_close_question(cx) {
                        window.activate_window();
                    }
                    ws.confirm_all(Closing::Quit, window, cx)
                })
            });
            // A window closed meanwhile has nothing left to ask.
            let Ok(Ok(task)) = task else { continue };
            if !task.await {
                proceed = false;
                break;
            }
        }
        cx.update(|cx| {
            cx.default_global::<OpenWorkspaces>().quitting = false;
            if proceed {
                cx.quit();
            }
        });
    })
    .detach();
}

/// How many workspace windows are open.
fn open_workspace_count(cx: &mut App) -> usize {
    let open = cx.default_global::<OpenWorkspaces>();
    open.list.retain(|(_, ws)| ws.upgrade().is_some());
    open.list.len()
}

/// Whether `view`'s Files pane has unsaved changes.
fn has_unsaved(view: &Entity<RepoView>, cx: &App) -> bool {
    view.read(cx).files_pane().read(cx).dirty_count() > 0
}

/// What still runs in each of `views` (terminal programs, agents, a chat
/// turn), when Settings asks before closing a running terminal.
fn busy_repos(views: &[Entity<RepoView>], cx: &App) -> Vec<(Entity<RepoView>, BusyRepo)> {
    if !crate::terminal::terminal_config(cx).confirm_close_running {
        return Vec::new();
    }
    views
        .iter()
        .filter_map(|v| {
            let rv = v.read(cx);
            let items = rv.running_work(cx);
            (!items.is_empty()).then(|| {
                (
                    v.clone(),
                    BusyRepo {
                        repo: rv.model().display_name(),
                        items,
                    },
                )
            })
        })
        .collect()
}

/// Keeps what `view`'s tab runs, to resume when `path` opens again: its
/// terminals and agents now, else the offer it still shows, else nothing.
/// The tour's sample is never kept.
fn remember_session(
    sessions: &mut std::collections::BTreeMap<PathBuf, crate::resume::RepoSession>,
    path: &Path,
    view: &Entity<RepoView>,
    cx: &App,
) {
    if crate::sample_repo::is_sample(path) {
        sessions.remove(path);
        return;
    }
    let rv = view.read(cx);
    let now = rv.session_snapshot(cx);
    if now.is_empty() && rv.resume_offer().is_some() {
        return;
    }
    crate::resume::record(sessions, path, now);
}

/// Asks about what still runs in `views` (once, for all of them); the
/// task yields the views that may close: all of them, or on Cancel the
/// ones with nothing running.
async fn confirm_running(
    this: &WeakEntity<Workspace>,
    views: Vec<Entity<RepoView>>,
    closing: Closing,
    cx: &mut AsyncWindowContext,
) -> Vec<Entity<RepoView>> {
    let asked = this.update_in(cx, |_, window, cx| {
        let busy = busy_repos(&views, cx);
        if busy.is_empty() {
            return None;
        }
        window.activate_window();
        let repos: Vec<BusyRepo> = busy.iter().map(|(_, b)| b.clone()).collect();
        let busy_views: Vec<Entity<RepoView>> = busy.into_iter().map(|(v, _)| v).collect();
        Some((busy_views, running::ask(closing, &repos, window, cx)))
    });
    match asked {
        Ok(None) => views,
        Ok(Some((busy, answer))) => {
            if answer.await {
                views
            } else {
                views.into_iter().filter(|v| !busy.contains(v)).collect()
            }
        }
        Err(_) => Vec::new(),
    }
}

/// Asks the queued tabs' questions one after another (see
/// [`ConfirmQueue`]).
async fn run_confirm_queue(
    this: &WeakEntity<Workspace>,
    mut queue: ConfirmQueue<Entity<RepoView>>,
    cx: &mut AsyncWindowContext,
) -> Confirmed<Entity<RepoView>> {
    while let Some(view) = queue.next_question() {
        let resolution = confirm_tab(this, view, cx).await;
        queue.answer(resolution);
    }
    queue.finish()
}

/// Shows tab `view` and asks about its unsaved files; saves them on Save
/// All. A failed save is shown and keeps the tab.
async fn confirm_tab(
    this: &WeakEntity<Workspace>,
    view: Entity<RepoView>,
    cx: &mut AsyncWindowContext,
) -> Resolution {
    let asked = this.update_in(cx, |ws, window, cx| {
        if let Some(ix) = ws.tabs.iter().position(|t| t.view == view) {
            ws.activate(ix, window, cx);
        }
        // Show the editor tabs the question is about.
        view.update(cx, |rv, cx| rv.set_center_mode(CenterMode::Files, cx));
        let pane = view.read(cx).files_pane().clone();
        let files: Vec<String> = pane
            .read(cx)
            .dirty_files()
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        if files.is_empty() {
            return None;
        }
        let repo = view.read(cx).model().display_name();
        Some((pane, unsaved::ask(&repo, &files, window, cx)))
    });
    let (pane, answer) = match asked {
        Ok(Some(asked)) => asked,
        // Saved or reverted meanwhile.
        Ok(None) => return Resolution::Proceed,
        // The window is gone.
        Err(_) => return Resolution::Keep,
    };
    let choice = answer.await;
    let failures = if choice == UnsavedChoice::SaveAll {
        match cx.update(|window, cx| pane.update(cx, |p, cx| p.save_all(window, cx))) {
            Ok(task) => task.await,
            Err(_) => return Resolution::Keep,
        }
    } else {
        Vec::new()
    };
    if !failures.is_empty() {
        cx.update(|window, cx| {
            window.push_notification(
                Notification::error(unsaved::failure_text(&failures)).title("Couldn't save"),
                cx,
            )
        })
        .ok();
    }
    unsaved::resolve(choice, &failures)
}

/// The primary window, if it is still open.
pub fn primary_window(cx: &App) -> Option<AnyWindowHandle> {
    cx.try_global::<PrimaryWorkspace>()
        .filter(|p| p.workspace.upgrade().is_some())
        .map(|p| p.window)
}

/// Whether the primary window still exists.
pub fn has_primary(cx: &App) -> bool {
    cx.try_global::<PrimaryWorkspace>()
        .is_some_and(|p| p.workspace.upgrade().is_some())
}

/// Opens (or activates) `paths` as tabs of the primary window and brings
/// it to the front. False if there is no primary window.
pub fn open_in_primary(paths: Vec<PathBuf>, cx: &mut App) -> bool {
    let Some((window, ws)) = cx
        .try_global::<PrimaryWorkspace>()
        .map(|p| (p.window, p.workspace.clone()))
    else {
        return false;
    };
    window
        .update(cx, |_, window, cx| {
            let ok = ws
                .update(cx, |ws, cx| ws.open_paths(paths, Some(0), window, cx))
                .is_ok();
            window.activate_window();
            ok
        })
        .unwrap_or(false)
}

/// "repo — branch" for the window title ("Fuji" without a tab).
pub fn window_title(repo: Option<&str>, head: Option<&git_core::refs::HeadState>) -> String {
    use git_core::refs::HeadState;
    let Some(repo) = repo else {
        return "Fuji".into();
    };
    match head {
        Some(HeadState::Branch(b)) | Some(HeadState::Unborn(b)) => format!("{repo} — {b}"),
        Some(HeadState::Detached(oid)) => format!("{repo} — detached at {}", oid.short()),
        None => repo.to_string(),
    }
}

impl Focusable for Workspace {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

/// Payload of a tab being dragged (for reordering).
#[derive(Clone)]
struct DraggedTab {
    ix: usize,
    label: SharedString,
}

impl Render for DraggedTab {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_3()
            .py_1()
            .rounded_md()
            .text_sm()
            .bg(cx.theme().tab_active)
            .border_1()
            .border_color(cx.theme().border)
            .child(self.label.clone())
    }
}

impl Workspace {
    /// `state` was loaded from `state_path`; `open_now` are paths from the
    /// command line (opened after the restored tabs, the first one active).
    /// The `primary` window receives later command line requests.
    pub fn new(
        state: AppState,
        state_path: Option<PathBuf>,
        open_now: Vec<PathBuf>,
        primary: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        if !cx.has_global::<crate::state::UiPrefsStore>() {
            crate::state::init_ui_prefs(state.ui.clone(), cx);
        }
        if primary {
            let workspace = cx.entity().downgrade();
            cx.set_global(PrimaryWorkspace {
                window: window.window_handle(),
                workspace,
            });
        }
        {
            let weak = cx.entity().downgrade();
            let open = cx.default_global::<OpenWorkspaces>();
            open.list.retain(|(_, ws)| ws.upgrade().is_some());
            open.list.push((window.window_handle(), weak.clone()));
            // The window's close button (and anything else that closes it
            // through the platform) asks about unsaved files first.
            window.on_window_should_close(cx, move |window, cx| {
                weak.update(cx, |ws, cx| ws.window_should_close(window, cx))
                    .unwrap_or(true)
            });
        }
        let (bridge, mut prompts, err) = AskpassBridge::start();
        if let Some(err) = err {
            eprintln!("fuji: askpass unavailable: {err}");
        }
        let askpass_task = cx.spawn_in(window, async move |_, cx| {
            while let Some(prompt) = prompts.next().await {
                let Ok(()) = cx.update(|window, cx| askpass::open_prompt(prompt, window, cx))
                else {
                    break;
                };
            }
        });

        let subs = vec![
            cx.observe_window_activation(window, |this, window, cx| {
                let now = Instant::now();
                if window.is_window_active() {
                    // Reduce motion may have changed while we were away.
                    crate::motion::sync_reduce_motion(cx);
                    if let Some(tab) = this.tabs.get(this.active) {
                        tab.view.update(cx, |rv, cx| rv.on_window_activated(cx));
                    }
                    let due = this.fetch.window_activated(now);
                    this.fetch_repos(due, cx);
                } else {
                    this.fetch.window_deactivated(now);
                }
            }),
            cx.observe_window_bounds(window, |this, window, cx| {
                let b = window.window_bounds().get_bounds();
                this.state.window = Some(WindowGeometry {
                    x: f32::from(b.origin.x),
                    y: f32::from(b.origin.y),
                    width: f32::from(b.size.width),
                    height: f32::from(b.size.height),
                });
                this.schedule_save(cx);
            }),
            cx.observe_window_appearance(window, |this, window, cx| {
                if this.state.theme == ThemePref::System {
                    let before = crate::theme_switch::background(cx);
                    apply_theme(ThemePref::System, window, cx);
                    crate::theme_switch::begin(before, window, cx);
                }
            }),
            cx.observe_global::<crate::state::UiPrefsStore>(|this, cx| {
                apply_general_prefs(cx);
                this.schedule_save(cx);
            }),
            cx.on_app_quit(|this, cx| {
                this.save_now(cx);
                async {}
            }),
        ];

        crate::theme_files::apply_selected(false, cx);
        apply_theme(state.theme, window, cx);

        // Groups come back empty; tabs join them as they open.
        let mut groups = GroupSet::default();
        let mut pending_groups = Vec::new();
        for g in &state.tab_groups {
            let id = groups.create(&g.name, Some(g.color), g.collapsed);
            pending_groups.extend(g.tabs.iter().map(|p| (p.clone(), id)));
        }

        let fetch_task = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(background_fetch::TICK).await;
                if this.update(cx, |this, cx| this.fetch_tick(cx)).is_err() {
                    break;
                }
            }
        });

        let fetch = FetchScheduler::new(state.settings.fetch_interval_minutes);
        let mut this = Self {
            tabs: Vec::new(),
            active: 0,
            groups,
            pending_groups,
            state,
            state_path,
            net: bridge.net.clone(),
            focus_handle: cx.focus_handle(),
            opening: 0,
            fetch,
            clones: Vec::new(),
            next_clone_id: 0,
            window_title: String::new(),
            prompting: false,
            close_confirmed: false,
            tour: None,
            tour_pending: false,
            welcome_tab: false,
            welcome_active: false,
            tour_sample: None,
            building_sample: false,
            _askpass: bridge,
            menu_bar: (!cfg!(target_os = "macos"))
                .then(|| gpui_kit::component::menu::AppMenuBar::new(cx)),
            _askpass_task: askpass_task,
            _save_task: None,
            _fetch_task: fetch_task,
            _subs: subs,
        };

        // File ▸ Open Recent (and the in-window menu bar) follow the list.
        this.publish_recent(cx);
        this._subs.push(
            cx.observe_global::<crate::pickers::RecentRepos>(|this, cx| {
                if let Some(bar) = &this.menu_bar {
                    bar.update(cx, |b, cx| b.reload(cx));
                }
            }),
        );

        // Restore tabs in order, then CLI paths.
        let restore = this.state.open_repos.clone();
        let restore_active = this.state.active_tab;
        let activate = if open_now.is_empty() {
            Some(restore_active)
        } else {
            Some(restore.len())
        };
        let mut paths = restore;
        paths.extend(open_now);
        this.open_paths(paths, activate, window, cx);
        this
    }

    // ------------------------------------------------------------- tabs

    /// The active tab's view.
    #[allow(dead_code)] // shared API for the pane modules
    pub fn active_view(&self) -> Option<&Entity<RepoView>> {
        self.tabs.get(self.active).map(|t| &t.view)
    }

    /// Opens `paths` (in order, in the background). `activate` is an index
    /// into `paths`; reports failures as notifications.
    pub fn open_paths(
        &mut self,
        paths: Vec<PathBuf>,
        activate: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_paths_in(paths, activate, None, window, cx);
    }

    /// [`Self::open_paths`]; newly opened tabs join `group` (if it exists).
    fn open_paths_in(
        &mut self,
        paths: Vec<PathBuf>,
        activate: Option<usize>,
        group: Option<GroupId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if paths.is_empty() {
            return;
        }
        self.opening += 1;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let opened = cx
                .background_spawn(async move {
                    paths
                        .into_iter()
                        .map(|p| (Repo::open(&p).map_err(|e| e.to_string()), p))
                        .collect::<Vec<_>>()
                })
                .await;
            this.update_in(cx, |this, window, cx| {
                this.opening -= 1;
                // Opened from the New Tab: the repository takes its place.
                let from_welcome = this.welcome_active;
                let mut target = None;
                for (i, (result, path)) in opened.into_iter().enumerate() {
                    match result {
                        Ok(repo) => {
                            let before = this.tabs.len();
                            let ix = this.add_tab(repo, window, cx);
                            if this.tabs.len() > before
                                && let Some(g) = group.filter(|g| this.groups.get(*g).is_some())
                                && this.tabs[ix].group.is_none()
                            {
                                this.tabs[ix].group = Some(g);
                            }
                            if activate == Some(i) {
                                target = Some(this.tabs[ix].path.clone());
                            }
                        }
                        Err(e) => {
                            this.state.open_repos.retain(|p| p != &path);
                            window.push_notification(
                                Notification::error(e)
                                    .title(format!("Can't open {}", path.display())),
                                cx,
                            );
                        }
                    }
                }
                // The first batch (restore) has run: forget memberships of
                // tabs that didn't open, then make groups contiguous.
                this.pending_groups.clear();
                let opened = target.is_some();
                let target = target.or_else(|| this.tabs.get(this.active).map(|t| t.path.clone()));
                tab_groups::normalize(&mut this.tabs);
                tab_groups::prune(&mut this.tabs, &mut this.groups);
                let ix = target
                    .and_then(|p| this.tabs.iter().position(|t| t.path == p))
                    .unwrap_or(this.active)
                    .min(this.tabs.len().saturating_sub(1));
                if from_welcome && opened {
                    this.welcome_tab = false;
                }
                this.activate(ix, window, cx);
                if from_welcome && !opened {
                    // Nothing opened (an error): stay on the New Tab.
                    this.welcome_active = this.welcome_tab;
                }
                // Welcome ▸ Take the Tour: the sample is open, start.
                if this.tour.is_none()
                    && let Some(sample) = this.tour_sample.clone()
                    && let Some(ix) = this.tabs.iter().position(|t| same_path(&t.path, &sample))
                {
                    this.activate(ix, window, cx);
                    crate::tour::start(this, window, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Adds a tab (or finds the existing one) and returns its index.
    fn add_tab(&mut self, repo: Repo, window: &mut Window, cx: &mut Context<Self>) -> usize {
        let path = repo.workdir.clone();
        if let Some(ix) = self.tabs.iter().position(|t| same_path(&t.path, &path)) {
            return ix;
        }
        let layout = PaneLayout {
            sidebar_width: self.state.sidebar_width,
            detail_width: self.state.detail_width,
            sidebar_visible: !self.state.sidebar_collapsed,
            detail_visible: !self.state.details_collapsed,
        };
        let net = self.net.clone();
        let view = cx.new(|cx| RepoView::new(repo, net, layout, window, cx));
        let sub = cx.subscribe_in(
            &view,
            window,
            |this, view, ev: &RepoEvent, window, cx| match ev {
                RepoEvent::OpenRepository(path) => {
                    // Worktrees and submodules join the opener's group.
                    let group = this
                        .tabs
                        .iter()
                        .find(|t| t.view == *view)
                        .and_then(|t| t.group);
                    this.open_paths_in(vec![path.clone()], Some(0), group, window, cx)
                }
                RepoEvent::LayoutChanged => {
                    let sizes = view.read(cx).pane_sizes(cx);
                    if let Some(w) = sizes.sidebar {
                        this.state.sidebar_width = w;
                    }
                    if let Some(w) = sizes.detail {
                        this.state.detail_width = w;
                    }
                    this.schedule_save(cx);
                }
                RepoEvent::ModelChanged => cx.notify(), // tab title
                RepoEvent::AgentAlert(alert) => {
                    this.agent_alert(view.clone(), alert.clone(), window, cx)
                }
                RepoEvent::AgentAttention => cx.notify(), // tab badge
                RepoEvent::OutsideActivity(lines) => {
                    let in_front = window.is_window_active()
                        && this.tabs.get(this.active).is_some_and(|t| t.view == *view);
                    if !in_front && crate::state::ui_prefs(cx).general.notify_agent_commits {
                        let name = view
                            .read(cx)
                            .repo()
                            .workdir
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_default();
                        crate::notify::notify(&name, &lines.join("\n"), window, cx);
                    }
                }
                _ => {}
            },
        );
        if !crate::sample_repo::is_sample(&path) {
            self.state.push_recent(&path);
        }
        self.publish_recent(cx);
        // What ran here when it last closed: offered back in a bar.
        if let Some(saved) = self.state.sessions.get(&path).cloned() {
            view.update(cx, |rv, cx| rv.set_resume_offer(Some(saved), cx));
        }
        let group = self
            .pending_groups
            .iter()
            .position(|(p, _)| same_path(p, &path))
            .map(|i| self.pending_groups.remove(i).1);
        if self.fetch.repo_opened(&path) && view.update(cx, |rv, cx| rv.quiet_fetch(cx)) {
            self.fetch.started(&path, Instant::now());
        }
        // Redraw the tab's unsaved-files dot when it changes.
        let files = view.read(cx).files_pane().clone();
        let files_sub = cx.subscribe(&files, |_, _, _: &FilesEvent, cx| cx.notify());
        self.tabs.push(OpenTab {
            view,
            path,
            group,
            _subs: vec![sub, files_sub],
        });
        self.maybe_first_tour(window, cx);
        self.tabs.len() - 1
    }

    /// The first time a repository opens (in the primary window), the tour
    /// starts on its own, once the restored tabs have settled.
    fn maybe_first_tour(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.tour_seen
            || self.tour_pending
            || self.tour.is_some()
            || self.state_path.is_none()
        {
            return;
        }
        self.tour_pending = true;
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(900))
                .await;
            this.update_in(cx, |this, window, cx| {
                this.tour_pending = false;
                if !this.state.tour_seen && this.tour.is_none() && !this.tabs.is_empty() {
                    crate::tour::start(this, window, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// The tour was closed: it won't start on its own again, and the
    /// sample repository it ran on (if any) closes.
    pub(crate) fn tour_finished(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.state.tour_seen {
            self.state.tour_seen = true;
            self.schedule_save(cx);
        }
        if let Some(sample) = self.tour_sample.take()
            && let Some(ix) = self.tabs.iter().position(|t| same_path(&t.path, &sample))
        {
            self.close_tabs_now(vec![ix], window, cx);
        }
    }

    /// Help ▸ Take the Tour. With no repository in front (the Welcome
    /// page), the tour runs on a sample repository built for it, so every
    /// card has something to show.
    fn start_tour(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.tour.is_some() {
            crate::tour::start(self, window, cx);
            return;
        }
        if !self.tabs.is_empty() {
            // From the New Tab: tour the repository tab that was in front.
            if self.welcome_active {
                let ix = self.active;
                self.activate(ix, window, cx);
            }
            crate::tour::start(self, window, cx);
            return;
        }
        if self.building_sample {
            return;
        }
        let Some(base) = crate::sample_repo::base_dir() else {
            return;
        };
        self.building_sample = true;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let built = cx
                .background_spawn(async move { crate::sample_repo::build(&base) })
                .await;
            this.update_in(cx, |this, window, cx| {
                this.building_sample = false;
                match built {
                    Ok(path) => {
                        this.tour_sample = Some(path.clone());
                        this.open_paths(vec![path], Some(0), window, cx);
                    }
                    Err(e) => window.push_notification(
                        Notification::error(format!("{e:#}"))
                            .title("Couldn't make the tour's sample repository"),
                        cx,
                    ),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    // ------------------------------------------------- welcome and recent

    /// File ▸ New Tab and the tab bar's "+": the Welcome page in a tab of
    /// its own (with no repository open it is already showing).
    fn show_welcome(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.tabs.is_empty() {
            self.welcome_tab = true;
            self.welcome_active = true;
        }
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    /// Closes the "New Tab"; the repository tab that was in front comes
    /// back.
    fn close_welcome(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let was_active = self.welcome_active;
        self.welcome_tab = false;
        self.welcome_active = false;
        if was_active {
            let ix = self.active;
            self.activate(ix, window, cx);
        }
        cx.notify();
    }

    /// Recent repositories reach the toolbar's picker, File ▸ Open Recent
    /// and the in-window menu bar.
    fn publish_recent(&self, cx: &mut Context<Self>) {
        let recent = self.state.recent_repos.clone();
        crate::actions::set_menus(&recent, cx);
        cx.set_global(crate::pickers::RecentRepos(recent));
    }

    /// File ▸ Open Recent ▸ the `ix`th repository.
    fn open_recent(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let paths = crate::actions::recent_menu_paths(&self.state.recent_repos);
        if let Some(path) = paths.get(ix).cloned() {
            self.open_paths(vec![path], Some(0), window, cx);
        }
    }

    /// File ▸ Open Recent ▸ Clear Recent.
    fn clear_recent(&mut self, cx: &mut Context<Self>) {
        self.state.recent_repos.clear();
        self.publish_recent(cx);
        self.schedule_save(cx);
        cx.notify();
    }

    /// Tells the user an agent needs them or finished: a toast, a system
    /// notification while Fuji is in the background, and paired phones.
    /// Clicking it shows that agent.
    fn agent_alert(
        &mut self,
        view: Entity<RepoView>,
        alert: crate::agent_alerts::AgentAlert,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let general = crate::state::ui_prefs(cx).general;
        if !alert.kind.wanted(&general) {
            return;
        }
        let rv = view.read(cx);
        let repo_path = rv.repo().workdir.clone();
        let repo_name = repo_path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let branch = rv
            .model()
            .worktrees
            .iter()
            .find(|w| same_path(&w.path, &alert.worktree))
            .and_then(|w| w.branch.clone());
        if general.notify_agents_on_phone {
            crate::mobile::agent_alert(&repo_path, branch, &alert, cx);
        }
        let workspace = cx.entity().downgrade();
        let weak_view = view.downgrade();
        let target = alert.target;
        let on_click: crate::notify::OnClick = Rc::new(move |window, cx| {
            let Some(view) = weak_view.upgrade() else {
                return;
            };
            let _ = workspace.update(cx, |ws, cx| {
                if let Some(ix) = ws.tabs.iter().position(|t| t.view == view) {
                    ws.activate(ix, window, cx);
                }
            });
            view.update(cx, |rv, cx| rv.show_agent(target, window, cx));
        });
        crate::notify::notify_with(
            &alert.title(),
            &alert.body(&repo_name),
            Some(&alert.key(&repo_path)),
            Some(on_click),
            window,
            cx,
        );
    }

    pub fn activate(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.welcome_active = false;
        if let Some(tab) = self.tabs.get(ix) {
            self.active = ix;
            let handle = tab.view.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
        } else {
            self.active = 0;
            window.focus(&self.focus_handle, cx);
        }
        self.schedule_save(cx);
        cx.notify();
    }

    pub fn close_tab(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.close_tabs(vec![ix], window, cx);
    }

    /// Closes the tabs at `indices` (any order), keeping the active tab if
    /// it stays, else its neighbour. Tabs with unsaved files are asked about
    /// first, left to right; Cancel (or a failed save) keeps that tab and
    /// every later one, while the tabs before it close.
    fn close_tabs(&mut self, mut indices: Vec<usize>, window: &mut Window, cx: &mut Context<Self>) {
        indices.sort_unstable();
        indices.dedup();
        indices.retain(|i| *i < self.tabs.len());
        if indices.is_empty() || self.prompting {
            return;
        }
        let queue = ConfirmQueue::new(indices.iter().map(|&i| {
            (
                self.tabs[i].view.clone(),
                has_unsaved(&self.tabs[i].view, cx),
            )
        }));
        let views: Vec<Entity<RepoView>> =
            indices.iter().map(|&i| self.tabs[i].view.clone()).collect();
        let busy = !busy_repos(&views, cx).is_empty();
        if !queue.needs_prompt() && !busy {
            self.close_tabs_now(indices, window, cx);
            return;
        }
        self.prompting = true;
        let was_active = self.tabs.get(self.active).map(|t| t.view.clone());
        cx.spawn_in(window, async move |this, cx| {
            let mut done = run_confirm_queue(&this, queue, cx).await;
            // Then, once for all of them, what still runs in those tabs.
            if !done.approved.is_empty() {
                let closing = Closing::Tabs(done.approved.len());
                done.approved = confirm_running(&this, done.approved, closing, cx).await;
            }
            this.update_in(cx, |this, window, cx| {
                this.prompting = false;
                // Questions switched tabs; go back to the one the user was on.
                if let Some(ix) =
                    was_active.and_then(|v| this.tabs.iter().position(|t| t.view == v))
                {
                    this.active = ix;
                }
                let indices = done
                    .approved
                    .iter()
                    .filter_map(|v| this.tabs.iter().position(|t| &t.view == v))
                    .collect();
                this.close_tabs_now(indices, window, cx);
                let ix = this.active;
                this.activate(ix, window, cx);
            })
            .ok();
        })
        .detach();
    }

    /// Closes the tabs at `indices` without asking.
    fn close_tabs_now(
        &mut self,
        mut indices: Vec<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        indices.sort_unstable();
        indices.dedup();
        indices.retain(|i| *i < self.tabs.len());
        if indices.is_empty() {
            return;
        }
        let active_path = self.tabs.get(self.active).map(|t| t.path.clone());
        let mut next = self.active;
        for &ix in indices.iter().rev() {
            let tab = self.tabs.remove(ix);
            remember_session(&mut self.state.sessions, &tab.path, &tab.view, cx);
            self.fetch.repo_closed(&tab.path);
            if next > ix || (next == ix && next >= self.tabs.len()) {
                next = next.saturating_sub(1);
            }
        }
        tab_groups::prune(&mut self.tabs, &mut self.groups);
        let next = active_path
            .and_then(|p| self.tabs.iter().position(|t| t.path == p))
            .unwrap_or(next);
        self.activate(next, window, cx);
    }

    fn close_others(&mut self, keep: usize, window: &mut Window, cx: &mut Context<Self>) {
        if keep < self.tabs.len() {
            let others = (0..self.tabs.len()).filter(|i| *i != keep).collect();
            self.close_tabs(others, window, cx);
        }
    }

    // ------------------------------------------------------ unsaved files

    /// How many tabs have unsaved editor files.
    pub fn unsaved_tab_count(&self, cx: &App) -> usize {
        self.tabs
            .iter()
            .filter(|t| has_unsaved(&t.view, cx))
            .count()
    }

    /// Asks about every tab with unsaved files, left to right, without
    /// closing any tab (for closing the window or quitting). The task yields
    /// false when a question was cancelled or a save failed, or another
    /// question is already up.
    pub fn confirm_all(
        &mut self,
        closing: Closing,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<bool> {
        if self.prompting {
            return Task::ready(false);
        }
        let queue = ConfirmQueue::new(
            self.tabs
                .iter()
                .map(|t| (t.view.clone(), has_unsaved(&t.view, cx))),
        );
        let views: Vec<Entity<RepoView>> = self.tabs.iter().map(|t| t.view.clone()).collect();
        if !queue.needs_prompt() && busy_repos(&views, cx).is_empty() {
            return Task::ready(true);
        }
        self.prompting = true;
        cx.spawn_in(window, async move |this, cx| {
            let done = run_confirm_queue(&this, queue, cx).await;
            let mut ok = !done.cancelled;
            if ok {
                let n = views.len();
                ok = confirm_running(&this, views, closing, cx).await.len() == n;
            }
            this.update(cx, |this, _| this.prompting = false).ok();
            ok
        })
    }

    /// Whether closing this window would ask something (unsaved files, or
    /// programs still running in its terminals).
    pub fn needs_close_question(&self, cx: &App) -> bool {
        let views: Vec<Entity<RepoView>> = self.tabs.iter().map(|t| t.view.clone()).collect();
        self.unsaved_tab_count(cx) > 0 || !busy_repos(&views, cx).is_empty()
    }

    /// `on_window_should_close`: lets the window close when nothing is
    /// unsaved; otherwise keeps it, asks, and closes it afterwards unless
    /// cancelled.
    fn window_should_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        // The last window only hides (macOS) or minimizes: what runs in it
        // keeps running until Quit.
        let quitting = cx.default_global::<OpenWorkspaces>().quitting;
        if !self.close_confirmed
            && !quitting
            && crate::state::ui_prefs(cx).general.keep_running_on_close
            && open_workspace_count(cx) <= 1
        {
            self.save_now(cx);
            if cfg!(target_os = "macos") {
                cx.hide();
            } else {
                window.minimize_window();
            }
            return false;
        }
        if self.close_confirmed || !self.needs_close_question(cx) {
            // Keep what the tabs run, to resume them next time.
            self.save_now(cx);
            return true;
        }
        if self.prompting {
            window.activate_window();
            return false;
        }
        let task = self.confirm_all(Closing::Window, window, cx);
        cx.spawn_in(window, async move |this, cx| {
            if task.await {
                this.update_in(cx, |this, window, cx| {
                    this.close_confirmed = true;
                    this.save_now(cx);
                    window.remove_window();
                })
                .ok();
            }
        })
        .detach();
        false
    }

    /// Changes tabs/groups with `f`, then keeps groups contiguous, drops
    /// empty groups, keeps the active tab active and saves.
    fn regroup(
        &mut self,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut Vec<OpenTab>, &mut GroupSet),
    ) {
        let active_path = self.tabs.get(self.active).map(|t| t.path.clone());
        f(&mut self.tabs, &mut self.groups);
        tab_groups::normalize(&mut self.tabs);
        tab_groups::prune(&mut self.tabs, &mut self.groups);
        if let Some(p) = active_path {
            self.active = self.tabs.iter().position(|t| t.path == p).unwrap_or(0);
        }
        self.schedule_save(cx);
        cx.notify();
    }

    /// Drag and drop of tab `from` onto tab `to` (joins `to`'s group).
    pub fn move_tab(&mut self, from: usize, to: usize, cx: &mut Context<Self>) {
        self.regroup(cx, |tabs, groups| {
            tab_groups::move_tab(tabs, groups, from, to);
        });
    }

    // ------------------------------------------------------------- groups

    /// Asks for a name, then puts tab `ix` into a new group.
    fn new_group_with_tab(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let weak = cx.entity().downgrade();
        let name = self.groups.default_name();
        dialogs::prompt(
            window,
            cx,
            "New Tab Group",
            vec![Field::new("Name").initial(name)],
            "Create",
            move |values, _, cx| {
                let name = values.into_iter().next().unwrap_or_default();
                weak.update(cx, |this, cx| {
                    this.regroup(cx, |tabs, groups| {
                        tab_groups::new_group_with_tab(tabs, groups, ix, &name);
                    })
                })
                .ok();
            },
        );
    }

    fn rename_group(&mut self, group: GroupId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(name) = self.groups.get(group).map(|g| g.name.clone()) else {
            return;
        };
        let weak = cx.entity().downgrade();
        dialogs::prompt(
            window,
            cx,
            "Rename Tab Group",
            vec![Field::new("Name").initial(name)],
            "Rename",
            move |values, _, cx| {
                let name = values.into_iter().next().unwrap_or_default();
                weak.update(cx, |this, cx| {
                    this.regroup(cx, |_, groups| groups.rename(group, &name))
                })
                .ok();
            },
        );
    }

    fn toggle_group(&mut self, group: GroupId, window: &mut Window, cx: &mut Context<Self>) {
        self.regroup(cx, |_, groups| groups.toggle_collapsed(group));
        // Collapsing hides the active tab only once another tab is active;
        // keep focus on it so keyboard shortcuts still work.
        let ix = self.active;
        self.activate(ix, window, cx);
    }

    /// Closes every tab of `group`; the group goes with its last tab (a
    /// cancelled unsaved-files question keeps the rest in the group).
    fn close_group(&mut self, group: GroupId, window: &mut Window, cx: &mut Context<Self>) {
        let indices = tab_groups::group_tab_indices(&self.tabs, group);
        self.close_tabs(indices, window, cx);
    }

    // ------------------------------------------------------------- fetch

    /// Starts the periodic fetches that are due; refreshes "N min ago".
    fn fetch_tick(&mut self, cx: &mut Context<Self>) {
        let due = self.fetch.due(Instant::now());
        self.fetch_repos(due, cx);
        if let Some(tab) = self.tabs.get(self.active) {
            tab.view.update(cx, |_, cx| cx.notify());
        }
    }

    /// Starts a quiet fetch in each tab of `paths` that isn't busy.
    fn fetch_repos(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        let now = Instant::now();
        for path in paths {
            if let Some(tab) = self.tabs.iter().find(|t| t.path == path)
                && tab.view.update(cx, |rv, cx| rv.quiet_fetch(cx))
            {
                self.fetch.started(&path, now);
            }
        }
    }

    // ------------------------------------------------------------- settings

    pub fn settings(&self) -> &Settings {
        &self.state.settings
    }

    pub fn theme_pref(&self) -> ThemePref {
        self.state.theme
    }

    pub fn set_theme(&mut self, pref: ThemePref, window: &mut Window, cx: &mut Context<Self>) {
        self.state.theme = pref;
        let before = crate::theme_switch::background(cx);
        apply_theme(pref, window, cx);
        crate::theme_switch::begin(before, window, cx);
        self.schedule_save(cx);
        window.refresh();
    }

    pub fn set_fetch_interval(&mut self, minutes: u32, cx: &mut Context<Self>) {
        if self.state.settings.fetch_interval_minutes != minutes {
            self.state.settings.fetch_interval_minutes = minutes;
            self.fetch.set_interval_minutes(minutes);
            self.schedule_save(cx);
            cx.notify();
        }
    }

    pub fn set_clone_dir(&mut self, dir: Option<PathBuf>, cx: &mut Context<Self>) {
        if self.state.settings.clone_dir != dir {
            self.state.settings.clone_dir = dir;
            self.schedule_save(cx);
        }
    }

    // ------------------------------------------------------------- clone

    /// Clones `url` into `parent` (from the Clone dialog) and opens it.
    pub fn start_clone(
        &mut self,
        url: String,
        parent: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let dest = match crate::clone::clone_destination(&parent, &url) {
            Ok(d) => d,
            Err(e) => {
                window.push_notification(Notification::error(e).title("Clone Repository"), cx);
                return;
            }
        };
        self.next_clone_id += 1;
        let id = self.next_clone_id;
        let name = dest
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        self.clones.push(CloneJob {
            id,
            name,
            progress: None,
        });
        cx.notify();
        let (tx, mut rx) = futures::channel::mpsc::unbounded::<String>();
        cx.spawn(async move |this, cx| {
            while let Some(p) = rx.next().await {
                let ok = this.update(cx, |this, cx| {
                    if let Some(job) = this.clones.iter_mut().find(|j| j.id == id) {
                        job.progress = Some(p);
                        cx.notify();
                    }
                });
                if ok.is_err() {
                    break;
                }
            }
        })
        .detach();
        let net = self.net.clone();
        let url = url.trim().to_string();
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    git_core::remote::clone(&url, &dest, &net, &mut |p| {
                        let text = match p.percent {
                            Some(pc) => format!("{} {pc}%", p.phase),
                            None => p.phase,
                        };
                        let _ = tx.unbounded_send(text);
                    })
                })
                .await;
            this.update_in(cx, |this, window, cx| {
                this.clones.retain(|j| j.id != id);
                match result {
                    Ok(repo) => this.open_paths(vec![repo.workdir], Some(0), window, cx),
                    Err(e) => window.push_notification(
                        Notification::error(e.stderr.trim().to_string()).title("Clone failed"),
                        cx,
                    ),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn render_clones(&self, cx: &App) -> Option<gpui_kit::AnyElement> {
        if self.clones.is_empty() {
            return None;
        }
        let muted = cx.theme().muted_foreground;
        Some(
            h_flex()
                .gap_3()
                .px_2()
                .text_xs()
                .text_color(muted)
                .children(self.clones.iter().map(|j| {
                    let text = match &j.progress {
                        Some(p) => format!("Cloning {} — {p}", j.name),
                        None => format!("Cloning {}…", j.name),
                    };
                    h_flex()
                        .gap_1()
                        .child(Spinner::new().xsmall())
                        .child(div().child(text))
                }))
                .into_any_element(),
        )
    }

    // ------------------------------------------------------------- state

    fn snapshot(&self, cx: &App) -> AppState {
        let mut s = self.state.clone();
        s.ui = crate::state::ui_prefs(cx);
        s.open_repos = self
            .tabs
            .iter()
            .filter(|t| !crate::sample_repo::is_sample(&t.path))
            .map(|t| t.path.clone())
            .collect();
        for t in &self.tabs {
            remember_session(&mut s.sessions, &t.path, &t.view, cx);
        }
        s.active_tab = self.active;
        s.tab_groups = self
            .groups
            .iter()
            .map(|g| TabGroupState {
                name: g.name.clone(),
                color: g.color,
                collapsed: g.collapsed,
                tabs: self
                    .tabs
                    .iter()
                    .filter(|t| t.group == Some(g.id))
                    .map(|t| &t.path)
                    .chain(
                        self.pending_groups
                            .iter()
                            .filter(|(_, id)| *id == g.id)
                            .map(|(p, _)| p),
                    )
                    .cloned()
                    .collect(),
            })
            .filter(|g| !g.tabs.is_empty())
            .collect();
        s
    }

    /// Tells the Containers panes which tabs are open and how they're grouped.
    fn publish_tabs(&self, cx: &mut Context<Self>) {
        let tabs = self
            .tabs
            .iter()
            .map(|t| {
                let group = t
                    .group
                    .and_then(|g| self.groups.get(g))
                    .map(|g| g.name.clone());
                (t.path.clone(), group)
            })
            .collect();
        crate::containers::publish_tabs(cx.entity_id(), tabs, cx);
    }

    fn schedule_save(&mut self, cx: &mut Context<Self>) {
        self.publish_tabs(cx);
        if self.state_path.is_none() {
            return;
        }
        self._save_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SAVE_DEBOUNCE).await;
            let Ok(Some((state, path))) = this.update(cx, |this, cx| {
                this.state_path.clone().map(|p| (this.snapshot(cx), p))
            }) else {
                return;
            };
            let result = cx
                .background_spawn(async move { state.save_to(&path) })
                .await;
            if let Err(e) = result {
                eprintln!("fuji: saving state failed: {e}");
            }
        }));
    }

    fn save_now(&mut self, cx: &App) {
        if let Some(path) = &self.state_path
            && let Err(e) = self.snapshot(cx).save_to(path)
        {
            eprintln!("fuji: saving state failed: {e}");
        }
    }

    // ------------------------------------------------------------- actions

    fn open_repository(&mut self, _: &OpenRepository, window: &mut Window, cx: &mut Context<Self>) {
        self.prompt_open("Open Repository", window, cx);
    }

    fn open_folder(&mut self, _: &OpenFolder, window: &mut Window, cx: &mut Context<Self>) {
        self.prompt_open("Open Folder of Repositories", window, cx);
    }

    /// Asks for a folder and opens it: a repository opens as a tab; a folder
    /// holding repositories opens them all as one tab group named after it.
    fn prompt_open(&mut self, title: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(title.into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = paths.await;
            this.update_in(cx, |this, window, cx| match result {
                Ok(Ok(Some(paths))) => {
                    for dir in paths {
                        this.open_folder_or_repo(dir, window, cx);
                    }
                }
                Ok(Ok(None)) | Err(_) => {}
                Ok(Err(e)) => {
                    window.push_notification(Notification::error(e.to_string()).title(title), cx)
                }
            })
            .ok();
        })
        .detach();
    }

    /// Opens `dir` as a repository, or, when it isn't one but holds some
    /// (up to two levels down), opens them as one tab group named after the
    /// folder. Repositories already open join that group if they have none.
    pub fn open_folder_or_repo(
        &mut self,
        dir: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.spawn_in(window, async move |this, cx| {
            let scan = dir.clone();
            let found = cx
                .background_spawn(async move {
                    if git_core::discover::is_repo_root(&scan) {
                        Vec::new()
                    } else {
                        git_core::discover::find_repositories(&scan, 2)
                    }
                })
                .await;
            this.update_in(cx, |this, window, cx| {
                if found.is_empty() {
                    // A repository (or a folder inside one): open as usual.
                    this.open_paths(vec![dir], Some(0), window, cx);
                    return;
                }
                let name = git_core::discover::folder_label(&dir);
                let existing = this.groups.iter().find(|g| g.name == name).map(|g| g.id);
                let gid = match existing {
                    Some(id) => id,
                    None => {
                        let color = this.groups.next_color();
                        this.groups.create(&name, Some(color), false)
                    }
                };
                for t in this.tabs.iter_mut() {
                    if t.group.is_none() && found.iter().any(|p| same_path(p, &t.path)) {
                        t.group = Some(gid);
                    }
                }
                this.open_paths_in(found, Some(0), Some(gid), window, cx);
            })
            .ok();
        })
        .detach();
    }

    fn clone_repository(
        &mut self,
        _: &CloneRepository,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let dir = self.state.settings.effective_clone_dir();
        crate::clone::open_dialog(cx.entity().downgrade(), &dir, window, cx);
    }

    fn open_settings(&mut self, _: &OpenSettings, window: &mut Window, cx: &mut Context<Self>) {
        crate::settings::open(cx.entity(), window, cx);
    }

    /// Fuji ▸ Check for Updates….
    fn check_for_updates(
        &mut self,
        _: &CheckForUpdates,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        crate::updates::check(Some(window.window_handle()), cx);
    }

    /// Restart to Update (palette, the update notification).
    fn restart_to_update(
        &mut self,
        _: &RestartToUpdate,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        crate::updates::restart_to_update(Some(window.window_handle()), cx);
    }

    /// Fuji ▸ Install Command Line Tools… (menu, palette). Settings calls
    /// [`install_cli`] directly: its dialog sits outside the workspace's
    /// element tree, so an action dispatched there never reaches this.
    fn install_command(&mut self, _: &InstallCommand, window: &mut Window, cx: &mut Context<Self>) {
        install_cli(window, cx);
    }

    fn toggle_sidebar(&mut self, _: &ToggleSidebar, _: &mut Window, cx: &mut Context<Self>) {
        if self.toggle_drawer(crate::responsive::Side::Left, cx) {
            return;
        }
        self.state.sidebar_collapsed = !self.state.sidebar_collapsed;
        let visible = !self.state.sidebar_collapsed;
        for tab in &self.tabs {
            tab.view
                .update(cx, |rv, cx| rv.set_sidebar_visible(visible, cx));
        }
        self.schedule_save(cx);
    }

    fn toggle_details(&mut self, _: &ToggleDetails, _: &mut Window, cx: &mut Context<Self>) {
        if self.toggle_drawer(crate::responsive::Side::Right, cx) {
            return;
        }
        self.state.details_collapsed = !self.state.details_collapsed;
        let visible = !self.state.details_collapsed;
        for tab in &self.tabs {
            tab.view
                .update(cx, |rv, cx| rv.set_detail_visible(visible, cx));
        }
        self.schedule_save(cx);
    }

    /// In a window too narrow to dock `side`'s panel, its toggle slides it
    /// in as a drawer and keeps the saved layout. Returns whether it did.
    fn toggle_drawer(&mut self, side: crate::responsive::Side, cx: &mut Context<Self>) -> bool {
        let Some(view) = self.active_view().cloned() else {
            return false;
        };
        if !view.read(cx).panel_compact(side) {
            return false;
        }
        view.update(cx, |rv, cx| rv.toggle_drawer(side, cx));
        true
    }

    fn toggle_appearance(
        &mut self,
        _: &ToggleAppearance,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_theme(self.state.theme.next(), window, cx);
        let name = match self.state.theme {
            ThemePref::System => "Appearance: follow system",
            ThemePref::Light => "Appearance: light",
            ThemePref::Dark => "Appearance: dark",
        };
        window.push_notification(Notification::info(name), cx);
    }

    /// The toolbar's Light/Dark button: the opposite of what shows now, as
    /// an explicit choice (Settings ▸ General goes back to following the
    /// system).
    fn switch_appearance(
        &mut self,
        _: &SwitchAppearance,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pref = if theme::is_dark(cx) {
            ThemePref::Light
        } else {
            ThemePref::Dark
        };
        self.set_theme(pref, window, cx);
    }

    fn step_tab(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        let n = self.tabs.len() as isize;
        if n > 0 {
            let ix = (self.active as isize + delta).rem_euclid(n) as usize;
            self.activate(ix, window, cx);
        }
    }

    // ------------------------------------------------------------- render

    fn render_tabs(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let weak = cx.entity().downgrade();
        let items = tab_groups::bar_items(&self.tabs, &self.groups, self.active);
        // (id, name, colour) of every group, for the "Move to Group" menu.
        let group_list: Rc<Vec<(GroupId, String, usize)>> = Rc::new(
            self.groups
                .iter()
                .map(|g| (g.id, g.name.clone(), g.color))
                .collect(),
        );
        let mut children: Vec<gpui_kit::AnyElement> = items
            .iter()
            .map(|item| match *item {
                BarItem::Chip(gid) => self.render_group_chip(gid, &weak, cx),
                BarItem::Tab(ix) => self.render_tab(ix, &weak, &group_list, window, cx),
            })
            .collect();
        if self.welcome_tab {
            children.push(self.render_welcome_tab(window, cx));
        }
        let clones = self.render_clones(cx);
        let islands = crate::pane_style::islands(cx);
        h_flex()
            .h(TAB_BAR_H)
            .flex_none()
            .w_full()
            .items_center()
            .bg(theme::surface_chrome(cx))
            // Islands: the tabs float on the canvas like the cards below, so
            // no line under the bar.
            .when(!islands, |d| {
                d.border_b_1().border_color(theme::hairline(cx))
            })
            .when(crate::chrome::INLINE_TITLEBAR, |d| {
                d.child(crate::chrome::drag_region(
                    div()
                        .id("titlebar-lead")
                        .flex_none()
                        .h_full()
                        .w(crate::chrome::leading_inset()),
                ))
            })
            .child(
                h_flex()
                    .id("repo-tabs")
                    .h_full()
                    .min_w_0()
                    .overflow_x_scroll()
                    .when(islands, |d| {
                        // Each tab a rounded tab card, a gap from the window
                        // edge and from each other, standing on the bar's
                        // bottom so the toolbar card's own gap sits under it.
                        d.items_end()
                            .gap(crate::pane_style::GAP / 2.)
                            .when(!crate::chrome::INLINE_TITLEBAR, |d| {
                                d.pl(crate::pane_style::GAP)
                            })
                    })
                    .children(children),
            )
            .child(
                div().flex_none().px_1().child(
                    Button::new("add-tab")
                        .ghost()
                        .small()
                        .icon(
                            gpui_kit::component::Icon::new(crate::icons::IconName::Plus)
                                .text_color(cx.theme().muted_foreground),
                        )
                        .tooltip_with_action("New Tab", &NewTab, None)
                        .on_click(|_, window, cx| window.dispatch_action(Box::new(NewTab), cx)),
                ),
            )
            .child(crate::chrome::drag_region(
                div().id("titlebar-fill").flex_1().h_full(),
            ))
            .when_some(clones, |d, c| d.child(c))
    }

    /// A repository tab: repo icon, name, branch, close button (on hover or
    /// when active; a dot while files are unsaved). Tabs in a group carry
    /// the group's colour along their bottom edge.
    fn render_tab(
        &self,
        ix: usize,
        weak: &WeakEntity<Self>,
        group_list: &Rc<Vec<(GroupId, String, usize)>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let tab = &self.tabs[ix];
        let fade = {
            let active = ix == self.active && !self.welcome_active;
            let (bg, hover) = (cx.theme().background, cx.theme().list_hover);
            crate::motion::fade(
                ("repo-tab-bg", ix),
                active.then_some(bg),
                (!active).then_some(hover),
                window,
                cx,
            )
        };
        let rv = tab.view.read(cx);
        let label: SharedString = rv.title().into();
        let branch: Option<SharedString> = rv.model().refs.as_ref().map(|r| match &r.head {
            git_core::refs::HeadState::Branch(b) | git_core::refs::HeadState::Unborn(b) => {
                b.clone().into()
            }
            git_core::refs::HeadState::Detached(oid) => oid.short().to_string().into(),
        });
        let busy = !rv.running_ops().is_empty();
        let worktree = rv.model().repo.is_linked_worktree();
        let unsaved = rv.files_pane().read(cx).dirty_count();
        let attention = crate::agent_alerts::strongest(rv.agent_attention());
        let color = tab
            .group
            .and_then(|g| self.groups.get(g))
            .map(|g| theme::lane(g.color, cx));
        let active = ix == self.active && !self.welcome_active;
        let theme = cx.theme();
        let (fg, muted) = (theme.foreground, theme.muted_foreground);
        let group_name: SharedString = format!("repo-tab-{ix}").into();

        let close = {
            let weak = weak.clone();
            Button::new(("close-tab", ix))
                .ghost()
                .xsmall()
                .map(|b| {
                    if unsaved > 0 {
                        // Like editor tabs: a filled dot while files are unsaved.
                        b.label("●")
                    } else {
                        b.icon(
                            gpui_kit::component::Icon::new(crate::icons::IconName::Close)
                                .text_color(muted),
                        )
                    }
                })
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    weak.update(cx, |this, cx| this.close_tab(ix, window, cx))
                        .ok();
                })
        };
        let show_close = active || unsaved > 0;
        let mut tip = tab.path.display().to_string();
        if unsaved > 0 {
            tip = format!("{tip}\n{}", unsaved::unsaved_label(unsaved));
        }
        if let Some(kind) = attention {
            tip = format!("{tip}\n{}", attention_tip(kind));
        }
        let tip: SharedString = tip.into();
        let activate_weak = weak.clone();
        let drop_weak = weak.clone();
        let middle_weak = weak.clone();
        let menu_weak = weak.clone();
        let menu_group = tab.group;
        let menu_groups = group_list.clone();
        let islands = crate::pane_style::islands(cx);
        let square = crate::pixel::square(cx);
        let radius = crate::pane_style::RADIUS;
        fade.apply(
            h_flex()
                .id(("repo-tab", ix))
                .role(gpui_kit::Role::Tab)
                .aria_label(label.clone())
                .aria_selected(active),
        )
            .group(group_name.clone())
            .relative()
            .h_full()
            .flex_none()
            .max_w(px(280.))
            .pl_3()
            .pr_1()
            .gap_2()
            .items_center()
            .text_sm()
            .map(|d| {
                if islands {
                    // The active tab is a card like the panes (a border on
                    // the hairline); the others only show their hover fill.
                    // A transparent border keeps every tab the same size.
                    d.h(TAB_BAR_H - crate::pane_style::GAP)
                        .when(!square, |d| d.rounded(radius))
                        .border_1()
                        .border_color(if active {
                            theme::hairline(cx)
                        } else {
                            gpui_kit::transparent_black()
                        })
                } else {
                    d.border_r_1().border_color(theme::hairline(cx))
                }
            })
            .when(active, |d| d.text_color(fg))
            .when(!active, |d| d.text_color(muted))
            .child(if busy {
                gpui_kit::component::spinner::Spinner::new()
                    .xsmall()
                    .color(muted)
                    .into_any_element()
            } else {
                gpui_kit::component::Icon::new(crate::icons::IconName::FolderGit2)
                    .size(px(14.))
                    .text_color(if active { theme::accent(cx) } else { muted })
                    .into_any_element()
            })
            .child(
                // Shrinks (ellipsis) when the tab hits its max width, so the
                // close button stays inside the tab.
                div()
                    .min_w_0()
                    .max_w(px(160.))
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .when(active, |d| d.font_weight(gpui_kit::FontWeight::MEDIUM))
                    .child(label.clone()),
            )
            // An agent here needs you, or finished unseen.
            .when_some(attention, |d, kind| d.child(attention_badge(kind, cx)))
            // A linked worktree (not the main checkout): a labelled chip.
            .when(worktree, |d| d.child(worktree_chip(cx)))
            .when_some(branch, |d, b| {
                // Gives way before the repo name when the tab is full.
                d.child(
                    div()
                        .min_w_0()
                        .flex_shrink(100.)
                        .max_w(px(120.))
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .text_xs()
                        .text_color(muted)
                        .child(b),
                )
            })
            .child(
                div()
                    .flex_none()
                    .w(px(20.))
                    .when(!show_close, |d| {
                        d.opacity(0.)
                            .group_hover(group_name.clone(), |s| s.opacity(1.))
                    })
                    .child(close),
            )
            .when_some(color, |d, c| {
                // Inset past the rounded corners on an island tab, which
                // GPUI's rectangular clip wouldn't round.
                let inset = if islands && !square { radius } else { px(0.) };
                d.child(
                    div()
                        .absolute()
                        .left(inset)
                        .right(inset)
                        .bottom_0()
                        .h(px(2.))
                        .bg(c),
                )
            })
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .on_click(move |_, window, cx| {
                activate_weak
                    .update(cx, |this, cx| this.activate(ix, window, cx))
                    .ok();
            })
            .on_mouse_down(
                MouseButton::Middle,
                move |_: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    middle_weak
                        .update(cx, |this, cx| this.close_tab(ix, window, cx))
                        .ok();
                },
            )
            .on_drag(DraggedTab { ix, label }, |d, _, _, cx| {
                cx.new(|_| d.clone())
            })
            .drag_over::<DraggedTab>(|s, _, _, cx| s.bg(cx.theme().drop_target))
            .on_drop(move |d: &DraggedTab, _, cx| {
                drop_weak
                    .update(cx, |this, cx| this.move_tab(d.ix, ix, cx))
                    .ok();
            })
            .test_support()
            .context_menu(move |menu, window, cx| {
                tab_menu(ix, menu_group, &menu_groups, &menu_weak, menu, window, cx)
            })
            .into_any_element()
    }

    /// The "New Tab" tab: the Welcome page, after the repository tabs.
    fn render_welcome_tab(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let active = self.welcome_active;
        let fade = {
            let (bg, hover) = (cx.theme().background, cx.theme().list_hover);
            crate::motion::fade(
                "welcome-tab-bg",
                active.then_some(bg),
                (!active).then_some(hover),
                window,
                cx,
            )
        };
        let theme = cx.theme();
        let (fg, muted) = (theme.foreground, theme.muted_foreground);
        let islands = crate::pane_style::islands(cx);
        let square = crate::pixel::square(cx);
        let radius = crate::pane_style::RADIUS;
        let close = Button::new("close-welcome-tab")
            .ghost()
            .xsmall()
            .icon(gpui_kit::component::Icon::new(crate::icons::IconName::Close).text_color(muted))
            .on_click(cx.listener(|this, _, window, cx| {
                cx.stop_propagation();
                this.close_welcome(window, cx);
            }));
        fade.apply(h_flex().id("welcome-tab"))
            .relative()
            .h_full()
            .flex_none()
            .pl_3()
            .pr_1()
            .gap_2()
            .items_center()
            .text_sm()
            .map(|d| {
                if islands {
                    d.h(TAB_BAR_H - crate::pane_style::GAP)
                        .when(!square, |d| d.rounded(radius))
                        .border_1()
                        .border_color(if active {
                            theme::hairline(cx)
                        } else {
                            gpui_kit::transparent_black()
                        })
                } else {
                    d.border_r_1().border_color(theme::hairline(cx))
                }
            })
            .text_color(if active { fg } else { muted })
            .child(
                gpui_kit::component::Icon::new(crate::icons::IconName::Plus)
                    .size(px(14.))
                    .text_color(if active { theme::accent(cx) } else { muted }),
            )
            .child(
                div()
                    .whitespace_nowrap()
                    .when(active, |d| d.font_weight(gpui_kit::FontWeight::MEDIUM))
                    .child("New Tab"),
            )
            .child(div().flex_none().w(px(20.)).child(close))
            .on_click(cx.listener(|this, _, window, cx| this.show_welcome(window, cx)))
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(|this, _: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.close_welcome(window, cx);
                }),
            )
            .test_support()
            .into_any_element()
    }

    /// A group's chip: colour + name (+ tab count when collapsed). Click
    /// collapses / expands; dropping a tab on it adds the tab to the group.
    fn render_group_chip(
        &self,
        gid: GroupId,
        weak: &WeakEntity<Self>,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let Some(g) = self.groups.get(gid) else {
            return div().into_any_element();
        };
        let color = theme::lane(g.color, cx);
        let count = self.tabs.iter().filter(|t| t.group == Some(gid)).count();
        let collapsed = g.collapsed;
        let name: SharedString = g.name.clone().into();
        let muted = cx.theme().muted_foreground;
        let click_weak = weak.clone();
        let drop_weak = weak.clone();
        let menu_weak = weak.clone();
        let islands = crate::pane_style::islands(cx);
        h_flex()
            .id(("group-chip", gid as usize))
            .h_full()
            .flex_none()
            .px_1p5()
            .items_center()
            .map(|d| {
                if islands {
                    d.h(TAB_BAR_H - crate::pane_style::GAP)
                } else {
                    d.border_r_1().border_color(theme::hairline(cx))
                }
            })
            .child(
                h_flex()
                    .h(px(22.))
                    .pl_1()
                    .pr_2()
                    .gap_1()
                    .items_center()
                    .rounded(theme::CHIP_RADIUS)
                    .bg(color.opacity(0.16))
                    .border_1()
                    .border_color(color.opacity(0.5))
                    .text_xs()
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .text_color(cx.theme().foreground)
                    .child(
                        gpui_kit::component::Icon::new(if collapsed {
                            crate::icons::IconName::ChevronRight
                        } else {
                            crate::icons::IconName::ChevronDown
                        })
                        .size(px(12.))
                        .text_color(muted),
                    )
                    .child(div().size(px(8.)).rounded_full().bg(color))
                    .child(name)
                    .when(collapsed, |d| {
                        d.child(
                            div()
                                .text_color(muted)
                                .font_weight(gpui_kit::FontWeight::NORMAL)
                                .child(format!("{count}")),
                        )
                    }),
            )
            .on_click(move |_, window, cx| {
                click_weak
                    .update(cx, |this, cx| this.toggle_group(gid, window, cx))
                    .ok();
            })
            .drag_over::<DraggedTab>(|s, _, _, cx| s.bg(cx.theme().drop_target))
            .on_drop(move |d: &DraggedTab, _, cx| {
                drop_weak
                    .update(cx, |this, cx| {
                        this.regroup(cx, |tabs, groups| {
                            tab_groups::move_to_group(tabs, groups, d.ix, gid);
                        })
                    })
                    .ok();
            })
            .context_menu(move |menu, window, cx| {
                chip_menu(gid, collapsed, &menu_weak, menu, window, cx)
            })
            .into_any_element()
    }

    fn render_empty(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let recent: Vec<PathBuf> = self
            .state
            .recent_repos
            .iter()
            .filter(|p| p.exists())
            .cloned()
            .collect();
        let weak = cx.entity().downgrade();
        let art = crate::pixel::art_on(cx);
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_4()
            // Pixel style: a dithered Mt Fuji over the name.
            .when(art, |d| d.child(crate::pixel::art(180, 72, 2., 0, cx)))
            .child(
                div()
                    .text_xl()
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .child("Fuji"),
            )
            .when_some(self.render_clones(cx), |d, c| d.child(c))
            .when(self.opening > 0 || self.building_sample, |d| {
                d.child(div().text_sm().text_color(theme.muted_foreground).child(
                    if self.building_sample {
                        "Making a sample repository for the tour…"
                    } else {
                        "Opening…"
                    },
                ))
            })
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("open-repo")
                            .primary()
                            .label("Open Repository…")
                            .on_click(|_, window, cx| {
                                window.dispatch_action(Box::new(OpenRepository), cx)
                            }),
                    )
                    .child(
                        Button::new("open-folder")
                            .label("Open Folder…")
                            .tooltip("Open every repository in a folder as one tab group")
                            .on_click(|_, window, cx| {
                                window.dispatch_action(Box::new(OpenFolder), cx)
                            }),
                    )
                    .child(
                        Button::new("clone-repo")
                            .label("Clone Repository…")
                            .on_click(|_, window, cx| {
                                window.dispatch_action(Box::new(CloneRepository), cx)
                            }),
                    ),
            )
            .child(
                Button::new("take-tour")
                    .ghost()
                    .small()
                    .label("Take the Tour")
                    .tooltip(if self.tabs.is_empty() {
                        "A one-minute look at what Fuji can do, on a sample repository"
                    } else {
                        "A one-minute look at what Fuji can do"
                    })
                    .on_click(|_, window, cx| {
                        window.dispatch_action(Box::new(crate::tour::StartTour), cx)
                    }),
            )
            .when(!recent.is_empty(), |d| {
                d.child(
                    v_flex()
                        .w(px(420.))
                        .gap_1()
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child("Recent"),
                        )
                        .children(recent.into_iter().enumerate().map(|(i, path)| {
                            let name = path
                                .file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_default();
                            let weak = weak.clone();
                            let p = path.clone();
                            h_flex()
                                .id(("recent", i))
                                .role(gpui_kit::Role::Button)
                                .aria_label(name.clone())
                                .px_2()
                                .py_1()
                                .gap_2()
                                .rounded_md()
                                .text_sm()
                                .hover(|s| s.bg(theme.list_hover))
                                .child(div().child(name))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .text_ellipsis()
                                        .whitespace_nowrap()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child(path.display().to_string()),
                                )
                                .on_click(move |_, window, cx| {
                                    weak.update(cx, |this, cx| {
                                        this.open_paths(vec![p.clone()], Some(0), window, cx)
                                    })
                                    .ok();
                                })
                                .test_support()
                        })),
                )
            })
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Native web views (the preview) not drawn in this frame hide.
        crate::preview::begin_frame(window, cx);
        let title = match self.tabs.get(self.active).filter(|_| !self.welcome_active) {
            Some(tab) => {
                let model = tab.view.read(cx).model();
                window_title(
                    Some(&model.display_name()),
                    model.refs.as_ref().map(|r| &r.head),
                )
            }
            None => window_title(None, None),
        };
        if title != self.window_title {
            window.set_window_title(&title);
            self.window_title = title;
        }
        let body = match self.tabs.get(self.active) {
            Some(tab) => v_flex()
                .size_full()
                .child(
                    div()
                        .relative()
                        .flex_none()
                        .w_full()
                        .child(self.render_tabs(window, cx))
                        .child(crate::tour::anchor(crate::tour::Anchor::Tabs)),
                )
                .child(if self.welcome_active {
                    // Islands: a card a gap under the tabs, like a repo
                    // tab's toolbar and panes.
                    let empty = self.render_empty(cx).into_any_element();
                    crate::pane_style::frame(div().flex_1().min_h_0(), cx)
                        .child(crate::pane_style::pane(empty, cx))
                } else {
                    div().flex_1().min_h_0().child(tab.view.clone())
                })
                .into_any_element(),
            None => v_flex()
                .size_full()
                .when(crate::chrome::INLINE_TITLEBAR, |d| {
                    d.child(crate::chrome::drag_region(
                        div().id("titlebar-empty").flex_none().w_full().h(TAB_BAR_H),
                    ))
                })
                .child(div().flex_1().min_h_0().child(self.render_empty(cx)))
                .into_any_element(),
        };
        let body = match self.menu_bar.clone() {
            Some(menu_bar) => v_flex()
                .size_full()
                .child(
                    div()
                        .flex_none()
                        .border_b_1()
                        .border_color(theme::hairline(cx))
                        .child(menu_bar),
                )
                .child(div().flex_1().min_h_0().child(body))
                .into_any_element(),
            None => body,
        };
        div()
            .key_context("Workspace")
            .track_focus(&self.focus_handle)
            .relative()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .on_action(cx.listener(Self::open_repository))
            .on_action(cx.listener(Self::open_folder))
            .on_action(cx.listener(|_, _: &ZoomIn, _, cx| crate::zoom::change(1, cx)))
            .on_action(cx.listener(|_, _: &ZoomOut, _, cx| crate::zoom::change(-1, cx)))
            .on_action(cx.listener(|_, _: &ResetZoom, _, cx| crate::zoom::change(0, cx)))
            .on_action(cx.listener(Self::clone_repository))
            .on_action(cx.listener(Self::open_settings))
            .on_action(cx.listener(Self::install_command))
            .on_action(cx.listener(Self::check_for_updates))
            .on_action(cx.listener(Self::restart_to_update))
            .on_action(cx.listener(|this, _: &CloseTab, w, cx| {
                if this.welcome_active {
                    this.close_welcome(w, cx)
                } else {
                    this.close_tab(this.active, w, cx)
                }
            }))
            .on_action(cx.listener(|this, _: &NewTab, w, cx| this.show_welcome(w, cx)))
            .on_action(cx.listener(|this, _: &ClearRecent, _, cx| this.clear_recent(cx)))
            .on_action(cx.listener(|this, _: &OpenRecent1, w, cx| this.open_recent(0, w, cx)))
            .on_action(cx.listener(|this, _: &OpenRecent2, w, cx| this.open_recent(1, w, cx)))
            .on_action(cx.listener(|this, _: &OpenRecent3, w, cx| this.open_recent(2, w, cx)))
            .on_action(cx.listener(|this, _: &OpenRecent4, w, cx| this.open_recent(3, w, cx)))
            .on_action(cx.listener(|this, _: &OpenRecent5, w, cx| this.open_recent(4, w, cx)))
            .on_action(cx.listener(|this, _: &OpenRecent6, w, cx| this.open_recent(5, w, cx)))
            .on_action(cx.listener(|this, _: &OpenRecent7, w, cx| this.open_recent(6, w, cx)))
            .on_action(cx.listener(|this, _: &OpenRecent8, w, cx| this.open_recent(7, w, cx)))
            .on_action(cx.listener(|this, _: &OpenRecent9, w, cx| this.open_recent(8, w, cx)))
            .on_action(cx.listener(|this, _: &OpenRecent10, w, cx| this.open_recent(9, w, cx)))
            .on_action(cx.listener(Self::toggle_sidebar))
            .on_action(cx.listener(Self::toggle_details))
            .on_action(cx.listener(Self::toggle_appearance))
            .on_action(cx.listener(Self::switch_appearance))
            .on_action(cx.listener(|this, _: &NextTab, w, cx| this.step_tab(1, w, cx)))
            .on_action(cx.listener(|this, _: &PreviousTab, w, cx| this.step_tab(-1, w, cx)))
            .on_action(cx.listener(|this, _: &ActivateTab1, w, cx| this.activate_nth(0, w, cx)))
            .on_action(cx.listener(|this, _: &ActivateTab2, w, cx| this.activate_nth(1, w, cx)))
            .on_action(cx.listener(|this, _: &ActivateTab3, w, cx| this.activate_nth(2, w, cx)))
            .on_action(cx.listener(|this, _: &ActivateTab4, w, cx| this.activate_nth(3, w, cx)))
            .on_action(cx.listener(|this, _: &ActivateTab5, w, cx| this.activate_nth(4, w, cx)))
            .on_action(cx.listener(|this, _: &ActivateTab6, w, cx| this.activate_nth(5, w, cx)))
            .on_action(cx.listener(|this, _: &ActivateTab7, w, cx| this.activate_nth(6, w, cx)))
            .on_action(cx.listener(|this, _: &ActivateTab8, w, cx| this.activate_nth(7, w, cx)))
            .on_action(cx.listener(|this, _: &ActivateTab9, w, cx| this.activate_last(w, cx)))
            .on_action(
                cx.listener(|_, _: &CommandPalette, w, cx| crate::palette::open_global(w, cx)),
            )
            .on_action(
                cx.listener(|this, _: &crate::tour::StartTour, w, cx| this.start_tour(w, cx)),
            )
            .child(body)
            .children(theme::sun_glow(cx))
            .children(
                self.tour
                    .as_ref()
                    .map(|t| crate::tour::render(t, window, cx)),
            )
            .children(crate::theme_switch::overlay(cx))
    }
}

impl Workspace {
    fn activate_nth(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if ix < self.tabs.len() {
            self.activate(ix, window, cx);
        }
    }

    /// ⌘9 goes to the last tab, like browsers.
    fn activate_last(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.tabs.is_empty() {
            self.activate(self.tabs.len() - 1, window, cx);
        }
    }
}

/// Context menu of repository tab `ix` (in `group`).
fn tab_menu(
    ix: usize,
    group: Option<GroupId>,
    groups: &Rc<Vec<(GroupId, String, usize)>>,
    weak: &WeakEntity<Workspace>,
    menu: PopupMenu,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let w = weak.clone();
    let on = move |f: fn(&mut Workspace, usize, &mut Window, &mut Context<Workspace>)| {
        let w = w.clone();
        move |_: &gpui_kit::ClickEvent, window: &mut Window, cx: &mut App| {
            w.update(cx, |this, cx| f(this, ix, window, cx)).ok();
        }
    };
    let mut menu = menu
        .item(
            PopupMenuItem::new("Close Tab")
                .on_click(on(|this, ix, w, cx| this.close_tab(ix, w, cx))),
        )
        .item(
            PopupMenuItem::new("Close Other Tabs")
                .on_click(on(|this, ix, w, cx| this.close_others(ix, w, cx))),
        )
        .separator()
        .item(
            PopupMenuItem::new("New Group with Tab")
                .on_click(on(|this, ix, w, cx| this.new_group_with_tab(ix, w, cx))),
        );
    let targets: Vec<(GroupId, String, usize)> = groups
        .iter()
        .filter(|(id, _, _)| Some(*id) != group)
        .cloned()
        .collect();
    if !targets.is_empty() {
        let w = weak.clone();
        menu = menu.submenu("Move to Group", window, cx, move |mut sub, _, _| {
            for (gid, name, color) in &targets {
                let (w, gid) = (w.clone(), *gid);
                let name = format!(
                    "{name} ({})",
                    tab_groups::COLOR_NAMES[*color % theme::LANE_COUNT]
                );
                sub = sub.item(PopupMenuItem::new(name).on_click(move |_, _, cx| {
                    w.update(cx, |this, cx| {
                        this.regroup(cx, |tabs, groups| {
                            tab_groups::move_to_group(tabs, groups, ix, gid);
                        })
                    })
                    .ok();
                }));
            }
            sub
        });
    }
    if group.is_some() {
        let w = weak.clone();
        menu = menu.item(
            PopupMenuItem::new("Remove from Group").on_click(move |_, _, cx| {
                w.update(cx, |this, cx| {
                    this.regroup(cx, |tabs, groups| {
                        tab_groups::remove_from_group(tabs, groups, ix);
                    })
                })
                .ok();
            }),
        );
    }
    menu
}

/// Context menu of a group chip.
fn chip_menu(
    gid: GroupId,
    collapsed: bool,
    weak: &WeakEntity<Workspace>,
    menu: PopupMenu,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let w = weak.clone();
    let on = move |f: fn(&mut Workspace, GroupId, &mut Window, &mut Context<Workspace>)| {
        let w = w.clone();
        move |_: &gpui_kit::ClickEvent, window: &mut Window, cx: &mut App| {
            w.update(cx, |this, cx| f(this, gid, window, cx)).ok();
        }
    };
    let colors_weak = weak.clone();
    menu.item(
        PopupMenuItem::new("Rename Group…")
            .on_click(on(|this, g, w, cx| this.rename_group(g, w, cx))),
    )
    .submenu("Colour", window, cx, move |mut sub, _, _| {
        for (i, name) in tab_groups::COLOR_NAMES.iter().enumerate() {
            let w = colors_weak.clone();
            let name = *name;
            sub = sub.item(
                PopupMenuItem::element(move |_, cx| {
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(div().size(px(10.)).rounded_full().bg(theme::lane(i, cx)))
                        .child(name)
                })
                .on_click(move |_, _, cx| {
                    w.update(cx, |this, cx| {
                        this.regroup(cx, |_, groups| groups.set_color(gid, i))
                    })
                    .ok();
                }),
            );
        }
        sub
    })
    .item(
        PopupMenuItem::new(if collapsed {
            "Expand Group"
        } else {
            "Collapse Group"
        })
        .on_click(on(|this, g, w, cx| this.toggle_group(g, w, cx))),
    )
    .separator()
    .item(PopupMenuItem::new("Ungroup").on_click(on(|this, g, _, cx| {
        this.regroup(cx, |tabs, groups| tab_groups::ungroup(tabs, groups, g))
    })))
    .item(
        PopupMenuItem::new("Close Group").on_click(on(|this, g, w, cx| this.close_group(g, w, cx))),
    )
}

/// The tooltip line for a repository tab whose agent needs the user.
fn attention_tip(kind: crate::agent_alerts::AlertKind) -> &'static str {
    match kind {
        crate::agent_alerts::AlertKind::NeedsYou => "An agent here needs you",
        crate::agent_alerts::AlertKind::Finished => "An agent here finished",
    }
}

/// "?" (needs you) or "✓" (done) on a repository tab: a glyph, not colour
/// alone.
fn attention_badge(kind: crate::agent_alerts::AlertKind, cx: &App) -> gpui_kit::AnyElement {
    let color = match kind {
        crate::agent_alerts::AlertKind::NeedsYou => theme::modified(cx),
        crate::agent_alerts::AlertKind::Finished => theme::accent(cx),
    };
    div()
        .flex_none()
        .px_1()
        .rounded(px(3.))
        .border_1()
        .border_color(color.opacity(0.6))
        .text_xs()
        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
        .text_color(color)
        .child(kind.glyph())
        .into_any_element()
}

/// Applies a theme preference to the app.
/// The `worktree` chip on a tab whose repository is a linked worktree.
fn worktree_chip(cx: &App) -> impl IntoElement {
    let color = theme::accent(cx);
    h_flex()
        .flex_none()
        .gap_0p5()
        .px_1()
        .items_center()
        .rounded(theme::CHIP_RADIUS)
        .bg(color.opacity(0.12))
        .text_xs()
        .text_color(color)
        .child(
            gpui_kit::component::Icon::new(crate::icons::IconName::GitFork)
                .size(px(11.))
                .text_color(color),
        )
        .child("worktree")
}

pub fn apply_theme(pref: ThemePref, window: &mut Window, cx: &mut App) {
    match pref {
        ThemePref::System => Theme::sync_system_appearance(Some(window), cx),
        ThemePref::Light => Theme::change(ThemeMode::Light, Some(window), cx),
        ThemePref::Dark => Theme::change(ThemeMode::Dark, Some(window), cx),
    }
    // A theme change may reset the font sizes: keep the zoom level.
    apply_general_prefs(cx);
}

/// Settings that live outside a view: fonts, square corners (Pixel style),
/// zoom, the date style and the menu bar icon.
pub fn apply_general_prefs(cx: &mut App) {
    let general = crate::state::ui_prefs(cx).general;
    crate::commit_details::set_absolute_dates(
        general.dates == crate::state::DateStylePref::Absolute,
    );
    crate::fonts::apply(cx);
    crate::pixel::apply(cx);
    crate::zoom::apply(cx);
    crate::menubar::set_visible(general.menu_bar_icon, cx);
}

fn same_path(a: &Path, b: &Path) -> bool {
    a == b || matches!((a.canonicalize(), b.canonicalize()), (Ok(x), Ok(y)) if x == y)
}

// ---------------------------------------------------------------------------
// Open repositories across windows (the menu bar popover)

/// A repository tab of any window, as the menu bar popover lists it.
#[derive(Clone)]
pub struct OpenRepo {
    pub window: AnyWindowHandle,
    pub workspace: WeakEntity<Workspace>,
    pub view: Entity<RepoView>,
    pub path: PathBuf,
    /// Its tab group: name and lane colour index.
    pub group: Option<(String, usize)>,
    /// The selected tab of the primary window (or of the first window
    /// when there is no primary one).
    pub front: bool,
}

/// Brings the tab of `path` forward, opening it in the primary window when
/// no window has it, then runs `then` on its view (a widget's link).
pub fn show_repo_at(
    path: PathBuf,
    then: impl FnOnce(&mut RepoView, &mut Window, &mut Context<RepoView>) + 'static,
    cx: &mut App,
) {
    let find = |cx: &App| {
        open_repos(cx)
            .into_iter()
            .find(|r| same_path(&r.path, &path))
    };
    if find(cx).is_none() && !open_in_primary(vec![path.clone()], cx) {
        return;
    }
    let Some(r) = find(cx) else { return };
    let _ = r.window.update(cx, |_, window, cx| {
        if let Some(ws) = r.workspace.upgrade() {
            ws.update(cx, |ws, cx| {
                if let Some(ix) = ws.tabs.iter().position(|t| t.view == r.view) {
                    ws.activate(ix, window, cx);
                }
            });
        }
        r.view.update(cx, |rv, cx| then(rv, window, cx));
        window.activate_window();
    });
    cx.activate(true);
}

/// Every open repository tab: the primary window's first, in tab order.
pub fn open_repos(cx: &App) -> Vec<OpenRepo> {
    let primary = cx
        .try_global::<PrimaryWorkspace>()
        .and_then(|p| p.workspace.upgrade().map(|ws| ws.entity_id()));
    let mut list: Vec<(AnyWindowHandle, Entity<Workspace>)> = cx
        .try_global::<OpenWorkspaces>()
        .map(|o| {
            o.list
                .iter()
                .filter_map(|(w, ws)| Some((*w, ws.upgrade()?)))
                .collect()
        })
        .unwrap_or_default();
    list.sort_by_key(|(_, ws)| Some(ws.entity_id()) != primary);
    let mut out = Vec::new();
    for (n, (window, ws)) in list.into_iter().enumerate() {
        let w = ws.read(cx);
        for (ix, tab) in w.tabs.iter().enumerate() {
            out.push(OpenRepo {
                window,
                workspace: ws.downgrade(),
                view: tab.view.clone(),
                path: tab.path.clone(),
                group: tab
                    .group
                    .and_then(|g| w.groups.get(g))
                    .map(|g| (g.name.clone(), g.color)),
                front: n == 0 && ix == w.active,
            });
        }
    }
    out
}

/// Selects `repo`'s tab in its window and brings fuji to the front.
pub fn show_repo(repo: &OpenRepo, cx: &mut App) {
    let ws = repo.workspace.clone();
    let path = repo.path.clone();
    repo.window
        .update(cx, |_, window, cx| {
            ws.update(cx, |ws, cx| {
                if let Some(ix) = ws.tabs.iter().position(|t| t.path == path) {
                    ws.activate(ix, window, cx);
                }
            })
            .ok();
            window.activate_window();
        })
        .ok();
    cx.activate(true);
}

/// Shows an agent of `repo`: its tab in its window, then the agent's
/// terminal tab or chat, and brings fuji to the front.
pub fn show_agent_in(repo: &OpenRepo, target: crate::agent_alerts::AgentTarget, cx: &mut App) {
    let ws = repo.workspace.clone();
    let view = repo.view.clone();
    let path = repo.path.clone();
    repo.window
        .update(cx, |_, window, cx| {
            ws.update(cx, |ws, cx| {
                if let Some(ix) = ws.tabs.iter().position(|t| t.path == path) {
                    ws.activate(ix, window, cx);
                }
            })
            .ok();
            view.update(cx, |rv, cx| rv.show_agent(target, window, cx));
            window.activate_window();
        })
        .ok();
    cx.activate(true);
}

/// A notification about an agent of `repo` (toast, and a system
/// notification when fuji is in the background); clicking it shows the
/// agent. A later one with the same `key` replaces it.
pub fn notify_agent(
    repo: &OpenRepo,
    target: crate::agent_alerts::AgentTarget,
    title: &str,
    body: &str,
    key: &str,
    cx: &mut App,
) {
    let ws = repo.workspace.clone();
    let view = repo.view.downgrade();
    let path = repo.path.clone();
    repo.window
        .update(cx, |_, window, cx| {
            // Runs inside this window (its toast, or its system
            // notification): no second window update.
            let on_click: crate::notify::OnClick = Rc::new(move |window, cx| {
                ws.update(cx, |ws, cx| {
                    if let Some(ix) = ws.tabs.iter().position(|t| t.path == path) {
                        ws.activate(ix, window, cx);
                    }
                })
                .ok();
                if let Some(view) = view.upgrade() {
                    view.update(cx, |rv, cx| rv.show_agent(target, window, cx));
                }
            });
            crate::notify::notify_with(title, body, Some(key), Some(on_click), window, cx);
        })
        .ok();
}

#[cfg(test)]
mod tests {
    use super::*;
    use git_core::Oid;
    use git_core::refs::HeadState;

    #[test]
    fn window_titles() {
        assert_eq!(window_title(None, None), "Fuji");
        assert_eq!(window_title(Some("fuji"), None), "fuji");
        assert_eq!(
            window_title(Some("fuji"), Some(&HeadState::Branch("main".into()))),
            "fuji — main"
        );
        assert_eq!(
            window_title(Some("fuji"), Some(&HeadState::Unborn("trunk".into()))),
            "fuji — trunk"
        );
        assert_eq!(
            window_title(
                Some("fuji"),
                Some(&HeadState::Detached(Oid("abcdef0123".into())))
            ),
            "fuji — detached at abcdef0"
        );
    }
}

/// One install at a time (a second click while the password prompt is up
/// does nothing).
static INSTALLING_CLI: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Writes the `fuji` and `yama` launchers (asking once for an
/// administrator password on macOS when /usr/local/bin isn't writable) and
/// reports the outcome as a notification in `window`.
pub(crate) fn install_cli(window: &mut Window, cx: &mut App) {
    use std::sync::atomic::Ordering;
    const TITLE: &str = "Install Command Line Tools";
    let fail = |text: String, window: &mut Window, cx: &mut App| {
        window.push_notification(Notification::error(text).title(TITLE), cx);
    };
    let Some(dir) = crate::cli::launcher_dir() else {
        let why = if cfg!(windows) {
            "On Windows, Fuji's installer adds `fuji` and `yama` to your PATH \
             (the “Add fuji to PATH” option). Run the installer again to add them."
        } else {
            "Couldn't find your home folder."
        };
        return fail(why.to_string(), window, cx);
    };
    let exe = match std::env::current_exe() {
        Ok(e) => git_core::cli::canonicalize(&e).unwrap_or(e),
        Err(e) => return fail(format!("Couldn't find Fuji's own program: {e}"), window, cx),
    };
    // Inside an AppImage the program runs from a temporary mount, so the
    // launchers point at the AppImage file itself.
    let appimage = std::env::var_os("APPIMAGE")
        .map(PathBuf::from)
        .filter(|p| p.is_file());
    if appimage.is_none() {
        if let Err(why) = crate::cli::check_install_location(&exe) {
            return fail(why, window, cx);
        }
    }
    if INSTALLING_CLI.swap(true, Ordering::SeqCst) {
        return;
    }
    let launchers = crate::cli::launchers(&exe, appimage.as_deref(), &dir);
    window
        .spawn(cx, async move |cx| {
            let (installed, errors) = cx
                .background_spawn(async move { crate::cli::install_all(&launchers) })
                .await;
            INSTALLING_CLI.store(false, Ordering::SeqCst);
            cx.update(|window, cx| {
                let mut text = String::new();
                if !installed.is_empty() {
                    let names: Vec<String> =
                        installed.iter().map(|p| p.display().to_string()).collect();
                    let names = match names.as_slice() {
                        [rest @ .., last] if !rest.is_empty() => {
                            vec![rest.join(", "), last.clone()]
                        }
                        _ => names,
                    };
                    text.push_str(&format!(
                        "Installed {}. Open a new terminal and run ",
                        names.join(" and ")
                    ));
                    let has_tui = installed
                        .iter()
                        .any(|p| p.ends_with(crate::cli::TUI_COMMAND));
                    text.push_str(if has_tui {
                        "`fuji .` (app) or `yama` (terminal) in a repository."
                    } else {
                        "`fuji .` in a repository."
                    });
                    if !crate::cli::on_path(&dir) {
                        text.push_str(&format!(
                            " {} isn't on your PATH yet: add it in your shell profile.",
                            dir.display()
                        ));
                    }
                }
                for e in &errors {
                    if !text.is_empty() {
                        text.push(' ');
                    }
                    text.push_str(e);
                }
                let n = if errors.is_empty() {
                    Notification::success(text)
                } else {
                    Notification::error(text)
                };
                window.push_notification(n.title(TITLE), cx);
            })
            .ok();
        })
        .detach();
}
