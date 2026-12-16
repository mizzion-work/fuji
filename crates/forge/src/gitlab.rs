//! GitLab provider (REST API v4; gitlab.com and self-managed).
//!
//! Endpoints used (all relative to `RemoteRepo::api_base`, i.e.
//! `https://{host}/api/v4`); the project id is the URL-encoded
//! `owner/name` path (`group%2Fsub%2Fproject`):
//!
//! - `GET /user`: the signed-in user.
//! - `GET /projects/:id/merge_requests?state=..`: lists (Link-header
//!   pagination). `scope=created_by_me` / `reviewer_username=` for
//!   [`GitLab::list_involving`].
//! - `GET .../merge_requests/:iid`: detail (`head_pipeline`, `diff_refs`,
//!   `changes_count`, `detailed_merge_status`), plus `GET /projects/:id`
//!   (merge method / squash option), `.../approvals`, `.../reviewers`
//!   (per-reviewer state; newer GitLab only, optional) and
//!   `.../pipelines/:pid/jobs` for checks.
//! - Notes (`.../notes`) are conversation comments; diff discussions
//!   (`.../discussions`) are review threads, resolved with
//!   `PUT .../discussions/:id?resolved=`.
//! - Reviews: line comments become diff-note discussions positioned with
//!   the MR's `diff_refs`; then `POST .../approve`. API v4 has no
//!   documented "request changes" endpoint, so [`ReviewEvent::RequestChanges`]
//!   posts the comments and note, withdraws the user's approval if they had
//!   given one, and returns [`Error::Unsupported`] for the verdict itself.
//! - Merge: `PUT .../merge` (`squash`, `should_remove_source_branch`);
//!   [`MergeMethod::Rebase`] first runs `PUT .../rebase` and polls until the
//!   rebase finishes.
//! - Fetch: GitLab keeps `refs/merge-requests/:iid/head` on the target
//!   project, also for MRs from forks.

use crate::auth::Credentials;
use crate::http::{Client, Method};
use crate::*;
use serde::Deserialize;
use serde_json::json;
use std::collections::HashMap;
use std::time::Duration;
use util::enc;

/// Narrow a list to pull requests the signed-in user is involved in. The
/// [`Forge::list`] trait method always uses [`Involvement::Any`]; the
/// providers' inherent `list_involving` methods take this.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Involvement {
    #[default]
    Any,
    /// Opened by the signed-in user.
    Authored,
    /// The signed-in user is a reviewer.
    ReviewRequested,
}

pub struct GitLab {
    repo: RemoteRepo,
    client: Client,
    /// Wait between polls while GitLab rebases before a merge.
    poll: Duration,
}

impl GitLab {
    pub fn new(repo: RemoteRepo, creds: Credentials) -> Self {
        let client = Client::new(&repo.api_base, &repo.host, creds);
        GitLab {
            repo,
            client,
            poll: Duration::from_secs(1),
        }
    }

    fn project(&self) -> String {
        format!(
            "/projects/{}",
            enc(&format!("{}/{}", self.repo.owner, self.repo.name))
        )
    }

    fn mr_path(&self, iid: u64) -> String {
        format!("{}/merge_requests/{iid}", self.project())
    }

    fn mr_web(&self, iid: u64) -> String {
        format!(
            "https://{}/{}/{}/-/merge_requests/{iid}",
            self.repo.host, self.repo.owner, self.repo.name
        )
    }

    fn note_to_comment(&self, iid: u64, n: GlNote) -> Comment {
        Comment {
            id: n.id.to_string(),
            web_url: Some(format!("{}#note_{}", self.mr_web(iid), n.id)),
            author: n.author.into(),
            body: n.body,
            created_at: n.created_at,
        }
    }

    /// Clone URL of the source project when an MR comes from a fork.
    fn fork_url(&self, mr: &GlMr, cache: &mut HashMap<u64, Option<String>>) -> Option<String> {
        match (mr.source_project_id, mr.target_project_id) {
            (Some(s), Some(t)) if s != t => cache
                .entry(s)
                .or_insert_with(|| {
                    self.client
                        .get::<GlProject>(&format!("/projects/{s}"))
                        .ok()
                        .and_then(|p| p.http_url_to_repo)
                })
                .clone(),
            _ => None,
        }
    }

