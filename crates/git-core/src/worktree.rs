use std::path::{Path, PathBuf};

use crate::error::Result;

use crate::cli::git;
use crate::repo::Repo;

/// One entry of `git worktree list`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Worktree {
    pub path: PathBuf,
    /// Full commit id of HEAD, `None` for a bare repo.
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
}

impl Worktree {
    pub fn short_head(&self) -> &str {
        self.head.as_deref().map(|h| &h[..h.len().min(8)]).unwrap_or("-")
    }

    pub fn display_name(&self) -> String {
        self.path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.path.display().to_string())
    }
}

/// Lists every worktree of the repository that contains `repo`, main first,
/// with a changed-file count for each.
pub fn list_worktrees(repo: &Path) -> Result<Vec<Worktree>> {
    let raw = git(repo, &["worktree", "list", "--porcelain"])?;
    let mut worktrees = parse_porcelain(&raw);
    for wt in &mut worktrees {
        if !wt.is_bare && wt.prunable.is_none() {
            wt.changed_files = count_changes(&wt.path).ok();
        }
    }
    Ok(worktrees)
}

fn count_changes(dir: &Path) -> Result<usize> {
    let out = git(dir, &["status", "--porcelain=v1", "-z", "--untracked-files=normal"])?;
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

/// Parses `git worktree list --porcelain`. Records are separated by a blank
/// line; the first record is the main worktree.
pub fn parse_porcelain(raw: &str) -> Vec<Worktree> {
    let mut result = Vec::new();
    for block in raw.split("\n\n") {
        let mut wt: Option<Worktree> = None;
        for line in block.lines() {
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
                    })
                }
                _ => {
                    let Some(wt) = wt.as_mut() else { continue };
                    match key {
                        "HEAD" => wt.head = Some(value.to_string()),
                        "branch" => {
                            wt.branch =
                                Some(value.strip_prefix("refs/heads/").unwrap_or(value).to_string())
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
    fn lists_worktrees_of_a_real_repo() {
        let dir = std::env::temp_dir().join(format!("git-core-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let run = |args: &[&str]| git(&dir, args).unwrap();
        run(&["init", "-q", "-b", "main"]);
        run(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", "init"]);
        let wt_path = dir.with_extension("agent");
        let _ = std::fs::remove_dir_all(&wt_path);
        run(&["worktree", "add", "-q", "-b", "agent/a", wt_path.to_str().unwrap()]);
        std::fs::write(wt_path.join("new.txt"), "hi").unwrap();

        let wts = list_worktrees(&dir).unwrap();
        assert_eq!(wts.len(), 2);
        assert_eq!(wts[1].branch.as_deref(), Some("agent/a"));
        assert_eq!(wts[1].changed_files, Some(1));
        assert_eq!(wts[0].changed_files, Some(0));

        let _ = std::fs::remove_dir_all(&wt_path);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
