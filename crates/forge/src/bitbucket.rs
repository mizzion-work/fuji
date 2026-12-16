//! Bitbucket Cloud provider (REST API 2.0).
//!
//! Endpoints used, relative to `https://api.bitbucket.org/2.0`, under
//! `/repositories/{workspace}/{repo_slug}`:
//!
//! - `GET /user`: the signed-in user (its `uuid` drives author/reviewer
//!   queries).
//! - `GET .../pullrequests?state=..&q=..`: lists. Pages carry a `next` URL
//!   in the JSON body instead of a `Link` header. Several `state` params
//!   are allowed; author/reviewer filters go in `q`
//!   (`author.uuid="{..}"`, `reviewers.uuid="{..}"`).
//! - `GET .../pullrequests/{id}`: detail. Reviewer verdicts come from
//!   `participants[].state` (`approved` / `changes_requested`). Allowed
//!   merge strategies come from `destination.branch.merge_strategies`.
//!   Checks are `GET .../pullrequests/{id}/statuses` (commit statuses).
//!   Bitbucket doesn't report mergeability or line counts here.
//! - `GET/POST .../pullrequests/{id}/comments`: a comment with `inline`
//!   (`path`, `from` = old line, `to` = new line) starts a review thread;
//!   replies point at it with `parent`. Threads are resolved with
//!   `POST`/`DELETE .../comments/{id}/resolve`.
//! - `POST .../approve`, `POST .../request-changes`, `POST .../merge`
//!   (`merge_strategy`, `close_source_branch`), `POST .../pullrequests`.
//! - Fetch: Bitbucket publishes no pull-request refs, so the source branch
//!   is fetched (from the fork's clone URL when the PR comes from a fork).

use crate::auth::Credentials;
use crate::gitlab::util::{combine, enc};
use crate::http::{Client, Method};
use crate::*;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::json;
use std::collections::HashMap;

pub use crate::gitlab::Involvement;

pub struct Bitbucket {
    repo: RemoteRepo,
    client: Client,
}

impl Bitbucket {
    pub fn new(repo: RemoteRepo, creds: Credentials) -> Self {
        let client = Client::new(&repo.api_base, &repo.host, creds);
        Bitbucket { repo, client }
    }

    fn base(&self) -> String {
        format!(
            "/repositories/{}/{}",
            enc(&self.repo.owner),
            enc(&self.repo.name)
        )
    }

    fn pr_path(&self, id: u64) -> String {
        format!("{}/pullrequests/{id}", self.base())
    }

    /// GET following the `next` URL in each page body until `limit` items.
    fn get_values<T: DeserializeOwned>(&self, path: &str, limit: usize) -> Result<Vec<T>> {
        let mut out = Vec::new();
        let mut next = Some(path.to_string());
        while let Some(url) = next.take() {
            let page: BbPage<T> = self.client.get(&url)?;
            out.extend(page.values);
            if out.len() >= limit {
                out.truncate(limit);
                break;
            }
            next = page.next;
        }
        Ok(out)
    }

    fn me(&self) -> Result<BbUser> {
        self.client.get("/user")
    }

    /// List pull requests, optionally only those the user authored or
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
        let states: &[&str] = match filter {
            PrFilter::Open => &["OPEN"],
            PrFilter::Closed => &["MERGED", "DECLINED", "SUPERSEDED"],
            PrFilter::All => &["OPEN", "MERGED", "DECLINED", "SUPERSEDED"],
        };
        let mut path = format!(
            "{}/pullrequests?pagelen={}&sort=-updated_on",
            self.base(),
            limit.min(50)
        );
        for s in states {
            path.push_str("&state=");
            path.push_str(s);
        }
        let field = match involvement {
            Involvement::Any => None,
            Involvement::Authored => Some("author.uuid"),
            Involvement::ReviewRequested => Some("reviewers.uuid"),
        };
        if let Some(field) = field {
            let me = self.me()?;
            let uuid = me
                .uuid
                .ok_or_else(|| Error::Parse("Bitbucket user has no uuid".into()))?;
            path.push_str("&q=");
            path.push_str(&enc(&format!("{field}=\"{uuid}\"")));
        }
        let prs: Vec<BbPr> = self.get_values(&path, limit)?;
        Ok(prs.into_iter().map(|p| p.into_pr(None)).collect())
    }

    fn post_comment(&self, id: u64, body: serde_json::Value) -> Result<BbComment> {
        self.client
            .post(&format!("{}/comments", self.pr_path(id)), &body)
    }

    fn all_comments(&self, id: u64) -> Result<Vec<BbComment>> {
        self.get_values(
            &format!("{}/comments?pagelen=100", self.pr_path(id)),
            usize::MAX,
        )
    }
}