    /// List merge requests, optionally only those the user authored or
    /// reviews. Newest activity first.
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
            Involvement::Authored => "&scope=created_by_me".to_string(),
            Involvement::ReviewRequested => {
                let me = self.current_user()?;
                format!("&scope=all&reviewer_username={}", enc(&me.login))
            }
        };
        // GitLab's `closed` excludes merged MRs; the shared filter's
        // `Closed` means "not open", so ask for both and merge by date.
        let states: &[&str] = match filter {
            PrFilter::Open => &["opened"],
            PrFilter::Closed => &["closed", "merged"],
            PrFilter::All => &["all"],
        };
        let mut mrs = Vec::new();
        for state in states {
            let path = format!(
                "{}/merge_requests?state={state}&order_by=updated_at&sort=desc&per_page={}{extra}",
                self.project(),
                limit.min(100)
            );
            mrs.extend(self.client.get_paged::<GlMr>(&path, limit)?);
        }
        mrs.sort_by_key(|m| std::cmp::Reverse(m.updated_at));
        mrs.truncate(limit);
        let mut cache = HashMap::new();
        Ok(mrs
            .into_iter()
            .map(|mr| {
                let fork = self.fork_url(&mr, &mut cache);
                mr.into_pr(fork, None)
            })
            .collect())
    }

    fn post_note(&self, iid: u64, body: &str) -> Result<GlNote> {
        self.client.post(
            &format!("{}/notes", self.mr_path(iid)),
            &json!({ "body": body }),
        )
    }

    fn reviewers(&self, iid: u64, mr: &GlMr) -> Vec<Reviewer> {
        let approved: Vec<GlUser> = self
            .client
            .get::<GlApprovals>(&format!("{}/approvals", self.mr_path(iid)))
            .map(|a| a.approved_by.into_iter().map(|a| a.user).collect())
            .unwrap_or_default();
        let is_approved = |u: &GlUser| approved.iter().any(|a| a.username == u.username);
        let mut out: Vec<Reviewer> = Vec::new();
        // Per-reviewer state exists on newer GitLab; older servers 404.
        match self
            .client
            .get::<Vec<GlReviewerState>>(&format!("{}/reviewers", self.mr_path(iid)))
        {
            Ok(states) => {
                for r in states {
                    let verdict = if is_approved(&r.user) {
                        ReviewVerdict::Approved
                    } else {
                        match r.state.as_deref() {
                            Some("approved") => ReviewVerdict::Approved,
                            Some("requested_changes") => ReviewVerdict::ChangesRequested,
                            Some("reviewed") => ReviewVerdict::Commented,
                            _ => ReviewVerdict::Pending,
                        }
                    };
                    out.push(Reviewer {
                        user: r.user.into(),
                        verdict,
                    });
                }
            }
            Err(_) => {
                for u in &mr.reviewers {
                    out.push(Reviewer {
                        verdict: if is_approved(u) {
                            ReviewVerdict::Approved
                        } else {
                            ReviewVerdict::Pending
                        },
                        user: u.clone().into(),
                    });
                }
            }
        }
        for a in approved {
            if !out.iter().any(|r| r.user.login == a.username) {
                out.push(Reviewer {
                    user: a.into(),
                    verdict: ReviewVerdict::Approved,
                });
            }
        }
        out
    }

    fn checks(&self, mr: &GlMr) -> Vec<Check> {
        let Some(p) = &mr.head_pipeline else {
            return Vec::new();
        };
        let path = format!("{}/pipelines/{}/jobs?per_page=100", self.project(), p.id);
        match self.client.get_paged::<GlJob>(&path, 1000) {
            Ok(jobs) => jobs
                .into_iter()
                .map(|j| Check {
                    state: if j.allow_failure && job_state(&j.status) == ChecksState::Failure {
                        ChecksState::Neutral
                    } else {
                        job_state(&j.status)
                    },
                    name: match &j.stage {
                        Some(s) if !s.is_empty() => format!("{s} / {}", j.name),
                        _ => j.name,
                    },
                    url: j.web_url,
                    description: Some(j.status),
                })
                .collect(),
            // No access to jobs: show the pipeline as one check.
            Err(_) => vec![Check {
                name: "pipeline".into(),
                state: job_state(&p.status),
                url: p.web_url.clone(),
                description: Some(p.status.clone()),
            }],
        }
    }
}

/// Map a GitLab pipeline/job status onto the shared check state.
fn job_state(s: &str) -> ChecksState {
    match s {
        "success" => ChecksState::Success,
        "failed" | "canceled" | "canceling" => ChecksState::Failure,
        "skipped" | "manual" => ChecksState::Neutral,
        // created, waiting_for_resource, preparing, pending, running,
        // scheduled, waiting_for_callback
        _ => ChecksState::Pending,
    }
}

/// Merge methods a project allows, from `merge_method` and `squash_option`.
/// `rebase_merge` (semi-linear) and `ff` both need the source rebased,
/// which is what [`MergeMethod::Rebase`] does before merging.
fn merge_methods(p: &GlProject) -> Vec<MergeMethod> {
    let mut v = match p.merge_method.as_deref() {
        Some("ff") => vec![MergeMethod::Rebase],
        Some("rebase_merge") => vec![MergeMethod::Merge, MergeMethod::Rebase],
        _ => vec![MergeMethod::Merge],
    };
    match p.squash_option.as_deref() {
        Some("never") => {}
        Some("always") => v = vec![MergeMethod::Squash],
        _ => v.push(MergeMethod::Squash),
    }
    v
}

/// `detailed_merge_status` (GitLab 15.6+) or the older `merge_status`.
fn mergeable(mr: &GlMr) -> Option<bool> {
    if let Some(d) = mr.detailed_merge_status.as_deref() {
        return match d {
            "mergeable" => Some(true),
            "checking" | "unchecked" | "preparing" | "approvals_syncing" => None,
            _ => Some(false),
        };
    }
    match mr.merge_status.as_deref() {
        Some("can_be_merged") => Some(!mr.has_conflicts),
        Some("cannot_be_merged") | Some("cannot_be_merged_recheck") => Some(false),
        _ => None,
    }
}

