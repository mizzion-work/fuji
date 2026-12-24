//! `TerminalPanel`: the bottom panel of a repository tab. Terminal tabs (one
//! [`TerminalView`] each), a "+" for a new shell, "Agent…" for the New Agent
//! dialog and an Agents overview listing every tab's status.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use alacritty_terminal::vte::ansi::{CursorShape, CursorStyle};
use git_core::Worktree;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::{ActiveTheme as _, Icon, Selectable as _, Sizable as _};
use gpui_kit::component::{WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, AnyWindowHandle, App, AppContext as _, Context, Entity, FocusHandle, Focusable,
    Hsla, InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, Window, div, font, px,
};

use super::agent_events::{self, AgentSignal};
use super::profiles::{CursorStylePref, TerminalConfig, TerminalConfigStore, terminal_config};
use super::session::{SessionSpec, TerminalSession};
use super::status::{TabStatus, ago};
use super::view::{TerminalView, TerminalViewEvent, ViewOptions, wake_channel};
use super::{
    ClearTerminal, CloseTerminalTab, NewAgent, NewTerminal, NextTerminalTab, PreviousTerminalTab,
    ShowAgents, ToggleAgentChat, ToggleAgentSplit,
};
use crate::actions::ToggleTerminal;
use crate::agent_alerts::{AgentAlert, AgentAttention, AgentTarget, AlertKind};
use crate::agent_usage::{AgentClock, Phase};
use crate::icons::IconName;
use crate::repo_view::{RepoEvent, RepoView};

/// Label for the worktree that contains `cwd`: its branch, `detached
/// <short>` or its folder name; the folder name of `cwd` when no worktree
/// contains it.
pub fn worktree_label(worktrees: &[Worktree], cwd: &Path) -> String {
    let best = worktrees
        .iter()
        .filter(|w| cwd.starts_with(&w.path))
        .max_by_key(|w| w.path.components().count());
    match best {
        Some(w) => match &w.branch {
            Some(b) => b.clone(),
            None if w.is_detached => format!("detached {}", w.short_head()),
            None => w.display_name(),
        },
        None => cwd
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| cwd.display().to_string()),
    }
}

/// The worktree (of `worktrees`) whose folder holds `cwd`: the deepest
/// one, as worktrees can live inside the main one.
fn owning_worktree(worktrees: &[Worktree], cwd: &Path) -> Option<PathBuf> {
    worktrees
        .iter()
        .filter(|w| cwd.starts_with(&w.path))
        .max_by_key(|w| w.path.components().count())
        .map(|w| w.path.clone())
}

/// The worktree that contains `cwd` (the deepest one), else `cwd`.
pub fn worktree_root(worktrees: &[Worktree], cwd: &Path) -> PathBuf {
    owning_worktree(worktrees, cwd).unwrap_or_else(|| cwd.to_path_buf())
}

/// Colour hint for a status (always shown with its glyph and word).
fn status_color(status: &TabStatus, cx: &App) -> Hsla {
    match status {
        TabStatus::Running => crate::theme::added(cx),
        TabStatus::Idle => cx.theme().muted_foreground,
        TabStatus::Bell | TabStatus::NeedsYou => crate::theme::modified(cx),
        TabStatus::Done => crate::theme::accent(cx),
        TabStatus::Exited(e) if e.success() => cx.theme().muted_foreground,
        TabStatus::Exited(_) => crate::theme::removed(cx),
    }
}

struct Tab {
    id: u64,
    /// Profile or program name ("Shell", "Claude Code").
    name: String,
    is_agent: bool,
    /// The launcher command it was started from (what a resume starts
    /// from; a resumed tab runs another command).
    launcher: Option<String>,
    /// The Run command this tab runs (`crate::run`): not an agent, not
    /// resumed, replaced when the same command runs again.
    run: Option<String>,
    view: Entity<TerminalView>,
    /// Running and working time of the agent in it (`None`: no agent now).
    clock: Option<AgentClock>,
    /// What the agent's hooks or notifications last said, and when.
    said: Option<(Phase, Instant)>,
    /// The program of an agent typed into the shell, checked every few
    /// ticks.
    typed: Option<&'static str>,
    _sub: Subscription,
}

/// One tab where an agent runs, for its usage (`crate::agent_usage`).
#[derive(Debug, Clone)]
pub struct TerminalAgent {
    pub id: u64,
    pub name: String,
    /// What it runs: the launcher command or the typed program.
    pub program: String,
    pub cwd: PathBuf,
    pub clock: AgentClock,
    /// Claude Code's session id and log, from its hooks.
    pub session: Option<String>,
    pub log: Option<PathBuf>,
}

/// Output this recent means a TUI agent is drawing (its spinner).
const DRAWING: Duration = Duration::from_secs(3);

/// What else a new tab gets: environment, a command that runs before its
/// own, and the Run command it belongs to.
#[derive(Debug, Clone, Default)]
pub struct TabExtras {
    pub env: Vec<(String, String)>,
    /// Runs first (a new worktree's setup); the tab's command runs after it
    /// either way.
    pub prelude: Option<String>,
    pub run: Option<String>,
}

/// The cursor a new or open tab starts with.
fn cursor_style(cfg: &TerminalConfig) -> CursorStyle {
    CursorStyle {
        shape: match cfg.cursor {
            CursorStylePref::Block => CursorShape::Block,
            CursorStylePref::Bar => CursorShape::Beam,
            CursorStylePref::Underline => CursorShape::Underline,
        },
        blinking: cfg.cursor_blink,
    }
}

/// Font, keys and selection behaviour for a tab view.
fn view_options(cfg: &TerminalConfig, cx: &App) -> ViewOptions {
    let theme = cx.theme();
    // The terminal's own font, when set and installed; else the Code font.
    let own = cfg.font_family.trim();
    let family: SharedString = if !own.is_empty() && crate::fonts::is_installed(own, cx) {
        own.to_string().into()
    } else {
        theme.mono_font_family.clone()
    };
    let size = if cfg.font_size > 0.0 {
        // View ▸ Zoom scales the theme size; a fixed size follows it too.
        px(cfg.font_size * crate::zoom::current(cx) as f32 / 100.)
    } else {
        theme.mono_font_size
    };
    ViewOptions {
        font: font(family),
        font_size: size,
        option_as_meta: cfg.option_as_meta,
        copy_on_select: cfg.copy_on_select,
        cursor_blink: cfg.cursor_blink,
    }
}

