//! What the graph pane lists: view toggles, the search box, and loading a
//! log of its own when either differs from the default (the model's log).
//! Pure, unit-tested; `load` blocks (run it on the background executor).

use std::collections::{HashMap, HashSet};

use git_core::graph::Graph;
use git_core::log::{Commit, LogFilter, LogOptions, LogOrder};
use git_core::{Oid, Repo};

/// Commits per page (same as the model's page).
pub const PAGE: usize = crate::model::DEFAULT_COMMIT_LIMIT;
/// How far `Reveal` pages to find a commit before giving up.
pub const REVEAL_MAX_COMMITS: usize = 50_000;

/// The toolbar toggles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ViewOptions {
    pub show_remotes: bool,
    pub show_tags: bool,
    pub show_stashes: bool,
    /// Only history reachable from HEAD.
    pub current_branch_only: bool,
}

impl Default for ViewOptions {
    fn default() -> Self {
        Self {
            show_remotes: true,
            show_tags: true,
            show_stashes: true,
            current_branch_only: false,
        }
    }
}

impl ViewOptions {
    /// The default view is exactly what `RepoModel` loads, so it is shown
    /// straight from the model without a second `git log`.
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// A parsed search box: the commits matching any of `alternatives` (each a
/// `LogFilter`, whose criteria are ANDed).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Query {
    pub alternatives: Vec<LogFilter>,
}

impl Query {
    pub fn is_empty(&self) -> bool {
        self.alternatives.is_empty()
    }
}

fn set(slot: &mut Option<String>, value: &str) {
    match slot {
        Some(s) => {
            s.push(' ');
            s.push_str(value);
        }
        None => *slot = Some(value.to_string()),
    }
}

/// Parses the search text. Qualified words (`author:`, `sha:`, `msg:` /
/// `message:`, `path:`, `content:`) must all match; the remaining free text
/// matches the message, the author or (when it looks like hex, ≥ 4 chars) the
/// commit id.
pub fn parse_query(text: &str) -> Query {
    let mut base = LogFilter::default();
    let mut free: Vec<&str> = Vec::new();
    for word in text.split_whitespace() {
        let Some((key, value)) = word.split_once(':') else {
            free.push(word);
            continue;
        };
        if value.is_empty() {
            free.push(word);
            continue;
        }
        match key.to_ascii_lowercase().as_str() {
            "author" | "a" => set(&mut base.author, value),
            "sha" | "id" | "commit" => base.sha_prefix = Some(value.to_string()),
            "msg" | "message" | "m" => set(&mut base.message, value),
            "path" | "file" => base.path = Some(value.to_string()),
            "content" | "s" => set(&mut base.content, value),
            _ => free.push(word),
        }
    }
    let free = free.join(" ");
    if free.is_empty() {
        return if base.is_empty() {
            Query::default()
        } else {
            Query {
                alternatives: vec![base],
            }
        };
    }
    let mut alternatives = Vec::new();
    let mut by_message = base.clone();
    set(&mut by_message.message, &free);
    alternatives.push(by_message);
    let mut by_author = base.clone();
    set(&mut by_author.author, &free);
    alternatives.push(by_author);
    if base.sha_prefix.is_none() && free.len() >= 4 && free.chars().all(|c| c.is_ascii_hexdigit()) {
        let mut by_sha = base;
        by_sha.sha_prefix = Some(free);
        alternatives.push(by_sha);
    }
    Query { alternatives }
}

/// `git log` options for a view (and one search alternative).
pub fn log_options(view: &ViewOptions, filter: Option<&LogFilter>, limit: usize) -> LogOptions {
    let mut hide_refs = Vec::new();
    if !view.show_remotes {
        hide_refs.push("refs/remotes/*".to_string());
    }
    if !view.show_tags {
        hide_refs.push("refs/tags/*".to_string());
    }
    LogOptions {
        revs: if view.current_branch_only {
            vec!["HEAD".into()]
        } else {
            Vec::new()
        },
        hide_refs,
        include_stashes: view.show_stashes,
        limit: Some(limit),
        skip: 0,
        // Search results are a flat list: newest first reads best.
        order: if filter.is_some() {
            LogOrder::Date
        } else {
            LogOrder::Topo
        },
        filter: filter.cloned(),
    }
}