impl Forge for GitLab {
    fn kind(&self) -> ProviderKind {
        ProviderKind::GitLab
    }
    fn repo(&self) -> &RemoteRepo {
        &self.repo
    }
    fn current_user(&self) -> Result<User> {
        Ok(self.client.get::<GlUser>("/user")?.into())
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
        let mr: GlMr = self.client.get(&self.mr_path(number))?;
        let project: GlProject = self.client.get(&self.project())?;
        let fork = self.fork_url(&mr, &mut HashMap::new());
        let checks = self.checks(&mr);
        let reviewers = self.reviewers(number, &mr);
        let merge_methods = merge_methods(&project);
        let mergeable = mergeable(&mr);
        // "1000+" when GitLab stops counting.
        let changed_files = mr
            .changes_count
            .as_deref()
            .and_then(|c| c.trim_end_matches('+').parse().ok());
        let body = mr.description.clone().unwrap_or_default();
        let pipeline = mr.head_pipeline.as_ref().map(|p| job_state(&p.status));
        Ok(PullRequestDetail {
            pr: mr.into_pr(fork, pipeline),
            body,
            reviewers,
            checks,
            mergeable,
            merge_methods,
            additions: None,
            deletions: None,
            changed_files,
        })
    }
    fn comments(&self, number: u64) -> Result<Vec<Comment>> {
        let path = format!(
            "{}/notes?sort=asc&order_by=created_at&per_page=100",
            self.mr_path(number)
        );
        let notes: Vec<GlNote> = self.client.get_paged(&path, usize::MAX)?;
        Ok(notes
            .into_iter()
            .filter(|n| !n.system && n.position.is_none() && n.kind.as_deref() != Some("DiffNote"))
            .map(|n| self.note_to_comment(number, n))
            .collect())
    }
    fn review_threads(&self, number: u64) -> Result<Vec<ReviewThread>> {
        let mr: GlMr = self.client.get(&self.mr_path(number))?;
        let head = mr.diff_refs.map(|r| r.head_sha);
        let path = format!("{}/discussions?per_page=100", self.mr_path(number));
        let discussions: Vec<GlDiscussion> = self.client.get_paged(&path, usize::MAX)?;
        let mut out = Vec::new();
        for d in discussions {
            let Some(pos) = d.notes.first().and_then(|n| n.position.clone()) else {
                continue;
            };
            let (side, line) = match (pos.new_line, pos.old_line) {
                (Some(l), _) => (Side::Right, Some(l)),
                (None, Some(l)) => (Side::Left, Some(l)),
                (None, None) => (Side::Right, None),
            };
            let resolvable: Vec<&GlNote> = d.notes.iter().filter(|n| n.resolvable).collect();
            let resolved = !resolvable.is_empty() && resolvable.iter().all(|n| n.resolved);
            // GitLab moves a diff note's position forward when new pushes
            // leave its line intact, so a note still pinned to an older
            // head is outdated.
            let outdated = match (&head, &pos.head_sha) {
                (Some(h), Some(p)) => h != p,
                _ => false,
            };
            out.push(ReviewThread {
                id: d.id,
                path: pos.new_path.or(pos.old_path).unwrap_or_default(),
                side,
                line,
                resolved,
                outdated,
                comments: d
                    .notes
                    .into_iter()
                    .filter(|n| !n.system)
                    .map(|n| self.note_to_comment(number, n))
                    .collect(),
            });
        }
        Ok(out)
    }
    fn add_comment(&self, number: u64, body: &str) -> Result<Comment> {
        let n = self.post_note(number, body)?;
        Ok(self.note_to_comment(number, n))
    }
    fn reply_to_thread(&self, number: u64, thread_id: &str, body: &str) -> Result<Comment> {
        let path = format!(
            "{}/discussions/{}/notes",
            self.mr_path(number),
            enc(thread_id)
        );
        let n: GlNote = self.client.post(&path, &json!({ "body": body }))?;
        Ok(self.note_to_comment(number, n))
    }
    fn set_thread_resolved(&self, number: u64, thread_id: &str, resolved: bool) -> Result<()> {
        let path = format!(
            "{}/discussions/{}?resolved={resolved}",
            self.mr_path(number),
            enc(thread_id)
        );
        self.client.send(Method::Put, &path, None)?;
        Ok(())
    }
    fn submit_review(
        &self,
        number: u64,
        event: ReviewEvent,
        body: &str,
        comments: &[NewLineComment],
    ) -> Result<()> {
        let mr_path = self.mr_path(number);
        if !comments.is_empty() {
            let mr: GlMr = self.client.get(&mr_path)?;
            let refs = mr
                .diff_refs
                .ok_or_else(|| Error::Parse("merge request has no diff_refs yet".into()))?;
            for c in comments {
                // Assumption: the path is unchanged by the MR (old_path ==
                // new_path). A comment on an unchanged context line needs
                // both line numbers on GitLab; we only know one, so GitLab
                // may refuse those.
                let mut position = json!({
                    "position_type": "text",
                    "base_sha": refs.base_sha,
                    "start_sha": refs.start_sha,
                    "head_sha": refs.head_sha,
                    "old_path": c.path,
                    "new_path": c.path,
                });
                match c.side {
                    Side::Right => position["new_line"] = json!(c.line),
                    Side::Left => position["old_line"] = json!(c.line),
                }
                self.client.send_json(
                    Method::Post,
                    &format!("{mr_path}/discussions"),
                    &json!({ "body": c.body, "position": position }),
                )?;
            }
        }
        if !body.trim().is_empty() {
            self.post_note(number, body)?;
        }
        match event {
            ReviewEvent::Comment => Ok(()),
            ReviewEvent::Approve => {
                self.client
                    .send(Method::Post, &format!("{mr_path}/approve"), None)?;
                Ok(())
            }
            ReviewEvent::RequestChanges => {
                // Withdraw an earlier approval; 404 when there was none.
                let _ = self
                    .client
                    .send(Method::Post, &format!("{mr_path}/unapprove"), None);
                Err(Error::Unsupported(
                    "requesting changes through GitLab's API (your comments were posted)",
                ))
            }
        }
    }
    fn merge(&self, number: u64, method: MergeMethod, delete_branch: bool) -> Result<()> {
        let mr_path = self.mr_path(number);
        if method == MergeMethod::Rebase {
            self.client
                .send(Method::Put, &format!("{mr_path}/rebase"), None)?;
            let mut done = false;
            for _ in 0..120 {
                std::thread::sleep(self.poll);
                let mr: GlMr = self
                    .client
                    .get(&format!("{mr_path}?include_rebase_in_progress=true"))?;
                if !mr.rebase_in_progress {
                    if let Some(e) = mr.merge_error.filter(|e| !e.is_empty()) {
                        return Err(Error::Http {
                            status: 422,
                            url: self.client.url(&mr_path),
                            message: e,
                        });
                    }
                    done = true;
                    break;
                }
            }
            if !done {
                return Err(Error::Http {
                    status: 409,
                    url: self.client.url(&mr_path),
                    message: "GitLab is still rebasing; try merging again shortly".into(),
                });
            }
        }
        self.client.send_json(
            Method::Put,
            &format!("{mr_path}/merge"),
            &json!({
                "squash": method == MergeMethod::Squash,
                "should_remove_source_branch": delete_branch,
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
        // GitLab marks drafts by title prefix.
        let lower = title.to_ascii_lowercase();
        let title = if draft && !lower.starts_with("draft:") && !lower.starts_with("[draft]") {
            format!("Draft: {title}")
        } else {
            title.to_string()
        };
        let mr: GlMr = self.client.post(
            &format!("{}/merge_requests", self.project()),
            &json!({
                "source_branch": head,
                "target_branch": base,
                "title": title,
                "description": body,
            }),
        )?;
        Ok(mr.into_pr(None, None))
    }
    fn fetch_spec(&self, pr: &PullRequest) -> FetchSpec {
        let local_ref = format!("refs/fuji/pr/{}", pr.number);
        FetchSpec {
            remote: self.repo.remote.clone(),
            refspec: format!("+refs/merge-requests/{}/head:{local_ref}", pr.number),
            local_ref,
        }
    }
}

// ---- wire types ----

#[derive(Debug, Clone, Deserialize)]
struct GlUser {
    username: String,
    name: Option<String>,
    avatar_url: Option<String>,
}

impl From<GlUser> for User {
    fn from(u: GlUser) -> User {
        User {
            login: u.username,
            display_name: u.name,
            avatar_url: u.avatar_url,
        }
    }
}

#[derive(Debug, Deserialize)]
struct GlMr {
    iid: u64,
    title: String,
    state: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    work_in_progress: bool,
    author: GlUser,
    source_branch: String,
    target_branch: String,
    sha: Option<String>,
    source_project_id: Option<u64>,
    target_project_id: Option<u64>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    web_url: String,
    #[serde(default)]
    labels: Vec<String>,
    user_notes_count: Option<u32>,
    description: Option<String>,
    head_pipeline: Option<GlPipeline>,
    diff_refs: Option<GlDiffRefs>,
    changes_count: Option<String>,
    merge_status: Option<String>,
    detailed_merge_status: Option<String>,
    #[serde(default)]
    has_conflicts: bool,
    #[serde(default)]
    reviewers: Vec<GlUser>,
    #[serde(default)]
    rebase_in_progress: bool,
    merge_error: Option<String>,
}

impl GlMr {
    fn into_pr(self, fork: Option<String>, checks: Option<ChecksState>) -> PullRequest {
        PullRequest {
            number: self.iid,
            title: self.title,
            state: match self.state.as_str() {
                "merged" => PrState::Merged,
                "closed" | "locked" => PrState::Closed,
                _ => PrState::Open,
            },
            draft: self.draft || self.work_in_progress,
            author: self.author.into(),
            head_ref: self.source_branch,
            head_sha: self.sha,
            head_repo_clone_url: fork,
            base_ref: self.target_branch,
            created_at: self.created_at,
            updated_at: self.updated_at,
            web_url: self.web_url,
            labels: self.labels,
            comments_count: self.user_notes_count,
            checks,
        }
    }
}

#[derive(Debug, Deserialize)]
struct GlPipeline {
    id: u64,
    status: String,
    web_url: Option<String>,
}

#[derive(Debug, Deserialize)]
struct GlDiffRefs {
    base_sha: String,
    start_sha: String,
    head_sha: String,
}

#[derive(Debug, Deserialize)]
struct GlJob {
    name: String,
    status: String,
    stage: Option<String>,
    web_url: Option<String>,
    #[serde(default)]
    allow_failure: bool,
}

#[derive(Debug, Deserialize)]
struct GlNote {
    id: u64,
    body: String,
    author: GlUser,
    created_at: DateTime<Utc>,
    #[serde(default)]
    system: bool,
    #[serde(rename = "type")]
    kind: Option<String>,
    position: Option<GlPosition>,
    #[serde(default)]
    resolvable: bool,
    #[serde(default)]
    resolved: bool,
}

#[derive(Debug, Clone, Deserialize)]
struct GlPosition {
    head_sha: Option<String>,
    old_path: Option<String>,
    new_path: Option<String>,
    old_line: Option<u32>,
    new_line: Option<u32>,
}

#[derive(Debug, Deserialize)]
struct GlDiscussion {
    id: String,
    #[serde(default)]
    notes: Vec<GlNote>,
}

#[derive(Debug, Deserialize)]
struct GlProject {
    merge_method: Option<String>,
    squash_option: Option<String>,
    http_url_to_repo: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct GlApprovals {
    #[serde(default)]
    approved_by: Vec<GlApprovedBy>,
}

#[derive(Debug, Deserialize)]
struct GlApprovedBy {
    user: GlUser,
}

#[derive(Debug, Deserialize)]
struct GlReviewerState {
    user: GlUser,
    state: Option<String>,
}

/// Helpers shared by the GitLab, Bitbucket and Azure providers.
pub(crate) mod util {
    use crate::ChecksState;

    /// Percent-encode everything but RFC 3986 unreserved characters (for
    /// path segments and query values).
    pub fn enc(s: &str) -> String {
        let mut out = String::with_capacity(s.len());
        for b in s.bytes() {
            if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
                out.push(b as char);
            } else {
                out.push_str(&format!("%{b:02X}"));
            }
        }
        out
    }

    /// Combined state of several checks: any failure wins, then pending,
    /// then success; only neutral checks give neutral; none gives `None`.
    pub fn combine(states: impl IntoIterator<Item = ChecksState>) -> Option<ChecksState> {
        let (mut any, mut fail, mut pend, mut ok) = (false, false, false, false);
        for s in states {
            any = true;
            match s {
                ChecksState::Failure => fail = true,
                ChecksState::Pending => pend = true,
                ChecksState::Success => ok = true,
                ChecksState::Neutral => {}
            }
        }
        if !any {
            None
        } else if fail {
            Some(ChecksState::Failure)
        } else if pend {
            Some(ChecksState::Pending)
        } else if ok {
            Some(ChecksState::Success)
        } else {
            Some(ChecksState::Neutral)
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn enc_keeps_unreserved_only() {
            assert_eq!(enc("grp/sub app"), "grp%2Fsub%20app");
            assert_eq!(enc("a-b_c.d~e"), "a-b_c.d~e");
            assert_eq!(enc("{uuid}\""), "%7Buuid%7D%22");
            assert_eq!(enc("ü"), "%C3%BC");
        }

        #[test]
        fn combine_prefers_failure_then_pending() {
            use ChecksState::*;
            assert_eq!(combine([]), None);
            assert_eq!(combine([Success, Failure, Pending]), Some(Failure));
            assert_eq!(combine([Success, Pending]), Some(Pending));
            assert_eq!(combine([Success, Neutral]), Some(Success));
            assert_eq!(combine([Neutral]), Some(Neutral));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::mock::{self, Seen};
    use serde_json::Value;

    const P: &str = "/projects/grp%2Fsub%2Fapp";

    type Route = (&'static str, String, u16, String, Vec<(String, String)>);

    fn route(method: &'static str, path: &str, body: Value) -> Route {
        (method, path.to_string(), 200, body.to_string(), vec![])
    }

    fn gl(srv: &mock::Server) -> GitLab {
        let repo = RemoteRepo {
            kind: ProviderKind::GitLab,
            host: "gitlab.example.com".into(),
            api_base: srv.base.clone(),
            owner: "grp/sub".into(),
            name: "app".into(),
            remote: "origin".into(),
        };
        let mut g = GitLab::new(repo, Credentials::Bearer("glpat-x".into()));
        g.poll = Duration::ZERO;
        g
    }

    fn seen(srv: &mock::Server) -> Vec<Seen> {
        srv.seen.lock().unwrap().clone()
    }

    fn body(s: &Seen) -> Value {
        serde_json::from_str(&s.body).unwrap()
    }

    fn user(name: &str) -> Value {
        json!({"id": 1, "username": name, "name": name.to_uppercase(),
               "avatar_url": format!("https://av/{name}")})
    }

    fn mr(iid: u64, state: &str, updated: &str) -> Value {
        json!({
            "id": 1000 + iid, "iid": iid, "title": format!("MR {iid}"), "state": state,
            "draft": false, "author": user("ann"), "source_branch": "feat",
            "target_branch": "main", "sha": "abc123", "source_project_id": 5,
            "target_project_id": 5, "created_at": "2026-01-01T10:00:00.000Z",
            "updated_at": updated, "web_url": format!("https://gitlab.example.com/grp/sub/app/-/merge_requests/{iid}"),
            "labels": ["bug"], "user_notes_count": 2, "description": "Body"
        })
    }

    fn mr_detail() -> Value {
        let mut m = mr(7, "opened", "2026-01-02T10:00:00Z");
        m["head_pipeline"] = json!({"id": 99, "status": "running", "web_url": "https://p/99"});
        m["diff_refs"] = json!({"base_sha": "b1", "start_sha": "s1", "head_sha": "h1"});
        m["changes_count"] = json!("12");
        m["detailed_merge_status"] = json!("mergeable");
        m["reviewers"] = json!([user("bob"), user("cy")]);
        m
    }

    #[test]
    fn current_user_reads_user_endpoint_with_bearer() {
        let srv = mock::start(vec![route("GET", "/user", user("ann"))]);
        let u = gl(&srv).current_user().unwrap();
        assert_eq!(u.login, "ann");
        assert_eq!(u.display_name.as_deref(), Some("ANN"));
        assert_eq!(u.avatar_url.as_deref(), Some("https://av/ann"));
        let s = seen(&srv);
        assert_eq!(s[0].method, "GET");
        assert_eq!(s[0].url, "/user");
        assert_eq!(s[0].auth.as_deref(), Some("Bearer glpat-x"));
    }

    #[test]
    fn list_open_follows_link_pages_and_maps_fields() {
        let first = format!("{P}/merge_requests?state=opened");
        let mut m1 = mr(3, "opened", "2026-01-03T00:00:00Z");
        m1["draft"] = json!(true);
        let srv = mock::start(vec![
            route(
                "GET",
                &format!("{P}/merge_requests?page=2"),
                json!([mr(1, "opened", "2026-01-01T00:00:00Z")]),
            ),
            (
                "GET",
                first.clone(),
                200,
                json!([m1, mr(2, "opened", "2026-01-02T00:00:00Z")]).to_string(),
                vec![(
                    "Link".into(),
                    format!("<{{base}}{P}/merge_requests?page=2>; rel=\"next\""),
                )],
            ),
        ]);
        let prs = gl(&srv).list(PrFilter::Open, 10).unwrap();
        assert_eq!(prs.iter().map(|p| p.number).collect::<Vec<_>>(), [3, 2, 1]);
        let p = &prs[0];
        assert!(p.draft);
        assert_eq!(p.state, PrState::Open);
        assert_eq!(p.head_ref, "feat");
        assert_eq!(p.base_ref, "main");
        assert_eq!(p.head_sha.as_deref(), Some("abc123"));
        assert_eq!(p.head_repo_clone_url, None);
        assert_eq!(p.labels, ["bug"]);
        assert_eq!(p.comments_count, Some(2));
        assert_eq!(p.author.login, "ann");
        let s = seen(&srv);
        assert_eq!(s.len(), 2);
        assert_eq!(
            s[0].url,
            format!("{P}/merge_requests?state=opened&order_by=updated_at&sort=desc&per_page=10")
        );
        assert_eq!(s[1].url, format!("{P}/merge_requests?page=2"));
    }

    #[test]
    fn list_closed_merges_closed_and_merged_and_finds_forks() {
        let mut forked = mr(4, "merged", "2026-02-04T00:00:00Z");
        forked["source_project_id"] = json!(77);
        let srv = mock::start(vec![
            route(
                "GET",
                &format!("{P}/merge_requests?state=closed"),
                json!([mr(5, "closed", "2026-02-01T00:00:00Z")]),
            ),
            route(
                "GET",
                &format!("{P}/merge_requests?state=merged"),
                json!([forked]),
            ),
            route(
                "GET",
                "/projects/77",
                json!({"id": 77, "http_url_to_repo": "https://gitlab.example.com/fork/app.git"}),
            ),
        ]);
        let prs = gl(&srv).list(PrFilter::Closed, 5).unwrap();
        assert_eq!(prs.len(), 2);
        assert_eq!(prs[0].number, 4);
        assert_eq!(prs[0].state, PrState::Merged);
        assert_eq!(
            prs[0].head_repo_clone_url.as_deref(),
            Some("https://gitlab.example.com/fork/app.git")
        );
        assert_eq!(prs[1].state, PrState::Closed);
        let urls: Vec<String> = seen(&srv).into_iter().map(|s| s.url).collect();
        assert!(urls[0].contains("state=closed"));
        assert!(urls[1].contains("state=merged"));
        assert_eq!(urls[2], "/projects/77");
    }

    #[test]
    fn list_involving_uses_scope_and_reviewer_username() {
        let srv = mock::start(vec![
            route("GET", "/user", user("me")),
            route("GET", &format!("{P}/merge_requests"), json!([])),
        ]);
        let g = gl(&srv);
        g.list_involving(PrFilter::All, Involvement::Authored, 3)
            .unwrap();
        g.list_involving(PrFilter::Open, Involvement::ReviewRequested, 3)
            .unwrap();
        let s = seen(&srv);
        assert_eq!(
            s[0].url,
            format!(
                "{P}/merge_requests?state=all&order_by=updated_at&sort=desc&per_page=3&scope=created_by_me"
            )
        );
        assert_eq!(s[1].url, "/user");
        assert!(s[2].url.ends_with("&scope=all&reviewer_username=me"));
    }

    #[test]
    fn detail_combines_pipeline_jobs_reviewers_and_project_settings() {
        let srv = mock::start(vec![
            route(
                "GET",
                &format!("{P}/merge_requests/7/approvals"),
                json!({"approved_by": [{"user": user("bob")}, {"user": user("dee")}]}),
            ),
            route(
                "GET",
                &format!("{P}/merge_requests/7/reviewers"),
                json!([
                    {"user": user("bob"), "state": "unreviewed"},
                    {"user": user("cy"), "state": "requested_changes"}
                ]),
            ),
            route("GET", &format!("{P}/merge_requests/7"), mr_detail()),
            route(
                "GET",
                &format!("{P}/pipelines/99/jobs"),
                json!([
                    {"name": "test", "stage": "test", "status": "running", "web_url": "https://j/1"},
                    {"name": "lint", "stage": "test", "status": "failed", "allow_failure": true},
                    {"name": "build", "stage": "build", "status": "success"}
                ]),
            ),
            route(
                "GET",
                P,
                json!({"merge_method": "rebase_merge", "squash_option": "default_off"}),
            ),
        ]);
        let d = gl(&srv).detail(7).unwrap();
        assert_eq!(d.body, "Body");
        assert_eq!(d.pr.checks, Some(ChecksState::Pending));
        assert_eq!(d.mergeable, Some(true));
        assert_eq!(d.changed_files, Some(12));
        assert_eq!(d.additions, None);
        assert_eq!(
            d.merge_methods,
            [MergeMethod::Merge, MergeMethod::Rebase, MergeMethod::Squash]
        );
        assert_eq!(d.checks.len(), 3);
        assert_eq!(d.checks[0].name, "test / test");
        assert_eq!(d.checks[0].state, ChecksState::Pending);
        assert_eq!(d.checks[0].url.as_deref(), Some("https://j/1"));
        assert_eq!(d.checks[1].state, ChecksState::Neutral);
        assert_eq!(d.checks[2].state, ChecksState::Success);
        let verdicts: Vec<(String, ReviewVerdict)> = d
            .reviewers
            .iter()
            .map(|r| (r.user.login.clone(), r.verdict))
            .collect();
        assert_eq!(
            verdicts,
            [
                ("bob".to_string(), ReviewVerdict::Approved),
                ("cy".to_string(), ReviewVerdict::ChangesRequested),
                ("dee".to_string(), ReviewVerdict::Approved),
            ]
        );
        let urls: Vec<String> = seen(&srv).into_iter().map(|s| s.url).collect();
        assert!(urls.contains(&format!("{P}/pipelines/99/jobs?per_page=100")));
        assert!(urls.contains(&P.to_string()));
    }

    #[test]
    fn detail_falls_back_when_reviewer_states_are_missing() {
        let mut m = mr_detail();
        m["head_pipeline"] = Value::Null;
        m["detailed_merge_status"] = json!("broken_status");
        let srv = mock::start(vec![
            route(
                "GET",
                &format!("{P}/merge_requests/7/approvals"),
                json!({"approved_by": []}),
            ),
            route("GET", &format!("{P}/merge_requests/7"), m),
            route(
                "GET",
                P,
                json!({"merge_method": "ff", "squash_option": "never"}),
            ),
        ]);
        let d = gl(&srv).detail(7).unwrap();
        assert_eq!(d.mergeable, Some(false));
        assert_eq!(d.pr.checks, None);
        assert!(d.checks.is_empty());
        assert_eq!(d.merge_methods, [MergeMethod::Rebase]);
        assert_eq!(d.reviewers.len(), 2);
        assert!(
            d.reviewers
                .iter()
                .all(|r| r.verdict == ReviewVerdict::Pending)
        );
    }

    fn note(id: u64, kind: Value, system: bool, position: Value) -> Value {
        json!({"id": id, "body": format!("note {id}"), "author": user("bob"),
               "created_at": "2026-01-05T00:00:00Z", "system": system, "type": kind,
               "position": position, "resolvable": !position.is_null(), "resolved": id == 21})
    }

    #[test]
    fn comments_skip_system_and_diff_notes() {
        let srv = mock::start(vec![route(
            "GET",
            &format!("{P}/merge_requests/7/notes"),
            json!([
                note(1, Value::Null, false, Value::Null),
                note(2, Value::Null, true, Value::Null),
                note(
                    3,
                    json!("DiffNote"),
                    false,
                    json!({"new_path": "a.rs", "new_line": 3})
                ),
                note(4, json!("DiscussionNote"), false, Value::Null),
            ]),
        )]);
        let c = gl(&srv).comments(7).unwrap();
        assert_eq!(
            c.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(),
            ["1", "4"]
        );
        assert_eq!(c[0].body, "note 1");
        assert_eq!(
            c[0].web_url.as_deref(),
            Some("https://gitlab.example.com/grp/sub/app/-/merge_requests/7#note_1")
        );
        assert_eq!(
            seen(&srv)[0].url,
            format!("{P}/merge_requests/7/notes?sort=asc&order_by=created_at&per_page=100")
        );
    }

    #[test]
    fn review_threads_read_diff_discussions() {
        let pos_new = json!({"head_sha": "h1", "old_path": "a.rs", "new_path": "a.rs",
                             "old_line": null, "new_line": 10});
        let pos_old = json!({"head_sha": "old", "old_path": "b.rs", "new_path": "b.rs",
                             "old_line": 4, "new_line": null});
        let srv = mock::start(vec![
            route(
                "GET",
                &format!("{P}/merge_requests/7/discussions"),
                json!([
                    {"id": "d1", "individual_note": false, "notes": [
                        note(20, json!("DiffNote"), false, pos_new.clone()),
                        note(21, json!("DiffNote"), false, pos_new)]},
                    {"id": "d2", "individual_note": true, "notes": [note(30, Value::Null, false, Value::Null)]},
                    {"id": "d3", "individual_note": false, "notes": [
                        note(21, json!("DiffNote"), false, pos_old)]}
                ]),
            ),
            route("GET", &format!("{P}/merge_requests/7"), mr_detail()),
        ]);
        let t = gl(&srv).review_threads(7).unwrap();
        assert_eq!(t.len(), 2);
        assert_eq!(t[0].id, "d1");
        assert_eq!(t[0].path, "a.rs");
        assert_eq!((t[0].side, t[0].line), (Side::Right, Some(10)));
        assert!(!t[0].resolved, "one of two notes unresolved");
        assert!(!t[0].outdated);
        assert_eq!(t[0].comments.len(), 2);
        assert_eq!((t[1].side, t[1].line), (Side::Left, Some(4)));
        assert!(t[1].resolved);
        assert!(t[1].outdated);
        assert_eq!(
            seen(&srv)[1].url,
            format!("{P}/merge_requests/7/discussions?per_page=100")
        );
    }

    #[test]
    fn add_reply_and_resolve() {
        let srv = mock::start(vec![
            route(
                "POST",
                &format!("{P}/merge_requests/7/discussions/d1/notes"),
                note(41, json!("DiffNote"), false, Value::Null),
            ),
            route(
                "POST",
                &format!("{P}/merge_requests/7/notes"),
                note(40, Value::Null, false, Value::Null),
            ),
            route(
                "PUT",
                &format!("{P}/merge_requests/7/discussions/d1"),
                json!({"id": "d1"}),
            ),
        ]);
        let g = gl(&srv);
        let c = g.add_comment(7, "hello").unwrap();
        assert_eq!(c.id, "40");
        let r = g.reply_to_thread(7, "d1", "ok").unwrap();
        assert_eq!(r.id, "41");
        g.set_thread_resolved(7, "d1", true).unwrap();
        g.set_thread_resolved(7, "d1", false).unwrap();
        let s = seen(&srv);
        assert_eq!(
            (s[0].method.as_str(), body(&s[0])),
            ("POST", json!({"body": "hello"}))
        );
        assert_eq!(
            s[1].url,
            format!("{P}/merge_requests/7/discussions/d1/notes")
        );
        assert_eq!(body(&s[1]), json!({"body": "ok"}));
        assert_eq!(s[2].method, "PUT");
        assert_eq!(
            s[2].url,
            format!("{P}/merge_requests/7/discussions/d1?resolved=true")
        );
        assert_eq!(
            s[3].url,
            format!("{P}/merge_requests/7/discussions/d1?resolved=false")
        );
    }

    #[test]
    fn submit_review_posts_positioned_comments_then_approves() {
        let srv = mock::start(vec![
            route(
                "POST",
                &format!("{P}/merge_requests/7/discussions"),
                json!({"id": "x"}),
            ),
            route(
                "POST",
                &format!("{P}/merge_requests/7/notes"),
                note(1, Value::Null, false, Value::Null),
            ),
            route("POST", &format!("{P}/merge_requests/7/approve"), json!({})),
            route("GET", &format!("{P}/merge_requests/7"), mr_detail()),
        ]);
        let comments = [
            NewLineComment {
                path: "src/a.rs".into(),
                side: Side::Right,
                line: 12,
                body: "nit".into(),
            },
            NewLineComment {
                path: "src/a.rs".into(),
                side: Side::Left,
                line: 3,
                body: "why removed?".into(),
            },
        ];
        gl(&srv)
            .submit_review(7, ReviewEvent::Approve, "LGTM", &comments)
            .unwrap();
        let s = seen(&srv);
        let methods: Vec<(&str, &str)> = s
            .iter()
            .map(|s| (s.method.as_str(), s.url.rsplit('/').next().unwrap()))
            .collect();
        assert_eq!(
            methods,
            [
                ("GET", "7"),
                ("POST", "discussions"),
                ("POST", "discussions"),
                ("POST", "notes"),
                ("POST", "approve")
            ]
        );
        assert_eq!(
            body(&s[1]),
            json!({"body": "nit", "position": {
                "position_type": "text", "base_sha": "b1", "start_sha": "s1", "head_sha": "h1",
                "old_path": "src/a.rs", "new_path": "src/a.rs", "new_line": 12}})
        );
        assert_eq!(body(&s[2])["position"]["old_line"], json!(3));
        assert!(body(&s[2])["position"].get("new_line").is_none());
        assert_eq!(body(&s[3]), json!({"body": "LGTM"}));
    }

    #[test]
    fn request_changes_posts_note_unapproves_and_reports_unsupported() {
        let srv = mock::start(vec![
            route(
                "POST",
                &format!("{P}/merge_requests/7/notes"),
                note(1, Value::Null, false, Value::Null),
            ),
            (
                "POST",
                format!("{P}/merge_requests/7/unapprove"),
                404,
                "{\"message\":\"404 Not Found\"}".into(),
                vec![],
            ),
        ]);
        let err = gl(&srv)
            .submit_review(7, ReviewEvent::RequestChanges, "Please fix", &[])
            .unwrap_err();
        assert!(matches!(err, Error::Unsupported(m) if m.contains("comments were posted")));
        let s = seen(&srv);
        assert_eq!(body(&s[0]), json!({"body": "Please fix"}));
        assert!(s[1].url.ends_with("/unapprove"));
        // Comment-only reviews with an empty body send nothing.
        gl(&srv)
            .submit_review(7, ReviewEvent::Comment, "  ", &[])
            .unwrap();
        assert_eq!(seen(&srv).len(), 2);
    }

    #[test]
    fn merge_squash_and_merge_commit() {
        let srv = mock::start(vec![route(
            "PUT",
            &format!("{P}/merge_requests/7/merge"),
            mr(7, "merged", "2026-01-01T00:00:00Z"),
        )]);
        let g = gl(&srv);
        g.merge(7, MergeMethod::Squash, true).unwrap();
        g.merge(7, MergeMethod::Merge, false).unwrap();
        let s = seen(&srv);
        assert_eq!(s[0].method, "PUT");
        assert_eq!(
            body(&s[0]),
            json!({"squash": true, "should_remove_source_branch": true})
        );
        assert_eq!(
            body(&s[1]),
            json!({"squash": false, "should_remove_source_branch": false})
        );
    }

    #[test]
    fn merge_rebase_rebases_polls_then_merges() {
        let mut after = mr_detail();
        after["rebase_in_progress"] = json!(false);
        let srv = mock::start(vec![
            route(
                "PUT",
                &format!("{P}/merge_requests/7/rebase"),
                json!({"rebase_in_progress": true}),
            ),
            route("PUT", &format!("{P}/merge_requests/7/merge"), json!({})),
            route("GET", &format!("{P}/merge_requests/7"), after),
        ]);
        gl(&srv).merge(7, MergeMethod::Rebase, false).unwrap();
        let s: Vec<(String, String)> = seen(&srv).into_iter().map(|s| (s.method, s.url)).collect();
        assert_eq!(
            s,
            [
                ("PUT".into(), format!("{P}/merge_requests/7/rebase")),
                (
                    "GET".into(),
                    format!("{P}/merge_requests/7?include_rebase_in_progress=true")
                ),
                ("PUT".into(), format!("{P}/merge_requests/7/merge")),
            ]
        );
    }

    #[test]
    fn merge_rebase_reports_rebase_errors() {
        let mut after = mr_detail();
        after["merge_error"] = json!("Rebase failed: conflict");
        let srv = mock::start(vec![
            route("PUT", &format!("{P}/merge_requests/7/rebase"), json!({})),
            route("GET", &format!("{P}/merge_requests/7"), after),
        ]);
        let err = gl(&srv).merge(7, MergeMethod::Rebase, false).unwrap_err();
        assert!(matches!(err, Error::Http { message, .. } if message.contains("conflict")));
        assert_eq!(seen(&srv).len(), 2, "no merge after a failed rebase");
    }

    #[test]
    fn create_prefixes_draft_title() {
        let mut created = mr(9, "opened", "2026-01-01T00:00:00Z");
        created["draft"] = json!(true);
        let srv = mock::start(vec![route("POST", &format!("{P}/merge_requests"), created)]);
        let pr = gl(&srv)
            .create("Add x", "Desc", "feat", "main", true)
            .unwrap();
        assert_eq!(pr.number, 9);
        assert!(pr.draft);
        let s = seen(&srv);
        assert_eq!(s[0].url, format!("{P}/merge_requests"));
        assert_eq!(
            body(&s[0]),
            json!({"source_branch": "feat", "target_branch": "main",
                   "title": "Draft: Add x", "description": "Desc"})
        );
    }

    #[test]
    fn errors_map_and_fetch_spec_uses_mr_refs() {
        let srv = mock::start(vec![(
            "GET",
            "/user".into(),
            401,
            "{\"message\":\"401 Unauthorized\"}".into(),
            vec![],
        )]);
        let g = gl(&srv);
        assert!(matches!(g.current_user(), Err(Error::Unauthorized { .. })));
        assert!(matches!(g.detail(1), Err(Error::NotFound(_))));
        let pr = mr(7, "opened", "2026-01-01T00:00:00Z");
        let pr: GlMr = serde_json::from_value(pr).unwrap();
        let spec = g.fetch_spec(&pr.into_pr(None, None));
        assert_eq!(spec.remote, "origin");
        assert_eq!(spec.refspec, "+refs/merge-requests/7/head:refs/fuji/pr/7");
        assert_eq!(spec.local_ref, "refs/fuji/pr/7");
        assert_eq!(g.kind(), ProviderKind::GitLab);
        assert_eq!(g.repo().owner, "grp/sub");
    }
}
