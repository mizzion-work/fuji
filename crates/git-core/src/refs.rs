//! Branches, remote branches, tags, stashes and submodules for the sidebar.

use std::collections::HashMap;

use crate::error::{Error, Result};
use crate::log::{nul_fields, parse_i64};
use crate::repo::Repo;
use crate::types::Oid;

/// Where HEAD points.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HeadState {
    /// On a branch that has commits (short name, e.g. `main`).
    Branch(String),
    /// Detached at a commit.
    Detached(Oid),
    /// On a branch with no commits yet (fresh repository or orphan branch).
    Unborn(String),
}

impl HeadState {
    /// The branch HEAD is attached to, born or not.
    pub fn branch(&self) -> Option<&str> {
        match self {
            HeadState::Branch(b) | HeadState::Unborn(b) => Some(b),
            HeadState::Detached(_) => None,
        }
    }
}

/// The configured upstream of a local branch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Upstream {
    /// Full ref name, e.g. `refs/remotes/origin/main` (or `refs/heads/x` for a local upstream).
    pub full_name: String,
    /// Short name, e.g. `origin/main`.
    pub short_name: String,
    /// Remote name; `None` when the upstream is a local branch.
    pub remote: Option<String>,
}

/// Commits a branch has that its upstream lacks (`ahead`) and vice versa (`behind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AheadBehind {
    /// Commits only on the local branch.
    pub ahead: u32,
    /// Commits only on the upstream.
    pub behind: u32,
}

/// A branch under `refs/heads`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalBranch {
    /// Short name (`feature/login`).
    pub name: String,
    /// Full ref name (`refs/heads/feature/login`).
    pub full_name: String,
    /// Tip commit.
    pub oid: Oid,
    /// Configured upstream, if any.
    pub upstream: Option<Upstream>,
    /// An upstream is configured but its ref no longer exists.
    pub upstream_gone: bool,
    /// Ahead/behind counts; `None` when there is no upstream or it is gone.
    pub ahead_behind: Option<AheadBehind>,
    /// HEAD is attached to this branch (in this worktree).
    pub is_head: bool,
    /// Committer time of the tip (unix seconds).
    pub time: i64,
    /// Subject of the tip commit.
    pub subject: String,
}

impl LocalBranch {
    /// True when the branch and its upstream point at the same commit, e.g.
    /// to draw them as one combined pill. `ahead_behind` already says it:
    /// 0 ahead and 0 behind can only mean the same tip. False when there is
    /// no upstream or it is gone.
    pub fn at_upstream(&self) -> bool {
        self.ahead_behind == Some(AheadBehind::default())
    }
}

/// A branch under `refs/remotes/<remote>/`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteBranch {
    /// Remote name (`origin`).
    pub remote: String,
    /// Branch name on the remote (`main`, `feature/x`).
    pub name: String,
    /// Full ref name (`refs/remotes/origin/main`).
    pub full_name: String,
    /// Tip commit.
    pub oid: Oid,
    /// Committer time of the tip (unix seconds).
    pub time: i64,
    /// Subject of the tip commit.
    pub subject: String,
}

impl RemoteBranch {
    /// `origin/main`.
    pub fn short_name(&self) -> String {
        format!("{}/{}", self.remote, self.name)
    }
}

/// One remote with its fetched branches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteRefs {
    /// Remote name.
    pub name: String,
    /// The remote's default branch (`main`) if `refs/remotes/<name>/HEAD` is known.
    pub default_branch: Option<String>,
    /// Remote-tracking branches, sorted by name (the `HEAD` symref is skipped).
    pub branches: Vec<RemoteBranch>,
    /// `remote.<name>.url`, when configured.
    pub url: Option<String>,
}

impl RemoteRefs {
    /// The host of the remote's url (`github.com`), see [`crate::remote::remote_host`].
    pub fn host(&self) -> Option<String> {
        self.url.as_deref().and_then(crate::remote::remote_host)
    }
}

