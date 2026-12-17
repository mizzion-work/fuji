//! Remotes: list/add/remove/rename/set-url, and the network operations
//! (fetch, pull, push, clone) with streamed progress and classified errors.
//!
//! Network commands run with the environment in [`NetOptions`] (normally the
//! askpass variables from `AskpassServer::env`) so credential prompts reach
//! the app instead of a terminal.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fmt;
use std::io::Read;
use std::path::Path;

use crate::cli::Git;
use crate::error::{Error, Result};
use crate::repo::Repo;
use crate::types::Oid;

/// A configured remote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Remote {
    pub name: String,
    /// `remote.<name>.url` (first one if several).
    pub fetch_url: Option<String>,
    /// `remote.<name>.pushurl`, falling back to the fetch url.
    pub push_url: Option<String>,
}

/// Extra environment for network commands (askpass, ssh options...).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NetOptions {
    pub env: Vec<(String, OsString)>,
}

/// One progress update parsed from git's `--progress` output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Progress {
    /// e.g. `Receiving objects`, `Resolving deltas`, `Counting objects`.
    pub phase: String,
    /// Percentage if the line has one (`45%`).
    pub percent: Option<u8>,
    /// The line as printed (without the `remote: ` prefix stripped).
    pub raw: String,
}

/// What kind of network failure happened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NetworkErrorKind {
    /// Bad or missing credentials, denied ssh key.
    AuthFailed,
    /// The remote refused the update; the reason is `non-fast-forward`,
    /// `stale info` (force-with-lease), or the remote's own message.
    Rejected(String),
    /// The current branch has no upstream to pull from / push to.
    NoUpstream,
    /// DNS, connection refused, timeout.
    HostUnreachable,
    /// No such remote name, repository or path.
    RemoteNotFound,
    /// Anything else (conflicts, hooks, local errors).
    Other,
}

/// A failed network operation, with git's stderr for display.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkError {
    pub kind: NetworkErrorKind,
    pub stderr: String,
}

impl NetworkError {
    /// Classifies a failure from git's stderr.
    pub fn from_stderr(stderr: impl Into<String>) -> Self {
        let stderr = stderr.into();
        Self {
            kind: classify_stderr(&stderr),
            stderr,
        }
    }

    pub(crate) fn other(msg: impl Into<String>) -> Self {
        Self {
            kind: NetworkErrorKind::Other,
            stderr: msg.into(),
        }
    }
}

impl fmt::Display for NetworkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let what = match &self.kind {
            NetworkErrorKind::AuthFailed => "authentication failed".to_string(),
            NetworkErrorKind::Rejected(r) => format!("rejected ({r})"),
            NetworkErrorKind::NoUpstream => "no upstream branch".to_string(),
            NetworkErrorKind::HostUnreachable => "host unreachable".to_string(),
            NetworkErrorKind::RemoteNotFound => "remote not found".to_string(),
            NetworkErrorKind::Other => "git failed".to_string(),
        };
        write!(f, "{what}: {}", self.stderr.trim())
    }
}

impl std::error::Error for NetworkError {}

impl From<Error> for NetworkError {
    fn from(e: Error) -> Self {
        match &e {
            Error::Git { stderr, .. } => NetworkError::from_stderr(stderr.clone()),
            _ => NetworkError::other(e.to_string()),
        }
    }
}

impl From<NetworkError> for Error {
    fn from(e: NetworkError) -> Self {
        Error::Git {
            args: "network operation".into(),
            code: None,
            stderr: e.stderr,
            stdout: String::new(),
        }
    }
}

/// Guesses the failure kind from git's stderr.
pub fn classify_stderr(stderr: &str) -> NetworkErrorKind {
    let s = stderr.to_lowercase();
    let has = |needles: &[&str]| needles.iter().any(|n| s.contains(n));
    if has(&[
        "has no upstream branch",
        "no tracking information",
        "no upstream configured",
    ]) {
        return NetworkErrorKind::NoUpstream;
    }
    if has(&["stale info"]) {
        return NetworkErrorKind::Rejected("stale info".into());
    }
    if has(&[
        "non-fast-forward",
        "(fetch first)",
        "not possible to fast-forward",
        "updates were rejected",
    ]) {
        return NetworkErrorKind::Rejected("non-fast-forward".into());
    }
    if let Some(i) = s.find("[remote rejected]") {
        let rest = &stderr[i..];
        let reason = rest
            .find('(')
            .and_then(|a| {
                rest[a + 1..]
                    .find(')')
                    .map(|b| rest[a + 1..a + 1 + b].to_string())
            })
            .unwrap_or_else(|| "remote rejected".into());
        return NetworkErrorKind::Rejected(reason);
    }
    if has(&["[rejected]"]) {
        return NetworkErrorKind::Rejected("rejected".into());
    }
    if has(&[
        "authentication failed",
        "permission denied (publickey",
        "permission denied, please try again",
        "could not read username",
        "could not read password",
        "invalid username or password",
        "http basic: access denied",
        "terminal prompts disabled",
        "host key verification failed",
        "the requested url returned error: 401",
        "the requested url returned error: 403",
    ]) {
        return NetworkErrorKind::AuthFailed;
    }
    if has(&[
        "does not appear to be a git repository",
        "repository not found",
        "no such remote",
        "not found\n",
        "the requested url returned error: 404",
        "couldn't find remote ref",
    ]) || (s.contains("fatal: repository '")
        && (s.contains("not found") || s.contains("does not exist")))
    {
        return NetworkErrorKind::RemoteNotFound;
    }
    if has(&[
        "could not resolve host",
        "could not resolve hostname",
        "connection refused",
        "connection timed out",
        "operation timed out",
        "network is unreachable",
        "no route to host",
        "failed to connect to",
        "connection reset",
        "temporary failure in name resolution",
    ]) {
        return NetworkErrorKind::HostUnreachable;
    }
    NetworkErrorKind::Other
}

