//! What an agent's own session log says it used: tokens, model, context,
//! and the step it is on.
//!
//! Each agent keeps its conversation on disk, and fuji only reads it:
//!
//! * **Claude Code**: `~/.claude/projects/<folder>/<session>.jsonl`
//!   (`$CLAUDE_CONFIG_DIR` instead of `~/.claude`). Assistant lines carry
//!   `message.usage`; a message split over several lines repeats its id, so
//!   usage counts once per message id.
//! * **Codex**: `~/.codex/sessions/YYYY/MM/DD/rollout-…-<id>.jsonl`
//!   (`$CODEX_HOME`). `event_msg` lines of type `token_count` carry the
//!   running total (`info.total_token_usage`; its `input_tokens` include
//!   the cached ones).
//! * **Gemini CLI**: `~/.gemini/tmp/<project>/chats/session-….jsonl` (older
//!   versions: one `.json`). Gemini messages carry `tokens`; a message is
//!   written again when its tokens arrive, so the last copy of an id counts.
//!
//! None of these formats is a promised interface: a field fuji can't find
//! reads as unknown, never as zero.

use std::collections::HashMap;
use std::io::{Read as _, Seek as _, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde_json::Value;

/// Which agent wrote the log.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AgentKind {
    Claude,
    Codex,
    Gemini,
    /// Fuji doesn't know where this one keeps its log.
    Other,
}

impl AgentKind {
    /// From a program name, a command line or an agent's display name
    /// (`claude`, `npx @zed-industries/claude-code-acp`, `Gemini CLI`).
    pub fn guess(text: &str) -> Self {
        let lower = text.to_lowercase();
        let words: Vec<&str> = lower
            .split(|c: char| c.is_whitespace() || c == '/' || c == '\\' || c == '@')
            .filter(|w| !w.is_empty())
            .collect();
        let has = |needle: &str| words.iter().any(|w| w.contains(needle));
        if has("claude") {
            Self::Claude
        } else if has("codex") {
            Self::Codex
        } else if has("gemini") {
            Self::Gemini
        } else {
            Self::Other
        }
    }

    /// Where its log lives, for people.
    pub fn log_place(self) -> &'static str {
        match self {
            Self::Claude => "~/.claude/projects",
            Self::Codex => "~/.codex/sessions",
            Self::Gemini => "~/.gemini/tmp",
            Self::Other => "",
        }
    }
}

/// Tokens, split the way the agents bill them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Usage {
    /// New input (not read from a cache).
    pub input: u64,
    /// Input read from the prompt cache.
    pub cache_read: u64,
    /// Input written to the prompt cache (Claude only).
    pub cache_write: u64,
    /// Output, thinking included.
    pub output: u64,
    /// Model requests counted.
    pub requests: u64,
}

impl Usage {
    pub fn total(&self) -> u64 {
        self.input + self.cache_read + self.cache_write + self.output
    }

    pub fn add(&mut self, other: &Usage) {
        self.input += other.input;
        self.cache_read += other.cache_read;
        self.cache_write += other.cache_write;
        self.output += other.output;
        self.requests += other.requests;
    }
}

/// What a log said so far.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LogFacts {
    pub usage: Usage,
    pub model: Option<String>,
    /// Tokens the last request sent (how full the context is).
    pub context: Option<u64>,
    /// The model's context window, when the log gives it (Codex).
    pub context_window: Option<u64>,
    /// The last tool step: `Bash: cargo test`.
    pub last_step: Option<String>,
    /// That step has no result yet.
    pub step_open: bool,
}

/// Longest step text kept.
const MAX_STEP: usize = 80;

fn one_line(s: &str, max: usize) -> String {
    let t = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if t.chars().count() > max {
        let cut: String = t.chars().take(max - 1).collect();
        format!("{cut}…")
    } else {
        t
    }
}

