//! What the worktree board shows, shared by the GUI and yama: rows,
//! views, search words, grouping, keyboard order, cycle progress and the
//! review text handed to an agent.

use std::collections::HashMap;

use crate::board::BoardEntry;
use crate::board_store::{
    self, AgentState, BoardData, Cycle, IssueRef, ItemMeta, LandedRecord, Priority, SavedView,
    Status, Verdict,
};

/// Which rows the board shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ViewSel {
    #[default]
    All,
    /// Changed since last opened.
    Inbox,
    /// Approved: ready to land.
    Ready,
    /// Assigned to me.
    Mine,
    /// In the running cycle.
    Cycle,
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
    pub estimate: Option<u8>,
    pub assignee: Option<String>,
    pub cycle: Option<u32>,
    /// Name the agent gave in its last report.
    pub agent: String,
    /// Unix seconds of the last thing that happened (commit, report, land).
    pub updated: i64,
    pub summary: String,
    /// An issue card (no worktree yet), or the issue a worktree's work is
    /// for.
    pub issue: Option<IssueRef>,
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
                estimate: meta.and_then(|m| m.estimate),
                assignee: meta.and_then(|m| m.assignee.clone()),
                cycle: meta.and_then(|m| m.cycle),
                agent: meta
                    .and_then(|m| m.agent.as_ref())
                    .map(|a| a.agent.clone())
                    .unwrap_or_default(),
                updated: commit_time.max(report_time),
                summary: meta
                    .and_then(|m| m.agent.as_ref())
                    .map(|a| a.summary.clone())
                    .unwrap_or_default(),
                issue: meta.and_then(|m| m.issue.clone()),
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
            estimate: r.estimate,
            assignee: r.assignee.clone(),
            cycle: r.cycle,
            agent: String::new(),
            updated: r.at,
            summary: String::new(),
            issue: r.issue.clone(),
        });
    }
    out
}

/// One row per issue card (GitHub / Linear issues not started yet), in
/// the Issues group. Kept apart from [`rows`]: only the GUI board shows
/// them so far.
pub fn issue_rows(data: &BoardData) -> Vec<Row> {
    data.issues
        .iter()
        .map(|i| Row {
            key: i.card_key(),
            entry: None,
            landed: None,
            status: Status::Todo,
            title: i.display(),
            unread: false,
            priority: i.priority,
            labels: i.labels.clone(),
            open_comments: 0,
            estimate: None,
            assignee: None,
            cycle: None,
            agent: String::new(),
            updated: i.added,
            summary: i.body.chars().take(400).collect(),
            issue: Some(i.clone()),
        })
        .collect()
}

/// The agent's title, else the task it was started with, else the last
/// commit's subject, else the branch.
pub fn title_for(e: &BoardEntry, meta: Option<&ItemMeta>) -> String {
    if let Some(t) = meta
        .and_then(|m| m.agent.as_ref())
        .map(|a| a.title.trim())
        .filter(|t| !t.is_empty())
    {
        return t.to_string();
    }
    if let Some(t) = meta
        .and_then(|m| m.started.as_ref())
        .map(|s| s.task.trim())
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

/// Who the board is looked at by, and when: what `me`, `cycle:current`
/// and `cycle:next` mean.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Ctx {
    /// The person using the board (git `user.name`).
    pub me: String,
    pub current_cycle: Option<u32>,
    pub next_cycle: Option<u32>,
}

impl Ctx {
    pub fn new(data: &BoardData, me: &str, now: i64) -> Ctx {
        Ctx {
            me: me.trim().to_string(),
            current_cycle: data.current_cycle(now).map(|c| c.id),
            next_cycle: data.next_cycle(now).map(|c| c.id),
        }
    }
}

/// No cycle has this id: a filter on a cycle that doesn't exist.
const NO_CYCLE: u32 = 0;

/// What a view keeps.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Filter {
    pub search: String,
    pub unread_only: bool,
    pub statuses: Vec<Status>,
    pub labels: Vec<String>,
    pub priorities: Vec<Priority>,
    /// Assignees to keep; `None` keeps unassigned work.
    pub assignees: Vec<Option<String>>,
    /// Cycles to keep; `None` keeps work in no cycle.
    pub cycles: Vec<Option<u32>>,
    /// Show landed records.
    pub landed: bool,
}