/// Parses one progress segment (`Receiving objects:  45% (9/20), 1 MiB`).
/// Returns `None` for lines that are not progress (e.g. `From url`).
pub fn parse_progress(line: &str) -> Option<Progress> {
    let raw = line.trim_end();
    let body = raw.trim_start();
    let body = body
        .strip_prefix("remote:")
        .map(str::trim_start)
        .unwrap_or(body);
    let (phase, rest) = body.split_once(": ")?;
    let rest = rest.trim_start();
    if phase.is_empty() || !rest.starts_with(|c: char| c.is_ascii_digit()) {
        return None;
    }
    if !phase
        .chars()
        .all(|c| c.is_alphanumeric() || c == ' ' || c == '-')
    {
        return None;
    }
    let percent = rest
        .split_once('%')
        .and_then(|(n, _)| n.trim().parse::<u8>().ok())
        .filter(|p| *p <= 100);
    Some(Progress {
        phase: phase.to_string(),
        percent,
        raw: raw.to_string(),
    })
}

/// Runs a network command, streaming stderr progress to `progress`.
/// Returns stdout on success.
pub(crate) fn run_net(
    g: Git<'_>,
    net: &NetOptions,
    progress: &mut dyn FnMut(Progress),
) -> Result<Vec<u8>, NetworkError> {
    let mut g = g.env("GIT_EDITOR", "true");
    for (k, v) in &net.env {
        g = g.env(k.clone(), v);
    }
    let mut child = g.spawn().map_err(|e| NetworkError::other(e.to_string()))?;
    let mut stdout = child.stdout.take().expect("piped stdout");
    let out_thread = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout.read_to_end(&mut buf);
        buf
    });
    let mut stderr = child.stderr.take().expect("piped stderr");
    let mut pending: Vec<u8> = Vec::new();
    let mut kept = String::new();
    let mut chunk = [0u8; 4096];
    let mut handle = |seg: &[u8], final_line: bool, kept: &mut String| {
        let text = String::from_utf8_lossy(seg);
        if text.trim().is_empty() {
            return;
        }
        if let Some(p) = parse_progress(&text) {
            progress(p);
        }
        // Keep only lines that were not overwritten by `\r` updates.
        if final_line {
            kept.push_str(&text);
            kept.push('\n');
        }
    };
    loop {
        let n = match stderr.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        };
        pending.extend_from_slice(&chunk[..n]);
        while let Some(pos) = pending.iter().position(|&b| b == b'\r' || b == b'\n') {
            let sep = pending[pos];
            let seg: Vec<u8> = pending.drain(..=pos).collect();
            handle(&seg[..seg.len() - 1], sep == b'\n', &mut kept);
        }
    }
    if !pending.is_empty() {
        handle(&pending, true, &mut kept);
    }
    let status = child
        .wait()
        .map_err(|e| NetworkError::other(e.to_string()))?;
    let out = out_thread.join().unwrap_or_default();
    if status.success() {
        Ok(out)
    } else {
        Err(NetworkError::from_stderr(kept))
    }
}

// ---------------------------------------------------------------- remotes

/// Lists configured remotes in `git remote` order.
pub fn list_remotes(repo: &Repo) -> Result<Vec<Remote>> {
    let names = repo.read().arg("remote").run()?;
    let cfg = repo
        .read()
        .args([
            "config",
            "-z",
            "--get-regexp",
            r"^remote\..*\.(url|pushurl)$",
        ])
        .output()?;
    // key\nvalue\0 ; a missing match exits 1 with empty output.
    let mut first: BTreeMap<String, String> = BTreeMap::new();
    for entry in crate::cli::split_nul(&String::from_utf8_lossy(&cfg.stdout)) {
        let (k, v) = entry.split_once('\n').unwrap_or((entry, ""));
        first.entry(k.to_string()).or_insert_with(|| v.to_string());
    }
    Ok(names
        .lines()
        .filter(|n| !n.is_empty())
        .map(|name| {
            let fetch_url = first.get(&format!("remote.{name}.url")).cloned();
            let push_url = first
                .get(&format!("remote.{name}.pushurl"))
                .cloned()
                .or_else(|| fetch_url.clone());
            Remote {
                name: name.to_string(),
                fetch_url,
                push_url,
            }
        })
        .collect())
}

/// `git remote add <name> <url>`.
pub fn add_remote(repo: &Repo, name: &str, url: &str) -> Result<()> {
    repo.git().args(["remote", "add", "--", name, url]).run()?;
    Ok(())
}

