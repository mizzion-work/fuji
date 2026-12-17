//! Git LFS through the `git lfs` command: tracked patterns, which files are
//! LFS objects and whether their content is here, fetch / pull, locks.
//!
//! Patterns are read from `.gitattributes` directly, so a repository shows
//! as an LFS repository even when git-lfs isn't installed; everything else
//! needs `git-lfs` ([`version`] says whether it can run).

use std::path::Path;

use serde::Deserialize;

use crate::cli::Git;
use crate::error::{Error, Result};
use crate::remote::{NetOptions, NetworkError, Progress, run_net};
use crate::repo::Repo;

/// `git lfs version` → `3.4.1`, or `None` when git-lfs can't run.
pub fn version() -> Option<String> {
    let dir = std::env::temp_dir();
    let out = Git::read(&dir)
        .with_tool_path()
        .args(["lfs", "version"])
        .output()
        .ok()?;
    if !out.success() {
        return None;
    }
    parse_version(&out.stdout_str())
}

fn parse_version(s: &str) -> Option<String> {
    let first = s.lines().next()?.trim();
    let v = first.strip_prefix("git-lfs/")?;
    Some(v.split_whitespace().next().unwrap_or(v).to_string())
}

/// One `filter=lfs` line of a `.gitattributes` file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Track {
    /// The pattern as written (relative to the attributes file's folder).
    pub pattern: String,
    /// Repo-relative path of the `.gitattributes` file.
    pub source: String,
    /// `lockable`: files are read-only until you lock them.
    pub lockable: bool,
}

impl Track {
    /// The pattern as git lfs shows it: prefixed with its folder when the
    /// attributes file isn't at the top.
    pub fn display(&self) -> String {
        match self.source.strip_suffix(".gitattributes") {
            Some(dir) if !dir.is_empty() => format!("{dir}{}", self.pattern),
            _ => self.pattern.clone(),
        }
    }
}

/// Parses the LFS lines of one attributes file.
pub fn parse_attributes(text: &str, source: &str) -> Vec<Track> {
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (pattern, rest) = if let Some(q) = line.strip_prefix('"') {
            match q.find('"') {
                Some(end) => (q[..end].to_string(), &q[end + 1..]),
                None => continue,
            }
        } else {
            match line.split_once(char::is_whitespace) {
                Some((p, r)) => (p.to_string(), r),
                None => continue,
            }
        };
        let attrs: Vec<&str> = rest.split_whitespace().collect();
        if !attrs.contains(&"filter=lfs") {
            continue;
        }
        out.push(Track {
            pattern,
            source: source.to_string(),
            lockable: attrs.contains(&"lockable"),
        });
    }
    out
}

/// Every `filter=lfs` pattern in the worktree's `.gitattributes` files
/// (the top one first). Needs no git-lfs.
pub fn tracked(repo: &Repo) -> Result<Vec<Track>> {
    let out = repo
        .read()
        .args([
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
            "--",
            "*.gitattributes",
        ])
        .run()?;
    let mut files: Vec<String> = crate::cli::split_nul(&out)
        .filter(|p| *p == ".gitattributes" || p.ends_with("/.gitattributes"))
        .map(str::to_string)
        .collect();
    files.sort_by_key(|p| (p.matches('/').count(), p.clone()));
    files.dedup();
    let mut tracks = Vec::new();
    for f in files {
        if let Ok(text) = std::fs::read_to_string(repo.workdir.join(&f)) {
            tracks.extend(parse_attributes(&text, &f));
        }
    }
    Ok(tracks)
}

/// Whether the repository uses LFS: it tracks a pattern or has LFS objects.
pub fn is_lfs_repo(repo: &Repo, tracked: &[Track]) -> bool {
    !tracked.is_empty() || repo.common_dir.join("lfs").is_dir()
}

/// Whether git is set up to run the LFS filters (`git lfs install`). Without
/// them, checkouts keep pointer files instead of content.
pub fn filters_installed(repo: &Repo) -> bool {
    repo.read()
        .args(["config", "--get", "filter.lfs.process"])
        .output()
        .is_ok_and(|o| o.success())
        || repo
            .read()
            .args(["config", "--get", "filter.lfs.smudge"])
            .output()
            .is_ok_and(|o| o.success())
}