/// `Name: what` from a tool's name and its arguments.
fn step_text(name: &str, args: Option<&Value>) -> String {
    let name = one_line(name, 40);
    let args = match args {
        // Codex passes its arguments as a JSON string.
        Some(Value::String(s)) => serde_json::from_str::<Value>(s).ok(),
        Some(v) => Some(v.clone()),
        None => None,
    };
    let what = args.as_ref().and_then(|a| {
        for key in [
            "command",
            "cmd",
            "file_path",
            "path",
            "absolute_path",
            "pattern",
            "url",
            "query",
            "description",
        ] {
            match a.get(key) {
                Some(Value::String(s)) if !s.trim().is_empty() => return Some(s.clone()),
                Some(Value::Array(parts)) if !parts.is_empty() => {
                    let joined: Vec<String> = parts
                        .iter()
                        .filter_map(|p| p.as_str().map(str::to_string))
                        .collect();
                    // `["bash", "-lc", "cargo test"]`: the script says most.
                    let shown = match joined.as_slice() {
                        [sh, flag, script] if flag.starts_with('-') && !sh.is_empty() => {
                            script.clone()
                        }
                        _ => joined.join(" "),
                    };
                    if !shown.trim().is_empty() {
                        return Some(shown);
                    }
                }
                _ => {}
            }
        }
        None
    });
    match what {
        Some(w) => one_line(&format!("{name}: {w}"), MAX_STEP),
        None => name,
    }
}

fn u(v: &Value, key: &str) -> u64 {
    v.get(key).and_then(Value::as_u64).unwrap_or(0)
}

/// Claude Code: usage per message id, the last tool step.
#[derive(Debug, Default)]
struct ClaudeState {
    messages: HashMap<String, Usage>,
    /// Lines without a message id (old logs) add up as they come.
    loose: Usage,
    open_tools: Vec<String>,
}

impl ClaudeState {
    fn line(&mut self, v: &Value, facts: &mut LogFacts) {
        let kind = v.get("type").and_then(Value::as_str).unwrap_or("");
        let Some(msg) = v.get("message") else {
            return;
        };
        let content = msg.get("content").and_then(Value::as_array);
        match kind {
            "assistant" => {
                if let Some(model) = msg.get("model").and_then(Value::as_str)
                    && !model.starts_with('<')
                {
                    facts.model = Some(model.to_string());
                }
                if let Some(usage) = msg.get("usage") {
                    let one = Usage {
                        input: u(usage, "input_tokens"),
                        cache_read: u(usage, "cache_read_input_tokens"),
                        cache_write: u(usage, "cache_creation_input_tokens"),
                        output: u(usage, "output_tokens"),
                        requests: 1,
                    };
                    facts.context = Some(one.input + one.cache_read + one.cache_write);
                    match msg.get("id").and_then(Value::as_str) {
                        Some(id) => {
                            self.messages.insert(id.to_string(), one);
                        }
                        None => self.loose.add(&one),
                    }
                    let mut total = self.loose;
                    for m in self.messages.values() {
                        total.add(m);
                    }
                    facts.usage = total;
                }
                for block in content.into_iter().flatten() {
                    if block.get("type").and_then(Value::as_str) == Some("tool_use") {
                        let name = block.get("name").and_then(Value::as_str).unwrap_or("tool");
                        facts.last_step = Some(step_text(name, block.get("input")));
                        if let Some(id) = block.get("id").and_then(Value::as_str) {
                            self.open_tools.push(id.to_string());
                        }
                    }
                }
            }
            "user" => {
                for block in content.into_iter().flatten() {
                    if block.get("type").and_then(Value::as_str) == Some("tool_result")
                        && let Some(id) = block.get("tool_use_id").and_then(Value::as_str)
                    {
                        self.open_tools.retain(|t| t != id);
                    }
                }
            }
            _ => {}
        }
        facts.step_open = !self.open_tools.is_empty();
    }
}

/// Codex: the last running total.
#[derive(Debug, Default)]
struct CodexState {
    open_calls: Vec<String>,
}

