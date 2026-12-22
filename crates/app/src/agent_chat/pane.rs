//! `AgentChatPane`: a chat with a coding agent, the left half of the agent
//! split when Chat is picked over Terminal. The agent runs in a worktree
//! and edits files there; the live diff beside the chat shows its edits.
//!
//! The pane owns one agent process at a time ([`AgentProcess`]) and keeps
//! the chat in a [`Transcript`]. Rows are drawn by a `MessageScroller`
//! that follows the newest one.

use std::collections::HashMap;
use std::path::PathBuf;

use futures::StreamExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{InputEvent, Textarea, TextareaState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::message_scroller::{MessageScroller, MessageScrollerState};
use gpui_kit::component::text::TextView;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, StyleRefinement, Styled as _, Subscription, Task, WeakEntity,
    Window, div, px, relative,
};
use serde_json::Value;

use super::acp::{
    self, Change, Entry, Incoming, NoticeKind, PermissionKind, PlanStatus, ToolKind, ToolStatus,
    Transcript,
};
use super::client::{AgentProcess, ProcEvent};
use crate::agent_alerts::AlertKind;
use crate::agent_usage::{AcpUsage, AgentClock, Phase};
use crate::icons::IconName;
use crate::repo_view::RepoView;
use crate::terminal::{terminal_config, update_terminal_config};