/// `git lfs install --local`: filters and hooks for this repository only.
pub fn install_local(repo: &Repo) -> Result<()> {
    lfs(repo).args(["install", "--local"]).run()?;
    Ok(())
}

fn lfs(repo: &Repo) -> Git<'_> {
    repo.git().with_tool_path().arg("lfs")
}

/// One LFS file in the current checkout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LfsFile {
    pub path: String,
    /// sha256 of the content.
    pub oid: String,
    /// Content size in bytes, when git-lfs reports it exactly.
    pub size: Option<u64>,
    /// Whether the content is in the local LFS store.
    pub downloaded: bool,
    /// Whether the working tree has the content (not the pointer text).
    pub checked_out: bool,
}

impl LfsFile {
    /// The working tree still holds the small pointer file.
    pub fn is_pointer(&self) -> bool {
        !self.checked_out
    }
}

#[derive(Deserialize)]
struct LsJson {
    #[serde(default)]
    files: Option<Vec<LsJsonFile>>,
}

#[derive(Deserialize)]
struct LsJsonFile {
    name: String,
    #[serde(default)]
    size: Option<u64>,
    #[serde(default)]
    checkout: bool,
    #[serde(default)]
    downloaded: bool,
    #[serde(default)]
    oid: String,
}

/// LFS files at HEAD (`git lfs ls-files`).
pub fn files(repo: &Repo) -> Result<Vec<LfsFile>> {
    let out = lfs(repo).args(["ls-files", "--json"]).output()?;
    if out.success()
        && let Ok(parsed) = serde_json::from_slice::<LsJson>(&out.stdout)
    {
        return Ok(parsed
            .files
            .unwrap_or_default()
            .into_iter()
            .map(|f| LfsFile {
                path: f.name,
                oid: f.oid,
                size: f.size,
                downloaded: f.downloaded || f.checkout,
                checked_out: f.checkout,
            })
            .collect());
    }
    // git-lfs before 3.2 has no --json.
    let text = lfs(repo).args(["ls-files", "--long"]).run()?;
    Ok(parse_ls_long(&text))
}

/// `<oid> <*|-> <path>` lines: `*` content checked out, `-` pointer only.
pub fn parse_ls_long(text: &str) -> Vec<LfsFile> {
    text.lines()
        .filter_map(|l| {
            let (oid, rest) = l.split_once(' ')?;
            let (mark, path) = rest.split_once(' ')?;
            let here = mark == "*";
            Some(LfsFile {
                path: path.to_string(),
                oid: oid.to_string(),
                size: None,
                downloaded: here,
                checked_out: here,
            })
        })
        .collect()
}

/// A file lock on the LFS server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lock {
    pub id: String,
    pub path: String,
    pub owner: String,
    /// RFC 3339.
    pub locked_at: String,
    /// Some(true) = yours, Some(false) = someone else's, None = unknown
    /// (the server can't tell).
    pub ours: Option<bool>,
}

#[derive(Deserialize)]
struct LockJson {
    #[serde(default)]
    id: String,
    path: String,
    #[serde(default)]
    owner: Option<OwnerJson>,
    #[serde(default)]
    locked_at: String,
}

#[derive(Deserialize)]
struct OwnerJson {
    #[serde(default)]
    name: String,
}

#[derive(Deserialize)]
struct VerifyJson {
    #[serde(default)]
    ours: Vec<LockJson>,
    #[serde(default)]
    theirs: Vec<LockJson>,
}

impl LockJson {
    fn into_lock(self, ours: Option<bool>) -> Lock {
        Lock {
            id: self.id,
            path: self.path,
            owner: self.owner.map(|o| o.name).unwrap_or_default(),
            locked_at: self.locked_at,
            ours,
        }
    }
}

