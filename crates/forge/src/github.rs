//! GitHub (github.com and GitHub Enterprise Server) provider.
//!
//! REST v3 for everything except review threads, which only GraphQL
//! exposes (`reviewThreads`, `resolveReviewThread`, `unresolveReviewThread`,
//! `addPullRequestReviewThreadReply`). Lists are enriched with one GraphQL
//! query for comment counts and the head commit's check rollup; when that
//! query fails the rows simply lack those fields.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::auth::Credentials;
use crate::http::{Client, Method};
use crate::*;

/// How many rows get comment counts / check states from the GraphQL query.
const ENRICH_LIMIT: usize = 60;

pub struct GitHub {
    repo: RemoteRepo,
    client: Client,
}

impl GitHub {
    pub fn new(repo: RemoteRepo, creds: Credentials) -> Self {
        let client = Client::new(&repo.api_base, &repo.host, creds)
            .with_header("Accept", "application/vnd.github+json")
            .with_header("X-GitHub-Api-Version", "2022-11-28");
        GitHub { repo, client }
    }

    /// `/repos/{owner}/{name}` + `rest`.
    fn path(&self, rest: &str) -> String {
        format!("/repos/{}/{}{}", self.repo.owner, self.repo.name, rest)
    }

    /// GraphQL endpoint: `https://api.github.com/graphql`, or
    /// `https://host/api/graphql` for Enterprise (`.../api/v3`).
    fn graphql_url(&self) -> String {
        match self.client.base.strip_suffix("/api/v3") {
            Some(root) => format!("{root}/api/graphql"),
            None => format!("{}/graphql", self.client.base),
        }
    }

    /// Runs a GraphQL query and returns its `data`. GraphQL `errors` become
    /// [`Error::NotFound`] (type `NOT_FOUND`), [`Error::Unauthorized`]
    /// (`FORBIDDEN`), [`Error::RateLimited`] (`RATE_LIMITED`) or
    /// [`Error::Http`].
    pub fn graphql(&self, query: &str, variables: Value) -> Result<Value> {
        let url = self.graphql_url();
        let body = json!({ "query": query, "variables": variables });
        let resp: Value = self.client.send(Method::Post, &url, Some(&body))?.json()?;
        if let Some(errors) = resp.get("errors").and_then(Value::as_array)
            && let Some(first) = errors.first()
        {
            let message = errors
                .iter()
                .filter_map(|e| e.get("message").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("; ");
            return Err(match first.get("type").and_then(Value::as_str) {
                Some("NOT_FOUND") => Error::NotFound(message),
                Some("FORBIDDEN") => Error::Unauthorized {
                    host: self.repo.host.clone(),
                    message,
                },
                Some("RATE_LIMITED") => Error::RateLimited {
                    host: self.repo.host.clone(),
                    reset: None,
                },
                _ => Error::Http {
                    status: 200,
                    url,
                    message,
                },
            });
        }
        resp.get("data")
            .cloned()
            .filter(|d| !d.is_null())
            .ok_or_else(|| Error::Parse("GraphQL response without data".into()))
    }

    fn vars(&self, extra: Value) -> Value {
        let mut v = json!({ "owner": self.repo.owner, "name": self.repo.name });
        if let (Some(o), Some(e)) = (v.as_object_mut(), extra.as_object()) {
            for (k, val) in e {
                o.insert(k.clone(), val.clone());
            }
        }
        v
    }

    fn pulls(&self, state: &str, limit: usize) -> Result<Vec<GhPull>> {
        let per_page = limit.clamp(1, 100);
        self.client.get_paged(
            &self.path(&format!(
                "/pulls?state={state}&sort=updated&direction=desc&per_page={per_page}"
            )),
            limit,
        )
    }

    /// Numbers matching a search qualifier (`author:@me`, ...), newest first.
    fn search_numbers(&self, state: &str, qualifier: &str, limit: usize) -> Result<Vec<u64>> {
        let q = format!(
            "repo:{}/{}+is:pr+is:{state}+{qualifier}",
            self.repo.owner, self.repo.name
        );
        let per_page = limit.clamp(1, 100);
        let r: GhSearch = self.client.get(&format!(
            "/search/issues?q={}&sort=updated&order=desc&per_page={per_page}",
            q.replace(':', "%3A").replace('@', "%40")
        ))?;
        Ok(r.items.into_iter().map(|i| i.number).collect())
    }

    /// Fills `comments_count` and `checks` of the first rows with one
    /// GraphQL query. Errors are ignored (the rows keep `None`).
    fn enrich(&self, prs: &mut [PullRequest]) {
        let n = prs.len().min(ENRICH_LIMIT);
        let rows = &mut prs[..n];
        if rows.is_empty() {
            return;
        }
        let fields = rows
            .iter()
            .map(|p| {
                format!(
                    "p{n}: pullRequest(number: {n}) {{ comments {{ totalCount }} \
                     commits(last: 1) {{ nodes {{ commit {{ statusCheckRollup {{ state }} }} }} }} }}",
                    n = p.number
                )
            })
            .collect::<Vec<_>>()
            .join(" ");
        let query = format!(
            "query($owner: String!, $name: String!) {{ repository(owner: $owner, name: $name) {{ {fields} }} }}"
        );
        let Ok(data) = self.graphql(&query, self.vars(json!({}))) else {
            return;
        };
        let Some(repo) = data.get("repository") else {
            return;
        };
        for p in rows.iter_mut() {
            let Some(node) = repo.get(format!("p{}", p.number)) else {
                continue;
            };
            if let Some(n) = node.pointer("/comments/totalCount").and_then(Value::as_u64) {
                p.comments_count = Some(n as u32);
            }
            p.checks = node
                .pointer("/commits/nodes/0/commit/statusCheckRollup/state")
                .and_then(Value::as_str)
                .map(rollup_state);
        }
    }

    /// Merge methods the repository allows (all three when the token can't
    /// see the settings).
    fn merge_methods(&self) -> Vec<MergeMethod> {
        let Ok(r) = self.client.get::<GhRepoSettings>(&self.path("")) else {
            return vec![MergeMethod::Merge, MergeMethod::Squash, MergeMethod::Rebase];
        };
        let mut out = Vec::new();
        if r.allow_merge_commit.unwrap_or(true) {
            out.push(MergeMethod::Merge);
        }
        if r.allow_squash_merge.unwrap_or(true) {
            out.push(MergeMethod::Squash);
        }
        if r.allow_rebase_merge.unwrap_or(true) {
            out.push(MergeMethod::Rebase);
        }
        out
    }

    /// Check runs and commit statuses of `sha`.
    fn checks(&self, sha: &str) -> Result<Vec<Check>> {
        let mut out = Vec::new();
        let runs: GhCheckRuns = self
            .client
            .get(&self.path(&format!("/commits/{sha}/check-runs?per_page=100")))?;
        for r in runs.check_runs {
            out.push(Check {
                state: check_run_state(&r.status, r.conclusion.as_deref()),
                description: r.output.and_then(|o| o.title.filter(|t| !t.is_empty())),
                url: r.html_url.or(r.details_url),
                name: r.name,
            });
        }
        let status: GhCombinedStatus = self
            .client
            .get(&self.path(&format!("/commits/{sha}/status")))?;
        for s in status.statuses {
            out.push(Check {
                name: s.context,
                state: status_state(&s.state),
                url: s.target_url.filter(|u| !u.is_empty()),
                description: s.description.filter(|d| !d.is_empty()),
            });
        }
        Ok(out)
    }

    fn reviewers(&self, number: u64, requested: &[GhUser]) -> Result<Vec<Reviewer>> {
        let reviews: Vec<GhReview> = self.client.get_paged(
            &self.path(&format!("/pulls/{number}/reviews?per_page=100")),
            1000,
        )?;
        Ok(latest_verdicts(&reviews, requested))
    }
}

/// The latest verdict per reviewer: a later approval / change request /
/// dismissal replaces an earlier one; plain comments count only when the
/// reviewer gave no verdict. Requested reviewers without a review are
/// `Pending`. Order: first review first, then pending reviewers.
fn latest_verdicts(reviews: &[GhReview], requested: &[GhUser]) -> Vec<Reviewer> {
    let mut order: Vec<String> = Vec::new();
    let mut by_user: HashMap<String, Reviewer> = HashMap::new();
    for r in reviews {
        let Some(user) = &r.user else { continue };
        let verdict = match r.state.as_str() {
            "APPROVED" => ReviewVerdict::Approved,
            "CHANGES_REQUESTED" => ReviewVerdict::ChangesRequested,
            "DISMISSED" => ReviewVerdict::Dismissed,
            "COMMENTED" => ReviewVerdict::Commented,
            // The viewer's own unsubmitted review.
            _ => continue,
        };
        if !by_user.contains_key(&user.login) {
            order.push(user.login.clone());
        }
        let entry = by_user.entry(user.login.clone()).or_insert(Reviewer {
            user: user.to_user(),
            verdict,
        });
        if verdict != ReviewVerdict::Commented || entry.verdict == ReviewVerdict::Commented {
            entry.verdict = verdict;
        }
    }
    let mut out: Vec<Reviewer> = order
        .into_iter()
        .filter_map(|l| by_user.remove(&l))
        .collect();
    for u in requested {
        // A re-requested reviewer is pending again.
        match out.iter_mut().find(|r| r.user.login == u.login) {
            Some(r) => r.verdict = ReviewVerdict::Pending,
            None => out.push(Reviewer {
                user: u.to_user(),
                verdict: ReviewVerdict::Pending,
            }),
        }
    }
    out
}

fn check_run_state(status: &str, conclusion: Option<&str>) -> ChecksState {
    if status != "completed" {
        return ChecksState::Pending;
    }
    match conclusion {
        Some("success") => ChecksState::Success,
        Some("neutral" | "skipped" | "stale") => ChecksState::Neutral,
        Some(_) => ChecksState::Failure,
        None => ChecksState::Pending,
    }
}

fn status_state(state: &str) -> ChecksState {
    match state {
        "success" => ChecksState::Success,
        "pending" => ChecksState::Pending,
        _ => ChecksState::Failure,
    }
}

/// `StatusCheckRollupState` (GraphQL).
fn rollup_state(s: &str) -> ChecksState {
    match s {
        "SUCCESS" => ChecksState::Success,
        "PENDING" | "EXPECTED" => ChecksState::Pending,
        "FAILURE" | "ERROR" => ChecksState::Failure,
        _ => ChecksState::Neutral,
    }
}

fn side_name(side: Side) -> &'static str {
    match side {
        Side::Left => "LEFT",
        Side::Right => "RIGHT",
    }
}

