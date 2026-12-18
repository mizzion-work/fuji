//! `fuji mcp`: a Model Context Protocol server over stdio for coding agents
//! that work in a worktree of the board.
//!
//! JSON-RPC 2.0, one message per line on stdin/stdout. No network listener.
//! The agent can read its board entry, report what it's doing, read the
//! review comments left on its diff, answer them, and see its diff against
//! the base. It can't merge, rebase the base, or remove worktrees: those
//! stay with the person, in Fuji.
//!
//! The worktree is the server's working directory unless a tool call gives
//! `worktree` (a path inside it). Everything is stored in the same
//! `board.json` the board reads ([`crate::board_store`]).

use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::board::{self, BoardEntry};
use crate::board_store::{self, Actor, AgentReport, AgentState, Reply, Verdict};
use crate::cli::Git;
use crate::repo::Repo;

/// Protocol version answered when the client doesn't send one.
const PROTOCOL: &str = "2025-06-18";
/// `get_diff` output is cut here.
const MAX_DIFF: usize = 200_000;

const INSTRUCTIONS: &str = "Fuji's worktree board shows this worktree to the person who reviews \
your work. Call report_status when you start (working), when you are stuck and need an answer \
(blocked, with the question in summary) and when your work is committed and ready for review \
(ready_for_review, with a short summary). After reporting blocked, check get_answers every minute \
or so until the answer comes; the person may answer from their phone. Read get_review_comments after a review and answer \
each comment with reply_to_comment. You can't merge or delete anything through this server.";

/// The server state: where tool calls run by default.
pub struct Server {
    cwd: PathBuf,
    version: String,
    /// The agent's name when `report_status` gives none (`FUJI_AGENT`,
    /// set by the board's Start agent).
    agent: Option<String>,
}

impl Server {
    pub fn new(cwd: PathBuf, version: impl Into<String>) -> Self {
        Self {
            cwd,
            version: version.into(),
            agent: None,
        }
    }

    /// Names the agent for reports that don't name themselves.
    pub fn with_agent(mut self, agent: Option<String>) -> Self {
        self.agent = agent
            .map(|a| a.trim().chars().take(40).collect::<String>())
            .filter(|a| !a.is_empty());
        self
    }

    /// [`Server::new`] named by `FUJI_AGENT`, as `fuji mcp` runs it.
    pub fn from_env(cwd: PathBuf, version: impl Into<String>) -> Self {
        Self::new(cwd, version).with_agent(std::env::var("FUJI_AGENT").ok())
    }

    /// Reads requests from `input` until it ends, answering on `output`.
    pub fn serve(&self, input: impl BufRead, mut output: impl Write) -> std::io::Result<()> {
        for line in input.lines() {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            if let Some(reply) = self.handle_line(&line) {
                writeln!(output, "{reply}")?;
                output.flush()?;
            }
        }
        Ok(())
    }

