//! Pure logic of the worktree board: rows, views, grouping, keyboard order,
//! CI summary and the review text handed to an agent.

use std::collections::HashMap;

use forge::{Check, ChecksState};
use git_core::board::BoardEntry;
use git_core::board_store::{
    self, AgentState, BoardData, ItemMeta, LandedRecord, Priority, SavedView, Status, Verdict,
};
use git_core::diff::FileDiff;

use crate::diff_view::lines::{LineRef, LineSide};

/// CI of a branch head.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Ci {
    /// No forge connection, or not asked yet.
    #[default]
    Unknown,
    Loading,
    /// The head isn't on the remote (no upstream, or the forge doesn't
    /// know the commit).
    NotPushed,
    /// Pushed, no checks ran.
    None,
    Pending,
    Passing,
    Failing,
    Neutral,
}

impl Ci {
    /// Glyph shown before the word: never colour alone.
    pub fn glyph(self) -> &'static str {
        match self {
            Ci::Passing => "✓",
            Ci::Failing => "✕",
            Ci::Pending => "●",
            Ci::Neutral | Ci::None => "–",
            Ci::NotPushed => "↑",
            Ci::Unknown | Ci::Loading => "",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Ci::Unknown => "",
            Ci::Loading => "Checking CI…",
            Ci::NotPushed => "Not pushed",
            Ci::None => "No checks",
            Ci::Pending => "CI running",
            Ci::Passing => "CI passed",
            Ci::Failing => "CI failed",
            Ci::Neutral => "CI skipped",
        }
    }

    /// Worth asking the forge again on the next poll.
    pub fn stale(self) -> bool {
        matches!(self, Ci::Pending | Ci::Unknown)
    }
}

pub fn ci_from_checks(checks: &[Check]) -> Ci {
    match forge::summarize_checks(checks.iter().map(|c| &c.state)) {
        None => Ci::None,
        Some(ChecksState::Success) => Ci::Passing,
        Some(ChecksState::Failure) => Ci::Failing,
        Some(ChecksState::Pending) => Ci::Pending,
        Some(ChecksState::Neutral) => Ci::Neutral,
    }
}

/// Which rows the board shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ViewSel {
    #[default]
    All,
    /// Changed since last opened.
    Inbox,
    /// Approved: ready to land.
    Ready,
    Saved(usize),
}

/// One line of the board: a live worktree or a landed record.
#[derive(Debug, Clone)]
pub struct Row {
    /// Branch name (or directory name when detached); the store key.
    pub key: String,
    pub entry: Option<BoardEntry>,
    pub landed: Option<LandedRecord>,
    pub status: Status,
    pub title: String,
    pub unread: bool,
    pub priority: Priority,
    pub labels: Vec<String>,
    pub open_comments: usize,
    /// Unix seconds of the last thing that happened (commit, report, land).
    pub updated: i64,
    pub summary: String,
}

impl Row {
    pub fn head(&self) -> Option<&str> {
        self.entry.as_ref().and_then(|e| e.worktree.head.as_deref())
    }
}

/// Builds rows for every live worktree, then the landed records.
pub fn rows(entries: &[BoardEntry], data: &BoardData) -> Vec<Row> {
    let mut out: Vec<Row> = entries
        .iter()
        .map(|e| {
            let key = e.name();
            let meta = data.item(&key);
            let head = e.worktree.head.as_deref();
            let commit_time = e.head_commit.as_ref().map_or(0, |c| c.time);
            let report_time = meta.and_then(|m| m.agent.as_ref()).map_or(0, |a| a.at);
            Row {
                status: board_store::derive_status(e, meta),
                title: title_for(e, meta),
                unread: meta.is_none_or(|m| m.unread(head)),
                priority: meta.map_or(Priority::None, |m| m.priority),
                labels: meta.map_or_else(Vec::new, |m| m.labels.clone()),
                open_comments: meta.map_or(0, ItemMeta::open_comments),
                updated: commit_time.max(report_time),
                summary: meta
                    .and_then(|m| m.agent.as_ref())
                    .map(|a| a.summary.clone())
                    .unwrap_or_default(),
                key,
                entry: Some(e.clone()),
                landed: None,
            }
        })
        .collect();
    for r in data.landed.iter().rev() {
        out.push(Row {
            key: format!("landed:{}:{}", r.branch, r.at),
            entry: None,
            landed: Some(r.clone()),
            status: Status::Landed,
            title: if r.title.is_empty() {
                r.branch.clone()
            } else {
                r.title.clone()
            },
            unread: false,
            priority: Priority::None,
            labels: Vec::new(),
            open_comments: 0,
            updated: r.at,
            summary: String::new(),
        });
    }
    out
}

