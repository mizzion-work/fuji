//! Issues for the worktree board: GitHub Issues (REST) and Linear (GraphQL).
//!
//! Both list open issues (optionally only those assigned to the signed-in
//! user, optionally matching words) as [`IssueRef`]s, and close one when its
//! work lands. Blocking, like the rest of this crate.

use git_core::board_store::{IssueRef, IssueSource, Priority};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::auth::Credentials;
use crate::http::{Client, Method};
use crate::{Error, RemoteRepo, Result};

/// At most this many issues come back from one search.
pub const LIMIT: usize = 50;

/// What to list.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IssueQuery {
    /// Only issues assigned to the signed-in user.
    pub mine: bool,
    /// Words to match (GitHub search syntax works too on GitHub; on Linear
    /// an `ENG-123` identifier finds that issue).
    pub text: String,
}

/// Percent-encodes a query string value (spaces as `+`).
pub fn encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

// ------------------------------------------------------------------ GitHub

/// The issues of one GitHub repository.
pub struct GitHubIssues {
    repo: RemoteRepo,
    client: Client,
}

#[derive(Deserialize)]
struct GhSearch {
    items: Vec<GhIssue>,
}

#[derive(Deserialize)]
struct GhIssue {
    number: u64,
    title: String,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    labels: Vec<GhLabel>,
    /// Present when the "issue" is a pull request.
    #[serde(default)]
    pull_request: Option<Value>,
}

#[derive(Deserialize)]
struct GhLabel {
    #[serde(default)]
    name: String,
}

impl GitHubIssues {
    pub fn new(repo: RemoteRepo, creds: Credentials) -> Self {
        let client = Client::new(&repo.api_base, &repo.host, creds)
            .with_header("Accept", "application/vnd.github+json")
            .with_header("X-GitHub-Api-Version", "2022-11-28");
        GitHubIssues { repo, client }
    }

    /// `owner/name`.
    pub fn full_name(&self) -> String {
        format!("{}/{}", self.repo.owner, self.repo.name)
    }

    /// The search words GitHub gets for `q`.
    pub fn search_terms(&self, q: &IssueQuery) -> String {
        let mut terms = format!("repo:{} is:issue is:open", self.full_name());
        if q.mine {
            terms += " assignee:@me";
        }
        let text = q.text.trim();
        if !text.is_empty() {
            terms += " ";
            terms += text;
        }
        terms
    }

    /// Open issues matching `q`, most recently updated first.
    pub fn search(&self, q: &IssueQuery) -> Result<Vec<IssueRef>> {
        let r: GhSearch = self.client.get(&format!(
            "/search/issues?q={}&sort=updated&order=desc&per_page={LIMIT}",
            encode(&self.search_terms(q))
        ))?;
        Ok(r.items
            .into_iter()
            .filter(|i| i.pull_request.is_none())
            .map(|i| IssueRef {
                source: IssueSource::GitHub,
                ident: format!("#{}", i.number),
                id: i.number.to_string(),
                repo: self.full_name(),
                host: self.repo.host.clone(),
                title: i.title,
                body: i.body.unwrap_or_default(),
                url: i.html_url,
                labels: i
                    .labels
                    .into_iter()
                    .map(|l| l.name)
                    .filter(|n| !n.is_empty())
                    .collect(),
                priority: Priority::None,
                branch: String::new(),
                added: 0,
            })
            .collect())
    }

    /// Closes issue `number` (of `repo`, `owner/name`) as completed.
    pub fn close(&self, repo: &str, number: &str) -> Result<()> {
        self.client.send_json(
            Method::Patch,
            &format!("/repos/{repo}/issues/{number}"),
            &json!({ "state": "closed", "state_reason": "completed" }),
        )?;
        Ok(())
    }
}

// ------------------------------------------------------------------ Linear

/// Linear's API.
pub const LINEAR_API: &str = "https://api.linear.app";
/// Where Linear's API key is kept by the app and found in the environment.
pub const LINEAR_ENV: &str = "LINEAR_API_KEY";

/// A Linear workspace, reached with a personal API key (or an OAuth token).
pub struct Linear {
    client: Client,
}

const ISSUE_FIELDS: &str = "id identifier title description url branchName priority \
                            labels { nodes { name } } team { key }";