/// What the chat tells its owner.
#[derive(Debug, Clone)]
pub enum ChatEvent {
    /// The chat moved to another worktree (the live diff follows it).
    Workdir,
    /// Show this file (relative to the worktree) in the live diff.
    Reveal(String),
    /// Switch the split back to the terminal.
    ShowTerminal,
    /// The agent asks for a permission, or its turn ended (with what it
    /// asks about). The repository tab drops it when the chat has focus.
    Alert(AlertKind, Option<String>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    /// No agent yet.
    Idle,
    Starting,
    Ready,
    /// A turn is running.
    Working,
    /// The agent stopped (or never started).
    Stopped,
}

impl State {
    /// A glyph and a word: the status never relies on colour.
    fn label(self) -> (&'static str, &'static str) {
        match self {
            Self::Idle => ("○", "Not started"),
            Self::Starting => ("◌", "Starting"),
            Self::Ready => ("●", "Ready"),
            Self::Working => ("◐", "Working"),
            Self::Stopped => ("○", "Stopped"),
        }
    }
}

/// What a request fuji sent was for.
#[derive(Debug, Clone)]
enum Pending {
    Initialize,
    NewSession,
    /// `session/load` of this session.
    LoadSession(String),
    Prompt,
    SetMode(String),
}

/// The chat's agent, for its usage.
#[derive(Debug, Clone)]
pub struct ChatAgent {
    pub name: String,
    pub command: String,
    pub workdir: PathBuf,
    pub clock: AgentClock,
    /// The ACP session id.
    pub session: Option<String>,
    pub acp: Option<AcpUsage>,
}

pub struct AgentChatPane {
    repo_view: WeakEntity<RepoView>,
    focus_handle: FocusHandle,
    input: Entity<TextareaState>,
    list: Entity<MessageScrollerState>,
    transcript: Transcript,
    /// The worktree the agent runs in.
    workdir: PathBuf,
    agent_name: String,
    agent_command: String,
    state: State,
    proc: Option<AgentProcess>,
    session: Option<String>,
    pending: HashMap<u64, Pending>,
    /// The sign-in methods the agent offered (for the "sign in first" note).
    auth_methods: Vec<String>,
    /// A message sent before the session was ready.
    queued: Option<String>,
    /// The session to reopen with `session/load` once the agent is up.
    resume_session: Option<String>,
    /// Bumped on every new chat, so a stopped agent's last events are
    /// dropped.
    generation: u64,
    /// A turn ended while the chat didn't have focus (cleared on focus).
    done_unseen: bool,
    /// Running and working time since the agent started.
    clock: Option<AgentClock>,
    /// The context and cost the agent last reported.
    acp_usage: Option<AcpUsage>,
    _reader: Option<Task<()>>,
    _subs: Vec<Subscription>,
}

impl EventEmitter<ChatEvent> for AgentChatPane {}

impl AgentChatPane {
    /// `repo_view` is still being built: don't read it here.
    pub fn new(
        repo_view: Entity<RepoView>,
        workdir: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 8)
                .submit_on_enter(true)
                .placeholder("Ask the agent for a change")
        });
        let focus_handle = cx.focus_handle();
        let subs = vec![
            cx.subscribe_in(&input, window, |this, _, ev: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { shift: false, .. } = ev {
                    this.send(window, cx);
                }
            }),
            // Looking at the chat is seeing its "done".
            cx.on_focus_in(&focus_handle, window, |this, _, cx| this.acknowledge(cx)),
        ];
        let list = cx.new(|cx| MessageScrollerState::new(0, cx));
        let agent = terminal_config(cx).chat_agent();
        Self {
            repo_view: repo_view.downgrade(),
            focus_handle,
            input,
            list,
            transcript: Transcript::new(workdir.clone()),
            workdir,
            agent_name: agent.name.clone(),
            agent_command: agent.command().unwrap_or_default(),
            state: State::Idle,
            proc: None,
            session: None,
            pending: HashMap::new(),
            auth_methods: Vec::new(),
            queued: None,
            resume_session: None,
            generation: 0,
            done_unseen: false,
            clock: None,
            acp_usage: None,
            _reader: None,
            _subs: subs,
        }
    }

    /// The worktree the agent works in.
    pub fn workdir(&self) -> &PathBuf {
        &self.workdir
    }

    /// No agent started yet in this chat.
    pub fn is_idle(&self) -> bool {
        self.state == State::Idle
    }

    /// An agent process is up (starting, waiting or in a turn).
    pub fn is_running(&self) -> bool {
        matches!(self.state, State::Starting | State::Ready | State::Working)
    }

    /// A turn is running.
    pub fn is_working(&self) -> bool {
        self.state == State::Working
    }

    /// The agent's name ("Claude Code").
    /// "Needs you" while a permission waits, "done" after a turn ended
    /// out of sight; else nothing.
    pub fn attention(&self) -> Option<AlertKind> {
        if self.transcript.waiting_permission() {
            Some(AlertKind::NeedsYou)
        } else if self.done_unseen {
            Some(AlertKind::Finished)
        } else {
            None
        }
    }

    /// The user looked at the chat: forget the unseen "done".
    pub fn acknowledge(&mut self, cx: &mut Context<Self>) {
        if self.done_unseen {
            self.done_unseen = false;
            cx.notify();
        }
    }

    pub fn agent_name(&self) -> &str {
        &self.agent_name
    }

    /// Moves the clock to what the chat does now.
    fn sync_clock(&mut self) {
        let phase = if self.transcript.waiting_permission() {
            Phase::NeedsYou
        } else if self.state == State::Working {
            Phase::Working
        } else {
            Phase::Idle
        };
        if let Some(clock) = self.clock.as_mut() {
            clock.set_phase(phase, std::time::Instant::now());
        }
    }

    /// The running agent, for its usage (`crate::agent_usage`); `None`
    /// before it starts and after it stops.
    pub fn usage_details(&self) -> Option<ChatAgent> {
        if matches!(self.state, State::Idle | State::Stopped) {
            return None;
        }
        Some(ChatAgent {
            name: self.agent_name.clone(),
            command: self.agent_command.clone(),
            workdir: self.workdir.clone(),
            clock: self.clock.clone()?,
            session: self.session.clone(),
            acp: self.acp_usage.clone(),
        })
    }

    /// The chat as it would be resumed: only once a conversation exists.
    pub fn saved(&self, shown: bool) -> Option<crate::resume::SavedChat> {
        let session = self
            .session
            .clone()
            .or_else(|| self.resume_session.clone())?;
        Some(crate::resume::SavedChat {
            agent: self.agent_name.clone(),
            command: self.agent_command.clone(),
            workdir: self.workdir.clone(),
            session: Some(session),
            shown,
        })
    }

    /// Starts the saved chat's agent in its worktree and reopens its
    /// conversation when the agent can (`session/load`); else a new chat.
    pub fn resume(
        &mut self,
        saved: &crate::resume::SavedChat,
        repo_root: &std::path::Path,
        cx: &mut Context<Self>,
    ) {
        let cfg = terminal_config(cx);
        let command = cfg
            .chat_agents
            .iter()
            .find(|a| a.name == saved.agent)
            .and_then(|a| a.command())
            .unwrap_or_else(|| saved.command.clone());
        if !saved.agent.is_empty() {
            self.agent_name = saved.agent.clone();
        }
        if !command.trim().is_empty() {
            self.agent_command = command;
        }
        let workdir = crate::resume::start_dir(&saved.workdir, repo_root);
        let moved = self.workdir != workdir;
        self.workdir = workdir;
        self.reset(cx);
        if moved {
            cx.emit(ChatEvent::Workdir);
        }
        self.resume_session = saved.session.clone();
        self.start(cx);
    }

    /// Where the typing goes.
    pub fn input_focus(&self, cx: &App) -> FocusHandle {
        self.input.focus_handle(cx)
    }

    /// Starts the agent when none runs yet (the pane was shown).
    pub fn start_if_idle(&mut self, cx: &mut Context<Self>) {
        if self.state == State::Idle {
            self.start(cx);
        }
    }

    /// Moves the chat to `workdir`: a new chat there.
    pub fn set_workdir(&mut self, workdir: PathBuf, cx: &mut Context<Self>) {
        if self.workdir == workdir {
            return;
        }
        self.workdir = workdir;
        let running = self.state != State::Idle;
        self.reset(cx);
        cx.emit(ChatEvent::Workdir);
        if running {
            self.start(cx);
        }
    }

    fn set_agent(&mut self, name: String, command: String, cx: &mut Context<Self>) {
        let saved = name.clone();
        update_terminal_config(cx, |c| c.chat_agent = saved);
        self.agent_name = name;
        self.agent_command = command;
        self.new_chat(cx);
    }

    /// Stops the agent and starts it again with an empty chat.
    fn new_chat(&mut self, cx: &mut Context<Self>) {
        self.reset(cx);
        self.start(cx);
    }

    /// Stops the agent and clears the chat.
    fn reset(&mut self, cx: &mut Context<Self>) {
        self.generation += 1;
        self.proc = None;
        self._reader = None;
        self.session = None;
        self.pending.clear();
        self.queued = None;
        self.resume_session = None;
        self.transcript = Transcript::new(self.workdir.clone());
        self.state = State::Idle;
        self.clock = None;
        self.acp_usage = None;
        self.list.update(cx, |l, cx| l.reset(0, cx));
        cx.notify();
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        if self.proc.is_some() {
            return;
        }
        if self.agent_command.trim().is_empty() {
            self.note(
                "This agent has no command. Set one under chat_agents in terminal.json.",
                NoticeKind::Error,
                cx,
            );
            self.state = State::Stopped;
            return;
        }
        let (mut proc, mut rx) = match AgentProcess::spawn(&self.agent_command, &self.workdir) {
            Ok(p) => p,
            Err(err) => {
                self.note(
                    format!("Couldn't start {}: {err}", self.agent_name),
                    NoticeKind::Error,
                    cx,
                );
                self.state = State::Stopped;
                return;
            }
        };
        let id = proc.request("initialize", acp::initialize_params());
        self.pending.insert(id, Pending::Initialize);
        self.proc = Some(proc);
        self.state = State::Starting;
        self.clock = Some(AgentClock::new(std::time::Instant::now()));
        self.acp_usage = None;
        let generation = self.generation;
        self._reader = Some(cx.spawn(async move |this, cx| {
            while let Some(event) = rx.next().await {
                let alive = this.update(cx, |p, cx| {
                    if p.generation == generation {
                        p.on_event(event, cx);
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        }));
        cx.notify();
    }

    fn on_event(&mut self, event: ProcEvent, cx: &mut Context<Self>) {
        match event {
            ProcEvent::Message(Incoming::Response { id, result }) => {
                let Some(pending) = self.pending.remove(&id) else {
                    return;
                };
                self.on_response(pending, result, cx);
            }
            ProcEvent::Message(Incoming::Request { id, method, params }) => {
                if method == "session/request_permission" {
                    let change = self.transcript.add_permission(id, &params);
                    self.sync_list(change, cx);
                    let what = self.transcript.waiting_permission_title();
                    cx.emit(ChatEvent::Alert(AlertKind::NeedsYou, what));
                } else if let Some(proc) = &self.proc {
                    // fuji offers no file system or terminal of its own: the
                    // agent works on the worktree directly.
                    proc.send(acp::error_response(
                        &id,
                        acp::METHOD_NOT_FOUND,
                        "Not offered by Fuji",
                    ));
                }
            }
            ProcEvent::Message(Incoming::Notification { method, params }) => {
                if method != "session/update" {
                    return;
                }
                let ours = params.get("sessionId").and_then(Value::as_str);
                if ours.is_some() && ours != self.session.as_deref() {
                    return;
                }
                if let Some(update) = params.get("update") {
                    if let Some(usage) = AcpUsage::from_update(update) {
                        self.acp_usage = Some(usage);
                    }
                    if let Some(clock) = self.clock.as_mut() {
                        clock.progressed(std::time::Instant::now());
                    }
                    let change = self.transcript.apply_update(update);
                    self.sync_list(change, cx);
                }
            }
            ProcEvent::Exited { code, stderr } => {
                self.proc = None;
                self.session = None;
                self.pending.clear();
                let was_working = self.state == State::Working;
                self.state = State::Stopped;
                let _ = self.transcript.cancel_permissions();
                self.note(
                    exit_note(&self.agent_name, code, &stderr),
                    NoticeKind::Error,
                    cx,
                );
                if was_working {
                    self.list.update(cx, |l, cx| l.remeasure(cx));
                }
            }
        }
        self.sync_clock();
        cx.notify();
    }

    fn on_response(
        &mut self,
        pending: Pending,
        result: Result<Value, acp::RpcError>,
        cx: &mut Context<Self>,
    ) {
        match (pending, result) {
            (Pending::Initialize, Ok(result)) => {
                self.auth_methods = acp::auth_method_names(&result);
                match self.resume_session.take() {
                    Some(session) if acp::can_load_session(&result) => {
                        // Replayed updates carry this id: accept them.
                        self.session = Some(session.clone());
                        let params = acp::load_session_params(&session, &self.workdir);
                        if let Some(proc) = self.proc.as_mut() {
                            let id = proc.request("session/load", params);
                            self.pending.insert(id, Pending::LoadSession(session));
                        }
                    }
                    resumed => {
                        if resumed.is_some() {
                            self.note(
                                format!(
                                    "{} can't reopen its last chat, so this is a new one.",
                                    self.agent_name
                                ),
                                NoticeKind::Info,
                                cx,
                            );
                        }
                        self.new_session();
                    }
                }
            }
            (Pending::LoadSession(session), Ok(result)) => {
                self.session = Some(session);
                let (modes, mode) = acp::parse_modes(&result);
                if !modes.is_empty() {
                    self.transcript.modes = modes;
                }
                if mode.is_some() {
                    self.transcript.mode = mode;
                }
                self.state = State::Ready;
                self.note("Picked up the last chat.", NoticeKind::Info, cx);
                if let Some(text) = self.queued.take() {
                    self.prompt(text, cx);
                }
            }
            (Pending::LoadSession(_), Err(err)) => {
                self.session = None;
                self.note(
                    format!(
                        "{} couldn't reopen the last chat ({}), so this is a new one.",
                        self.agent_name, err.message
                    ),
                    NoticeKind::Info,
                    cx,
                );
                self.new_session();
            }
            (Pending::NewSession, Ok(result)) => match acp::parse_new_session(&result) {
                Some(session) => {
                    self.session = Some(session.id);
                    self.transcript.modes = session.modes;
                    self.transcript.mode = session.mode;
                    self.state = State::Ready;
                    if let Some(text) = self.queued.take() {
                        self.prompt(text, cx);
                    }
                }
                None => {
                    self.note("The agent gave no session.", NoticeKind::Error, cx);
                    self.state = State::Stopped;
                }
            },
            (Pending::NewSession, Err(err)) if err.code == acp::AUTH_REQUIRED => {
                self.queued = None;
                let offered = if self.auth_methods.is_empty() {
                    String::new()
                } else {
                    format!(" It offers: {}.", self.auth_methods.join(", "))
                };
                self.note(
                    format!(
                        "{} needs you to sign in first. Run it once in a terminal \
                         (for Claude Code: `claude`, then /login), then press New chat.{offered}",
                        self.agent_name
                    ),
                    NoticeKind::Error,
                    cx,
                );
                self.state = State::Stopped;
                self.proc = None;
            }
            (Pending::Prompt, Ok(result)) => {
                self.state = State::Ready;
                let note = acp::stop_reason_note(&result).map(str::to_string);
                if let Some(note) = &note {
                    self.note(note.clone(), NoticeKind::Info, cx);
                }
                if self.queued.is_none() {
                    self.done_unseen = true;
                    cx.emit(ChatEvent::Alert(AlertKind::Finished, note));
                }
                if let Some(text) = self.queued.take() {
                    self.prompt(text, cx);
                }
            }
            (Pending::SetMode(mode), Ok(_)) => {
                self.transcript.mode = Some(mode);
            }
            (pending, Err(err)) => {
                if matches!(pending, Pending::Prompt) {
                    self.state = State::Ready;
                }
                if matches!(pending, Pending::Initialize | Pending::NewSession) {
                    self.state = State::Stopped;
                    self.proc = None;
                }
                self.note(
                    format!("{}: {}", self.agent_name, err.message),
                    NoticeKind::Error,
                    cx,
                );
            }
        }
        cx.notify();
    }

    /// Asks the agent for a new session.
    fn new_session(&mut self) {
        let params = acp::new_session_params(&self.workdir);
        if let Some(proc) = self.proc.as_mut() {
            let id = proc.request("session/new", params);
            self.pending.insert(id, Pending::NewSession);
        }
    }

    /// Adds a notice row.
    fn note(&mut self, text: impl Into<String>, kind: NoticeKind, cx: &mut Context<Self>) {
        let change = self.transcript.notice(text, kind);
        self.sync_list(change, cx);
    }

    /// Tells the list what changed in the rows.
    fn sync_list(&mut self, change: Change, cx: &mut Context<Self>) {
        let rows = self.transcript.entries.len();
        self.list.update(cx, |l, cx| {
            let have = l.item_count();
            if rows > have {
                l.append(rows - have, cx);
            } else if rows < have {
                l.reset(rows, cx);
            }
            if let Change::Edited(i) = change {
                l.remeasure_items(i..i + 1, cx);
            }
        });
        cx.notify();
    }

    /// Sends `text` as if it was typed (a review comment from the live
    /// diff). While a turn runs it waits in the message box instead, after
    /// anything already typed there; returns whether it went now.
    pub fn send_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let typed = self.input.read(cx).value().to_string();
        if self.state == State::Working || self.queued.is_some() {
            let joined = if typed.trim().is_empty() {
                text.to_string()
            } else {
                format!("{}\n\n{text}", typed.trim_end())
            };
            self.input
                .update(cx, |i, cx| i.set_value(joined, window, cx));
            cx.notify();
            return false;
        }
        self.input.update(cx, |i, cx| i.set_value(text, window, cx));
        self.send(window, cx);
        // Whatever was typed before stays for the next message.
        if !typed.trim().is_empty() {
            self.input.update(cx, |i, cx| i.set_value(typed, window, cx));
        }
        true
    }

    /// Sends what was typed.
    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.input.read(cx).value().trim().to_string();
        if text.is_empty() || self.state == State::Working || self.queued.is_some() {
            return;
        }
        self.input.update(cx, |i, cx| i.set_value("", window, cx));
        self.send_message(text, cx);
    }

    /// Sends `text` as the user's message from another pane (Send to Agent
    /// in a pull request): shown in the chat, started or queued until the
    /// agent is ready. False while a turn runs or a message already waits.
    pub fn send_message(&mut self, text: String, cx: &mut Context<Self>) -> bool {
        let text = text.trim().to_string();
        if text.is_empty() || self.state == State::Working || self.queued.is_some() {
            return false;
        }
        let change = self.transcript.push(Entry::User(text.clone()));
        self.sync_list(change, cx);
        self.list.update(cx, |l, cx| l.scroll_to_end(cx));
        if self.state == State::Ready && self.session.is_some() {
            self.prompt(text, cx);
        } else {
            self.queued = Some(text);
            if self.proc.is_none() {
                self.start(cx);
            }
        }
        cx.notify();
        true
    }

    fn prompt(&mut self, text: String, cx: &mut Context<Self>) {
        let (Some(proc), Some(session)) = (self.proc.as_mut(), self.session.as_deref()) else {
            return;
        };
        let id = proc.request("session/prompt", acp::prompt_params(session, &text));
        self.pending.insert(id, Pending::Prompt);
        self.state = State::Working;
        if let Some(clock) = self.clock.as_mut() {
            // A new turn counts its quiet time from here.
            clock.progressed(std::time::Instant::now());
        }
        self.sync_clock();
        cx.notify();
    }

    /// Stops the running turn (and answers waiting permissions "cancelled").
    fn stop(&mut self, cx: &mut Context<Self>) {
        self.queued = None;
        let (Some(proc), Some(session)) = (self.proc.as_ref(), self.session.as_deref()) else {
            return;
        };
        proc.notify("session/cancel", acp::cancel_params(session));
        for (row, id) in self.transcript.cancel_permissions() {
            proc.send(acp::response(&id, acp::permission_result(None)));
            self.list
                .update(cx, |l, cx| l.remeasure_items(row..row + 1, cx));
        }
        cx.notify();
    }

    /// Answers the permission in row `row` with option `option`.
    fn answer(&mut self, row: usize, option: String, name: String, cx: &mut Context<Self>) {
        let Some(id) = self.transcript.answer_permission(row, &name) else {
            return;
        };
        if let Some(proc) = &self.proc {
            proc.send(acp::response(&id, acp::permission_result(Some(&option))));
        }
        self.list
            .update(cx, |l, cx| l.remeasure_items(row..row + 1, cx));
        cx.notify();
    }

    fn set_mode(&mut self, mode: String, cx: &mut Context<Self>) {
        let (Some(proc), Some(session)) = (self.proc.as_mut(), self.session.as_deref()) else {
            return;
        };
        let id = proc.request("session/set_mode", acp::set_mode_params(session, &mode));
        self.pending.insert(id, Pending::SetMode(mode));
        cx.notify();
    }

    fn render_header(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let this = cx.entity().downgrade();
        let (glyph, word) = self.state.label();

        let agents = terminal_config(cx).chat_agents;
        let current = self.agent_name.clone();
        let agent_menu = {
            let this = this.clone();
            Button::new("chat-agent")
                .ghost()
                .xsmall()
                .label(current.clone())
                .tooltip("Which agent to chat with")
                .dropdown_caret(true)
                .dropdown_menu(move |menu, _, _| {
                    // Dozens of agents: the menu scrolls.
                    let mut menu = menu.scrollable(true).max_h(px(420.));
                    for agent in &agents {
                        let t = this.clone();
                        let name = agent.name.clone();
                        let command = agent.command().unwrap_or_default();
                        menu = menu.item(
                            PopupMenuItem::new(agent.name.clone())
                                .checked(agent.name == current)
                                .on_click(move |_, _, cx| {
                                    let (name, command) = (name.clone(), command.clone());
                                    t.update(cx, |p, cx| p.set_agent(name, command, cx)).ok();
                                }),
                        );
                    }
                    menu
                })
        };

        let (worktrees, label) = match self.repo_view.upgrade() {
            Some(rv) => {
                let list = rv.read(cx).model().worktrees.clone();
                let label = crate::terminal::worktree_label(&list, &self.workdir);
                (list, label)
            }
            None => (Vec::new(), String::new()),
        };
        let workdir = self.workdir.clone();
        let worktree_menu = {
            let this = this.clone();
            Button::new("chat-worktree")
                .ghost()
                .xsmall()
                .icon(Icon::new(IconName::FolderGit2))
                .label(label)
                .tooltip("The worktree the agent works in")
                .dropdown_caret(true)
                .dropdown_menu(move |mut menu, _, _| {
                    for w in &worktrees {
                        let t = this.clone();
                        let path = w.path.clone();
                        let name = crate::terminal::worktree_label(&worktrees, &w.path);
                        menu = menu.item(
                            PopupMenuItem::new(name)
                                .checked(w.path == workdir)
                                .on_click(move |_, _, cx| {
                                    let path = path.clone();
                                    t.update(cx, |p, cx| p.set_workdir(path, cx)).ok();
                                }),
                        );
                    }
                    menu
                })
        };

        let modes = self.transcript.modes.clone();
        let mode = self.transcript.mode.clone();
        let mode_menu = (!modes.is_empty()).then(|| {
            let this = this.clone();
            let name = modes
                .iter()
                .find(|m| Some(&m.id) == mode.as_ref())
                .map(|m| m.name.clone())
                .unwrap_or_else(|| "Mode".into());
            Button::new("chat-mode")
                .ghost()
                .xsmall()
                .label(name)
                .tooltip("How much the agent may do without asking")
                .dropdown_caret(true)
                .dropdown_menu(move |mut menu, _, _| {
                    for m in &modes {
                        let t = this.clone();
                        let id = m.id.clone();
                        menu = menu.item(
                            PopupMenuItem::new(m.name.clone())
                                .checked(Some(&m.id) == mode.as_ref())
                                .on_click(move |_, _, cx| {
                                    let id = id.clone();
                                    t.update(cx, |p, cx| p.set_mode(id, cx)).ok();
                                }),
                        );
                    }
                    menu
                })
        });

        h_flex()
            .flex_none()
            .h(px(32.))
            .px(crate::theme::PAD_X)
            .gap_1()
            .bg(crate::theme::surface_chrome(cx))
            .border_b_1()
            .border_color(crate::theme::hairline(cx))
            .text_xs()
            .child(
                Icon::new(IconName::Bot)
                    .size(px(14.))
                    .text_color(crate::theme::accent(cx)),
            )
            .child(
                div()
                    .flex_none()
                    .pr_1()
                    .font_weight(gpui_kit::FontWeight::MEDIUM)
                    .child("Chat"),
            )
            .child(agent_menu)
            .child(div().min_w_0().overflow_hidden().child(worktree_menu))
            .children(mode_menu)
            .child(div().flex_1())
            .child(
                h_flex()
                    .flex_none()
                    .gap_1()
                    .text_color(if self.state == State::Working {
                        crate::theme::accent(cx)
                    } else {
                        muted
                    })
                    .child(glyph)
                    .child(word),
            )
            .child(
                Button::new("chat-new")
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(IconName::Plus))
                    .tooltip("New chat (stops the agent and starts it again)")
                    .on_click(cx.listener(|this, _, _, cx| this.new_chat(cx))),
            )
            .child(
                Button::new("chat-terminal")
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(IconName::Terminal))
                    .tooltip("Show the terminal in place of the chat")
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(ChatEvent::ShowTerminal))),
            )
            .into_any_element()
    }

    fn render_plan(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.transcript.plan.is_empty() {
            return None;
        }
        let muted = cx.theme().muted_foreground;
        let done = self
            .transcript
            .plan
            .iter()
            .filter(|p| p.status == PlanStatus::Done)
            .count();
        Some(
            v_flex()
                .id("chat-plan")
                .flex_none()
                .max_h(px(140.))
                .overflow_y_scroll()
                .px(crate::theme::PAD_X)
                .py_1()
                .gap_0p5()
                .border_t_1()
                .border_color(crate::theme::hairline(cx))
                .bg(crate::theme::surface_side(cx))
                .text_xs()
                .child(div().text_color(muted).child(format!(
                    "Plan · {done} of {} done",
                    self.transcript.plan.len()
                )))
                .children(self.transcript.plan.iter().map(|item| {
                    let glyph = match item.status {
                        PlanStatus::Pending => "○",
                        PlanStatus::InProgress => "◐",
                        PlanStatus::Done => "✓",
                    };
                    h_flex()
                        .gap_1p5()
                        .items_start()
                        .when(item.status == PlanStatus::Done, |d| {
                            d.text_color(muted).line_through()
                        })
                        .when(item.status == PlanStatus::InProgress, |d| {
                            d.font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        })
                        .child(div().flex_none().w(px(12.)).child(glyph))
                        .child(div().flex_1().min_w_0().child(item.text.clone()))
                }))
                .into_any_element(),
        )
    }

    fn render_composer(&self, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let working = self.state == State::Working;
        let hint = match (self.state, self.queued.is_some()) {
            (_, true) => "Sends once the agent is ready".to_string(),
            _ if self.transcript.waiting_permission() => {
                "The agent waits for your answer above".to_string()
            }
            (State::Working, _) => "The agent is working; Stop ends its turn".to_string(),
            _ => "Enter sends · Shift+Enter adds a line".to_string(),
        };
        v_flex()
            .flex_none()
            .p_2()
            .gap_1()
            .border_t_1()
            .border_color(crate::theme::hairline(cx))
            .bg(crate::theme::surface_chrome(cx))
            .child(
                Textarea::new(&self.input)
                    .aria_label("Message to the agent")
                    .small(),
            )
            .child(
                h_flex()
                    .gap_2()
                    .text_xs()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_color(muted)
                            .child(hint),
                    )
                    .when_some(self.usage_text(cx), |d, text| {
                        d.child(
                            div()
                                .id("chat-usage")
                                .flex_none()
                                .text_color(muted)
                                .child(text)
                                .tooltip(|window, cx| {
                                    gpui_kit::component::tooltip::Tooltip::new(
                                        "This chat's context window, the cost the agent reported, \
                                         and the tokens in its session log",
                                    )
                                    .build(window, cx)
                                }),
                        )
                    })
                    .child(if working {
                        Button::new("chat-stop")
                            .outline()
                            .xsmall()
                            .icon(Icon::new(IconName::Square))
                            .label("Stop")
                            .on_click(cx.listener(|this, _, _, cx| this.stop(cx)))
                    } else {
                        Button::new("chat-send")
                            .primary()
                            .xsmall()
                            .icon(Icon::new(IconName::ArrowUp))
                            .label("Send")
                            .disabled(self.queued.is_some())
                            .on_click(cx.listener(|this, _, window, cx| this.send(window, cx)))
                    }),
            )
            .into_any_element()
    }
}