impl CodexState {
    fn line(&mut self, v: &Value, facts: &mut LogFacts) {
        let kind = v.get("type").and_then(Value::as_str).unwrap_or("");
        let Some(payload) = v.get("payload") else {
            return;
        };
        let ptype = payload.get("type").and_then(Value::as_str).unwrap_or("");
        match (kind, ptype) {
            ("event_msg", "token_count") => {
                let Some(info) = payload.get("info").filter(|i| !i.is_null()) else {
                    return;
                };
                if let Some(total) = info.get("total_token_usage") {
                    let input = u(total, "input_tokens");
                    let cached = total
                        .get("cached_input_tokens")
                        .or_else(|| total.get("cache_read_input_tokens"))
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                    facts.usage = Usage {
                        input: input.saturating_sub(cached),
                        cache_read: cached,
                        cache_write: 0,
                        output: u(total, "output_tokens"),
                        requests: facts.usage.requests + 1,
                    };
                }
                if let Some(last) = info.get("last_token_usage") {
                    facts.context = Some(u(last, "input_tokens"));
                }
                if let Some(w) = info.get("model_context_window").and_then(Value::as_u64) {
                    facts.context_window = Some(w);
                }
            }
            ("turn_context", _) => {
                if let Some(m) = payload.get("model").and_then(Value::as_str) {
                    facts.model = Some(m.to_string());
                }
            }
            ("response_item", "function_call" | "custom_tool_call" | "local_shell_call") => {
                let name = payload
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("shell");
                let args = payload
                    .get("arguments")
                    .or_else(|| payload.get("input"))
                    .or_else(|| payload.get("action"));
                facts.last_step = Some(step_text(name, args));
                if let Some(id) = payload.get("call_id").and_then(Value::as_str) {
                    self.open_calls.push(id.to_string());
                }
            }
            ("response_item", t) if t.ends_with("_output") => {
                if let Some(id) = payload.get("call_id").and_then(Value::as_str) {
                    self.open_calls.retain(|c| c != id);
                }
            }
            _ => {}
        }
        facts.step_open = !self.open_calls.is_empty();
    }
}

/// Gemini CLI: tokens per message id.
#[derive(Debug, Default)]
struct GeminiState {
    messages: HashMap<String, Usage>,
}

impl GeminiState {
    fn message(&mut self, m: &Value, facts: &mut LogFacts) {
        if m.get("type").and_then(Value::as_str) != Some("gemini") {
            return;
        }
        if let Some(model) = m.get("model").and_then(Value::as_str) {
            facts.model = Some(model.to_string());
        }
        if let Some(calls) = m.get("toolCalls").and_then(Value::as_array)
            && let Some(last) = calls.last()
        {
            let name = last
                .get("displayName")
                .or_else(|| last.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("tool");
            facts.last_step = Some(step_text(name, last.get("args")));
            facts.step_open = !matches!(
                last.get("status").and_then(Value::as_str),
                Some("success" | "error" | "cancelled")
            );
        }
        let (Some(id), Some(t)) = (
            m.get("id").and_then(Value::as_str),
            m.get("tokens").filter(|t| !t.is_null()),
        ) else {
            return;
        };
        let input = u(t, "input") + u(t, "tool");
        let cached = u(t, "cached");
        let one = Usage {
            input: input.saturating_sub(cached),
            cache_read: cached,
            cache_write: 0,
            output: u(t, "output") + u(t, "thoughts"),
            requests: 1,
        };
        facts.context = Some(u(t, "input"));
        self.messages.insert(id.to_string(), one);
        let mut total = Usage::default();
        for m in self.messages.values() {
            total.add(m);
        }
        facts.usage = total;
    }

    fn line(&mut self, v: &Value, facts: &mut LogFacts) {
        if let Some(messages) = v.get("messages").and_then(Value::as_array) {
            // A whole conversation (old `.json` files).
            for m in messages {
                self.message(m, facts);
            }
        } else if v.get("id").is_some() {
            self.message(v, facts);
        }
    }
}

#[derive(Debug)]
enum State {
    Claude(ClaudeState),
    Codex(CodexState),
    Gemini(GeminiState),
}

/// Most read from a log in one go (the first read of a long one goes on
/// over later refreshes).
const CHUNK: u64 = 32 * 1024 * 1024;

/// Reads a log as it grows.
#[derive(Debug)]
pub struct LogReader {
    pub path: PathBuf,
    offset: u64,
    /// A line still being written.
    partial: Vec<u8>,
    /// A `.json` file is rewritten whole: read again when it changes.
    whole: bool,
    seen: Option<(u64, Option<SystemTime>)>,
    state: State,
    pub facts: LogFacts,
    /// When the file last changed, as the file system says.
    pub modified: Option<SystemTime>,
}

impl LogReader {
    pub fn new(kind: AgentKind, path: PathBuf) -> Option<Self> {
        let state = match kind {
            AgentKind::Claude => State::Claude(ClaudeState::default()),
            AgentKind::Codex => State::Codex(CodexState::default()),
            AgentKind::Gemini => State::Gemini(GeminiState::default()),
            AgentKind::Other => return None,
        };
        let whole = path.extension().is_some_and(|e| e == "json");
        Some(Self {
            path,
            offset: 0,
            partial: Vec::new(),
            whole,
            seen: None,
            state,
            facts: LogFacts::default(),
            modified: None,
        })
    }