    /// One line in, at most one line out (none for notifications).
    pub fn handle_line(&self, line: &str) -> Option<String> {
        let msg: Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(e) => {
                return Some(error(Value::Null, -32700, &format!("parse error: {e}")).to_string());
            }
        };
        if let Value::Array(batch) = msg {
            let out: Vec<Value> = batch.into_iter().filter_map(|m| self.handle(m)).collect();
            return (!out.is_empty()).then(|| Value::Array(out).to_string());
        }
        self.handle(msg).map(|v| v.to_string())
    }

    fn handle(&self, msg: Value) -> Option<Value> {
        let id = msg.get("id").cloned();
        let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
        let params = msg.get("params").cloned().unwrap_or(Value::Null);
        // Notifications and responses get no answer.
        let id = id?;
        if method.is_empty() {
            return None;
        }
        Some(match method {
            "initialize" => {
                let version = params
                    .get("protocolVersion")
                    .and_then(Value::as_str)
                    .unwrap_or(PROTOCOL);
                result(
                    id,
                    json!({
                        "protocolVersion": version,
                        "capabilities": { "tools": {} },
                        "serverInfo": { "name": "fuji", "version": self.version },
                        "instructions": INSTRUCTIONS,
                    }),
                )
            }
            "ping" => result(id, json!({})),
            "tools/list" => result(id, json!({ "tools": tool_list() })),
            "tools/call" => {
                let name = params.get("name").and_then(Value::as_str).unwrap_or("");
                let args = params.get("arguments").cloned().unwrap_or(json!({}));
                let (text, is_error) = match self.call(name, &args) {
                    Ok(t) => (t, false),
                    Err(e) => (e, true),
                };
                result(
                    id,
                    json!({
                        "content": [{ "type": "text", "text": text }],
                        "isError": is_error,
                    }),
                )
            }
            "resources/list" => result(id, json!({ "resources": [] })),
            "prompts/list" => result(id, json!({ "prompts": [] })),
            other => error(id, -32601, &format!("method not found: {other}")),
        })
    }

    /// Runs a tool; `Err` is shown to the agent as a tool error.
    pub fn call(&self, name: &str, args: &Value) -> Result<String, String> {
        let dir = match args.get("worktree").and_then(Value::as_str) {
            Some(p) if !p.trim().is_empty() => {
                let p = Path::new(p.trim());
                if p.is_absolute() {
                    p.to_path_buf()
                } else {
                    self.cwd.join(p)
                }
            }
            _ => self.cwd.clone(),
        };
        let here = Here::find(&dir)?;
        match name {
            "board_status" => here.status(),
            "report_status" => here.report(args, self.agent.as_deref()),
            "get_review_comments" => here.comments(
                args.get("include_resolved")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            ),
            "reply_to_comment" => here.reply(args),
            "get_answers" => here.answers(
                args.get("include_earlier")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            ),
            "get_diff" => here.diff(args.get("path").and_then(Value::as_str)),
            other => Err(format!("unknown tool {other}")),
        }
    }
}

fn result(id: Value, value: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": value })
}

fn error(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

fn tool_list() -> Value {
    let worktree = json!({
        "type": "string",
        "description": "A path inside the worktree (default: the server's working directory)."
    });
    json!([
        {
            "name": "board_status",
            "description": "This worktree as the board shows it: branch, base, commits ahead and behind, diff stat, conflicts with the base, review status, open comments, priority, labels and the last status you reported.",
            "inputSchema": { "type": "object", "properties": { "worktree": worktree }, "additionalProperties": false }
        },
        {
            "name": "report_status",
            "description": "Tell the reviewer what you're doing. status: working, blocked (put your question in summary) or ready_for_review (commit first). title: a short name for the work, shown on the board. summary: what changed or what you need. agent: your name; the first agent to report on an unassigned worktree becomes its assignee.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "status": { "type": "string", "enum": ["working", "blocked", "ready_for_review"] },
                    "title": { "type": "string" },
                    "summary": { "type": "string" },
                    "agent": { "type": "string", "description": "Your name, shown as the assignee (e.g. claude-1, codex-ui). Optional." },
                    "worktree": worktree
                },
                "required": ["status"],
                "additionalProperties": false
            }
        },
        {
            "name": "get_review_comments",
            "description": "Review comments left on your diff, each with its id, file and line, the code it was on, and replies. Outdated means you've committed since it was written.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "include_resolved": { "type": "boolean" },
                    "worktree": worktree
                },
                "additionalProperties": false
            }
        },
        {
            "name": "reply_to_comment",
            "description": "Answer a review comment. Set resolved to true once you've addressed it.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "integer" },
                    "body": { "type": "string" },
                    "resolved": { "type": "boolean" },
                    "worktree": worktree
                },
                "required": ["id", "body"],
                "additionalProperties": false
            }
        },
        {
            "name": "get_answers",
            "description": "The answer to the question you asked when you reported blocked, once the person has written one (on the board or from their phone). Empty until then; check again every minute or so. include_earlier lists answers to your earlier questions too.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "include_earlier": { "type": "boolean" },
                    "worktree": worktree
                },
                "additionalProperties": false
            }
        },
        {
            "name": "get_diff",
            "description": "Your committed changes against the base branch (git diff from the merge base), optionally for one path. Uncommitted changes are listed, not included.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "worktree": worktree
                },
                "additionalProperties": false
            }
        }
    ])
}