/// `git remote remove <name>` (also deletes its remote-tracking refs).
pub fn remove_remote(repo: &Repo, name: &str) -> Result<()> {
    repo.git().args(["remote", "remove", "--", name]).run()?;
    Ok(())
}

/// `git remote rename <old> <new>` (moves remote-tracking refs and upstreams).
pub fn rename_remote(repo: &Repo, old: &str, new: &str) -> Result<()> {
    repo.git()
        .args(["remote", "rename", "--", old, new])
        .run()?;
    Ok(())
}

/// Sets the fetch url, or the push url when `push` is true.
pub fn set_remote_url(repo: &Repo, name: &str, url: &str, push: bool) -> Result<()> {
    let mut g = repo.git().args(["remote", "set-url"]);
    if push {
        g = g.arg("--push");
    }
    g.args(["--", name, url]).run()?;
    Ok(())
}

// ---------------------------------------------------------------- fetch

/// Options for [`fetch`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FetchOptions {
    /// Remote to fetch; `None` fetches all remotes (`--all`).
    pub remote: Option<String>,
    /// Delete remote-tracking refs that no longer exist on the remote.
    pub prune: bool,
    /// Also fetch all tags (`--tags`).
    pub tags: bool,
}

/// `git fetch` with progress.
pub fn fetch(
    repo: &Repo,
    opts: &FetchOptions,
    net: &NetOptions,
    progress: &mut dyn FnMut(Progress),
) -> Result<(), NetworkError> {
    let mut g = repo.git().args(["fetch", "--progress"]);
    if opts.prune {
        g = g.arg("--prune");
    }
    if opts.tags {
        g = g.arg("--tags");
    }
    g = match &opts.remote {
        Some(r) => g.arg("--").arg(r),
        None => g.arg("--all"),
    };
    run_net(g, net, progress).map(|_| ())
}

/// A remote-tracking ref that changed during a fetch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefMove {
    /// Full ref name, e.g. `refs/remotes/origin/main`.
    pub name: String,
    /// Value before (None = created).
    pub old: Option<Oid>,
    /// Value after (None = pruned).
    pub new: Option<Oid>,
}

fn remote_refs(repo: &Repo) -> Result<BTreeMap<String, Oid>> {
    let out = repo
        .read()
        .args([
            "for-each-ref",
            "--format=%(objectname) %(refname)",
            "refs/remotes",
        ])
        .run()?;
    // `<remote>/HEAD` only points at another remote branch (git 2.48+
    // creates it on every fetch); its moves would repeat that branch's.
    Ok(out
        .lines()
        .filter_map(|l| l.split_once(' '))
        .filter(|(_, name)| !name.ends_with("/HEAD"))
        .map(|(oid, name)| (name.to_string(), Oid::from(oid)))
        .collect())
}

/// Quiet background fetch of all remotes; returns the remote-tracking refs
/// that moved. Does not touch `FETCH_HEAD`.
pub fn fetch_all_quiet(repo: &Repo, net: &NetOptions) -> Result<Vec<RefMove>, NetworkError> {
    let before = remote_refs(repo)?;
    let g = repo
        .git()
        .args(["fetch", "--all", "--quiet", "--no-write-fetch-head"]);
    run_net(g, net, &mut |_| {})?;
    let after = remote_refs(repo)?;
    let mut moves = Vec::new();
    for (name, old) in &before {
        match after.get(name) {
            Some(new) if new == old => {}
            new => moves.push(RefMove {
                name: name.clone(),
                old: Some(old.clone()),
                new: new.cloned(),
            }),
        }
    }
    for (name, new) in &after {
        if !before.contains_key(name) {
            moves.push(RefMove {
                name: name.clone(),
                old: None,
                new: Some(new.clone()),
            });
        }
    }
    moves.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(moves)
}

// ---------------------------------------------------------------- pull

/// How `pull` integrates the upstream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PullMode {
    /// Only fast-forward; fails with `Rejected("non-fast-forward")` otherwise.
    FfOnly,
    /// Merge (fast-forwarding when possible), no editor.
    Merge,
    /// Rebase local commits onto the upstream.
    Rebase,
}

/// `git pull` of the current branch's upstream. Conflicts leave the repo in
/// the merge/rebase state and return `Other`.
pub fn pull(
    repo: &Repo,
    mode: PullMode,
    net: &NetOptions,
    progress: &mut dyn FnMut(Progress),
) -> Result<(), NetworkError> {
    let mut g = repo
        .git()
        .args(["-c", "core.editor=true", "pull", "--progress"]);
    g = match mode {
        PullMode::FfOnly => g.arg("--ff-only"),
        PullMode::Merge => g.args(["--no-rebase", "--no-edit"]),
        PullMode::Rebase => g.arg("--rebase"),
    };
    run_net(g, net, progress).map(|_| ())
}

// ---------------------------------------------------------------- push

