//! CONTRACT: `ContainersPane` is created once per repository tab by
//! `RepoView::new` and rendered by `RepoView` when the centre mode is
//! Containers (View ▸ Containers, ⌘⌥5). Palette entries are in
//! [`commands`]; `RepoView`'s render calls [`bind_actions`].
//!
//! The pane lists the containers, images and volumes that belong to this
//! worktree, this repository (all its worktrees), this tab's group, or all
//! of them, with start / stop / restart / pause, logs and a shell in Fuji's
//! terminal, links to published ports, and remove (always confirmed).
//!
//! The runtime is whatever Docker-compatible CLI is installed (see
//! `engine`); which worktree owns what is worked out on each refresh and
//! remembered in `containers.json` (see `store`), so a container keeps its
//! repository across launches, and a removed Compose service can be brought
//! back. A worktree can have its stopped containers started when its tab
//! opens.
//!
//! The workspace publishes its tabs and their groups with
//! [`publish_tabs`] so the Group scope knows its members.

pub mod engine;
pub mod store;
mod view;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui_kit::component::WindowExt as _;
use gpui_kit::component::notification::Notification;
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Context, Div, Entity, EntityId, FocusHandle, Focusable,
    Global, InteractiveElement as _, SharedString, Subscription, Task, Window,
};

use crate::actions::CommandEntry;
use crate::repo_view::{CenterMode, RepoEvent, RepoView};
use engine::{Op, Owners, Root, Runtime, Snapshot};
use store::{Scope, Store};

gpui_kit::actions!(
    containers,
    [RefreshContainers, StartAllContainers, StopAllContainers]
);

/// Palette entries owned by this module.
pub fn commands() -> Vec<CommandEntry> {
    vec![
        CommandEntry {
            category: "Containers",
            name: "Containers: Refresh",
            action: || Box::new(RefreshContainers),
        },
        CommandEntry {
            category: "Containers",
            name: "Containers: Start All in View",
            action: || Box::new(StartAllContainers),
        },
        CommandEntry {
            category: "Containers",
            name: "Containers: Stop All in View",
            action: || Box::new(StopAllContainers),
        },
    ]
}

/// Registers this module's actions on the `RepoView` element.
pub fn bind_actions(el: Div, pane: &Entity<ContainersPane>) -> Div {
    fn on<A: gpui_kit::Action>(
        el: Div,
        pane: &Entity<ContainersPane>,
        f: fn(&mut ContainersPane, &mut Context<ContainersPane>),
    ) -> Div {
        let pane = pane.clone();
        el.on_action(move |_: &A, _, cx| {
            pane.update(cx, |p, cx| {
                p.show(cx);
                f(p, cx)
            })
        })
    }
    let el = on::<RefreshContainers>(el, pane, |p, cx| p.reload_roots(cx));
    let el = on::<StartAllContainers>(el, pane, |p, cx| p.start_all(cx));
    on::<StopAllContainers>(el, pane, |p, cx| p.stop_all(cx))
}

// ------------------------------------------------------------ open tabs

/// Every window's tabs and their group names, published by the workspace.
#[derive(Default)]
pub struct OpenTabs {
    by_window: HashMap<EntityId, Vec<(PathBuf, Option<String>)>>,
}

impl Global for OpenTabs {}

/// Called by the workspace whenever its tabs or groups change.
pub fn publish_tabs(window: EntityId, tabs: Vec<(PathBuf, Option<String>)>, cx: &mut App) {
    let g = cx.default_global::<OpenTabs>();
    if tabs.is_empty() {
        g.by_window.remove(&window);
    } else {
        g.by_window.insert(window, tabs);
    }
}

/// The group of the tab at `workdir`: its name and member paths.
fn group_of(workdir: &Path, cx: &App) -> Option<(String, Vec<PathBuf>)> {
    let tabs = cx.try_global::<OpenTabs>()?;
    let key = engine::norm(&workdir.to_string_lossy());
    for list in tabs.by_window.values() {
        let Some(group) = list
            .iter()
            .find(|(p, _)| engine::norm(&p.to_string_lossy()) == key)
            .and_then(|(_, g)| g.clone())
        else {
            continue;
        };
        let members = list
            .iter()
            .filter(|(_, g)| g.as_deref() == Some(group.as_str()))
            .map(|(p, _)| p.clone())
            .collect();
        return Some((group, members));
    }
    None
}

