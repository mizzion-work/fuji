//! Azure DevOps Services provider (Git REST API, `api-version=7.1`).
//!
//! `RemoteRepo::owner` is `"{organization}/{project}"` and `api_base` is
//! `https://dev.azure.com/{organization}`; repository calls go to
//! `/{project}/_apis/git/repositories/{repo}/...`. Credentials are Basic
//! with a personal access token.
//!
//! - Current user: `GET /_apis/connectionData`. That resource exists only
//!   as a preview, so it gets `api-version=7.1-preview` (Azure accepts the
//!   `-preview` suffix for any version); every other call uses `7.1`.
//! - Lists: `GET .../pullrequests?searchCriteria.status=..` with
//!   `$top`/`$skip` paging; `searchCriteria.creatorId` /
//!   `searchCriteria.reviewerId` (the user's id) for
//!   [`Azure::list_involving`]. Azure has no "updated" time, so
//!   `updated_at` is the closing time, else the creation time.
//! - Detail: reviewer votes (10 approved, 5 approved with suggestions,
//!   0 none, -5 waiting for author, -10 rejected); checks from
//!   `.../pullrequests/{id}/statuses` plus branch-policy evaluations
//!   (`/_apis/policy/evaluations`, preview, best effort). Azure lets a
//!   branch policy restrict merge types, which isn't read here: all three
//!   methods are offered. Line counts aren't reported.
//! - Threads: a thread with `threadContext.filePath` is a review thread
//!   (line from `rightFileStart` for the new side, else `leftFileStart`);
//!   other threads hold conversation comments. Status `active`/`pending`
//!   is unresolved; `fixed`, `wontFix`, `closed`, `byDesign` are resolved.
//!   Comment ids are `"{thread}/{comment}"`.
//! - Reviews: line comments and the body become new threads, then the vote
//!   is set with `PUT .../reviewers/{userId}` (approve 10, request changes
//!   -10 "rejected"; a plain comment leaves the vote alone).
//! - Merge: `PATCH .../pullrequests/{id}` with `status: completed`,
//!   `lastMergeSourceCommit` and `completionOptions` (`mergeStrategy`
//!   `noFastForward` / `squash` / `rebase`, `deleteSourceBranch`).
//! - Fetch: Azure only publishes `refs/pull/{id}/merge`, a trial merge of
//!   the PR into its target, not the PR head. So the source branch is
//!   fetched instead (from the fork when the PR comes from one).

use crate::auth::Credentials;
use crate::gitlab::util::{combine, enc};
use crate::http::{Client, Method};
use crate::*;
use serde::Deserialize;
use serde_json::json;

pub use crate::gitlab::Involvement;

const V: &str = "api-version=7.1";

pub struct Azure {
    repo: RemoteRepo,
    client: Client,
    project: String,
}

impl Azure {
    pub fn new(repo: RemoteRepo, creds: Credentials) -> Self {
        let client = Client::new(&repo.api_base, &repo.host, creds);
        let project = match repo.owner.split_once('/') {
            Some((_, p)) => p.to_string(),
            None => repo.owner.clone(),
        };
        Azure {
            repo,
            client,
            project,
        }
    }

    fn git(&self) -> String {
        format!(
            "/{}/_apis/git/repositories/{}",
            enc(&self.project),
            enc(&self.repo.name)
        )
    }

    fn pr_path(&self, id: u64) -> String {
        format!("{}/pullrequests/{id}", self.git())
    }

    /// Web page of a PR when the API didn't give the repo's web URL.
    fn web_pr(&self, id: u64) -> String {
        format!(
            "{}/{}/_git/{}/pullrequest/{id}",
            self.client.base,
            enc(&self.project),
            enc(&self.repo.name)
        )
    }

    /// The signed-in identity: (id, user).
    fn me(&self) -> Result<(String, User)> {
        let d: AzConnectionData = self
            .client
            .get("/_apis/connectionData?api-version=7.1-preview")?;
        let u = d.authenticated_user;
        let account = u
            .properties
            .as_ref()
            .and_then(|p| p.get("Account"))
            .and_then(|a| a.get("$value"))
            .and_then(|v| v.as_str())
            .map(str::to_string);
        let display = u.custom_display_name.or(u.provider_display_name);
        Ok((
            u.id.clone(),
            User {
                login: account.or_else(|| display.clone()).unwrap_or(u.id),
                display_name: display,
                avatar_url: None,
            },
        ))
    }

    fn list_status(&self, status: &str, extra: &str, limit: usize) -> Result<Vec<AzPr>> {
        let page = limit.min(100);
        let mut out = Vec::new();
        let mut skip = 0;
        loop {
            let path = format!(
                "{}/pullrequests?searchCriteria.status={status}{extra}&$top={page}&$skip={skip}&{V}",
                self.git()
            );
            let list: AzList<AzPr> = self.client.get(&path)?;
            let n = list.value.len();
            out.extend(list.value);
            skip += n;
            if n < page || out.len() >= limit {
                break;
            }
        }
        out.truncate(limit);
        Ok(out)
    }