/// What the panel tells its repository tab.
#[derive(Debug, Clone)]
pub enum PanelEvent {
    /// A tab's agent needs the user or finished, out of their sight.
    Alert(AgentAlert),
}

impl gpui_kit::EventEmitter<PanelEvent> for TerminalPanel {}

pub struct TerminalPanel {
    focus_handle: FocusHandle,
    window: AnyWindowHandle,
    /// Settings the open tabs were last given.
    applied: Option<(ViewOptions, usize, CursorStyle)>,
    tabs: Vec<Tab>,
    active: usize,
    show_agents: bool,
    /// The repository tab shows the agent split (terminal | live diff).
    split: bool,
    next_id: u64,
    repo_root: Option<PathBuf>,
    worktrees: Vec<Worktree>,
    auto_opened: bool,
    was_visible: bool,
    pending_focus: bool,
    last_statuses: Vec<TabStatus>,
    /// Ticks so far (some checks run every few).
    ticks: u64,
    _subs: Vec<Subscription>,
    _tick: Task<()>,
}

impl TerminalPanel {
    pub fn new(repo_view: Entity<RepoView>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let subs = vec![
            cx.observe_global::<TerminalConfigStore>(|this, cx| this.apply_config(cx)),
            cx.observe_global::<crate::state::UiPrefsStore>(|this, cx| this.apply_config(cx)),
            cx.subscribe(&repo_view, |this, rv, ev: &RepoEvent, cx| {
                if matches!(ev, RepoEvent::ModelChanged) {
                    let (worktrees, root) = {
                        let rv = rv.read(cx);
                        (rv.model().worktrees.clone(), rv.repo().workdir.clone())
                    };
                    this.worktrees = worktrees;
                    this.repo_root = Some(root);
                    cx.notify();
                }
            }),
            cx.observe(&repo_view, |this, rv, cx| {
                let (visible, root, split) = {
                    let rv = rv.read(cx);
                    (
                        rv.terminal_visible(),
                        rv.repo().workdir.clone(),
                        rv.agent_split(),
                    )
                };
                if this.split != split {
                    this.split = split;
                    cx.notify();
                }
                if this.repo_root.is_none() {
                    this.repo_root = Some(root);
                }
                if visible && !this.was_visible {
                    this.pending_focus = true;
                    cx.notify();
                }
                this.was_visible = visible;
            }),
        ];
        let tick = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(500))
                    .await;
                if this.update(cx, |p, cx| p.tick(cx)).is_err() {
                    break;
                }
            }
        });
        Self {
            focus_handle: cx.focus_handle(),
            window: window.window_handle(),
            applied: None,
            tabs: Vec::new(),
            active: 0,
            show_agents: false,
            split: false,
            next_id: 1,
            repo_root: None,
            worktrees: Vec::new(),
            auto_opened: false,
            was_visible: false,
            pending_focus: false,
            last_statuses: Vec::new(),
            ticks: 0,
            _subs: subs,
            _tick: tick,
        }
    }

    /// Gives open tabs the current settings (scrollback and the default
    /// cursor apply to the running terminal too).
    fn apply_config(&mut self, cx: &mut Context<Self>) {
        let cfg = terminal_config(cx);
        let next = (view_options(&cfg, cx), cfg.scrollback, cursor_style(&cfg));
        if self.applied.as_ref() == Some(&next) {
            return;
        }
        for tab in &self.tabs {
            let (options, scrollback, cursor) = next.clone();
            tab.view.update(cx, |v, cx| {
                v.session().set_options(scrollback, cursor);
                v.set_options(options, cx);
            });
        }
        self.applied = Some(next);
        cx.notify();
    }

    /// Where the active tab's shell started.
    pub fn active_cwd(&self, cx: &App) -> Option<PathBuf> {
        let tab = self.tabs.get(self.active)?;
        Some(tab.view.read(cx).session().cwd().to_path_buf())
    }

    /// Shows the tab that runs in `dir` (an agent's first); false when none
    /// does.
    pub fn activate_tab_in(&mut self, dir: &Path, cx: &mut Context<Self>) -> bool {
        let in_dir = |t: &Tab| t.view.read(cx).session().cwd().starts_with(dir);
        let found = self
            .tabs
            .iter()
            .rposition(|t| t.is_agent && in_dir(t))
            .or_else(|| self.tabs.iter().rposition(|t| in_dir(t)));
        match found {
            Some(i) => {
                self.activate(i, cx);
                true
            }
            None => false,
        }
    }

    /// Tabs in `dir` where an agent runs (started as an agent tab, or
    /// typed into the shell and still in front): `(tab id, label)`, the
    /// newest first. Send to Agent offers these.
    pub fn agent_tabs_in(&self, dir: &Path, cx: &App) -> Vec<(u64, String)> {
        self.tabs
            .iter()
            .rev()
            .filter(|t| {
                let session = t.view.read(cx).session();
                if !session.cwd().starts_with(dir) || session.exit().is_some() {
                    return false;
                }
                t.is_agent || session.foreground_agent().is_some()
            })
            .map(|t| (t.id, self.label(t, cx)))
            .collect()
    }

    /// Pastes `text` into tab `id` and presses Enter a moment later (so a
    /// TUI agent takes the paste before the submit), then shows the tab.
    /// False when the tab is gone or has exited.
    pub fn send_to_tab(&mut self, id: u64, text: &str, cx: &mut Context<Self>) -> bool {
        let Some(index) = self.tabs.iter().position(|t| t.id == id) else {
            return false;
        };
        let session = self.tabs[index].view.read(cx).session().clone();
        if session.exit().is_some() {
            return false;
        }
        session.paste(text);
        cx.spawn(async move |_, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(250))
                .await;
            session.input(b"\r".to_vec());
        })
        .detach();
        self.activate(index, cx);
        true
    }

    /// Gives `text` to the agent running in a tab of `worktree` (the
    /// active tab first, then the newest; a tab of a worktree nested inside
    /// `worktree` doesn't count) with [`Self::send_to_tab`]. Returns the
    /// agent's name, or `None` when no tab there runs an agent (a plain
    /// shell would run the text as commands).
    pub fn send_to_agent_in(
        &mut self,
        worktree: &Path,
        text: &str,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        let canon = |p: &Path| git_core::cli::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
        let target = canon(worktree);
        let mut order: Vec<usize> = (0..self.tabs.len()).rev().collect();
        if let Some(pos) = order.iter().position(|&i| i == self.active) {
            order.remove(pos);
            order.insert(0, self.active);
        }
        let (id, name) = order.into_iter().find_map(|i| {
            let tab = &self.tabs[i];
            let view = tab.view.read(cx);
            let session = view.session();
            let home = owning_worktree(&self.worktrees, session.cwd())
                .unwrap_or_else(|| session.cwd().to_path_buf());
            if canon(&home) != target {
                return None;
            }
            let name = if tab.is_agent && view.has_running_program() {
                tab.name.clone()
            } else {
                let (program, _) = session.foreground_agent()?;
                super::agent_label(program).to_string()
            };
            Some((tab.id, name))
        })?;
        self.send_to_tab(id, text, cx).then_some(name)
    }

    /// Number of open terminal tabs.
    #[allow(dead_code)] // shared API for other panes
    pub fn tab_count(&self) -> usize {
        self.tabs.len()
    }

    fn statuses(&self, cx: &App) -> Vec<TabStatus> {
        self.tabs.iter().map(|t| t.view.read(cx).status()).collect()
    }

    fn tick(&mut self, cx: &mut Context<Self>) {
        if self.tabs.is_empty() {
            return;
        }
        self.poll_agents(cx);
        let statuses = self.statuses(cx);
        if statuses != self.last_statuses || self.show_agents {
            self.last_statuses = statuses;
            cx.notify();
        }
    }

    /// Reads what each tab's agent said and reports questions and finished
    /// turns in tabs the user is not looking at ([`PanelEvent::Alert`]).
    fn poll_agents(&mut self, cx: &mut Context<Self>) {
        let mut notes = Vec::new();
        self.ticks = self.ticks.wrapping_add(1);
        let check_typed = self.ticks.is_multiple_of(4);
        let now = Instant::now();
        for tab in &mut self.tabs {
            let signals = tab.view.update(cx, |v, cx| v.poll_agent(cx));
            track_agent(tab, &signals, check_typed, now, cx);
            for signal in signals {
                notes.push((tab.id, signal));
            }
        }
        if notes.is_empty() {
            return;
        }
        let tabs: Vec<(u64, String, PathBuf, FocusHandle)> = self
            .tabs
            .iter()
            .map(|t| {
                let cwd = t.view.read(cx).session().cwd().to_path_buf();
                (t.id, t.name.clone(), cwd, t.view.focus_handle(cx))
            })
            .collect();
        let worktrees = self.worktrees.clone();
        let mut alerts = Vec::new();
        let _ = cx.update_window(self.window, |_, window, _| {
            for (id, signal) in notes {
                let Some((_, agent, cwd, focus)) = tabs.iter().find(|(i, ..)| *i == id) else {
                    continue;
                };
                // Looking at it already: nothing to say.
                if window.is_window_active() && focus.is_focused(window) {
                    continue;
                }
                let (kind, text) = match signal {
                    AgentSignal::NeedsYou(text) => (AlertKind::NeedsYou, text),
                    AgentSignal::Finished(text) => (AlertKind::Finished, text),
                    AgentSignal::Working => continue,
                };
                alerts.push(AgentAlert {
                    kind,
                    target: AgentTarget::Terminal(id),
                    agent: agent.clone(),
                    worktree: worktree_root(&worktrees, cwd),
                    place: worktree_label(&worktrees, cwd),
                    text,
                });
            }
        });
        for alert in alerts {
            cx.emit(PanelEvent::Alert(alert));
        }
    }

    /// Every tab where an agent runs: `(tab id, name, working folder,
    /// status)`, oldest first. The macOS widgets list these.
    pub fn agents(&self, cx: &App) -> Vec<(u64, String, std::path::PathBuf, TabStatus)> {
        self.tabs
            .iter()
            .filter_map(|t| {
                let view = t.view.read(cx);
                let session = view.session();
                if session.exit().is_some() || !(t.is_agent || session.foreground_agent().is_some()) {
                    return None;
                }
                Some((t.id, t.name.clone(), session.cwd().to_path_buf(), view.status()))
            })
            .collect()
    }

    /// Every tab where an agent runs, with its clock and what its hooks
    /// said about its session, oldest first.
    pub fn agent_details(&self, cx: &App) -> Vec<TerminalAgent> {
        self.tabs
            .iter()
            .filter_map(|t| {
                let clock = t.clock.clone()?;
                let session = t.view.read(cx).session();
                if session.exit().is_some() {
                    return None;
                }
                let program = match (t.typed, &t.launcher) {
                    (Some(p), _) => p.to_string(),
                    (None, Some(cmd)) => cmd.clone(),
                    (None, None) => t.name.clone(),
                };
                let name = match t.typed {
                    Some(p) if !t.is_agent => super::agent_label(p).to_string(),
                    _ => t.name.clone(),
                };
                Some(TerminalAgent {
                    id: t.id,
                    name,
                    program,
                    cwd: session.cwd().to_path_buf(),
                    clock,
                    session: session.agent_session_id(),
                    log: session.agent_transcript(),
                })
            })
            .collect()
    }

    /// The tabs that still run, for paired phones; `repo` is the
    /// repository's name.
    pub fn phone_tabs(&self, repo: &str, cx: &App) -> Vec<remote::terminal::Tab> {
        self.tabs
            .iter()
            .filter_map(|t| {
                let view = t.view.read(cx);
                let session = view.session();
                if session.exit().is_some() {
                    return None;
                }
                let status = view.status();
                let weak: std::sync::Weak<TerminalSession> = std::sync::Arc::downgrade(session);
                Some(remote::terminal::Tab {
                    info: remote::proto::TerminalInfo {
                        id: remote::terminal::Shell::id(&**session),
                        name: match t.typed {
                            Some(p) if !t.is_agent => super::agent_label(p).to_string(),
                            _ => t.name.clone(),
                        },
                        place: format!(
                            "{repo} · {}",
                            worktree_label(&self.worktrees, session.cwd())
                        ),
                        glyph: status.glyph().into(),
                        label: status.word(),
                        agent: t.is_agent || t.typed.is_some(),
                        phone: false,
                    },
                    shell: weak,
                })
            })
            .collect()
    }

    /// Agents that wait for the user or finished unseen, by tab.
    pub fn attention(&self, cx: &App) -> Vec<AgentAttention> {
        self.tabs
            .iter()
            .filter_map(|t| {
                let view = t.view.read(cx);
                let kind = match view.status() {
                    TabStatus::NeedsYou => AlertKind::NeedsYou,
                    TabStatus::Done => AlertKind::Finished,
                    _ => return None,
                };
                Some(AgentAttention {
                    kind,
                    target: AgentTarget::Terminal(t.id),
                    worktree: view.session().cwd().to_path_buf(),
                })
            })
            .collect()
    }

    /// Shows the tab with this id (and focuses it); false when it closed.
    pub fn show_tab(&mut self, id: u64, cx: &mut Context<Self>) -> bool {
        match self.index_of(id) {
            Some(i) => {
                self.activate(i, cx);
                true
            }
            None => false,
        }
    }

    /// Opens a terminal tab in `cwd` running the login shell, or `command`
    /// in it. `name` defaults to the matching profile's name.
    pub fn open(
        &mut self,
        cwd: PathBuf,
        command: Option<String>,
        name: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<TerminalView>> {
        let launcher = command.clone();
        self.open_with(cwd, command, launcher, name, TabExtras::default(), window, cx)
    }

    /// [`open`](Self::open) with environment, a prelude or a Run key. A tab
    /// already running the same Run key closes first.
    pub fn open_extra(
        &mut self,
        cwd: PathBuf,
        command: Option<String>,
        name: Option<String>,
        extras: TabExtras,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<TerminalView>> {
        if let Some(key) = extras.run.clone() {
            self.stop_run(&key, cx);
        }
        let launcher = command.clone();
        self.open_with(cwd, command, launcher, name, extras, window, cx)
    }

    /// Whether the tab of Run key `key` is open and still running.
    pub fn run_state(&self, key: &str, cx: &App) -> Option<bool> {
        self.tabs
            .iter()
            .find(|t| t.run.as_deref() == Some(key))
            .map(|t| t.view.read(cx).session().exit().is_none())
    }

    /// Closes the tab of Run key `key` (stopping what it runs).
    pub fn stop_run(&mut self, key: &str, cx: &mut Context<Self>) {
        if let Some(i) = self.tabs.iter().position(|t| t.run.as_deref() == Some(key)) {
            self.close_now(i, cx);
        }
    }

    /// Shows the tab of Run key `key`; false when there is none.
    pub fn show_run(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        match self.tabs.iter().position(|t| t.run.as_deref() == Some(key)) {
            Some(i) => {
                self.activate(i, cx);
                true
            }
            None => false,
        }
    }

    /// The open terminal tabs as they would be resumed (exited ones left
    /// out), and which of them is in front.
    pub fn saved(&self, cx: &App) -> (Vec<crate::resume::SavedTerminal>, usize) {
        let mut out = Vec::new();
        let mut active = 0;
        for (i, tab) in self.tabs.iter().enumerate() {
            let view = tab.view.read(cx);
            // Exited tabs and Run commands (dev servers…) don't come back.
            if view.session().exit().is_some() || tab.run.is_some() {
                continue;
            }
            if i == self.active {
                active = out.len();
            }
            // An agent typed into a plain shell: keep where it runs, so the
            // shell comes back there with the agent resumed in it.
            let typed = if tab.launcher.is_none() {
                view.session().foreground_agent()
            } else {
                None
            };
            let cwd = typed
                .as_ref()
                .and_then(|(_, cwd)| cwd.clone())
                .unwrap_or_else(|| view.session().cwd().to_path_buf());
            out.push(crate::resume::SavedTerminal {
                name: tab.name.clone(),
                cwd,
                launcher: tab.launcher.clone(),
                agent_session: view.session().agent_session_id(),
                foreground: typed.map(|(program, _)| program.to_string()),
            });
        }
        (out, active)
    }

    /// Labels of the tabs that still run something besides an idle shell
    /// (`Claude Code · main`): what closing the repository would stop.
    pub fn running_labels(&self, cx: &App) -> Vec<String> {
        self.running_labels_where(cx, false, |_| true)
    }

    /// Like [`Self::running_labels`], for tabs whose shell started inside
    /// `dir` (a worktree about to be removed). Run commands read
    /// `Run · <command>`.
    pub fn running_labels_in(&self, dir: &Path, cx: &App) -> Vec<String> {
        let canon = |p: &Path| git_core::cli::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
        let dir = canon(dir);
        self.running_labels_where(cx, true, |t| {
            let session = t.view.read(cx).session();
            // A shell started elsewhere that runs an agent here counts too.
            let agent_here = session
                .foreground_agent()
                .and_then(|(_, cwd)| cwd)
                .is_some_and(|cwd| canon(&cwd).starts_with(&dir));
            agent_here || canon(session.cwd()).starts_with(&dir)
        })
    }

    fn running_labels_where(
        &self,
        cx: &App,
        name_runs: bool,
        keep: impl Fn(&Tab) -> bool,
    ) -> Vec<String> {
        self.tabs
            .iter()
            .filter(|t| keep(t) && t.view.read(cx).has_running_program())
            .map(|t| {
                // An agent typed into a shell is named as that agent.
                let typed = (t.launcher.is_none())
                    .then(|| t.view.read(cx).session().foreground_agent())
                    .flatten();
                match typed {
                    Some((program, cwd)) => {
                        let cwd =
                            cwd.unwrap_or_else(|| t.view.read(cx).session().cwd().to_path_buf());
                        format!(
                            "{} · {}",
                            super::procinfo::agent_label(program),
                            worktree_label(&self.worktrees, &cwd)
                        )
                    }
                    None => match &t.run {
                        Some(run) if name_runs => format!("Run · {run}"),
                        _ => self.label(t, cx),
                    },
                }
            })
            .collect()
    }

    /// Opens a tab like the saved one: a shell in its folder, or its agent
    /// picking its conversation back up where the agent can (else started
    /// again). Returns whether the agent resumes its conversation.
    pub fn open_saved(
        &mut self,
        saved: &crate::resume::SavedTerminal,
        repo_root: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let cwd = crate::resume::start_dir(&saved.cwd, repo_root);
        let resumed = saved
            .launcher
            .as_deref()
            .and_then(|l| super::agent_events::resume_command(l, saved.agent_session.as_deref()));
        // An agent typed into a shell: the shell comes back and gets the
        // agent's resume command typed in, as the user had it.
        let typed = saved.launcher.is_none().then_some(()).and(
            saved
                .foreground
                .as_deref()
                .and_then(|p| super::agent_events::resume_command(p, None)),
        );
        let resumes = resumed.is_some() || typed.is_some();
        let run = resumed.or_else(|| saved.launcher.clone());
        let view = self.open_with(
            cwd,
            run,
            saved.launcher.clone(),
            Some(saved.name.clone()),
            TabExtras::default(),
            window,
            cx,
        );
        if let (Some(view), Some(cmd)) = (view, typed) {
            view.read(cx)
                .session()
                .input(format!("{cmd}\r").into_bytes());
        }
        resumes
    }

    fn open_with(
        &mut self,
        cwd: PathBuf,
        command: Option<String>,
        launcher: Option<String>,
        name: Option<String>,
        extras: TabExtras,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<TerminalView>> {
        let cfg = terminal_config(cx);
        let id = self.next_id;
        // Known agents report to fuji (hooks / notifications) when allowed.
        let mut run = command.clone();
        let mut events = None;
        if cfg.agent_hooks
            && let Some(cmd) = command.as_deref()
        {
            let settings = agent_events::hooks_dir()
                .and_then(|dir| agent_events::ensure_hook_files(&dir).ok());
            if let Some(settings) = settings {
                let (with_hooks, agent) = agent_events::with_agent_hooks(cmd, &settings);
                if agent.is_some() {
                    run = Some(with_hooks);
                    events = agent_events::new_events_file(id).ok();
                }
            }
        }
        if let Some(prelude) = extras.prelude.as_deref().filter(|p| !p.trim().is_empty()) {
            let shell = git_core::board_agent::ShellKind::of(&super::login_shell());
            run = Some(match run {
                Some(r) => git_core::run_config::then(shell, prelude, &r),
                None => prelude.to_string(),
            });
        }
        let mut spec = SessionSpec::shell(cwd, run);
        spec.command = command.clone();
        spec.env = extras.env;
        spec.scrollback = cfg.scrollback;
        spec.cursor = cursor_style(&cfg);
        spec.agent_events = events;
        let (wake, rx) = wake_channel();
        let session = match TerminalSession::spawn(spec, super::cells::Palette::dark(), wake) {
            Ok(s) => s,
            Err(e) => {
                window.push_notification(
                    Notification::error(format!("{e:#}")).title("Could not start the terminal"),
                    cx,
                );
                return None;
            }
        };
        let options = view_options(&cfg, cx);
        let view = cx.new(|cx| TerminalView::new(session, rx, options, cx));
        let sub = cx.subscribe(&view, |this, _, _: &TerminalViewEvent, cx| {
            this.last_statuses = this.statuses(cx);
            cx.notify();
        });
        let name = name.unwrap_or_else(|| cfg.name_for(command.as_deref()));
        self.next_id += 1;
        self.tabs.push(Tab {
            id,
            name,
            is_agent: command.is_some() && extras.run.is_none(),
            launcher,
            clock: (command.is_some() && extras.run.is_none())
                .then(|| AgentClock::new(Instant::now())),
            run: extras.run,
            view: view.clone(),
            said: None,
            typed: None,
            _sub: sub,
        });
        self.active = self.tabs.len() - 1;
        self.show_agents = false;
        self.auto_opened = true;
        self.pending_focus = true;
        cx.notify();
        Some(view)
    }

    fn index_of(&self, id: u64) -> Option<usize> {
        self.tabs.iter().position(|t| t.id == id)
    }

    /// Shows tab `index` and focuses it.
    pub fn activate(&mut self, index: usize, cx: &mut Context<Self>) {
        if index >= self.tabs.len() {
            return;
        }
        self.active = index;
        self.show_agents = false;
        self.tabs[index].view.update(cx, |v, cx| v.acknowledge(cx));
        self.pending_focus = true;
        cx.notify();
    }

    /// Closes a tab; its processes get hung up when the session drops.
    /// With Settings ▸ Terminal ▸ "Ask before closing…", a tab that still
    /// runs a program asks first.
    pub fn close(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(index) else {
            return;
        };
        if terminal_config(cx).confirm_close_running && tab.view.read(cx).has_running_program() {
            let id = tab.id;
            let name = tab.name.clone();
            let panel = cx.entity().downgrade();
            crate::dialogs::confirm(
                window,
                cx,
                "Close this terminal?",
                format!("{name} is still running. Closing the tab stops it."),
                "Close",
                true,
                move |_, cx| {
                    let _ = panel.update(cx, |p, cx| {
                        if let Some(i) = p.index_of(id) {
                            p.close_now(i, cx);
                        }
                    });
                },
            );
            return;
        }
        self.close_now(index, cx);
    }

    fn close_now(&mut self, index: usize, cx: &mut Context<Self>) {
        if index >= self.tabs.len() {
            return;
        }
        self.tabs.remove(index);
        if self.active >= self.tabs.len() {
            self.active = self.tabs.len().saturating_sub(1);
        } else if self.active > index {
            self.active -= 1;
        }
        self.last_statuses = self.statuses(cx);
        self.pending_focus = true;
        cx.notify();
    }

    pub fn close_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.tabs.is_empty() {
            self.close(self.active, window, cx);
        }
    }

    pub fn clear_active(&mut self, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.get(self.active) {
            tab.view.update(cx, |v, cx| v.clear(cx));
        }
    }

    pub fn toggle_agents(&mut self, cx: &mut Context<Self>) {
        self.show_agents = !self.show_agents;
        if !self.show_agents {
            self.pending_focus = true;
        }
        cx.notify();
    }

    fn cycle(&mut self, delta: isize, cx: &mut Context<Self>) {
        let n = self.tabs.len() as isize;
        if n == 0 {
            return;
        }
        let next = (self.active as isize + delta).rem_euclid(n) as usize;
        self.activate(next, cx);
    }

    fn label(&self, tab: &Tab, cx: &App) -> String {
        let cwd = tab.view.read(cx).session().cwd().to_path_buf();
        format!("{} · {}", tab.name, worktree_label(&self.worktrees, &cwd))
    }

    fn render_tab(&self, index: usize, status: &TabStatus, cx: &mut Context<Self>) -> AnyElement {
        let tab = &self.tabs[index];
        let id = tab.id;
        let selected = index == self.active && !self.show_agents;
        let theme = cx.theme();
        let color = status_color(status, cx);
        let label = self.label(tab, cx);
        let accent = crate::theme::accent(cx);
        let muted = theme.muted_foreground;
        let close_hover = theme.secondary_hover;
        let hover = theme.list_hover;
        div()
            .id(("terminal-tab", id))
            .relative()
            .flex()
            .flex_none()
            .h_full()
            .max_w(px(320.))
            .items_center()
            .gap_1p5()
            .pl(crate::theme::PAD_X)
            .pr_1p5()
            .border_r_1()
            .border_color(crate::theme::hairline(cx))
            .text_xs()
            .cursor_pointer()
            .when(selected, |d| {
                d.bg(theme.background).text_color(theme.foreground).child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .top_0()
                        .h(px(2.))
                        .bg(accent),
                )
            })
            .when(!selected, |d| {
                d.text_color(muted).hover(move |s| s.bg(hover))
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                if let Some(i) = this.index_of(id) {
                    this.activate(i, cx);
                }
            }))
            .child(
                Icon::new(if tab.is_agent {
                    IconName::Bot
                } else {
                    IconName::SquareTerminal
                })
                .size(px(14.))
                .text_color(if selected { accent } else { muted }),
            )
            .child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .when(selected, |d| d.font_weight(gpui_kit::FontWeight::MEDIUM))
                    .child(label),
            )
            // The status glyph always pairs with its word.
            .child(
                h_flex()
                    .flex_none()
                    .gap_1()
                    .text_color(color)
                    .child(status.glyph())
                    .child(status.word()),
            )
            .child(
                div()
                    .id(("terminal-tab-close", id))
                    .size(px(18.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_sm()
                    .hover(move |s| s.bg(close_hover))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        if let Some(i) = this.index_of(id) {
                            this.close(i, window, cx);
                        }
                    }))
                    .child(Icon::new(IconName::Close).size(px(12.)).text_color(muted)),
            )
            .into_any_element()
    }

    fn render_overview(&self, statuses: &[TabStatus], cx: &mut Context<Self>) -> AnyElement {
        let now = Instant::now();
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let border = theme.border;
        let mut rows = Vec::new();
        for (i, tab) in self.tabs.iter().enumerate() {
            let status = &statuses[i];
            let color = status_color(status, cx);
            let view = tab.view.read(cx);
            let session = view.session();
            let cwd = session.cwd().to_path_buf();
            let worktree = worktree_label(&self.worktrees, &cwd);
            let title = session.title().unwrap_or_default();
            let last = ago(now, session.last_output());
            let id = tab.id;
            // Time and tokens of the agent in it (`crate::agent_usage`).
            let usage = self.repo_root.as_deref().and_then(|root| {
                crate::agent_usage::row(
                    cx,
                    &crate::agent_usage::key(root, AgentTarget::Terminal(id)),
                )
            });
            let worked = usage
                .as_ref()
                .map(|r| crate::agent_usage::fmt_duration(r.live.clock.working(now)))
                .unwrap_or_default();
            let tokens = usage.as_ref().map(|r| r.tokens_text()).unwrap_or_default();
            let stuck = usage.as_ref().and_then(|r| r.stuck);
            let (status_text, color) = match stuck {
                Some(q) => (
                    format!("⚠ stuck? {}", crate::agent_usage::fmt_duration(q)),
                    crate::theme::modified(cx),
                ),
                None => (status.label(), color),
            };
            rows.push(
                h_flex()
                    .id(("agent-row", id))
                    .gap_3()
                    .px_3()
                    .py_1()
                    .border_b_1()
                    .border_color(border)
                    .text_xs()
                    .cursor_pointer()
                    .hover(|s| s.bg(cx.theme().muted))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(i) = this.index_of(id) {
                            this.activate(i, cx);
                        }
                    }))
                    .child(
                        div()
                            .w(px(110.))
                            .flex_none()
                            .text_color(color)
                            .child(status_text),
                    )
                    .child(
                        div()
                            .w(px(140.))
                            .flex_none()
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .child(if tab.is_agent {
                                format!("{} (agent)", tab.name)
                            } else {
                                tab.name.clone()
                            }),
                    )
                    .child(
                        div()
                            .w(px(180.))
                            .flex_none()
                            .overflow_hidden()
                            .child(worktree),
                    )
                    .child(div().w(px(90.)).flex_none().text_color(muted).child(last))
                    .child(div().w(px(70.)).flex_none().text_color(muted).child(worked))
                    .child(div().w(px(80.)).flex_none().text_color(muted).child(tokens))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .text_color(muted)
                            .child(title),
                    )
                    .into_any_element(),
            );
        }
        v_flex()
            .id("agents-overview")
            .size_full()
            .overflow_y_scroll()
            .child(
                h_flex()
                    .gap_3()
                    .px_3()
                    .py_1()
                    .text_xs()
                    .text_color(muted)
                    .border_b_1()
                    .border_color(border)
                    .child(div().w(px(110.)).flex_none().child("STATUS"))
                    .child(div().w(px(140.)).flex_none().child("TAB"))
                    .child(div().w(px(180.)).flex_none().child("WORKTREE"))
                    .child(div().w(px(90.)).flex_none().child("LAST OUTPUT"))
                    .child(div().w(px(70.)).flex_none().child("WORKED"))
                    .child(div().w(px(80.)).flex_none().child("TOKENS"))
                    .child(div().flex_1().child("TITLE")),
            )
            .children(rows)
            .when(self.tabs.is_empty(), |d| {
                d.child(
                    div()
                        .p_3()
                        .text_sm()
                        .text_color(muted)
                        .child("No terminals yet. Start one with + or Agent…"),
                )
            })
            .into_any_element()
    }
}