/// A tag under `refs/tags`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tag {
    /// Short name (`v1.0`).
    pub name: String,
    /// Full ref name.
    pub full_name: String,
    /// The object the ref points to (the tag object for annotated tags).
    pub oid: Oid,
    /// The peeled target (the commit for both annotated and lightweight tags).
    pub target: Oid,
    /// True for annotated (tag object) tags.
    pub annotated: bool,
    /// Subject of the tag message (annotated tags only).
    pub message: Option<String>,
    /// Tagger date for annotated tags, committer date otherwise (unix seconds).
    pub time: i64,
}

/// One stash entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stash {
    /// `n` in `stash@{n}`.
    pub index: usize,
    /// The stash commit.
    pub oid: Oid,
    /// Reflog message, e.g. `On main: my message` or `WIP on main: abc123 subject`.
    pub message: String,
    /// Branch the stash was made on, parsed from the message.
    pub branch: Option<String>,
    /// When the stash was made (unix seconds).
    pub time: i64,
}

impl Stash {
    /// `stash@{n}`.
    pub fn selector(&self) -> String {
        format!("stash@{{{}}}", self.index)
    }
}

/// A submodule recorded in the index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Submodule {
    /// Path relative to the workdir.
    pub path: String,
    /// Commit recorded in the index.
    pub oid: Oid,
    /// URL from `.gitmodules`, if present.
    pub url: Option<String>,
    /// Submodule name from `.gitmodules`, if present.
    pub name: Option<String>,
    /// The submodule's working tree is checked out (has a `.git`).
    pub initialized: bool,
}

/// Everything the sidebar shows, read in a handful of git calls.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefsSnapshot {
    /// Where HEAD points.
    pub head: HeadState,
    /// Local branches sorted by name.
    pub branches: Vec<LocalBranch>,
    /// Remotes (every configured remote, even without fetched branches), sorted by name.
    pub remotes: Vec<RemoteRefs>,
    /// Tags sorted by name.
    pub tags: Vec<Tag>,
    /// Stash entries, newest (`stash@{0}`) first.
    pub stashes: Vec<Stash>,
    /// Submodules in index order.
    pub submodules: Vec<Submodule>,
}

impl RefsSnapshot {
    /// The local branch HEAD is on, if born.
    pub fn head_branch(&self) -> Option<&LocalBranch> {
        self.branches.iter().find(|b| b.is_head)
    }

    /// The remote branch `branch` tracks, when its upstream is a
    /// remote-tracking ref present in this snapshot (`None` for a local
    /// upstream, a gone upstream or no upstream). Compare its `oid` with the
    /// branch's, or use [`LocalBranch::at_upstream`].
    pub fn upstream_of(&self, branch: &LocalBranch) -> Option<&RemoteBranch> {
        let up = branch.upstream.as_ref()?;
        self.remote_branches().find(|r| r.full_name == up.full_name)
    }

    /// Every remote branch across remotes.
    pub fn remote_branches(&self) -> impl Iterator<Item = &RemoteBranch> {
        self.remotes.iter().flat_map(|r| r.branches.iter())
    }
}

const REF_FIELDS: usize = 11;
const REF_FORMAT: &str = "--format=%(refname)%00%(objectname)%00%(objecttype)%00%(*objectname)%00%(upstream)%00%(upstream:short)%00%(upstream:track,nobracket)%00%(HEAD)%00%(creatordate:unix)%00%(contents:subject)%00%(symref)%00";