impl Linear {
    /// Linear's API, or `FUJI_LINEAR_API` when set (a local stand-in for
    /// trying the app without a workspace).
    pub fn new(key: &str) -> Self {
        let base = std::env::var("FUJI_LINEAR_API")
            .ok()
            .filter(|b| !b.trim().is_empty());
        Linear::with_base(base.as_deref().unwrap_or(LINEAR_API), key)
    }

    /// Against another server (tests).
    pub fn with_base(base: &str, key: &str) -> Self {
        let key = key.trim();
        // Personal API keys go in the header as they are; OAuth tokens
        // take "Bearer".
        let auth = if key.starts_with("lin_oauth") {
            format!("Bearer {key}")
        } else {
            key.to_string()
        };
        let client = Client::new(base, "linear.app", Credentials::None)
            .with_header("Authorization", &auth)
            .with_header("Content-Type", "application/json");
        Linear { client }
    }

    /// Runs a GraphQL query and returns its `data`.
    fn graphql(&self, query: &str, variables: Value) -> Result<Value> {
        let body = json!({ "query": query, "variables": variables });
        let resp = match self.client.send(Method::Post, "/graphql", Some(&body)) {
            Ok(r) => r,
            // Linear answers a bad key with 400 and GraphQL errors.
            Err(Error::Http {
                status: 400,
                message,
                ..
            }) if message.contains("uthenticat") || message.contains("API key") => {
                return Err(Error::Unauthorized {
                    host: "linear.app".into(),
                    message: graphql_message(&message),
                });
            }
            Err(e) => return Err(e),
        };
        let v: Value = resp.json()?;
        if let Some(errors) = v.get("errors").and_then(Value::as_array)
            && !errors.is_empty()
        {
            let message = errors
                .iter()
                .filter_map(|e| e.get("message").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("; ");
            let auth = errors.iter().any(|e| {
                e.pointer("/extensions/code").and_then(Value::as_str)
                    == Some("AUTHENTICATION_ERROR")
            });
            return Err(if auth {
                Error::Unauthorized {
                    host: "linear.app".into(),
                    message,
                }
            } else {
                Error::Http {
                    status: 200,
                    url: self.client.url("/graphql"),
                    message,
                }
            });
        }
        v.get("data")
            .cloned()
            .filter(|d| !d.is_null())
            .ok_or_else(|| Error::Parse("GraphQL response without data".into()))
    }

    /// The signed-in user's name (checks the key).
    pub fn viewer(&self) -> Result<String> {
        let d = self.graphql("query { viewer { name email } }", json!({}))?;
        Ok(d.pointer("/viewer/name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string())
    }

    /// The `IssueFilter` for `q`: not done or cancelled, assigned to me,
    /// matching an identifier or words in the title.
    pub fn filter(q: &IssueQuery) -> Value {
        let mut f = json!({ "state": { "type": { "nin": ["completed", "canceled"] } } });
        if q.mine {
            f["assignee"] = json!({ "isMe": { "eq": true } });
        }
        let text = q.text.trim();
        if let Some((team, number)) = parse_identifier(text) {
            f["team"] = json!({ "key": { "eqIgnoreCase": team } });
            f["number"] = json!({ "eq": number });
        } else if !text.is_empty() {
            f["title"] = json!({ "containsIgnoreCase": text });
        }
        f
    }

    /// Open issues matching `q`, most recently updated first.
    pub fn search(&self, q: &IssueQuery) -> Result<Vec<IssueRef>> {
        let query = format!(
            "query($filter: IssueFilter, $first: Int) {{ issues(filter: $filter, first: $first, \
             orderBy: updatedAt) {{ nodes {{ {ISSUE_FIELDS} }} }} }}"
        );
        let d = self.graphql(
            &query,
            json!({ "filter": Linear::filter(q), "first": LIMIT }),
        )?;
        let nodes = d
            .pointer("/issues/nodes")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        Ok(nodes.iter().filter_map(linear_issue).collect())
    }

    /// Moves the issue to its team's first "completed" state.
    pub fn close(&self, id: &str) -> Result<()> {
        let d = self.graphql(
            "query($id: String!) { issue(id: $id) { id state { type } team { states(filter: \
             { type: { eq: \"completed\" } }) { nodes { id name position } } } } }",
            json!({ "id": id }),
        )?;
        let issue = d
            .get("issue")
            .filter(|i| !i.is_null())
            .ok_or_else(|| Error::NotFound(format!("Linear issue {id}")))?;
        if issue.pointer("/state/type").and_then(Value::as_str) == Some("completed") {
            return Ok(());
        }
        let mut states: Vec<(f64, String)> = issue
            .pointer("/team/states/nodes")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|s| {
                        Some((
                            s.get("position").and_then(Value::as_f64).unwrap_or(0.),
                            s.get("id")?.as_str()?.to_string(),
                        ))
                    })
                    .collect()
            })
            .unwrap_or_default();
        states.sort_by(|a, b| a.0.total_cmp(&b.0));
        let Some((_, state)) = states.into_iter().next() else {
            return Err(Error::Parse(
                "the issue's team has no completed state".into(),
            ));
        };
        let d = self.graphql(
            "mutation($id: String!, $state: String!) { issueUpdate(id: $id, input: \
             { stateId: $state }) { success } }",
            json!({ "id": id, "state": state }),
        )?;
        if d.pointer("/issueUpdate/success").and_then(Value::as_bool) == Some(true) {
            Ok(())
        } else {
            Err(Error::Parse("Linear didn't update the issue".into()))
        }
    }
}