    /// Reads what was added since the last call. Returns false when the
    /// file is gone.
    pub fn refresh(&mut self) -> bool {
        let Ok(meta) = std::fs::metadata(&self.path) else {
            return false;
        };
        let len = meta.len();
        self.modified = meta.modified().ok();
        let stamp = (len, self.modified);
        if self.seen == Some(stamp) && self.offset >= len {
            return true;
        }
        self.seen = Some(stamp);
        if self.whole || len < self.offset {
            // Rewritten (or truncated): start over.
            self.offset = 0;
            self.partial.clear();
            self.facts = LogFacts::default();
            self.state = match self.state {
                State::Claude(_) => State::Claude(ClaudeState::default()),
                State::Codex(_) => State::Codex(CodexState::default()),
                State::Gemini(_) => State::Gemini(GeminiState::default()),
            };
        }
        let Ok(mut f) = std::fs::File::open(&self.path) else {
            return false;
        };
        if f.seek(SeekFrom::Start(self.offset)).is_err() {
            return true;
        }
        let mut buf = Vec::new();
        if f.take(CHUNK).read_to_end(&mut buf).is_err() {
            return true;
        }
        self.offset += buf.len() as u64;
        if self.whole {
            if let Ok(v) = serde_json::from_slice::<Value>(&buf) {
                self.feed(&v);
            }
            return true;
        }
        self.partial.extend_from_slice(&buf);
        let Some(end) = self.partial.iter().rposition(|&b| b == b'\n') else {
            return true;
        };
        let rest = self.partial.split_off(end + 1);
        let lines = std::mem::replace(&mut self.partial, rest);
        for line in lines.split(|&b| b == b'\n') {
            if line.iter().all(u8::is_ascii_whitespace) {
                continue;
            }
            if let Ok(v) = serde_json::from_slice::<Value>(line) {
                self.feed(&v);
            }
        }
        true
    }

    fn feed(&mut self, v: &Value) {
        match &mut self.state {
            State::Claude(s) => s.line(v, &mut self.facts),
            State::Codex(s) => s.line(v, &mut self.facts),
            State::Gemini(s) => s.line(v, &mut self.facts),
        }
    }
}

// ---- Finding the log ------------------------------------------------------

/// What fuji knows about an agent to find its log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Probe {
    pub kind: AgentKind,
    /// The folder it runs in.
    pub cwd: PathBuf,
    /// When it started (logs older than this aren't its own).
    pub since: SystemTime,
    /// Its session id, when known (Claude Code hooks, ACP).
    pub session: Option<String>,
    /// Its log, when it said where (Claude Code hooks).
    pub log: Option<PathBuf>,
}

/// How a log was matched to its agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Match {
    /// The agent named it, or its session id.
    Exact,
    /// The newest log of its folder since it started.
    ByFolder,
}

/// Slack for clocks and file systems that round times.
const SLACK: Duration = Duration::from_secs(10);

fn home() -> Option<PathBuf> {
    dirs::home_dir()
}

fn env_dir(var: &str) -> Option<PathBuf> {
    std::env::var_os(var)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

fn fresh(path: &Path, since: SystemTime) -> bool {
    let floor = since.checked_sub(SLACK).unwrap_or(since);
    modified(path).is_some_and(|m| m >= floor)
}

fn files_with(dir: &Path, ext: &[&str]) -> Vec<PathBuf> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    rd.flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| ext.contains(&e))
        })
        .collect()
}

fn newest(paths: impl IntoIterator<Item = PathBuf>) -> Option<PathBuf> {
    paths.into_iter().max_by_key(|p| modified(p))
}

/// Ways to write `cwd` that an agent may have recorded.
fn cwd_forms(cwd: &Path) -> Vec<PathBuf> {
    let mut out = vec![cwd.to_path_buf()];
    if let Ok(c) = std::fs::canonicalize(cwd)
        && c != cwd
    {
        out.push(c);
    }
    out
}

/// Claude Code's folder name for a working directory: every character
/// that isn't a letter or digit becomes `-`.
pub fn claude_project_dir_name(cwd: &Path) -> String {
    cwd.to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

fn claude_roots() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(d) = env_dir("CLAUDE_CONFIG_DIR") {
        out.push(d);
    }
    if let Some(h) = home() {
        out.push(h.join(".claude"));
    }
    out
}

