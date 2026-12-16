//! Window-free logic of the pull request pane: filter chips, searching and
//! sorting rows, display text for ages / checks / verdicts, the pending
//! review, mapping review threads onto diff lines, prefilling a new pull
//! request and forge overrides from git config. Unit-tested.

use std::collections::{BTreeMap, HashSet};

use chrono::{DateTime, Utc};
use forge::{
    Check, ChecksState, NewLineComment, PrQuery, PrState, ProviderKind, PullRequest, RemoteRepo,
    ReviewEvent, ReviewThread, ReviewVerdict, Side,
};
use git_core::diff::{FileDiff, LineKind};

use crate::diff_view::lines::{LineRef, LineSide};

// ------------------------------------------------------------ filter chips

/// The list's filter chips.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ListFilter {
    #[default]
    Open,
    Mine,
    ReviewRequested,
    Closed,
}

impl ListFilter {
    pub const ALL: [ListFilter; 4] = [
        ListFilter::Open,
        ListFilter::Mine,
        ListFilter::ReviewRequested,
        ListFilter::Closed,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ListFilter::Open => "Open",
            ListFilter::Mine => "Mine",
            ListFilter::ReviewRequested => "Review requested",
            ListFilter::Closed => "Closed",
        }
    }

    pub fn query(self) -> PrQuery {
        match self {
            ListFilter::Open => PrQuery::Open,
            ListFilter::Mine => PrQuery::Mine,
            ListFilter::ReviewRequested => PrQuery::ReviewRequested,
            ListFilter::Closed => PrQuery::Closed,
        }
    }
}

/// Most recently updated first, then highest number.
pub fn sort_rows(prs: &mut [PullRequest]) {
    prs.sort_by(|a, b| {
        b.updated_at
            .cmp(&a.updated_at)
            .then(b.number.cmp(&a.number))
    });
}

/// Indices of rows matching every word of `query` (case-insensitive) in the
/// title, `#number`, author, branches or labels. Empty query: all rows.
pub fn search_rows(prs: &[PullRequest], query: &str) -> Vec<usize> {
    let words: Vec<String> = query.split_whitespace().map(|w| w.to_lowercase()).collect();
    prs.iter()
        .enumerate()
        .filter(|(_, p)| {
            if words.is_empty() {
                return true;
            }
            let hay = format!(
                "{} #{} {} {} {} {} {}",
                p.title,
                p.number,
                p.author.login,
                p.author.display_name.as_deref().unwrap_or(""),
                p.head_ref,
                p.base_ref,
                p.labels.join(" ")
            )
            .to_lowercase();
            words.iter().all(|w| hay.contains(w.as_str()))
        })
        .map(|(i, _)| i)
        .collect()
}

/// Selection after a reload: keep `selected` if it's still listed.
pub fn keep_selection(prs: &[PullRequest], selected: Option<u64>) -> Option<u64> {
    selected.filter(|n| prs.iter().any(|p| p.number == *n))
}

/// The row above/below `selected` among `visible` (indices into `prs`).
pub fn step_selection(
    prs: &[PullRequest],
    visible: &[usize],
    selected: Option<u64>,
    down: bool,
) -> Option<u64> {
    let pos = selected.and_then(|n| visible.iter().position(|&i| prs[i].number == n));
    let next = match (pos, down) {
        (None, true) => 0,
        (None, false) => visible.len().checked_sub(1)?,
        (Some(p), true) => (p + 1).min(visible.len().checked_sub(1)?),
        (Some(p), false) => p.saturating_sub(1),
    };
    visible.get(next).map(|&i| prs[i].number)
}

// ------------------------------------------------------------ display text

/// Compact age: `now`, `5m`, `3h`, `2d`, `4w`, `3mo`, `2y`.
pub fn age_text(then: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let secs = (now - then).num_seconds().max(0);
    let (m, h, d) = (60, 3600, 86_400);
    match secs {
        s if s < m => "now".into(),
        s if s < h => format!("{}m", s / m),
        s if s < d => format!("{}h", s / h),
        s if s < 14 * d => format!("{}d", s / d),
        s if s < 60 * d => format!("{}w", s / (7 * d)),
        s if s < 365 * d => format!("{}mo", s / (30 * d)),
        s => format!("{}y", s / (365 * d)),
    }
}