/// Keeps a tab's agent clock: starts it when an agent runs there (a
/// launcher tab, or one typed into the shell), stops it when the agent is
/// gone, and moves it between working, needs you and idle.
fn track_agent(
    tab: &mut Tab,
    signals: &[AgentSignal],
    check_typed: bool,
    now: Instant,
    cx: &mut Context<TerminalPanel>,
) {
    let view = tab.view.read(cx);
    let session = view.session();
    if session.exit().is_some() {
        tab.clock = None;
        return;
    }
    if !tab.is_agent && check_typed {
        let typed = session.foreground_agent().map(|(p, _)| p);
        if typed != tab.typed {
            tab.typed = typed;
            tab.said = None;
            tab.clock = typed.map(|_| AgentClock::new(now));
        }
    }
    let Some(clock) = tab.clock.as_mut() else {
        return;
    };
    for signal in signals {
        let phase = match signal {
            AgentSignal::Working => Phase::Working,
            AgentSignal::NeedsYou(_) => Phase::NeedsYou,
            AgentSignal::Finished(_) => Phase::Idle,
        };
        tab.said = Some((phase, now));
    }
    let hooked = session.agent_session_id().is_some();
    let last_output = session.last_output();
    let drawing = last_output.is_some_and(|t| now.saturating_duration_since(t) < DRAWING);
    let phase = agent_phase(hooked, tab.said, last_output, drawing);
    clock.set_phase(phase, now);
    // Hooks speak at every prompt and tool step: progress.
    if hooked && !signals.is_empty() {
        clock.progressed(now);
    }
}