impl AgentChatPane {
    /// `ctx 53k/200k · $0.05 · 1.2M tok`, from what the agent reported and
    /// its session log; `None` when nothing is known.
    fn usage_text(&self, cx: &App) -> Option<String> {
        use crate::agent_usage::{fmt_cost, fmt_tokens};
        let mut parts = Vec::new();
        if let Some(u) = &self.acp_usage {
            if u.size > 0 {
                parts.push(format!("ctx {}/{}", fmt_tokens(u.used), fmt_tokens(u.size)));
            }
            if let Some((amount, currency)) = &u.cost {
                parts.push(fmt_cost(*amount, currency));
            }
        }
        let repo = self.repo_view.upgrade()?;
        let key = crate::agent_usage::key(
            &repo.read(cx).repo().workdir,
            crate::agent_alerts::AgentTarget::Chat,
        );
        if let Some(row) = crate::agent_usage::row(cx, &key)
            && let Some(usage) = row.usage()
        {
            parts.push(format!("{} tok", fmt_tokens(usage.total())));
        }
        (!parts.is_empty()).then(|| parts.join(" · "))
    }
}

/// Why the agent stopped, with a way forward for the usual causes.
fn exit_note(agent: &str, code: Option<i32>, stderr: &str) -> String {
    let lower = stderr.to_ascii_lowercase();
    let mut note = if code == Some(127)
        || lower.contains("command not found")
        || lower.contains("not recognized as")
    {
        format!(
            "Couldn't run {agent}: its command wasn't found. Agents that start through npx \
             need Node.js and through uvx need uv; the others need their own CLI installed \
             and on PATH. Commands are under chat_agents in terminal.json."
        )
    } else {
        match code {
            Some(0) => format!("{agent} stopped."),
            Some(c) => format!("{agent} stopped (exit code {c})."),
            None => format!("{agent} stopped."),
        }
    };
    let tail: Vec<&str> = stderr.lines().rev().take(4).collect();
    if !tail.is_empty() && code != Some(0) {
        note.push('\n');
        for line in tail.into_iter().rev() {
            note.push('\n');
            note.push_str(line);
        }
    }
    note
}

