//! What the worktree board remembers about each worktree: priority, labels,
//! a note, review verdicts and line comments, what the agent working there
//! reported, an activity log, and branches landed from the board.
//!
//! Stored as JSON in `<common git dir>/fuji/board.json`, so every worktree
//! of a repository (and `fuji mcp`, which agents run inside worktrees)
//! reads and writes the same file. Writes go through [`update`]: a lock
//! file, read, change, write to a temporary file, rename.
//!
//! Planning data lives here too: cycles (time boxes), estimates in points
//! and assignees (people and agents), shared by the GUI board, yama and
//! `fuji mcp`.
//!
//! [`derive_status`] decides which group a worktree is in; the board and
//! the MCP server both use it, so they always agree.

use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::board::BoardEntry;
use crate::error::{Error, Result};

/// Seconds since the epoch.
pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum Priority {
    #[default]
    None,
    Urgent,
    High,
    Medium,
    Low,
}

impl Priority {
    pub const ALL: [Priority; 5] = [
        Priority::Urgent,
        Priority::High,
        Priority::Medium,
        Priority::Low,
        Priority::None,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Priority::None => "No priority",
            Priority::Urgent => "Urgent",
            Priority::High => "High",
            Priority::Medium => "Medium",
            Priority::Low => "Low",
        }
    }

    /// Sort key: urgent first, none last.
    pub fn rank(self) -> u8 {
        match self {
            Priority::Urgent => 0,
            Priority::High => 1,
            Priority::Medium => 2,
            Priority::Low => 3,
            Priority::None => 4,
        }
    }

    /// The number key that sets it (1 urgent … 4 low, 0 none).
    pub fn from_key(k: &str) -> Option<Priority> {
        Some(match k {
            "0" => Priority::None,
            "1" => Priority::Urgent,
            "2" => Priority::High,
            "3" => Priority::Medium,
            "4" => Priority::Low,
            _ => return None,
        })
    }

    pub fn parse(s: &str) -> Option<Priority> {
        Some(match s.trim().to_ascii_lowercase().as_str() {
            "none" | "" => Priority::None,
            "urgent" => Priority::Urgent,
            "high" => Priority::High,
            "medium" => Priority::Medium,
            "low" => Priority::Low,
            _ => return None,
        })
    }
}

/// Who did something.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Actor {
    /// The person using the board.
    #[default]
    You,
    /// The agent in the worktree, through `fuji mcp`.
    Agent,
}

/// A review verdict from the board.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Approved,
    ChangesRequested,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewMark {
    pub verdict: Verdict,
    /// HEAD it was given for; new commits make it stale.
    pub head: String,
    pub at: i64,
}

/// What an agent says it's doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentState {
    Working,
    /// Stuck; needs an answer.
    Blocked,
    /// Done for now; wants a review.
    ReadyForReview,
}

impl AgentState {
    pub fn parse(s: &str) -> Option<AgentState> {
        Some(
            match s
                .trim()
                .to_ascii_lowercase()
                .replace([' ', '-'], "_")
                .as_str()
            {
                "working" | "in_progress" => AgentState::Working,
                "blocked" | "needs_input" => AgentState::Blocked,
                "ready" | "ready_for_review" | "done" => AgentState::ReadyForReview,
                _ => return None,
            },
        )
    }

    pub fn label(self) -> &'static str {
        match self {
            AgentState::Working => "working",
            AgentState::Blocked => "blocked",
            AgentState::ReadyForReview => "ready for review",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentReport {
    pub state: AgentState,
    /// One line: what the work is (shown as the card's title).
    #[serde(default)]
    pub title: String,
    /// Longer progress text / the question when blocked.
    #[serde(default)]
    pub summary: String,
    /// HEAD when reported.
    #[serde(default)]
    pub head: String,
    pub at: i64,
    /// The agent's name, when it gave one.
    #[serde(default)]
    pub agent: String,
}

/// Which file version a comment's line number counts in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    Old,
    New,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reply {
    pub author: Actor,
    pub body: String,
    pub at: i64,
}

/// A comment on one line of the diff against the base.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineComment {
    pub id: u64,
    pub path: String,
    pub side: Side,
    /// 1-based.
    pub line: u32,
    pub body: String,
    /// The line's text when the comment was made.
    #[serde(default)]
    pub code: String,
    /// HEAD when the comment was made.
    #[serde(default)]
    pub head: String,
    #[serde(default)]
    pub author: Actor,
    pub at: i64,
    #[serde(default)]
    pub resolved: bool,
    #[serde(default)]
    pub replies: Vec<Reply>,
}

/// Your answer to the question an agent asked when it reported `blocked`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Answer {
    pub body: String,
    pub at: i64,
    /// `at` of the blocked report it answers.
    pub report_at: i64,
    /// Where it was written when not on this computer (a paired phone's name).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Activity {
    pub at: i64,
    pub actor: Actor,
    pub text: String,
}