/// The agent's title, else the last commit's subject, else the branch.
pub fn title_for(e: &BoardEntry, meta: Option<&ItemMeta>) -> String {
    if let Some(t) = meta
        .and_then(|m| m.agent.as_ref())
        .map(|a| a.title.trim())
        .filter(|t| !t.is_empty())
    {
        return t.to_string();
    }
    if let Some(c) = e.commits.first().or(e.head_commit.as_ref())
        && e.ahead() > 0
    {
        return c.subject.clone();
    }
    e.name()
}

/// What a view keeps.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Filter {
    pub search: String,
    pub unread_only: bool,
    pub statuses: Vec<Status>,
    pub labels: Vec<String>,
    pub priorities: Vec<Priority>,
    /// Show landed records.
    pub landed: bool,
}

pub fn filter_for(view: ViewSel, search: &str, saved: &[SavedView]) -> Filter {
    let mut f = Filter {
        search: search.trim().to_string(),
        landed: true,
        ..Default::default()
    };
    apply_query(&mut f);
    match view {
        ViewSel::All => {}
        ViewSel::Inbox => {
            f.unread_only = true;
            f.landed = false;
        }
        ViewSel::Ready => {
            f.statuses = vec![Status::Approved];
            f.landed = false;
        }
        ViewSel::Saved(i) => {
            if let Some(v) = saved.get(i) {
                if f.search.is_empty() {
                    f.search = v.search.clone();
                }
                f.unread_only = v.unread_only;
                f.statuses = v.statuses.clone();
                f.labels = v.labels.clone();
                f.priorities = v.priorities.clone();
                f.landed = v.statuses.is_empty() || v.statuses.contains(&Status::Landed);
            }
        }
    }
    f
}

/// Moves `label:x`, `p:urgent` and `is:approved` / `is:unread` / `is:landed`
/// words out of the search text into the filter's fields; what is left
/// is matched as free text.
pub fn apply_query(f: &mut Filter) {
    let mut rest = Vec::new();
    for word in f.search.split_whitespace() {
        let lower = word.to_lowercase();
        if let Some(l) = lower.strip_prefix("label:").filter(|l| !l.is_empty()) {
            f.labels.push(l.to_string());
        } else if let Some(p) = lower
            .strip_prefix("p:")
            .or_else(|| lower.strip_prefix("priority:"))
            .and_then(Priority::parse)
        {
            f.priorities.push(p);
        } else if let Some(v) = lower.strip_prefix("is:") {
            match v {
                "unread" => f.unread_only = true,
                _ => match Status::ALL.into_iter().find(|s| {
                    s.key() == v || s.key().replace('_', "-") == v || s.label().to_lowercase() == v
                }) {
                    Some(s) => {
                        f.statuses.push(s);
                        if s == Status::Landed {
                            f.landed = true;
                        }
                    }
                    None => rest.push(word.to_string()),
                },
            }
        } else {
            rest.push(word.to_string());
        }
    }
    f.search = rest.join(" ");
}

pub fn matches(row: &Row, f: &Filter) -> bool {
    if row.landed.is_some() && !f.landed {
        return false;
    }
    if f.unread_only && !row.unread {
        return false;
    }
    if !f.statuses.is_empty() && !f.statuses.contains(&row.status) {
        return false;
    }
    if !f.priorities.is_empty() && !f.priorities.contains(&row.priority) {
        return false;
    }
    if !f.labels.is_empty()
        && !f
            .labels
            .iter()
            .any(|l| row.labels.iter().any(|r| r.eq_ignore_ascii_case(l)))
    {
        return false;
    }
    if f.search.is_empty() {
        return true;
    }
    let hay = format!(
        "{} {} {} {}",
        row.title,
        row.key,
        row.labels.join(" "),
        row.summary
    )
    .to_lowercase();
    f.search
        .to_lowercase()
        .split_whitespace()
        .all(|w| hay.contains(w))
}