/// Every open tab of every window.
fn all_tabs(cx: &App) -> Vec<PathBuf> {
    cx.try_global::<OpenTabs>()
        .map(|t| {
            t.by_window
                .values()
                .flatten()
                .map(|(p, _)| p.clone())
                .collect()
        })
        .unwrap_or_default()
}

// ------------------------------------------------------------------ pane

/// While shown: how often containers are read again.
const POLL: Duration = Duration::from_secs(3);
/// Worktrees (and groups) are listed again every this many polls.
const ROOTS_EVERY: u64 = 10;

pub(crate) enum RuntimeState {
    /// Not looked for yet.
    Unknown,
    /// No docker or podman CLI on this computer.
    Missing,
    Found(Runtime),
}

/// A remembered container the runtime no longer has.
#[derive(Debug, Clone)]
pub(crate) struct MissingRow {
    pub root: usize,
    pub seen: store::SeenContainer,
}

pub struct ContainersPane {
    repo_view: Entity<RepoView>,
    window: AnyWindowHandle,
    focus_handle: FocusHandle,
    store_path: Option<PathBuf>,
    pub(crate) store: Store,
    pub(crate) runtime: RuntimeState,
    pub(crate) snapshot: Option<Snapshot>,
    /// The runtime is installed but didn't answer (daemon not running…).
    pub(crate) error: Option<String>,
    pub(crate) scope: Scope,
    /// Worktrees containers are attributed to: the scope's first
    /// (`in_scope` of them, this tab first), then the other worktrees of
    /// those repositories, so a nested agent worktree keeps its own
    /// containers even when only the main checkout is shown.
    pub(crate) roots: Vec<Root>,
    pub(crate) in_scope: usize,
    /// Shown names of `roots`.
    pub(crate) root_labels: Vec<String>,
    /// The group of this tab when it has one.
    pub(crate) group: Option<String>,
    pub(crate) owners: Owners,
    pub(crate) missing: Vec<MissingRow>,
    /// Containers (ids or names) with an operation in flight.
    pub(crate) busy: HashSet<String>,
    pub(crate) show_images: bool,
    pub(crate) show_volumes: bool,
    loading: bool,
    queued: bool,
    roots_requested: bool,
    visible: bool,
    tick: u64,
    _subs: Vec<Subscription>,
    _poll: Task<()>,
    _task: Option<Task<()>>,
}