/// Board data for one worktree, keyed by branch name.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ItemMeta {
    #[serde(default)]
    pub priority: Priority,
    #[serde(default)]
    pub labels: Vec<String>,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub review: Option<ReviewMark>,
    /// HEAD the last time it was opened on the board (inbox / unread).
    #[serde(default)]
    pub seen_head: Option<String>,
    /// Agent report time when it was last opened.
    #[serde(default)]
    pub seen_report_at: Option<i64>,
    #[serde(default)]
    pub agent: Option<AgentReport>,
    #[serde(default)]
    pub comments: Vec<LineComment>,
    #[serde(default)]
    pub activity: Vec<Activity>,
    /// Estimate in points (see [`ESTIMATES`]).
    #[serde(default)]
    pub estimate: Option<u8>,
    /// Who owns the work: a person or an agent (a [`Member`] name).
    #[serde(default)]
    pub assignee: Option<String>,
    /// The [`Cycle`] the work is planned in.
    #[serde(default)]
    pub cycle: Option<u32>,
    /// How the board started an agent here (Start agent), if it did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started: Option<StartedAgent>,
    /// Answers to the agent's `blocked` questions, oldest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub answers: Vec<Answer>,
    /// The GitHub or Linear issue this work was started from (an issue
    /// card's Start agent); landing it can close the issue.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issue: Option<IssueRef>,
}

/// Where an issue lives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IssueSource {
    GitHub,
    Linear,
}

impl IssueSource {
    pub fn label(self) -> &'static str {
        match self {
            IssueSource::GitHub => "GitHub",
            IssueSource::Linear => "Linear",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            IssueSource::GitHub => "github",
            IssueSource::Linear => "linear",
        }
    }
}

/// A GitHub or Linear issue on the board: a card waiting to be started
/// ([`BoardData::issues`]), or the issue a worktree's work is for
/// ([`ItemMeta::issue`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssueRef {
    pub source: IssueSource,
    /// What people call it: `#12` (GitHub) or `ENG-123` (Linear).
    pub ident: String,
    /// What the API takes: the issue number (GitHub) or its id (Linear).
    pub id: String,
    /// GitHub: `owner/name` of the repository. Linear: the team's key.
    #[serde(default)]
    pub repo: String,
    /// GitHub: the web host (`github.com` or an Enterprise host).
    #[serde(default)]
    pub host: String,
    pub title: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub labels: Vec<String>,
    /// Linear's priority, mapped (GitHub issues have none).
    #[serde(default)]
    pub priority: Priority,
    /// The branch name the tracker suggests (Linear), else empty.
    #[serde(default)]
    pub branch: String,
    /// When it was put on the board.
    #[serde(default)]
    pub added: i64,
}

impl IssueRef {
    /// The board's key for the card: `issue:github:owner/name#12`,
    /// `issue:linear:ENG-123`.
    pub fn card_key(&self) -> String {
        match self.source {
            IssueSource::GitHub => format!("issue:github:{}{}", self.repo, self.ident),
            IssueSource::Linear => format!("issue:linear:{}", self.ident),
        }
    }

    /// The same issue (also across a title change).
    pub fn same(&self, other: &IssueRef) -> bool {
        self.source == other.source && self.repo == other.repo && self.id == other.id
    }

    /// `#12 Fix login` / `ENG-123 Fix login`.
    pub fn display(&self) -> String {
        format!("{} {}", self.ident, self.title)
    }

    /// The branch Start agent suggests: the tracker's, else
    /// `issue-12-fix-login` / `eng-123-fix-login`.
    pub fn suggested_branch(&self) -> String {
        if !self.branch.trim().is_empty() {
            return self.branch.trim().to_string();
        }
        let id = self.ident.trim_start_matches('#').to_ascii_lowercase();
        let id = match self.source {
            IssueSource::GitHub => format!("issue-{id}"),
            IssueSource::Linear => id,
        };
        let slug = crate::board_agent::slug(&self.title, 40);
        if slug.is_empty() {
            id
        } else {
            format!("{id}-{slug}")
        }
    }

    /// The task handed to the agent: the title, the issue's text and where
    /// it is.
    pub fn task(&self) -> String {
        let mut t = format!("{}: {}", self.ident, self.title.trim());
        let body = self.body.trim();
        if !body.is_empty() {
            t += "\n\n";
            t += body;
        }
        if !self.url.is_empty() {
            t += &format!("\n\n{} issue: {}", self.source.label(), self.url);
        }
        t
    }
}

/// What Start agent did for a worktree: kept so the board can show the
/// task before the agent reports, and who started what where.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct StartedAgent {
    /// The agent's member name (also its assignee), e.g. `claude-fix-login`.
    pub agent: String,
    /// The profile it was started with ("Claude Code").
    #[serde(default)]
    pub profile: String,
    /// Where it runs: "fuji terminal", "herdr", "tmux" or "custom".
    #[serde(default)]
    pub launcher: String,
    /// One line, shown as the title until the agent reports its own.
    #[serde(default)]
    pub task: String,
    /// Everything that was asked of the agent.
    #[serde(default)]
    pub prompt: String,
    /// Who started it (git `user.name`).
    #[serde(default)]
    pub by: String,
    pub at: i64,
}

/// At most this many answers per worktree are kept.
const MAX_ANSWERS: usize = 50;

/// At most this many activity entries per worktree are kept.
const MAX_ACTIVITY: usize = 200;

impl ItemMeta {
    pub fn log(&mut self, actor: Actor, text: impl Into<String>) {
        self.activity.push(Activity {
            at: now(),
            actor,
            text: text.into(),
        });
        if self.activity.len() > MAX_ACTIVITY {
            let drop = self.activity.len() - MAX_ACTIVITY;
            self.activity.drain(..drop);
        }
    }

    /// The agent's report when it is `blocked` and waiting for an answer.
    pub fn open_question(&self) -> Option<&AgentReport> {
        self.agent
            .as_ref()
            .filter(|a| a.state == AgentState::Blocked && !self.answered(a))
    }

    /// Whether `report` has an answer.
    fn answered(&self, report: &AgentReport) -> bool {
        self.answers.iter().any(|a| a.report_at == report.at)
    }

