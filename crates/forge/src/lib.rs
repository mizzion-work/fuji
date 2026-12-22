//! Provider-neutral access to pull requests (GitHub), merge requests
//! (GitLab), pull requests (Bitbucket Cloud) and pull requests (Azure
//! DevOps). The app only talks to [`Forge`] and the models below; each
//! provider lives in its own module.
//!
//! All calls are blocking (run them on a background executor). HTTP goes
//! through [`http::Client`], which takes a base URL so tests can point it at
//! a local mock server.

pub mod auth;
pub mod detect;
pub mod http;
pub mod issues;

pub mod azure;
pub mod bitbucket;
pub mod github;
pub mod gitlab;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// Errors from forge calls.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// No usable credentials for this host.
    #[error("not signed in to {host}")]
    NoCredentials { host: String },
    /// 401/403: the token is wrong, expired or lacks a scope.
    #[error("{host} refused the credentials: {message}")]
    Unauthorized { host: String, message: String },
    /// 404.
    #[error("not found: {0}")]
    NotFound(String),
    /// Rate limited; `reset` is when it lifts, if the server said.
    #[error("rate limited by {host}")]
    RateLimited {
        host: String,
        reset: Option<DateTime<Utc>>,
    },
    /// Any other non-success response.
    #[error("{status} from {url}: {message}")]
    Http {
        status: u16,
        url: String,
        message: String,
    },
    /// Network failure.
    #[error("network error: {0}")]
    Network(String),
    /// Unexpected response shape.
    #[error("could not read response: {0}")]
    Parse(String),
    /// The provider can't do this.
    #[error("{0} is not supported by this provider")]
    Unsupported(&'static str),
    /// Git failed (e.g. fetching a PR ref).
    #[error(transparent)]
    Git(#[from] git_core::Error),
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

/// Which service.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ProviderKind {
    GitHub,
    GitLab,
    Bitbucket,
    Azure,
}

/// A repository on a forge, detected from a git remote URL.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct RemoteRepo {
    pub kind: ProviderKind,
    /// Web host, e.g. `github.com`, `gitlab.example.com`, `dev.azure.com`.
    pub host: String,
    /// API base URL, e.g. `https://api.github.com`,
    /// `https://gitlab.example.com/api/v4`.
    pub api_base: String,
    /// GitHub/Bitbucket: owner or workspace. GitLab: full namespace path
    /// (`group/sub`). Azure: `organization/project`.
    pub owner: String,
    /// Repository name.
    pub name: String,
    /// The git remote this came from (e.g. `origin`).
    pub remote: String,
}

/// Open / closed / merged / draft filter and state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PrState {
    Open,
    Closed,
    Merged,
}

/// Filter for listing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PrFilter {
    #[default]
    Open,
    Closed,
    All,
}

/// What a list shows: [`PrFilter`] plus the per-user filters that need the
/// signed-in user (added for the app's filter chips; see
/// [`Forge::list_query`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum PrQuery {
    #[default]
    Open,
    /// Closed and merged.
    Closed,
    All,
    /// Open PRs authored by the signed-in user.
    Mine,
    /// Open PRs where the signed-in user's review is requested.
    ReviewRequested,
}

impl PrQuery {
    /// The state filter underneath.
    pub fn state_filter(self) -> PrFilter {
        match self {
            PrQuery::Open | PrQuery::Mine | PrQuery::ReviewRequested => PrFilter::Open,
            PrQuery::Closed => PrFilter::Closed,
            PrQuery::All => PrFilter::All,
        }
    }
}

/// Combines individual check states: any failure fails, then any pending is
/// pending, then any success passes; only neutral (skipped) checks are
/// neutral. `None` when there are no checks.
pub fn summarize_checks<'a>(
    states: impl IntoIterator<Item = &'a ChecksState>,
) -> Option<ChecksState> {
    let mut out: Option<ChecksState> = None;
    for s in states {
        out = Some(match (out, *s) {
            (_, ChecksState::Failure) | (Some(ChecksState::Failure), _) => ChecksState::Failure,
            (_, ChecksState::Pending) | (Some(ChecksState::Pending), _) => ChecksState::Pending,
            (_, ChecksState::Success) | (Some(ChecksState::Success), _) => ChecksState::Success,
            _ => ChecksState::Neutral,
        });
    }
    out
}

/// A user on the forge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct User {
    pub login: String,
    pub display_name: Option<String>,
    pub avatar_url: Option<String>,
}