/// The worktree a call is about.
struct Here {
    repo: Repo,
    key: String,
    base: String,
    entry: BoardEntry,
}

impl Here {
    fn find(dir: &Path) -> Result<Here, String> {
        let repo = Repo::open(dir).map_err(|_| {
            format!(
                "{} isn't inside a git repository; start the server in your worktree or pass worktree",
                dir.display()
            )
        })?;
        let data = board_store::load(&repo.common_dir).map_err(|e| e.to_string())?;
        let base = match data.base.clone() {
            Some(b) => b,
            None => board::default_base(&repo.workdir).map_err(|e| e.to_string())?,
        };
        let entries = board::entries(&repo.workdir, &base).map_err(|e| e.to_string())?;
        let me = canon(&repo.workdir);
        let entry = entries
            .into_iter()
            .find(|e| canon(&e.worktree.path) == me)
            .ok_or_else(|| {
                format!(
                    "{} isn't on the board: the board shows linked worktrees on a branch other than {base}",
                    repo.workdir.display()
                )
            })?;
        Ok(Here {
            key: entry.name(),
            repo,
            base,
            entry,
        })
    }

    fn head(&self) -> String {
        self.entry.worktree.head.clone().unwrap_or_default()
    }

    fn status(&self) -> Result<String, String> {
        let data = board_store::load(&self.repo.common_dir).map_err(|e| e.to_string())?;
        let meta = data.item(&self.key);
        let e = &self.entry;
        let mut out = String::new();
        let status = board_store::derive_status(e, meta);
        out += &format!("Branch: {} (base {})\n", self.key, self.base);
        out += &format!("Board status: {}\n", status.label());
        out += &format!(
            "Commits: {} ahead, {} behind {}\n",
            e.ahead(),
            e.behind(),
            self.base
        );
        out += &format!(
            "Diff: {} files, +{} -{}\n",
            e.stat.files, e.stat.insertions, e.stat.deletions
        );
        if e.dirty() > 0 {
            out += &format!("Uncommitted: {} paths\n", e.dirty());
        }
        if let Some(op) = e.operation {
            out += &format!("In progress: {op}\n");
        }
        match &e.conflicts {
            Some(paths) if !paths.is_empty() => {
                out += &format!(
                    "Conflicts with {}: {} (rebase on {} and fix them)\n",
                    self.base,
                    paths.join(", "),
                    self.base
                );
            }
            Some(_) => {}
            None => {}
        }
        if let Some(m) = meta {
            if let Some(r) = &m.review {
                let verdict = match r.verdict {
                    Verdict::Approved => "approved",
                    Verdict::ChangesRequested => "changes requested",
                };
                let current = if r.head == self.head() {
                    ""
                } else {
                    " (for an earlier commit)"
                };
                out += &format!("Review: {verdict}{current}\n");
            }
            out += &format!("Open review comments: {}\n", m.open_comments());
            if m.priority != board_store::Priority::None {
                out += &format!("Priority: {}\n", m.priority.label());
            }
            if !m.labels.is_empty() {
                out += &format!("Labels: {}\n", m.labels.join(", "));
            }
            if let Some(a) = &m.assignee {
                out += &format!("Assignee: {a}\n");
            }
            if let Some(e) = m.estimate {
                out += &format!("Estimate: {e} pts\n");
            }
            if let Some(c) = m.cycle.and_then(|id| data.cycle(id)) {
                out += &format!("Cycle: {}\n", c.name);
            }
            if let Some(a) = &m.agent {
                out += &format!("Your last report: {}", a.state.label());
                if !a.title.is_empty() {
                    out += &format!(" — {}", a.title);
                }
                out += "\n";
            }
            for a in m.current_answers() {
                out += &format!("Answer to your question: {}\n", a.body.trim());
            }
            if m.open_question().is_some() {
                out += "Your question has no answer yet (get_answers).\n";
            }
        } else {
            out += "Open review comments: 0\n";
        }
        Ok(out)
    }