// ---------------------------------------------------------------- JSON

#[derive(Debug, Clone, Deserialize)]
struct GhUser {
    login: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    avatar_url: Option<String>,
}

impl GhUser {
    fn to_user(&self) -> User {
        User {
            login: self.login.clone(),
            display_name: self.name.clone().filter(|n| !n.is_empty()),
            avatar_url: self.avatar_url.clone(),
        }
    }
}

fn ghost() -> User {
    User {
        login: "ghost".into(),
        display_name: None,
        avatar_url: None,
    }
}

#[derive(Debug, Deserialize)]
struct GhRepoRef {
    #[serde(default)]
    full_name: Option<String>,
    #[serde(default)]
    clone_url: Option<String>,
}

#[derive(Debug, Deserialize)]
struct GhBranch {
    #[serde(rename = "ref")]
    ref_name: String,
    #[serde(default)]
    sha: Option<String>,
    #[serde(default)]
    repo: Option<GhRepoRef>,
}

#[derive(Debug, Deserialize)]
struct GhLabel {
    name: String,
}

#[derive(Debug, Deserialize)]
struct GhPull {
    number: u64,
    title: String,
    state: String,
    #[serde(default)]
    draft: Option<bool>,
    #[serde(default)]
    merged: Option<bool>,
    #[serde(default)]
    merged_at: Option<String>,
    #[serde(default)]
    user: Option<GhUser>,
    head: GhBranch,
    base: GhBranch,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    html_url: String,
    #[serde(default)]
    labels: Vec<GhLabel>,
    #[serde(default)]
    comments: Option<u32>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    mergeable: Option<bool>,
    #[serde(default)]
    additions: Option<u32>,
    #[serde(default)]
    deletions: Option<u32>,
    #[serde(default)]
    changed_files: Option<u32>,
    #[serde(default)]
    requested_reviewers: Vec<GhUser>,
}

impl GhPull {
    fn is_fork(&self) -> bool {
        match (&self.head.repo, &self.base.repo) {
            (Some(h), Some(b)) => h.full_name.is_some() && h.full_name != b.full_name,
            _ => false,
        }
    }

    fn to_pr(&self) -> PullRequest {
        let merged = self.merged == Some(true) || self.merged_at.is_some();
        PullRequest {
            number: self.number,
            title: self.title.clone(),
            state: match (self.state.as_str(), merged) {
                (_, true) => PrState::Merged,
                ("open", _) => PrState::Open,
                _ => PrState::Closed,
            },
            draft: self.draft.unwrap_or(false),
            author: self
                .user
                .as_ref()
                .map(GhUser::to_user)
                .unwrap_or_else(ghost),
            head_ref: self.head.ref_name.clone(),
            head_sha: self.head.sha.clone(),
            head_repo_clone_url: if self.is_fork() {
                self.head.repo.as_ref().and_then(|r| r.clone_url.clone())
            } else {
                None
            },
            base_ref: self.base.ref_name.clone(),
            created_at: self.created_at,
            updated_at: self.updated_at,
            web_url: self.html_url.clone(),
            labels: self.labels.iter().map(|l| l.name.clone()).collect(),
            comments_count: self.comments,
            checks: None,
        }
    }
}

#[derive(Debug, Deserialize)]
struct GhSearchItem {
    number: u64,
}

#[derive(Debug, Deserialize)]
struct GhSearch {
    #[serde(default)]
    items: Vec<GhSearchItem>,
}

#[derive(Debug, Deserialize)]
struct GhRepoSettings {
    #[serde(default)]
    allow_merge_commit: Option<bool>,
    #[serde(default)]
    allow_squash_merge: Option<bool>,
    #[serde(default)]
    allow_rebase_merge: Option<bool>,
}

#[derive(Debug, Deserialize)]
struct GhCheckOutput {
    #[serde(default)]
    title: Option<String>,
}

#[derive(Debug, Deserialize)]
struct GhCheckRun {
    name: String,
    status: String,
    #[serde(default)]
    conclusion: Option<String>,
    #[serde(default)]
    html_url: Option<String>,
    #[serde(default)]
    details_url: Option<String>,
    #[serde(default)]
    output: Option<GhCheckOutput>,
}