    /// Answers to the agent's current report, oldest first (empty unless it
    /// is `blocked`).
    pub fn current_answers(&self) -> Vec<&Answer> {
        match &self.agent {
            Some(r) if r.state == AgentState::Blocked => self
                .answers
                .iter()
                .filter(|a| a.report_at == r.at)
                .collect(),
            _ => Vec::new(),
        }
    }

    /// Answers the agent's `blocked` question. Refused when it isn't blocked
    /// or the body is empty.
    pub fn answer(
        &mut self,
        body: &str,
        via: Option<&str>,
    ) -> std::result::Result<(), &'static str> {
        let body = body.trim();
        if body.is_empty() {
            return Err("the answer is empty");
        }
        let Some(report) = self
            .agent
            .as_ref()
            .filter(|a| a.state == AgentState::Blocked)
        else {
            return Err("the agent isn't waiting for an answer");
        };
        let report_at = report.at;
        self.answers.push(Answer {
            body: body.to_string(),
            at: now(),
            report_at,
            via: via.map(str::to_string),
        });
        if self.answers.len() > MAX_ANSWERS {
            let drop = self.answers.len() - MAX_ANSWERS;
            self.answers.drain(..drop);
        }
        let first = body.lines().next().unwrap_or("");
        let mut line = format!("Answered: {}", first.chars().take(140).collect::<String>());
        if let Some(v) = via {
            line += &format!(" (from {v})");
        }
        self.log(Actor::You, line);
        Ok(())
    }

    pub fn open_comments(&self) -> usize {
        self.comments.iter().filter(|c| !c.resolved).count()
    }

    /// Changed since last opened on the board: new commits or a newer
    /// agent report. A worktree never opened is unread.
    pub fn unread(&self, head: Option<&str>) -> bool {
        let head_new = match (&self.seen_head, head) {
            (None, _) => true,
            (Some(s), Some(h)) => s != h,
            (Some(_), None) => false,
        };
        let report_new = match (&self.agent, self.seen_report_at) {
            (Some(r), Some(seen)) => r.at > seen,
            (Some(_), None) => true,
            _ => false,
        };
        head_new || report_new
    }
}

/// A branch landed on its base from the board.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LandedRecord {
    pub branch: String,
    pub base: String,
    pub method: String,
    pub tip: String,
    pub at: i64,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub commits: usize,
    #[serde(default)]
    pub estimate: Option<u8>,
    #[serde(default)]
    pub assignee: Option<String>,
    #[serde(default)]
    pub cycle: Option<u32>,
    /// The issue the work was for (copied from the item when it lands).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issue: Option<IssueRef>,
}

/// Point values an estimate can take (Fibonacci, as most teams use).
pub const ESTIMATES: [u8; 5] = [1, 2, 3, 5, 8];

/// The estimate after `cur` (none → 1 → 2 → 3 → 5 → 8 → none).
pub fn next_estimate(cur: Option<u8>) -> Option<u8> {
    match cur {
        None => Some(ESTIMATES[0]),
        Some(v) => ESTIMATES.iter().copied().find(|&e| e > v),
    }
}

/// A time box of work, like a sprint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cycle {
    pub id: u32,
    pub name: String,
    /// Unix seconds, inclusive.
    pub start: i64,
    /// Unix seconds, exclusive.
    pub end: i64,
}

impl Cycle {
    pub fn contains(&self, t: i64) -> bool {
        self.start <= t && t < self.end
    }
    pub fn ended(&self, now: i64) -> bool {
        now >= self.end
    }
}

/// Default cycle length in days.
pub const DEFAULT_CYCLE_DAYS: u32 = 7;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemberKind {
    #[default]
    Person,
    Agent,
}

/// Someone work can be assigned to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Member {
    pub name: String,
    #[serde(default)]
    pub kind: MemberKind,
}

/// Two letters for an avatar: "Ada Lovelace" → "AL", "claude-2" → "C2".
pub fn initials(name: &str) -> String {
    let parts: Vec<&str> = name
        .split(|c: char| c.is_whitespace() || c == '-' || c == '_' || c == '.' || c == '@')
        .filter(|p| !p.is_empty())
        .collect();
    let mut out: String = match parts.as_slice() {
        [] => String::new(),
        [one] => one.chars().take(2).collect(),
        [first, .., last] => first.chars().take(1).chain(last.chars().take(1)).collect(),
    };
    out = out.to_uppercase();
    if out.is_empty() { "?".into() } else { out }
}

/// A saved filter.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SavedView {
    pub name: String,
    #[serde(default)]
    pub search: String,
    #[serde(default)]
    pub labels: Vec<String>,
    #[serde(default)]
    pub priorities: Vec<Priority>,
    #[serde(default)]
    pub statuses: Vec<Status>,
    #[serde(default)]
    pub unread_only: bool,
}

/// Everything in `board.json`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct BoardData {
    #[serde(default)]
    pub version: u32,
    /// The branch worktrees are compared with (None = automatic).
    #[serde(default)]
    pub base: Option<String>,
    #[serde(default)]
    pub items: BTreeMap<String, ItemMeta>,
    #[serde(default)]
    pub landed: Vec<LandedRecord>,
    #[serde(default)]
    pub views: Vec<SavedView>,
    #[serde(default)]
    pub next_id: u64,
    #[serde(default)]
    pub cycles: Vec<Cycle>,
    #[serde(default)]
    pub members: Vec<Member>,
    /// Length of new cycles in days (None = [`DEFAULT_CYCLE_DAYS`]).
    #[serde(default)]
    pub cycle_days: Option<u32>,
    /// GitHub / Linear issues put on the board and not started yet.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub issues: Vec<IssueRef>,
}