/// Glyph and word for a checks state: shape and text, never colour alone.
pub fn checks_badge(state: ChecksState) -> (&'static str, &'static str) {
    match state {
        ChecksState::Success => ("✓", "passing"),
        ChecksState::Failure => ("✗", "failing"),
        ChecksState::Pending => ("●", "pending"),
        ChecksState::Neutral => ("–", "neutral"),
    }
}

/// "2 failing, 1 pending, 5 passing" (most urgent first), or "No checks".
pub fn checks_summary(checks: &[Check]) -> String {
    if checks.is_empty() {
        return "No checks".into();
    }
    let count = |s: ChecksState| checks.iter().filter(|c| c.state == s).count();
    let parts: Vec<String> = [
        ChecksState::Failure,
        ChecksState::Pending,
        ChecksState::Success,
        ChecksState::Neutral,
    ]
    .into_iter()
    .filter_map(|s| {
        let n = count(s);
        (n > 0).then(|| {
            let word = match s {
                ChecksState::Neutral => "skipped",
                other => checks_badge(other).1,
            };
            format!("{n} {word}")
        })
    })
    .collect();
    parts.join(", ")
}

/// Checks ordered most urgent first (failing, pending, passing, neutral),
/// then by name.
pub fn sorted_checks(checks: &[Check]) -> Vec<&Check> {
    let rank = |s: ChecksState| match s {
        ChecksState::Failure => 0,
        ChecksState::Pending => 1,
        ChecksState::Success => 2,
        ChecksState::Neutral => 3,
    };
    let mut v: Vec<&Check> = checks.iter().collect();
    v.sort_by(|a, b| {
        rank(a.state)
            .cmp(&rank(b.state))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    v
}

/// Glyph and words for a reviewer's verdict.
pub fn verdict_badge(v: ReviewVerdict) -> (&'static str, &'static str) {
    match v {
        ReviewVerdict::Approved => ("✓", "approved"),
        ReviewVerdict::ChangesRequested => ("✗", "requested changes"),
        ReviewVerdict::Commented => ("“", "commented"),
        ReviewVerdict::Pending => ("●", "review pending"),
        ReviewVerdict::Dismissed => ("–", "dismissed"),
    }
}

/// "Open", "Draft", "Merged" or "Closed".
pub fn state_label(pr: &PullRequest) -> &'static str {
    match pr.state {
        PrState::Open if pr.draft => "Draft",
        PrState::Open => "Open",
        PrState::Merged => "Merged",
        PrState::Closed => "Closed",
    }
}

/// Glyph for a PR state (paired with [`state_label`]).
pub fn state_glyph(pr: &PullRequest) -> &'static str {
    match pr.state {
        PrState::Open if pr.draft => "◌",
        PrState::Open => "○",
        PrState::Merged => "⇄",
        PrState::Closed => "⊘",
    }
}

/// Error text for the user; rate limits say when they lift.
pub fn forge_error_text(e: &forge::Error, now: DateTime<Utc>) -> String {
    match e {
        forge::Error::RateLimited { host, reset } => match reset {
            Some(t) if *t > now => {
                let mins = ((*t - now).num_seconds() + 59) / 60;
                format!(
                    "{host} rate limit reached; it resets at {} UTC (in {mins} min).",
                    t.format("%H:%M")
                )
            }
            _ => format!("{host} rate limit reached; try again in a few minutes."),
        },
        other => other.to_string(),
    }
}

/// What kind of token to create, shown on the sign-in panel.
pub fn token_help(repo: &RemoteRepo) -> String {
    match repo.kind {
        ProviderKind::GitHub => {
            let url = if repo.host == "github.com" {
                "https://github.com/settings/tokens".to_string()
            } else {
                format!("https://{}/settings/tokens", repo.host)
            };
            format!(
                "Create a GitHub personal access token at {url}: a fine-grained token for \
                 {}/{} with Pull requests and Contents (read & write) plus Commit statuses \
                 and Checks (read), or a classic token with the \u{201c}repo\u{201d} scope.",
                repo.owner, repo.name
            )
        }
        ProviderKind::GitLab => format!(
            "Create a GitLab personal access token with the \u{201c}api\u{201d} scope \
             (https://{}/-/user_settings/personal_access_tokens).",
            repo.host
        ),
        ProviderKind::Bitbucket => "Create a Bitbucket access token (repository or workspace) \
             with Pull requests: Read and Write and Repositories: Write."
            .to_string(),
        ProviderKind::Azure => "Create an Azure DevOps personal access token with the \
             Code (Read & Write) scope."
            .to_string(),
    }
}