#[derive(Debug, Deserialize)]
struct GhCheckRuns {
    #[serde(default)]
    check_runs: Vec<GhCheckRun>,
}

#[derive(Debug, Deserialize)]
struct GhStatus {
    context: String,
    state: String,
    #[serde(default)]
    target_url: Option<String>,
    #[serde(default)]
    description: Option<String>,
}

#[derive(Debug, Deserialize)]
struct GhCombinedStatus {
    #[serde(default)]
    statuses: Vec<GhStatus>,
}

#[derive(Debug, Deserialize)]
struct GhRun {
    id: u64,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    display_title: Option<String>,
    #[serde(default)]
    head_branch: Option<String>,
    #[serde(default)]
    head_sha: String,
    #[serde(default)]
    event: String,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    conclusion: Option<String>,
    #[serde(default)]
    run_attempt: Option<u32>,
    #[serde(default)]
    run_number: u64,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    #[serde(default)]
    html_url: String,
}

impl GhRun {
    fn to_run(self) -> CiRun {
        CiRun {
            id: self.id,
            state: check_run_state(
                self.status.as_deref().unwrap_or("completed"),
                self.conclusion.as_deref(),
            ),
            workflow: self.name.unwrap_or_default(),
            title: self.display_title.unwrap_or_default(),
            branch: self.head_branch.unwrap_or_default(),
            head_sha: self.head_sha,
            event: self.event,
            attempt: self.run_attempt.unwrap_or(1),
            number: self.run_number,
            created_at: self.created_at,
            updated_at: self.updated_at,
            web_url: self.html_url,
        }
    }
}

#[derive(Debug, Deserialize)]
struct GhRuns {
    #[serde(default)]
    workflow_runs: Vec<GhRun>,
}

#[derive(Debug, Deserialize)]
struct GhStep {
    name: String,
    status: String,
    #[serde(default)]
    conclusion: Option<String>,
    #[serde(default)]
    number: u32,
    #[serde(default)]
    started_at: Option<DateTime<Utc>>,
    #[serde(default)]
    completed_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Deserialize)]
struct GhJob {
    id: u64,
    name: String,
    status: String,
    #[serde(default)]
    conclusion: Option<String>,
    #[serde(default)]
    started_at: Option<DateTime<Utc>>,
    #[serde(default)]
    completed_at: Option<DateTime<Utc>>,
    #[serde(default)]
    html_url: Option<String>,
    #[serde(default)]
    steps: Vec<GhStep>,
}

impl GhJob {
    fn to_job(self) -> CiJob {
        CiJob {
            id: self.id,
            state: check_run_state(&self.status, self.conclusion.as_deref()),
            name: self.name,
            started_at: self.started_at,
            completed_at: self.completed_at,
            web_url: self.html_url,
            steps: self
                .steps
                .into_iter()
                .map(|s| CiStep {
                    state: check_run_state(&s.status, s.conclusion.as_deref()),
                    number: s.number,
                    name: s.name,
                    started_at: s.started_at,
                    completed_at: s.completed_at,
                })
                .collect(),
        }
    }
}

#[derive(Debug, Deserialize)]
struct GhJobs {
    #[serde(default)]
    jobs: Vec<GhJob>,
}