pub fn filter_for(view: ViewSel, search: &str, saved: &[SavedView], ctx: &Ctx) -> Filter {
    let mut f = Filter {
        search: search.trim().to_string(),
        landed: true,
        ..Default::default()
    };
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
        ViewSel::Mine => {
            f.assignees = vec![Some(me_or_nobody(ctx))];
            f.landed = false;
        }
        ViewSel::Cycle => {
            f.cycles = vec![Some(ctx.current_cycle.unwrap_or(NO_CYCLE))];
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
    apply_query(&mut f, ctx);
    f
}

fn me_or_nobody(ctx: &Ctx) -> String {
    if ctx.me.is_empty() {
        // Matches no one rather than everyone.
        "\u{0}".into()
    } else {
        ctx.me.clone()
    }
}

/// Moves search words into the filter's fields; what is left is matched
/// as free text:
/// `label:x`, `p:urgent`, `is:approved` / `is:unread` / `is:landed`,
/// `@name` / `assignee:name` (`me`, `none`), `cycle:current` / `next` /
/// `none` / a cycle number, `estimate:none`.
pub fn apply_query(f: &mut Filter, ctx: &Ctx) {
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
        } else if let Some(who) = lower
            .strip_prefix('@')
            .or_else(|| lower.strip_prefix("assignee:"))
            .filter(|w| !w.is_empty())
        {
            let orig = &word[word.len() - who.len()..];
            f.assignees.push(match who {
                "none" | "nobody" | "unassigned" => None,
                "me" => Some(me_or_nobody(ctx)),
                _ => Some(orig.to_string()),
            });
        } else if let Some(c) = lower.strip_prefix("cycle:").filter(|c| !c.is_empty()) {
            let id = match c {
                "none" => None,
                "current" | "now" => Some(ctx.current_cycle.unwrap_or(NO_CYCLE)),
                "next" => Some(ctx.next_cycle.unwrap_or(NO_CYCLE)),
                n => match n.parse::<u32>() {
                    Ok(n) => Some(n),
                    Err(_) => {
                        rest.push(word.to_string());
                        continue;
                    }
                },
            };
            f.cycles.push(id);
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
    if !f.assignees.is_empty()
        && !f.assignees.iter().any(|a| match (a, &row.assignee) {
            (None, None) => true,
            (Some(want), Some(got)) => want.eq_ignore_ascii_case(got),
            _ => false,
        })
    {
        return false;
    }
    if !f.cycles.is_empty() && !f.cycles.contains(&row.cycle) {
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
        "{} {} {} {} {} {}",
        row.title,
        row.key,
        row.labels.join(" "),
        row.summary,
        row.assignee.as_deref().unwrap_or(""),
        row.agent
    )
    .to_lowercase();
    f.search
        .to_lowercase()
        .split_whitespace()
        .all(|w| hay.contains(w))
}

/// Group order on the board: what needs the person first.
pub const GROUPS: [Status; 8] = [
    Status::NeedsInput,
    Status::Approved,
    Status::InReview,
    Status::ChangesRequested,
    Status::InProgress,
    Status::NoChanges,
    Status::Todo,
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

/// Sum of the estimates of `idx` rows.
pub fn points(rows: &[Row], idx: &[usize]) -> u32 {
    idx.iter()
        .filter_map(|&i| rows[i].estimate)
        .map(u32::from)
        .sum()
}

/// How far a cycle is: work planned in it and how much has landed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CycleStats {
    pub items: usize,
    pub landed_items: usize,
    pub points: u32,
    pub landed_points: u32,
    /// Approved but not landed yet.
    pub approved_items: usize,
}

impl CycleStats {
    /// Points when anything is estimated, else items: (done, total).
    pub fn progress(&self) -> (u32, u32) {
        if self.points > 0 {
            (self.landed_points, self.points)
        } else {
            (self.landed_items as u32, self.items as u32)
        }
    }

    pub fn unit(&self) -> &'static str {
        if self.points > 0 { "pts" } else { "items" }
    }

    /// 0.0 to 1.0.
    pub fn fraction(&self) -> f32 {
        let (d, t) = self.progress();
        if t == 0 { 0.0 } else { d as f32 / t as f32 }
    }
}