/// Reads HEAD, branches, remotes, tags, stashes and submodules.
pub fn list_refs(repo: &Repo) -> Result<RefsSnapshot> {
    let head = head_state(repo)?;
    let remote_names = list_remote_names(repo)?;

    let raw = repo
        .read()
        .args([
            "for-each-ref",
            REF_FORMAT,
            "refs/heads",
            "refs/remotes",
            "refs/tags",
            "refs/stash",
        ])
        .run_bytes()?;
    // Each record ends with "%00" and for-each-ref adds "\n": the newline lands
    // at the start of the next record's first field (the final one is dropped).
    let fields = nul_fields(&raw);
    if !fields.len().is_multiple_of(REF_FIELDS) {
        return Err(Error::Parse(format!(
            "for-each-ref: {} fields",
            fields.len()
        )));
    }

    let mut branches = Vec::new();
    let mut remotes: HashMap<String, RemoteRefs> = remote_names
        .iter()
        .map(|n| {
            (
                n.clone(),
                RemoteRefs {
                    name: n.clone(),
                    default_branch: None,
                    branches: Vec::new(),
                    url: None,
                },
            )
        })
        .collect();
    let mut tags = Vec::new();
    let mut has_stash = false;

    for rec in fields.chunks(REF_FIELDS) {
        let refname = rec[0].trim_start_matches('\n');
        let oid = Oid::from(rec[1].as_str());
        let time = parse_i64(&rec[8]);
        let subject = rec[9].clone();
        if let Some(name) = refname.strip_prefix("refs/heads/") {
            let upstream = (!rec[4].is_empty()).then(|| {
                let remote = upstream_remote(&rec[4], &remote_names);
                Upstream {
                    full_name: rec[4].clone(),
                    short_name: rec[5].clone(),
                    remote,
                }
            });
            let track = rec[6].trim();
            let upstream_gone = upstream.is_some() && track == "gone";
            let ahead_behind = (upstream.is_some() && !upstream_gone).then(|| parse_track(track));
            branches.push(LocalBranch {
                name: name.to_string(),
                full_name: refname.to_string(),
                oid,
                upstream,
                upstream_gone,
                ahead_behind,
                is_head: rec[7].trim() == "*",
                time,
                subject,
            });
        } else if let Some(rest) = refname.strip_prefix("refs/remotes/") {
            let (remote, name) = split_remote(rest, &remote_names);
            let entry = remotes
                .entry(remote.to_string())
                .or_insert_with(|| RemoteRefs {
                    name: remote.to_string(),
                    default_branch: None,
                    branches: Vec::new(),
                    url: None,
                });
            if name == "HEAD" {
                let prefix = format!("refs/remotes/{remote}/");
                entry.default_branch = rec[10].strip_prefix(&prefix).map(str::to_string);
                continue;
            }
            entry.branches.push(RemoteBranch {
                remote: remote.to_string(),
                name: name.to_string(),
                full_name: refname.to_string(),
                oid,
                time,
                subject,
            });
        } else if let Some(name) = refname.strip_prefix("refs/tags/") {
            let annotated = rec[2] == "tag";
            let target = if annotated && !rec[3].is_empty() {
                Oid::from(rec[3].as_str())
            } else {
                oid.clone()
            };
            tags.push(Tag {
                name: name.to_string(),
                full_name: refname.to_string(),
                oid,
                target,
                annotated,
                message: annotated.then_some(subject),
                time,
            });
        } else if refname == "refs/stash" {
            has_stash = true;
        }
    }

    let mut remotes: Vec<RemoteRefs> = remotes.into_values().collect();
    remotes.sort_by(|a, b| a.name.cmp(&b.name));
    if !remotes.is_empty() {
        let urls = remote_urls(repo)?;
        for r in &mut remotes {
            r.url = urls.get(&r.name).cloned();
        }
    }
    let stashes = if has_stash {
        list_stashes(repo)?
    } else {
        Vec::new()
    };
    let submodules = list_submodules(repo)?;
    Ok(RefsSnapshot {
        head,
        branches,
        remotes,
        tags,
        stashes,
        submodules,
    })
}

/// Reads where HEAD points.
pub fn head_state(repo: &Repo) -> Result<HeadState> {
    let out = repo.read().args(["symbolic-ref", "-q", "HEAD"]).output()?;
    if out.success() {
        let full = out.stdout_str().trim().to_string();
        let name = full
            .strip_prefix("refs/heads/")
            .unwrap_or(&full)
            .to_string();
        return Ok(if repo.rev_parse("HEAD")?.is_some() {
            HeadState::Branch(name)
        } else {
            HeadState::Unborn(name)
        });
    }
    match repo.rev_parse("HEAD")? {
        Some(oid) => Ok(HeadState::Detached(oid)),
        None => Err(Error::Other("HEAD is neither a branch nor a commit".into())),
    }
}