/// Combined CI state for the head commit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChecksState {
    Pending,
    Success,
    Failure,
    Neutral,
}

/// One CI check / status / pipeline job.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Check {
    pub name: String,
    pub state: ChecksState,
    pub url: Option<String>,
    pub description: Option<String>,
}

/// One CI pipeline run (a GitHub Actions workflow run).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CiRun {
    pub id: u64,
    /// Workflow name, e.g. `CI`.
    pub workflow: String,
    /// What the run is about: usually the head commit's subject or the PR
    /// title.
    pub title: String,
    /// Branch the run is for (empty for tag pushes and the like).
    pub branch: String,
    pub head_sha: String,
    /// What started it: `push`, `pull_request`, `workflow_dispatch`, ...
    pub event: String,
    pub state: ChecksState,
    /// 1 for the first attempt, higher after re-runs.
    pub attempt: u32,
    /// Run number within the workflow (`#123` on the web).
    pub number: u64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub web_url: String,
}

/// One job of a [`CiRun`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CiJob {
    pub id: u64,
    pub name: String,
    pub state: ChecksState,
    pub started_at: Option<DateTime<Utc>>,
    pub completed_at: Option<DateTime<Utc>>,
    pub web_url: Option<String>,
    pub steps: Vec<CiStep>,
}

/// One step of a [`CiJob`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CiStep {
    pub number: u32,
    pub name: String,
    pub state: ChecksState,
    pub started_at: Option<DateTime<Utc>>,
    pub completed_at: Option<DateTime<Utc>>,
}

impl CiJob {
    /// The first step that failed, if any.
    pub fn failed_step(&self) -> Option<&CiStep> {
        self.steps.iter().find(|s| s.state == ChecksState::Failure)
    }
}

/// A reviewer's latest verdict.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReviewVerdict {
    Approved,
    ChangesRequested,
    Commented,
    Pending,
    Dismissed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reviewer {
    pub user: User,
    pub verdict: ReviewVerdict,
}

/// Summary row for lists.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullRequest {
    /// GitHub/Bitbucket/Azure number or id; GitLab `iid`.
    pub number: u64,
    pub title: String,
    pub state: PrState,
    pub draft: bool,
    pub author: User,
    /// Source branch name.
    pub head_ref: String,
    /// Head commit sha, when known.
    pub head_sha: Option<String>,
    /// Source repo clone URL when it's a fork (None = same repo).
    pub head_repo_clone_url: Option<String>,
    /// Target branch name.
    pub base_ref: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub web_url: String,
    pub labels: Vec<String>,
    pub comments_count: Option<u32>,
    pub checks: Option<ChecksState>,
}

/// Full detail.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullRequestDetail {
    pub pr: PullRequest,
    /// Markdown body.
    pub body: String,
    pub reviewers: Vec<Reviewer>,
    pub checks: Vec<Check>,
    /// Whether the forge says it can merge now (None = unknown/computing).
    pub mergeable: Option<bool>,
    /// Merge methods the repo allows.
    pub merge_methods: Vec<MergeMethod>,
    pub additions: Option<u32>,
    pub deletions: Option<u32>,
    pub changed_files: Option<u32>,
}

/// Conversation comment (not attached to a line).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Comment {
    pub id: String,
    pub author: User,
    pub body: String,
    pub created_at: DateTime<Utc>,
    pub web_url: Option<String>,
}

/// Side of a diff a line comment is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Side {
    /// Old file (deleted/context line, old line number).
    Left,
    /// New file (added/context line, new line number).
    Right,
}

/// A thread of review comments on a line of a file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewThread {
    pub id: String,
    pub path: String,
    pub side: Side,
    /// 1-based line number on `side`; None when outdated and unplaceable.
    pub line: Option<u32>,
    pub resolved: bool,
    pub outdated: bool,
    pub comments: Vec<Comment>,
}

/// A new line comment to add in a review.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewLineComment {
    pub path: String,
    pub side: Side,
    pub line: u32,
    pub body: String,
}

/// Review submission.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReviewEvent {
    Approve,
    RequestChanges,
    Comment,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MergeMethod {
    Merge,
    Squash,
    Rebase,
}