/// Merges the results of several searches: each commit once, newest
/// (committer date) first, ties in first-seen order.
pub fn merge_results(lists: Vec<Vec<Commit>>) -> Vec<Commit> {
    if lists.len() == 1 {
        return lists.into_iter().next().unwrap_or_default();
    }
    let mut seen = HashSet::new();
    let mut out: Vec<Commit> = lists
        .into_iter()
        .flatten()
        .filter(|c| seen.insert(c.oid.clone()))
        .collect();
    out.sort_by_key(|c| std::cmp::Reverse(c.committer.time));
    out
}

/// A log the pane loaded itself (non-default view or a search).
#[derive(Debug, Default)]
pub struct LogData {
    pub commits: Vec<Commit>,
    /// Lane layout; empty for search results (no graph column).
    pub graph: Graph,
    pub rows: HashMap<Oid, usize>,
    /// Every query returned fewer commits than asked: nothing more to load.
    pub complete: bool,
    /// The search it was loaded for.
    pub query: Query,
}

impl LogData {
    pub fn is_search(&self) -> bool {
        !self.query.is_empty()
    }
}

/// Runs the log(s) for a view and search (blocking).
pub fn load(
    repo: &Repo,
    view: ViewOptions,
    query: Query,
    limit: usize,
) -> git_core::Result<LogData> {
    // Branches hidden from the sidebar stay hidden in every view.
    let hidden = git_core::hidden::hidden_refs(repo).unwrap_or_default();
    let options = |filter: Option<&LogFilter>| {
        let mut o = log_options(&view, filter, limit);
        o.hide_refs.extend(hidden.iter().cloned());
        o
    };
    let (commits, complete, graph) = if query.is_empty() {
        let commits = git_core::log::log(repo, &options(None))?;
        let complete = commits.len() < limit;
        let graph = git_core::graph::layout_commits(&commits);
        (commits, complete, graph)
    } else {
        let mut lists = Vec::with_capacity(query.alternatives.len());
        let mut complete = true;
        for f in &query.alternatives {
            let list = git_core::log::log(repo, &options(Some(f)))?;
            complete &= list.len() < limit;
            lists.push(list);
        }
        let mut commits = merge_results(lists);
        if view.show_stashes {
            drop_stash_helpers(repo, &mut commits)?;
        }
        (commits, complete, Graph::default())
    };
    let rows = commits
        .iter()
        .enumerate()
        .map(|(i, c)| (c.oid.clone(), i))
        .collect();
    Ok(LogData {
        commits,
        graph,
        rows,
        complete,
        query,
    })
}

/// A search can match a stash's internal "index on …" / "untracked files
/// on …" commits while the stash commit itself does not match; `git_core::log`
/// only hides them next to their stash. Drop them here.
fn drop_stash_helpers(repo: &Repo, commits: &mut Vec<Commit>) -> git_core::Result<()> {
    let stashes = git_core::stash::list(repo)?;
    if stashes.is_empty() {
        return Ok(());
    }
    let mut helpers = HashSet::new();
    for s in &stashes {
        for n in [2, 3] {
            if let Ok(Some(oid)) = repo.rev_parse(&format!("{}^{n}", s.oid.as_str())) {
                helpers.insert(oid);
            }
        }
    }
    commits.retain(|c| !helpers.contains(&c.oid) || !c.refs.is_empty());
    Ok(())
}

// ---------------------------------------------------------------------------
// Paging

/// Load another page when the last visible row is this close to the end.
pub const PAGE_AHEAD: usize = 100;

/// Should scrolling to `visible_end` (exclusive) of `total` rows ask for more?
pub fn wants_more(visible_end: usize, total: usize, complete: bool, in_flight: bool) -> bool {
    !complete && !in_flight && visible_end + PAGE_AHEAD >= total
}

/// The next page size after `limit`, or `None` when `cap` is reached.
#[cfg_attr(not(test), allow(dead_code))]
pub fn next_limit(limit: usize, cap: usize) -> Option<usize> {
    next_limit_by(limit, PAGE, cap)
}

/// [`next_limit`] with pages of `page` commits.
pub fn next_limit_by(limit: usize, page: usize, cap: usize) -> Option<usize> {
    (limit < cap).then(|| (limit + page.max(1)).min(cap))
}