/// Lists stash entries, newest first. Empty when there is no stash.
pub fn list_stashes(repo: &Repo) -> Result<Vec<Stash>> {
    if repo.rev_parse("refs/stash")?.is_none() {
        return Ok(Vec::new());
    }
    let raw = repo
        .read()
        .args([
            "log",
            "-g",
            "-z",
            "--format=%H%x00%gd%x00%ct%x00%gs",
            "refs/stash",
            "--",
        ])
        .run_bytes()?;
    let fields = nul_fields(&raw);
    if !fields.len().is_multiple_of(4) {
        return Err(Error::Parse(format!("stash list: {} fields", fields.len())));
    }
    Ok(fields
        .chunks(4)
        .enumerate()
        .map(|(pos, f)| {
            let index = f[1]
                .trim()
                .strip_prefix("refs/stash@{")
                .or_else(|| f[1].trim().strip_prefix("stash@{"))
                .and_then(|s| s.strip_suffix('}'))
                .and_then(|s| s.parse().ok())
                .unwrap_or(pos);
            let message = f[3].clone();
            Stash {
                index,
                oid: Oid::from(f[0].as_str()),
                branch: stash_branch(&message),
                message,
                time: parse_i64(&f[2]),
            }
        })
        .collect())
}

/// Lists submodules (gitlinks in the index) with their `.gitmodules` URL.
pub fn list_submodules(repo: &Repo) -> Result<Vec<Submodule>> {
    let raw = repo.read().args(["ls-files", "-s", "-z"]).run_bytes()?;
    let mut subs = Vec::new();
    for entry in nul_fields(&raw) {
        let Some(rest) = entry.strip_prefix("160000 ") else {
            continue;
        };
        let Some((meta, path)) = rest.split_once('\t') else {
            continue;
        };
        let oid = meta.split_whitespace().next().unwrap_or_default();
        // Conflicted gitlinks appear once per stage; keep the first.
        if subs.iter().any(|s: &Submodule| s.path == path) {
            continue;
        }
        subs.push(Submodule {
            path: path.to_string(),
            oid: Oid::from(oid),
            url: None,
            name: None,
            initialized: repo.workdir.join(path).join(".git").exists(),
        });
    }
    if subs.is_empty() || !repo.workdir.join(".gitmodules").is_file() {
        return Ok(subs);
    }
    let out = repo
        .read()
        .args([
            "config",
            "-z",
            "-f",
            ".gitmodules",
            "--get-regexp",
            r"^submodule\..*\.(path|url)$",
        ])
        .output()?;
    let mut paths: HashMap<String, String> = HashMap::new();
    let mut urls: HashMap<String, String> = HashMap::new();
    for item in nul_fields(&out.stdout) {
        let (key, value) = item.split_once('\n').unwrap_or((&item, ""));
        let Some(inner) = key.strip_prefix("submodule.") else {
            continue;
        };
        let Some((name, var)) = inner.rsplit_once('.') else {
            continue;
        };
        match var {
            "path" => {
                paths.insert(value.to_string(), name.to_string());
            }
            "url" => {
                urls.insert(name.to_string(), value.to_string());
            }
            _ => {}
        }
    }
    for s in &mut subs {
        if let Some(name) = paths.get(&s.path) {
            s.url = urls.get(name).cloned();
            s.name = Some(name.clone());
        }
    }
    Ok(subs)
}

/// `remote.<name>.url` of every remote (the first one when several).
fn remote_urls(repo: &Repo) -> Result<HashMap<String, String>> {
    let out = repo
        .read()
        .args(["config", "-z", "--get-regexp", r"^remote\..*\.url$"])
        .output()?;
    let mut urls = HashMap::new();
    if !out.success() {
        return Ok(urls); // exit 1: no match
    }
    for rec in out.stdout_str().split('\0') {
        let Some((key, value)) = rec.split_once('\n') else {
            continue;
        };
        if let Some(name) = key
            .strip_prefix("remote.")
            .and_then(|k| k.strip_suffix(".url"))
        {
            urls.entry(name.to_string()).or_insert_with(|| value.to_string());
        }
    }
    Ok(urls)
}

fn list_remote_names(repo: &Repo) -> Result<Vec<String>> {
    let out = repo.read().arg("remote").run()?;
    Ok(out
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_string)
        .collect())
}