impl ContainersPane {
    /// `workdir`: the tab's worktree (the `RepoView` is still being built,
    /// so it can't be read yet).
    pub fn new(
        repo_view: Entity<RepoView>,
        workdir: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let store_path = store::default_path();
        let store = store_path.as_deref().map(Store::load).unwrap_or_default();
        let prefs = store.prefs(&workdir);
        let subs = vec![cx.subscribe(&repo_view, |this, rv, ev: &RepoEvent, cx| {
            let visible = rv.read(cx).center_mode() == CenterMode::Containers;
            let became = visible && !this.visible;
            this.visible = visible;
            if matches!(ev, RepoEvent::LayoutChanged) && became {
                this.reload_roots(cx);
            }
        })];
        let poll = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(POLL).await;
                if this.update(cx, |this, cx| this.on_tick(cx)).is_err() {
                    break;
                }
            }
        });
        let mut this = Self {
            repo_view,
            window: window.window_handle(),
            focus_handle: cx.focus_handle(),
            store_path,
            store,
            runtime: RuntimeState::Unknown,
            snapshot: None,
            error: None,
            scope: prefs.scope,
            roots: Vec::new(),
            in_scope: 0,
            root_labels: Vec::new(),
            group: None,
            owners: Owners::default(),
            missing: Vec::new(),
            busy: HashSet::new(),
            show_images: true,
            show_volumes: true,
            loading: false,
            queued: false,
            roots_requested: false,
            visible: false,
            tick: 0,
            _subs: subs,
            _poll: poll,
            _task: None,
        };
        if prefs.auto_start {
            this.auto_start(workdir, cx);
        }
        this
    }

    // ------------------------------------------------------------ helpers

    pub(crate) fn workdir(&self, cx: &App) -> PathBuf {
        self.repo_view.read(cx).repo().workdir.clone()
    }

    pub(crate) fn loading_roots_started(&self) -> bool {
        self.roots_requested
    }

    fn show(&mut self, cx: &mut Context<Self>) {
        self.repo_view
            .update(cx, |rv, cx| rv.set_center_mode(CenterMode::Containers, cx));
        if !self.visible {
            self.visible = true;
            self.reload_roots(cx);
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

    /// Changes the store now (for the UI) and in `containers.json` (in the
    /// background, re-read under its lock so other panes' records stay).
    fn edit_store(&mut self, cx: &mut Context<Self>, f: impl Fn(&mut Store) + Send + 'static) {
        f(&mut self.store);
        if let Some(path) = self.store_path.clone() {
            cx.background_spawn(async move {
                Store::update(&path, |s| f(s));
            })
            .detach();
        }
        self.recompute(cx);
        cx.notify();
    }

    // ------------------------------------------------------------ loading

    fn on_tick(&mut self, cx: &mut Context<Self>) {
        self.visible = self.repo_view.read(cx).center_mode() == CenterMode::Containers;
        if !self.visible {
            return;
        }
        self.tick += 1;
        if self.tick.is_multiple_of(ROOTS_EVERY) {
            self.reload_roots(cx);
        } else {
            self.reload(cx);
        }
    }

    /// Works out the worktrees of the current scope, then reloads.
    pub(crate) fn reload_roots(&mut self, cx: &mut Context<Self>) {
        self.roots_requested = true;
        let workdir = self.workdir(cx);
        let group = group_of(&workdir, cx);
        self.group = group.as_ref().map(|(n, _)| n.clone());
        let scope = self.scope;
        let tabs = all_tabs(cx);
        let members = group.map(|(_, m)| m).unwrap_or_default();
        let task = cx.background_spawn(async move {
            let mut paths: Vec<PathBuf> = match scope {
                Scope::Worktree => vec![workdir.clone()],
                Scope::Repository => worktrees_of(&workdir),
                Scope::Group if members.is_empty() => vec![workdir.clone()],
                Scope::Group => members,
                Scope::All => {
                    let mut all = worktrees_of(&workdir);
                    for t in tabs {
                        all.extend(worktrees_of(&t));
                    }
                    all
                }
            };
            // This tab first, then in order, without duplicates.
            paths.insert(0, workdir.clone());
            let paths = dedup_paths(paths);
            let in_scope = paths.len();
            let mut extra = Vec::new();
            for p in &paths {
                extra.extend(worktrees_of(p));
            }
            let all = dedup_paths(paths.into_iter().chain(extra).collect());
            (all, in_scope)
        });
        cx.spawn(async move |this, cx| {
            let (paths, in_scope) = task.await;
            this.update(cx, |this, cx| {
                this.in_scope = in_scope;
                this.root_labels = labels(&paths);
                this.roots = paths.into_iter().map(Root::new).collect();
                this.reload(cx);
            })
            .ok();
        })
        .detach();
    }

    /// Reads the runtime again.
    pub(crate) fn reload(&mut self, cx: &mut Context<Self>) {
        if self.loading {
            self.queued = true;
            return;
        }
        self.loading = true;
        let known = match &self.runtime {
            RuntimeState::Found(rt) => Some(rt.clone()),
            _ => None,
        };
        let preferred = self.store.runtime.clone();
        let path = self.store_path.clone();
        self._task = Some(cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    let store = path.as_deref().map(Store::load).unwrap_or_default();
                    let rt = match known {
                        Some(rt) => Some(rt),
                        None => engine::detect(
                            Some(&preferred)
                                .filter(|p| !p.is_empty())
                                .map(|p| p.as_str()),
                        ),
                    };
                    let snap = rt.as_ref().map(engine::snapshot);
                    (rt, snap, store)
                })
                .await;
            this.update(cx, |this, cx| {
                this.loading = false;
                let (rt, snap, store) = result;
                this.store = store;
                match (rt, snap) {
                    (None, _) => {
                        this.runtime = RuntimeState::Missing;
                        this.snapshot = None;
                        this.error = None;
                    }
                    (Some(rt), Some(Ok(snap))) => {
                        this.runtime = RuntimeState::Found(rt);
                        this.snapshot = Some(snap);
                        this.error = None;
                        this.recompute(cx);
                        this.remember(cx);
                    }
                    (Some(rt), Some(Err(e))) => {
                        this.runtime = RuntimeState::Found(rt);
                        this.error = Some(e);
                    }
                    (Some(rt), None) => this.runtime = RuntimeState::Found(rt),
                }
                cx.notify();
                if std::mem::take(&mut this.queued) {
                    this.reload(cx);
                }
            })
            .ok();
        }));
    }

    /// Owners and missing rows from the snapshot, roots and store.
    fn recompute(&mut self, cx: &mut Context<Self>) {
        let Some(snap) = &self.snapshot else {
            return;
        };
        let store = &self.store;
        self.owners = engine::owners(
            snap,
            &self.roots,
            store,
            &|id| store.image_owner(id),
            &|name| store.volume_owner(name),
        );
        self.missing = store
            .missing(snap, &self.roots)
            .filter(|(root, _)| *root < self.in_scope)
            .map(|(root, seen)| MissingRow {
                root,
                seen: seen.clone(),
            })
            .collect();
        self.missing.sort_by(|a, b| a.seen.name.cmp(&b.seen.name));
        cx.notify();
    }

    /// Saves what this refresh attributed.
    fn remember(&mut self, cx: &mut Context<Self>) {
        let (Some(path), Some(snap)) = (self.store_path.clone(), self.snapshot.clone()) else {
            return;
        };
        if self.owners.containers.is_empty()
            && self.owners.images.is_empty()
            && self.owners.volumes.is_empty()
        {
            return;
        }
        let owners = self.owners.clone();
        let roots = self.roots.clone();
        cx.background_spawn(async move {
            Store::update(&path, |s| s.record(&snap, &owners, &roots, now()));
        })
        .detach();
    }

    // ------------------------------------------------------------ actions

    pub(crate) fn set_scope(&mut self, scope: Scope, cx: &mut Context<Self>) {
        if self.scope == scope {
            return;
        }
        self.scope = scope;
        let workdir = self.workdir(cx);
        self.edit_store(cx, move |s| s.set_prefs(&workdir, |p| p.scope = scope));
        self.reload_roots(cx);
    }

    pub(crate) fn auto_start_on(&self, cx: &App) -> bool {
        self.store.prefs(&self.workdir(cx)).auto_start
    }

    pub(crate) fn set_auto_start(&mut self, on: bool, cx: &mut Context<Self>) {
        let workdir = self.workdir(cx);
        self.edit_store(cx, move |s| s.set_prefs(&workdir, |p| p.auto_start = on));
    }

    /// Runs `op` on the runtime, marks `keys` busy meanwhile, then reloads.
    pub(crate) fn run(&mut self, op: Op, keys: Vec<String>, cx: &mut Context<Self>) {
        let RuntimeState::Found(rt) = &self.runtime else {
            return;
        };
        let rt = rt.clone();
        for k in &keys {
            self.busy.insert(k.clone());
        }
        cx.notify();
        let label = op.label();
        cx.spawn(async move |this, cx| {
            let result = cx.background_spawn(async move { op.run(&rt) }).await;
            this.update(cx, |this, cx| {
                for k in &keys {
                    this.busy.remove(k);
                }
                if let Err(e) = result {
                    this.notify_error(&format!("{label} failed"), e, cx);
                }
                this.reload(cx);
            })
            .ok();
        })
        .detach();
    }

    /// Containers in view (owned by a root), with their root.
    pub(crate) fn owned(&self) -> Vec<(&engine::Container, usize, &engine::Why)> {
        let Some(snap) = &self.snapshot else {
            return Vec::new();
        };
        snap.containers
            .iter()
            .filter_map(|c| {
                self.owners
                    .containers
                    .get(&c.id)
                    .filter(|(i, _)| *i < self.in_scope)
                    .map(|(i, why)| (c, *i, why))
            })
            .collect()
    }

    pub(crate) fn start_all(&mut self, cx: &mut Context<Self>) {
        let ids: Vec<(String, String)> = self
            .owned()
            .into_iter()
            .filter(|(c, _, _)| !c.state.is_up())
            .map(|(c, _, _)| (c.name.clone(), c.id.clone()))
            .collect();
        if !ids.is_empty() {
            let (names, keys) = ids.into_iter().unzip();
            self.run(Op::Start(names), keys, cx);
        }
    }

    pub(crate) fn stop_all(&mut self, cx: &mut Context<Self>) {
        let ids: Vec<(String, String)> = self
            .owned()
            .into_iter()
            .filter(|(c, _, _)| c.state.is_up())
            .map(|(c, _, _)| (c.name.clone(), c.id.clone()))
            .collect();
        if !ids.is_empty() {
            let (names, keys) = ids.into_iter().unzip();
            self.run(Op::Stop(names), keys, cx);
        }
    }

    /// Links container `name` to this tab's worktree.
    pub(crate) fn link_here(&mut self, name: String, cx: &mut Context<Self>) {
        let workdir = self.workdir(cx);
        self.edit_store(cx, move |s| s.link(&name, &workdir));
    }

    pub(crate) fn unlink(&mut self, name: String, cx: &mut Context<Self>) {
        self.edit_store(cx, move |s| s.unlink(&name));
    }

    pub(crate) fn forget(&mut self, name: String, cx: &mut Context<Self>) {
        self.edit_store(cx, move |s| s.forget(&name));
    }

    /// Asks, then removes.
    pub(crate) fn confirm_remove(
        &mut self,
        op: Op,
        key: String,
        message: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let me = cx.entity().downgrade();
        let title = match &op {
            Op::RemoveImage(_) => "Remove Image?".to_string(),
            Op::RemoveVolume(v) => format!("Remove Volume {v}?"),
            _ => format!("{}?", op.label()),
        };
        crate::dialogs::confirm(window, cx, title, message, "Remove", true, move |_, cx| {
            let op = op.clone();
            let key = key.clone();
            me.update(cx, |this, cx| {
                match &op {
                    Op::RemoveContainers(_) => {}
                    Op::RemoveImage(id) => {
                        let id = id.clone();
                        this.edit_store(cx, move |s| s.forget_image(&id));
                    }
                    Op::RemoveVolume(v) => {
                        let v = v.clone();
                        this.edit_store(cx, move |s| s.forget_volume(&v));
                    }
                    _ => {}
                }
                this.run(op, vec![key], cx)
            })
            .ok();
        });
    }

    /// Opens Fuji's terminal running `args` with the runtime CLI.
    pub(crate) fn in_terminal(
        &self,
        root: Option<usize>,
        args: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let RuntimeState::Found(rt) = &self.runtime else {
            return;
        };
        let cwd = root
            .and_then(|i| self.roots.get(i))
            .map(|r| r.path.clone())
            .filter(|p| p.is_dir())
            .unwrap_or_else(|| self.workdir(cx));
        let command = format!("{} {args}", rt.shell_program());
        crate::terminal::open_terminal(&self.repo_view, cwd, Some(command), window, cx);
    }

    // ---------------------------------------------------------- auto-start

    /// Starts this worktree's stopped containers (and brings back removed
    /// Compose projects) when its tab opens, if asked to.
    fn auto_start(&mut self, workdir: PathBuf, cx: &mut Context<Self>) {
        let Some(path) = self.store_path.clone() else {
            return;
        };
        let name = workdir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let task = cx.background_spawn(async move {
            let store = Store::load(&path);
            let rt = engine::detect(Some(store.runtime.as_str()).filter(|p| !p.is_empty()))
                .ok_or_else(|| "No docker or podman command was found.".to_string())?;
            let snap = engine::snapshot(&rt)?;
            // Every worktree, so a nested agent worktree keeps its own.
            let mut paths = worktrees_of(&workdir);
            paths.insert(0, workdir);
            let roots: Vec<Root> = dedup_paths(paths).into_iter().map(Root::new).collect();
            let owners = engine::owners(&snap, &roots, &store, &|id| store.image_owner(id), &|n| {
                store.volume_owner(n)
            });
            let stopped: Vec<String> = snap
                .containers
                .iter()
                .filter(|c| owners.containers.get(&c.id).is_some_and(|(i, _)| *i == 0))
                .filter(|c| !c.state.is_up() && c.state != engine::State::Dead)
                .map(|c| c.id.clone())
                .collect();
            let mut started = stopped.len();
            let mut errors = Vec::new();
            if !stopped.is_empty()
                && let Err(e) = Op::Start(stopped).run(&rt)
            {
                errors.push(e);
                started = 0;
            }
            // Compose projects whose containers are all gone.
            let mut projects: Vec<(String, String, Vec<String>)> = Vec::new();
            for (_, seen) in store.missing(&snap, &roots).filter(|(i, _)| *i == 0) {
                if let (Some(p), Some(dir)) = (&seen.compose_project, &seen.compose_dir)
                    && !projects.iter().any(|(q, _, _)| q == p)
                    && !snap
                        .containers
                        .iter()
                        .any(|c| c.compose_project() == Some(p.as_str()))
                    && seen.compose_files.iter().all(|f| Path::new(f).is_file())
                {
                    projects.push((p.clone(), dir.clone(), seen.compose_files.clone()));
                }
            }
            for (project, dir, files) in projects {
                match (Op::ComposeUp {
                    project,
                    dir,
                    files,
                })
                .run(&rt)
                {
                    Ok(()) => started += 1,
                    Err(e) => errors.push(e),
                }
            }
            Ok::<_, String>((started, errors))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok((0, errors)) if errors.is_empty() => {}
                    Ok((n, errors)) => {
                        if n > 0 {
                            let what = if n == 1 { "container" } else { "containers" };
                            this.push(
                                Notification::info(format!(
                                    "Started {n} {what} for {name} (Containers ▸ start on open)."
                                )),
                                cx,
                            );
                        }
                        for e in errors {
                            this.notify_error("Starting containers failed", e, cx);
                        }
                    }
                    Err(e) => this.notify_error("Starting containers failed", e, cx),
                }
                if this.visible {
                    this.reload(cx);
                }
            })
            .ok();
        })
        .detach();
    }
}