/// Options for [`push`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PushOptions {
    /// Remote to push to; `None` = branch's push remote, upstream remote,
    /// `remote.pushDefault`, `origin`, or the only remote.
    pub remote: Option<String>,
    /// Local branch (short name); `None` = current branch.
    pub local_branch: Option<String>,
    /// Remote branch (short name); `None` = upstream's name on that remote,
    /// else the local name.
    pub remote_branch: Option<String>,
    /// Record the pushed branch as upstream (`-u`).
    pub set_upstream: bool,
    /// Force, but only if the remote branch is still at this oid
    /// (`--force-with-lease=<ref>:<oid>`).
    pub force_with_lease: Option<Oid>,
    /// Also push annotated tags reachable from the pushed commits
    /// (`--follow-tags`).
    pub tags: bool,
    /// Delete the remote branch instead of pushing.
    pub delete: bool,
}

fn resolve_remote(repo: &Repo, branch: Option<&str>) -> Result<Option<String>> {
    if let Some(b) = branch {
        for key in [
            format!("branch.{b}.pushRemote"),
            "remote.pushDefault".to_string(),
            format!("branch.{b}.remote"),
        ] {
            if let Some(r) = repo.config_get(&key)?
                && r != "."
            {
                return Ok(Some(r));
            }
        }
    }
    let remotes = list_remotes(repo)?;
    if remotes.iter().any(|r| r.name == "origin") {
        return Ok(Some("origin".into()));
    }
    Ok(if remotes.len() == 1 {
        Some(remotes[0].name.clone())
    } else {
        None
    })
}

/// `git push` with progress.
pub fn push(
    repo: &Repo,
    opts: &PushOptions,
    net: &NetOptions,
    progress: &mut dyn FnMut(Progress),
) -> Result<(), NetworkError> {
    let local = match &opts.local_branch {
        Some(b) => Some(b.clone()),
        None => repo.head_branch()?,
    };
    let remote = match &opts.remote {
        Some(r) => r.clone(),
        None => resolve_remote(repo, local.as_deref())?.ok_or_else(|| NetworkError {
            kind: NetworkErrorKind::RemoteNotFound,
            stderr: "no remote configured to push to".into(),
        })?,
    };
    let dst = match (&opts.remote_branch, &local) {
        (Some(d), _) => d.clone(),
        (None, Some(l)) => {
            let up_remote = repo.config_get(&format!("branch.{l}.remote"))?;
            let up_merge = repo.config_get(&format!("branch.{l}.merge"))?;
            match (up_remote, up_merge) {
                (Some(r), Some(m)) if r == remote => {
                    m.strip_prefix("refs/heads/").unwrap_or(&m).to_string()
                }
                _ => l.clone(),
            }
        }
        (None, None) => {
            return Err(NetworkError::other(
                "HEAD is detached: choose a branch to push",
            ));
        }
    };
    let mut g = repo.git().args(["push", "--progress"]);
    if opts.set_upstream && !opts.delete {
        g = g.arg("--set-upstream");
    }
    if opts.tags && !opts.delete {
        g = g.arg("--follow-tags");
    }
    if let Some(oid) = &opts.force_with_lease {
        g = g.arg(format!("--force-with-lease=refs/heads/{dst}:{oid}"));
    }
    let refspec = if opts.delete {
        format!(":refs/heads/{dst}")
    } else {
        let src = local
            .ok_or_else(|| NetworkError::other("HEAD is detached: choose a branch to push"))?;
        format!("refs/heads/{src}:refs/heads/{dst}")
    };
    g = g.arg("--").arg(&remote).arg(refspec);
    run_net(g, net, progress).map(|_| ())
}

// ---------------------------------------------------------------- submodules

/// `git submodule add -- <url> [<path>]`: clones `url` into `path` (empty =
/// git's default, the repository name) and stages the new gitlink and
/// `.gitmodules`. Nothing is committed.
pub fn add_submodule(
    repo: &Repo,
    url: &str,
    path: &str,
    net: &NetOptions,
    progress: &mut dyn FnMut(Progress),
) -> Result<(), NetworkError> {
    let mut g = repo.git().args(["submodule", "add", "--"]).arg(url);
    if !path.trim().is_empty() {
        g = g.arg(path.trim());
    }
    run_net(g, net, progress).map(|_| ())
}

// ---------------------------------------------------------------- clone

/// `git clone <url> <dest>` with progress; returns the opened repository.
pub fn clone(
    url: &str,
    dest: &Path,
    net: &NetOptions,
    progress: &mut dyn FnMut(Progress),
) -> Result<Repo, NetworkError> {
    let parent = match dest.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => std::env::current_dir().map_err(|e| NetworkError::other(e.to_string()))?,
    };
    std::fs::create_dir_all(&parent).map_err(|e| NetworkError::other(e.to_string()))?;
    let g = Git::new(&parent)
        .args(["clone", "--progress", "--"])
        .arg(url)
        .arg(dest);
    run_net(g, net, progress)?;
    Ok(Repo::open(dest)?)
}