fn find_claude(roots: &[PathBuf], p: &Probe) -> Option<(PathBuf, Match)> {
    if let Some(log) = &p.log
        && log.is_file()
    {
        return Some((log.clone(), Match::Exact));
    }
    if let Some(id) = &p.session {
        let name = format!("{id}.jsonl");
        for root in roots {
            for form in cwd_forms(&p.cwd) {
                let f = root
                    .join("projects")
                    .join(claude_project_dir_name(&form))
                    .join(&name);
                if f.is_file() {
                    return Some((f, Match::Exact));
                }
            }
            // A worktree's agent may log under another folder name.
            if let Ok(rd) = std::fs::read_dir(root.join("projects")) {
                for d in rd.flatten() {
                    let f = d.path().join(&name);
                    if f.is_file() {
                        return Some((f, Match::Exact));
                    }
                }
            }
        }
    }
    let candidates = roots.iter().flat_map(|root| {
        cwd_forms(&p.cwd).into_iter().flat_map(move |form| {
            files_with(
                &root.join("projects").join(claude_project_dir_name(&form)),
                &["jsonl"],
            )
        })
    });
    newest(candidates.filter(|f| fresh(f, p.since))).map(|f| (f, Match::ByFolder))
}

fn codex_root() -> Option<PathBuf> {
    env_dir("CODEX_HOME").or_else(|| home().map(|h| h.join(".codex")))
}

/// The newest few day folders under `sessions/YYYY/MM/DD`.
fn codex_day_dirs(root: &Path, days: usize) -> Vec<PathBuf> {
    let sorted_dirs = |p: &Path| -> Vec<PathBuf> {
        let mut v: Vec<PathBuf> = std::fs::read_dir(p)
            .map(|rd| {
                rd.flatten()
                    .map(|e| e.path())
                    .filter(|p| p.is_dir())
                    .collect()
            })
            .unwrap_or_default();
        v.sort();
        v.reverse();
        v
    };
    let mut out = Vec::new();
    for y in sorted_dirs(&root.join("sessions")) {
        for m in sorted_dirs(&y) {
            for d in sorted_dirs(&m) {
                out.push(d);
                if out.len() >= days {
                    return out;
                }
            }
        }
    }
    out
}

/// The first line of a file, at most 64 KB of it.
fn first_line(path: &Path) -> Option<Value> {
    let f = std::fs::File::open(path).ok()?;
    let mut buf = Vec::new();
    f.take(64 * 1024).read_to_end(&mut buf).ok()?;
    let end = buf.iter().position(|&b| b == b'\n').unwrap_or(buf.len());
    serde_json::from_slice(&buf[..end]).ok()
}

fn same_dir(a: &str, cwd: &Path) -> bool {
    let a = Path::new(a);
    cwd_forms(cwd).iter().any(|f| f == a)
        || std::fs::canonicalize(a).is_ok_and(|c| cwd_forms(cwd).contains(&c))
}

fn find_codex(root: &Path, p: &Probe) -> Option<(PathBuf, Match)> {
    let days = codex_day_dirs(root, 3);
    if let Some(id) = &p.session {
        let tail = format!("{id}.jsonl");
        let hit = days
            .iter()
            .flat_map(|d| files_with(d, &["jsonl"]))
            .find(|f| {
                f.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.ends_with(&tail))
            });
        if let Some(f) = hit {
            return Some((f, Match::Exact));
        }
    }
    let candidates = days
        .iter()
        .flat_map(|d| files_with(d, &["jsonl"]))
        .filter(|f| fresh(f, p.since))
        .filter(|f| {
            first_line(f)
                .and_then(|v| {
                    v.get("payload")?
                        .get("cwd")?
                        .as_str()
                        .map(|c| same_dir(c, &p.cwd))
                })
                .unwrap_or(false)
        });
    newest(candidates).map(|f| (f, Match::ByFolder))
}

