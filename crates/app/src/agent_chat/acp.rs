//! The Agent Client Protocol (ACP) as the chat pane speaks it: JSON-RPC 2.0,
//! one message per line, over the agent's stdin and stdout. Fuji is the
//! client; the agent (Claude Code through its ACP adapter, Codex, Gemini
//! CLI, ...) is the server. Protocol version 1.
//!
//! Only what the pane needs: `initialize`, `session/new`, `session/prompt`,
//! `session/cancel`, `session/set_mode`, the `session/update` notifications
//! and the agent's `session/request_permission` request. Fuji tells the
//! agent it can neither read files nor run terminals for it, so the agent
//! does both itself, in the worktree, where the live diff sees the edits.
//!
//! [`Transcript`] turns the updates into the rows the pane shows. All of
//! this is plain data and unit-tested; the process lives in `client.rs`.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

/// The ACP version fuji speaks.
pub const PROTOCOL_VERSION: u64 = 1;
/// The error code an agent answers with when it needs a sign-in first.
pub const AUTH_REQUIRED: i64 = -32000;
/// JSON-RPC "method not found".
pub const METHOD_NOT_FOUND: i64 = -32601;

/// An error answer to one of fuji's requests.
#[derive(Debug, Clone, PartialEq)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
}

/// One line from the agent.
#[derive(Debug, Clone, PartialEq)]
pub enum Incoming {
    /// The answer to fuji's request `id`.
    Response {
        id: u64,
        result: Result<Value, RpcError>,
    },
    /// The agent asks fuji something (a permission).
    Request {
        id: Value,
        method: String,
        params: Value,
    },
    /// The agent tells fuji something (`session/update`).
    Notification { method: String, params: Value },
}

/// A line of the agent's stdout; anything that isn't a JSON-RPC message
/// (a shell's greeting, a stray log line) is `None` and skipped.
pub fn parse_line(line: &str) -> Option<Incoming> {
    let line = line.trim();
    if !line.starts_with('{') {
        return None;
    }
    let v: Value = serde_json::from_str(line).ok()?;
    let obj = v.as_object()?;
    let id = obj.get("id").filter(|id| !id.is_null());
    match (obj.get("method").and_then(Value::as_str), id) {
        (Some(method), Some(id)) => Some(Incoming::Request {
            id: id.clone(),
            method: method.to_string(),
            params: obj.get("params").cloned().unwrap_or(Value::Null),
        }),
        (Some(method), None) => Some(Incoming::Notification {
            method: method.to_string(),
            params: obj.get("params").cloned().unwrap_or(Value::Null),
        }),
        (None, Some(id)) => {
            let id = id.as_u64()?;
            let result = match obj.get("error") {
                Some(e) => Err(RpcError {
                    code: e.get("code").and_then(Value::as_i64).unwrap_or(0),
                    message: e
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("Unknown error")
                        .to_string(),
                }),
                None => Ok(obj.get("result").cloned().unwrap_or(Value::Null)),
            };
            Some(Incoming::Response { id, result })
        }
        (None, None) => None,
    }
}

pub fn request(id: u64, method: &str, params: Value) -> String {
    json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string()
}

pub fn notification(method: &str, params: Value) -> String {
    json!({"jsonrpc": "2.0", "method": method, "params": params}).to_string()
}

pub fn response(id: &Value, result: Value) -> String {
    json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string()
}

pub fn error_response(id: &Value, code: i64, message: &str) -> String {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}}).to_string()
}

pub fn initialize_params() -> Value {
    json!({
        "protocolVersion": PROTOCOL_VERSION,
        "clientCapabilities": {
            "fs": {"readTextFile": false, "writeTextFile": false},
            "terminal": false,
        },
        "clientInfo": {"name": "fuji", "title": "Fuji", "version": env!("CARGO_PKG_VERSION")},
    })
}

pub fn new_session_params(cwd: &Path) -> Value {
    json!({"cwd": cwd.display().to_string(), "mcpServers": []})
}

/// `session/load`: reopens an earlier conversation (the agent replays it
/// as `session/update`s before answering).
pub fn load_session_params(session: &str, cwd: &Path) -> Value {
    json!({"sessionId": session, "cwd": cwd.display().to_string(), "mcpServers": []})
}