/// Group order on the board: what needs the person first.
pub const GROUPS: [Status; 7] = [
    Status::NeedsInput,
    Status::Approved,
    Status::InReview,
    Status::ChangesRequested,
    Status::InProgress,
    Status::NoChanges,
    Status::Landed,
];

/// Indices of `rows` passing `f`, grouped by status in [`GROUPS`] order;
/// inside a group by priority (urgent first, none last), then newest.
pub fn group(rows: &[Row], f: &Filter) -> Vec<(Status, Vec<usize>)> {
    let mut by: HashMap<Status, Vec<usize>> = HashMap::new();
    for (i, r) in rows.iter().enumerate() {
        if matches(r, f) {
            by.entry(r.status).or_default().push(i);
        }
    }
    GROUPS
        .iter()
        .filter_map(|s| {
            let mut v = by.remove(s)?;
            v.sort_by(|&a, &b| {
                let (ra, rb) = (&rows[a], &rows[b]);
                ra.priority
                    .rank()
                    .cmp(&rb.priority.rank())
                    .then(rb.updated.cmp(&ra.updated))
                    .then(ra.key.cmp(&rb.key))
            });
            Some((*s, v))
        })
        .collect()
}

/// Row keys in the order the keyboard walks them.
pub fn order(rows: &[Row], groups: &[(Status, Vec<usize>)]) -> Vec<String> {
    groups
        .iter()
        .flat_map(|(_, v)| v.iter().map(|&i| rows[i].key.clone()))
        .collect()
}

/// The key after (or before) `current` in `order`; the first one when
/// nothing is selected.
pub fn step(order: &[String], current: Option<&str>, down: bool) -> Option<String> {
    if order.is_empty() {
        return None;
    }
    let Some(pos) = current.and_then(|c| order.iter().position(|k| k == c)) else {
        return Some(if down {
            order[0].clone()
        } else {
            order[order.len() - 1].clone()
        });
    };
    let next = if down {
        (pos + 1).min(order.len() - 1)
    } else {
        pos.saturating_sub(1)
    };
    Some(order[next].clone())
}

/// "a, b ,, c" → ["a", "b", "c"] (deduplicated, order kept).
pub fn parse_labels(s: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for l in s.split(',').map(str::trim).filter(|l| !l.is_empty()) {
        if !out.iter().any(|o| o == l) {
            out.push(l.to_string());
        }
    }
    out
}

/// The text of the diff line `r` points at.
pub fn line_text(files: &[FileDiff], r: &LineRef) -> Option<String> {
    for f in files {
        let path = match r.side {
            LineSide::Old => &f.old_path,
            LineSide::New => &f.new_path,
        };
        if path != &r.path {
            continue;
        }
        for h in &f.hunks {
            for l in &h.lines {
                let n = match r.side {
                    LineSide::Old => l.old_no,
                    LineSide::New => l.new_no,
                };
                if n == Some(r.line) {
                    return Some(l.text.trim_end_matches('\r').to_string());
                }
            }
        }
    }
    None
}

pub fn to_store_side(s: LineSide) -> board_store::Side {
    match s {
        LineSide::Old => board_store::Side::Old,
        LineSide::New => board_store::Side::New,
    }
}

pub fn from_store_side(s: board_store::Side) -> LineSide {
    match s {
        board_store::Side::Old => LineSide::Old,
        board_store::Side::New => LineSide::New,
    }
}

/// "path:12" (or "path:12 (old)").
pub fn location(path: &str, side: board_store::Side, line: u32) -> String {
    match side {
        board_store::Side::New => format!("{path}:{line}"),
        board_store::Side::Old => format!("{path}:{line} (old)"),
    }
}