/// Parses `git lfs locks --json`, with or without `--verify`.
pub fn parse_locks(json: &[u8]) -> Result<Vec<Lock>> {
    if let Ok(v) = serde_json::from_slice::<VerifyJson>(json)
        && json.trim_ascii_start().starts_with(b"{")
    {
        let mut out: Vec<Lock> = v
            .ours
            .into_iter()
            .map(|l| l.into_lock(Some(true)))
            .collect();
        out.extend(v.theirs.into_iter().map(|l| l.into_lock(Some(false))));
        out.sort_by(|a, b| a.path.cmp(&b.path));
        return Ok(out);
    }
    let list: Vec<LockJson> =
        serde_json::from_slice(json).map_err(|e| Error::Parse(format!("lfs locks: {e}")))?;
    let mut out: Vec<Lock> = list.into_iter().map(|l| l.into_lock(None)).collect();
    out.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(out)
}

fn net_lfs<'a>(repo: &'a Repo) -> Git<'a> {
    lfs(repo)
}

/// Locks on the server. Asks it which are yours (`--verify`); servers that
/// can't answer get a plain list.
pub fn locks(repo: &Repo, net: &NetOptions) -> Result<Vec<Lock>, NetworkError> {
    let verified = run_net(
        net_lfs(repo).args(["locks", "--verify", "--json"]),
        net,
        &mut |_| {},
    );
    let out = match verified {
        Ok(out) => out,
        Err(_) => run_net(net_lfs(repo).args(["locks", "--json"]), net, &mut |_| {})?,
    };
    parse_locks(&out).map_err(|e| NetworkError::other(e.to_string()))
}

/// `git lfs lock <path>`.
pub fn lock(repo: &Repo, net: &NetOptions, path: &str) -> Result<Lock, NetworkError> {
    let out = run_net(
        net_lfs(repo).args(["lock", "--json", "--"]).arg(path),
        net,
        &mut |_| {},
    )?;
    let l: LockJson =
        serde_json::from_slice(&out).map_err(|e| NetworkError::other(format!("lfs lock: {e}")))?;
    Ok(l.into_lock(Some(true)))
}

/// `git lfs unlock <path>` (`--force` removes someone else's lock).
pub fn unlock(repo: &Repo, net: &NetOptions, path: &str, force: bool) -> Result<(), NetworkError> {
    let mut g = net_lfs(repo).arg("unlock");
    if force {
        g = g.arg("--force");
    }
    run_net(g.arg("--").arg(path), net, &mut |_| {}).map(|_| ())
}

/// `git lfs fetch`: downloads the objects of the current checkout into the
/// local store without touching the working tree.
pub fn fetch(
    repo: &Repo,
    net: &NetOptions,
    progress: &mut dyn FnMut(Progress),
) -> Result<(), NetworkError> {
    run_net(net_lfs(repo).arg("fetch"), net, progress).map(|_| ())
}

/// `git lfs pull`: fetch, then replace pointer files with their content.
/// `include` limits it to these paths (empty = everything).
pub fn pull(
    repo: &Repo,
    net: &NetOptions,
    include: &[String],
    progress: &mut dyn FnMut(Progress),
) -> Result<(), NetworkError> {
    let mut g = net_lfs(repo).arg("pull");
    if !include.is_empty() {
        g = g.arg(format!("--include={}", include_list(include)));
        g = g.arg("--exclude=");
    }
    run_net(g, net, progress).map(|_| ())
}

/// Paths for `--include`: comma-separated, commas escaped.
fn include_list(paths: &[String]) -> String {
    paths
        .iter()
        .map(|p| p.replace(',', "\\,"))
        .collect::<Vec<_>>()
        .join(",")
}

/// `git lfs track [--lockable] <pattern>` (writes the top `.gitattributes`).
pub fn track(repo: &Repo, pattern: &str, lockable: bool) -> Result<()> {
    let mut g = lfs(repo).arg("track");
    if lockable {
        g = g.arg("--lockable");
    }
    g.arg("--").arg(pattern).run()?;
    Ok(())
}

/// `git lfs untrack <pattern>`.
pub fn untrack(repo: &Repo, pattern: &str) -> Result<()> {
    lfs(repo).arg("untrack").arg("--").arg(pattern).run()?;
    Ok(())
}