pub fn provider_name(kind: ProviderKind) -> &'static str {
    match kind {
        ProviderKind::GitHub => "GitHub",
        ProviderKind::GitLab => "GitLab",
        ProviderKind::Bitbucket => "Bitbucket",
        ProviderKind::Azure => "Azure DevOps",
    }
}

// ------------------------------------------------------------ review draft

/// A line comment waiting for the review to be submitted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingComment {
    pub id: u64,
    pub path: String,
    pub side: Side,
    pub line: u32,
    pub body: String,
}

/// The review being written: line comments plus the summary body.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReviewDraft {
    pub comments: Vec<PendingComment>,
    next_id: u64,
}

impl ReviewDraft {
    /// Adds a line comment (empty bodies are ignored). Returns its id.
    pub fn add(&mut self, target: &LineRef, body: &str) -> Option<u64> {
        let body = body.trim();
        if body.is_empty() {
            return None;
        }
        self.next_id += 1;
        let (path, side, line) = comment_target(target);
        self.comments.push(PendingComment {
            id: self.next_id,
            path,
            side,
            line,
            body: body.to_string(),
        });
        Some(self.next_id)
    }

    pub fn remove(&mut self, id: u64) {
        self.comments.retain(|c| c.id != id);
    }

    pub fn clear(&mut self) {
        self.comments.clear();
    }

    pub fn is_empty(&self) -> bool {
        self.comments.is_empty()
    }

    /// The comments as the forge expects them, by file then line.
    pub fn line_comments(&self) -> Vec<NewLineComment> {
        let mut v: Vec<&PendingComment> = self.comments.iter().collect();
        v.sort_by(|a, b| {
            (a.path.as_str(), a.line, a.side == Side::Right, a.id).cmp(&(
                b.path.as_str(),
                b.line,
                b.side == Side::Right,
                b.id,
            ))
        });
        v.into_iter()
            .map(|c| NewLineComment {
                path: c.path.clone(),
                side: c.side,
                line: c.line,
                body: c.body.clone(),
            })
            .collect()
    }

    /// Why `event` can't be submitted with `body`, if it can't.
    pub fn validate(&self, event: ReviewEvent, body: &str) -> Result<(), &'static str> {
        let has_body = !body.trim().is_empty();
        match event {
            ReviewEvent::Approve => Ok(()),
            ReviewEvent::RequestChanges if !has_body => {
                Err("Say what should change in the review summary.")
            }
            ReviewEvent::Comment if !has_body && self.is_empty() => {
                Err("Write a summary or add line comments first.")
            }
            _ => Ok(()),
        }
    }
}

/// Path, side and line of a review comment on a diff line.
pub fn comment_target(r: &LineRef) -> (String, Side, u32) {
    let side = match r.side {
        LineSide::Old => Side::Left,
        LineSide::New => Side::Right,
    };
    (r.path.clone(), side, r.line)
}

/// The diff line a forge side/line refers to.
pub fn line_ref(path: &str, side: Side, line: u32) -> LineRef {
    LineRef {
        path: path.to_string(),
        side: match side {
            Side::Left => LineSide::Old,
            Side::Right => LineSide::New,
        },
        line,
    }
}

// ------------------------------------------------------------ threads

/// Where each review thread goes in the Files view.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ThreadPlacement {
    /// Threads on a line the diff shows, by line (indices into the threads).
    pub inline: BTreeMap<(String, LineSideKey, u32), Vec<usize>>,
    /// Outdated threads (or without a line).
    pub outdated: Vec<usize>,
    /// Current threads on lines the diff doesn't show (hidden context).
    pub elsewhere: Vec<usize>,
}

/// Orderable stand-in for [`LineSide`] in map keys (old before new).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LineSideKey {
    Old,
    New,
}

impl From<LineSide> for LineSideKey {
    fn from(s: LineSide) -> Self {
        match s {
            LineSide::Old => LineSideKey::Old,
            LineSide::New => LineSideKey::New,
        }
    }
}