/// The icon for a kind of tool call.
fn tool_icon(kind: ToolKind) -> IconName {
    match kind {
        ToolKind::Read => IconName::FileText,
        ToolKind::Edit => IconName::Pencil,
        ToolKind::Delete => IconName::Trash,
        ToolKind::Move => IconName::Files,
        ToolKind::Search => IconName::Search,
        ToolKind::Execute => IconName::Terminal,
        ToolKind::Think => IconName::Sparkles,
        ToolKind::Fetch => IconName::Globe,
        ToolKind::Other => IconName::Bot,
    }
}

fn tool_status(status: ToolStatus) -> &'static str {
    match status {
        ToolStatus::Pending => "○",
        ToolStatus::Running => "◐",
        ToolStatus::Done => "✓",
        ToolStatus::Failed => "✕",
    }
}

/// The first `lines` lines of `text`, with a marker when there were more.
fn head(text: &str, lines: usize) -> String {
    let mut out: Vec<&str> = text.lines().take(lines).collect();
    if text.lines().count() > lines {
        out.push("…");
    }
    out.join("\n")
}

/// One row of the chat.
fn render_entry(
    pane: &WeakEntity<AgentChatPane>,
    generation: u64,
    row: usize,
    entry: &Entry,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let muted = theme.muted_foreground;
    let body = match entry {
        Entry::User(text) => h_flex()
            .justify_end()
            .child(
                div()
                    .max_w(relative(0.85))
                    .px_3()
                    .py_1p5()
                    .rounded_lg()
                    .bg(theme.secondary)
                    .text_sm()
                    .child(text.clone()),
            )
            .into_any_element(),
        Entry::Agent(text) => div()
            .text_sm()
            .child(
                TextView::markdown(
                    SharedString::from(format!("chat-md-{generation}-{row}")),
                    text.clone(),
                )
                .selectable(true),
            )
            .into_any_element(),
        Entry::Thought(text) => h_flex()
            .items_start()
            .gap_1p5()
            .text_xs()
            .text_color(muted)
            .italic()
            .child(Icon::new(IconName::Sparkles).size(px(12.)).flex_none())
            .child(div().flex_1().min_w_0().child(head(text, 6)))
            .into_any_element(),
        Entry::Tool(call) => {
            let writes = call.kind.writes();
            let accent = crate::theme::accent(cx);
            let paths = call.paths.iter().enumerate().map(|(i, path)| {
                let p = pane.clone();
                let rel = path.clone();
                div()
                    .id(("chat-path", row * 64 + i))
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .when(writes, |d| {
                        d.text_color(accent)
                            .cursor_pointer()
                            .hover(|s| s.underline())
                            .on_click(move |_, _, cx| {
                                let rel = rel.clone();
                                p.update(cx, |_, cx| cx.emit(ChatEvent::Reveal(rel))).ok();
                            })
                    })
                    .child(path.clone())
            });
            let failed = call.status == ToolStatus::Failed;
            v_flex()
                .gap_0p5()
                .px_2()
                .py_1()
                .rounded_md()
                .border_1()
                .border_color(crate::theme::hairline(cx))
                .bg(crate::theme::surface_side(cx))
                .text_xs()
                .child(
                    h_flex()
                        .gap_1p5()
                        .child(
                            Icon::new(tool_icon(call.kind))
                                .size(px(12.))
                                .text_color(muted)
                                .flex_none(),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .child(call.title.clone()),
                        )
                        .when(call.added + call.removed > 0, |d| {
                            d.child(
                                div()
                                    .flex_none()
                                    .text_color(crate::theme::added(cx))
                                    .child(format!("+{}", call.added)),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .text_color(crate::theme::removed(cx))
                                    .child(format!("−{}", call.removed)),
                            )
                        })
                        .child(
                            h_flex()
                                .flex_none()
                                .gap_1()
                                .text_color(if failed { theme.danger } else { muted })
                                .child(tool_status(call.status))
                                .child(call.status.label()),
                        ),
                )
                .when(!call.paths.is_empty(), |d| {
                    d.child(v_flex().pl(px(18.)).children(paths))
                })
                .when(!call.output.trim().is_empty(), |d| {
                    d.child(
                        div()
                            .pl(px(18.))
                            .font_family(theme.mono_font_family.clone())
                            .text_color(muted)
                            .child(head(call.output.trim_end(), 8)),
                    )
                })
                .into_any_element()
        }
        Entry::Permission(perm) => {
            let accent = crate::theme::accent(cx);
            let buttons = perm.options.iter().enumerate().map(|(i, option)| {
                let p = pane.clone();
                let id = option.id.clone();
                let name = option.name.clone();
                let button = Button::new(("chat-perm", row * 16 + i))
                    .xsmall()
                    .label(option.name.clone())
                    .on_click(move |_, _, cx| {
                        let (id, name) = (id.clone(), name.clone());
                        p.update(cx, |pane, cx| pane.answer(row, id, name, cx)).ok();
                    });
                match option.kind {
                    PermissionKind::AllowOnce => button.primary(),
                    k if k.allows() => button.outline(),
                    _ => button.ghost(),
                }
            });
            v_flex()
                .gap_1p5()
                .px_2()
                .py_1p5()
                .rounded_md()
                .border_1()
                .border_color(if perm.answer.is_none() {
                    accent
                } else {
                    crate::theme::hairline(cx)
                })
                .text_xs()
                .child(
                    h_flex()
                        .gap_1p5()
                        .child(
                            Icon::new(IconName::CircleAlert)
                                .size(px(12.))
                                .text_color(accent)
                                .flex_none(),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .font_weight(gpui_kit::FontWeight::MEDIUM)
                                .child(format!("May the agent: {}?", perm.title)),
                        ),
                )
                .map(|d| match &perm.answer {
                    None => d.child(h_flex().flex_wrap().gap_1().children(buttons)),
                    Some(answer) => d.child(
                        div()
                            .text_color(muted)
                            .child(format!("You answered: {answer}")),
                    ),
                })
                .into_any_element()
        }
        Entry::Notice { text, kind } => match kind {
            NoticeKind::Info => div()
                .text_xs()
                .text_color(muted)
                .child(text.clone())
                .into_any_element(),
            NoticeKind::Error => h_flex()
                .items_start()
                .gap_1p5()
                .px_2()
                .py_1()
                .rounded_md()
                .border_1()
                .border_color(theme.danger)
                .text_xs()
                .child(
                    Icon::new(IconName::TriangleAlert)
                        .size(px(12.))
                        .text_color(theme.danger)
                        .flex_none(),
                )
                .child(div().flex_1().min_w_0().child(text.clone()))
                .into_any_element(),
        },
    };
    div().py_0p5().child(body).into_any_element()
}