/// Percent-encodes a query value (branch names may hold `/`, `#`, `+`, ...).
fn query_value(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

#[derive(Debug, Deserialize)]
struct GhReview {
    #[serde(default)]
    user: Option<GhUser>,
    state: String,
}

#[derive(Debug, Deserialize)]
struct GhComment {
    id: u64,
    #[serde(default)]
    user: Option<GhUser>,
    #[serde(default)]
    body: Option<String>,
    created_at: DateTime<Utc>,
    #[serde(default)]
    html_url: Option<String>,
}

impl GhComment {
    fn to_comment(&self) -> Comment {
        Comment {
            id: self.id.to_string(),
            author: self
                .user
                .as_ref()
                .map(GhUser::to_user)
                .unwrap_or_else(ghost),
            body: self.body.clone().unwrap_or_default(),
            created_at: self.created_at,
            web_url: self.html_url.clone(),
        }
    }
}

/// A GraphQL comment node.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GqlComment {
    id: String,
    #[serde(default)]
    body: String,
    created_at: DateTime<Utc>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    author: Option<GqlAuthor>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GqlAuthor {
    login: String,
    #[serde(default)]
    avatar_url: Option<String>,
    #[serde(default)]
    name: Option<String>,
}

impl GqlComment {
    fn to_comment(&self) -> Comment {
        Comment {
            id: self.id.clone(),
            author: self
                .author
                .as_ref()
                .map(|a| User {
                    login: a.login.clone(),
                    display_name: a.name.clone().filter(|n| !n.is_empty()),
                    avatar_url: a.avatar_url.clone(),
                })
                .unwrap_or_else(ghost),
            body: self.body.clone(),
            created_at: self.created_at,
            web_url: self.url.clone(),
        }
    }
}

#[derive(Debug, Deserialize)]
struct GqlNodes<T> {
    #[serde(default = "Vec::new")]
    nodes: Vec<T>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GqlThread {
    id: String,
    #[serde(default)]
    is_resolved: bool,
    #[serde(default)]
    is_outdated: bool,
    path: String,
    #[serde(default)]
    line: Option<u32>,
    #[serde(default)]
    diff_side: Option<String>,
    comments: GqlNodes<GqlComment>,
}

const COMMENT_FIELDS: &str =
    "id body createdAt url author { login avatarUrl ... on User { name } }";

// ---------------------------------------------------------------- Forge

impl Forge for GitHub {
    fn kind(&self) -> ProviderKind {
        ProviderKind::GitHub
    }

    fn repo(&self) -> &RemoteRepo {
        &self.repo
    }

    fn current_user(&self) -> Result<User> {
        Ok(self.client.get::<GhUser>("/user")?.to_user())
    }

    fn list(&self, filter: PrFilter, limit: usize) -> Result<Vec<PullRequest>> {
        self.list_query(
            match filter {
                PrFilter::Open => PrQuery::Open,
                PrFilter::Closed => PrQuery::Closed,
                PrFilter::All => PrQuery::All,
            },
            limit,
        )
    }

    fn list_query(&self, query: PrQuery, limit: usize) -> Result<Vec<PullRequest>> {
        let state = match query.state_filter() {
            PrFilter::Open => "open",
            PrFilter::Closed => "closed",
            PrFilter::All => "all",
        };
        let qualifier = match query {
            PrQuery::Mine => Some("author:@me"),
            PrQuery::ReviewRequested => Some("review-requested:@me"),
            _ => None,
        };
        let mut prs: Vec<PullRequest> = match qualifier {
            None => self
                .pulls(state, limit)?
                .iter()
                .map(GhPull::to_pr)
                .collect(),
            Some(q) => {
                let numbers = self.search_numbers(state, q, limit)?;
                if numbers.is_empty() {
                    return Ok(Vec::new());
                }
                // Search results lack branches: take the rows from the
                // pull list (newest first), in search order.
                let mut by_number: HashMap<u64, PullRequest> = self
                    .pulls(state, limit.max(300))?
                    .iter()
                    .map(|p| (p.number, p.to_pr()))
                    .collect();
                let mut out: Vec<PullRequest> =
                    numbers.iter().filter_map(|n| by_number.remove(n)).collect();
                // Older PRs beyond the pull list: fetch them one by one.
                let missing: Vec<u64> = numbers
                    .iter()
                    .copied()
                    .filter(|n| !out.iter().any(|p| p.number == *n))
                    .collect();
                for n in missing {
                    if out.len() >= limit {
                        break;
                    }
                    let p: GhPull = self.client.get(&self.path(&format!("/pulls/{n}")))?;
                    out.push(p.to_pr());
                }
                // Keep the search order.
                out.sort_by_key(|p| numbers.iter().position(|n| *n == p.number));
                out.truncate(limit);
                out
            }
        };
        self.enrich(&mut prs);
        Ok(prs)
    }

    fn detail(&self, number: u64) -> Result<PullRequestDetail> {
        let p: GhPull = self.client.get(&self.path(&format!("/pulls/{number}")))?;
        let mut pr = p.to_pr();
        let checks = match &p.head.sha {
            Some(sha) => self.checks(sha)?,
            None => Vec::new(),
        };
        pr.checks = summarize_checks(checks.iter().map(|c| &c.state));
        let reviewers = self.reviewers(number, &p.requested_reviewers)?;
        Ok(PullRequestDetail {
            body: p.body.clone().unwrap_or_default(),
            reviewers,
            checks,
            mergeable: if pr.state == PrState::Open {
                p.mergeable
            } else {
                Some(false)
            },
            merge_methods: self.merge_methods(),
            additions: p.additions,
            deletions: p.deletions,
            changed_files: p.changed_files,
            pr,
        })
    }

    fn comments(&self, number: u64) -> Result<Vec<Comment>> {
        let list: Vec<GhComment> = self.client.get_paged(
            &self.path(&format!("/issues/{number}/comments?per_page=100")),
            5000,
        )?;
        Ok(list.iter().map(GhComment::to_comment).collect())
    }

    fn review_threads(&self, number: u64) -> Result<Vec<ReviewThread>> {
        let query = format!(
            "query($owner: String!, $name: String!, $number: Int!, $after: String) {{ \
             repository(owner: $owner, name: $name) {{ pullRequest(number: $number) {{ \
             reviewThreads(first: 100, after: $after) {{ pageInfo {{ hasNextPage endCursor }} \
             nodes {{ id isResolved isOutdated path line diffSide \
             comments(first: 100) {{ nodes {{ {COMMENT_FIELDS} }} }} }} }} }} }} }}"
        );
        let mut out = Vec::new();
        let mut after: Option<String> = None;
        loop {
            let data = self.graphql(
                &query,
                self.vars(json!({ "number": number, "after": after })),
            )?;
            let threads = data
                .pointer("/repository/pullRequest/reviewThreads")
                .ok_or_else(|| Error::NotFound(format!("pull request #{number}")))?;
            let nodes: Vec<GqlThread> =
                serde_json::from_value(threads.get("nodes").cloned().unwrap_or(json!([])))
                    .map_err(|e| Error::Parse(e.to_string()))?;
            for t in nodes {
                out.push(ReviewThread {
                    id: t.id,
                    path: t.path,
                    side: if t.diff_side.as_deref() == Some("LEFT") {
                        Side::Left
                    } else {
                        Side::Right
                    },
                    line: t.line,
                    resolved: t.is_resolved,
                    outdated: t.is_outdated,
                    comments: t
                        .comments
                        .nodes
                        .iter()
                        .map(GqlComment::to_comment)
                        .collect(),
                });
            }
            let next = threads
                .pointer("/pageInfo/hasNextPage")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            after = threads
                .pointer("/pageInfo/endCursor")
                .and_then(Value::as_str)
                .map(str::to_string);
            if !next || after.is_none() {
                break;
            }
        }
        Ok(out)
    }

    fn add_comment(&self, number: u64, body: &str) -> Result<Comment> {
        let c: GhComment = self.client.post(
            &self.path(&format!("/issues/{number}/comments")),
            &json!({ "body": body }),
        )?;
        Ok(c.to_comment())
    }

    fn reply_to_thread(&self, _number: u64, thread_id: &str, body: &str) -> Result<Comment> {
        let query = format!(
            "mutation($thread: ID!, $body: String!) {{ addPullRequestReviewThreadReply(input: \
             {{ pullRequestReviewThreadId: $thread, body: $body }}) {{ comment {{ {COMMENT_FIELDS} }} }} }}"
        );
        let data = self.graphql(&query, json!({ "thread": thread_id, "body": body }))?;
        let c = data
            .pointer("/addPullRequestReviewThreadReply/comment")
            .cloned()
            .ok_or_else(|| Error::Parse("reply without comment".into()))?;
        let c: GqlComment = serde_json::from_value(c).map_err(|e| Error::Parse(e.to_string()))?;
        Ok(c.to_comment())
    }

    fn set_thread_resolved(&self, _number: u64, thread_id: &str, resolved: bool) -> Result<()> {
        let op = if resolved {
            "resolveReviewThread"
        } else {
            "unresolveReviewThread"
        };
        let query = format!(
            "mutation($thread: ID!) {{ {op}(input: {{ threadId: $thread }}) {{ thread {{ id isResolved }} }} }}"
        );
        self.graphql(&query, json!({ "thread": thread_id }))?;
        Ok(())
    }

    fn submit_review(
        &self,
        number: u64,
        event: ReviewEvent,
        body: &str,
        comments: &[NewLineComment],
    ) -> Result<()> {
        let mut payload = json!({
            "event": match event {
                ReviewEvent::Approve => "APPROVE",
                ReviewEvent::RequestChanges => "REQUEST_CHANGES",
                ReviewEvent::Comment => "COMMENT",
            },
        });
        if !body.trim().is_empty() {
            payload["body"] = json!(body);
        }
        if !comments.is_empty() {
            payload["comments"] = comments
                .iter()
                .map(|c| {
                    json!({
                        "path": c.path,
                        "line": c.line,
                        "side": side_name(c.side),
                        "body": c.body,
                    })
                })
                .collect();
        }
        self.client.send_json(
            Method::Post,
            &self.path(&format!("/pulls/{number}/reviews")),
            &payload,
        )?;
        Ok(())
    }

    fn merge(&self, number: u64, method: MergeMethod, delete_branch: bool) -> Result<()> {
        let p: GhPull = self.client.get(&self.path(&format!("/pulls/{number}")))?;
        let mut payload = json!({
            "merge_method": match method {
                MergeMethod::Merge => "merge",
                MergeMethod::Squash => "squash",
                MergeMethod::Rebase => "rebase",
            },
        });
        if let Some(sha) = &p.head.sha {
            // Fail instead of merging commits the user hasn't seen.
            payload["sha"] = json!(sha);
        }
        self.client.send_json(
            Method::Put,
            &self.path(&format!("/pulls/{number}/merge")),
            &payload,
        )?;
        if delete_branch && !p.is_fork() && p.head.repo.is_some() {
            let r = self.client.send(
                Method::Delete,
                &self.path(&format!("/git/refs/heads/{}", p.head.ref_name)),
                None,
            );
            match r {
                Ok(_) => {}
                // Already deleted (e.g. "automatically delete head branches").
                Err(Error::Http { status: 422, .. }) | Err(Error::NotFound(_)) => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    fn create(
        &self,
        title: &str,
        body: &str,
        head: &str,
        base: &str,
        draft: bool,
    ) -> Result<PullRequest> {
        let p: GhPull = self.client.post(
            &self.path("/pulls"),
            &json!({
                "title": title,
                "body": body,
                "head": head,
                "base": base,
                "draft": draft,
            }),
        )?;
        Ok(p.to_pr())
    }

    fn commit_checks(&self, sha: &str) -> Result<Vec<Check>> {
        self.checks(sha)
    }

    fn ci_runs(&self, branch: Option<&str>, limit: usize) -> Result<Vec<CiRun>> {
        let per_page = limit.clamp(1, 100);
        let mut q = format!("/actions/runs?per_page={per_page}");
        if let Some(b) = branch {
            q.push_str(&format!("&branch={}", query_value(b)));
        }
        let r: GhRuns = self.client.get(&self.path(&q))?;
        Ok(r.workflow_runs
            .into_iter()
            .take(limit)
            .map(GhRun::to_run)
            .collect())
    }

    fn ci_jobs(&self, run_id: u64) -> Result<Vec<CiJob>> {
        let r: GhJobs = self.client.get(&self.path(&format!(
            "/actions/runs/{run_id}/jobs?filter=latest&per_page=100"
        )))?;
        Ok(r.jobs.into_iter().map(GhJob::to_job).collect())
    }

    /// GitHub answers with a redirect to a short-lived download URL; the
    /// client follows it without the token.
    fn ci_job_log(&self, job_id: u64) -> Result<String> {
        let r = self.client.send(
            Method::Get,
            &self.path(&format!("/actions/jobs/{job_id}/logs")),
            None,
        )?;
        Ok(String::from_utf8_lossy(&r.body).into_owned())
    }

    fn fetch_spec(&self, pr: &PullRequest) -> FetchSpec {
        let local_ref = format!("refs/fuji/pr/{}", pr.number);
        FetchSpec {
            remote: self.repo.remote.clone(),
            refspec: format!("refs/pull/{}/head:{local_ref}", pr.number),
            local_ref,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::mock;

    type Route = (&'static str, String, u16, String, Vec<(String, String)>);

    fn route(method: &'static str, path: &str, status: u16, body: Value) -> Route {
        (method, path.to_string(), status, body.to_string(), vec![])
    }

    fn gh(base: &str) -> GitHub {
        GitHub::new(
            RemoteRepo {
                kind: ProviderKind::GitHub,
                host: "github.com".into(),
                api_base: base.to_string(),
                owner: "octo".into(),
                name: "app".into(),
                remote: "origin".into(),
            },
            Credentials::Bearer("test-token".into()),
        )
    }

    fn user(login: &str) -> Value {
        json!({ "login": login, "avatar_url": format!("https://avatars/{login}") })
    }

    fn pull(number: u64, state: &str, merged_at: Option<&str>, fork: bool) -> Value {
        json!({
            "number": number,
            "title": format!("PR {number}"),
            "state": state,
            "draft": number == 2,
            "merged_at": merged_at,
            "user": user("alice"),
            "head": {
                "ref": format!("feature-{number}"),
                "sha": format!("{number:040}"),
                "repo": {
                    "full_name": if fork { "alice/app" } else { "octo/app" },
                    "clone_url": if fork { "https://github.com/alice/app.git" } else { "https://github.com/octo/app.git" },
                },
            },
            "base": { "ref": "main", "sha": "b".repeat(40), "repo": { "full_name": "octo/app", "clone_url": "https://github.com/octo/app.git" } },
            "created_at": "2026-01-01T10:00:00Z",
            "updated_at": "2026-01-02T10:00:00Z",
            "html_url": format!("https://github.com/octo/app/pull/{number}"),
            "labels": [{ "name": "bug" }],
            "requested_reviewers": [],
        })
    }

    fn seen(srv: &mock::Server) -> Vec<mock::Seen> {
        srv.seen.lock().unwrap().clone()
    }

    #[test]
    fn current_user_sends_token_and_headers() {
        let srv = mock::start(vec![route(
            "GET",
            "/user",
            200,
            json!({ "login": "me", "name": "Me Myself", "avatar_url": null }),
        )]);
        let u = gh(&srv.base).current_user().unwrap();
        assert_eq!(u.login, "me");
        assert_eq!(u.display_name.as_deref(), Some("Me Myself"));
        assert_eq!(seen(&srv)[0].auth.as_deref(), Some("Bearer test-token"));
    }

    #[test]
    fn unauthorized_and_rate_limits_map_to_errors() {
        let srv = mock::start(vec![
            route("GET", "/user", 401, json!({ "message": "Bad credentials" })),
            (
                "GET",
                "/repos/octo/app/pulls/1".into(),
                403,
                json!({ "message": "API rate limit exceeded" }).to_string(),
                vec![
                    ("X-RateLimit-Remaining".into(), "0".into()),
                    ("X-RateLimit-Reset".into(), "1767225600".into()),
                ],
            ),
        ]);
        let g = gh(&srv.base);
        assert!(matches!(g.current_user(), Err(Error::Unauthorized { .. })));
        match g.detail(1) {
            Err(Error::RateLimited { reset: Some(t), .. }) => {
                assert_eq!(t.timestamp(), 1_767_225_600)
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn ci_runs_jobs_and_logs() {
        let srv = mock::start(vec![
            route(
                "GET",
                "/repos/octo/app/actions/runs?per_page=20&branch=feat%2Fa%2Bb",
                200,
                json!({ "total_count": 1, "workflow_runs": [{
                    "id": 42, "name": "CI", "display_title": "Fix login",
                    "head_branch": "feat/a+b", "head_sha": "abc", "event": "push",
                    "status": "completed", "conclusion": "failure",
                    "run_attempt": 2, "run_number": 17,
                    "created_at": "2026-12-01T10:00:00Z", "updated_at": "2026-12-01T10:05:00Z",
                    "html_url": "https://github.com/octo/app/actions/runs/42"
                }, {
                    "id": 41, "name": "CI", "head_branch": "feat/a+b", "head_sha": "abd",
                    "event": "push", "status": "in_progress", "conclusion": null,
                    "run_number": 16,
                    "created_at": "2026-12-01T09:00:00Z", "updated_at": "2026-12-01T09:00:00Z",
                    "html_url": ""
                }] }),
            ),
            route(
                "GET",
                "/repos/octo/app/actions/runs/42/jobs?filter=latest",
                200,
                json!({ "jobs": [{
                    "id": 7, "name": "test", "status": "completed", "conclusion": "failure",
                    "started_at": "2026-12-01T10:00:00Z", "completed_at": "2026-12-01T10:04:00Z",
                    "html_url": "https://github.com/octo/app/actions/runs/42/job/7",
                    "steps": [
                        { "name": "Set up job", "status": "completed", "conclusion": "success", "number": 1,
                          "started_at": "2026-12-01T10:00:00Z", "completed_at": "2026-12-01T10:00:02Z" },
                        { "name": "Run cargo test", "status": "completed", "conclusion": "failure", "number": 2,
                          "started_at": "2026-12-01T10:00:02Z", "completed_at": "2026-12-01T10:04:00Z" }
                    ]
                }] }),
            ),
            (
                "GET",
                "/repos/octo/app/actions/jobs/7/logs".into(),
                302,
                String::new(),
                vec![("Location".into(), "{base}/blob/job-7.txt?sig=x".into())],
            ),
            (
                "GET",
                "/blob/job-7.txt".into(),
                200,
                "2026-12-01T10:00:03.0000000Z ##[error]boom\n".into(),
                vec![],
            ),
        ]);
        let g = gh(&srv.base);
        let runs = g.ci_runs(Some("feat/a+b"), 20).unwrap();
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0].id, 42);
        assert_eq!(runs[0].state, ChecksState::Failure);
        assert_eq!(runs[0].attempt, 2);
        assert_eq!(runs[0].number, 17);
        assert_eq!(runs[0].title, "Fix login");
        assert_eq!(runs[1].state, ChecksState::Pending);
        assert_eq!(runs[1].attempt, 1);

        let jobs = g.ci_jobs(42).unwrap();
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].failed_step().unwrap().name, "Run cargo test");
        assert_eq!(jobs[0].steps[0].state, ChecksState::Success);

        let log = g.ci_job_log(7).unwrap();
        assert_eq!(log, "2026-12-01T10:00:03.0000000Z ##[error]boom\n");
        let seen = seen(&srv);
        let blob = seen.iter().find(|s| s.url.starts_with("/blob/")).unwrap();
        assert_eq!(blob.auth, None, "the token must not follow the redirect");
    }

    #[test]
    fn query_values_are_encoded() {
        assert_eq!(query_value("a/b c#1"), "a%2Fb%20c%231");
    }

    fn graphql_enrich_route(numbers: &[u64]) -> Route {
        let mut repo = serde_json::Map::new();
        for n in numbers {
            repo.insert(
                format!("p{n}"),
                json!({
                    "comments": { "totalCount": n * 10 },
                    "commits": { "nodes": [{ "commit": { "statusCheckRollup": { "state": if n % 2 == 0 { "FAILURE" } else { "SUCCESS" } } } }] },
                }),
            );
        }
        route(
            "POST",
            "/graphql",
            200,
            json!({ "data": { "repository": repo } }),
        )
    }

    #[test]
    fn list_open_maps_rows_and_enriches() {
        let srv = mock::start(vec![
            route(
                "GET",
                "/repos/octo/app/pulls?state=open",
                200,
                json!([pull(1, "open", None, false), pull(2, "open", None, true)]),
            ),
            graphql_enrich_route(&[1, 2]),
        ]);
        let prs = gh(&srv.base).list(PrFilter::Open, 30).unwrap();
        assert_eq!(prs.len(), 2);
        let (a, b) = (&prs[0], &prs[1]);
        assert_eq!(a.number, 1);
        assert_eq!(a.state, PrState::Open);
        assert!(!a.draft && b.draft);
        assert_eq!(a.head_ref, "feature-1");
        assert_eq!(a.base_ref, "main");
        assert_eq!(a.head_repo_clone_url, None);
        assert_eq!(
            b.head_repo_clone_url.as_deref(),
            Some("https://github.com/alice/app.git")
        );
        assert_eq!(a.labels, vec!["bug".to_string()]);
        assert_eq!(a.comments_count, Some(10));
        assert_eq!(a.checks, Some(ChecksState::Success));
        assert_eq!(b.checks, Some(ChecksState::Failure));
        let s = seen(&srv);
        assert!(s[0].url.contains("per_page=30"), "{}", s[0].url);
        assert!(s[0].url.contains("sort=updated"));
        assert!(s[1].body.contains("pullRequest(number: 2)"));
    }

    #[test]
    fn list_survives_failing_enrichment_and_maps_merged() {
        let srv = mock::start(vec![
            route(
                "GET",
                "/repos/octo/app/pulls?state=closed",
                200,
                json!([
                    pull(5, "closed", Some("2026-01-03T00:00:00Z"), false),
                    pull(6, "closed", None, false)
                ]),
            ),
            route("POST", "/graphql", 502, json!({ "message": "bad gateway" })),
        ]);
        let prs = gh(&srv.base).list_query(PrQuery::Closed, 10).unwrap();
        assert_eq!(prs[0].state, PrState::Merged);
        assert_eq!(prs[1].state, PrState::Closed);
        assert_eq!(prs[0].comments_count, None);
        assert_eq!(prs[0].checks, None);
    }

    #[test]
    fn list_mine_and_review_requested_use_search() {
        let srv = mock::start(vec![
            route(
                "GET",
                "/search/issues",
                200,
                json!({ "total_count": 2, "items": [{ "number": 3 }, { "number": 9 }] }),
            ),
            route(
                "GET",
                "/repos/octo/app/pulls?state=open",
                200,
                json!([pull(1, "open", None, false), pull(3, "open", None, false)]),
            ),
            route(
                "GET",
                "/repos/octo/app/pulls/9",
                200,
                pull(9, "open", None, false),
            ),
            graphql_enrich_route(&[3, 9]),
        ]);
        let g = gh(&srv.base);
        let prs = g.list_query(PrQuery::Mine, 30).unwrap();
        let nums: Vec<u64> = prs.iter().map(|p| p.number).collect();
        assert_eq!(nums, [3, 9]);
        let s = seen(&srv);
        assert!(
            s[0].url
                .contains("q=repo%3Aocto/app+is%3Apr+is%3Aopen+author%3A%40me"),
            "{}",
            s[0].url
        );
        g.list_query(PrQuery::ReviewRequested, 30).unwrap();
        let s = seen(&srv);
        assert!(
            s.iter().any(|r| r.url.contains("review-requested%3A%40me")),
            "{s:?}"
        );
    }

    #[test]
    fn list_mine_with_no_results_skips_the_pull_list() {
        let srv = mock::start(vec![route(
            "GET",
            "/search/issues",
            200,
            json!({ "items": [] }),
        )]);
        assert!(
            gh(&srv.base)
                .list_query(PrQuery::Mine, 30)
                .unwrap()
                .is_empty()
        );
        assert_eq!(seen(&srv).len(), 1);
    }

    #[test]
    fn detail_combines_checks_reviews_and_settings() {
        let mut p = pull(7, "open", None, false);
        p["body"] = json!("Fixes things");
        p["mergeable"] = json!(true);
        p["additions"] = json!(12);
        p["deletions"] = json!(3);
        p["changed_files"] = json!(2);
        p["comments"] = json!(4);
        p["requested_reviewers"] = json!([user("carol"), user("bob")]);
        let sha = format!("{:040}", 7);
        let srv = mock::start(vec![
            route(
                "GET",
                "/repos/octo/app/pulls/7/reviews",
                200,
                json!([
                    { "user": user("bob"), "state": "CHANGES_REQUESTED" },
                    { "user": user("dave"), "state": "APPROVED" },
                    { "user": user("dave"), "state": "COMMENTED" },
                    { "user": user("erin"), "state": "COMMENTED" },
                    { "user": user("me"), "state": "PENDING" },
                ]),
            ),
            route("GET", "/repos/octo/app/pulls/7", 200, p),
            route(
                "GET",
                &format!("/repos/octo/app/commits/{sha}/check-runs"),
                200,
                json!({ "check_runs": [
                    { "name": "build", "status": "completed", "conclusion": "success", "html_url": "https://ci/1" },
                    { "name": "lint", "status": "in_progress", "conclusion": null, "output": { "title": "Running" } },
                    { "name": "docs", "status": "completed", "conclusion": "skipped" },
                ]}),
            ),
            route(
                "GET",
                &format!("/repos/octo/app/commits/{sha}/status"),
                200,
                json!({ "state": "failure", "statuses": [
                    { "context": "ci/legacy", "state": "error", "target_url": "", "description": "boom" }
                ]}),
            ),
            route(
                "GET",
                "/repos/octo/app",
                200,
                json!({ "allow_merge_commit": false, "allow_squash_merge": true, "allow_rebase_merge": true }),
            ),
        ]);
        let d = gh(&srv.base).detail(7).unwrap();
        assert_eq!(d.body, "Fixes things");
        assert_eq!(d.mergeable, Some(true));
        assert_eq!(
            (d.additions, d.deletions, d.changed_files),
            (Some(12), Some(3), Some(2))
        );
        assert_eq!(d.pr.comments_count, Some(4));
        assert_eq!(
            d.merge_methods,
            vec![MergeMethod::Squash, MergeMethod::Rebase]
        );
        let states: Vec<_> = d
            .checks
            .iter()
            .map(|c| (c.name.as_str(), c.state))
            .collect();
        assert_eq!(
            states,
            [
                ("build", ChecksState::Success),
                ("lint", ChecksState::Pending),
                ("docs", ChecksState::Neutral),
                ("ci/legacy", ChecksState::Failure),
            ]
        );
        assert_eq!(d.checks[0].url.as_deref(), Some("https://ci/1"));
        assert_eq!(d.checks[1].description.as_deref(), Some("Running"));
        assert_eq!(d.checks[3].url, None);
        assert_eq!(d.pr.checks, Some(ChecksState::Failure));
        let verdicts: Vec<_> = d
            .reviewers
            .iter()
            .map(|r| (r.user.login.as_str(), r.verdict))
            .collect();
        assert_eq!(
            verdicts,
            [
                ("bob", ReviewVerdict::Pending),
                ("dave", ReviewVerdict::Approved),
                ("erin", ReviewVerdict::Commented),
                ("carol", ReviewVerdict::Pending),
            ]
        );
    }

    #[test]
    fn comments_follow_pages() {
        let c = |id: u64| {
            json!({ "id": id, "user": user("zed"), "body": format!("c{id}"),
                    "created_at": "2026-01-05T00:00:00Z", "html_url": format!("https://x/{id}") })
        };
        let srv = mock::start(vec![
            route(
                "GET",
                "/repos/octo/app/issues/4/comments?page=2",
                200,
                json!([c(3)]),
            ),
            (
                "GET",
                "/repos/octo/app/issues/4/comments".into(),
                200,
                json!([c(1), c(2)]).to_string(),
                vec![(
                    "Link".into(),
                    "<{base}/repos/octo/app/issues/4/comments?page=2>; rel=\"next\"".into(),
                )],
            ),
        ]);
        let list = gh(&srv.base).comments(4).unwrap();
        let ids: Vec<_> = list.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, ["1", "2", "3"]);
        assert_eq!(list[2].body, "c3");
        assert_eq!(list[0].author.login, "zed");
    }

    #[test]
    fn add_comment_posts_body() {
        let srv = mock::start(vec![route(
            "POST",
            "/repos/octo/app/issues/4/comments",
            201,
            json!({ "id": 99, "user": user("me"), "body": "hi", "created_at": "2026-01-05T00:00:00Z" }),
        )]);
        let c = gh(&srv.base).add_comment(4, "hi").unwrap();
        assert_eq!(c.id, "99");
        let body: Value = serde_json::from_str(&seen(&srv)[0].body).unwrap();
        assert_eq!(body, json!({ "body": "hi" }));
    }

    fn comment_node(id: &str) -> Value {
        json!({ "id": id, "body": format!("body {id}"), "createdAt": "2026-01-05T00:00:00Z",
                "url": format!("https://x/{id}"), "author": { "login": "rev", "avatarUrl": null, "name": "Rev" } })
    }

    #[test]
    fn review_threads_come_from_graphql() {
        let srv = mock::start(vec![route(
            "POST",
            "/graphql",
            200,
            json!({ "data": { "repository": { "pullRequest": { "reviewThreads": {
                "pageInfo": { "hasNextPage": false, "endCursor": "c1" },
                "nodes": [
                    { "id": "T1", "isResolved": false, "isOutdated": false, "path": "src/a.rs",
                      "line": 12, "diffSide": "RIGHT", "comments": { "nodes": [comment_node("C1"), comment_node("C2")] } },
                    { "id": "T2", "isResolved": true, "isOutdated": true, "path": "src/b.rs",
                      "line": null, "diffSide": "LEFT", "comments": { "nodes": [comment_node("C3")] } },
                ]
            }}}}}),
        )]);
        let threads = gh(&srv.base).review_threads(8).unwrap();
        assert_eq!(threads.len(), 2);
        assert_eq!(threads[0].id, "T1");
        assert_eq!(threads[0].side, Side::Right);
        assert_eq!(threads[0].line, Some(12));
        assert_eq!(threads[0].comments.len(), 2);
        assert_eq!(
            threads[0].comments[0].author.display_name.as_deref(),
            Some("Rev")
        );
        assert!(threads[1].resolved && threads[1].outdated);
        assert_eq!(threads[1].side, Side::Left);
        assert_eq!(threads[1].line, None);
        let req: Value = serde_json::from_str(&seen(&srv)[0].body).unwrap();
        assert_eq!(req["variables"]["number"], 8);
        assert_eq!(req["variables"]["owner"], "octo");
        assert_eq!(req["variables"]["after"], Value::Null);
        assert!(req["query"].as_str().unwrap().contains("reviewThreads"));
    }

    #[test]
    fn graphql_errors_are_reported() {
        let srv = mock::start(vec![route(
            "POST",
            "/graphql",
            200,
            json!({ "data": null, "errors": [{ "type": "NOT_FOUND", "message": "Could not resolve" }] }),
        )]);
        assert!(matches!(
            gh(&srv.base).review_threads(1),
            Err(Error::NotFound(m)) if m.contains("Could not resolve")
        ));
    }

    #[test]
    fn enterprise_graphql_endpoint() {
        let g = gh("https://ghe.corp/api/v3");
        assert_eq!(g.graphql_url(), "https://ghe.corp/api/graphql");
        assert_eq!(
            gh("https://api.github.com").graphql_url(),
            "https://api.github.com/graphql"
        );
    }

    #[test]
    fn reply_and_resolve_use_mutations() {
        let srv = mock::start(vec![route(
            "POST",
            "/graphql",
            200,
            json!({ "data": {
                "addPullRequestReviewThreadReply": { "comment": comment_node("C9") },
                "resolveReviewThread": { "thread": { "id": "T1", "isResolved": true } },
            }}),
        )]);
        let g = gh(&srv.base);
        let c = g.reply_to_thread(3, "T1", "thanks").unwrap();
        assert_eq!(c.id, "C9");
        g.set_thread_resolved(3, "T1", true).unwrap();
        g.set_thread_resolved(3, "T1", false).unwrap();
        let s = seen(&srv);
        let bodies: Vec<Value> = s
            .iter()
            .map(|r| serde_json::from_str(&r.body).unwrap())
            .collect();
        assert!(
            bodies[0]["query"]
                .as_str()
                .unwrap()
                .contains("addPullRequestReviewThreadReply")
        );
        assert_eq!(
            bodies[0]["variables"],
            json!({ "thread": "T1", "body": "thanks" })
        );
        assert!(
            bodies[1]["query"]
                .as_str()
                .unwrap()
                .contains("resolveReviewThread(")
        );
        assert!(
            bodies[2]["query"]
                .as_str()
                .unwrap()
                .contains("unresolveReviewThread(")
        );
    }

    #[test]
    fn submit_review_sends_line_comments() {
        let srv = mock::start(vec![route(
            "POST",
            "/repos/octo/app/pulls/5/reviews",
            200,
            json!({ "id": 1, "state": "CHANGES_REQUESTED" }),
        )]);
        let g = gh(&srv.base);
        g.submit_review(
            5,
            ReviewEvent::RequestChanges,
            "Please fix",
            &[
                NewLineComment {
                    path: "a.rs".into(),
                    side: Side::Right,
                    line: 3,
                    body: "here".into(),
                },
                NewLineComment {
                    path: "b.rs".into(),
                    side: Side::Left,
                    line: 9,
                    body: "gone".into(),
                },
            ],
        )
        .unwrap();
        g.submit_review(5, ReviewEvent::Approve, "  ", &[]).unwrap();
        let s = seen(&srv);
        let first: Value = serde_json::from_str(&s[0].body).unwrap();
        assert_eq!(
            first,
            json!({
                "event": "REQUEST_CHANGES",
                "body": "Please fix",
                "comments": [
                    { "path": "a.rs", "line": 3, "side": "RIGHT", "body": "here" },
                    { "path": "b.rs", "line": 9, "side": "LEFT", "body": "gone" },
                ],
            })
        );
        let second: Value = serde_json::from_str(&s[1].body).unwrap();
        assert_eq!(second, json!({ "event": "APPROVE" }));
    }

    #[test]
    fn merge_then_deletes_same_repo_head_branch() {
        let mut p = pull(4, "open", None, false);
        p["head"]["ref"] = json!("feat/x");
        let srv = mock::start(vec![
            route(
                "PUT",
                "/repos/octo/app/pulls/4/merge",
                200,
                json!({ "merged": true }),
            ),
            route("GET", "/repos/octo/app/pulls/4", 200, p),
            route(
                "DELETE",
                "/repos/octo/app/git/refs/heads/feat/x",
                204,
                json!({}),
            ),
        ]);
        gh(&srv.base).merge(4, MergeMethod::Squash, true).unwrap();
        let s = seen(&srv);
        let methods: Vec<_> = s
            .iter()
            .map(|r| (r.method.as_str(), r.url.as_str()))
            .collect();
        assert_eq!(
            methods,
            [
                ("GET", "/repos/octo/app/pulls/4"),
                ("PUT", "/repos/octo/app/pulls/4/merge"),
                ("DELETE", "/repos/octo/app/git/refs/heads/feat/x"),
            ]
        );
        let body: Value = serde_json::from_str(&s[1].body).unwrap();
        assert_eq!(body["merge_method"], "squash");
        assert_eq!(body["sha"], format!("{:040}", 4));
    }

    #[test]
    fn merge_keeps_fork_branches_and_reports_conflicts() {
        let srv = mock::start(vec![
            route(
                "PUT",
                "/repos/octo/app/pulls/4/merge",
                200,
                json!({ "merged": true }),
            ),
            route(
                "GET",
                "/repos/octo/app/pulls/4",
                200,
                pull(4, "open", None, true),
            ),
            route(
                "PUT",
                "/repos/octo/app/pulls/5/merge",
                405,
                json!({ "message": "Pull Request is not mergeable" }),
            ),
            route(
                "GET",
                "/repos/octo/app/pulls/5",
                200,
                pull(5, "open", None, false),
            ),
        ]);
        let g = gh(&srv.base);
        g.merge(4, MergeMethod::Merge, true).unwrap();
        assert!(!seen(&srv).iter().any(|r| r.method == "DELETE"));
        match g.merge(5, MergeMethod::Rebase, true) {
            Err(Error::Http {
                status: 405,
                message,
                ..
            }) => {
                assert!(message.contains("not mergeable"))
            }
            other => panic!("{other:?}"),
        }
        assert!(!seen(&srv).iter().any(|r| r.method == "DELETE"));
    }

    #[test]
    fn merge_ignores_already_deleted_branch() {
        let srv = mock::start(vec![
            route(
                "PUT",
                "/repos/octo/app/pulls/4/merge",
                200,
                json!({ "merged": true }),
            ),
            route(
                "GET",
                "/repos/octo/app/pulls/4",
                200,
                pull(4, "open", None, false),
            ),
            route(
                "DELETE",
                "/repos/octo/app/git/refs",
                422,
                json!({ "message": "Reference does not exist" }),
            ),
        ]);
        gh(&srv.base).merge(4, MergeMethod::Merge, true).unwrap();
    }

    #[test]
    fn create_posts_and_returns_the_pr() {
        let srv = mock::start(vec![route(
            "POST",
            "/repos/octo/app/pulls",
            201,
            pull(12, "open", None, false),
        )]);
        let pr = gh(&srv.base)
            .create("Title", "Body", "feature-12", "main", true)
            .unwrap();
        assert_eq!(pr.number, 12);
        let body: Value = serde_json::from_str(&seen(&srv)[0].body).unwrap();
        assert_eq!(
            body,
            json!({ "title": "Title", "body": "Body", "head": "feature-12", "base": "main", "draft": true })
        );
    }

    #[test]
    fn fetch_spec_uses_pull_ref() {
        let g = gh("http://unused");
        let pr: PullRequest = GhPull::deserialize(pull(12, "open", None, true))
            .unwrap()
            .to_pr();
        let spec = g.fetch_spec(&pr);
        assert_eq!(spec.remote, "origin");
        assert_eq!(spec.refspec, "refs/pull/12/head:refs/fuji/pr/12");
        assert_eq!(spec.local_ref, "refs/fuji/pr/12");
    }

    #[test]
    fn check_state_mapping() {
        assert_eq!(check_run_state("queued", None), ChecksState::Pending);
        assert_eq!(
            check_run_state("completed", Some("success")),
            ChecksState::Success
        );
        assert_eq!(
            check_run_state("completed", Some("timed_out")),
            ChecksState::Failure
        );
        assert_eq!(
            check_run_state("completed", Some("cancelled")),
            ChecksState::Failure
        );
        assert_eq!(
            check_run_state("completed", Some("neutral")),
            ChecksState::Neutral
        );
        assert_eq!(status_state("pending"), ChecksState::Pending);
        assert_eq!(status_state("error"), ChecksState::Failure);
        assert_eq!(rollup_state("EXPECTED"), ChecksState::Pending);
        assert_eq!(rollup_state("ERROR"), ChecksState::Failure);
        use ChecksState::*;
        assert_eq!(summarize_checks(&[]), None);
        assert_eq!(summarize_checks(&[Neutral, Success]), Some(Success));
        assert_eq!(
            summarize_checks(&[Success, Pending, Neutral]),
            Some(Pending)
        );
        assert_eq!(
            summarize_checks(&[Pending, Failure, Success]),
            Some(Failure)
        );
        assert_eq!(summarize_checks(&[Neutral]), Some(Neutral));
    }
}
