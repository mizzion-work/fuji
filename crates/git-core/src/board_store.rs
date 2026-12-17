//! What the worktree board remembers about each worktree: priority, labels,
//! a note, review verdicts and line comments, what the agent working there
//! reported, an activity log, and branches landed from the board.
//!
//! Stored as JSON in `<common git dir>/fuji/board.json`, so every worktree
//! of a repository (and `fuji mcp`, which agents run inside worktrees)
//! reads and writes the same file. Writes go through [`update`]: a lock
//! file, read, change, write to a temporary file, rename.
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
}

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
}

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
    /// Landed from the board (a record; the worktree is gone).
    Landed,
}

impl Status {
    pub const ALL: [Status; 7] = [
        Status::NeedsInput,
        Status::InReview,
        Status::Approved,
        Status::ChangesRequested,
        Status::InProgress,
        Status::NoChanges,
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
        return Status::NeedsInput;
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
    for _ in 0..200 {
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
            Err(e) => return Err(e.into()),
        }
    }
    Err(Error::Other(
        "the board file is locked by another process".into(),
    ))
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
    std::fs::rename(&tmp, &p)?;
    Ok((out, data))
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
}
