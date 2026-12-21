//! Worktrees: list (with change counts and ahead/behind), add, remove,
//! prune, lock and unlock.

use std::path::{Path, PathBuf};

use crate::cli::Git;
use crate::error::{Error, Result};
use crate::repo::Repo;

/// Commits ahead of / behind a base ref.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AheadBehind {
    /// Commits in the worktree's HEAD that are not in the base.
    pub ahead: usize,
    /// Commits in the base that are not in the worktree's HEAD.
    pub behind: usize,
}

/// One entry of `git worktree list`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Worktree {
    pub path: PathBuf,
    /// Full commit id of HEAD, `None` for a bare repo or an unborn branch.
    pub head: Option<String>,
    /// Short branch name (`main`), `None` when detached or bare.
    pub branch: Option<String>,
    pub is_main: bool,
    pub is_bare: bool,
    pub is_detached: bool,
    pub locked: Option<String>,
    pub prunable: Option<String>,
    /// Number of changed or untracked paths. `None` if not counted.
    pub changed_files: Option<usize>,
    /// Ahead/behind against a base; filled by [`list_worktrees_with_base`].
    pub ahead_behind: Option<AheadBehind>,
}

impl Worktree {
    /// First 8 hex digits of HEAD, or `-`.
    pub fn short_head(&self) -> &str {
        self.head
            .as_deref()
            .map(|h| &h[..h.len().min(8)])
            .unwrap_or("-")
    }

    /// Directory name of the worktree.
    pub fn display_name(&self) -> String {
        self.path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.path.display().to_string())
    }
}

/// What a new worktree checks out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorktreeTarget {
    /// Create branch `name` at `start` (None = current HEAD) and check it out.
    NewBranch { name: String, start: Option<String> },
    /// Check out an existing local branch.
    ExistingBranch(String),
    /// Detached HEAD at a revision.
    Detached(String),
}

/// Lists every worktree of the repository that contains `repo`, main first,
/// with a changed-file count for each.
pub fn list_worktrees(repo: &Path) -> Result<Vec<Worktree>> {
    let mut worktrees = list_worktrees_quick(repo)?;
    for wt in &mut worktrees {
        if !wt.is_bare && wt.prunable.is_none() && wt.path.is_dir() {
            wt.changed_files = count_changes(&wt.path).ok();
        }
    }
    Ok(worktrees)
}

/// Like [`list_worktrees`], plus ahead/behind for each worktree's HEAD
/// against `base` (any revision, e.g. `main` or `origin/main`). With `None`
/// each worktree is compared with its own branch's upstream. Worktrees with
/// no HEAD, no upstream or an unknown base get `ahead_behind: None`.
pub fn list_worktrees_with_base(repo_path: &Path, base: Option<&str>) -> Result<Vec<Worktree>> {
    let mut worktrees = list_worktrees(repo_path)?;
    for wt in &mut worktrees {
        let Some(head) = wt.head.clone() else {
            continue;
        };
        let base_rev = match (base, &wt.branch) {
            (Some(b), _) => b.to_string(),
            (None, Some(branch)) => match upstream_of(repo_path, branch)? {
                Some(u) => u,
                None => continue,
            },
            (None, None) => continue,
        };
        wt.ahead_behind = ahead_behind(repo_path, &base_rev, &head)?;
    }
    Ok(worktrees)
}

/// Full ref name of a local branch's upstream, if configured.
fn upstream_of(repo_path: &Path, branch: &str) -> Result<Option<String>> {
    let out = Git::read(repo_path)
        .args(["for-each-ref", "--format=%(upstream)"])
        .arg(format!("refs/heads/{branch}"))
        .run()?;
    let u = out.trim();
    Ok(if u.is_empty() {
        None
    } else {
        Some(u.to_string())
    })
}

/// Ahead/behind of `head` relative to `base`; `None` if `base` doesn't resolve.
pub fn ahead_behind(repo_path: &Path, base: &str, head: &str) -> Result<Option<AheadBehind>> {
    let resolved = Git::read(repo_path)
        .args(["rev-parse", "--verify", "--quiet", "--end-of-options"])
        .arg(format!("{base}^{{commit}}"))
        .output()?;
    if !resolved.success() {
        return Ok(None);
    }
    let base_oid = resolved.stdout_str().trim().to_string();
    let out = Git::read(repo_path)
        .args(["rev-list", "--left-right", "--count", "--end-of-options"])
        .arg(format!("{base_oid}...{head}"))
        .run()?;
    let mut parts = out.split_whitespace();
    let parse = |s: Option<&str>| -> Result<usize> {
        s.and_then(|s| s.parse().ok())
            .ok_or_else(|| Error::Parse(format!("rev-list --count: {out:?}")))
    };
    let behind = parse(parts.next())?;
    let ahead = parse(parts.next())?;
    Ok(Some(AheadBehind { ahead, behind }))
}