/// What a terminal agent is doing: what its hooks said when it has them
/// (Claude Code), else a question it asked until it draws again, else
/// whether it draws (a TUI redraws its spinner while it works).
fn agent_phase(
    hooked: bool,
    said: Option<(Phase, Instant)>,
    last_output: Option<Instant>,
    drawing: bool,
) -> Phase {
    if hooked {
        return said.map(|(p, _)| p).unwrap_or(Phase::Idle);
    }
    if let Some((Phase::NeedsYou, at)) = said
        && last_output.is_none_or(|o| o <= at + Duration::from_secs(1))
    {
        return Phase::NeedsYou;
    }
    if drawing { Phase::Working } else { Phase::Idle }
}

impl Focusable for TerminalPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl TerminalPanel {
    /// Where F6 lands: the active terminal, or the panel itself.
    pub(crate) fn focus_target(&self, cx: &App) -> FocusHandle {
        match self.tabs.get(self.active) {
            Some(tab) if !self.show_agents => tab.view.focus_handle(cx),
            _ => self.focus_handle.clone(),
        }
    }
}

impl Render for TerminalPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The first time the panel shows: one shell in the repository root.
        if self.tabs.is_empty()
            && !self.auto_opened
            && let Some(root) = self.repo_root.clone()
        {
            self.auto_opened = true;
            self.open(root, None, None, window, cx);
        }
        if self.pending_focus {
            self.pending_focus = false;
            let handle = match self.tabs.get(self.active) {
                Some(tab) if !self.show_agents => tab.view.focus_handle(cx),
                _ => self.focus_handle.clone(),
            };
            window.defer(cx, move |window, cx| window.focus(&handle, cx));
        }

        let statuses = self.statuses(cx);
        let agents_label = format!("Agents ({})", self.tabs.len());
        let tabs: Vec<AnyElement> = (0..self.tabs.len())
            .map(|i| self.render_tab(i, &statuses[i], cx))
            .collect();
        let header = h_flex()
            .flex_none()
            .h(px(32.))
            .pr_1p5()
            .gap_1()
            .bg(crate::theme::surface_chrome(cx))
            .border_b_1()
            .border_color(crate::theme::hairline(cx))
            .child(
                h_flex()
                    .id("terminal-tabs")
                    .h_full()
                    .flex_1()
                    .min_w_0()
                    .overflow_x_scroll()
                    .children(tabs),
            )
            .child(
                Button::new("terminal-new")
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(IconName::Plus))
                    .tooltip("New Terminal")
                    .on_click(cx.listener(|this, _, window, cx| {
                        if let Some(root) = this.repo_root.clone() {
                            this.open(root, None, None, window, cx);
                        }
                    })),
            )
            .child(
                Button::new("terminal-agent")
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(IconName::Bot))
                    .label("Agent…")
                    .tooltip("Start a coding agent in a terminal")
                    .on_click(|_, window, cx| {
                        window.dispatch_action(Box::new(NewAgent), cx);
                    }),
            )
            .child(
                Button::new("terminal-agents")
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(IconName::Terminal))
                    .label(agents_label)
                    .selected(self.show_agents)
                    .tooltip("Overview of every terminal and agent")
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_agents(cx))),
            )
            .child(
                Button::new("terminal-split")
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(IconName::Columns2))
                    .label("Live diff")
                    .selected(self.split)
                    .tooltip_with_action(
                        if self.split {
                            "Back to the bottom panel"
                        } else {
                            "Terminal beside a live diff of its worktree"
                        },
                        &ToggleAgentSplit,
                        Some("RepoView"),
                    )
                    .on_click(|_, window, cx| {
                        window.dispatch_action(Box::new(ToggleAgentSplit), cx);
                    }),
            )
            .child(
                Button::new("terminal-chat")
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(IconName::MessageSquare))
                    .label("Chat")
                    .tooltip_with_action(
                        "Chat with an agent beside a live diff of its worktree",
                        &ToggleAgentChat,
                        Some("RepoView"),
                    )
                    .on_click(|_, window, cx| {
                        window.dispatch_action(Box::new(ToggleAgentChat), cx);
                    }),
            )
            .child(
                Button::new("terminal-hide")
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(IconName::PanelBottomClose))
                    .tooltip_with_action("Hide Terminal", &ToggleTerminal, Some("RepoView"))
                    .on_click(|_, window, cx| {
                        window.dispatch_action(Box::new(ToggleTerminal), cx);
                    }),
            );

        let body = if self.show_agents {
            self.render_overview(&statuses, cx)
        } else if let Some(tab) = self.tabs.get(self.active) {
            tab.view.clone().into_any_element()
        } else {
            crate::ui::empty_state(
                IconName::SquareTerminal,
                "No terminal open",
                Some("Press + for a shell, or Agent… to start an agent.".into()),
                cx,
            )
            .into_any_element()
        };

        v_flex()
            .key_context("TerminalPanel")
            .track_focus(&self.focus_handle)
            .size_full()
            .bg(cx.theme().background)
            .on_action(
                cx.listener(|this, _: &CloseTerminalTab, window, cx| this.close_active(window, cx)),
            )
            .on_action(cx.listener(|this, _: &ClearTerminal, _, cx| this.clear_active(cx)))
            .on_action(cx.listener(|this, _: &NextTerminalTab, _, cx| this.cycle(1, cx)))
            .on_action(cx.listener(|this, _: &PreviousTerminalTab, _, cx| this.cycle(-1, cx)))
            .on_action(cx.listener(|this, _: &ShowAgents, _, cx| this.toggle_agents(cx)))
            .on_action(cx.listener(|this, _: &NewTerminal, window, cx| {
                if let Some(root) = this.repo_root.clone() {
                    this.open(root, None, None, window, cx);
                }
            }))
            .child(header)
            .child(div().flex_1().min_h_0().child(body))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wt(path: &str, branch: Option<&str>, detached: bool) -> Worktree {
        Worktree {
            path: PathBuf::from(path),
            head: Some("0123456789abcdef".into()),
            branch: branch.map(Into::into),
            is_main: false,
            is_bare: false,
            is_detached: detached,
            locked: None,
            prunable: None,
            changed_files: None,
            ahead_behind: None,
        }
    }

    #[test]
    fn the_deepest_worktree_owns_a_folder() {
        let wts = vec![
            wt("/src/fuji", Some("main"), false),
            wt("/src/fuji/.worktrees/a", Some("a"), false),
        ];
        let own = |p: &str| owning_worktree(&wts, Path::new(p));
        assert_eq!(own("/src/fuji/crates"), Some(PathBuf::from("/src/fuji")));
        assert_eq!(
            own("/src/fuji/.worktrees/a/src"),
            Some(PathBuf::from("/src/fuji/.worktrees/a"))
        );
        assert_eq!(own("/elsewhere"), None);
    }

    #[test]
    fn labels_come_from_the_containing_worktree() {
        let wts = vec![
            wt("/src/fuji", Some("main"), false),
            wt("/src/fuji/nested-wt", Some("feature/x"), false),
            wt("/src/fuji-agent", None, true),
        ];
        assert_eq!(worktree_label(&wts, Path::new("/src/fuji")), "main");
        assert_eq!(
            worktree_label(&wts, Path::new("/src/fuji/crates/app")),
            "main"
        );
        assert_eq!(
            worktree_label(&wts, Path::new("/src/fuji/nested-wt/src")),
            "feature/x"
        );
        assert_eq!(
            worktree_label(&wts, Path::new("/src/fuji-agent")),
            "detached 01234567"
        );
        // Prefix matching is per path component, not per character.
        assert_eq!(
            worktree_label(&wts, Path::new("/src/fuji-other")),
            "fuji-other"
        );
        assert_eq!(worktree_label(&[], Path::new("/tmp/x")), "x");
    }

    #[test]
    fn agent_phases() {
        let t0 = Instant::now();
        let s = |n| t0 + Duration::from_secs(n);
        // Claude Code with hooks: what they said, whatever it draws.
        assert_eq!(agent_phase(true, None, Some(s(9)), true), Phase::Idle);
        assert_eq!(
            agent_phase(true, Some((Phase::Working, s(1))), None, false),
            Phase::Working
        );
        assert_eq!(
            agent_phase(true, Some((Phase::NeedsYou, s(1))), Some(s(9)), true),
            Phase::NeedsYou
        );
        // Without hooks: drawing is working.
        assert_eq!(agent_phase(false, None, Some(s(9)), true), Phase::Working);
        assert_eq!(agent_phase(false, None, Some(s(9)), false), Phase::Idle);
        // A question (Codex) holds until it draws again.
        assert_eq!(
            agent_phase(false, Some((Phase::NeedsYou, s(5))), Some(s(5)), true),
            Phase::NeedsYou
        );
        assert_eq!(
            agent_phase(false, Some((Phase::NeedsYou, s(5))), Some(s(9)), true),
            Phase::Working
        );
        assert_eq!(
            agent_phase(false, Some((Phase::Idle, s(5))), Some(s(9)), false),
            Phase::Idle
        );
    }
}