impl Focusable for ContainersPane {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

/// The worktrees of the repository at `p` (or just `p`).
fn worktrees_of(p: &Path) -> Vec<PathBuf> {
    match git_core::worktree::list_worktrees_quick(p) {
        Ok(list) if !list.is_empty() => list.into_iter().map(|w| w.path).collect(),
        _ => vec![p.to_path_buf()],
    }
}

fn dedup_paths(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut seen = HashSet::new();
    paths
        .into_iter()
        .filter(|p| seen.insert(engine::norm(&p.to_string_lossy())))
        .collect()
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Short names for worktree paths: the folder name, with the parent's name
/// added where two would read the same.
pub(crate) fn labels(paths: &[PathBuf]) -> Vec<String> {
    let name = |p: &Path| {
        p.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| p.to_string_lossy().into_owned())
    };
    let names: Vec<String> = paths.iter().map(|p| name(p)).collect();
    paths
        .iter()
        .zip(&names)
        .map(|(p, n)| {
            if names.iter().filter(|m| *m == n).count() > 1
                && let Some(parent) = p.parent()
            {
                format!("{}/{n}", name(parent))
            } else {
                n.clone()
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_disambiguate() {
        let l = labels(&[
            "/src/shop".into(),
            "/src/shop/.worktrees/agent-1".into(),
            "/a/web".into(),
            "/b/web".into(),
        ]);
        assert_eq!(l, vec!["shop", "agent-1", "a/web", "b/web"]);
    }
}