/// At most this many issue cards are kept.
const MAX_ISSUES: usize = 300;

/// At most this many landed records are kept.
const MAX_LANDED: usize = 100;

impl BoardData {
    pub fn item(&self, key: &str) -> Option<&ItemMeta> {
        self.items.get(key)
    }

    pub fn item_mut(&mut self, key: &str) -> &mut ItemMeta {
        self.items.entry(key.to_string()).or_default()
    }

    pub fn next_comment_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    /// Puts issues on the board as cards; ones already there (as a card or
    /// as the issue of a worktree) are only refreshed. Returns how many
    /// were new.
    pub fn add_issues(&mut self, issues: Vec<IssueRef>, now: i64) -> usize {
        let mut added = 0;
        for mut i in issues {
            if let Some(card) = self.issues.iter_mut().find(|c| c.same(&i)) {
                i.added = card.added;
                *card = i;
                continue;
            }
            if self
                .items
                .values()
                .any(|m| m.issue.as_ref().is_some_and(|w| w.same(&i)))
            {
                continue;
            }
            i.added = now;
            self.issues.push(i);
            added += 1;
        }
        if self.issues.len() > MAX_ISSUES {
            let drop = self.issues.len() - MAX_ISSUES;
            self.issues.drain(..drop);
        }
        added
    }

    /// The issue card with this [`IssueRef::card_key`].
    pub fn issue_card(&self, card_key: &str) -> Option<&IssueRef> {
        self.issues.iter().find(|i| i.card_key() == card_key)
    }

    /// Takes the card off the board.
    pub fn remove_issue(&mut self, card_key: &str) -> Option<IssueRef> {
        let at = self.issues.iter().position(|i| i.card_key() == card_key)?;
        Some(self.issues.remove(at))
    }

    /// An agent was started on the issue in the worktree `key`: the card
    /// leaves the board and the worktree remembers the issue.
    pub fn link_issue(&mut self, key: &str, issue: &IssueRef) {
        self.issues.retain(|c| !c.same(issue));
        let item = self.item_mut(key);
        item.issue = Some(issue.clone());
        // The tracker's priority and labels come along unless set already.
        if item.priority == Priority::None {
            item.priority = issue.priority;
        }
        for l in &issue.labels {
            if !item.labels.iter().any(|x| x.eq_ignore_ascii_case(l)) {
                item.labels.push(l.clone());
            }
        }
        item.log(Actor::You, format!("Started from {}", issue.display()));
    }

    pub fn push_landed(&mut self, r: LandedRecord) {
        self.landed.push(r);
        if self.landed.len() > MAX_LANDED {
            let drop = self.landed.len() - MAX_LANDED;
            self.landed.drain(..drop);
        }
    }

    /// Every label in use, sorted.
    pub fn all_labels(&self) -> Vec<String> {
        let mut out: Vec<String> = self
            .items
            .values()
            .flat_map(|i| i.labels.iter().cloned())
            .collect();
        out.sort_by_key(|l| l.to_lowercase());
        out.dedup();
        out
    }

    pub fn cycle(&self, id: u32) -> Option<&Cycle> {
        self.cycles.iter().find(|c| c.id == id)
    }

    /// The cycle running at `now`.
    pub fn current_cycle(&self, now: i64) -> Option<&Cycle> {
        self.cycles.iter().find(|c| c.contains(now))
    }

    /// The first cycle that starts after `now`.
    pub fn next_cycle(&self, now: i64) -> Option<&Cycle> {
        self.cycles
            .iter()
            .filter(|c| c.start > now)
            .min_by_key(|c| c.start)
    }

    /// Adds a cycle of `days` days (default [`DEFAULT_CYCLE_DAYS`]) after
    /// the last one, or from `now` when none is running or planned.
    /// Returns its id.
    pub fn plan_cycle(&mut self, now: i64, days: Option<u32>) -> u32 {
        let days = days
            .or(self.cycle_days)
            .unwrap_or(DEFAULT_CYCLE_DAYS)
            .clamp(1, 90);
        self.cycle_days = Some(days);
        let start = self
            .cycles
            .iter()
            .map(|c| c.end)
            .max()
            .unwrap_or(0)
            .max(now);
        let id = self.cycles.iter().map(|c| c.id).max().unwrap_or(0) + 1;
        self.cycles.push(Cycle {
            id,
            name: format!("Cycle {id}"),
            start,
            end: start + i64::from(days) * 86_400,
        });
        id
    }

    /// Ends the running cycle now (the next planned one starts now too)
    /// and carries its unfinished work over. Returns how many moved.
    pub fn end_cycle(&mut self, now: i64) -> usize {
        let Some(cur) = self.current_cycle(now).map(|c| c.id) else {
            return 0;
        };
        if let Some(c) = self.cycles.iter_mut().find(|c| c.id == cur) {
            c.end = now;
        }
        if let Some(next) = self.next_cycle(now - 1).map(|c| c.id)
            && let Some(c) = self.cycles.iter_mut().find(|c| c.id == next)
            && c.start > now
        {
            let len = c.end - c.start;
            c.start = now;
            c.end = now + len;
        }
        self.roll_over(now)
    }

    /// Whether [`Self::roll_over`] would move anything.
    pub fn needs_roll_over(&self, now: i64) -> bool {
        self.current_cycle(now).is_some()
            && self.items.values().any(|i| {
                i.cycle
                    .and_then(|c| self.cycle(c))
                    .is_some_and(|c| c.ended(now))
            })
    }