    /// List pull requests, optionally only those the user created or
    /// reviews. Active PRs come newest first; closed ones by closing time.
    pub fn list_involving(
        &self,
        filter: PrFilter,
        involvement: Involvement,
        limit: usize,
    ) -> Result<Vec<PullRequest>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let extra = match involvement {
            Involvement::Any => String::new(),
            Involvement::Authored => format!("&searchCriteria.creatorId={}", enc(&self.me()?.0)),
            Involvement::ReviewRequested => {
                format!("&searchCriteria.reviewerId={}", enc(&self.me()?.0))
            }
        };
        let statuses: &[&str] = match filter {
            PrFilter::Open => &["active"],
            PrFilter::Closed => &["completed", "abandoned"],
            PrFilter::All => &["all"],
        };
        let mut prs = Vec::new();
        for s in statuses {
            prs.extend(self.list_status(s, &extra, limit)?);
        }
        let mut out: Vec<PullRequest> = prs
            .into_iter()
            .map(|p| {
                let web = self.web_pr(p.pull_request_id);
                p.into_pr(web, None)
            })
            .collect();
        if statuses.len() > 1 {
            out.sort_by_key(|p| std::cmp::Reverse(p.updated_at));
        }
        out.truncate(limit);
        Ok(out)
    }

    fn comment(&self, number: u64, thread: u64, c: AzComment) -> Comment {
        Comment {
            id: format!("{thread}/{}", c.id),
            author: c.author.into(),
            body: c.content.unwrap_or_default(),
            created_at: c.published_date,
            web_url: Some(format!("{}?discussionId={thread}", self.web_pr(number))),
        }
    }

    fn threads(&self, number: u64) -> Result<Vec<AzThread>> {
        let list: AzList<AzThread> = self
            .client
            .get(&format!("{}/threads?{V}", self.pr_path(number)))?;
        Ok(list.value.into_iter().filter(|t| !t.is_deleted).collect())
    }

    fn new_thread(
        &self,
        number: u64,
        body: &str,
        context: Option<serde_json::Value>,
    ) -> Result<AzThread> {
        let mut thread = json!({
            "comments": [{ "parentCommentId": 0, "content": body, "commentType": "text" }],
            "status": "active",
        });
        if let Some(c) = context {
            thread["threadContext"] = c;
        }
        self.client
            .post(&format!("{}/threads?{V}", self.pr_path(number)), &thread)
    }

    fn checks(&self, pr: &AzPr) -> Vec<Check> {
        let mut checks: Vec<(u64, Check)> = Vec::new();
        let statuses: Vec<AzStatus> = self
            .client
            .get::<AzList<AzStatus>>(&format!(
                "{}/statuses?{V}",
                self.pr_path(pr.pull_request_id)
            ))
            .map(|l| l.value)
            .unwrap_or_default();
        for s in statuses {
            let ctx = s.context.unwrap_or_default();
            let name = match (ctx.genre.filter(|g| !g.is_empty()), ctx.name) {
                (Some(g), Some(n)) => format!("{g}/{n}"),
                (g, n) => n.or(g).unwrap_or_else(|| "status".into()),
            };
            let id = s.id.unwrap_or(0);
            let check = Check {
                name,
                state: match s.state.as_str() {
                    "succeeded" => ChecksState::Success,
                    "failed" | "error" => ChecksState::Failure,
                    "pending" => ChecksState::Pending,
                    _ => ChecksState::Neutral,
                },
                url: s.target_url,
                description: s.description,
            };
            // Statuses are posted per iteration; keep the newest per name.
            match checks.iter_mut().find(|(_, c)| c.name == check.name) {
                Some(slot) if slot.0 <= id => *slot = (id, check),
                Some(_) => {}
                None => checks.push((id, check)),
            }
        }
        let mut out: Vec<Check> = checks.into_iter().map(|(_, c)| c).collect();
        if let Some(project_id) = pr
            .repository
            .as_ref()
            .and_then(|r| r.project.as_ref())
            .and_then(|p| p.id.as_ref())
        {
            let artifact = format!(
                "vstfs:///CodeReview/CodeReviewId/{project_id}/{}",
                pr.pull_request_id
            );
            let path = format!(
                "/{}/_apis/policy/evaluations?artifactId={}&api-version=7.1-preview",
                enc(&self.project),
                enc(&artifact)
            );
            if let Ok(list) = self.client.get::<AzList<AzEvaluation>>(&path) {
                for e in list.value {
                    let cfg = e.configuration.unwrap_or_default();
                    let name = cfg
                        .settings
                        .as_ref()
                        .and_then(|s| s.get("displayName"))
                        .and_then(|v| v.as_str())
                        .map(str::to_string)
                        .or(cfg.r#type.and_then(|t| t.display_name))
                        .unwrap_or_else(|| "policy".into());
                    out.push(Check {
                        name,
                        state: match e.status.as_str() {
                            "approved" => ChecksState::Success,
                            "rejected" | "broken" => ChecksState::Failure,
                            "queued" | "running" => ChecksState::Pending,
                            _ => ChecksState::Neutral,
                        },
                        url: None,
                        description: Some(e.status),
                    });
                }
            }
        }
        out
    }
}

fn verdict(r: &AzIdentity) -> ReviewVerdict {
    match r.vote {
        v if v > 0 => ReviewVerdict::Approved,
        v if v < 0 => ReviewVerdict::ChangesRequested,
        _ if r.has_declined => ReviewVerdict::Dismissed,
        _ => ReviewVerdict::Pending,
    }
}

fn thread_resolved(status: Option<&str>) -> bool {
    matches!(status, Some("fixed" | "wontFix" | "closed" | "byDesign"))
}

fn branch_ref(name: &str) -> String {
    if name.starts_with("refs/") {
        name.to_string()
    } else {
        format!("refs/heads/{name}")
    }
}