/// The host of a remote url, for display: `github.com` for
/// `https://github.com/o/r.git`, `git@github.com:o/r.git` and
/// `ssh://git@github.com:22/o/r`. `None` for local paths and `file://`.
pub fn remote_host(url: &str) -> Option<String> {
    let url = url.trim();
    let rest = if let Some((scheme, rest)) = url.split_once("://") {
        if scheme.eq_ignore_ascii_case("file") {
            return None;
        }
        rest
    } else {
        // scp-like `user@host:path`; a `/` before the `:` means a path.
        let (head, _) = url.split_once(':')?;
        if head.contains('/') || head.is_empty() || (head.len() == 1 && cfg!(windows)) {
            return None;
        }
        head
    };
    let authority = rest.split(['/', '?', '#']).next()?;
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let host = if let Some(stripped) = host_port.strip_prefix('[') {
        stripped.split_once(']').map(|(h, _)| h)?
    } else {
        host_port.split(':').next()?
    };
    (!host.is_empty()).then(|| host.to_ascii_lowercase())
}

#[cfg(test)]
mod host_tests {
    use super::remote_host;

    #[test]
    fn hosts_of_urls() {
        let h = |u: &str| remote_host(u);
        assert_eq!(h("https://github.com/o/r.git").as_deref(), Some("github.com"));
        assert_eq!(h("git@github.com:o/r.git").as_deref(), Some("github.com"));
        assert_eq!(h("ssh://git@gitlab.example.com:2222/o/r").as_deref(), Some("gitlab.example.com"));
        assert_eq!(h("https://user:tok@Bitbucket.org/o/r").as_deref(), Some("bitbucket.org"));
        assert_eq!(h("ssh://git@[::1]:22/r").as_deref(), Some("::1"));
        assert_eq!(h("/srv/git/r.git"), None);
        assert_eq!(h("../r.git"), None);
        assert_eq!(h("file:///srv/r.git"), None);
        assert_eq!(h("host:repo").as_deref(), Some("host"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{TestRepo, test_env};
    use std::path::PathBuf;

    fn net() -> NetOptions {
        NetOptions {
            env: vec![
                ("GIT_CONFIG_GLOBAL".into(), "/dev/null".into()),
                ("GIT_CONFIG_NOSYSTEM".into(), "1".into()),
            ],
        }
    }

    fn noop() -> impl FnMut(Progress) {
        |_| {}
    }

    /// `a` with origin = bare, main pushed with upstream; `b` is a second clone.
    struct Setup {
        a: TestRepo,
        bare: PathBuf,
        b: Repo,
    }

    fn setup() -> Setup {
        let a = TestRepo::new();
        a.commit("init", &[("f.txt", "one\n")]);
        let bare = a.add_bare_origin();
        a.git(&["push", "-q", "-u", "origin", "main"]);
        let b = clone_other(&a, &bare, "b");
        Setup { a, bare, b }
    }

    fn clone_other(a: &TestRepo, bare: &Path, name: &str) -> Repo {
        let dest = a.dir.path().join(name);
        test_env(Git::new(a.dir.path()))
            .args(["clone", "-q"])
            .arg(bare)
            .arg(&dest)
            .run()
            .unwrap();
        for (k, v) in [
            ("user.name", "Other"),
            ("user.email", "o@example.com"),
            ("commit.gpgsign", "false"),
        ] {
            Git::new(&dest).args(["config", k, v]).run().unwrap();
        }
        Repo::open(&dest).unwrap()
    }

    fn commit_in(repo: &Repo, file: &str, content: &str, msg: &str) -> String {
        std::fs::write(repo.workdir.join(file), content).unwrap();
        test_env(repo.git()).args(["add", "-A"]).run().unwrap();
        test_env(repo.git())
            .args(["commit", "-qm", msg])
            .run()
            .unwrap();
        repo.read()
            .args(["rev-parse", "HEAD"])
            .run()
            .unwrap()
            .trim()
            .to_string()
    }

    fn rev(repo: &Repo, r: &str) -> String {
        repo.read()
            .args(["rev-parse", r])
            .run()
            .unwrap()
            .trim()
            .to_string()
    }

    #[test]
    fn parses_progress_lines() {
        let p = parse_progress("Receiving objects:  45% (9/20), 1.20 MiB | 2.00 MiB/s").unwrap();
        assert_eq!(p.phase, "Receiving objects");
        assert_eq!(p.percent, Some(45));
        let p = parse_progress("remote: Counting objects: 100% (3/3), done.").unwrap();
        assert_eq!(p.phase, "Counting objects");
        assert_eq!(p.percent, Some(100));
        let p = parse_progress("remote: Enumerating objects: 5, done.").unwrap();
        assert_eq!(p.phase, "Enumerating objects");
        assert_eq!(p.percent, None);
        assert_eq!(parse_progress("From /tmp/origin.git"), None);
        assert_eq!(
            parse_progress(" * [new branch]      main       -> origin/main"),
            None
        );
        assert_eq!(
            parse_progress("fatal: 'x' does not appear to be a git repository"),
            None
        );
    }

    #[test]
    fn classifies_stderr_samples() {
        use NetworkErrorKind::*;
        assert_eq!(
            classify_stderr(
                "remote: Invalid username or password.\nfatal: Authentication failed for 'https://github.com/a/b.git/'"
            ),
            AuthFailed
        );
        assert_eq!(
            classify_stderr(
                "git@github.com: Permission denied (publickey).\nfatal: Could not read from remote repository."
            ),
            AuthFailed
        );
        assert_eq!(
            classify_stderr(
                "fatal: could not read Username for 'https://github.com': terminal prompts disabled"
            ),
            AuthFailed
        );
        assert_eq!(
            classify_stderr(
                "ssh: Could not resolve hostname nope: nodename nor servname provided\nfatal: Could not read from remote repository."
            ),
            HostUnreachable
        );
        assert_eq!(
            classify_stderr(
                "fatal: unable to access 'https://x/': Failed to connect to x port 443: Connection refused"
            ),
            HostUnreachable
        );
        assert_eq!(
            classify_stderr(
                "remote: Repository not found.\nfatal: repository 'https://github.com/a/b.git/' not found"
            ),
            RemoteNotFound
        );
        assert_eq!(
            classify_stderr("fatal: The current branch topic has no upstream branch."),
            NoUpstream
        );
        assert_eq!(
            classify_stderr(
                " ! [remote rejected] main -> main (pre-receive hook declined)\nerror: failed to push"
            ),
            Rejected("pre-receive hook declined".into())
        );
        assert_eq!(
            classify_stderr(" ! [rejected]        main -> main (stale info)"),
            Rejected("stale info".into())
        );
        assert_eq!(
            classify_stderr("CONFLICT (content): Merge conflict in f.txt"),
            Other
        );
    }

    #[test]
    fn manages_remotes() {
        let t = TestRepo::new();
        assert!(list_remotes(&t.repo).unwrap().is_empty());
        add_remote(&t.repo, "origin", "https://example.com/a.git").unwrap();
        add_remote(&t.repo, "up.stream", "/srv/repo with space.git").unwrap();
        let r = list_remotes(&t.repo).unwrap();
        assert_eq!(r.len(), 2);
        assert_eq!(r[0].name, "origin");
        assert_eq!(r[0].fetch_url.as_deref(), Some("https://example.com/a.git"));
        assert_eq!(r[0].push_url.as_deref(), Some("https://example.com/a.git"));
        assert_eq!(r[1].name, "up.stream");
        assert_eq!(r[1].fetch_url.as_deref(), Some("/srv/repo with space.git"));

        set_remote_url(&t.repo, "origin", "git@example.com:a.git", true).unwrap();
        set_remote_url(&t.repo, "origin", "https://example.com/b.git", false).unwrap();
        let o = list_remotes(&t.repo)
            .unwrap()
            .into_iter()
            .find(|r| r.name == "origin")
            .unwrap();
        assert_eq!(o.fetch_url.as_deref(), Some("https://example.com/b.git"));
        assert_eq!(o.push_url.as_deref(), Some("git@example.com:a.git"));

        rename_remote(&t.repo, "up.stream", "upstream").unwrap();
        remove_remote(&t.repo, "origin").unwrap();
        let names: Vec<_> = list_remotes(&t.repo)
            .unwrap()
            .into_iter()
            .map(|r| r.name)
            .collect();
        assert_eq!(names, vec!["upstream"]);
        assert!(remove_remote(&t.repo, "nope").is_err());
        assert!(add_remote(&t.repo, "upstream", "x").is_err());
    }

    #[test]
    fn fetch_new_commits_and_quiet_fetch_reports_moves() {
        let s = setup();
        let new = commit_in(&s.b, "g.txt", "x", "from b");
        test_env(s.b.git())
            .args(["push", "-q", "origin", "main"])
            .run()
            .unwrap();

        let mut phases = Vec::new();
        fetch(
            &s.a.repo,
            &FetchOptions {
                remote: Some("origin".into()),
                ..Default::default()
            },
            &net(),
            &mut |p| phases.push(p.phase),
        )
        .unwrap();
        assert_eq!(rev(&s.a.repo, "refs/remotes/origin/main"), new);
        assert!(phases.iter().any(|p| p == "Counting objects"), "{phases:?}");

        // Nothing new: no moves. Then a new branch and a new commit.
        assert_eq!(fetch_all_quiet(&s.a.repo, &net()).unwrap(), vec![]);
        let newer = commit_in(&s.b, "g.txt", "y", "again");
        test_env(s.b.git())
            .args(["push", "-q", "origin", "main", "main:topic"])
            .run()
            .unwrap();
        let moves = fetch_all_quiet(&s.a.repo, &net()).unwrap();
        assert_eq!(
            moves,
            vec![
                RefMove {
                    name: "refs/remotes/origin/main".into(),
                    old: Some(Oid(new.clone())),
                    new: Some(Oid(newer.clone()))
                },
                RefMove {
                    name: "refs/remotes/origin/topic".into(),
                    old: None,
                    new: Some(Oid(newer.clone()))
                },
            ]
        );
        assert!(
            !s.a.repo.git_dir.join("FETCH_HEAD").exists() || {
                // FETCH_HEAD may exist from the explicit fetch above; it must not name topic.
                !std::fs::read_to_string(s.a.repo.git_dir.join("FETCH_HEAD"))
                    .unwrap()
                    .contains("topic")
            }
        );

        // Prune: delete topic on the remote, fetch with prune.
        test_env(s.b.git())
            .args(["push", "-q", "origin", "--delete", "topic"])
            .run()
            .unwrap();
        fetch(
            &s.a.repo,
            &FetchOptions {
                remote: None,
                prune: true,
                tags: true,
            },
            &net(),
            &mut noop(),
        )
        .unwrap();
        assert!(
            s.a.repo
                .rev_parse("refs/remotes/origin/topic")
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn fetch_unknown_remote_is_not_found() {
        let s = setup();
        let e = fetch(
            &s.a.repo,
            &FetchOptions {
                remote: Some("nope".into()),
                ..Default::default()
            },
            &net(),
            &mut noop(),
        )
        .unwrap_err();
        assert_eq!(e.kind, NetworkErrorKind::RemoteNotFound, "{e}");
        add_remote(
            &s.a.repo,
            "gone",
            s.a.dir.path().join("missing.git").to_str().unwrap(),
        )
        .unwrap();
        let e = fetch(
            &s.a.repo,
            &FetchOptions {
                remote: Some("gone".into()),
                ..Default::default()
            },
            &net(),
            &mut noop(),
        )
        .unwrap_err();
        assert_eq!(e.kind, NetworkErrorKind::RemoteNotFound, "{e}");
        let _ = &s.bare;
    }

    #[test]
    fn pull_ff_only_then_diverged_merge() {
        let s = setup();
        let theirs = commit_in(&s.b, "g.txt", "x", "b1");
        test_env(s.b.git()).args(["push", "-q"]).run().unwrap();
        pull(&s.a.repo, PullMode::FfOnly, &net(), &mut noop()).unwrap();
        assert_eq!(rev(&s.a.repo, "HEAD"), theirs);

        // Diverge.
        let theirs2 = commit_in(&s.b, "g.txt", "y", "b2");
        test_env(s.b.git()).args(["push", "-q"]).run().unwrap();
        let ours = s.a.commit("a1", &[("h.txt", "mine")]);
        let e = pull(&s.a.repo, PullMode::FfOnly, &net(), &mut noop()).unwrap_err();
        assert_eq!(
            e.kind,
            NetworkErrorKind::Rejected("non-fast-forward".into()),
            "{e}"
        );
        assert_eq!(rev(&s.a.repo, "HEAD"), ours);

        pull(&s.a.repo, PullMode::Merge, &net(), &mut noop()).unwrap();
        let parents = s.a.git(&["rev-list", "--parents", "-n1", "HEAD"]);
        assert_eq!(
            parents.split_whitespace().skip(1).collect::<Vec<_>>(),
            vec![ours.as_str(), theirs2.as_str()]
        );
        assert_eq!(s.a.read("g.txt"), "y");
    }

    #[test]
    fn pull_rebase_linearises() {
        let s = setup();
        let theirs = commit_in(&s.b, "g.txt", "x", "b1");
        test_env(s.b.git()).args(["push", "-q"]).run().unwrap();
        s.a.commit("a1", &[("h.txt", "mine")]);
        pull(&s.a.repo, PullMode::Rebase, &net(), &mut noop()).unwrap();
        assert_eq!(rev(&s.a.repo, "HEAD^"), theirs);
        assert_eq!(s.a.git(&["log", "-1", "--format=%s"]).trim(), "a1");
        assert_eq!(s.a.read("h.txt"), "mine");
        assert_eq!(s.a.read("g.txt"), "x");
    }

    #[test]
    fn pull_without_upstream() {
        let s = setup();
        s.a.git(&["switch", "-q", "-c", "topic"]);
        let e = pull(&s.a.repo, PullMode::Merge, &net(), &mut noop()).unwrap_err();
        assert_eq!(e.kind, NetworkErrorKind::NoUpstream, "{e}");
    }

    #[test]
    fn push_sets_upstream_and_follows_tags() {
        let s = setup();
        s.a.git(&["switch", "-q", "-c", "feature"]);
        let c = s.a.commit("feat", &[("feat.txt", "1")]);
        s.a.git(&["tag", "-a", "v1", "-m", "v1"]);
        let mut got = Vec::new();
        push(
            &s.a.repo,
            &PushOptions {
                set_upstream: true,
                tags: true,
                ..Default::default()
            },
            &net(),
            &mut |p| got.push(p),
        )
        .unwrap();
        let bare_rev = Git::read(&s.bare)
            .args(["rev-parse", "refs/heads/feature"])
            .run()
            .unwrap();
        assert_eq!(bare_rev.trim(), c);
        assert!(
            Git::read(&s.bare)
                .args(["rev-parse", "--verify", "refs/tags/v1"])
                .run()
                .is_ok()
        );
        assert_eq!(
            s.a.repo
                .config_get("branch.feature.remote")
                .unwrap()
                .as_deref(),
            Some("origin")
        );
        assert_eq!(
            s.a.repo
                .config_get("branch.feature.merge")
                .unwrap()
                .as_deref(),
            Some("refs/heads/feature")
        );
        assert!(got.iter().any(|p| p.phase == "Writing objects"), "{got:?}");

        // Push a non-current branch under another remote name.
        s.a.git(&["branch", "side", "main"]);
        push(
            &s.a.repo,
            &PushOptions {
                remote: Some("origin".into()),
                local_branch: Some("side".into()),
                remote_branch: Some("renamed/side".into()),
                ..Default::default()
            },
            &net(),
            &mut noop(),
        )
        .unwrap();
        assert!(
            Git::read(&s.bare)
                .args(["rev-parse", "--verify", "refs/heads/renamed/side"])
                .run()
                .is_ok()
        );
    }

    #[test]
    fn rejected_push_and_force_with_lease() {
        let s = setup();
        let base = rev(&s.a.repo, "HEAD");
        let theirs = commit_in(&s.b, "g.txt", "x", "b1");
        test_env(s.b.git()).args(["push", "-q"]).run().unwrap();
        s.a.commit("a1", &[("h.txt", "mine")]);

        let e = push(&s.a.repo, &PushOptions::default(), &net(), &mut noop()).unwrap_err();
        assert_eq!(
            e.kind,
            NetworkErrorKind::Rejected("non-fast-forward".into()),
            "{e}"
        );

        // Stale lease: we think the remote is still at `base`.
        let e = push(
            &s.a.repo,
            &PushOptions {
                force_with_lease: Some(Oid(base.clone())),
                ..Default::default()
            },
            &net(),
            &mut noop(),
        )
        .unwrap_err();
        assert_eq!(
            e.kind,
            NetworkErrorKind::Rejected("stale info".into()),
            "{e}"
        );
        let on_remote = Git::read(&s.bare)
            .args(["rev-parse", "main"])
            .run()
            .unwrap();
        assert_eq!(on_remote.trim(), theirs);

        // Correct lease wins.
        push(
            &s.a.repo,
            &PushOptions {
                force_with_lease: Some(Oid(theirs.clone())),
                ..Default::default()
            },
            &net(),
            &mut noop(),
        )
        .unwrap();
        let on_remote = Git::read(&s.bare)
            .args(["rev-parse", "main"])
            .run()
            .unwrap();
        assert_eq!(on_remote.trim(), rev(&s.a.repo, "HEAD"));
    }

    #[test]
    fn deletes_remote_branch() {
        let s = setup();
        s.a.git(&["push", "-q", "origin", "main:doomed"]);
        assert!(
            Git::read(&s.bare)
                .args(["rev-parse", "--verify", "doomed"])
                .run()
                .is_ok()
        );
        push(
            &s.a.repo,
            &PushOptions {
                remote_branch: Some("doomed".into()),
                delete: true,
                ..Default::default()
            },
            &net(),
            &mut noop(),
        )
        .unwrap();
        assert!(
            Git::read(&s.bare)
                .args(["rev-parse", "--verify", "doomed"])
                .run()
                .is_err()
        );
    }

    #[test]
    fn adds_a_submodule_and_stages_it() {
        let s = setup();
        // Local paths as submodule urls need protocol.file.allow (git 2.38+).
        let mut net = net();
        net.env.extend([
            ("GIT_CONFIG_COUNT".into(), "1".into()),
            ("GIT_CONFIG_KEY_0".into(), "protocol.file.allow".into()),
            ("GIT_CONFIG_VALUE_0".into(), "always".into()),
        ]);
        let url = format!("file://{}", s.bare.display());
        add_submodule(&s.b, &url, "libs/dep", &net, &mut noop()).unwrap();
        assert!(s.b.workdir.join("libs/dep/f.txt").is_file());
        let gitmodules = std::fs::read_to_string(s.b.workdir.join(".gitmodules")).unwrap();
        assert!(gitmodules.contains("path = libs/dep"), "{gitmodules}");
        let staged =
            s.b.read()
                .args(["diff", "--cached", "--name-only"])
                .run()
                .unwrap();
        assert!(
            staged.contains("libs/dep") && staged.contains(".gitmodules"),
            "{staged}"
        );
        let subs = crate::refs::list_submodules(&s.b).unwrap();
        assert_eq!(subs.len(), 1);
        assert!(subs[0].initialized);

        // A path that is already taken fails without touching the index.
        let err = add_submodule(&s.b, &url, "f.txt", &net, &mut noop()).unwrap_err();
        assert!(!err.to_string().is_empty());
    }

    #[test]
    fn clone_reports_progress() {
        let s = setup();
        for i in 0..20 {
            commit_in(
                &s.b,
                &format!("n{i}.txt"),
                &"z".repeat(1000 + i),
                &format!("c{i}"),
            );
        }
        test_env(s.b.git()).args(["push", "-q"]).run().unwrap();
        let dest = s.a.dir.path().join("nested/clone dest ü");
        let url = format!("file://{}", s.bare.display());
        let mut got = Vec::new();
        let repo = clone(&url, &dest, &net(), &mut |p| got.push(p)).unwrap();
        assert_eq!(rev(&repo, "HEAD"), rev(&s.b, "HEAD"));
        assert!(
            got.iter()
                .any(|p| p.phase == "Receiving objects" && p.percent == Some(100)),
            "{got:?}"
        );
        assert!(got.iter().all(|p| !p.phase.is_empty()));

        let e = clone(&url, &dest, &net(), &mut noop()).unwrap_err();
        assert_eq!(e.kind, NetworkErrorKind::Other, "destination exists: {e}");
        let e = clone(
            "/definitely/not/here.git",
            &s.a.dir.path().join("x"),
            &net(),
            &mut noop(),
        )
        .unwrap_err();
        assert_eq!(e.kind, NetworkErrorKind::RemoteNotFound, "{e}");
    }
}