/// What the LFS panel shows. `files` and `version` are `None` when
/// git-lfs isn't installed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Overview {
    pub version: Option<String>,
    pub tracked: Vec<Track>,
    pub uses_lfs: bool,
    pub filters_installed: bool,
    pub files: Option<Vec<LfsFile>>,
}

/// Everything except locks (those need the network).
pub fn overview(repo: &Repo) -> Result<Overview> {
    let tracked = tracked(repo)?;
    let uses_lfs = is_lfs_repo(repo, &tracked);
    let version = version();
    let files = match &version {
        Some(_) if uses_lfs => Some(files(repo)?),
        Some(_) => Some(Vec::new()),
        None => None,
    };
    Ok(Overview {
        version,
        filters_installed: filters_installed(repo),
        tracked,
        uses_lfs,
        files,
    })
}

/// Whether `path` (repo-relative) is an LFS pointer in the working tree:
/// a small file starting with the LFS spec line.
pub fn is_pointer_file(workdir: &Path, path: &str) -> bool {
    use std::io::Read as _;
    let Ok(mut f) = std::fs::File::open(workdir.join(path)) else {
        return false;
    };
    if f.metadata().map(|m| m.len()).unwrap_or(u64::MAX) > 1024 {
        return false;
    }
    let mut head = [0u8; 64];
    let n = f.read(&mut head).unwrap_or(0);
    head[..n].starts_with(b"version https://git-lfs.github.com/spec/v1")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{TestRepo, test_env};

    #[test]
    fn parses_versions() {
        assert_eq!(
            parse_version("git-lfs/3.4.1 (GitHub; darwin arm64; go 1.22.1)\n"),
            Some("3.4.1".into())
        );
        assert_eq!(parse_version("git-lfs/2.13.3\n"), Some("2.13.3".into()));
        assert_eq!(parse_version("git: 'lfs' is not a git command"), None);
    }

    #[test]
    fn parses_attribute_lines() {
        let text = "# comment\n\
                    *.psd filter=lfs diff=lfs merge=lfs -text lockable\n\
                    *.png filter=lfs diff=lfs merge=lfs -text\n\
                    *.txt text eol=lf\n\
                    \"my file.bin\" filter=lfs diff=lfs merge=lfs -text\n\
                    *.zip -filter=lfs\n";
        let t = parse_attributes(text, ".gitattributes");
        assert_eq!(t.len(), 3);
        assert_eq!(t[0].pattern, "*.psd");
        assert!(t[0].lockable);
        assert!(!t[1].lockable);
        assert_eq!(t[2].pattern, "my file.bin");
        assert_eq!(t[0].display(), "*.psd");
        let nested = parse_attributes("*.wav filter=lfs\n", "assets/.gitattributes");
        assert_eq!(nested[0].display(), "assets/*.wav");
    }

    #[test]
    fn parses_ls_files_and_locks() {
        let files = parse_ls_long(
            "2481a63c85a6 * a.bin\n\
             9f86d081884c - big dir/b.bin\n",
        );
        assert_eq!(files.len(), 2);
        assert!(files[0].checked_out && !files[0].is_pointer());
        assert_eq!(files[1].path, "big dir/b.bin");
        assert!(files[1].is_pointer());

        let plain = br#"[{"id":"2","path":"b.psd","owner":{"name":"bob"},"locked_at":"2026-01-01T00:00:00Z"},
                         {"id":"1","path":"a.psd","owner":{"name":"ann"},"locked_at":"2026-01-02T00:00:00Z"}]"#;
        let l = parse_locks(plain).unwrap();
        assert_eq!(l[0].path, "a.psd");
        assert_eq!(l[0].owner, "ann");
        assert_eq!(l[0].ours, None);

        let verify = br#"{"ours":[{"id":"1","path":"a.psd","owner":{"name":"me"},"locked_at":"x"}],
                          "theirs":[{"id":"2","path":"b.psd","owner":{"name":"bob"},"locked_at":"y"}]}"#;
        let l = parse_locks(verify).unwrap();
        assert_eq!(l.len(), 2);
        assert_eq!(l[0].ours, Some(true));
        assert_eq!(l[1].ours, Some(false));
        assert_eq!(l[1].owner, "bob");

        assert!(parse_locks(b"[]").unwrap().is_empty());
        assert!(parse_locks(b"nope").is_err());
        assert_eq!(
            include_list(&["a,b.bin".into(), "c.bin".into()]),
            "a\\,b.bin,c.bin"
        );
    }

    #[test]
    fn tracked_patterns_without_git_lfs() {
        let t = TestRepo::new();
        assert!(tracked(&t.repo).unwrap().is_empty());
        assert!(!is_lfs_repo(&t.repo, &[]));
        t.commit(
            "attrs",
            &[
                (
                    ".gitattributes",
                    "*.psd filter=lfs diff=lfs merge=lfs -text\n",
                ),
                (
                    "art/.gitattributes",
                    "*.wav filter=lfs diff=lfs merge=lfs -text lockable\n",
                ),
            ],
        );
        let tr = tracked(&t.repo).unwrap();
        assert_eq!(tr.len(), 2);
        assert_eq!(tr[0].source, ".gitattributes");
        assert_eq!(tr[1].display(), "art/*.wav");
        assert!(tr[1].lockable);
        assert!(is_lfs_repo(&t.repo, &tr));
    }

    /// git-lfs is optional on the machine that runs the tests.
    fn have_lfs() -> bool {
        version().is_some()
    }

    #[test]
    fn track_files_fetch_and_pull() {
        if !have_lfs() {
            eprintln!("git-lfs not installed; skipping");
            return;
        }
        let t = TestRepo::new();
        install_local(&t.repo).unwrap();
        assert!(filters_installed(&t.repo));
        track(&t.repo, "*.bin", false).unwrap();
        track(&t.repo, "*.psd", true).unwrap();
        let tr = tracked(&t.repo).unwrap();
        assert_eq!(
            tr.iter()
                .map(|t| (t.pattern.as_str(), t.lockable))
                .collect::<Vec<_>>(),
            vec![("*.bin", false), ("*.psd", true)]
        );
        t.commit("lfs", &[("a.bin", "hello lfs"), ("b.txt", "plain")]);
        let f = files(&t.repo).unwrap();
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].path, "a.bin");
        assert!(f[0].checked_out && f[0].downloaded);
        assert_eq!(f[0].size, Some(9));
        assert!(!is_pointer_file(t.path(), "a.bin"));

        let ov = overview(&t.repo).unwrap();
        assert!(ov.uses_lfs && ov.filters_installed && ov.version.is_some());
        assert_eq!(ov.files.as_ref().map(Vec::len), Some(1));

        untrack(&t.repo, "*.psd").unwrap();
        assert_eq!(tracked(&t.repo).unwrap().len(), 1);

        // Push to a bare origin, clone without content, then pull it.
        let bare = t.add_bare_origin();
        t.git(&["push", "-q", "origin", "main"]);
        let clone_dir = t.dir.path().join("clone");
        test_env(Git::new(t.dir.path()))
            .env("GIT_LFS_SKIP_SMUDGE", "1")
            .with_tool_path()
            .args(["clone", "-q"])
            .arg(&bare)
            .arg(&clone_dir)
            .run()
            .unwrap();
        let clone = Repo::open(&clone_dir).unwrap();
        Git::new(&clone_dir)
            .args(["config", "commit.gpgsign", "false"])
            .run()
            .unwrap();
        install_local(&clone).unwrap();
        assert!(is_pointer_file(&clone_dir, "a.bin"));
        let f = files(&clone).unwrap();
        assert!(f[0].is_pointer() && !f[0].downloaded, "{f:?}");

        let net = NetOptions::default();
        fetch(&clone, &net, &mut |_| {}).unwrap();
        let f = files(&clone).unwrap();
        assert!(f[0].downloaded && f[0].is_pointer(), "{f:?}");
        pull(&clone, &net, &["a.bin".to_string()], &mut |_| {}).unwrap();
        assert_eq!(
            std::fs::read_to_string(clone_dir.join("a.bin")).unwrap(),
            "hello lfs"
        );
        assert!(files(&clone).unwrap()[0].checked_out);
    }
}