    fn report(&self, args: &Value, default_agent: Option<&str>) -> Result<String, String> {
        let state = args
            .get("status")
            .and_then(Value::as_str)
            .and_then(AgentState::parse)
            .ok_or("status must be working, blocked or ready_for_review")?;
        let title = text_arg(args, "title", 120);
        let summary = text_arg(args, "summary", 4000);
        if state == AgentState::Blocked && summary.as_deref().unwrap_or("").is_empty() {
            return Err("put your question in summary when you're blocked".into());
        }
        if state == AgentState::ReadyForReview && self.entry.ahead() == 0 {
            return Err(format!(
                "nothing is committed ahead of {}; commit your work before asking for review",
                self.base
            ));
        }
        let agent = text_arg(args, "agent", 40)
            .map(|a| a.trim().to_string())
            .filter(|a| !a.is_empty())
            .or_else(|| default_agent.map(str::to_string));
        let head = self.head();
        let key = self.key.clone();
        board_store::update(&self.repo.common_dir, |d| {
            let now = board_store::now();
            let agent_name = agent
                .as_deref()
                .map(|a| d.add_member(a, board_store::MemberKind::Agent));
            let current = d.current_cycle(now).map(|c| (c.id, c.name.clone()));
            let item = d.item_mut(&key);
            if let Some(name) = &agent_name
                && item.assignee.is_none()
            {
                item.assignee = Some(name.clone());
                item.log(Actor::Agent, format!("Assigned to {name}"));
            }
            if item.cycle.is_none()
                && let Some((id, cname)) = current
            {
                item.cycle = Some(id);
                item.log(Actor::Agent, format!("Added to {cname}"));
            }
            let previous = item.agent.take();
            let title = title
                .clone()
                .or_else(|| previous.as_ref().map(|p| p.title.clone()))
                .unwrap_or_default();
            let mut line = format!("Agent: {}", state.label());
            if let Some(s) = summary.as_deref().filter(|s| !s.is_empty()) {
                let first = s.lines().next().unwrap_or("");
                line += &format!(" — {}", truncate(first, 140));
            }
            item.log(Actor::Agent, line);
            item.agent = Some(AgentReport {
                state,
                title,
                summary: summary.clone().unwrap_or_default(),
                head: head.clone(),
                at: now,
                agent: agent_name.clone().unwrap_or_default(),
            });
        })
        .map_err(|e| e.to_string())?;
        let mut msg = format!("Reported {} for {}.", state.label(), self.key);
        if state == AgentState::ReadyForReview && self.entry.dirty() > 0 {
            msg += &format!(
                " Note: {} uncommitted paths aren't part of the review.",
                self.entry.dirty()
            );
        }
        Ok(msg)
    }

    fn comments(&self, include_resolved: bool) -> Result<String, String> {
        let data = board_store::load(&self.repo.common_dir).map_err(|e| e.to_string())?;
        let Some(meta) = data.item(&self.key) else {
            return Ok("No review comments.".into());
        };
        let head = self.head();
        let shown: Vec<_> = meta
            .comments
            .iter()
            .filter(|c| include_resolved || !c.resolved)
            .collect();
        let mut out = String::new();
        if let Some(r) = &meta.review
            && r.head == head
            && r.verdict == Verdict::ChangesRequested
        {
            out += "The reviewer requested changes.\n\n";
        }
        if shown.is_empty() {
            out += "No open review comments.";
            return Ok(out);
        }
        for c in shown {
            let side = match c.side {
                board_store::Side::Old => " (old side)",
                board_store::Side::New => "",
            };
            let mut flags = Vec::new();
            if c.resolved {
                flags.push("resolved");
            }
            if c.head != head {
                flags.push("outdated");
            }
            let flags = if flags.is_empty() {
                String::new()
            } else {
                format!(" [{}]", flags.join(", "))
            };
            out += &format!("#{} {}:{}{side}{flags}\n", c.id, c.path, c.line);
            if !c.code.is_empty() {
                out += &format!("    {}\n", c.code.trim_end());
            }
            out += &format!("{}\n", c.body.trim());
            for r in &c.replies {
                let who = match r.author {
                    Actor::You => "reviewer",
                    Actor::Agent => "agent",
                };
                out += &format!("  ↳ {who}: {}\n", r.body.trim());
            }
            out += "\n";
        }
        Ok(out.trim_end().to_string())
    }