/// The review as a message for the agent: verdict, then every open
/// comment with its place and code. Pasted into the agent's terminal.
pub fn review_prompt(key: &str, base: &str, meta: Option<&ItemMeta>, head: Option<&str>) -> String {
    let mut out = format!("Review of branch `{key}` (against `{base}`)\n\n");
    let verdict = meta
        .and_then(|m| m.review.as_ref())
        .filter(|r| Some(r.head.as_str()) == head)
        .map(|r| r.verdict);
    match verdict {
        Some(Verdict::Approved) => out += "Approved. No changes needed.\n",
        Some(Verdict::ChangesRequested) => out += "Changes requested. Please address:\n",
        None => out += "Review comments:\n",
    }
    let open: Vec<_> = meta
        .map(|m| m.comments.iter().filter(|c| !c.resolved).collect())
        .unwrap_or_default();
    if open.is_empty() {
        if verdict != Some(Verdict::Approved) {
            out += "\n(no line comments)\n";
        }
    } else {
        out += "\n";
        for c in open {
            out += &format!("- `{}`", location(&c.path, c.side, c.line));
            if !c.code.trim().is_empty() {
                out += &format!(" — `{}`", c.code.trim());
            }
            out += &format!("\n  {}\n", c.body.trim().replace('\n', "\n  "));
            for r in &c.replies {
                let who = match r.author {
                    board_store::Actor::You => "reviewer",
                    board_store::Actor::Agent => "you",
                };
                out += &format!("  ↳ {who}: {}\n", r.body.trim());
            }
        }
    }
    out += "\nCommit your fixes on this branch, then report ready_for_review again \
            (fuji MCP) or tell me when you're done.\n";
    out
}

/// Short words for an agent report.
pub fn agent_line(state: AgentState) -> &'static str {
    match state {
        AgentState::Working => "Agent is working",
        AgentState::Blocked => "Agent needs an answer",
        AgentState::ReadyForReview => "Agent says it's ready for review",
    }
}

/// "5m", "3h", "2d" since `then` (unix seconds).
pub fn age(then: i64, now: i64) -> String {
    if then <= 0 {
        return String::new();
    }
    let t = chrono::DateTime::from_timestamp(then, 0).unwrap_or_default();
    let n = chrono::DateTime::from_timestamp(now, 0).unwrap_or_default();
    crate::pr::logic::age_text(t, n)
}

#[cfg(test)]
mod tests {
    use super::*;
    use git_core::board::{CommitBrief, DiffStat};
    use git_core::board_store::{LineComment, ReviewMark, Side};
    use git_core::worktree::{AheadBehind, Worktree};