    /// Moves live work planned in a cycle that has ended into the running
    /// cycle, like a team carrying over unfinished issues. Returns how many
    /// items moved.
    pub fn roll_over(&mut self, now: i64) -> usize {
        let Some(cur) = self.current_cycle(now).map(|c| (c.id, c.name.clone())) else {
            return 0;
        };
        let ended: Vec<u32> = self
            .cycles
            .iter()
            .filter(|c| c.ended(now))
            .map(|c| c.id)
            .collect();
        let mut moved = 0;
        for item in self.items.values_mut() {
            if item.cycle.is_some_and(|c| ended.contains(&c)) {
                item.cycle = Some(cur.0);
                item.log(Actor::You, format!("Carried over to {}", cur.1));
                moved += 1;
            }
        }
        moved
    }

    /// Adds `name` to the members (matched without case); returns the
    /// stored spelling.
    pub fn add_member(&mut self, name: &str, kind: MemberKind) -> String {
        let name = name.trim();
        if let Some(m) = self
            .members
            .iter()
            .find(|m| m.name.eq_ignore_ascii_case(name))
        {
            return m.name.clone();
        }
        self.members.push(Member {
            name: name.to_string(),
            kind,
        });
        name.to_string()
    }

    pub fn member(&self, name: &str) -> Option<&Member> {
        self.members
            .iter()
            .find(|m| m.name.eq_ignore_ascii_case(name))
    }

    /// Drops data of branches that no longer have a worktree, keeping
    /// those with comments or notes for a week.
    pub fn forget_missing(&mut self, live: &[String]) {
        let cutoff = now() - 7 * 24 * 3600;
        self.items
            .retain(|k, v| live.contains(k) || v.activity.last().is_some_and(|a| a.at > cutoff));
    }
}

// ---------------------------------------------------------------- status

/// The board's groups, in display order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// The agent is blocked and asks something.
    NeedsInput,
    /// Committed work waiting for a review.
    InReview,
    /// Approved for this HEAD: ready to land.
    Approved,
    /// Changes requested and no new commits since.
    ChangesRequested,
    /// Uncommitted changes, or the agent says it's working.
    InProgress,
    /// Nothing ahead of the base.
    NoChanges,
    /// A GitHub / Linear issue on the board with no worktree yet.
    Todo,
    /// Landed from the board (a record; the worktree is gone).
    Landed,
}

impl Status {
    pub const ALL: [Status; 8] = [
        Status::NeedsInput,
        Status::InReview,
        Status::Approved,
        Status::ChangesRequested,
        Status::InProgress,
        Status::NoChanges,
        Status::Todo,
        Status::Landed,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Status::NeedsInput => "Needs input",
            Status::InReview => "In review",
            Status::Approved => "Approved",
            Status::ChangesRequested => "Changes requested",
            Status::InProgress => "In progress",
            Status::NoChanges => "No changes",
            Status::Todo => "Issues",
            Status::Landed => "Landed",
        }
    }

    /// Glyph shown with the status colour (never colour alone).
    pub fn glyph(self) -> &'static str {
        match self {
            Status::NeedsInput => "?",
            Status::InReview => "◉",
            Status::Approved => "✓",
            Status::ChangesRequested => "↺",
            Status::InProgress => "◐",
            Status::NoChanges => "○",
            Status::Todo => "◇",
            Status::Landed => "⬤",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Status::NeedsInput => "needs_input",
            Status::InReview => "in_review",
            Status::Approved => "approved",
            Status::ChangesRequested => "changes_requested",
            Status::InProgress => "in_progress",
            Status::NoChanges => "no_changes",
            Status::Todo => "todo",
            Status::Landed => "landed",
        }
    }
}

/// Which group a live worktree is in.
pub fn derive_status(entry: &BoardEntry, meta: Option<&ItemMeta>) -> Status {
    let head = entry.worktree.head.as_deref().unwrap_or("");
    let agent = meta.and_then(|m| m.agent.as_ref());
    if let Some(mark) = meta.and_then(|m| m.review.as_ref())
        && mark.head == head
        && entry.dirty() == 0
        && !agent.is_some_and(|a| a.at > mark.at)
    {
        return match mark.verdict {
            Verdict::Approved => Status::Approved,
            Verdict::ChangesRequested => Status::ChangesRequested,
        };
    }
    if agent.is_some_and(|a| a.state == AgentState::Blocked) {
        // Answered: the agent has what it asked for and carries on.
        return if meta.and_then(ItemMeta::open_question).is_some() {
            Status::NeedsInput
        } else {
            Status::InProgress
        };
    }
    if entry.dirty() > 0 || entry.operation.is_some() {
        return Status::InProgress;
    }
    if agent.is_some_and(|a| a.state == AgentState::Working && a.head == head) {
        return Status::InProgress;
    }
    if entry.ahead() > 0 {
        return Status::InReview;
    }
    // Started from the board and nothing to show yet: the agent is at work.
    if agent.is_none() && meta.is_some_and(|m| m.started.is_some()) {
        return Status::InProgress;
    }
    Status::NoChanges
}

// ----------------------------------------------------------------- file

/// `<common dir>/fuji/board.json`.
pub fn path_for(common_dir: &Path) -> PathBuf {
    common_dir.join("fuji").join("board.json")
}