pub fn cycle_stats(rows: &[Row], cycle: u32) -> CycleStats {
    let mut s = CycleStats::default();
    for r in rows.iter().filter(|r| r.cycle == Some(cycle)) {
        let pts = u32::from(r.estimate.unwrap_or(0));
        s.items += 1;
        s.points += pts;
        match r.status {
            Status::Landed => {
                s.landed_items += 1;
                s.landed_points += pts;
            }
            Status::Approved => s.approved_items += 1,
            _ => {}
        }
    }
    s
}

/// "Dec 14 – Dec 21 · 3 days left" for a cycle.
pub fn cycle_dates(c: &Cycle, now: i64) -> String {
    let day = |t: i64| {
        chrono::DateTime::from_timestamp(t, 0)
            .map(|d| d.with_timezone(&chrono::Local).format("%b %-d").to_string())
            .unwrap_or_default()
    };
    // The end is exclusive: show the last day in it.
    let mut out = format!("{} – {}", day(c.start), day(c.end - 1));
    if c.contains(now) {
        let left = (c.end - now + 86_399) / 86_400;
        out += &match left {
            1 => " · last day".to_string(),
            n => format!(" · {n} days left"),
        };
    } else if c.start > now {
        out += " · upcoming";
    } else {
        out += " · ended";
    }
    out
}