/// The first GraphQL error message in a response body, else the body.
fn graphql_message(body: &str) -> String {
    serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| {
            v.pointer("/errors/0/message")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_else(|| body.to_string())
}

/// `ENG-123` → ("ENG", 123).
pub fn parse_identifier(s: &str) -> Option<(String, u64)> {
    let (team, n) = s.trim().split_once('-')?;
    if team.is_empty() || !team.chars().all(|c| c.is_ascii_alphanumeric()) {
        return None;
    }
    if !team.chars().next()?.is_ascii_alphabetic() {
        return None;
    }
    Some((team.to_ascii_uppercase(), n.parse().ok()?))
}

/// Linear priority (0 none, 1 urgent, 2 high, 3 normal, 4 low).
pub fn linear_priority(p: i64) -> Priority {
    match p {
        1 => Priority::Urgent,
        2 => Priority::High,
        3 => Priority::Medium,
        4 => Priority::Low,
        _ => Priority::None,
    }
}

fn linear_issue(n: &Value) -> Option<IssueRef> {
    let s = |k: &str| n.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    let ident = s("identifier");
    let id = s("id");
    if ident.is_empty() || id.is_empty() {
        return None;
    }
    Some(IssueRef {
        source: IssueSource::Linear,
        ident,
        id,
        repo: n
            .pointer("/team/key")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        host: "linear.app".into(),
        title: s("title"),
        body: s("description"),
        url: s("url"),
        labels: n
            .pointer("/labels/nodes")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|l| l.get("name").and_then(Value::as_str))
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default(),
        priority: linear_priority(n.get("priority").and_then(Value::as_i64).unwrap_or(0)),
        branch: s("branchName"),
        added: 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ProviderKind;
    use crate::http::mock;

    fn gh_repo(base: &str) -> RemoteRepo {
        RemoteRepo {
            kind: ProviderKind::GitHub,
            host: "github.com".into(),
            api_base: base.into(),
            owner: "acme".into(),
            name: "app".into(),
            remote: "origin".into(),
        }
    }

    #[test]
    fn encodes_queries() {
        assert_eq!(encode("repo:a/b is:open"), "repo%3Aa%2Fb+is%3Aopen");
        assert_eq!(encode("assignee:@me"), "assignee%3A%40me");
    }

    #[test]
    fn github_search_skips_pull_requests_and_closes() {
        let srv = mock::start(vec![
            (
                "GET",
                "/search/issues".into(),
                200,
                r#"{"items":[
                    {"number":12,"title":"Fix login","body":"It loops.",
                     "html_url":"https://github.com/acme/app/issues/12",
                     "labels":[{"name":"bug"}]},
                    {"number":13,"title":"A PR","pull_request":{"url":"x"}}
                ]}"#
                .into(),
                vec![],
            ),
            (
                "PATCH",
                "/repos/acme/app/issues/12".into(),
                200,
                "{}".into(),
                vec![],
            ),
        ]);
        let gh = GitHubIssues::new(gh_repo(&srv.base), Credentials::Bearer("t".into()));
        let q = IssueQuery {
            mine: true,
            text: "login".into(),
        };
        assert_eq!(
            gh.search_terms(&q),
            "repo:acme/app is:issue is:open assignee:@me login"
        );
        let found = gh.search(&q).unwrap();
        assert_eq!(found.len(), 1);
        let i = &found[0];
        assert_eq!(i.ident, "#12");
        assert_eq!(i.repo, "acme/app");
        assert_eq!(i.labels, ["bug"]);
        assert_eq!(i.card_key(), "issue:github:acme/app#12");
        gh.close("acme/app", "12").unwrap();
        let seen = srv.seen.lock().unwrap();
        assert!(seen[0].url.contains("assignee%3A%40me+login"));
        assert_eq!(seen[1].method, "PATCH");
        assert!(seen[1].body.contains("\"closed\""));
        assert!(seen[1].body.contains("completed"));
    }

    #[test]
    fn linear_filters() {
        let f = Linear::filter(&IssueQuery {
            mine: true,
            text: "eng-42".into(),
        });
        assert_eq!(f["assignee"]["isMe"]["eq"], true);
        assert_eq!(f["team"]["key"]["eqIgnoreCase"], "ENG");
        assert_eq!(f["number"]["eq"], 42);
        let f = Linear::filter(&IssueQuery {
            mine: false,
            text: "login page".into(),
        });
        assert!(f.get("assignee").is_none());
        assert_eq!(f["title"]["containsIgnoreCase"], "login page");
        assert_eq!(parse_identifier("42-x"), None);
        assert_eq!(parse_identifier("login"), None);
    }

    #[test]
    fn linear_search_and_close() {
        let srv = mock::start(vec![(
            "POST",
            "/graphql".into(),
            200,
            // One canned answer for every query: each reads its own part.
            r#"{"data":{
                "issues":{"nodes":[{"id":"uuid-1","identifier":"ENG-42","title":"Fix login",
                  "description":"Steps…","url":"https://linear.app/acme/issue/ENG-42",
                  "branchName":"mee/eng-42-fix-login","priority":2,
                  "labels":{"nodes":[{"name":"Bug"}]},"team":{"key":"ENG"}}]},
                "issue":{"id":"uuid-1","state":{"type":"started"},"team":{"states":{"nodes":[
                  {"id":"s-late","name":"Shipped","position":5},
                  {"id":"s-done","name":"Done","position":3}]}}},
                "issueUpdate":{"success":true}
            }}"#
            .into(),
            vec![],
        )]);
        let l = Linear::with_base(&srv.base, "lin_api_x");
        let found = l
            .search(&IssueQuery {
                mine: true,
                text: String::new(),
            })
            .unwrap();
        assert_eq!(found.len(), 1);
        let i = &found[0];
        assert_eq!(i.ident, "ENG-42");
        assert_eq!(i.priority, Priority::High);
        assert_eq!(i.suggested_branch(), "mee/eng-42-fix-login");
        assert_eq!(i.card_key(), "issue:linear:ENG-42");
        l.close("uuid-1").unwrap();
        let seen = srv.seen.lock().unwrap();
        assert_eq!(seen[0].auth.as_deref(), Some("lin_api_x"));
        assert!(seen[2].body.contains("issueUpdate"));
        assert!(seen[2].body.contains("s-done"), "{}", seen[2].body);
    }

    #[test]
    fn linear_auth_errors() {
        let srv = mock::start(vec![(
            "POST",
            "/graphql".into(),
            400,
            r#"{"errors":[{"message":"Authentication required, not authenticated",
                "extensions":{"code":"AUTHENTICATION_ERROR"}}]}"#
                .into(),
            vec![],
        )]);
        let l = Linear::with_base(&srv.base, "bad");
        match l.viewer() {
            Err(Error::Unauthorized { message, .. }) => {
                assert!(message.starts_with("Authentication required"), "{message}")
            }
            other => panic!("{other:?}"),
        }
    }
}