    fn answers(&self, include_earlier: bool) -> Result<String, String> {
        let data = board_store::load(&self.repo.common_dir).map_err(|e| e.to_string())?;
        let Some(meta) = data.item(&self.key) else {
            return Ok("No answers yet.".into());
        };
        let current: Vec<_> = meta.current_answers();
        let mut out = String::new();
        if let Some(q) = meta.open_question() {
            out += &format!(
                "No answer yet to your question:\n{}\n",
                truncate(q.summary.trim(), 1000)
            );
        }
        for a in &current {
            out += &format!("Answer to your question:\n{}\n\n", a.body.trim());
        }
        if include_earlier {
            let earlier: Vec<_> = meta
                .answers
                .iter()
                .filter(|a| !current.iter().any(|c| std::ptr::eq(*c, *a)))
                .collect();
            for a in earlier {
                out += &format!("Earlier answer:\n{}\n\n", a.body.trim());
            }
        }
        if out.is_empty() {
            out = "No answers yet. Report blocked with your question first.".into();
        }
        Ok(out.trim_end().to_string())
    }

    fn reply(&self, args: &Value) -> Result<String, String> {
        let id = args
            .get("id")
            .and_then(Value::as_u64)
            .ok_or("id must be a comment id from get_review_comments")?;
        let body = text_arg(args, "body", 4000).filter(|b| !b.is_empty());
        let resolved = args.get("resolved").and_then(Value::as_bool);
        if body.is_none() && resolved.is_none() {
            return Err("give a body".into());
        }
        let key = self.key.clone();
        let (found, _) = board_store::update(&self.repo.common_dir, |d| {
            let item = d.item_mut(&key);
            let Some(c) = item.comments.iter_mut().find(|c| c.id == id) else {
                return false;
            };
            if let Some(b) = &body {
                c.replies.push(Reply {
                    author: Actor::Agent,
                    body: b.clone(),
                    at: board_store::now(),
                });
            }
            if let Some(r) = resolved {
                c.resolved = r;
            }
            let what = match resolved {
                Some(true) => "resolved",
                Some(false) => "reopened",
                None => "replied to",
            };
            let line = format!("Agent {what} comment #{id}");
            item.log(Actor::Agent, line);
            true
        })
        .map_err(|e| e.to_string())?;
        if !found {
            return Err(format!("no comment #{id} on {}", self.key));
        }
        Ok(format!("Answered comment #{id}."))
    }

    fn diff(&self, path: Option<&str>) -> Result<String, String> {
        let Some(mb) = &self.entry.merge_base else {
            return Err(format!(
                "{} has no common history with {}",
                self.key, self.base
            ));
        };
        let head = self.head();
        let mut git = Git::read(&self.repo.workdir)
            .args(["diff", "--no-ext-diff", "--no-color", "--end-of-options"])
            .arg(mb.as_str())
            .arg(&head);
        if let Some(p) = path.map(str::trim).filter(|p| !p.is_empty()) {
            git = git.arg("--").arg(p);
        }
        let mut out = git.run().map_err(|e| e.to_string())?;
        if out.is_empty() {
            out = format!("No committed changes against {}.", self.base);
        }
        if out.len() > MAX_DIFF {
            let mut cut = MAX_DIFF;
            while !out.is_char_boundary(cut) {
                cut -= 1;
            }
            out.truncate(cut);
            out += "\n… cut here; ask for one path with `path` to see the rest.";
        }
        if self.entry.dirty() > 0 {
            let st = Git::read(&self.repo.workdir)
                .args(["status", "--porcelain", "--untracked-files=normal"])
                .run()
                .unwrap_or_default();
            out += &format!(
                "\n\nUncommitted (not in the diff above):\n{}",
                st.trim_end()
            );
        }
        Ok(out)
    }
}