impl LineSideKey {
    pub fn side(self) -> LineSide {
        match self {
            LineSideKey::Old => LineSide::Old,
            LineSideKey::New => LineSide::New,
        }
    }
}

/// Every line a diff shows, by side: removed and context lines in the old
/// file, added and context lines in the new one.
pub fn diff_lines(files: &[FileDiff]) -> HashSet<LineRef> {
    let mut out = HashSet::new();
    for f in files {
        for h in &f.hunks {
            for l in &h.lines {
                if l.kind != LineKind::Added
                    && let Some(n) = l.old_no
                {
                    out.insert(LineRef {
                        path: f.old_path.clone(),
                        side: LineSide::Old,
                        line: n,
                    });
                }
                if l.kind != LineKind::Removed
                    && let Some(n) = l.new_no
                {
                    out.insert(LineRef {
                        path: f.new_path.clone(),
                        side: LineSide::New,
                        line: n,
                    });
                }
            }
        }
    }
    out
}

/// Sorts threads onto diff lines: current threads on a shown line go
/// inline, outdated ones (and those without a line) to `outdated`, the rest
/// to `elsewhere`.
pub fn place_threads(threads: &[ReviewThread], shown: &HashSet<LineRef>) -> ThreadPlacement {
    let mut p = ThreadPlacement::default();
    for (i, t) in threads.iter().enumerate() {
        let Some(line) = t.line.filter(|_| !t.outdated) else {
            p.outdated.push(i);
            continue;
        };
        let r = line_ref(&t.path, t.side, line);
        if shown.contains(&r) {
            p.inline
                .entry((r.path, r.side.into(), r.line))
                .or_default()
                .push(i);
        } else {
            p.elsewhere.push(i);
        }
    }
    p
}

/// Diff annotations for placed threads: "◆ 2 comments" (or "✓ resolved"
/// when every thread on the line is resolved) plus pending comments.
pub fn thread_annotations(
    threads: &[ReviewThread],
    placement: &ThreadPlacement,
    draft: &ReviewDraft,
) -> Vec<(LineRef, String)> {
    let mut labels: BTreeMap<(String, LineSideKey, u32), String> = BTreeMap::new();
    for ((path, side, line), ixs) in &placement.inline {
        let comments: usize = ixs.iter().map(|&i| threads[i].comments.len()).sum();
        let all_resolved = ixs.iter().all(|&i| threads[i].resolved);
        let text = if all_resolved {
            format!("✓ resolved ({comments})")
        } else {
            format!(
                "◆ {comments} comment{}",
                if comments == 1 { "" } else { "s" }
            )
        };
        labels.insert((path.clone(), *side, *line), text);
    }
    for c in &draft.comments {
        let r = line_ref(&c.path, c.side, c.line);
        let key = (r.path, r.side.into(), r.line);
        let label = labels.entry(key).or_default();
        if !label.is_empty() {
            label.push_str(" · ");
        }
        label.push_str("✎ pending");
    }
    labels
        .into_iter()
        .map(|((path, side, line), text)| {
            (
                LineRef {
                    path,
                    side: side.side(),
                    line,
                },
                text,
            )
        })
        .collect()
}

/// "src/a.rs:12" or "src/a.rs:12 (old)".
pub fn location_text(path: &str, side: Side, line: Option<u32>) -> String {
    match (line, side) {
        (Some(n), Side::Right) => format!("{path}:{n}"),
        (Some(n), Side::Left) => format!("{path}:{n} (old)"),
        (None, _) => path.to_string(),
    }
}

// ------------------------------------------------------------ create

/// "feature/add-login_form" → "Add login form".
pub fn humanize_branch(name: &str) -> String {
    let last = name.rsplit('/').next().unwrap_or(name);
    let words: Vec<&str> = last
        .split(['-', '_', '.'])
        .filter(|w| !w.is_empty())
        .collect();
    let mut s = words.join(" ");
    if let Some(first) = s.get(..1) {
        s = first.to_uppercase() + &s[1..];
    }
    s
}