/// Whether the agent said in `initialize` that it can reopen a session.
pub fn can_load_session(initialize_result: &Value) -> bool {
    initialize_result
        .get("agentCapabilities")
        .and_then(|c| c.get("loadSession"))
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

/// The modes in a `session/new` or `session/load` answer.
pub fn parse_modes(result: &Value) -> (Vec<Mode>, Option<String>) {
    let modes_obj = result.get("modes");
    let modes = modes_obj
        .and_then(|m| m.get("availableModes"))
        .and_then(Value::as_array)
        .map(|list| list.iter().filter_map(parse_mode).collect())
        .unwrap_or_default();
    let mode = modes_obj
        .and_then(|m| m.get("currentModeId"))
        .and_then(Value::as_str)
        .map(str::to_string);
    (modes, mode)
}

pub fn prompt_params(session: &str, text: &str) -> Value {
    json!({"sessionId": session, "prompt": [{"type": "text", "text": text}]})
}

pub fn cancel_params(session: &str) -> Value {
    json!({"sessionId": session})
}

pub fn set_mode_params(session: &str, mode: &str) -> Value {
    json!({"sessionId": session, "modeId": mode})
}

/// The answer to `session/request_permission`: the option picked, or
/// cancelled (the turn was stopped).
pub fn permission_result(option: Option<&str>) -> Value {
    match option {
        Some(id) => json!({"outcome": {"outcome": "selected", "optionId": id}}),
        None => json!({"outcome": {"outcome": "cancelled"}}),
    }
}

/// What `session/new` answered: the session and its modes, if any.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct NewSession {
    pub id: String,
    pub modes: Vec<Mode>,
    pub mode: Option<String>,
}

pub fn parse_new_session(result: &Value) -> Option<NewSession> {
    let id = result.get("sessionId")?.as_str()?.to_string();
    let (modes, mode) = parse_modes(result);
    Some(NewSession { id, modes, mode })
}

fn parse_mode(v: &Value) -> Option<Mode> {
    Some(Mode {
        id: v.get("id")?.as_str()?.to_string(),
        name: v
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
    })
}

/// The names of the sign-in methods `initialize` offered.
pub fn auth_method_names(result: &Value) -> Vec<String> {
    result
        .get("authMethods")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(|m| m.get("name").and_then(Value::as_str))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// Why a turn ended, in words (`None` for a normal end).
pub fn stop_reason_note(result: &Value) -> Option<&'static str> {
    match result.get("stopReason").and_then(Value::as_str)? {
        "max_tokens" => Some("The agent stopped: it reached its token limit."),
        "max_turn_requests" => Some("The agent stopped: it reached its limit of steps."),
        "refusal" => Some("The agent declined to go on."),
        "cancelled" => Some("Stopped."),
        _ => None,
    }
}

/// A session mode (Claude Code: Default, Accept Edits, Plan, ...).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mode {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolKind {
    Read,
    Edit,
    Delete,
    Move,
    Search,
    Execute,
    Think,
    Fetch,
    Other,
}

impl ToolKind {
    fn parse(s: &str) -> Self {
        match s {
            "read" => Self::Read,
            "edit" => Self::Edit,
            "delete" => Self::Delete,
            "move" => Self::Move,
            "search" => Self::Search,
            "execute" => Self::Execute,
            "think" => Self::Think,
            "fetch" => Self::Fetch,
            _ => Self::Other,
        }
    }