/// Splits `origin/feature/x` into remote and branch, preferring the longest
/// configured remote name (remote names may contain `/`).
fn split_remote<'a>(rest: &'a str, remotes: &[String]) -> (&'a str, &'a str) {
    let best = remotes
        .iter()
        .filter(|r| {
            rest.len() > r.len() && rest.starts_with(r.as_str()) && rest.as_bytes()[r.len()] == b'/'
        })
        .max_by_key(|r| r.len());
    match best {
        Some(r) => (&rest[..r.len()], &rest[r.len() + 1..]),
        None => rest.split_once('/').unwrap_or((rest, "")),
    }
}

fn upstream_remote(full: &str, remotes: &[String]) -> Option<String> {
    let rest = full.strip_prefix("refs/remotes/")?;
    Some(split_remote(rest, remotes).0.to_string())
}

/// Parses `%(upstream:track,nobracket)`: "", "ahead 1", "behind 2", "ahead 1, behind 2".
fn parse_track(track: &str) -> AheadBehind {
    let mut ab = AheadBehind::default();
    for part in track.split(',').map(str::trim) {
        if let Some(n) = part.strip_prefix("ahead ") {
            ab.ahead = n.trim().parse().unwrap_or(0);
        } else if let Some(n) = part.strip_prefix("behind ") {
            ab.behind = n.trim().parse().unwrap_or(0);
        }
    }
    ab
}

fn stash_branch(message: &str) -> Option<String> {
    let rest = message
        .strip_prefix("WIP on ")
        .or_else(|| message.strip_prefix("On "))?;
    let (branch, _) = rest.split_once(':')?;
    Some(branch.to_string())
}

// ---------------------------------------------------------------------------
// Folder tree for the sidebar.

/// A node of the folder tree built by [`branch_folders`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FolderEntry {
    /// A `/`-separated folder.
    Folder(BranchFolder),
    /// A ref name.
    Leaf {
        /// Last path segment (`login` for `feature/login`).
        name: String,
        /// The full name as given (`feature/login`).
        full_name: String,
    },
}

/// A folder of ref names. The root has an empty `name` and `path`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BranchFolder {
    /// Folder segment (`feature`).
    pub name: String,
    /// Full folder path (`team/feature`).
    pub path: String,
    /// Folders and leaves, in the order they first appear in the input.
    pub children: Vec<FolderEntry>,
}

impl BranchFolder {
    /// Number of leaves in this folder and all sub-folders.
    pub fn leaf_count(&self) -> usize {
        self.children
            .iter()
            .map(|c| match c {
                FolderEntry::Folder(f) => f.leaf_count(),
                FolderEntry::Leaf { .. } => 1,
            })
            .sum()
    }

    fn folder_mut(&mut self, name: &str) -> &mut BranchFolder {
        let pos = self
            .children
            .iter()
            .position(|c| matches!(c, FolderEntry::Folder(f) if f.name == name));
        let pos = pos.unwrap_or_else(|| {
            let path = if self.path.is_empty() {
                name.to_string()
            } else {
                format!("{}/{name}", self.path)
            };
            self.children.push(FolderEntry::Folder(BranchFolder {
                name: name.to_string(),
                path,
                children: Vec::new(),
            }));
            self.children.len() - 1
        });
        match &mut self.children[pos] {
            FolderEntry::Folder(f) => f,
            FolderEntry::Leaf { .. } => unreachable!(),
        }
    }
}