/// Title and body for a new pull request from the branch's commits (oldest
/// first, `(subject, body)`): one commit gives its subject and body; several
/// give the branch name as title and a bullet list of subjects.
pub fn prefill(branch: &str, commits: &[(String, String)]) -> (String, String) {
    match commits {
        [] => (humanize_branch(branch), String::new()),
        [(subject, body)] => (subject.trim().to_string(), body.trim().to_string()),
        many => (
            humanize_branch(branch),
            many.iter()
                .map(|(s, _)| format!("- {}", s.trim()))
                .collect::<Vec<_>>()
                .join("\n"),
        ),
    }
}

/// Branch names offered for the base picker: `default` first, then common
/// trunk names, then the rest (without the head branch), at most `max`,
/// filtered by `query`.
pub fn base_suggestions(
    branches: &[String],
    default: Option<&str>,
    head: &str,
    query: &str,
    max: usize,
) -> Vec<String> {
    let q = query.trim().to_lowercase();
    let rank = |b: &str| {
        if Some(b) == default {
            0
        } else if matches!(b, "main" | "master" | "develop" | "development" | "trunk") {
            1
        } else {
            2
        }
    };
    let mut v: Vec<&String> = branches
        .iter()
        .filter(|b| b.as_str() != head && b.to_lowercase().contains(&q))
        .collect();
    v.sort_by(|a, b| rank(a).cmp(&rank(b)).then(a.cmp(b)));
    v.dedup();
    v.into_iter().take(max).cloned().collect()
}

// ------------------------------------------------------------ overrides

/// Forge overrides from `git config --get-regexp '^forge\..*\.type$'`
/// output (`forge.git.example.com.type gitlab` lines, i.e. a
/// `[forge "git.example.com"] type = gitlab` section).
pub fn parse_overrides(config_output: &str) -> Vec<(String, ProviderKind)> {
    config_output
        .lines()
        .filter_map(|line| {
            let (key, value) = line.split_once(char::is_whitespace)?;
            let host = key.strip_prefix("forge.")?.strip_suffix(".type")?;
            let kind = match value.trim().to_ascii_lowercase().as_str() {
                "github" => ProviderKind::GitHub,
                "gitlab" => ProviderKind::GitLab,
                "bitbucket" => ProviderKind::Bitbucket,
                "azure" | "azure-devops" | "azuredevops" => ProviderKind::Azure,
                _ => return None,
            };
            (!host.is_empty()).then(|| (host.to_ascii_lowercase(), kind))
        })
        .collect()
}