    /// Whether the tool changes files (its rows link to the live diff).
    pub fn writes(self) -> bool {
        matches!(self, Self::Edit | Self::Delete | Self::Move)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolStatus {
    Pending,
    Running,
    Done,
    Failed,
}

impl ToolStatus {
    fn parse(s: &str) -> Self {
        match s {
            "in_progress" => Self::Running,
            "completed" => Self::Done,
            "failed" => Self::Failed,
            _ => Self::Pending,
        }
    }

    /// The word that goes with the status (never colour alone).
    pub fn label(self) -> &'static str {
        match self {
            Self::Pending => "Waiting",
            Self::Running => "Running",
            Self::Done => "Done",
            Self::Failed => "Failed",
        }
    }
}

/// One tool call of the agent: a file read, an edit, a command.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolCall {
    pub id: String,
    pub title: String,
    pub kind: ToolKind,
    pub status: ToolStatus,
    /// Files it touched, relative to the worktree when inside it.
    pub paths: Vec<String>,
    /// What it printed (text content), trimmed to [`MAX_OUTPUT`].
    pub output: String,
    /// Lines its edits added and removed.
    pub added: usize,
    pub removed: usize,
}

/// Most of a tool's output kept for the transcript.
pub const MAX_OUTPUT: usize = 4000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionKind {
    AllowOnce,
    AllowAlways,
    RejectOnce,
    RejectAlways,
}

impl PermissionKind {
    fn parse(s: &str) -> Self {
        match s {
            "allow_always" => Self::AllowAlways,
            "reject_once" => Self::RejectOnce,
            "reject_always" => Self::RejectAlways,
            _ => Self::AllowOnce,
        }
    }