/// Two letters for an assignee avatar.
pub fn initials(name: &str) -> String {
    board_store::initials(name)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board::{CommitBrief, DiffStat};
    use crate::board_store::{LineComment, ReviewMark, Side};
    use crate::worktree::{AheadBehind, Worktree};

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
        let f = filter_for(ViewSel::All, "", &[], &Ctx::default());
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
        let inbox = group(&rows, &filter_for(ViewSel::Inbox, "", &[], &Ctx::default()));
        assert!(
            inbox
                .iter()
                .all(|(_, v)| v.iter().all(|&i| rows[i].key != "c"))
        );
        let ready = group(&rows, &filter_for(ViewSel::Ready, "", &[], &Ctx::default()));
        assert_eq!(ready.len(), 1);
        // Search covers labels and words in any order.
        let found = group(
            &rows,
            &filter_for(ViewSel::All, "UI on", &[], &Ctx::default()),
        );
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
        let g = group(
            &rows,
            &filter_for(ViewSel::Saved(0), "", &saved, &Ctx::default()),
        );
        let keys: Vec<&str> = g[0].1.iter().map(|&i| rows[i].key.as_str()).collect();
        assert_eq!(keys, ["b"]);
    }

    #[test]
    fn query_words_become_filters() {
        let f = filter_for(
            ViewSel::All,
            "label:UI p:urgent is:approved is:unread login",
            &[],
            &Ctx::default(),
        );
        assert_eq!(f.labels, ["ui"]);
        assert_eq!(f.priorities, [Priority::Urgent]);
        assert_eq!(f.statuses, [Status::Approved]);
        assert!(f.unread_only);
        assert_eq!(f.search, "login");
        let f = filter_for(ViewSel::All, "is:nonsense x", &[], &Ctx::default());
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
    fn assignees_cycles_and_points() {
        let entries = vec![
            entry("a", 1, 0, "a1"),
            entry("b", 2, 0, "b1"),
            entry("c", 1, 0, "c1"),
        ];
        let mut d = data();
        let cyc = d.plan_cycle(0, Some(7));
        let next = d.plan_cycle(0, None);
        d.item_mut("a").assignee = Some("Mee".into());
        d.item_mut("a").estimate = Some(3);
        d.item_mut("a").cycle = Some(cyc);
        d.item_mut("b").assignee = Some("claude-1".into());
        d.item_mut("b").estimate = Some(5);
        d.item_mut("b").cycle = Some(next);
        d.push_landed(LandedRecord {
            branch: "z".into(),
            base: "main".into(),
            method: "rebase".into(),
            tip: "t".into(),
            at: 10,
            title: String::new(),
            commits: 1,
            estimate: Some(2),
            assignee: Some("mee".into()),
            cycle: Some(cyc),
            issue: None,
        });
        let rows = rows(&entries, &d);
        let ctx = Ctx::new(&d, "mee", 100);
        let keys = |f: &Filter| {
            let mut k: Vec<String> = group(&rows, f)
                .iter()
                .flat_map(|(_, v)| v.iter().map(|&i| rows[i].key.clone()))
                .collect();
            k.sort();
            k
        };
        // Mine: matched without case, landed records left out.
        assert_eq!(keys(&filter_for(ViewSel::Mine, "", &[], &ctx)), ["a"]);
        assert_eq!(
            keys(&filter_for(ViewSel::All, "@claude-1", &[], &ctx)),
            ["b"]
        );
        assert_eq!(
            keys(&filter_for(
                ViewSel::All,
                "assignee:none is:approved",
                &[],
                &ctx
            )),
            ["c"]
        );
        assert_eq!(
            keys(&filter_for(ViewSel::All, "@me is:in_review", &[], &ctx)),
            ["a"]
        );
        // The cycle tab keeps what landed in it.
        assert_eq!(
            keys(&filter_for(ViewSel::Cycle, "", &[], &ctx)),
            ["a", "landed:z:10"]
        );
        assert_eq!(
            keys(&filter_for(ViewSel::All, "cycle:next", &[], &ctx)),
            ["b"]
        );
        assert_eq!(
            keys(&filter_for(ViewSel::All, "cycle:none -x", &[], &ctx)).len(),
            0
        );
        assert_eq!(
            keys(&filter_for(ViewSel::All, "cycle:none", &[], &ctx)),
            ["c"]
        );
        // No running cycle: the cycle tab is empty, not everything.
        let idle = Ctx::new(&d, "mee", 99 * 86_400);
        assert!(keys(&filter_for(ViewSel::Cycle, "", &[], &idle)).is_empty());
        assert!(keys(&filter_for(ViewSel::Mine, "", &[], &Ctx::default())).is_empty());

        let s = cycle_stats(&rows, cyc);
        assert_eq!(
            (s.items, s.landed_items, s.points, s.landed_points),
            (2, 1, 5, 2)
        );
        assert_eq!(s.progress(), (2, 5));
        assert_eq!(s.unit(), "pts");
        let all: Vec<usize> = (0..rows.len()).collect();
        assert_eq!(points(&rows, &all), 10);
    }

    #[test]
    fn saved_view_search_words_apply() {
        let entries = vec![entry("a", 1, 0, "a1"), entry("b", 2, 0, "b1")];
        let rows = rows(&entries, &data());
        let saved = vec![SavedView {
            name: "UI".into(),
            search: "label:ui".into(),
            ..Default::default()
        }];
        let g = group(
            &rows,
            &filter_for(ViewSel::Saved(0), "", &saved, &Ctx::default()),
        );
        assert_eq!(g[0].1.len(), 1);
        assert_eq!(rows[g[0].1[0]].key, "b");
    }

    #[test]
    fn issue_cards_are_rows_in_the_issues_group() {
        use crate::board_store::{IssueRef, IssueSource};
        let mut d = BoardData::default();
        d.add_issues(
            vec![IssueRef {
                source: IssueSource::Linear,
                ident: "ENG-7".into(),
                id: "u7".into(),
                repo: "ENG".into(),
                host: "linear.app".into(),
                title: "Export CSV".into(),
                body: String::new(),
                url: String::new(),
                labels: vec!["feature".into()],
                priority: Priority::Urgent,
                branch: String::new(),
                added: 0,
            }],
            5,
        );
        let rows = issue_rows(&d);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].key, "issue:linear:ENG-7");
        assert_eq!(rows[0].title, "ENG-7 Export CSV");
        assert_eq!(rows[0].status, Status::Todo);
        let ctx = Ctx::new(&d, "mee", 10);
        let all = filter_for(ViewSel::All, "", &[], &ctx);
        assert_eq!(group(&rows, &all), vec![(Status::Todo, vec![0])]);
        assert_eq!(
            group(&rows, &filter_for(ViewSel::All, "csv", &[], &ctx)).len(),
            1
        );
        assert!(group(&rows, &filter_for(ViewSel::Ready, "", &[], &ctx)).is_empty());
    }
}