fn text_arg(args: &Value, key: &str, max: usize) -> Option<String> {
    args.get(key)
        .and_then(Value::as_str)
        .map(|s| truncate(s.trim(), max).to_string())
}

fn truncate(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut cut = max;
    while !s.is_char_boundary(cut) {
        cut -= 1;
    }
    &s[..cut]
}

fn canon(p: &Path) -> PathBuf {
    crate::cli::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board_store::{LineComment, Side};
    use crate::testutil::TestRepo;

    fn setup() -> (TestRepo, PathBuf) {
        let t = TestRepo::new();
        t.commit("first", &[("a.txt", "one\n")]);
        let wt = t.path().parent().unwrap().join("agent-x");
        t.git(&[
            "worktree",
            "add",
            "-q",
            "-b",
            "agent/x",
            wt.to_str().unwrap(),
        ]);
        (t, wt)
    }

    fn git_in(dir: &Path, args: &[&str]) {
        crate::testutil::test_env(Git::new(dir))
            .args(args)
            .run()
            .unwrap();
    }

    fn call(s: &Server, line: Value) -> Value {
        serde_json::from_str(&s.handle_line(&line.to_string()).unwrap()).unwrap()
    }

    #[test]
    fn handshake_and_tool_list() {
        let s = Server::new(PathBuf::from("."), "9.9.9");
        let r = call(
            &s,
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26"}}),
        );
        assert_eq!(r["result"]["protocolVersion"], "2025-03-26");
        assert_eq!(r["result"]["serverInfo"]["name"], "fuji");
        assert!(
            s.handle_line(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#)
                .is_none()
        );
        let r = call(&s, json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}));
        let names: Vec<&str> = r["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert_eq!(
            names,
            [
                "board_status",
                "report_status",
                "get_review_comments",
                "reply_to_comment",
                "get_answers",
                "get_diff"
            ]
        );
        // Nothing that lands, rebases or removes.
        for n in names {
            assert!(!n.contains("merge") && !n.contains("delete") && !n.contains("rebase"));
        }
        let r = call(&s, json!({"jsonrpc":"2.0","id":3,"method":"nope"}));
        assert_eq!(r["error"]["code"], -32601);
        let r: Value = serde_json::from_str(&s.handle_line("{not json").unwrap()).unwrap();
        assert_eq!(r["error"]["code"], -32700);
    }

    #[test]
    fn agent_reports_reads_and_answers_comments() {
        let (t, wt) = setup();
        std::fs::write(wt.join("b.txt"), "two\n").unwrap();
        let s = Server::new(wt.clone(), "0");
        // Nothing committed yet: ready_for_review is refused.
        let err = s
            .call("report_status", &json!({"status": "ready_for_review"}))
            .unwrap_err();
        assert!(err.contains("commit"), "{err}");
        git_in(&wt, &["add", "b.txt"]);
        git_in(&wt, &["commit", "-q", "-m", "add b"]);
        let ok = s
            .call(
                "report_status",
                &json!({"status": "ready_for_review", "title": "Add b", "summary": "adds b.txt"}),
            )
            .unwrap();
        assert!(ok.contains("ready for review"));
        let status = s.call("board_status", &json!({})).unwrap();
        assert!(status.contains("Branch: agent/x (base main)"), "{status}");
        assert!(status.contains("1 ahead"), "{status}");
        assert!(status.contains("Add b"), "{status}");

        let diff = s.call("get_diff", &json!({})).unwrap();
        assert!(diff.contains("+two"), "{diff}");

        // The reviewer leaves a comment (as the board does).
        let common = Repo::open(&wt).unwrap().common_dir;
        let head = Repo::open(&wt).unwrap().rev_parse("HEAD").unwrap().unwrap();
        board_store::update(&common, |d| {
            let id = d.next_comment_id();
            d.item_mut("agent/x").comments.push(LineComment {
                id,
                path: "b.txt".into(),
                side: Side::New,
                line: 1,
                body: "Use three".into(),
                code: "two".into(),
                head: head.as_str().to_string(),
                author: Actor::You,
                at: 1,
                resolved: false,
                replies: vec![],
            });
        })
        .unwrap();
        let comments = s.call("get_review_comments", &json!({})).unwrap();
        assert!(comments.contains("#1 b.txt:1"), "{comments}");
        assert!(comments.contains("Use three"), "{comments}");
        s.call(
            "reply_to_comment",
            &json!({"id": 1, "body": "done", "resolved": true}),
        )
        .unwrap();
        assert_eq!(
            s.call("get_review_comments", &json!({})).unwrap(),
            "No open review comments."
        );
        let all = s
            .call("get_review_comments", &json!({"include_resolved": true}))
            .unwrap();
        assert!(
            all.contains("[resolved]") && all.contains("agent: done"),
            "{all}"
        );
        assert!(
            s.call("reply_to_comment", &json!({"id": 9, "body": "x"}))
                .is_err()
        );
        drop(t);
    }

    #[test]
    fn started_agents_report_under_their_own_name() {
        let (t, wt) = setup();
        let s = Server::new(wt.clone(), "0").with_agent(Some(" claude-x ".into()));
        s.call("report_status", &json!({"status": "working"}))
            .unwrap();
        let common = Repo::open(&wt).unwrap().common_dir;
        let d = board_store::load(&common).unwrap();
        assert_eq!(
            d.items.get("agent/x").and_then(|m| m.assignee.as_deref()),
            Some("claude-x")
        );
        assert!(
            Server::new(wt, "0")
                .with_agent(Some("  ".into()))
                .agent
                .is_none()
        );
        drop(t);
    }

    #[test]
    fn blocked_agent_reads_the_answer() {
        let (t, wt) = setup();
        let s = Server::new(wt.clone(), "0");
        assert!(
            s.call("report_status", &json!({"status": "blocked"}))
                .is_err(),
            "a question is required"
        );
        s.call(
            "report_status",
            &json!({"status": "blocked", "summary": "Postgres or SQLite?"}),
        )
        .unwrap();
        let none = s.call("get_answers", &json!({})).unwrap();
        assert!(
            none.contains("No answer yet") && none.contains("SQLite?"),
            "{none}"
        );
        let common = Repo::open(&wt).unwrap().common_dir;
        board_store::update(&common, |d| {
            d.item_mut("agent/x")
                .answer("SQLite, keep it simple", Some("phone"))
        })
        .unwrap()
        .0
        .unwrap();
        let got = s.call("get_answers", &json!({})).unwrap();
        assert!(got.contains("SQLite, keep it simple"), "{got}");
        let status = s.call("board_status", &json!({})).unwrap();
        assert!(
            status.contains("Answer to your question: SQLite"),
            "{status}"
        );
        // Working again: the answer is for an earlier question now.
        s.call("report_status", &json!({"status": "working"}))
            .unwrap();
        let after = s.call("get_answers", &json!({})).unwrap();
        assert!(!after.contains("keep it simple"), "{after}");
        let all = s
            .call("get_answers", &json!({"include_earlier": true}))
            .unwrap();
        assert!(all.contains("Earlier answer"), "{all}");
        drop(t);
    }

    #[test]
    fn main_worktree_is_not_on_the_board() {
        let (t, _wt) = setup();
        let s = Server::new(t.path().to_path_buf(), "0");
        let err = s.call("board_status", &json!({})).unwrap_err();
        assert!(err.contains("isn't on the board"), "{err}");
    }
}