/// Reads the board data; a missing file is empty data.
pub fn load(common_dir: &Path) -> Result<BoardData> {
    let p = path_for(common_dir);
    match std::fs::read_to_string(&p) {
        Ok(s) if s.trim().is_empty() => Ok(BoardData::default()),
        Ok(s) => serde_json::from_str(&s)
            .map_err(|e| Error::Other(format!("{} is not valid: {e}", p.display()))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(BoardData::default()),
        Err(e) => Err(e.into()),
    }
}

/// Modification time of the file, to notice other writers.
pub fn stamp(common_dir: &Path) -> Option<SystemTime> {
    std::fs::metadata(path_for(common_dir))
        .and_then(|m| m.modified())
        .ok()
}

struct Lock(PathBuf);

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn lock(common_dir: &Path) -> Result<Lock> {
    let dir = common_dir.join("fuji");
    std::fs::create_dir_all(&dir)?;
    let p = dir.join("board.json.lock");
    for _ in 0..400 {
        match OpenOptions::new().write(true).create_new(true).open(&p) {
            Ok(_) => return Ok(Lock(p)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                // A writer that crashed leaves its lock: take it after 10 s.
                let stale = std::fs::metadata(&p)
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| t.elapsed().ok())
                    .is_some_and(|age| age > Duration::from_secs(10));
                if stale {
                    let _ = std::fs::remove_file(&p);
                } else {
                    std::thread::sleep(Duration::from_millis(15));
                }
            }
            // Windows refuses to create a file whose delete is still
            // pending (the last writer just let go): try again shortly.
            Err(e) if cfg!(windows) && e.kind() == std::io::ErrorKind::PermissionDenied => {
                std::thread::sleep(Duration::from_millis(15));
            }
            Err(e) => return Err(e.into()),
        }
    }
    Err(Error::Other(
        "the board file is locked by another process".into(),
    ))
}

/// Records a branch landed from the board: a landed record that keeps the
/// item's estimate, assignee and cycle (so cycle progress counts it), and
/// then either forgets the item (`gone`: its worktree was removed) or
/// clears its review and logs the landing.
pub fn record_landed(common_dir: &Path, record: LandedRecord, gone: bool) -> Result<()> {
    update(common_dir, move |d| {
        let mut record = record;
        let key = record.branch.clone();
        if let Some(m) = d.item(&key) {
            record.estimate = m.estimate;
            record.assignee = m.assignee.clone();
            record.cycle = m.cycle;
            if record.issue.is_none() {
                record.issue = m.issue.clone();
            }
        }
        let base = record.base.clone();
        d.push_landed(record);
        if gone {
            d.items.remove(&key);
        } else {
            let item = d.item_mut(&key);
            item.review = None;
            item.log(Actor::You, format!("Landed on {base}"));
        }
    })
    .map(|_| ())
}

/// Reads, changes with `f` and writes the board data, holding the lock.
/// Returns `f`'s result and the data as written.
pub fn update<T>(common_dir: &Path, f: impl FnOnce(&mut BoardData) -> T) -> Result<(T, BoardData)> {
    let _lock = lock(common_dir)?;
    let mut data = load(common_dir)?;
    let out = f(&mut data);
    data.version = 1;
    let p = path_for(common_dir);
    let tmp = p.with_extension(format!("json.{}.tmp", std::process::id()));
    let json = serde_json::to_string_pretty(&data)
        .map_err(|e| Error::Other(format!("could not write board data: {e}")))?;
    std::fs::write(&tmp, json)?;
    replace_file(&tmp, &p)?;
    Ok((out, data))
}