/// Groups names by `/` into a folder tree (`feature/a`, `feature/b` → folder
/// `feature` with two leaves). Input order is kept; sort beforehand if needed.
pub fn branch_folders<S: AsRef<str>>(names: &[S]) -> BranchFolder {
    let mut root = BranchFolder::default();
    for full in names {
        let full = full.as_ref();
        let mut segs: Vec<&str> = full.split('/').filter(|s| !s.is_empty()).collect();
        let Some(leaf) = segs.pop() else { continue };
        let mut node = &mut root;
        for seg in segs {
            node = node.folder_mut(seg);
        }
        node.children.push(FolderEntry::Leaf {
            name: leaf.to_string(),
            full_name: full.to_string(),
        });
    }
    root
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TestRepo;

    #[test]
    fn unborn_repo() {
        let t = TestRepo::new();
        let s = list_refs(&t.repo).unwrap();
        assert_eq!(s.head, HeadState::Unborn("main".into()));
        assert!(
            s.branches.is_empty()
                && s.tags.is_empty()
                && s.stashes.is_empty()
                && s.remotes.is_empty()
        );
        assert!(s.submodules.is_empty());
    }

    #[test]
    fn branches_with_upstreams() {
        let t = TestRepo::new();
        let first = t.commit("first", &[("a", "1")]);
        t.add_bare_origin();
        t.git(&["push", "-q", "-u", "origin", "main"]);
        t.commit("local only", &[("a", "2")]);
        // A branch whose upstream disappears.
        t.git(&["branch", "doomed", &first]);
        t.git(&["push", "-q", "-u", "origin", "doomed"]);
        t.git(&["push", "-q", "origin", "--delete", "doomed"]);
        t.git(&["fetch", "-q", "--prune", "origin"]);
        // Behind: upstream has one commit more.
        t.git(&["branch", "lagging", &first]);
        t.git(&["branch", "--set-upstream-to=main", "lagging"]);
        t.git(&["branch", "feature/ünï-code", &first]);
        t.git(&["remote", "set-head", "origin", "main"]);

        let s = list_refs(&t.repo).unwrap();
        assert_eq!(s.head, HeadState::Branch("main".into()));
        let names: Vec<_> = s.branches.iter().map(|b| b.name.as_str()).collect();
        assert_eq!(names, vec!["doomed", "feature/ünï-code", "lagging", "main"]);

        let main = s.head_branch().unwrap();
        assert_eq!(main.name, "main");
        assert_eq!(main.subject, "local only");
        assert_eq!(main.time, 1767225600);
        let up = main.upstream.as_ref().unwrap();
        assert_eq!(up.full_name, "refs/remotes/origin/main");
        assert_eq!(up.short_name, "origin/main");
        assert_eq!(up.remote.as_deref(), Some("origin"));
        assert_eq!(
            main.ahead_behind,
            Some(AheadBehind {
                ahead: 1,
                behind: 0
            })
        );

        let doomed = s.branches.iter().find(|b| b.name == "doomed").unwrap();
        assert!(doomed.upstream_gone);
        assert_eq!(doomed.ahead_behind, None);
        assert!(!doomed.is_head);

        let lagging = s.branches.iter().find(|b| b.name == "lagging").unwrap();
        assert_eq!(lagging.upstream.as_ref().unwrap().remote, None);
        assert_eq!(
            lagging.ahead_behind,
            Some(AheadBehind {
                ahead: 0,
                behind: 1
            })
        );

        let feature = s
            .branches
            .iter()
            .find(|b| b.name == "feature/ünï-code")
            .unwrap();
        assert_eq!(feature.upstream, None);
        assert_eq!(feature.ahead_behind, None);
        assert_eq!(feature.oid.0, first);

        assert_eq!(s.remotes.len(), 1);
        let origin = &s.remotes[0];
        assert_eq!(origin.name, "origin");
        assert_eq!(origin.default_branch.as_deref(), Some("main"));
        assert!(origin.url.is_some(), "url read from config");
        assert_eq!(
            origin
                .branches
                .iter()
                .map(|b| b.short_name())
                .collect::<Vec<_>>(),
            vec!["origin/main"]
        );
        assert_eq!(origin.branches[0].oid.0, first);

        // Pill combining: ahead_behind 0/0 <=> same commit as the upstream.
        assert!(!main.at_upstream());
        assert_eq!(
            s.upstream_of(main).unwrap().full_name,
            "refs/remotes/origin/main"
        );
        assert!(!doomed.at_upstream());
        assert!(s.upstream_of(doomed).is_none());
        assert!(s.upstream_of(lagging).is_none(), "local upstream");
        assert!(!feature.at_upstream());
        t.git(&["push", "-q", "origin", "main"]);
        let s = list_refs(&t.repo).unwrap();
        let main = s.head_branch().unwrap();
        assert!(main.at_upstream());
        assert_eq!(s.upstream_of(main).unwrap().oid, main.oid);
    }

    #[test]
    fn remote_with_slash_and_empty_remote() {
        let t = TestRepo::new();
        t.commit("a", &[("a", "1")]);
        let bare = t.add_bare_origin();
        t.git(&["remote", "add", "team/upstream", bare.to_str().unwrap()]);
        t.git(&["remote", "add", "never-fetched", bare.to_str().unwrap()]);
        t.git(&["push", "-q", "origin", "main:feature/deep/x"]);
        t.git(&["fetch", "-q", "team/upstream"]);
        let s = list_refs(&t.repo).unwrap();
        let names: Vec<_> = s.remotes.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, vec!["never-fetched", "origin", "team/upstream"]);
        let team = &s.remotes[2];
        assert_eq!(team.branches.len(), 1);
        assert_eq!(team.branches[0].remote, "team/upstream");
        assert_eq!(team.branches[0].name, "feature/deep/x");
        assert!(s.remotes[0].branches.is_empty());
    }

    #[test]
    fn tags_detached_and_stashes() {
        let t = TestRepo::new();
        let a = t.commit("a", &[("f.txt", "1\n")]);
        t.git(&["tag", "light", &a]);
        t.git(&["tag", "-a", "v1.0", "-m", "Release one\n\nnotes", &a]);
        let s = list_refs(&t.repo).unwrap();
        assert_eq!(s.tags.len(), 2);
        let light = s.tags.iter().find(|t| t.name == "light").unwrap();
        assert!(!light.annotated);
        assert_eq!(light.target.0, a);
        assert_eq!(light.oid.0, a);
        assert_eq!(light.message, None);
        let v1 = s.tags.iter().find(|t| t.name == "v1.0").unwrap();
        assert!(v1.annotated);
        assert_eq!(v1.target.0, a);
        assert_ne!(v1.oid.0, a);
        assert_eq!(v1.message.as_deref(), Some("Release one"));

        t.write("f.txt", "2\n");
        t.git(&["stash", "push", "-q", "-m", "first"]);
        t.git(&["checkout", "-q", "-b", "other"]);
        t.write("f.txt", "3\n");
        t.git(&["stash", "push", "-q"]);
        t.git(&["checkout", "-q", "--detach", &a]);
        let s = list_refs(&t.repo).unwrap();
        assert_eq!(s.head, HeadState::Detached(Oid(a.clone())));
        assert!(s.branches.iter().all(|b| !b.is_head));
        assert_eq!(s.stashes.len(), 2);
        assert_eq!(s.stashes[0].index, 0);
        assert_eq!(s.stashes[0].selector(), "stash@{0}");
        assert!(
            s.stashes[0].message.starts_with("WIP on other:"),
            "{}",
            s.stashes[0].message
        );
        assert_eq!(s.stashes[0].branch.as_deref(), Some("other"));
        assert_eq!(s.stashes[1].index, 1);
        assert_eq!(s.stashes[1].message, "On main: first");
        assert_eq!(s.stashes[1].branch.as_deref(), Some("main"));
        assert_eq!(s.stashes[1].time, 1767225600);
    }

    #[test]
    fn orphan_branch_is_unborn() {
        let t = TestRepo::new();
        t.commit("a", &[("a", "1")]);
        t.git(&["checkout", "-q", "--orphan", "fresh"]);
        let s = list_refs(&t.repo).unwrap();
        assert_eq!(s.head, HeadState::Unborn("fresh".into()));
        assert_eq!(s.head.branch(), Some("fresh"));
        assert_eq!(s.branches.len(), 1);
        assert!(!s.branches[0].is_head);
    }

    #[test]
    fn submodules_from_index_and_gitmodules() {
        let t = TestRepo::new();
        let sub = TestRepo::new();
        let sub_head = sub.commit("sub", &[("s", "1")]);
        t.commit("a", &[("a", "1")]);
        t.git(&[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "-q",
            sub.path().to_str().unwrap(),
            "libs/my sub",
        ]);
        // A bare gitlink without .gitmodules entry.
        t.git(&[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("160000,{sub_head},vendored"),
        ]);
        let s = list_refs(&t.repo).unwrap();
        assert_eq!(s.submodules.len(), 2);
        let m = s
            .submodules
            .iter()
            .find(|m| m.path == "libs/my sub")
            .unwrap();
        assert_eq!(m.oid.0, sub_head);
        assert_eq!(m.url.as_deref(), Some(sub.path().to_str().unwrap()));
        assert_eq!(m.name.as_deref(), Some("libs/my sub"));
        assert!(m.initialized);
        let v = s.submodules.iter().find(|m| m.path == "vendored").unwrap();
        assert_eq!(v.url, None);
        assert!(!v.initialized);
    }

    #[test]
    fn many_branches_are_fast() {
        let t = TestRepo::new();
        let a = t.commit("a", &[("a", "1")]);
        t.add_bare_origin();
        t.git(&["push", "-q", "origin", "main"]);
        let mut input = String::new();
        for i in 0..400 {
            input.push_str(&format!("create refs/heads/topic/{i:03} {a}\n"));
        }
        crate::testutil::test_env(t.repo.git())
            .args(["update-ref", "--stdin"])
            .stdin(input)
            .run()
            .unwrap();
        let mut cfg = String::new();
        for i in 0..400 {
            cfg.push_str(&format!(
                "[branch \"topic/{i:03}\"]\n\tremote = origin\n\tmerge = refs/heads/main\n"
            ));
        }
        let path = t.repo.git_dir.join("config");
        let mut existing = std::fs::read_to_string(&path).unwrap();
        existing.push_str(&cfg);
        std::fs::write(&path, existing).unwrap();
        let start = std::time::Instant::now();
        let s = list_refs(&t.repo).unwrap();
        assert!(start.elapsed().as_secs_f64() < 5.0);
        assert_eq!(s.branches.len(), 401);
        assert!(
            s.branches
                .iter()
                .filter(|b| b.name.starts_with("topic/"))
                .all(|b| b.ahead_behind == Some(AheadBehind::default()))
        );
    }

    #[test]
    fn folder_tree() {
        let tree = branch_folders(&[
            "main",
            "feature/login",
            "feature/ui/button",
            "fix",
            "feature/api",
            "release/1.0",
            "feature",
        ]);
        assert_eq!(tree.leaf_count(), 7);
        let shape: Vec<String> = tree
            .children
            .iter()
            .map(|c| match c {
                FolderEntry::Folder(f) => format!("dir:{}", f.path),
                FolderEntry::Leaf { full_name, .. } => full_name.clone(),
            })
            .collect();
        assert_eq!(
            shape,
            vec!["main", "dir:feature", "fix", "dir:release", "feature"]
        );
        let FolderEntry::Folder(feature) = &tree.children[1] else {
            panic!()
        };
        assert_eq!(feature.leaf_count(), 3);
        let FolderEntry::Folder(ui) = &feature.children[1] else {
            panic!("{feature:?}")
        };
        assert_eq!(ui.path, "feature/ui");
        assert_eq!(
            ui.children,
            vec![FolderEntry::Leaf {
                name: "button".into(),
                full_name: "feature/ui/button".into()
            }]
        );
        assert_eq!(branch_folders::<&str>(&[]), BranchFolder::default());
    }

    #[test]
    fn track_parsing() {
        assert_eq!(
            parse_track(""),
            AheadBehind {
                ahead: 0,
                behind: 0
            }
        );
        assert_eq!(
            parse_track("ahead 3"),
            AheadBehind {
                ahead: 3,
                behind: 0
            }
        );
        assert_eq!(
            parse_track("behind 2"),
            AheadBehind {
                ahead: 0,
                behind: 2
            }
        );
        assert_eq!(
            parse_track("ahead 1, behind 9"),
            AheadBehind {
                ahead: 1,
                behind: 9
            }
        );
        assert_eq!(
            stash_branch("WIP on feat/x: abc msg"),
            Some("feat/x".into())
        );
        assert_eq!(stash_branch("weird"), None);
    }
}