/// Commits per page (Settings ▸ Graph).
pub fn page(cx: &gpui_kit::App) -> usize {
    crate::state::ui_prefs(cx).graph.commits_per_page
}

/// Paging state of a pending `Reveal`: what to do once the data changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RevealStep {
    /// Found at this commit index.
    Found(usize),
    /// Not loaded yet: load more and try again.
    LoadMore,
    /// Not in the history the pane can show.
    GiveUp,
}

/// Decides how to proceed with revealing a commit.
pub fn reveal_step(found: Option<usize>, loaded: usize, complete: bool) -> RevealStep {
    match found {
        Some(i) => RevealStep::Found(i),
        None if complete || loaded >= REVEAL_MAX_COMMITS => RevealStep::GiveUp,
        None => RevealStep::LoadMore,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TestRepo;
    use git_core::Signature;

    #[test]
    fn free_text_searches_message_author_and_sha() {
        assert!(parse_query("  ").is_empty());
        let q = parse_query("fix bug");
        assert_eq!(q.alternatives.len(), 2);
        assert_eq!(q.alternatives[0].message.as_deref(), Some("fix bug"));
        assert_eq!(q.alternatives[1].author.as_deref(), Some("fix bug"));

        let q = parse_query("abc123");
        assert_eq!(q.alternatives.len(), 3);
        assert_eq!(q.alternatives[2].sha_prefix.as_deref(), Some("abc123"));
        // Too short or not hex: no sha search.
        assert_eq!(parse_query("abc").alternatives.len(), 2);
        assert_eq!(parse_query("abcz").alternatives.len(), 2);
    }

    #[test]
    fn qualifiers_are_anded() {
        let q = parse_query("author:ann path:src/x.rs");
        assert_eq!(q.alternatives.len(), 1);
        let f = &q.alternatives[0];
        assert_eq!(f.author.as_deref(), Some("ann"));
        assert_eq!(f.path.as_deref(), Some("src/x.rs"));
        assert!(f.message.is_none());

        let q = parse_query("author:ann typo sha:");
        assert_eq!(q.alternatives.len(), 2);
        assert_eq!(q.alternatives[0].author.as_deref(), Some("ann"));
        assert_eq!(q.alternatives[0].message.as_deref(), Some("typo sha:"));
        assert_eq!(q.alternatives[1].author.as_deref(), Some("ann typo sha:"));

        let q = parse_query("sha:DEAD msg:x content:foo unknown:y");
        assert_eq!(q.alternatives.len(), 2);
        assert_eq!(q.alternatives[0].sha_prefix.as_deref(), Some("DEAD"));
        assert_eq!(q.alternatives[0].content.as_deref(), Some("foo"));
        assert_eq!(q.alternatives[0].message.as_deref(), Some("x unknown:y"));
    }

    #[test]
    fn view_options_map_to_log_options() {
        let d = log_options(&ViewOptions::default(), None, 10);
        assert!(d.revs.is_empty() && d.hide_refs.is_empty());
        assert!(d.include_stashes);
        assert_eq!(d.limit, Some(10));
        assert_eq!(d.order, LogOrder::Topo);
        assert!(ViewOptions::default().is_default());

        let v = ViewOptions {
            show_remotes: false,
            show_tags: false,
            show_stashes: false,
            current_branch_only: true,
        };
        assert!(!v.is_default());
        let f = LogFilter {
            author: Some("x".into()),
            ..Default::default()
        };
        let o = log_options(&v, Some(&f), 5);
        assert_eq!(o.revs, ["HEAD"]);
        assert_eq!(o.hide_refs, ["refs/remotes/*", "refs/tags/*"]);
        assert!(!o.include_stashes);
        assert_eq!(o.order, LogOrder::Date);
        assert_eq!(o.filter, Some(f));
    }

    fn commit(id: &str, time: i64) -> Commit {
        let sig = Signature {
            name: "n".into(),
            email: "e".into(),
            time,
        };
        Commit {
            oid: Oid(id.into()),
            parents: vec![],
            author: sig.clone(),
            committer: sig,
            subject: id.into(),
            refs: vec![],
        }
    }

    #[test]
    fn merging_dedupes_and_sorts_newest_first() {
        let a = vec![commit("a", 3), commit("c", 1)];
        let b = vec![commit("b", 2), commit("a", 3)];
        let ids: Vec<String> = merge_results(vec![a.clone(), b])
            .into_iter()
            .map(|c| c.oid.0)
            .collect();
        assert_eq!(ids, ["a", "b", "c"]);
        assert_eq!(merge_results(vec![a.clone()]), a);
        assert!(merge_results(vec![]).is_empty());
    }

    #[test]
    fn paging_bookkeeping() {
        assert!(wants_more(1950, 2000, false, false));
        assert!(!wants_more(1950, 2000, true, false));
        assert!(!wants_more(1950, 2000, false, true));
        assert!(!wants_more(100, 2000, false, false));
        assert_eq!(next_limit(2000, 50_000), Some(4000));
        assert_eq!(next_limit(49_000, 50_000), Some(50_000));
        assert_eq!(next_limit(50_000, 50_000), None);

        assert_eq!(reveal_step(Some(3), 10, false), RevealStep::Found(3));
        assert_eq!(reveal_step(None, 2000, false), RevealStep::LoadMore);
        assert_eq!(reveal_step(None, 10, true), RevealStep::GiveUp);
        assert_eq!(
            reveal_step(None, REVEAL_MAX_COMMITS, false),
            RevealStep::GiveUp
        );
    }

    #[test]
    fn loads_views_and_searches_from_a_repo() {
        let t = TestRepo::new();
        let base = t.commit("base", &[("a", "1")]);
        t.git(&["checkout", "-q", "-b", "side"]);
        let side = t.commit("side work", &[("b", "1")]);
        t.git(&["tag", "v-side"]);
        t.git(&["checkout", "-q", "main"]);
        let main2 = t.commit("main work", &[("a", "2")]);
        // A remote-tracking ref nested in a folder, only reachable from it.
        t.git(&["checkout", "-q", "-b", "tmp", &base]);
        let remote_only = t.commit("remote only", &[("c", "1")]);
        t.git(&["update-ref", "refs/remotes/origin/feature/x", &remote_only]);
        t.git(&["checkout", "-q", "main"]);
        t.git(&["branch", "-D", "tmp"]);
        t.write("a", "dirty");
        t.git(&["stash", "push", "-q", "-m", "wip"]);

        let all = load(&t.repo, ViewOptions::default(), Query::default(), 100).unwrap();
        assert_eq!(all.commits.len(), 5, "4 commits + 1 stash");
        assert_eq!(all.graph.rows.len(), 5);
        assert!(all.complete);
        assert!(all.rows.contains_key(&Oid(side.clone())));

        let no_remotes = ViewOptions {
            show_remotes: false,
            ..Default::default()
        };
        let d = load(&t.repo, no_remotes, Query::default(), 100).unwrap();
        assert!(!d.rows.contains_key(&Oid(remote_only.clone())));
        assert!(d.rows.contains_key(&Oid(side.clone())));

        let current = ViewOptions {
            current_branch_only: true,
            show_stashes: false,
            ..Default::default()
        };
        let d = load(&t.repo, current, Query::default(), 100).unwrap();
        let ids: Vec<&str> = d.commits.iter().map(|c| c.oid.as_str()).collect();
        assert_eq!(ids, [main2.as_str(), base.as_str()]);

        let d = load(&t.repo, ViewOptions::default(), parse_query("WORK"), 100).unwrap();
        assert!(d.is_search());
        let subjects: Vec<&str> = d.commits.iter().map(|c| c.subject.as_str()).collect();
        assert_eq!(subjects.len(), 2, "{subjects:?}");
        assert!(d.graph.rows.is_empty());

        let d = load(
            &t.repo,
            ViewOptions::default(),
            parse_query(&side[..8]),
            100,
        )
        .unwrap();
        assert_eq!(d.commits.len(), 1);
        assert_eq!(d.commits[0].oid.0, side);

        // Paging: a short page is incomplete.
        let d = load(&t.repo, ViewOptions::default(), Query::default(), 2).unwrap();
        assert_eq!(d.commits.len(), 2);
        assert!(!d.complete);
    }
}