/// Moves `tmp` over `dest`. On Windows a reader or a virus scanner can hold
/// `dest` open for a moment, so a refused rename is tried a few more times.
fn replace_file(tmp: &Path, dest: &Path) -> std::io::Result<()> {
    let mut tries = 0;
    loop {
        match std::fs::rename(tmp, dest) {
            Err(e)
                if cfg!(windows)
                    && e.kind() == std::io::ErrorKind::PermissionDenied
                    && tries < 40 =>
            {
                tries += 1;
                std::thread::sleep(Duration::from_millis(25));
            }
            other => return other,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board::{BoardEntry, DiffStat};
    use crate::worktree::{AheadBehind, Worktree};

    fn entry(head: &str, ahead: usize, dirty: usize) -> BoardEntry {
        BoardEntry {
            worktree: Worktree {
                path: PathBuf::from("/tmp/x"),
                head: Some(head.into()),
                branch: Some("x".into()),
                is_main: false,
                is_bare: false,
                is_detached: false,
                locked: None,
                prunable: None,
                changed_files: Some(dirty),
                ahead_behind: Some(AheadBehind { ahead, behind: 0 }),
            },
            merge_base: None,
            stat: DiffStat::default(),
            head_commit: None,
            commits: Vec::new(),
            conflicts: Some(Vec::new()),
            operation: None,
            upstream: None,
        }
    }

    fn issue(source: IssueSource, ident: &str, id: &str) -> IssueRef {
        IssueRef {
            source,
            ident: ident.into(),
            id: id.into(),
            repo: if source == IssueSource::GitHub {
                "acme/app".into()
            } else {
                "ENG".into()
            },
            host: "github.com".into(),
            title: "Fix the login loop".into(),
            body: "It loops.".into(),
            url: "https://example.com/i".into(),
            labels: vec!["bug".into()],
            priority: Priority::High,
            branch: String::new(),
            added: 0,
        }
    }

    #[test]
    fn issue_cards_start_and_land() {
        let gh = issue(IssueSource::GitHub, "#12", "12");
        let lin = issue(IssueSource::Linear, "ENG-4", "uuid-4");
        assert_eq!(gh.suggested_branch(), "issue-12-fix-the-login-loop");
        assert_eq!(lin.suggested_branch(), "eng-4-fix-the-login-loop");
        assert!(
            gh.task()
                .starts_with("#12: Fix the login loop\n\nIt loops.")
        );
        assert!(gh.task().ends_with("GitHub issue: https://example.com/i"));

        let mut d = BoardData::default();
        assert_eq!(d.add_issues(vec![gh.clone(), lin.clone()], 50), 2);
        // Added again (a new title): refreshed, not doubled; keeps its time.
        let mut renamed = gh.clone();
        renamed.title = "Fix login".into();
        assert_eq!(d.add_issues(vec![renamed], 99), 0);
        assert_eq!(d.issues.len(), 2);
        assert_eq!(d.issues[0].title, "Fix login");
        assert_eq!(d.issues[0].added, 50);
        assert!(d.issue_card("issue:github:acme/app#12").is_some());

        d.link_issue("issue-12-fix", &gh);
        assert_eq!(d.issues.len(), 1, "the card left the board");
        let item = d.item("issue-12-fix").unwrap();
        assert_eq!(item.issue.as_ref().unwrap().id, "12");
        assert_eq!(item.priority, Priority::High);
        assert_eq!(item.labels, ["bug"]);
        // Already worked on: adding it again puts no card back.
        assert_eq!(d.add_issues(vec![gh.clone()], 100), 0);
        assert_eq!(d.remove_issue("issue:linear:ENG-4").unwrap().id, "uuid-4");
        assert!(d.issues.is_empty());

        // Old files have no issues; empty lists aren't written.
        let old: BoardData = serde_json::from_str("{}").unwrap();
        assert!(old.issues.is_empty());
        assert!(!serde_json::to_string(&old).unwrap().contains("issues"));
    }

    #[test]
    fn landing_keeps_the_issue() {
        let dir = std::env::temp_dir().join(format!("fuji-issue-land-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let gh = issue(IssueSource::GitHub, "#12", "12");
        update(&dir, |d| d.link_issue("b", &gh)).unwrap();
        let record = LandedRecord {
            branch: "b".into(),
            base: "main".into(),
            method: "rebase".into(),
            tip: "t".into(),
            at: 1,
            title: String::new(),
            commits: 1,
            estimate: None,
            assignee: None,
            cycle: None,
            issue: None,
        };
        record_landed(&dir, record, true).unwrap();
        let d = load(&dir).unwrap();
        assert_eq!(d.landed[0].issue.as_ref().unwrap().ident, "#12");
        assert!(d.item("b").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn answering_a_blocked_agent() {
        let mut m = ItemMeta::default();
        assert!(m.answer("yes", None).is_err(), "nothing asked");
        m.agent = Some(AgentReport {
            state: AgentState::Blocked,
            title: String::new(),
            summary: "Postgres or SQLite?".into(),
            head: "a".into(),
            at: 5,
            agent: "claude-1".into(),
        });
        assert_eq!(
            derive_status(&entry("a", 2, 0), Some(&m)),
            Status::NeedsInput
        );
        assert!(m.open_question().is_some());
        assert!(m.answer("   ", None).is_err());
        m.answer("SQLite", Some("Mee's iPhone")).unwrap();
        assert!(m.open_question().is_none());
        assert_eq!(m.current_answers().len(), 1);
        assert_eq!(m.current_answers()[0].via.as_deref(), Some("Mee's iPhone"));
        // Answered: back in progress until the agent reports again.
        assert_eq!(
            derive_status(&entry("a", 2, 0), Some(&m)),
            Status::InProgress
        );
        assert!(m.activity.last().unwrap().text.contains("SQLite"));
        // A new question needs a new answer.
        m.agent.as_mut().unwrap().at = 9;
        assert!(m.open_question().is_some());
        assert!(m.current_answers().is_empty());
        assert_eq!(
            derive_status(&entry("a", 2, 0), Some(&m)),
            Status::NeedsInput
        );
        // Old files without answers still load.
        let old: ItemMeta = serde_json::from_str("{}").unwrap();
        assert!(old.answers.is_empty());
        assert!(!serde_json::to_string(&old).unwrap().contains("answers"));
    }

    #[test]
    fn status_follows_work_and_reviews() {
        assert_eq!(derive_status(&entry("a", 0, 0), None), Status::NoChanges);
        assert_eq!(derive_status(&entry("a", 2, 0), None), Status::InReview);
        assert_eq!(derive_status(&entry("a", 2, 3), None), Status::InProgress);

        let mut m = ItemMeta {
            review: Some(ReviewMark {
                verdict: Verdict::Approved,
                head: "a".into(),
                at: 10,
            }),
            ..Default::default()
        };
        assert_eq!(derive_status(&entry("a", 2, 0), Some(&m)), Status::Approved);
        // New commits make the verdict stale.
        assert_eq!(derive_status(&entry("b", 3, 0), Some(&m)), Status::InReview);

        m.review.as_mut().unwrap().verdict = Verdict::ChangesRequested;
        assert_eq!(
            derive_status(&entry("a", 2, 0), Some(&m)),
            Status::ChangesRequested
        );
        // The agent saying it's ready again (after the verdict) puts it back
        // in review.
        m.agent = Some(AgentReport {
            state: AgentState::ReadyForReview,
            title: String::new(),
            summary: String::new(),
            head: "a".into(),
            at: 20,
            agent: String::new(),
        });
        assert_eq!(derive_status(&entry("a", 2, 0), Some(&m)), Status::InReview);
        m.agent.as_mut().unwrap().state = AgentState::Blocked;
        assert_eq!(
            derive_status(&entry("a", 2, 0), Some(&m)),
            Status::NeedsInput
        );
        m.agent.as_mut().unwrap().state = AgentState::Working;
        assert_eq!(
            derive_status(&entry("a", 2, 0), Some(&m)),
            Status::InProgress
        );
        // A "working" report for an older HEAD doesn't hold it there.
        assert_eq!(derive_status(&entry("c", 2, 0), Some(&m)), Status::InReview);
    }

    #[test]
    fn unread_tracks_head_and_reports() {
        let mut m = ItemMeta::default();
        assert!(m.unread(Some("a")));
        m.seen_head = Some("a".into());
        assert!(!m.unread(Some("a")));
        assert!(m.unread(Some("b")));
        m.agent = Some(AgentReport {
            state: AgentState::Working,
            title: String::new(),
            summary: String::new(),
            head: "a".into(),
            at: 5,
            agent: String::new(),
        });
        m.seen_report_at = Some(4);
        assert!(m.unread(Some("a")));
        m.seen_report_at = Some(5);
        assert!(!m.unread(Some("a")));
    }

    #[test]
    fn update_round_trips_and_locks() {
        let dir = tempfile::tempdir().unwrap();
        let common = dir.path();
        assert_eq!(load(common).unwrap(), BoardData::default());
        let (id, _) = update(common, |d| {
            let id = d.next_comment_id();
            let item = d.item_mut("feat");
            item.priority = Priority::High;
            item.labels.push("ui".into());
            item.log(Actor::You, "Set priority to High");
            id
        })
        .unwrap();
        assert_eq!(id, 1);
        let d = load(common).unwrap();
        assert_eq!(d.item("feat").unwrap().priority, Priority::High);
        assert_eq!(d.all_labels(), vec!["ui".to_string()]);
        assert!(!common.join("fuji/board.json.lock").exists());

        // Many writers in parallel don't lose updates.
        let handles: Vec<_> = (0..8)
            .map(|_| {
                let c = common.to_path_buf();
                std::thread::spawn(move || {
                    for _ in 0..10 {
                        update(&c, |d| {
                            d.next_comment_id();
                        })
                        .unwrap();
                    }
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
        assert_eq!(load(common).unwrap().next_id, 81);
    }

    #[test]
    fn parses_names() {
        assert_eq!(
            AgentState::parse("Ready for review"),
            Some(AgentState::ReadyForReview)
        );
        assert_eq!(AgentState::parse("blocked"), Some(AgentState::Blocked));
        assert_eq!(Priority::parse("HIGH"), Some(Priority::High));
        assert_eq!(Priority::from_key("1"), Some(Priority::Urgent));
    }

    #[test]
    fn estimates_cycle_through_fibonacci() {
        let mut e = None;
        let mut seen = vec![];
        for _ in 0..6 {
            e = next_estimate(e);
            seen.push(e);
        }
        assert_eq!(
            seen,
            vec![Some(1), Some(2), Some(3), Some(5), Some(8), None]
        );
        assert_eq!(next_estimate(Some(4)), Some(5));
    }

    #[test]
    fn initials_for_people_and_agents() {
        assert_eq!(initials("Ada Lovelace"), "AL");
        assert_eq!(initials("claude-2"), "C2");
        assert_eq!(initials("mee"), "ME");
        assert_eq!(initials("  "), "?");
    }

    #[test]
    fn members_dedupe_without_case() {
        let mut d = BoardData::default();
        assert_eq!(d.add_member("Claude-1", MemberKind::Agent), "Claude-1");
        assert_eq!(d.add_member("claude-1", MemberKind::Person), "Claude-1");
        assert_eq!(d.members.len(), 1);
        assert_eq!(d.member("CLAUDE-1").unwrap().kind, MemberKind::Agent);
    }

    #[test]
    fn cycles_plan_end_and_carry_over() {
        let day = 86_400;
        let mut d = BoardData::default();
        let c1 = d.plan_cycle(1000, Some(7));
        let c2 = d.plan_cycle(1000, None);
        assert_eq!(d.cycle(c2).unwrap().start, 1000 + 7 * day);
        assert_eq!(d.current_cycle(1000).unwrap().id, c1);
        assert_eq!(d.next_cycle(1000).unwrap().id, c2);
        d.item_mut("a").cycle = Some(c1);
        d.item_mut("b").cycle = Some(c2);
        d.item_mut("c");
        // Ending early pulls the next cycle forward and carries work over.
        let now = 1000 + 2 * day;
        assert_eq!(d.end_cycle(now), 1);
        let cur = d.current_cycle(now).unwrap();
        assert_eq!(cur.id, c2);
        assert_eq!(cur.end - cur.start, 7 * day);
        assert_eq!(d.item("a").unwrap().cycle, Some(c2));
        assert!(
            d.item("a")
                .unwrap()
                .activity
                .last()
                .unwrap()
                .text
                .contains("Carried over")
        );
        assert_eq!(d.item("c").unwrap().cycle, None);
        // Nothing running: nothing to carry.
        assert_eq!(d.roll_over(now + 30 * day), 0);
        // A cycle planned after a gap starts now, not in the past.
        let c3 = d.plan_cycle(now + 30 * day, None);
        assert_eq!(d.cycle(c3).unwrap().start, now + 30 * day);
        assert_eq!(d.roll_over(now + 30 * day), 2);
        assert_eq!(d.item("a").unwrap().cycle, Some(c3));
    }
}