fn status_state(s: &str) -> ChecksState {
    match s {
        "SUCCESSFUL" => ChecksState::Success,
        "FAILED" | "STOPPED" => ChecksState::Failure,
        "INPROGRESS" => ChecksState::Pending,
        _ => ChecksState::Neutral,
    }
}

/// Bitbucket strategy names → shared merge methods.
fn method_of(strategy: &str) -> Option<MergeMethod> {
    match strategy {
        "merge_commit" => Some(MergeMethod::Merge),
        "squash" | "squash_fast_forward" => Some(MergeMethod::Squash),
        "fast_forward" | "rebase_fast_forward" | "rebase_merge" => Some(MergeMethod::Rebase),
        _ => None,
    }
}

/// Pick the strategy to send for a method among those the target branch
/// allows (the first preferred one present), or the classic strategy name
/// when the server lists none.
fn strategy_for(method: MergeMethod, allowed: &[String]) -> &'static str {
    let prefs: &[&'static str] = match method {
        MergeMethod::Merge => &["merge_commit"],
        MergeMethod::Squash => &["squash", "squash_fast_forward"],
        MergeMethod::Rebase => &["fast_forward", "rebase_fast_forward", "rebase_merge"],
    };
    prefs
        .iter()
        .find(|p| allowed.iter().any(|a| a == *p))
        .copied()
        .unwrap_or(prefs[0])
}