impl Forge for Azure {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Azure
    }
    fn repo(&self) -> &RemoteRepo {
        &self.repo
    }
    fn current_user(&self) -> Result<User> {
        Ok(self.me()?.1)
    }
    fn list(&self, filter: PrFilter, limit: usize) -> Result<Vec<PullRequest>> {
        self.list_involving(filter, Involvement::Any, limit)
    }
    fn list_query(&self, query: PrQuery, limit: usize) -> Result<Vec<PullRequest>> {
        let involvement = match query {
            PrQuery::Mine => Involvement::Authored,
            PrQuery::ReviewRequested => Involvement::ReviewRequested,
            PrQuery::Open | PrQuery::Closed | PrQuery::All => Involvement::Any,
        };
        self.list_involving(query.state_filter(), involvement, limit)
    }
    fn detail(&self, number: u64) -> Result<PullRequestDetail> {
        let pr: AzPr = self.client.get(&format!("{}?{V}", self.pr_path(number)))?;
        let checks = self.checks(&pr);
        let reviewers = pr
            .reviewers
            .iter()
            .map(|r| Reviewer {
                user: r.clone().into(),
                verdict: verdict(r),
            })
            .collect();
        let mergeable = match pr.merge_status.as_deref() {
            Some("succeeded") => Some(true),
            Some("conflicts" | "rejectedByPolicy" | "failure") => Some(false),
            _ => None,
        };
        let body = pr.description.clone().unwrap_or_default();
        let web = self.web_pr(number);
        let combined = combine(checks.iter().map(|c| c.state));
        Ok(PullRequestDetail {
            pr: pr.into_pr(web, combined),
            body,
            reviewers,
            checks,
            mergeable,
            merge_methods: vec![MergeMethod::Merge, MergeMethod::Squash, MergeMethod::Rebase],
            additions: None,
            deletions: None,
            changed_files: None,
        })
    }
    fn comments(&self, number: u64) -> Result<Vec<Comment>> {
        let mut out = Vec::new();
        for t in self.threads(number)? {
            if t.file_path().is_some() {
                continue;
            }
            for c in t.comments {
                if c.is_deleted || c.comment_type.as_deref() == Some("system") {
                    continue;
                }
                out.push(self.comment(number, t.id, c));
            }
        }
        Ok(out)
    }
    fn review_threads(&self, number: u64) -> Result<Vec<ReviewThread>> {
        let mut out = Vec::new();
        for t in self.threads(number)? {
            let Some(path) = t.file_path() else { continue };
            let ctx = t.thread_context.as_ref();
            let (side, line) = match (
                ctx.and_then(|c| c.right_file_start.as_ref()),
                ctx.and_then(|c| c.left_file_start.as_ref()),
            ) {
                (Some(r), _) => (Side::Right, Some(r.line)),
                (None, Some(l)) => (Side::Left, Some(l.line)),
                (None, None) => (Side::Right, None),
            };
            out.push(ReviewThread {
                id: t.id.to_string(),
                path,
                side,
                line,
                resolved: thread_resolved(t.status.as_deref()),
                // Azure tracks thread positions across iterations and
                // exposes no "outdated" flag.
                outdated: false,
                comments: t
                    .comments
                    .into_iter()
                    .filter(|c| !c.is_deleted && c.comment_type.as_deref() != Some("system"))
                    .map(|c| self.comment(number, t.id, c))
                    .collect(),
            });
        }
        Ok(out)
    }
    fn add_comment(&self, number: u64, body: &str) -> Result<Comment> {
        let t = self.new_thread(number, body, None)?;
        let c = t
            .comments
            .into_iter()
            .next()
            .ok_or_else(|| Error::Parse("new thread has no comment".into()))?;
        Ok(self.comment(number, t.id, c))
    }
    fn reply_to_thread(&self, number: u64, thread_id: &str, body: &str) -> Result<Comment> {
        let tid: u64 = thread_id
            .parse()
            .map_err(|_| Error::Parse(format!("bad Azure thread id {thread_id:?}")))?;
        // Replies hang off the thread's first comment, which Azure numbers 1.
        let c: AzComment = self.client.post(
            &format!("{}/threads/{tid}/comments?{V}", self.pr_path(number)),
            &json!({ "parentCommentId": 1, "content": body, "commentType": "text" }),
        )?;
        Ok(self.comment(number, tid, c))
    }
    fn set_thread_resolved(&self, number: u64, thread_id: &str, resolved: bool) -> Result<()> {
        let tid: u64 = thread_id
            .parse()
            .map_err(|_| Error::Parse(format!("bad Azure thread id {thread_id:?}")))?;
        self.client.send_json(
            Method::Patch,
            &format!("{}/threads/{tid}?{V}", self.pr_path(number)),
            &json!({ "status": if resolved { "fixed" } else { "active" } }),
        )?;
        Ok(())
    }
    fn submit_review(
        &self,
        number: u64,
        event: ReviewEvent,
        body: &str,
        comments: &[NewLineComment],
    ) -> Result<()> {
        for c in comments {
            let pos = json!({ "line": c.line, "offset": 1 });
            let (start, end) = match c.side {
                Side::Right => ("rightFileStart", "rightFileEnd"),
                Side::Left => ("leftFileStart", "leftFileEnd"),
            };
            let mut ctx = json!({ "filePath": format!("/{}", c.path.trim_start_matches('/')) });
            ctx[start] = pos.clone();
            ctx[end] = pos;
            self.new_thread(number, &c.body, Some(ctx))?;
        }
        if !body.trim().is_empty() {
            self.new_thread(number, body, None)?;
        }
        let vote = match event {
            ReviewEvent::Approve => 10,
            // -10 "Rejected"; -5 "Waiting for author" would be the softer
            // reading of "request changes".
            ReviewEvent::RequestChanges => -10,
            ReviewEvent::Comment => return Ok(()),
        };
        let (me, _) = self.me()?;
        self.client.send_json(
            Method::Put,
            &format!("{}/reviewers/{}?{V}", self.pr_path(number), enc(&me)),
            &json!({ "vote": vote }),
        )?;
        Ok(())
    }
    fn merge(&self, number: u64, method: MergeMethod, delete_branch: bool) -> Result<()> {
        let path = format!("{}?{V}", self.pr_path(number));
        let pr: AzPr = self.client.get(&path)?;
        let commit = pr
            .last_merge_source_commit
            .ok_or_else(|| Error::Parse("pull request has no source commit yet".into()))?;
        let strategy = match method {
            MergeMethod::Merge => "noFastForward",
            MergeMethod::Squash => "squash",
            MergeMethod::Rebase => "rebase",
        };
        self.client.send_json(
            Method::Patch,
            &path,
            &json!({
                "status": "completed",
                "lastMergeSourceCommit": { "commitId": commit.commit_id },
                "completionOptions": {
                    "mergeStrategy": strategy,
                    "deleteSourceBranch": delete_branch,
                },
            }),
        )?;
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
        let pr: AzPr = self.client.post(
            &format!("{}/pullrequests?{V}", self.git()),
            &json!({
                "sourceRefName": branch_ref(head),
                "targetRefName": branch_ref(base),
                "title": title,
                "description": body,
                "isDraft": draft,
            }),
        )?;
        let web = self.web_pr(pr.pull_request_id);
        Ok(pr.into_pr(web, None))
    }
    fn fetch_spec(&self, pr: &PullRequest) -> FetchSpec {
        let local_ref = format!("refs/fuji/pr/{}", pr.number);
        FetchSpec {
            remote: pr
                .head_repo_clone_url
                .clone()
                .unwrap_or_else(|| self.repo.remote.clone()),
            refspec: format!("+{}:{local_ref}", branch_ref(&pr.head_ref)),
            local_ref,
        }
    }
}