/// Label of a remote in the forge picker: "origin — GitHub octo/app".
pub fn remote_label(r: &RemoteRepo) -> String {
    format!(
        "{} — {} {}/{}",
        r.remote,
        provider_name(r.kind),
        r.owner,
        r.name
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use forge::{Comment, User};

    fn t(s: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
    }

    fn user(login: &str) -> User {
        User {
            login: login.into(),
            display_name: None,
            avatar_url: None,
        }
    }

    fn pr(number: u64, title: &str, updated: &str) -> PullRequest {
        PullRequest {
            number,
            title: title.into(),
            state: PrState::Open,
            draft: false,
            author: user("alice"),
            head_ref: format!("feature/{number}"),
            head_sha: None,
            head_repo_clone_url: None,
            base_ref: "main".into(),
            created_at: t("2026-01-01T00:00:00Z"),
            updated_at: t(updated),
            web_url: String::new(),
            labels: vec!["ui".into()],
            comments_count: None,
            checks: None,
        }
    }

    #[test]
    fn filters_map_to_queries() {
        assert_eq!(ListFilter::Mine.query(), PrQuery::Mine);
        assert_eq!(ListFilter::Closed.query(), PrQuery::Closed);
        assert_eq!(ListFilter::ALL.len(), 4);
        assert_eq!(ListFilter::default(), ListFilter::Open);
    }

    #[test]
    fn sorting_and_searching() {
        let mut prs = vec![
            pr(1, "Fix login", "2026-01-02T00:00:00Z"),
            pr(2, "Add dark mode", "2026-01-05T00:00:00Z"),
            pr(3, "Refactor login form", "2026-01-05T00:00:00Z"),
        ];
        prs[1].author = user("bob");
        prs[1].labels = vec!["theme".into()];
        sort_rows(&mut prs);
        let nums: Vec<u64> = prs.iter().map(|p| p.number).collect();
        assert_eq!(nums, [3, 2, 1]);
        let hits = |q: &str| -> Vec<u64> {
            search_rows(&prs, q)
                .into_iter()
                .map(|i| prs[i].number)
                .collect()
        };
        assert_eq!(hits(""), [3, 2, 1]);
        assert_eq!(hits("LOGIN"), [3, 1]);
        assert_eq!(hits("login form"), [3]);
        assert_eq!(hits("#2"), [2]);
        assert_eq!(hits("bob"), [2]);
        assert_eq!(hits("theme"), [2]);
        assert_eq!(hits("feature/1"), [1]);
        assert!(hits("nothing-matches").is_empty());
    }

    #[test]
    fn selection_survives_reload_and_steps() {
        let prs = vec![
            pr(5, "a", "2026-01-01T00:00:00Z"),
            pr(6, "b", "2026-01-01T00:00:00Z"),
            pr(7, "c", "2026-01-01T00:00:00Z"),
        ];
        assert_eq!(keep_selection(&prs, Some(6)), Some(6));
        assert_eq!(keep_selection(&prs, Some(9)), None);
        let visible = vec![0, 2];
        assert_eq!(step_selection(&prs, &visible, None, true), Some(5));
        assert_eq!(step_selection(&prs, &visible, None, false), Some(7));
        assert_eq!(step_selection(&prs, &visible, Some(5), true), Some(7));
        assert_eq!(step_selection(&prs, &visible, Some(7), true), Some(7));
        assert_eq!(step_selection(&prs, &visible, Some(7), false), Some(5));
        assert_eq!(step_selection(&prs, &[], None, true), None);
    }

    #[test]
    fn ages() {
        let now = t("2026-03-01T12:00:00Z");
        assert_eq!(age_text(t("2026-03-01T11:59:30Z"), now), "now");
        assert_eq!(age_text(t("2026-03-01T11:55:00Z"), now), "5m");
        assert_eq!(age_text(t("2026-03-01T09:00:00Z"), now), "3h");
        assert_eq!(age_text(t("2026-02-27T12:00:00Z"), now), "2d");
        assert_eq!(age_text(t("2026-02-01T12:00:00Z"), now), "4w");
        assert_eq!(age_text(t("2025-11-01T12:00:00Z"), now), "4mo");
        assert_eq!(age_text(t("2023-01-01T12:00:00Z"), now), "3y");
        assert_eq!(age_text(t("2026-03-02T12:00:00Z"), now), "now");
    }

    fn check(name: &str, state: ChecksState) -> Check {
        Check {
            name: name.into(),
            state,
            url: None,
            description: None,
        }
    }

    #[test]
    fn checks_text_uses_words_and_glyphs() {
        assert_eq!(checks_summary(&[]), "No checks");
        let checks = vec![
            check("build", ChecksState::Success),
            check("Lint", ChecksState::Failure),
            check("docs", ChecksState::Neutral),
            check("test", ChecksState::Success),
            check("e2e", ChecksState::Pending),
        ];
        assert_eq!(
            checks_summary(&checks),
            "1 failing, 1 pending, 2 passing, 1 skipped"
        );
        let order: Vec<&str> = sorted_checks(&checks)
            .iter()
            .map(|c| c.name.as_str())
            .collect();
        assert_eq!(order, ["Lint", "e2e", "build", "test", "docs"]);
        assert_eq!(checks_badge(ChecksState::Success), ("✓", "passing"));
        assert_eq!(checks_badge(ChecksState::Failure), ("✗", "failing"));
        assert_eq!(checks_badge(ChecksState::Pending), ("●", "pending"));
        // Every badge has a distinct glyph and a word.
        let glyphs: HashSet<&str> = [
            ChecksState::Success,
            ChecksState::Failure,
            ChecksState::Pending,
            ChecksState::Neutral,
        ]
        .into_iter()
        .map(|s| checks_badge(s).0)
        .collect();
        assert_eq!(glyphs.len(), 4);
    }

    #[test]
    fn state_labels() {
        let mut p = pr(1, "x", "2026-01-01T00:00:00Z");
        assert_eq!(state_label(&p), "Open");
        p.draft = true;
        assert_eq!(state_label(&p), "Draft");
        p.state = PrState::Merged;
        assert_eq!(state_label(&p), "Merged");
        assert_eq!(
            verdict_badge(ReviewVerdict::ChangesRequested).1,
            "requested changes"
        );
    }

    #[test]
    fn rate_limit_text_says_when_it_resets() {
        let now = t("2026-03-01T12:00:00Z");
        let e = forge::Error::RateLimited {
            host: "github.com".into(),
            reset: Some(t("2026-03-01T12:14:30Z")),
        };
        assert_eq!(
            forge_error_text(&e, now),
            "github.com rate limit reached; it resets at 12:14 UTC (in 15 min)."
        );
        let e = forge::Error::RateLimited {
            host: "h".into(),
            reset: None,
        };
        assert!(forge_error_text(&e, now).contains("try again"));
        assert_eq!(
            forge_error_text(&forge::Error::NotFound("x".into()), now),
            "not found: x"
        );
    }

    fn lr(path: &str, side: LineSide, line: u32) -> LineRef {
        LineRef {
            path: path.into(),
            side,
            line,
        }
    }

    #[test]
    fn review_draft_builds_line_comments() {
        let mut d = ReviewDraft::default();
        assert_eq!(d.add(&lr("b.rs", LineSide::New, 4), "   "), None);
        let a = d.add(&lr("b.rs", LineSide::New, 4), " later ").unwrap();
        d.add(&lr("a.rs", LineSide::Old, 9), "removed?").unwrap();
        let gone = d.add(&lr("a.rs", LineSide::New, 1), "drop me").unwrap();
        d.remove(gone);
        assert_ne!(a, gone);
        let c = d.line_comments();
        assert_eq!(
            c,
            vec![
                NewLineComment {
                    path: "a.rs".into(),
                    side: Side::Left,
                    line: 9,
                    body: "removed?".into()
                },
                NewLineComment {
                    path: "b.rs".into(),
                    side: Side::Right,
                    line: 4,
                    body: "later".into()
                },
            ]
        );
        assert_eq!(d.validate(ReviewEvent::Comment, ""), Ok(()));
        assert!(d.validate(ReviewEvent::RequestChanges, " ").is_err());
        assert_eq!(d.validate(ReviewEvent::RequestChanges, "fix"), Ok(()));
        d.clear();
        assert!(d.is_empty());
        assert!(d.validate(ReviewEvent::Comment, "").is_err());
        assert_eq!(d.validate(ReviewEvent::Comment, "lgtm"), Ok(()));
        assert_eq!(d.validate(ReviewEvent::Approve, ""), Ok(()));
    }

    fn thread(id: &str, path: &str, side: Side, line: Option<u32>, outdated: bool) -> ReviewThread {
        ReviewThread {
            id: id.into(),
            path: path.into(),
            side,
            line,
            resolved: false,
            outdated,
            comments: vec![Comment {
                id: format!("{id}-c"),
                author: user("rev"),
                body: "hm".into(),
                created_at: t("2026-01-01T00:00:00Z"),
                web_url: None,
            }],
        }
    }

    #[test]
    fn threads_map_onto_diff_lines() {
        let patch = b"diff --git a/src/a.rs b/src/a.rs\nindex 1111111..2222222 100644\n--- a/src/a.rs\n+++ b/src/a.rs\n@@ -10,3 +10,3 @@\n ctx\n-old\n+new\n tail\n";
        let files = git_core::diff::parse_unified(patch).unwrap();
        let shown = diff_lines(&files);
        assert!(shown.contains(&lr("src/a.rs", LineSide::New, 11)));
        assert!(shown.contains(&lr("src/a.rs", LineSide::Old, 11)));
        assert!(shown.contains(&lr("src/a.rs", LineSide::Old, 10)));
        assert!(!shown.contains(&lr("src/a.rs", LineSide::New, 13)));
        let mut threads = vec![
            thread("T1", "src/a.rs", Side::Right, Some(11), false),
            thread("T2", "src/a.rs", Side::Left, Some(11), false),
            thread("T3", "src/a.rs", Side::Right, Some(11), false),
            thread("T4", "src/a.rs", Side::Right, None, true),
            thread("T5", "src/a.rs", Side::Right, Some(40), false),
            thread("T6", "src/a.rs", Side::Right, Some(12), true),
        ];
        threads[2].resolved = true;
        let p = place_threads(&threads, &shown);
        assert_eq!(
            p.inline
                .get(&("src/a.rs".to_string(), LineSideKey::New, 11)),
            Some(&vec![0, 2])
        );
        assert_eq!(
            p.inline
                .get(&("src/a.rs".to_string(), LineSideKey::Old, 11)),
            Some(&vec![1])
        );
        assert_eq!(p.outdated, vec![3, 5]);
        assert_eq!(p.elsewhere, vec![4]);

        let mut draft = ReviewDraft::default();
        draft
            .add(&lr("src/a.rs", LineSide::New, 12), "pending")
            .unwrap();
        draft
            .add(&lr("src/a.rs", LineSide::Old, 11), "also")
            .unwrap();
        let labels = thread_annotations(&threads, &p, &draft);
        let find = |side, line| {
            labels
                .iter()
                .find(|(r, _)| r.side == side && r.line == line)
                .map(|(_, s)| s.as_str())
        };
        assert_eq!(find(LineSide::New, 11), Some("◆ 2 comments"));
        assert_eq!(find(LineSide::Old, 11), Some("◆ 1 comment · ✎ pending"));
        assert_eq!(find(LineSide::New, 12), Some("✎ pending"));
        threads[0].resolved = true;
        let labels = thread_annotations(&threads, &p, &ReviewDraft::default());
        assert_eq!(labels.len(), 2);
        assert!(labels.iter().any(|(_, s)| s == "✓ resolved (2)"));
        assert_eq!(location_text("x.rs", Side::Left, Some(3)), "x.rs:3 (old)");
        assert_eq!(location_text("x.rs", Side::Right, None), "x.rs");
    }

    #[test]
    fn comment_targets_round_trip() {
        let r = lr("a", LineSide::Old, 2);
        let (path, side, line) = comment_target(&r);
        assert_eq!(side, Side::Left);
        assert_eq!(line_ref(&path, side, line), r);
    }

    #[test]
    fn create_prefill() {
        assert_eq!(humanize_branch("feature/add-login_form"), "Add login form");
        assert_eq!(humanize_branch("fix"), "Fix");
        assert_eq!(humanize_branch(""), "");
        assert_eq!(
            prefill("x", &[("Subject".into(), "Body text\n".into())]),
            ("Subject".to_string(), "Body text".to_string())
        );
        assert_eq!(
            prefill(
                "feat/new-thing",
                &[("One".into(), "a".into()), ("Two".into(), String::new())]
            ),
            ("New thing".to_string(), "- One\n- Two".to_string())
        );
        assert_eq!(prefill("wip", &[]), ("Wip".to_string(), String::new()));
    }

    #[test]
    fn base_branch_suggestions() {
        let b: Vec<String> = ["zeta", "main", "develop", "feature/x", "alpha", "release"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(
            base_suggestions(&b, Some("release"), "feature/x", "", 4),
            ["release", "develop", "main", "alpha"]
        );
        assert_eq!(
            base_suggestions(&b, None, "main", "E", 10),
            ["develop", "feature/x", "release", "zeta"]
        );
    }

    #[test]
    fn overrides_from_git_config() {
        let out = "forge.git.example.com.type gitlab\nforge.code.corp.type GitHub\nforge.bad.type nope\nother.key x\nforge.tfs.local.type azure-devops\n";
        assert_eq!(
            parse_overrides(out),
            vec![
                ("git.example.com".to_string(), ProviderKind::GitLab),
                ("code.corp".to_string(), ProviderKind::GitHub),
                ("tfs.local".to_string(), ProviderKind::Azure),
            ]
        );
    }

    #[test]
    fn token_help_names_the_scope() {
        let repo = RemoteRepo {
            kind: ProviderKind::GitHub,
            host: "github.com".into(),
            api_base: "https://api.github.com".into(),
            owner: "o".into(),
            name: "r".into(),
            remote: "origin".into(),
        };
        let h = token_help(&repo);
        assert!(h.contains("repo") && h.contains("github.com/settings/tokens"));
        assert_eq!(remote_label(&repo), "origin — GitHub o/r");
        let ghe = RemoteRepo {
            host: "ghe.corp".into(),
            ..repo
        };
        assert!(token_help(&ghe).contains("https://ghe.corp/settings/tokens"));
    }
}