    fn entry(branch: &str, ahead: usize, dirty: usize, head: &str) -> BoardEntry {
        BoardEntry {
            worktree: Worktree {
                path: format!("/w/{branch}").into(),
                head: Some(head.into()),
                branch: Some(branch.into()),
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
            head_commit: Some(CommitBrief {
                oid: head.into(),
                subject: format!("commit on {branch}"),
                author: "a".into(),
                time: 100,
            }),
            commits: if ahead > 0 {
                vec![CommitBrief {
                    oid: head.into(),
                    subject: format!("commit on {branch}"),
                    author: "a".into(),
                    time: 100,
                }]
            } else {
                vec![]
            },
            conflicts: None,
            operation: None,
            upstream: None,
        }
    }

    fn data() -> BoardData {
        let mut d = BoardData::default();
        d.item_mut("b").priority = Priority::Urgent;
        d.item_mut("b").labels = vec!["ui".into()];
        d.item_mut("c").review = Some(ReviewMark {
            verdict: Verdict::Approved,
            head: "c1".into(),
            at: 5,
        });
        d.item_mut("c").seen_head = Some("c1".into());
        d
    }

    #[test]
    fn rows_group_and_walk() {
        let entries = vec![
            entry("a", 1, 0, "a1"),
            entry("b", 2, 0, "b1"),
            entry("c", 1, 0, "c1"),
            entry("d", 0, 3, "d1"),
        ];
        let rows = rows(&entries, &data());
        let f = filter_for(ViewSel::All, "", &[]);
        let groups = group(&rows, &f);
        let names: Vec<(Status, Vec<&str>)> = groups
            .iter()
            .map(|(s, v)| (*s, v.iter().map(|&i| rows[i].key.as_str()).collect()))
            .collect();
        assert_eq!(
            names,
            vec![
                (Status::Approved, vec!["c"]),
                (Status::InReview, vec!["b", "a"]),
                (Status::InProgress, vec!["d"]),
            ]
        );
        let order = order(&rows, &groups);
        assert_eq!(order, ["c", "b", "a", "d"]);
        assert_eq!(step(&order, None, true).as_deref(), Some("c"));
        assert_eq!(step(&order, Some("b"), true).as_deref(), Some("a"));
        assert_eq!(step(&order, Some("d"), true).as_deref(), Some("d"));
        assert_eq!(step(&order, Some("c"), false).as_deref(), Some("c"));
        assert_eq!(step(&order, None, false).as_deref(), Some("d"));
        // Inbox: c was opened at its head.
        let inbox = group(&rows, &filter_for(ViewSel::Inbox, "", &[]));
        assert!(
            inbox
                .iter()
                .all(|(_, v)| v.iter().all(|&i| rows[i].key != "c"))
        );
        let ready = group(&rows, &filter_for(ViewSel::Ready, "", &[]));
        assert_eq!(ready.len(), 1);
        // Search covers labels and words in any order.
        let found = group(&rows, &filter_for(ViewSel::All, "UI on", &[]));
        assert_eq!(found[0].1.len(), 1);
        assert_eq!(rows[found[0].1[0]].key, "b");
    }

    #[test]
    fn saved_views_filter() {
        let entries = vec![entry("a", 1, 0, "a1"), entry("b", 2, 0, "b1")];
        let rows = rows(&entries, &data());
        let saved = vec![SavedView {
            name: "Urgent".into(),
            priorities: vec![Priority::Urgent],
            ..Default::default()
        }];
        let g = group(&rows, &filter_for(ViewSel::Saved(0), "", &saved));
        let keys: Vec<&str> = g[0].1.iter().map(|&i| rows[i].key.as_str()).collect();
        assert_eq!(keys, ["b"]);
    }

    #[test]
    fn query_words_become_filters() {
        let f = filter_for(
            ViewSel::All,
            "label:UI p:urgent is:approved is:unread login",
            &[],
        );
        assert_eq!(f.labels, ["ui"]);
        assert_eq!(f.priorities, [Priority::Urgent]);
        assert_eq!(f.statuses, [Status::Approved]);
        assert!(f.unread_only);
        assert_eq!(f.search, "login");
        let f = filter_for(ViewSel::All, "is:nonsense x", &[]);
        assert_eq!(f.search, "is:nonsense x");
        assert!(f.statuses.is_empty());
    }

    #[test]
    fn labels_and_titles() {
        assert_eq!(parse_labels(" ui, api,, ui ,x"), ["ui", "api", "x"]);
        let e = entry("feat/x", 0, 0, "h");
        assert_eq!(title_for(&e, None), "feat/x");
        let e = entry("feat/x", 1, 0, "h");
        assert_eq!(title_for(&e, None), "commit on feat/x");
    }

    #[test]
    fn prompt_lists_open_comments() {
        let mut meta = ItemMeta::default();
        meta.review = Some(ReviewMark {
            verdict: Verdict::ChangesRequested,
            head: "h".into(),
            at: 1,
        });
        for (id, resolved) in [(1, false), (2, true)] {
            meta.comments.push(LineComment {
                id,
                path: "src/a.rs".into(),
                side: Side::New,
                line: 7,
                body: format!("fix {id}"),
                code: "let x = 1;".into(),
                head: "h".into(),
                author: board_store::Actor::You,
                at: 1,
                resolved,
                replies: vec![],
            });
        }
        let p = review_prompt("feat/x", "main", Some(&meta), Some("h"));
        assert!(p.contains("Changes requested"));
        assert!(p.contains("`src/a.rs:7` — `let x = 1;`"));
        assert!(p.contains("fix 1") && !p.contains("fix 2"));
    }

    #[test]
    fn ci_summary() {
        let c = |s| Check {
            name: "x".into(),
            state: s,
            url: None,
            description: None,
        };
        assert_eq!(ci_from_checks(&[]), Ci::None);
        assert_eq!(
            ci_from_checks(&[c(ChecksState::Success), c(ChecksState::Pending)]),
            Ci::Pending
        );
        assert_eq!(
            ci_from_checks(&[c(ChecksState::Success), c(ChecksState::Failure)]),
            Ci::Failing
        );
    }
}