/// Like [`list_worktrees`] but without counting changes (one git call).
pub fn list_worktrees_quick(repo: &Path) -> Result<Vec<Worktree>> {
    let raw = Git::read(repo)
        .args(["worktree", "list", "--porcelain", "-z"])
        .run()?;
    Ok(parse_porcelain_z(&raw))
}

fn count_changes(dir: &Path) -> Result<usize> {
    let out = Git::read(dir)
        .args(["status", "--porcelain=v1", "-z", "--untracked-files=normal"])
        .run()?;
    // Renames take two NUL-separated fields; the second starts without a status code.
    let mut count = 0;
    let mut fields = out.split('\0').filter(|f| !f.is_empty());
    while let Some(entry) = fields.next() {
        count += 1;
        if entry.starts_with('R') || entry.starts_with('C') {
            fields.next();
        }
    }
    Ok(count)
}

fn same_path(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

/// Creates a worktree at `path` and returns its entry.
pub fn add_worktree(repo: &Repo, path: &Path, target: WorktreeTarget) -> Result<Worktree> {
    let mut g = repo.git().args(["worktree", "add", "--quiet"]);
    match &target {
        WorktreeTarget::NewBranch { name, start } => {
            g = g.arg("-b").arg(name).arg("--").arg(path);
            if let Some(start) = start {
                g = g.arg(start);
            }
        }
        WorktreeTarget::ExistingBranch(name) => {
            if repo.rev_parse(&format!("refs/heads/{name}"))?.is_none() {
                return Err(Error::Other(format!("no local branch named '{name}'")));
            }
            g = g.arg("--").arg(path).arg(name);
        }
        WorktreeTarget::Detached(rev) => {
            g = g.arg("--detach").arg("--").arg(path).arg(rev);
        }
    }
    g.run()?;
    let all = list_worktrees(&repo.workdir)?;
    // Files git doesn't carry (.env…), from the main worktree; a failed
    // copy doesn't undo the worktree.
    if let Some(main) = all.iter().find(|w| w.is_main) {
        let _ = crate::run_config::prepare_worktree(&repo.common_dir, &main.path, path);
    }
    all.into_iter()
        .find(|wt| same_path(&wt.path, path))
        .ok_or_else(|| Error::Other(format!("worktree {} not listed after add", path.display())))
}

/// Removes the worktree at `path`. `force` also discards uncommitted changes
/// and untracked files; a locked worktree must be unlocked first.
pub fn remove_worktree(repo: &Repo, path: &Path, force: bool) -> Result<()> {
    let mut g = repo.git().args(["worktree", "remove"]);
    if force {
        g = g.arg("--force");
    }
    g.arg("--").arg(path).run()?;
    Ok(())
}

/// Prunes administrative data of worktrees whose directories are gone.
pub fn prune_worktrees(repo: &Repo) -> Result<()> {
    repo.git().args(["worktree", "prune"]).run()?;
    Ok(())
}

/// Locks a worktree so it is not pruned, moved or removed.
pub fn lock_worktree(repo: &Repo, path: &Path, reason: Option<&str>) -> Result<()> {
    let mut g = repo.git().args(["worktree", "lock"]);
    if let Some(reason) = reason {
        g = g.arg("--reason").arg(reason);
    }
    g.arg("--").arg(path).run()?;
    Ok(())
}

/// Unlocks a locked worktree.
pub fn unlock_worktree(repo: &Repo, path: &Path) -> Result<()> {
    repo.git()
        .args(["worktree", "unlock", "--"])
        .arg(path)
        .run()?;
    Ok(())
}

/// Parses `git worktree list --porcelain` (newline-separated). Records are
/// separated by a blank line; the first record is the main worktree.
pub fn parse_porcelain(raw: &str) -> Vec<Worktree> {
    parse_records(raw.split("\n\n").map(|b| b.lines().collect()))
}

/// Parses `git worktree list --porcelain -z`: fields end in NUL, records end
/// in an extra NUL. Handles paths with newlines.
pub fn parse_porcelain_z(raw: &str) -> Vec<Worktree> {
    parse_records(
        raw.split("\0\0")
            .map(|b| b.split('\0').filter(|f| !f.is_empty()).collect()),
    )
}

fn parse_records<'a>(records: impl Iterator<Item = Vec<&'a str>>) -> Vec<Worktree> {
    let mut result = Vec::new();
    for fields in records {
        let mut wt: Option<Worktree> = None;
        for line in fields {
            let (key, value) = line.split_once(' ').unwrap_or((line, ""));
            match key {
                "worktree" => {
                    wt = Some(Worktree {
                        path: PathBuf::from(value),
                        head: None,
                        branch: None,
                        is_main: result.is_empty(),
                        is_bare: false,
                        is_detached: false,
                        locked: None,
                        prunable: None,
                        changed_files: None,
                        ahead_behind: None,
                    })
                }
                _ => {
                    let Some(wt) = wt.as_mut() else { continue };
                    match key {
                        "HEAD" => {
                            // Unborn branches report the all-zero id.
                            if !value.bytes().all(|b| b == b'0') {
                                wt.head = Some(value.to_string())
                            }
                        }
                        "branch" => {
                            wt.branch = Some(
                                value
                                    .strip_prefix("refs/heads/")
                                    .unwrap_or(value)
                                    .to_string(),
                            )
                        }
                        "detached" => wt.is_detached = true,
                        "bare" => wt.is_bare = true,
                        "locked" => wt.locked = Some(value.to_string()),
                        "prunable" => wt.prunable = Some(value.to_string()),
                        _ => {}
                    }
                }
            }
        }
        if let Some(wt) = wt {
            result.push(wt);
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TestRepo;

    const SAMPLE: &str = "worktree /src/app\nHEAD 1111111111111111111111111111111111111111\nbranch refs/heads/main\n\nworktree /src/app-agent-1\nHEAD 2222222222222222222222222222222222222222\nbranch refs/heads/agent/login-fix\nlocked agent running\n\nworktree /src/app-scratch\nHEAD 3333333333333333333333333333333333333333\ndetached\nprunable gitdir file points to non-existent location\n\n";

    #[test]
    fn parses_three_worktrees() {
        let wts = parse_porcelain(SAMPLE);
        assert_eq!(wts.len(), 3);
        assert!(wts[0].is_main);
        assert_eq!(wts[0].branch.as_deref(), Some("main"));
        assert_eq!(wts[1].branch.as_deref(), Some("agent/login-fix"));
        assert_eq!(wts[1].locked.as_deref(), Some("agent running"));
        assert!(!wts[1].is_main);
        assert!(wts[2].is_detached);
        assert!(wts[2].prunable.is_some());
        assert_eq!(wts[2].short_head(), "33333333");
    }

    #[test]
    fn parses_z_format_with_newline_in_path() {
        let raw = "worktree /src/app\0HEAD 1111111111111111111111111111111111111111\0branch refs/heads/main\0\0worktree /src/we\nird\0HEAD 0000000000000000000000000000000000000000\0branch refs/heads/new\0locked\0\0";
        let wts = parse_porcelain_z(raw);
        assert_eq!(wts.len(), 2);
        assert_eq!(wts[1].path, PathBuf::from("/src/we\nird"));
        assert_eq!(wts[1].head, None, "unborn HEAD");
        assert_eq!(wts[1].locked.as_deref(), Some(""));
    }

    #[test]
    fn lists_worktrees_of_a_real_repo() {
        let t = TestRepo::new();
        t.commit("init", &[]);
        let wt_path = t.dir.path().join("agent wt ü");
        t.git(&[
            "worktree",
            "add",
            "-q",
            "-b",
            "agent/a",
            wt_path.to_str().unwrap(),
        ]);
        std::fs::write(wt_path.join("new.txt"), "hi").unwrap();

        let wts = list_worktrees(t.path()).unwrap();
        assert_eq!(wts.len(), 2);
        assert_eq!(wts[1].branch.as_deref(), Some("agent/a"));
        assert_eq!(wts[1].changed_files, Some(1));
        assert_eq!(wts[0].changed_files, Some(0));
        assert!(same_path(&wts[1].path, &wt_path));
    }

    #[test]
    fn unborn_repo_lists_main() {
        let t = TestRepo::new();
        let wts = list_worktrees_with_base(t.path(), Some("main")).unwrap();
        assert_eq!(wts.len(), 1);
        assert_eq!(wts[0].head, None);
        assert_eq!(wts[0].branch.as_deref(), Some("main"));
        assert_eq!(wts[0].ahead_behind, None);
    }

    #[test]
    fn new_worktrees_get_the_env_files_of_the_main_one() {
        let t = TestRepo::new();
        t.commit("one", &[("a.txt", "1"), (".gitignore", ".env*\n")]);
        std::fs::write(t.repo.workdir.join(".env"), "SECRET=1").unwrap();
        let path = t.dir.path().join("wt-env");
        add_worktree(&t.repo, &path, WorktreeTarget::Detached("HEAD".into())).unwrap();
        assert_eq!(std::fs::read_to_string(path.join(".env")).unwrap(), "SECRET=1");
    }

    #[test]
    fn add_variants_and_ahead_behind() {
        let t = TestRepo::new();
        let c1 = t.commit("one", &[("a.txt", "1")]);
        t.git(&["branch", "existing"]);
        let new_path = t.dir.path().join("wt new");
        let wt = add_worktree(
            &t.repo,
            &new_path,
            WorktreeTarget::NewBranch {
                name: "feature".into(),
                start: Some("main".into()),
            },
        )
        .unwrap();
        assert_eq!(wt.branch.as_deref(), Some("feature"));
        assert_eq!(wt.head.as_deref(), Some(c1.as_str()));

        let ex = add_worktree(
            &t.repo,
            &t.dir.path().join("wt-ex"),
            WorktreeTarget::ExistingBranch("existing".into()),
        )
        .unwrap();
        assert_eq!(ex.branch.as_deref(), Some("existing"));
        assert!(
            add_worktree(
                &t.repo,
                &t.dir.path().join("wt-bad"),
                WorktreeTarget::ExistingBranch("nope".into())
            )
            .is_err()
        );

        let det = add_worktree(
            &t.repo,
            &t.dir.path().join("wt-det"),
            WorktreeTarget::Detached(c1.clone()),
        )
        .unwrap();
        assert!(det.is_detached);
        assert_eq!(det.branch, None);

        // Two commits in the feature worktree, one on main.
        let feature = Repo::open(&new_path).unwrap();
        for (i, msg) in ["f1", "f2"].iter().enumerate() {
            std::fs::write(new_path.join(format!("f{i}.txt")), "x").unwrap();
            crate::testutil::test_env(feature.git())
                .args(["add", "-A"])
                .run()
                .unwrap();
            crate::testutil::test_env(feature.git())
                .args(["commit", "-qm", msg])
                .run()
                .unwrap();
        }
        t.commit("main2", &[("b.txt", "2")]);

        let wts = list_worktrees_with_base(t.path(), Some("main")).unwrap();
        let f = wts
            .iter()
            .find(|w| w.branch.as_deref() == Some("feature"))
            .unwrap();
        assert_eq!(
            f.ahead_behind,
            Some(AheadBehind {
                ahead: 2,
                behind: 1
            })
        );
        let m = wts.iter().find(|w| w.is_main).unwrap();
        assert_eq!(
            m.ahead_behind,
            Some(AheadBehind {
                ahead: 0,
                behind: 0
            })
        );
        let d = wts.iter().find(|w| w.is_detached).unwrap();
        assert_eq!(
            d.ahead_behind,
            Some(AheadBehind {
                ahead: 0,
                behind: 1
            })
        );

        // Unknown base -> None; None base uses upstream (feature tracks main).
        let wts = list_worktrees_with_base(t.path(), Some("does-not-exist")).unwrap();
        assert!(wts.iter().all(|w| w.ahead_behind.is_none()));
        t.git(&["branch", "--set-upstream-to=main", "feature"]);
        let wts = list_worktrees_with_base(t.path(), None).unwrap();
        let f = wts
            .iter()
            .find(|w| w.branch.as_deref() == Some("feature"))
            .unwrap();
        assert_eq!(
            f.ahead_behind,
            Some(AheadBehind {
                ahead: 2,
                behind: 1
            })
        );
        let m = wts.iter().find(|w| w.is_main).unwrap();
        assert_eq!(m.ahead_behind, None, "main has no upstream");
    }

    #[test]
    fn lock_unlock_remove_prune() {
        let t = TestRepo::new();
        t.commit("one", &[("a.txt", "1")]);
        let p = t.dir.path().join("wt");
        add_worktree(
            &t.repo,
            &p,
            WorktreeTarget::NewBranch {
                name: "x".into(),
                start: None,
            },
        )
        .unwrap();

        lock_worktree(&t.repo, &p, Some("agent running")).unwrap();
        let wts = list_worktrees(t.path()).unwrap();
        assert_eq!(wts[1].locked.as_deref(), Some("agent running"));
        assert!(
            remove_worktree(&t.repo, &p, true).is_err(),
            "locked worktree is kept"
        );
        unlock_worktree(&t.repo, &p).unwrap();
        assert_eq!(list_worktrees(t.path()).unwrap()[1].locked, None);

        std::fs::write(p.join("dirty.txt"), "x").unwrap();
        assert!(
            remove_worktree(&t.repo, &p, false).is_err(),
            "dirty worktree needs force"
        );
        remove_worktree(&t.repo, &p, true).unwrap();
        assert!(!p.exists());
        assert_eq!(list_worktrees(t.path()).unwrap().len(), 1);

        // A worktree whose directory vanished becomes prunable and is pruned.
        let q = t.dir.path().join("wt2");
        add_worktree(&t.repo, &q, WorktreeTarget::Detached("HEAD".into())).unwrap();
        std::fs::remove_dir_all(&q).unwrap();
        let wts = list_worktrees(t.path()).unwrap();
        assert!(wts[1].prunable.is_some());
        assert_eq!(wts[1].changed_files, None);
        prune_worktrees(&t.repo).unwrap();
        assert_eq!(list_worktrees(t.path()).unwrap().len(), 1);
    }
}