/// What the app needs to fetch a PR's commits locally.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FetchSpec {
    /// Remote name or URL to fetch from.
    pub remote: String,
    /// Refspec, e.g. `refs/pull/12/head:refs/fuji/pr/12`.
    pub refspec: String,
    /// Local ref the head ends up in: always `refs/fuji/pr/{n}`, outside
    /// `refs/remotes` so `git fetch --prune` keeps it.
    pub local_ref: String,
}

/// One forge. Implementations are cheap to construct and `Send + Sync`.
pub trait Forge: Send + Sync {
    fn kind(&self) -> ProviderKind;
    fn repo(&self) -> &RemoteRepo;
    /// The signed-in user (validates credentials).
    fn current_user(&self) -> Result<User>;
    fn list(&self, filter: PrFilter, limit: usize) -> Result<Vec<PullRequest>>;
    /// List with the richer [`PrQuery`]. The default implementation maps
    /// `Open`/`Closed`/`All` to [`Forge::list`], filters `Mine` by
    /// [`Forge::current_user`] and doesn't support `ReviewRequested`;
    /// providers with a search API override it.
    fn list_query(&self, query: PrQuery, limit: usize) -> Result<Vec<PullRequest>> {
        match query {
            PrQuery::Open | PrQuery::Closed | PrQuery::All => {
                self.list(query.state_filter(), limit)
            }
            PrQuery::Mine => {
                let me = self.current_user()?;
                Ok(self
                    .list(PrFilter::Open, limit.max(100))?
                    .into_iter()
                    .filter(|p| p.author.login == me.login)
                    .take(limit)
                    .collect())
            }
            PrQuery::ReviewRequested => Err(Error::Unsupported("the review-requested filter")),
        }
    }
    fn detail(&self, number: u64) -> Result<PullRequestDetail>;
    fn comments(&self, number: u64) -> Result<Vec<Comment>>;
    fn review_threads(&self, number: u64) -> Result<Vec<ReviewThread>>;
    fn add_comment(&self, number: u64, body: &str) -> Result<Comment>;
    fn reply_to_thread(&self, number: u64, thread_id: &str, body: &str) -> Result<Comment>;
    fn set_thread_resolved(&self, number: u64, thread_id: &str, resolved: bool) -> Result<()>;
    /// Submit a review with optional line comments in one go.
    fn submit_review(
        &self,
        number: u64,
        event: ReviewEvent,
        body: &str,
        comments: &[NewLineComment],
    ) -> Result<()>;
    fn merge(&self, number: u64, method: MergeMethod, delete_branch: bool) -> Result<()>;
    fn create(
        &self,
        title: &str,
        body: &str,
        head: &str,
        base: &str,
        draft: bool,
    ) -> Result<PullRequest>;
    /// How to fetch this PR's head into a local ref.
    fn fetch_spec(&self, pr: &PullRequest) -> FetchSpec;
    /// CI checks of any commit `sha` that was pushed (the worktree board
    /// shows them per branch head, PR or not). `Unsupported` by default.
    fn commit_checks(&self, sha: &str) -> Result<Vec<Check>> {
        let _ = sha;
        Err(Error::Unsupported("CI checks of a commit"))
    }
    /// Recent CI runs, newest first: of `branch`, or of every branch when
    /// `None`. `Unsupported` by default (GitHub Actions only for now).
    fn ci_runs(&self, branch: Option<&str>, limit: usize) -> Result<Vec<CiRun>> {
        let _ = (branch, limit);
        Err(Error::Unsupported("CI runs"))
    }
    /// The jobs of run `run_id` (its latest attempt), with their steps.
    fn ci_jobs(&self, run_id: u64) -> Result<Vec<CiJob>> {
        let _ = run_id;
        Err(Error::Unsupported("CI jobs"))
    }
    /// The whole log of job `job_id` as plain text.
    fn ci_job_log(&self, job_id: u64) -> Result<String> {
        let _ = job_id;
        Err(Error::Unsupported("CI logs"))
    }
}

/// Build the right [`Forge`] for a detected repo with credentials.
pub fn connect(repo: RemoteRepo, creds: auth::Credentials) -> Box<dyn Forge> {
    match repo.kind {
        ProviderKind::GitHub => Box::new(github::GitHub::new(repo, creds)),
        ProviderKind::GitLab => Box::new(gitlab::GitLab::new(repo, creds)),
        ProviderKind::Bitbucket => Box::new(bitbucket::Bitbucket::new(repo, creds)),
        ProviderKind::Azure => Box::new(azure::Azure::new(repo, creds)),
    }
}