    pub fn allows(self) -> bool {
        matches!(self, Self::AllowOnce | Self::AllowAlways)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PermissionOption {
    pub id: String,
    pub name: String,
    pub kind: PermissionKind,
}

/// The agent waits for a yes or no before a tool runs.
#[derive(Debug, Clone, PartialEq)]
pub struct Permission {
    /// The JSON-RPC id to answer.
    pub request_id: Value,
    pub title: String,
    pub options: Vec<PermissionOption>,
    /// The option picked (its name), or "Cancelled"; `None` while it waits.
    pub answer: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeKind {
    Info,
    Error,
}

/// One row of the chat.
#[derive(Debug, Clone, PartialEq)]
pub enum Entry {
    User(String),
    Agent(String),
    Thought(String),
    Tool(ToolCall),
    Permission(Permission),
    Notice { text: String, kind: NoticeKind },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanStatus {
    Pending,
    InProgress,
    Done,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PlanItem {
    pub text: String,
    pub status: PlanStatus,
}

/// What an update did to the rows, so the list can measure just that.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    /// Nothing the rows show.
    None,
    /// Row `n` changed.
    Edited(usize),
    /// A row was added at the end.
    Appended,
    /// Something outside the rows (plan, mode) changed.
    Other,
}

/// The chat so far, built from what fuji sent and the agent's updates.
#[derive(Debug, Clone, Default)]
pub struct Transcript {
    /// Paths are shown relative to this.
    pub root: PathBuf,
    pub entries: Vec<Entry>,
    pub plan: Vec<PlanItem>,
    pub modes: Vec<Mode>,
    pub mode: Option<String>,
    /// The agent's slash commands (names without the slash).
    pub commands: Vec<String>,
    /// The message id the last chunk belonged to.
    last_message: Option<String>,
}

impl Transcript {
    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            ..Self::default()
        }
    }

    pub fn push(&mut self, entry: Entry) -> Change {
        self.entries.push(entry);
        self.last_message = None;
        Change::Appended
    }

    pub fn notice(&mut self, text: impl Into<String>, kind: NoticeKind) -> Change {
        self.push(Entry::Notice {
            text: text.into(),
            kind,
        })
    }

    /// Whether a permission still waits for an answer.
    pub fn waiting_permission(&self) -> bool {
        self.entries
            .iter()
            .any(|e| matches!(e, Entry::Permission(p) if p.answer.is_none()))
    }

    /// Applies the `update` of a `session/update` notification.
    pub fn apply_update(&mut self, update: &Value) -> Change {
        let Some(kind) = update.get("sessionUpdate").and_then(Value::as_str) else {
            return Change::None;
        };
        match kind {
            "agent_message_chunk" | "agent_thought_chunk" | "user_message_chunk" => {
                let text = update.get("content").map(content_text).unwrap_or_default();
                let id = update
                    .get("messageId")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                self.append_chunk(kind, text, id)
            }
            "tool_call" => {
                let mut call = ToolCall {
                    id: str_field(update, "toolCallId"),
                    title: str_field(update, "title"),
                    kind: ToolKind::Other,
                    status: ToolStatus::Pending,
                    paths: Vec::new(),
                    output: String::new(),
                    added: 0,
                    removed: 0,
                };
                self.merge_tool(&mut call, update);
                if let Some(i) = self.tool_index(&call.id) {
                    // A repeated tool_call replaces the row.
                    self.entries[i] = Entry::Tool(call);
                    return Change::Edited(i);
                }
                self.push(Entry::Tool(call))
            }
            "tool_call_update" => {
                let id = str_field(update, "toolCallId");
                let Some(i) = self.tool_index(&id) else {
                    // An update for a call we never saw: show it anyway.
                    let mut call = ToolCall {
                        id,
                        title: String::new(),
                        kind: ToolKind::Other,
                        status: ToolStatus::Pending,
                        paths: Vec::new(),
                        output: String::new(),
                        added: 0,
                        removed: 0,
                    };
                    self.merge_tool(&mut call, update);
                    return self.push(Entry::Tool(call));
                };
                let Entry::Tool(mut call) = self.entries[i].clone() else {
                    return Change::None;
                };
                self.merge_tool(&mut call, update);
                self.entries[i] = Entry::Tool(call);
                Change::Edited(i)
            }
            "plan" => {
                self.plan = update
                    .get("entries")
                    .and_then(Value::as_array)
                    .map(|list| {
                        list.iter()
                            .map(|e| PlanItem {
                                text: str_field(e, "content"),
                                status: match e.get("status").and_then(Value::as_str) {
                                    Some("in_progress") => PlanStatus::InProgress,
                                    Some("completed") => PlanStatus::Done,
                                    _ => PlanStatus::Pending,
                                },
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                Change::Other
            }
            "plan_removed" => {
                self.plan.clear();
                Change::Other
            }
            "current_mode_update" => {
                self.mode = update
                    .get("currentModeId")
                    .or_else(|| update.get("modeId"))
                    .and_then(Value::as_str)
                    .map(str::to_string);
                Change::Other
            }
            "available_commands_update" => {
                self.commands = update
                    .get("availableCommands")
                    .and_then(Value::as_array)
                    .map(|list| {
                        list.iter()
                            .filter_map(|c| c.get("name").and_then(Value::as_str))
                            .map(str::to_string)
                            .collect()
                    })
                    .unwrap_or_default();
                Change::Other
            }
            _ => Change::None,
        }
    }

    /// The agent's `session/request_permission`: updates the tool it is
    /// about and adds a row with the choices.
    pub fn add_permission(&mut self, request_id: Value, params: &Value) -> Change {
        let tool = params.get("toolCall").cloned().unwrap_or(Value::Null);
        let id = str_field(&tool, "toolCallId");
        let mut title = str_field(&tool, "title");
        if let Some(i) = self.tool_index(&id)
            && let Entry::Tool(mut call) = self.entries[i].clone()
        {
            self.merge_tool(&mut call, &tool);
            if title.is_empty() {
                title = call.title.clone();
            }
            self.entries[i] = Entry::Tool(call);
        }
        if title.is_empty() {
            title = "Run a tool".into();
        }
        let options = params
            .get("options")
            .and_then(Value::as_array)
            .map(|list| {
                list.iter()
                    .map(|o| PermissionOption {
                        id: str_field(o, "optionId"),
                        name: str_field(o, "name"),
                        kind: PermissionKind::parse(
                            o.get("kind").and_then(Value::as_str).unwrap_or_default(),
                        ),
                    })
                    .filter(|o| !o.id.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        self.push(Entry::Permission(Permission {
            request_id,
            title,
            options,
            answer: None,
        }))
    }

    /// What the newest waiting permission asks about.
    pub fn waiting_permission_title(&self) -> Option<String> {
        self.entries.iter().rev().find_map(|e| match e {
            Entry::Permission(p) if p.answer.is_none() => Some(p.title.clone()),
            _ => None,
        })
    }

    /// Records the answer to the permission in row `index`; returns its
    /// request id when it was still waiting.
    pub fn answer_permission(&mut self, index: usize, answer: &str) -> Option<Value> {
        match self.entries.get_mut(index) {
            Some(Entry::Permission(p)) if p.answer.is_none() => {
                p.answer = Some(answer.to_string());
                Some(p.request_id.clone())
            }
            _ => None,
        }
    }

    /// Marks every waiting permission cancelled (the turn was stopped);
    /// returns their request ids and rows.
    pub fn cancel_permissions(&mut self) -> Vec<(usize, Value)> {
        let mut out = Vec::new();
        for (i, e) in self.entries.iter_mut().enumerate() {
            if let Entry::Permission(p) = e
                && p.answer.is_none()
            {
                p.answer = Some("Cancelled".into());
                out.push((i, p.request_id.clone()));
            }
        }
        out
    }

    fn append_chunk(&mut self, kind: &str, text: String, id: Option<String>) -> Change {
        if text.is_empty() {
            return Change::None;
        }
        let same_message = id.is_none() || id == self.last_message;
        if same_message && let Some(last) = self.entries.last_mut() {
            let buf = match (kind, last) {
                ("agent_message_chunk", Entry::Agent(t))
                | ("agent_thought_chunk", Entry::Thought(t))
                | ("user_message_chunk", Entry::User(t)) => Some(t),
                _ => None,
            };
            if let Some(buf) = buf {
                buf.push_str(&text);
                if id.is_some() {
                    self.last_message = id;
                }
                return Change::Edited(self.entries.len() - 1);
            }
        }
        let entry = match kind {
            "agent_message_chunk" => Entry::Agent(text),
            "agent_thought_chunk" => Entry::Thought(text),
            _ => Entry::User(text),
        };
        self.entries.push(entry);
        self.last_message = id;
        Change::Appended
    }

    fn tool_index(&self, id: &str) -> Option<usize> {
        if id.is_empty() {
            return None;
        }
        self.entries
            .iter()
            .rposition(|e| matches!(e, Entry::Tool(t) if t.id == id))
    }

    /// Copies what `v` (a ToolCall or ToolCallUpdate) sets into `call`.
    fn merge_tool(&self, call: &mut ToolCall, v: &Value) {
        if let Some(t) = v.get("title").and_then(Value::as_str)
            && !t.is_empty()
        {
            call.title = t.to_string();
        }
        if let Some(k) = v.get("kind").and_then(Value::as_str) {
            call.kind = ToolKind::parse(k);
        }
        if let Some(s) = v.get("status").and_then(Value::as_str) {
            call.status = ToolStatus::parse(s);
        }
        if let Some(locations) = v.get("locations").and_then(Value::as_array) {
            for loc in locations {
                if let Some(p) = loc.get("path").and_then(Value::as_str) {
                    self.add_path(call, p);
                }
            }
        }
        if let Some(content) = v.get("content").and_then(Value::as_array) {
            // `content` replaces what the call showed before.
            let mut output = String::new();
            let (mut added, mut removed) = (0, 0);
            for c in content {
                match c.get("type").and_then(Value::as_str) {
                    Some("diff") => {
                        if let Some(p) = c.get("path").and_then(Value::as_str) {
                            self.add_path(call, p);
                        }
                        let old = c.get("oldText").and_then(Value::as_str).unwrap_or("");
                        let new = c.get("newText").and_then(Value::as_str).unwrap_or("");
                        let (a, r) = line_delta(old, new);
                        added += a;
                        removed += r;
                    }
                    Some("content") => {
                        let text = c.get("content").map(content_text).unwrap_or_default();
                        if !text.is_empty() {
                            if !output.is_empty() {
                                output.push('\n');
                            }
                            output.push_str(&text);
                        }
                    }
                    _ => {}
                }
            }
            if added + removed > 0 {
                call.added = added;
                call.removed = removed;
            }
            call.output = clip(&output, MAX_OUTPUT);
        }
        if call.title.is_empty() {
            call.title = match call.paths.first() {
                Some(p) => p.clone(),
                None => "Tool".into(),
            };
        }
    }

    fn add_path(&self, call: &mut ToolCall, path: &str) {
        let shown = relative_to(&self.root, path);
        if !call.paths.contains(&shown) {
            call.paths.push(shown);
        }
    }
}

fn str_field(v: &Value, key: &str) -> String {
    v.get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

/// The text of a content block; other kinds get a short stand-in.
pub fn content_text(block: &Value) -> String {
    match block.get("type").and_then(Value::as_str) {
        Some("text") => str_field(block, "text"),
        Some("image") => "[image]".into(),
        Some("audio") => "[audio]".into(),
        Some("resource_link") => {
            let name = str_field(block, "name");
            if name.is_empty() {
                str_field(block, "uri")
            } else {
                name
            }
        }
        Some("resource") => block
            .get("resource")
            .and_then(|r| r.get("text"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        _ => String::new(),
    }
}

/// `path` relative to `root` (with `/`), or as given when outside it.
pub fn relative_to(root: &Path, path: &str) -> String {
    let p = Path::new(path);
    match p.strip_prefix(root) {
        Ok(rel) if !rel.as_os_str().is_empty() => rel
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/"),
        _ => path.to_string(),
    }
}

/// Lines added and removed going from `old` to `new` (a count of lines
/// that differ, not a real diff: good enough for a "+3 −1" badge).
pub fn line_delta(old: &str, new: &str) -> (usize, usize) {
    use std::collections::HashMap;
    let mut counts: HashMap<&str, isize> = HashMap::new();
    for l in old.lines() {
        *counts.entry(l).or_default() -= 1;
    }
    for l in new.lines() {
        *counts.entry(l).or_default() += 1;
    }
    counts.values().fold((0, 0), |(a, r), &n| {
        if n > 0 {
            (a + n as usize, r)
        } else {
            (a, r + (-n) as usize)
        }
    })
}

/// `text` cut to about `max` bytes on a character boundary, marked.
fn clip(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_string();
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\n…", &text[..end])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn load_session() {
        assert!(can_load_session(
            &json!({"agentCapabilities": {"loadSession": true}})
        ));
        assert!(!can_load_session(&json!({"agentCapabilities": {}})));
        assert!(!can_load_session(&json!({})));
        let p = load_session_params("s-1", Path::new("/w"));
        assert_eq!(p["sessionId"], "s-1");
        assert_eq!(p["cwd"], "/w");
        let (modes, mode) = parse_modes(&json!({"modes": {
            "availableModes": [{"id": "plan", "name": "Plan"}],
            "currentModeId": "plan"
        }}));
        assert_eq!(modes.len(), 1);
        assert_eq!(mode.as_deref(), Some("plan"));
    }

    #[test]
    fn parses_the_three_kinds_and_skips_noise() {
        assert_eq!(parse_line("Welcome to zsh"), None);
        assert_eq!(parse_line("{ broken"), None);
        assert_eq!(
            parse_line(r#"{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}"#),
            Some(Incoming::Response {
                id: 3,
                result: Ok(json!({"stopReason": "end_turn"}))
            })
        );
        assert_eq!(
            parse_line(
                r#"{"jsonrpc":"2.0","id":1,"error":{"code":-32000,"message":"Authentication required"}}"#
            ),
            Some(Incoming::Response {
                id: 1,
                result: Err(RpcError {
                    code: AUTH_REQUIRED,
                    message: "Authentication required".into()
                })
            })
        );
        let Some(Incoming::Request { id, method, .. }) = parse_line(
            r#"{"jsonrpc":"2.0","id":"p1","method":"session/request_permission","params":{}}"#,
        ) else {
            panic!("not a request")
        };
        assert_eq!(
            (id, method.as_str()),
            (json!("p1"), "session/request_permission")
        );
        assert!(matches!(
            parse_line(r#"{"jsonrpc":"2.0","method":"session/update","params":{"x":1}}"#),
            Some(Incoming::Notification { .. })
        ));
    }

    #[test]
    fn messages_round_trip() {
        let line = request(7, "session/prompt", prompt_params("s1", "hi"));
        let v: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(v["id"], 7);
        assert_eq!(v["params"]["prompt"][0]["text"], "hi");
        let ok: Value =
            serde_json::from_str(&response(&json!("p1"), permission_result(Some("allow"))))
                .unwrap();
        assert_eq!(ok["result"]["outcome"]["optionId"], "allow");
        let no: Value =
            serde_json::from_str(&response(&json!(4), permission_result(None))).unwrap();
        assert_eq!(no["result"]["outcome"]["outcome"], "cancelled");
        let err: Value =
            serde_json::from_str(&error_response(&json!(2), METHOD_NOT_FOUND, "nope")).unwrap();
        assert_eq!(err["error"]["code"], METHOD_NOT_FOUND);
        let init = initialize_params();
        assert_eq!(init["protocolVersion"], 1);
        assert_eq!(init["clientCapabilities"]["terminal"], false);
    }

    #[test]
    fn new_session_with_modes() {
        let s = parse_new_session(&json!({
            "sessionId": "abc",
            "modes": {"currentModeId": "default", "availableModes": [
                {"id": "default", "name": "Default"}, {"id": "plan", "name": "Plan Mode"}
            ]}
        }))
        .unwrap();
        assert_eq!(s.id, "abc");
        assert_eq!(s.mode.as_deref(), Some("default"));
        assert_eq!(s.modes[1].name, "Plan Mode");
        assert!(parse_new_session(&json!({})).is_none());
        assert_eq!(
            auth_method_names(&json!({"authMethods": [{"id": "x", "name": "Log in"}]})),
            ["Log in"]
        );
    }

    #[test]
    fn chunks_stream_into_one_row_per_message() {
        let mut t = Transcript::new("/w".into());
        let chunk = |kind: &str, text: &str| json!({"sessionUpdate": kind, "content": {"type": "text", "text": text}});
        assert_eq!(
            t.apply_update(&chunk("agent_thought_chunk", "Let me")),
            Change::Appended
        );
        assert_eq!(
            t.apply_update(&chunk("agent_thought_chunk", " look")),
            Change::Edited(0)
        );
        assert_eq!(
            t.apply_update(&chunk("agent_message_chunk", "Hel")),
            Change::Appended
        );
        assert_eq!(
            t.apply_update(&chunk("agent_message_chunk", "lo")),
            Change::Edited(1)
        );
        assert_eq!(
            t.apply_update(&chunk("agent_message_chunk", "")),
            Change::None
        );
        assert_eq!(
            t.entries,
            [
                Entry::Thought("Let me look".into()),
                Entry::Agent("Hello".into())
            ]
        );
        // A new message id starts a new row.
        let mut a = chunk("agent_message_chunk", "Next");
        a["messageId"] = json!("m2");
        assert_eq!(t.apply_update(&a), Change::Appended);
        // fuji's own row breaks the stream too.
        t.push(Entry::User("go".into()));
        assert_eq!(
            t.apply_update(&chunk("agent_message_chunk", "ok")),
            Change::Appended
        );
        assert_eq!(t.entries.len(), 5);
    }

    #[test]
    fn tool_calls_merge_their_updates() {
        let mut t = Transcript::new("/w".into());
        t.apply_update(&json!({
            "sessionUpdate": "tool_call", "toolCallId": "t1", "title": "Edit main.rs",
            "kind": "edit", "status": "pending",
            "locations": [{"path": "/w/src/main.rs"}]
        }));
        let change = t.apply_update(&json!({
            "sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "completed",
            "content": [{"type": "diff", "path": "/w/src/main.rs",
                         "oldText": "a\nb\n", "newText": "a\nc\nd\n"}]
        }));
        assert_eq!(change, Change::Edited(0));
        let Entry::Tool(call) = &t.entries[0] else {
            panic!()
        };
        assert_eq!(call.title, "Edit main.rs");
        assert_eq!(call.kind, ToolKind::Edit);
        assert_eq!(call.status, ToolStatus::Done);
        assert_eq!(call.paths, ["src/main.rs"]);
        assert_eq!((call.added, call.removed), (2, 1));

        t.apply_update(&json!({
            "sessionUpdate": "tool_call", "toolCallId": "t2", "title": "cargo test",
            "kind": "execute", "status": "in_progress"
        }));
        t.apply_update(&json!({
            "sessionUpdate": "tool_call_update", "toolCallId": "t2", "status": "failed",
            "content": [{"type": "content", "content": {"type": "text", "text": "1 failed"}}]
        }));
        let Entry::Tool(call) = &t.entries[1] else {
            panic!()
        };
        assert_eq!(
            (call.status, call.output.as_str()),
            (ToolStatus::Failed, "1 failed")
        );
        assert!(!call.kind.writes());
        // Unknown id: still shown.
        t.apply_update(&json!({"sessionUpdate": "tool_call_update", "toolCallId": "zz"}));
        assert_eq!(t.entries.len(), 3);
    }

    #[test]
    fn permissions_wait_and_get_answered() {
        let mut t = Transcript::new("/w".into());
        t.apply_update(&json!({
            "sessionUpdate": "tool_call", "toolCallId": "t1", "title": "rm -rf target", "kind": "execute"
        }));
        t.add_permission(
            json!(9),
            &json!({"sessionId": "s", "toolCall": {"toolCallId": "t1"}, "options": [
                {"optionId": "a", "name": "Allow", "kind": "allow_once"},
                {"optionId": "aa", "name": "Always allow", "kind": "allow_always"},
                {"optionId": "r", "name": "Reject", "kind": "reject_once"}
            ]}),
        );
        let Entry::Permission(p) = &t.entries[1] else {
            panic!()
        };
        assert_eq!(p.title, "rm -rf target");
        assert_eq!(p.options.len(), 3);
        assert!(p.options[1].kind.allows() && !p.options[2].kind.allows());
        assert!(t.waiting_permission());
        assert_eq!(t.waiting_permission_title().as_deref(), Some("rm -rf target"));
        assert_eq!(t.answer_permission(1, "Allow"), Some(json!(9)));
        assert_eq!(t.answer_permission(1, "Allow"), None);
        assert!(!t.waiting_permission());
        assert_eq!(t.waiting_permission_title(), None);
        t.add_permission(json!(10), &json!({"toolCall": {}, "options": []}));
        assert_eq!(t.cancel_permissions(), vec![(2, json!(10))]);
    }

    #[test]
    fn plan_mode_and_commands() {
        let mut t = Transcript::new("/w".into());
        t.apply_update(&json!({"sessionUpdate": "plan", "entries": [
            {"content": "Read code", "priority": "high", "status": "completed"},
            {"content": "Fix bug", "priority": "high", "status": "in_progress"},
            {"content": "Test", "priority": "low", "status": "pending"}
        ]}));
        let statuses: Vec<_> = t.plan.iter().map(|p| p.status).collect();
        assert_eq!(
            statuses,
            [
                PlanStatus::Done,
                PlanStatus::InProgress,
                PlanStatus::Pending
            ]
        );
        t.apply_update(&json!({"sessionUpdate": "current_mode_update", "currentModeId": "plan"}));
        assert_eq!(t.mode.as_deref(), Some("plan"));
        t.apply_update(&json!({"sessionUpdate": "available_commands_update",
            "availableCommands": [{"name": "init", "description": "x"}]}));
        assert_eq!(t.commands, ["init"]);
        assert_eq!(
            t.apply_update(&json!({"sessionUpdate": "usage_update"})),
            Change::None
        );
    }

    #[test]
    fn helpers() {
        assert_eq!(relative_to(Path::new("/w"), "/w/a/b.rs"), "a/b.rs");
        assert_eq!(relative_to(Path::new("/w"), "/etc/hosts"), "/etc/hosts");
        assert_eq!(line_delta("", "x\ny\n"), (2, 0));
        assert_eq!(line_delta("x\n", ""), (0, 1));
        assert_eq!(clip("héllo", 2), "h\n…");
        assert_eq!(
            content_text(&json!({"type": "resource_link", "name": "a.rs", "uri": "file:///a.rs"})),
            "a.rs"
        );
        assert_eq!(
            stop_reason_note(&json!({"stopReason": "cancelled"})),
            Some("Stopped.")
        );
        assert_eq!(stop_reason_note(&json!({"stopReason": "end_turn"})), None);
    }
}