impl Focusable for AgentChatPane {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.input.focus_handle(cx)
    }
}

impl Render for AgentChatPane {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_clock();
        let header = self.render_header(cx);
        let body = if self.transcript.entries.is_empty() {
            let (title, hint) = match self.state {
                State::Starting => (
                    format!("Starting {}…", self.agent_name),
                    "The first start can take a minute while npx fetches the adapter.",
                ),
                _ => (
                    format!("Chat with {}", self.agent_name),
                    "Ask for a change. The agent edits this worktree, and the live diff \
                     beside the chat shows each edit as it lands.",
                ),
            };
            crate::ui::empty_state(IconName::Bot, title, Some(hint.into()), cx).into_any_element()
        } else {
            let pane = cx.entity().downgrade();
            let generation = self.generation;
            MessageScroller::new("chat-rows", self.list.clone(), move |row, _, cx| {
                let Some(this) = pane.upgrade() else {
                    return div().into_any_element();
                };
                let entry = this.read(cx).transcript.entries.get(row).cloned();
                match entry {
                    Some(entry) => render_entry(&pane, generation, row, &entry, cx),
                    None => div().into_any_element(),
                }
            })
            // The list's own gap between rows is for long chats of bubbles;
            // tool rows read better close together.
            .with_row_style(StyleRefinement::default().pb(px(6.)))
            .into_any_element()
        };
        let plan = self.render_plan(cx);
        let composer = self.render_composer(cx);
        v_flex()
            .key_context("AgentChat")
            .track_focus(&self.focus_handle)
            .size_full()
            .bg(cx.theme().background)
            .child(header)
            .child(div().flex_1().min_h_0().child(body))
            .children(plan)
            .child(composer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exit_notes_explain_the_usual_causes() {
        let missing = exit_note("Gemini CLI", Some(127), "zsh: command not found: gemini");
        assert!(missing.starts_with("Couldn't run Gemini CLI"));
        assert!(missing.ends_with("zsh: command not found: gemini"));
        assert_eq!(exit_note("Codex", Some(0), "bye"), "Codex stopped.");
        let crashed = exit_note("Codex", Some(1), "a\nb\nc\nd\ne");
        assert!(crashed.starts_with("Codex stopped (exit code 1)."));
        assert!(crashed.ends_with("b\nc\nd\ne"));
        assert!(!crashed.contains("\na\n"));
    }

    #[test]
    fn heads_and_labels() {
        assert_eq!(head("a\nb\nc", 2), "a\nb\n…");
        assert_eq!(head("a", 2), "a");
        assert_eq!(State::Working.label(), ("◐", "Working"));
        assert_eq!(tool_status(ToolStatus::Failed), "✕");
    }
}