/// Gemini CLI's project hash: SHA-256 of the project folder, in hex.
pub fn gemini_project_hash(dir: &Path) -> String {
    use sha2::Digest as _;
    let digest = sha2::Sha256::digest(dir.to_string_lossy().as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

fn gemini_root() -> Option<PathBuf> {
    env_dir("GEMINI_CLI_HOME")
        .map(|h| h.join(".gemini"))
        .or_else(|| home().map(|h| h.join(".gemini")))
}

fn find_gemini(root: &Path, p: &Probe) -> Option<(PathBuf, Match)> {
    let files: Vec<PathBuf> = std::fs::read_dir(root.join("tmp"))
        .map(|rd| {
            rd.flatten()
                .flat_map(|e| files_with(&e.path().join("chats"), &["jsonl", "json"]))
                .collect()
        })
        .unwrap_or_default();
    let meta = |f: &Path| {
        first_line(f).or_else(|| {
            // An old `.json` file is one object over many lines.
            std::fs::read(f)
                .ok()
                .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        })
    };
    if let Some(id) = &p.session {
        let hit = files.iter().filter(|f| fresh(f, p.since)).find(|f| {
            meta(f)
                .and_then(|v| v.get("sessionId")?.as_str().map(|s| s == id))
                .unwrap_or(false)
        });
        if let Some(f) = hit {
            return Some((f.clone(), Match::Exact));
        }
    }
    let hashes: Vec<String> = cwd_forms(&p.cwd)
        .iter()
        .map(|c| gemini_project_hash(c))
        .collect();
    let candidates = files.into_iter().filter(|f| fresh(f, p.since)).filter(|f| {
        meta(f)
            .and_then(|v| {
                v.get("projectHash")?
                    .as_str()
                    .map(|h| hashes.iter().any(|x| x == h))
            })
            .unwrap_or(false)
    });
    newest(candidates).map(|f| (f, Match::ByFolder))
}

/// Finds the log of the agent `p` describes.
pub fn find_log(p: &Probe) -> Option<(PathBuf, Match)> {
    match p.kind {
        AgentKind::Claude => find_claude(&claude_roots(), p),
        AgentKind::Codex => find_codex(&codex_root()?, p),
        AgentKind::Gemini => find_gemini(&gemini_root()?, p),
        AgentKind::Other => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn append(path: &Path, text: &str) {
        let mut f = std::fs::OpenOptions::new().append(true).open(path).unwrap();
        f.write_all(text.as_bytes()).unwrap();
    }

    #[test]
    fn guesses_kinds() {
        assert_eq!(AgentKind::guess("claude"), AgentKind::Claude);
        assert_eq!(AgentKind::guess("Claude Code"), AgentKind::Claude);
        assert_eq!(
            AgentKind::guess("npx -y @zed-industries/claude-code-acp"),
            AgentKind::Claude
        );
        assert_eq!(
            AgentKind::guess("/opt/homebrew/bin/codex --model o3"),
            AgentKind::Codex
        );
        assert_eq!(AgentKind::guess("gemini --acp"), AgentKind::Gemini);
        assert_eq!(AgentKind::guess("aider --yes"), AgentKind::Other);
    }

    #[test]
    fn claude_counts_each_message_once() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("s.jsonl");
        // One message over two lines (thinking, then the tool call), as
        // Claude Code writes it; the second line has the final usage.
        let a1 = r#"{"type":"assistant","message":{"id":"m1","model":"claude-x","content":[{"type":"thinking"}],"usage":{"input_tokens":10,"cache_creation_input_tokens":100,"cache_read_input_tokens":1000,"output_tokens":5}}}"#;
        let a2 = r#"{"type":"assistant","message":{"id":"m1","model":"claude-x","content":[{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"cargo   test\n -p x"}}],"usage":{"input_tokens":10,"cache_creation_input_tokens":100,"cache_read_input_tokens":1000,"output_tokens":50}}}"#;
        write(&log, &format!("{a1}\n{a2}\n"));
        let mut r = LogReader::new(AgentKind::Claude, log.clone()).unwrap();
        assert!(r.refresh());
        assert_eq!(
            r.facts.usage,
            Usage {
                input: 10,
                cache_read: 1000,
                cache_write: 100,
                output: 50,
                requests: 1
            }
        );
        assert_eq!(r.facts.model.as_deref(), Some("claude-x"));
        assert_eq!(r.facts.context, Some(1110));
        assert_eq!(r.facts.last_step.as_deref(), Some("Bash: cargo test -p x"));
        assert!(r.facts.step_open);

        // The tool result arrives, then half a line of the next message.
        append(
            &log,
            r#"{"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","content":"ok"}]}}
{"type":"assistant","message":{"id":"m2","usage":{"input_tokens":1,"#,
        );
        assert!(r.refresh());
        assert!(!r.facts.step_open);
        assert_eq!(r.facts.usage.requests, 1);
        append(
            &log,
            "\"cache_read_input_tokens\":2000,\"output_tokens\":7}}}\n",
        );
        assert!(r.refresh());
        assert_eq!(r.facts.usage.requests, 2);
        assert_eq!(r.facts.usage.input, 11);
        assert_eq!(r.facts.usage.cache_read, 3000);
        assert_eq!(r.facts.usage.output, 57);
        assert_eq!(r.facts.usage.total(), 11 + 3000 + 100 + 57);

        std::fs::remove_file(&log).unwrap();
        assert!(!r.refresh());
    }

    #[test]
    fn codex_takes_the_running_total() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("rollout-2026-12-22T10-00-00-abc.jsonl");
        let lines = [
            r#"{"timestamp":"t","type":"session_meta","payload":{"id":"abc","cwd":"/w"}}"#,
            r#"{"type":"turn_context","payload":{"cwd":"/w","model":"gpt-5-codex"}}"#,
            r#"{"type":"event_msg","payload":{"type":"token_count","info":null}}"#,
            r#"{"type":"response_item","payload":{"type":"function_call","name":"shell","arguments":"{\"command\":[\"bash\",\"-lc\",\"cargo build\"]}","call_id":"c1"}}"#,
            r#"{"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":5000,"cached_input_tokens":4000,"output_tokens":300,"reasoning_output_tokens":100,"total_tokens":5300},"last_token_usage":{"input_tokens":2500,"output_tokens":20},"model_context_window":272000}}}"#,
        ];
        write(&log, &(lines.join("\n") + "\n"));
        let mut r = LogReader::new(AgentKind::Codex, log.clone()).unwrap();
        r.refresh();
        assert_eq!(r.facts.usage.input, 1000);
        assert_eq!(r.facts.usage.cache_read, 4000);
        assert_eq!(r.facts.usage.output, 300);
        assert_eq!(r.facts.context, Some(2500));
        assert_eq!(r.facts.context_window, Some(272000));
        assert_eq!(r.facts.model.as_deref(), Some("gpt-5-codex"));
        assert_eq!(r.facts.last_step.as_deref(), Some("shell: cargo build"));
        assert!(r.facts.step_open);
        append(
            &log,
            r#"{"type":"response_item","payload":{"type":"function_call_output","call_id":"c1","output":"ok"}}
"#,
        );
        r.refresh();
        assert!(!r.facts.step_open);
    }

    #[test]
    fn gemini_jsonl_and_old_json() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("session-1.jsonl");
        let lines = [
            r#"{"sessionId":"s1","projectHash":"h","startTime":"t","lastUpdated":"t","messages":[]}"#,
            r#"{"id":"u1","timestamp":"t","type":"user","content":"hi"}"#,
            r#"{"id":"g1","timestamp":"t","type":"gemini","content":"","model":"gemini-2.5-pro","toolCalls":[{"id":"x","name":"run_shell_command","args":{"command":"ls"},"status":"executing"}]}"#,
            r#"{"id":"g1","timestamp":"t","type":"gemini","content":"","model":"gemini-2.5-pro","tokens":{"input":900,"output":40,"cached":500,"thoughts":10,"tool":0,"total":950}}"#,
            r#"{"$set":{"lastUpdated":"t2"}}"#,
        ];
        write(&log, &(lines.join("\n") + "\n"));
        let mut r = LogReader::new(AgentKind::Gemini, log).unwrap();
        r.refresh();
        assert_eq!(
            r.facts.usage,
            Usage {
                input: 400,
                cache_read: 500,
                cache_write: 0,
                output: 50,
                requests: 1
            }
        );
        assert_eq!(r.facts.last_step.as_deref(), Some("run_shell_command: ls"));

        let old = dir.path().join("session-2.json");
        write(
            &old,
            r#"{"sessionId":"s2","projectHash":"h","messages":[
              {"id":"a","type":"gemini","tokens":{"input":10,"output":1,"cached":0,"total":11}},
              {"id":"b","type":"gemini","tokens":{"input":20,"output":2,"cached":5,"total":22}}]}"#,
        );
        let mut r = LogReader::new(AgentKind::Gemini, old.clone()).unwrap();
        r.refresh();
        assert_eq!(r.facts.usage.total(), 33);
        assert_eq!(r.facts.usage.requests, 2);
        // Rewritten whole: read again from the start, not added twice.
        std::thread::sleep(Duration::from_millis(20));
        write(
            &old,
            r#"{"sessionId":"s2","projectHash":"h","messages":[
              {"id":"a","type":"gemini","tokens":{"input":10,"output":1,"cached":0,"total":11}},
              {"id":"b","type":"gemini","tokens":{"input":20,"output":2,"cached":5,"total":22}},
              {"id":"c","type":"gemini","tokens":{"input":30,"output":3,"cached":0,"total":33}}]}"#,
        );
        r.refresh();
        assert_eq!(r.facts.usage.total(), 66);
    }

    #[test]
    fn finds_logs_by_id_and_by_folder() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().join("repo.wt").join("agent_a");
        std::fs::create_dir_all(&cwd).unwrap();
        let cwd = std::fs::canonicalize(&cwd).unwrap();
        let start = SystemTime::now();
        let probe = |kind, session: Option<&str>| Probe {
            kind,
            cwd: cwd.clone(),
            since: start,
            session: session.map(str::to_string),
            log: None,
        };

        // Claude Code: by id anywhere under projects/, else the newest in
        // the folder's own directory.
        let claude = dir.path().join("claude");
        let own = claude.join("projects").join(claude_project_dir_name(&cwd));
        write(&own.join("a.jsonl"), "{}\n");
        write(
            &claude.join("projects").join("-elsewhere").join("s9.jsonl"),
            "{}\n",
        );
        let roots = [claude.clone()];
        assert_eq!(
            find_claude(&roots, &probe(AgentKind::Claude, Some("s9"))),
            Some((claude.join("projects/-elsewhere/s9.jsonl"), Match::Exact))
        );
        assert_eq!(
            find_claude(&roots, &probe(AgentKind::Claude, None)),
            Some((own.join("a.jsonl"), Match::ByFolder))
        );
        let old = Probe {
            since: start + Duration::from_secs(3600),
            ..probe(AgentKind::Claude, None)
        };
        assert_eq!(find_claude(&roots, &old), None);

        // Codex: the rollout whose session_meta names the folder.
        let codex = dir.path().join("codex");
        let day = codex.join("sessions/2026/12/22");
        let meta = |c: &Path| {
            format!(
                "{}\n",
                serde_json::json!({"type":"session_meta","payload":{"id":"x","cwd":c}})
            )
        };
        write(
            &day.join("rollout-1-other.jsonl"),
            &meta(Path::new("/nope")),
        );
        write(&day.join("rollout-2-mine.jsonl"), &meta(&cwd));
        assert_eq!(
            find_codex(&codex, &probe(AgentKind::Codex, None)),
            Some((day.join("rollout-2-mine.jsonl"), Match::ByFolder))
        );
        assert_eq!(
            find_codex(&codex, &probe(AgentKind::Codex, Some("other"))),
            Some((day.join("rollout-1-other.jsonl"), Match::Exact))
        );

        // Gemini CLI: by session id, else by project hash.
        let gemini = dir.path().join("gemini");
        let chats = gemini.join("tmp/proj/chats");
        let head = |id: &str, hash: &str| {
            format!(
                "{}\n",
                serde_json::json!({"sessionId": id, "projectHash": hash})
            )
        };
        write(
            &chats.join("session-a.jsonl"),
            &head("g1", &gemini_project_hash(&cwd)),
        );
        write(&chats.join("session-b.jsonl"), &head("g2", "other"));
        assert_eq!(
            find_gemini(&gemini, &probe(AgentKind::Gemini, None)),
            Some((chats.join("session-a.jsonl"), Match::ByFolder))
        );
        assert_eq!(
            find_gemini(&gemini, &probe(AgentKind::Gemini, Some("g2"))),
            Some((chats.join("session-b.jsonl"), Match::Exact))
        );
        assert_eq!(find_log(&probe(AgentKind::Other, None)), None);
    }

    #[test]
    fn claude_folder_names() {
        assert_eq!(
            claude_project_dir_name(Path::new("/Users/mee/dev/fuji.wt/agent_fix")),
            "-Users-mee-dev-fuji-wt-agent-fix"
        );
    }

    #[test]
    fn gemini_hash_is_sha256_hex() {
        assert_eq!(
            gemini_project_hash(Path::new("abc")),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn steps_read_well() {
        assert_eq!(
            step_text("Read", Some(&serde_json::json!({"file_path": "/a/b.rs"}))),
            "Read: /a/b.rs"
        );
        assert_eq!(
            step_text("TodoWrite", Some(&serde_json::json!({"todos": []}))),
            "TodoWrite"
        );
        let long = "x".repeat(200);
        assert_eq!(
            step_text("Bash", Some(&serde_json::json!({ "command": long })))
                .chars()
                .count(),
            MAX_STEP
        );
    }
}