// ---- wire types ----

#[derive(Debug, Deserialize)]
struct AzList<T> {
    #[serde(default = "Vec::new")]
    value: Vec<T>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AzIdentity {
    id: Option<String>,
    display_name: Option<String>,
    unique_name: Option<String>,
    image_url: Option<String>,
    #[serde(default)]
    vote: i32,
    #[serde(default)]
    has_declined: bool,
}

impl From<AzIdentity> for User {
    fn from(i: AzIdentity) -> User {
        User {
            login: i
                .unique_name
                .or_else(|| i.display_name.clone())
                .or(i.id)
                .unwrap_or_else(|| "unknown".into()),
            display_name: i.display_name,
            avatar_url: i.image_url,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AzConnectionData {
    authenticated_user: AzAuthUser,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AzAuthUser {
    id: String,
    provider_display_name: Option<String>,
    custom_display_name: Option<String>,
    properties: Option<serde_json::Value>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AzCommit {
    commit_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AzProjectRef {
    id: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AzRepoRef {
    web_url: Option<String>,
    project: Option<AzProjectRef>,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AzLabel {
    name: String,
    #[serde(default = "yes")]
    active: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AzForkSource {
    repository: Option<AzForkRepo>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AzForkRepo {
    remote_url: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AzPr {
    pull_request_id: u64,
    title: String,
    description: Option<String>,
    status: String,
    #[serde(default)]
    is_draft: bool,
    created_by: AzIdentity,
    source_ref_name: String,
    target_ref_name: String,
    last_merge_source_commit: Option<AzCommit>,
    creation_date: DateTime<Utc>,
    /// Kept as text: unset dates come back as `0001-01-01T00:00:00`.
    closed_date: Option<String>,
    repository: Option<AzRepoRef>,
    #[serde(default)]
    labels: Vec<AzLabel>,
    #[serde(default)]
    reviewers: Vec<AzIdentity>,
    merge_status: Option<String>,
    fork_source: Option<AzForkSource>,
}

impl AzPr {
    fn into_pr(self, fallback_web: String, checks: Option<ChecksState>) -> PullRequest {
        let closed = self
            .closed_date
            .as_deref()
            .and_then(|d| DateTime::parse_from_rfc3339(d).ok())
            .map(|d| d.with_timezone(&Utc))
            .filter(|d| *d >= self.creation_date);
        let web_url = self
            .repository
            .as_ref()
            .and_then(|r| r.web_url.as_ref())
            .map(|w| {
                format!(
                    "{}/pullrequest/{}",
                    w.trim_end_matches('/'),
                    self.pull_request_id
                )
            })
            .unwrap_or(fallback_web);
        PullRequest {
            number: self.pull_request_id,
            title: self.title,
            state: match self.status.as_str() {
                "completed" => PrState::Merged,
                "abandoned" => PrState::Closed,
                _ => PrState::Open,
            },
            draft: self.is_draft,
            author: self.created_by.into(),
            head_ref: self
                .source_ref_name
                .strip_prefix("refs/heads/")
                .unwrap_or(&self.source_ref_name)
                .to_string(),
            head_sha: self.last_merge_source_commit.map(|c| c.commit_id),
            head_repo_clone_url: self
                .fork_source
                .and_then(|f| f.repository)
                .and_then(|r| r.remote_url),
            base_ref: self
                .target_ref_name
                .strip_prefix("refs/heads/")
                .unwrap_or(&self.target_ref_name)
                .to_string(),
            created_at: self.creation_date,
            updated_at: closed.unwrap_or(self.creation_date),
            web_url,
            labels: self
                .labels
                .into_iter()
                .filter(|l| l.active)
                .map(|l| l.name)
                .collect(),
            comments_count: None,
            checks,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AzLine {
    line: u32,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AzThreadContext {
    file_path: Option<String>,
    right_file_start: Option<AzLine>,
    left_file_start: Option<AzLine>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AzComment {
    id: u64,
    author: AzIdentity,
    content: Option<String>,
    published_date: DateTime<Utc>,
    comment_type: Option<String>,
    #[serde(default)]
    is_deleted: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AzThread {
    id: u64,
    status: Option<String>,
    thread_context: Option<AzThreadContext>,
    #[serde(default)]
    comments: Vec<AzComment>,
    #[serde(default)]
    is_deleted: bool,
}

impl AzThread {
    /// Repo-relative path of a line thread (Azure paths start with `/`).
    fn file_path(&self) -> Option<String> {
        self.thread_context
            .as_ref()
            .and_then(|c| c.file_path.as_deref())
            .filter(|p| !p.is_empty())
            .map(|p| p.trim_start_matches('/').to_string())
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AzStatusContext {
    name: Option<String>,
    genre: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AzStatus {
    id: Option<u64>,
    state: String,
    description: Option<String>,
    context: Option<AzStatusContext>,
    target_url: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AzPolicyType {
    display_name: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AzPolicyConfig {
    r#type: Option<AzPolicyType>,
    settings: Option<serde_json::Value>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AzEvaluation {
    status: String,
    configuration: Option<AzPolicyConfig>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::mock::{self, Seen};
    use serde_json::Value;

    const G: &str = "/My%20Project/_apis/git/repositories/app";

    type Route = (&'static str, String, u16, String, Vec<(String, String)>);

    fn route(method: &'static str, path: &str, body: Value) -> Route {
        (method, path.to_string(), 200, body.to_string(), vec![])
    }

    fn az(srv: &mock::Server) -> Azure {
        let repo = RemoteRepo {
            kind: ProviderKind::Azure,
            host: "dev.azure.com".into(),
            api_base: srv.base.clone(),
            owner: "contoso/My Project".into(),
            name: "app".into(),
            remote: "origin".into(),
        };
        Azure::new(repo, auth::from_token(ProviderKind::Azure, None, "pat"))
    }

    fn seen(srv: &mock::Server) -> Vec<Seen> {
        srv.seen.lock().unwrap().clone()
    }

    fn body(s: &Seen) -> Value {
        serde_json::from_str(&s.body).unwrap()
    }

    fn ident(name: &str, vote: i32) -> Value {
        json!({"id": format!("{name}-id"), "displayName": name.to_uppercase(),
               "uniqueName": format!("{name}@contoso.com"),
               "imageUrl": format!("https://av/{name}"), "vote": vote})
    }

    fn connection() -> Value {
        json!({"authenticatedUser": {"id": "me-id", "descriptor": "x",
               "providerDisplayName": "Me Myself",
               "properties": {"Account": {"$type": "System.String", "$value": "me@contoso.com"}}},
               "instanceId": "i"})
    }

    fn pr(id: u64, status: &str, closed: Option<&str>) -> Value {
        json!({
            "pullRequestId": id, "codeReviewId": id, "status": status,
            "createdBy": ident("ann", 0),
            "creationDate": "2026-01-01T10:00:00.1234567Z",
            "closedDate": closed,
            "title": format!("PR {id}"), "description": "Body",
            "sourceRefName": "refs/heads/feat", "targetRefName": "refs/heads/main",
            "mergeStatus": "succeeded", "isDraft": false,
            "lastMergeSourceCommit": {"commitId": "abc123", "url": "u"},
            "reviewers": [],
            "labels": [{"id": "1", "name": "bug", "active": true},
                       {"id": "2", "name": "old", "active": false}],
            "repository": {"id": "r", "name": "app",
                           "webUrl": "https://dev.azure.com/contoso/My%20Project/_git/app",
                           "project": {"id": "proj-guid", "name": "My Project"}},
            "url": "https://dev.azure.com/contoso/_apis/git/repositories/r/pullRequests/1"
        })
    }

    fn thread(id: u64, status: &str, ctx: Value, comments: Value) -> Value {
        json!({"id": id, "status": status, "threadContext": ctx, "comments": comments,
               "isDeleted": false, "publishedDate": "2026-01-02T00:00:00Z"})
    }

    fn comment(id: u64, kind: &str) -> Value {
        json!({"id": id, "parentCommentId": if id == 1 { 0 } else { 1 },
               "author": ident("bob", 0), "content": format!("c{id}"),
               "publishedDate": "2026-01-02T00:00:00Z", "commentType": kind})
    }

    #[test]
    fn current_user_from_connection_data_with_basic_pat() {
        let srv = mock::start(vec![route("GET", "/_apis/connectionData", connection())]);
        let u = az(&srv).current_user().unwrap();
        assert_eq!(u.login, "me@contoso.com");
        assert_eq!(u.display_name.as_deref(), Some("Me Myself"));
        let s = seen(&srv);
        assert_eq!(s[0].url, "/_apis/connectionData?api-version=7.1-preview");
        assert_eq!(
            s[0].auth.as_deref(),
            Some(format!("Basic {}", http::base64(":pat")).as_str())
        );
    }

    #[test]
    fn list_maps_fields_and_stops_at_the_limit() {
        let page1: Vec<Value> = (0..2).map(|i| pr(10 - i, "active", None)).collect();
        let srv = mock::start(vec![route(
            "GET",
            &format!("{G}/pullrequests?searchCriteria.status=active&$top=2&$skip=0"),
            json!({"value": page1, "count": 2}),
        )]);
        let a = az(&srv);
        let prs = a.list(PrFilter::Open, 2).unwrap();
        assert_eq!(prs.iter().map(|p| p.number).collect::<Vec<_>>(), [10, 9]);
        let p = &prs[0];
        assert_eq!(p.state, PrState::Open);
        assert_eq!(p.head_ref, "feat");
        assert_eq!(p.base_ref, "main");
        assert_eq!(p.head_sha.as_deref(), Some("abc123"));
        assert_eq!(p.labels, ["bug"]);
        assert_eq!(p.author.login, "ann@contoso.com");
        assert_eq!(
            p.web_url,
            "https://dev.azure.com/contoso/My%20Project/_git/app/pullrequest/10"
        );
        assert_eq!(p.updated_at, p.created_at);
        let s = seen(&srv);
        assert_eq!(
            s[0].url,
            format!("{G}/pullrequests?searchCriteria.status=active&$top=2&$skip=0&api-version=7.1")
        );
        assert_eq!(s.len(), 1, "a full page at the limit stops paging");
    }

    #[test]
    fn list_follows_skip_until_a_short_page() {
        let full: Vec<Value> = (0..100).map(|i| pr(500 - i, "active", None)).collect();
        let srv = mock::start(vec![
            route(
                "GET",
                &format!("{G}/pullrequests?searchCriteria.status=active&$top=100&$skip=0"),
                json!({"value": full}),
            ),
            route(
                "GET",
                &format!("{G}/pullrequests?searchCriteria.status=active&$top=100&$skip=100"),
                json!({"value": [pr(1, "active", None)]}),
            ),
        ]);
        let prs = az(&srv).list(PrFilter::Open, 150).unwrap();
        assert_eq!(prs.len(), 101);
        assert_eq!(seen(&srv).len(), 2);
    }

    #[test]
    fn list_closed_merges_completed_and_abandoned_and_filters_by_user() {
        let mut forked = pr(3, "abandoned", Some("2026-03-01T00:00:00Z"));
        forked["forkSource"] =
            json!({"repository": {"remoteUrl": "https://dev.azure.com/other/_git/app"}});
        let srv = mock::start(vec![
            route("GET", "/_apis/connectionData", connection()),
            route(
                "GET",
                &format!("{G}/pullrequests?searchCriteria.status=completed"),
                json!({"value": [pr(4, "completed", Some("2026-02-01T00:00:00Z"))]}),
            ),
            route(
                "GET",
                &format!("{G}/pullrequests?searchCriteria.status=abandoned"),
                json!({"value": [forked]}),
            ),
            route("GET", &format!("{G}/pullrequests"), json!({"value": []})),
        ]);
        let a = az(&srv);
        let prs = a.list(PrFilter::Closed, 5).unwrap();
        assert_eq!(prs.iter().map(|p| p.number).collect::<Vec<_>>(), [3, 4]);
        assert_eq!(prs[0].state, PrState::Closed);
        assert_eq!(prs[1].state, PrState::Merged);
        assert_eq!(
            prs[0].head_repo_clone_url.as_deref(),
            Some("https://dev.azure.com/other/_git/app")
        );
        a.list_involving(PrFilter::All, Involvement::Authored, 5)
            .unwrap();
        a.list_involving(PrFilter::Open, Involvement::ReviewRequested, 5)
            .unwrap();
        let s = seen(&srv);
        assert_eq!(s[2].url, "/_apis/connectionData?api-version=7.1-preview");
        assert_eq!(
            s[3].url,
            format!(
                "{G}/pullrequests?searchCriteria.status=all&searchCriteria.creatorId=me-id&$top=5&$skip=0&api-version=7.1"
            )
        );
        assert!(
            s[5].url
                .contains("searchCriteria.status=active&searchCriteria.reviewerId=me-id")
        );
    }

    #[test]
    fn detail_maps_votes_statuses_and_policies() {
        let mut p = pr(1, "active", None);
        p["reviewers"] = json!([
            ident("bob", 10),
            ident("cy", -5),
            ident("dee", 0),
            ident("eve", 5)
        ]);
        p["reviewers"][2]["hasDeclined"] = json!(true);
        p["mergeStatus"] = json!("conflicts");
        let srv = mock::start(vec![
            route(
                "GET",
                &format!("{G}/pullrequests/1/statuses"),
                json!({"value": [
                    {"id": 1, "state": "failed", "context": {"name": "build", "genre": "ci"},
                     "targetUrl": "https://ci/1"},
                    {"id": 2, "state": "succeeded", "context": {"name": "build", "genre": "ci"},
                     "description": "green", "targetUrl": "https://ci/2"},
                    {"id": 3, "state": "pending", "context": {"name": "scan"}}
                ]}),
            ),
            route("GET", &format!("{G}/pullrequests/1"), p),
            route(
                "GET",
                "/My%20Project/_apis/policy/evaluations",
                json!({"value": [
                    {"evaluationId": "e", "status": "rejected",
                     "configuration": {"type": {"displayName": "Minimum number of reviewers"},
                                       "settings": {"minimumApproverCount": 2}}},
                    {"evaluationId": "f", "status": "approved",
                     "configuration": {"type": {"displayName": "Build"},
                                       "settings": {"displayName": "PR build"}}}
                ]}),
            ),
        ]);
        let d = az(&srv).detail(1).unwrap();
        assert_eq!(d.body, "Body");
        assert_eq!(d.mergeable, Some(false));
        let v: Vec<(&str, ReviewVerdict)> = d
            .reviewers
            .iter()
            .map(|r| (r.user.login.as_str(), r.verdict))
            .collect();
        assert_eq!(
            v,
            [
                ("bob@contoso.com", ReviewVerdict::Approved),
                ("cy@contoso.com", ReviewVerdict::ChangesRequested),
                ("dee@contoso.com", ReviewVerdict::Dismissed),
                ("eve@contoso.com", ReviewVerdict::Approved),
            ]
        );
        let c: Vec<(&str, ChecksState)> = d
            .checks
            .iter()
            .map(|c| (c.name.as_str(), c.state))
            .collect();
        assert_eq!(
            c,
            [
                ("ci/build", ChecksState::Success),
                ("scan", ChecksState::Pending),
                ("Minimum number of reviewers", ChecksState::Failure),
                ("PR build", ChecksState::Success),
            ]
        );
        assert_eq!(d.checks[0].url.as_deref(), Some("https://ci/2"));
        assert_eq!(d.pr.checks, Some(ChecksState::Failure));
        assert_eq!(d.merge_methods.len(), 3);
        let s = seen(&srv);
        assert_eq!(s[0].url, format!("{G}/pullrequests/1?api-version=7.1"));
        assert_eq!(
            s[1].url,
            format!("{G}/pullrequests/1/statuses?api-version=7.1")
        );
        assert_eq!(
            s[2].url,
            "/My%20Project/_apis/policy/evaluations?artifactId=vstfs%3A%2F%2F%2FCodeReview%2FCodeReviewId%2Fproj-guid%2F1&api-version=7.1-preview"
        );
    }

    #[test]
    fn comments_and_threads_split_on_file_context() {
        let srv = mock::start(vec![route(
            "GET",
            &format!("{G}/pullrequests/1/threads"),
            json!({"value": [
                thread(5, "active", Value::Null, json!([comment(1, "text"), comment(2, "text")])),
                thread(6, "active", Value::Null, json!([comment(1, "system")])),
                thread(7, "fixed", json!({"filePath": "/src/a.rs",
                    "rightFileStart": {"line": 12, "offset": 1}, "rightFileEnd": {"line": 12, "offset": 9}}),
                    json!([comment(1, "text")])),
                thread(8, "active", json!({"filePath": "/b.rs",
                    "leftFileStart": {"line": 3, "offset": 1}}), json!([comment(1, "text")])),
                {"id": 9, "isDeleted": true, "comments": []}
            ]}),
        )]);
        let a = az(&srv);
        let c = a.comments(1).unwrap();
        assert_eq!(
            c.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(),
            ["5/1", "5/2"]
        );
        assert_eq!(c[0].body, "c1");
        assert_eq!(c[0].author.login, "bob@contoso.com");
        assert!(
            c[0].web_url
                .as_deref()
                .unwrap()
                .ends_with("/pullrequest/1?discussionId=5")
        );
        let t = a.review_threads(1).unwrap();
        assert_eq!(t.len(), 2);
        assert_eq!(t[0].id, "7");
        assert_eq!(t[0].path, "src/a.rs");
        assert_eq!((t[0].side, t[0].line), (Side::Right, Some(12)));
        assert!(t[0].resolved);
        assert_eq!((t[1].side, t[1].line), (Side::Left, Some(3)));
        assert!(!t[1].resolved);
        assert_eq!(
            seen(&srv)[0].url,
            format!("{G}/pullrequests/1/threads?api-version=7.1")
        );
    }

    #[test]
    fn add_reply_and_resolve() {
        let srv = mock::start(vec![
            route(
                "POST",
                &format!("{G}/pullrequests/1/threads/7/comments"),
                comment(2, "text"),
            ),
            route(
                "POST",
                &format!("{G}/pullrequests/1/threads"),
                thread(11, "active", Value::Null, json!([comment(1, "text")])),
            ),
            route(
                "PATCH",
                &format!("{G}/pullrequests/1/threads/7"),
                json!({"id": 7}),
            ),
        ]);
        let a = az(&srv);
        assert_eq!(a.add_comment(1, "hi").unwrap().id, "11/1");
        assert_eq!(a.reply_to_thread(1, "7", "ok").unwrap().id, "7/2");
        a.set_thread_resolved(1, "7", true).unwrap();
        a.set_thread_resolved(1, "7", false).unwrap();
        assert!(matches!(
            a.set_thread_resolved(1, "x", true),
            Err(Error::Parse(_))
        ));
        let s = seen(&srv);
        assert_eq!(
            s[0].url,
            format!("{G}/pullrequests/1/threads?api-version=7.1")
        );
        assert_eq!(
            body(&s[0]),
            json!({"comments": [{"parentCommentId": 0, "content": "hi", "commentType": "text"}],
                   "status": "active"})
        );
        assert_eq!(
            s[1].url,
            format!("{G}/pullrequests/1/threads/7/comments?api-version=7.1")
        );
        assert_eq!(
            body(&s[1]),
            json!({"parentCommentId": 1, "content": "ok", "commentType": "text"})
        );
        assert_eq!(s[2].method, "PATCH");
        assert_eq!(body(&s[2]), json!({"status": "fixed"}));
        assert_eq!(body(&s[3]), json!({"status": "active"}));
    }

    #[test]
    fn submit_review_posts_threads_then_votes() {
        let srv = mock::start(vec![
            route("GET", "/_apis/connectionData", connection()),
            route(
                "POST",
                &format!("{G}/pullrequests/1/threads"),
                thread(11, "active", Value::Null, json!([comment(1, "text")])),
            ),
            route(
                "PUT",
                &format!("{G}/pullrequests/1/reviewers/me-id"),
                ident("me", 10),
            ),
        ]);
        let a = az(&srv);
        let comments = [
            NewLineComment {
                path: "src/a.rs".into(),
                side: Side::Right,
                line: 4,
                body: "nit".into(),
            },
            NewLineComment {
                path: "src/a.rs".into(),
                side: Side::Left,
                line: 2,
                body: "gone?".into(),
            },
        ];
        a.submit_review(1, ReviewEvent::Approve, "LGTM", &comments)
            .unwrap();
        a.submit_review(1, ReviewEvent::RequestChanges, "", &[])
            .unwrap();
        a.submit_review(1, ReviewEvent::Comment, "", &[]).unwrap();
        let s = seen(&srv);
        assert_eq!(
            body(&s[0])["threadContext"],
            json!({"filePath": "/src/a.rs", "rightFileStart": {"line": 4, "offset": 1},
                   "rightFileEnd": {"line": 4, "offset": 1}})
        );
        assert_eq!(body(&s[0])["comments"][0]["content"], "nit");
        assert_eq!(
            body(&s[1])["threadContext"],
            json!({"filePath": "/src/a.rs", "leftFileStart": {"line": 2, "offset": 1},
                   "leftFileEnd": {"line": 2, "offset": 1}})
        );
        assert!(body(&s[2]).get("threadContext").is_none());
        assert_eq!(s[3].url, "/_apis/connectionData?api-version=7.1-preview");
        assert_eq!(s[4].method, "PUT");
        assert_eq!(
            s[4].url,
            format!("{G}/pullrequests/1/reviewers/me-id?api-version=7.1")
        );
        assert_eq!(body(&s[4]), json!({"vote": 10}));
        assert_eq!(body(&s[6]), json!({"vote": -10}));
        assert_eq!(
            s.len(),
            7,
            "a plain comment review with no body sends nothing"
        );
    }

    #[test]
    fn merge_completes_with_strategy_and_source_commit() {
        let srv = mock::start(vec![
            route("GET", &format!("{G}/pullrequests/1"), pr(1, "active", None)),
            route(
                "PATCH",
                &format!("{G}/pullrequests/1"),
                pr(1, "completed", None),
            ),
        ]);
        let a = az(&srv);
        a.merge(1, MergeMethod::Squash, true).unwrap();
        a.merge(1, MergeMethod::Merge, false).unwrap();
        a.merge(1, MergeMethod::Rebase, false).unwrap();
        let s = seen(&srv);
        assert_eq!(s[1].method, "PATCH");
        assert_eq!(s[1].url, format!("{G}/pullrequests/1?api-version=7.1"));
        assert_eq!(
            body(&s[1]),
            json!({"status": "completed", "lastMergeSourceCommit": {"commitId": "abc123"},
                   "completionOptions": {"mergeStrategy": "squash", "deleteSourceBranch": true}})
        );
        assert_eq!(
            body(&s[3])["completionOptions"]["mergeStrategy"],
            "noFastForward"
        );
        assert_eq!(body(&s[5])["completionOptions"]["mergeStrategy"], "rebase");
    }

    #[test]
    fn create_sends_refs_and_draft() {
        let mut created = pr(12, "active", None);
        created["isDraft"] = json!(true);
        let srv = mock::start(vec![route("POST", &format!("{G}/pullrequests"), created)]);
        let p = az(&srv).create("T", "B", "feat", "main", true).unwrap();
        assert_eq!(p.number, 12);
        assert!(p.draft);
        let s = seen(&srv);
        assert_eq!(s[0].url, format!("{G}/pullrequests?api-version=7.1"));
        assert_eq!(
            body(&s[0]),
            json!({"sourceRefName": "refs/heads/feat", "targetRefName": "refs/heads/main",
                   "title": "T", "description": "B", "isDraft": true})
        );
    }

    #[test]
    fn fetch_spec_and_errors() {
        let srv = mock::start(vec![(
            "GET",
            "/_apis/connectionData".into(),
            401,
            "{\"message\":\"TF400813: not authorized\"}".into(),
            vec![],
        )]);
        let a = az(&srv);
        assert!(matches!(a.current_user(), Err(Error::Unauthorized { .. })));
        assert!(matches!(a.detail(3), Err(Error::NotFound(_))));
        let mut p: AzPr = serde_json::from_value(pr(3, "active", None)).unwrap();
        p.repository = None;
        let mut pr = p.into_pr(a.web_pr(3), None);
        assert!(pr.web_url.ends_with("/My%20Project/_git/app/pullrequest/3"));
        let spec = a.fetch_spec(&pr);
        assert_eq!(spec.remote, "origin");
        assert_eq!(spec.refspec, "+refs/heads/feat:refs/fuji/pr/3");
        assert_eq!(spec.local_ref, "refs/fuji/pr/3");
        pr.head_repo_clone_url = Some("https://dev.azure.com/other/_git/app".into());
        assert_eq!(
            a.fetch_spec(&pr).remote,
            "https://dev.azure.com/other/_git/app"
        );
        assert_eq!(a.kind(), ProviderKind::Azure);
        assert_eq!(a.repo().owner, "contoso/My Project");
    }
}