impl Forge for Bitbucket {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Bitbucket
    }
    fn repo(&self) -> &RemoteRepo {
        &self.repo
    }
    fn current_user(&self) -> Result<User> {
        Ok(self.me()?.into())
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
        let pr: BbPr = self.client.get(&self.pr_path(number))?;
        let statuses: Vec<BbStatus> = self.get_values(
            &format!("{}/statuses?pagelen=100", self.pr_path(number)),
            500,
        )?;
        let checks: Vec<Check> = statuses
            .into_iter()
            .map(|s| Check {
                name: s.name.or(s.key).unwrap_or_else(|| "status".into()),
                state: status_state(&s.state),
                url: s.url,
                description: s.description,
            })
            .collect();
        let mut reviewers: Vec<Reviewer> = Vec::new();
        for p in &pr.participants {
            let Some(u) = &p.user else { continue };
            let verdict = match (p.state.as_deref(), p.approved) {
                (Some("approved"), _) | (_, true) => ReviewVerdict::Approved,
                (Some("changes_requested"), _) => ReviewVerdict::ChangesRequested,
                _ if p.role.as_deref() == Some("REVIEWER") => ReviewVerdict::Pending,
                _ => ReviewVerdict::Commented,
            };
            reviewers.push(Reviewer {
                user: u.clone().into(),
                verdict,
            });
        }
        for r in &pr.reviewers {
            let u: User = r.clone().into();
            if !reviewers.iter().any(|x| x.user.login == u.login) {
                reviewers.push(Reviewer {
                    user: u,
                    verdict: ReviewVerdict::Pending,
                });
            }
        }
        let allowed = pr.allowed_strategies();
        let mut merge_methods: Vec<MergeMethod> = Vec::new();
        for m in allowed.iter().filter_map(|s| method_of(s)) {
            if !merge_methods.contains(&m) {
                merge_methods.push(m);
            }
        }
        if allowed.is_empty() {
            merge_methods = vec![MergeMethod::Merge, MergeMethod::Squash, MergeMethod::Rebase];
        }
        let body = pr.description.clone().unwrap_or_default();
        let combined = combine(checks.iter().map(|c| c.state));
        Ok(PullRequestDetail {
            pr: pr.into_pr(combined),
            body,
            reviewers,
            checks,
            mergeable: None,
            merge_methods,
            additions: None,
            deletions: None,
            changed_files: None,
        })
    }
    fn comments(&self, number: u64) -> Result<Vec<Comment>> {
        let all = self.all_comments(number)?;
        let roots = roots(&all);
        Ok(all
            .iter()
            .filter(|c| !c.deleted && roots.get(&c.id).and_then(|r| r.inline.as_ref()).is_none())
            .map(|c| c.clone().into())
            .collect())
    }
    fn review_threads(&self, number: u64) -> Result<Vec<ReviewThread>> {
        let all = self.all_comments(number)?;
        let roots = roots(&all);
        let mut threads: Vec<ReviewThread> = Vec::new();
        for c in &all {
            let Some(root) = roots.get(&c.id) else {
                continue;
            };
            let Some(inline) = &root.inline else { continue };
            let tid = root.id.to_string();
            let idx = match threads.iter().position(|t| t.id == tid) {
                Some(i) => i,
                None => {
                    let (side, line) = match (inline.to, inline.from) {
                        (Some(l), _) => (Side::Right, Some(l)),
                        (None, Some(l)) => (Side::Left, Some(l)),
                        (None, None) => (Side::Right, None),
                    };
                    threads.push(ReviewThread {
                        id: tid,
                        path: inline.path.clone(),
                        side,
                        line,
                        resolved: root.resolution.as_ref().is_some_and(|r| !r.is_null()),
                        outdated: inline.outdated,
                        comments: Vec::new(),
                    });
                    threads.len() - 1
                }
            };
            if !c.deleted {
                threads[idx].comments.push(c.clone().into());
            }
        }
        Ok(threads)
    }
    fn add_comment(&self, number: u64, body: &str) -> Result<Comment> {
        Ok(self
            .post_comment(number, json!({ "content": { "raw": body } }))?
            .into())
    }
    fn reply_to_thread(&self, number: u64, thread_id: &str, body: &str) -> Result<Comment> {
        let parent: u64 = thread_id
            .parse()
            .map_err(|_| Error::Parse(format!("bad Bitbucket comment id {thread_id:?}")))?;
        Ok(self
            .post_comment(
                number,
                json!({ "content": { "raw": body }, "parent": { "id": parent } }),
            )?
            .into())
    }
    fn set_thread_resolved(&self, number: u64, thread_id: &str, resolved: bool) -> Result<()> {
        let path = format!(
            "{}/comments/{}/resolve",
            self.pr_path(number),
            enc(thread_id)
        );
        let method = if resolved {
            Method::Post
        } else {
            Method::Delete
        };
        self.client.send(method, &path, None)?;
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
            let inline = match c.side {
                Side::Right => json!({ "path": c.path, "to": c.line }),
                Side::Left => json!({ "path": c.path, "from": c.line }),
            };
            self.post_comment(
                number,
                json!({ "content": { "raw": c.body }, "inline": inline }),
            )?;
        }
        if !body.trim().is_empty() {
            self.post_comment(number, json!({ "content": { "raw": body } }))?;
        }
        let verdict = match event {
            ReviewEvent::Approve => "approve",
            ReviewEvent::RequestChanges => "request-changes",
            ReviewEvent::Comment => return Ok(()),
        };
        self.client.send(
            Method::Post,
            &format!("{}/{verdict}", self.pr_path(number)),
            None,
        )?;
        Ok(())
    }
    fn merge(&self, number: u64, method: MergeMethod, delete_branch: bool) -> Result<()> {
        let pr: BbPr = self.client.get(&self.pr_path(number))?;
        let strategy = strategy_for(method, &pr.allowed_strategies());
        self.client.send_json(
            Method::Post,
            &format!("{}/merge", self.pr_path(number)),
            &json!({
                "type": "pullrequest",
                "merge_strategy": strategy,
                "close_source_branch": delete_branch,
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
        let pr: BbPr = self.client.post(
            &format!("{}/pullrequests", self.base()),
            &json!({
                "title": title,
                "description": body,
                "source": { "branch": { "name": head } },
                "destination": { "branch": { "name": base } },
                "draft": draft,
            }),
        )?;
        Ok(pr.into_pr(None))
    }
    fn fetch_spec(&self, pr: &PullRequest) -> FetchSpec {
        let local_ref = format!("refs/fuji/pr/{}", pr.number);
        FetchSpec {
            remote: pr
                .head_repo_clone_url
                .clone()
                .unwrap_or_else(|| self.repo.remote.clone()),
            refspec: format!("+refs/heads/{}:{local_ref}", pr.head_ref),
            local_ref,
        }
    }
}

/// Map each comment id to its thread's root comment.
fn roots(all: &[BbComment]) -> HashMap<u64, &BbComment> {
    let by_id: HashMap<u64, &BbComment> = all.iter().map(|c| (c.id, c)).collect();
    let mut out = HashMap::new();
    for c in all {
        let mut root = c;
        // Bounded walk in case of a parent cycle or a missing parent.
        for _ in 0..64 {
            match root.parent.as_ref().and_then(|p| by_id.get(&p.id)) {
                Some(p) => root = p,
                None => break,
            }
        }
        out.insert(c.id, root);
    }
    out
}

// ---- wire types ----

#[derive(Debug, Deserialize)]
struct BbPage<T> {
    #[serde(default = "Vec::new")]
    values: Vec<T>,
    next: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct BbHref {
    href: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct BbLinks {
    avatar: Option<BbHref>,
    html: Option<BbHref>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct BbUser {
    display_name: Option<String>,
    nickname: Option<String>,
    username: Option<String>,
    uuid: Option<String>,
    account_id: Option<String>,
    links: Option<BbLinks>,
}

impl From<BbUser> for User {
    fn from(u: BbUser) -> User {
        // `username` was retired for privacy; `nickname` replaces it.
        let login = u
            .nickname
            .clone()
            .or(u.username)
            .or_else(|| u.display_name.clone())
            .or(u.account_id)
            .or(u.uuid)
            .unwrap_or_else(|| "unknown".into());
        User {
            login,
            display_name: u.display_name,
            avatar_url: u.links.and_then(|l| l.avatar).map(|a| a.href),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
struct BbBranch {
    name: String,
    #[serde(default)]
    merge_strategies: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct BbCommit {
    hash: String,
}

#[derive(Debug, Clone, Deserialize)]
struct BbRepo {
    full_name: Option<String>,
    links: Option<BbLinks>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct BbEndpoint {
    branch: Option<BbBranch>,
    commit: Option<BbCommit>,
    repository: Option<BbRepo>,
}

#[derive(Debug, Clone, Deserialize)]
struct BbParticipant {
    user: Option<BbUser>,
    role: Option<String>,
    #[serde(default)]
    approved: bool,
    state: Option<String>,
}

#[derive(Debug, Deserialize)]
struct BbPr {
    id: u64,
    title: String,
    state: String,
    #[serde(default)]
    draft: bool,
    author: Option<BbUser>,
    #[serde(default)]
    source: BbEndpoint,
    #[serde(default)]
    destination: BbEndpoint,
    created_on: DateTime<Utc>,
    updated_on: DateTime<Utc>,
    links: Option<BbLinks>,
    comment_count: Option<u32>,
    description: Option<String>,
    #[serde(default)]
    participants: Vec<BbParticipant>,
    #[serde(default)]
    reviewers: Vec<BbUser>,
}

impl BbPr {
    fn allowed_strategies(&self) -> Vec<String> {
        self.destination
            .branch
            .as_ref()
            .map(|b| b.merge_strategies.clone())
            .unwrap_or_default()
    }

    /// The source repo's clone URL when it differs from the target repo.
    /// Bitbucket's PR payload only carries the repo's web link, which is
    /// also its HTTPS clone URL with `.git` appended.
    fn fork_clone_url(&self) -> Option<String> {
        let src = self.source.repository.as_ref()?;
        let dst = self.destination.repository.as_ref()?;
        if src.full_name.is_none() || src.full_name == dst.full_name {
            return None;
        }
        let web = src
            .links
            .as_ref()
            .and_then(|l| l.html.as_ref())
            .map(|h| h.href.clone())
            .unwrap_or_else(|| {
                format!(
                    "https://bitbucket.org/{}",
                    src.full_name.as_deref().unwrap_or("")
                )
            });
        Some(format!("{}.git", web.trim_end_matches('/')))
    }

    fn into_pr(self, checks: Option<ChecksState>) -> PullRequest {
        let fork = self.fork_clone_url();
        PullRequest {
            number: self.id,
            title: self.title,
            state: match self.state.as_str() {
                "MERGED" => PrState::Merged,
                "DECLINED" | "SUPERSEDED" => PrState::Closed,
                _ => PrState::Open,
            },
            draft: self.draft,
            author: self.author.unwrap_or_default().into(),
            head_ref: self.source.branch.map(|b| b.name).unwrap_or_default(),
            // Bitbucket returns abbreviated (12-char) hashes here.
            head_sha: self.source.commit.map(|c| c.hash),
            head_repo_clone_url: fork,
            base_ref: self.destination.branch.map(|b| b.name).unwrap_or_default(),
            created_at: self.created_on,
            updated_at: self.updated_on,
            web_url: self
                .links
                .and_then(|l| l.html)
                .map(|h| h.href)
                .unwrap_or_default(),
            labels: Vec::new(),
            comments_count: self.comment_count,
            checks,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
struct BbContent {
    #[serde(default)]
    raw: String,
}

#[derive(Debug, Clone, Deserialize)]
struct BbInline {
    path: String,
    from: Option<u32>,
    to: Option<u32>,
    #[serde(default)]
    outdated: bool,
}

#[derive(Debug, Clone, Deserialize)]
struct BbId {
    id: u64,
}

#[derive(Debug, Clone, Deserialize)]
struct BbComment {
    id: u64,
    content: BbContent,
    user: Option<BbUser>,
    created_on: DateTime<Utc>,
    #[serde(default)]
    deleted: bool,
    inline: Option<BbInline>,
    parent: Option<BbId>,
    links: Option<BbLinks>,
    resolution: Option<serde_json::Value>,
}

impl From<BbComment> for Comment {
    fn from(c: BbComment) -> Comment {
        Comment {
            id: c.id.to_string(),
            author: c.user.unwrap_or_default().into(),
            body: c.content.raw,
            created_at: c.created_on,
            web_url: c.links.and_then(|l| l.html).map(|h| h.href),
        }
    }
}

#[derive(Debug, Deserialize)]
struct BbStatus {
    key: Option<String>,
    name: Option<String>,
    state: String,
    url: Option<String>,
    description: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::mock::{self, Seen};
    use serde_json::Value;

    const R: &str = "/repositories/ws/app";

    type Route = (&'static str, String, u16, String, Vec<(String, String)>);

    fn route(method: &'static str, path: &str, body: Value) -> Route {
        (method, path.to_string(), 200, body.to_string(), vec![])
    }

    fn bb(srv: &mock::Server) -> Bitbucket {
        let repo = RemoteRepo {
            kind: ProviderKind::Bitbucket,
            host: "bitbucket.org".into(),
            api_base: srv.base.clone(),
            owner: "ws".into(),
            name: "app".into(),
            remote: "origin".into(),
        };
        Bitbucket::new(
            repo,
            auth::from_token(ProviderKind::Bitbucket, Some("me"), "app-pw"),
        )
    }

    fn seen(srv: &mock::Server) -> Vec<Seen> {
        srv.seen.lock().unwrap().clone()
    }

    fn body(s: &Seen) -> Value {
        serde_json::from_str(&s.body).unwrap()
    }

    fn user(nick: &str) -> Value {
        json!({"type": "user", "display_name": nick.to_uppercase(), "nickname": nick,
               "uuid": format!("{{{nick}-uuid}}"), "account_id": "557058:1",
               "links": {"avatar": {"href": format!("https://av/{nick}")}}})
    }

    fn pr(id: u64, state: &str) -> Value {
        json!({
            "type": "pullrequest", "id": id, "title": format!("PR {id}"), "state": state,
            "draft": false, "author": user("ann"),
            "source": {"branch": {"name": "feat"}, "commit": {"hash": "abc123def456"},
                       "repository": {"full_name": "ws/app",
                                      "links": {"html": {"href": "https://bitbucket.org/ws/app"}}}},
            "destination": {"branch": {"name": "main",
                                       "merge_strategies": ["merge_commit", "squash", "fast_forward"]},
                            "commit": {"hash": "000"},
                            "repository": {"full_name": "ws/app"}},
            "created_on": "2026-01-01T10:00:00.000000+00:00",
            "updated_on": "2026-01-02T10:00:00.123456+00:00",
            "links": {"html": {"href": format!("https://bitbucket.org/ws/app/pull-requests/{id}")}},
            "comment_count": 3, "task_count": 0, "description": "Body"
        })
    }

    fn comment(id: u64, parent: Option<u64>, inline: Value) -> Value {
        let mut c = json!({
            "id": id, "content": {"raw": format!("c{id}"), "markup": "markdown"},
            "user": user("bob"), "created_on": "2026-01-03T00:00:00+00:00", "deleted": false,
            "inline": inline,
            "links": {"html": {"href": format!("https://bitbucket.org/ws/app/pull-requests/1/_/diff#comment-{id}")}}
        });
        if let Some(p) = parent {
            c["parent"] = json!({"id": p});
        }
        c
    }

    #[test]
    fn current_user_uses_basic_auth_and_nickname() {
        let srv = mock::start(vec![route("GET", "/user", user("me"))]);
        let u = bb(&srv).current_user().unwrap();
        assert_eq!(u.login, "me");
        assert_eq!(u.display_name.as_deref(), Some("ME"));
        assert_eq!(u.avatar_url.as_deref(), Some("https://av/me"));
        let s = seen(&srv);
        assert_eq!(s[0].url, "/user");
        assert_eq!(
            s[0].auth.as_deref(),
            Some(format!("Basic {}", http::base64("me:app-pw")).as_str())
        );
    }

    #[test]
    fn list_follows_next_in_body() {
        let srv = mock::start(vec![
            route(
                "GET",
                &format!("{R}/pullrequests?page=2"),
                json!({"values": [pr(1, "OPEN")], "page": 2, "pagelen": 2}),
            ),
            route(
                "GET",
                &format!("{R}/pullrequests"),
                json!({"values": [pr(3, "OPEN"), pr(2, "OPEN")], "page": 1, "pagelen": 2,
                       "next": format!("{{base}}{R}/pullrequests?page=2")}),
            ),
        ]);
        let prs = bb(&srv).list(PrFilter::Open, 10).unwrap();
        assert_eq!(prs.iter().map(|p| p.number).collect::<Vec<_>>(), [3, 2, 1]);
        let p = &prs[0];
        assert_eq!(p.state, PrState::Open);
        assert_eq!(p.head_ref, "feat");
        assert_eq!(p.base_ref, "main");
        assert_eq!(p.head_sha.as_deref(), Some("abc123def456"));
        assert_eq!(p.head_repo_clone_url, None);
        assert_eq!(p.web_url, "https://bitbucket.org/ws/app/pull-requests/3");
        assert_eq!(p.comments_count, Some(3));
        assert_eq!(p.author.login, "ann");
        let s = seen(&srv);
        assert_eq!(
            s[0].url,
            format!("{R}/pullrequests?pagelen=10&sort=-updated_on&state=OPEN")
        );
        assert_eq!(s[1].url, format!("{R}/pullrequests?page=2"));
        // The limit stops paging early.
        let one = bb(&srv).list(PrFilter::Open, 1).unwrap();
        assert_eq!(one.len(), 1);
        assert_eq!(seen(&srv).len(), 3);
    }

    #[test]
    fn list_closed_states_and_involvement_queries() {
        let mut declined = pr(4, "DECLINED");
        declined["source"]["repository"] = json!({"full_name": "fork/app",
            "links": {"html": {"href": "https://bitbucket.org/fork/app"}}});
        let srv = mock::start(vec![
            route("GET", "/user", user("me")),
            route(
                "GET",
                &format!("{R}/pullrequests"),
                json!({"values": [pr(5, "MERGED"), declined]}),
            ),
        ]);
        let b = bb(&srv);
        let prs = b.list(PrFilter::Closed, 5).unwrap();
        assert_eq!(prs[0].state, PrState::Merged);
        assert_eq!(prs[1].state, PrState::Closed);
        assert_eq!(
            prs[1].head_repo_clone_url.as_deref(),
            Some("https://bitbucket.org/fork/app.git")
        );
        b.list_involving(PrFilter::All, Involvement::Authored, 5)
            .unwrap();
        b.list_involving(PrFilter::Open, Involvement::ReviewRequested, 5)
            .unwrap();
        let s = seen(&srv);
        assert_eq!(
            s[0].url,
            format!(
                "{R}/pullrequests?pagelen=5&sort=-updated_on&state=MERGED&state=DECLINED&state=SUPERSEDED"
            )
        );
        assert_eq!(s[1].url, "/user");
        assert_eq!(
            s[2].url,
            format!(
                "{R}/pullrequests?pagelen=5&sort=-updated_on&state=OPEN&state=MERGED&state=DECLINED&state=SUPERSEDED&q=author.uuid%3D%22%7Bme-uuid%7D%22"
            )
        );
        assert!(
            s[4].url
                .ends_with("&state=OPEN&q=reviewers.uuid%3D%22%7Bme-uuid%7D%22")
        );
    }

    #[test]
    fn detail_maps_participants_statuses_and_strategies() {
        let mut p = pr(7, "OPEN");
        p["participants"] = json!([
            {"user": user("bob"), "role": "REVIEWER", "approved": true, "state": "approved"},
            {"user": user("cy"), "role": "REVIEWER", "approved": false, "state": "changes_requested"},
            {"user": user("dee"), "role": "REVIEWER", "approved": false, "state": null},
            {"user": user("eve"), "role": "PARTICIPANT", "approved": false, "state": null}
        ]);
        p["reviewers"] = json!([user("bob"), user("fay")]);
        let srv = mock::start(vec![
            route(
                "GET",
                &format!("{R}/pullrequests/7/statuses"),
                json!({"values": [
                    {"key": "ci", "name": "Pipeline #5", "state": "INPROGRESS", "url": "https://ci/5"},
                    {"key": "lint", "state": "SUCCESSFUL", "description": "ok"},
                    {"key": "old", "name": "Old", "state": "STOPPED"}
                ]}),
            ),
            route("GET", &format!("{R}/pullrequests/7"), p),
        ]);
        let d = bb(&srv).detail(7).unwrap();
        assert_eq!(d.body, "Body");
        assert_eq!(d.mergeable, None);
        assert_eq!(
            d.merge_methods,
            [MergeMethod::Merge, MergeMethod::Squash, MergeMethod::Rebase]
        );
        assert_eq!(d.checks.len(), 3);
        assert_eq!(d.checks[0].name, "Pipeline #5");
        assert_eq!(d.checks[0].state, ChecksState::Pending);
        assert_eq!(d.checks[1].name, "lint");
        assert_eq!(d.checks[1].state, ChecksState::Success);
        assert_eq!(d.checks[2].state, ChecksState::Failure);
        assert_eq!(d.pr.checks, Some(ChecksState::Failure));
        let v: Vec<(&str, ReviewVerdict)> = d
            .reviewers
            .iter()
            .map(|r| (r.user.login.as_str(), r.verdict))
            .collect();
        assert_eq!(
            v,
            [
                ("bob", ReviewVerdict::Approved),
                ("cy", ReviewVerdict::ChangesRequested),
                ("dee", ReviewVerdict::Pending),
                ("eve", ReviewVerdict::Commented),
                ("fay", ReviewVerdict::Pending),
            ]
        );
        assert_eq!(
            seen(&srv)[1].url,
            format!("{R}/pullrequests/7/statuses?pagelen=100")
        );
    }

    #[test]
    fn comments_and_threads_split_by_root_inline() {
        let srv = mock::start(vec![route(
            "GET",
            &format!("{R}/pullrequests/1/comments"),
            json!({"values": [
                comment(10, None, Value::Null),
                comment(11, Some(10), Value::Null),
                comment(20, None, json!({"path": "src/a.rs", "from": null, "to": 5})),
                comment(21, Some(20), Value::Null),
                comment(30, None, json!({"path": "b.rs", "from": 9, "to": null, "outdated": true})),
                {"id": 31, "content": {"raw": ""}, "user": user("bob"), "deleted": true,
                 "created_on": "2026-01-03T00:00:00+00:00", "parent": {"id": 30}}
            ]}),
        )]);
        let mut all = vec![];
        let b = bb(&srv);
        let c = b.comments(1).unwrap();
        assert_eq!(
            c.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(),
            ["10", "11"]
        );
        assert_eq!(c[0].body, "c10");
        assert!(c[0].web_url.as_deref().unwrap().ends_with("#comment-10"));
        let t = b.review_threads(1).unwrap();
        all.extend(t.iter().map(|t| t.id.clone()));
        assert_eq!(all, ["20", "30"]);
        assert_eq!(t[0].path, "src/a.rs");
        assert_eq!((t[0].side, t[0].line), (Side::Right, Some(5)));
        assert_eq!(
            t[0].comments
                .iter()
                .map(|c| c.id.as_str())
                .collect::<Vec<_>>(),
            ["20", "21"]
        );
        assert!(!t[0].resolved);
        assert_eq!((t[1].side, t[1].line), (Side::Left, Some(9)));
        assert!(t[1].outdated);
        assert_eq!(t[1].comments.len(), 1, "deleted reply skipped");
        assert_eq!(
            seen(&srv)[0].url,
            format!("{R}/pullrequests/1/comments?pagelen=100")
        );
    }

    #[test]
    fn resolved_threads_read_resolution() {
        let mut root = comment(20, None, json!({"path": "a", "to": 1}));
        root["resolution"] = json!({"type": "comment_resolution", "user": user("bob"),
                                    "created_on": "2026-01-04T00:00:00+00:00"});
        let srv = mock::start(vec![route(
            "GET",
            &format!("{R}/pullrequests/1/comments"),
            json!({"values": [root]}),
        )]);
        assert!(bb(&srv).review_threads(1).unwrap()[0].resolved);
    }

    #[test]
    fn add_reply_and_resolve() {
        let srv = mock::start(vec![
            route(
                "POST",
                &format!("{R}/pullrequests/1/comments/20/resolve"),
                json!({"type": "comment_resolution"}),
            ),
            (
                "DELETE",
                format!("{R}/pullrequests/1/comments/20/resolve"),
                204,
                String::new(),
                vec![],
            ),
            route(
                "POST",
                &format!("{R}/pullrequests/1/comments"),
                comment(40, None, Value::Null),
            ),
        ]);
        let b = bb(&srv);
        assert_eq!(b.add_comment(1, "hi").unwrap().id, "40");
        assert_eq!(b.reply_to_thread(1, "20", "ok").unwrap().id, "40");
        assert!(matches!(
            b.reply_to_thread(1, "x", "ok"),
            Err(Error::Parse(_))
        ));
        b.set_thread_resolved(1, "20", true).unwrap();
        b.set_thread_resolved(1, "20", false).unwrap();
        let s = seen(&srv);
        assert_eq!(body(&s[0]), json!({"content": {"raw": "hi"}}));
        assert_eq!(
            body(&s[1]),
            json!({"content": {"raw": "ok"}, "parent": {"id": 20}})
        );
        assert_eq!(
            (s[2].method.as_str(), s[2].url.as_str()),
            (
                "POST",
                format!("{R}/pullrequests/1/comments/20/resolve").as_str()
            )
        );
        assert_eq!(s[3].method, "DELETE");
    }

    #[test]
    fn submit_review_posts_inline_comments_then_verdict() {
        let srv = mock::start(vec![
            route(
                "POST",
                &format!("{R}/pullrequests/1/comments"),
                comment(1, None, Value::Null),
            ),
            route(
                "POST",
                &format!("{R}/pullrequests/1/approve"),
                json!({"approved": true}),
            ),
            route(
                "POST",
                &format!("{R}/pullrequests/1/request-changes"),
                json!({"state": "changes_requested"}),
            ),
        ]);
        let b = bb(&srv);
        let comments = [
            NewLineComment {
                path: "a.rs".into(),
                side: Side::Right,
                line: 4,
                body: "nit".into(),
            },
            NewLineComment {
                path: "a.rs".into(),
                side: Side::Left,
                line: 2,
                body: "gone?".into(),
            },
        ];
        b.submit_review(1, ReviewEvent::Approve, "LGTM", &comments)
            .unwrap();
        b.submit_review(1, ReviewEvent::RequestChanges, "", &[])
            .unwrap();
        b.submit_review(1, ReviewEvent::Comment, "just a note", &[])
            .unwrap();
        let s = seen(&srv);
        assert_eq!(
            body(&s[0]),
            json!({"content": {"raw": "nit"}, "inline": {"path": "a.rs", "to": 4}})
        );
        assert_eq!(
            body(&s[1]),
            json!({"content": {"raw": "gone?"}, "inline": {"path": "a.rs", "from": 2}})
        );
        assert_eq!(body(&s[2]), json!({"content": {"raw": "LGTM"}}));
        assert_eq!(s[3].url, format!("{R}/pullrequests/1/approve"));
        assert_eq!(s[4].url, format!("{R}/pullrequests/1/request-changes"));
        assert_eq!(body(&s[5]), json!({"content": {"raw": "just a note"}}));
        assert_eq!(s.len(), 6);
    }

    #[test]
    fn merge_picks_allowed_strategy() {
        let mut newer = pr(2, "OPEN");
        newer["destination"]["branch"]["merge_strategies"] =
            json!(["merge_commit", "squash_fast_forward", "rebase_fast_forward"]);
        let srv = mock::start(vec![
            route(
                "POST",
                &format!("{R}/pullrequests/1/merge"),
                pr(1, "MERGED"),
            ),
            route(
                "POST",
                &format!("{R}/pullrequests/2/merge"),
                pr(2, "MERGED"),
            ),
            route("GET", &format!("{R}/pullrequests/1"), pr(1, "OPEN")),
            route("GET", &format!("{R}/pullrequests/2"), newer),
        ]);
        let b = bb(&srv);
        b.merge(1, MergeMethod::Squash, true).unwrap();
        b.merge(1, MergeMethod::Rebase, false).unwrap();
        b.merge(2, MergeMethod::Rebase, false).unwrap();
        b.merge(2, MergeMethod::Squash, false).unwrap();
        let posts: Vec<Value> = seen(&srv)
            .iter()
            .filter(|s| s.method == "POST")
            .map(body)
            .collect();
        assert_eq!(
            posts[0],
            json!({"type": "pullrequest", "merge_strategy": "squash", "close_source_branch": true})
        );
        assert_eq!(posts[1]["merge_strategy"], "fast_forward");
        assert_eq!(posts[2]["merge_strategy"], "rebase_fast_forward");
        assert_eq!(posts[3]["merge_strategy"], "squash_fast_forward");
        assert_eq!(strategy_for(MergeMethod::Merge, &[]), "merge_commit");
    }

    #[test]
    fn create_sends_branches_and_draft() {
        let mut created = pr(9, "OPEN");
        created["draft"] = json!(true);
        let srv = mock::start(vec![route("POST", &format!("{R}/pullrequests"), created)]);
        let p = bb(&srv).create("T", "B", "feat", "main", true).unwrap();
        assert_eq!(p.number, 9);
        assert!(p.draft);
        assert_eq!(
            body(&seen(&srv)[0]),
            json!({"title": "T", "description": "B", "source": {"branch": {"name": "feat"}},
                   "destination": {"branch": {"name": "main"}}, "draft": true})
        );
    }

    #[test]
    fn fetch_spec_uses_source_branch_and_fork_url() {
        let srv = mock::start(vec![]);
        let b = bb(&srv);
        let mut p: BbPr = serde_json::from_value(pr(3, "OPEN")).unwrap();
        p.source.repository = None;
        let mut pr = p.into_pr(None);
        let spec = b.fetch_spec(&pr);
        assert_eq!(spec.remote, "origin");
        assert_eq!(spec.refspec, "+refs/heads/feat:refs/fuji/pr/3");
        assert_eq!(spec.local_ref, "refs/fuji/pr/3");
        pr.head_repo_clone_url = Some("https://bitbucket.org/fork/app.git".into());
        assert_eq!(
            b.fetch_spec(&pr).remote,
            "https://bitbucket.org/fork/app.git"
        );
        assert_eq!(b.kind(), ProviderKind::Bitbucket);
        assert!(matches!(b.detail(1), Err(Error::NotFound(_))));
    }
}
