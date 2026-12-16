//! Git work for pull requests (blocking; run inside `RepoView::run_git_op*`
//! closures): fetching a PR's head and base, checking it out as a branch or
//! a worktree, reading a branch's commits for the create form, pushing a
//! branch, and forge overrides from git config. Unit-tested on temp repos.

use std::path::{Path, PathBuf};

use anyhow::{Context as _, anyhow};
use forge::{FetchSpec, ProviderKind};
use git_core::remote::{NetOptions, Progress, PushOptions};
use git_core::worktree::WorktreeTarget;
use git_core::{Oid, Repo};

/// Where the base branch of PR `n` is fetched to.
pub fn base_local_ref(number: u64) -> String {
    format!("refs/fuji/pr-base/{number}")
}

/// Local branch name for a checked-out PR.
pub fn branch_name(number: u64) -> String {
    format!("pr/{number}")
}

/// The forced refspec for `spec`: `+src:dst`, adding `:local_ref` when the
/// provider gave only a source.
pub fn full_refspec(spec: &FetchSpec) -> String {
    let rs = spec.refspec.trim_start_matches('+');
    if rs.contains(':') {
        format!("+{rs}")
    } else {
        format!("+{rs}:{}", spec.local_ref)
    }
}

/// `git fetch --no-tags <remote> <refspecs>` with the askpass environment.
pub fn fetch_refspecs(
    repo: &Repo,
    net: &NetOptions,
    remote: &str,
    refspecs: &[String],
) -> Result<(), git_core::Error> {
    let mut g = repo
        .git()
        .args(["fetch", "--no-tags", "--no-write-fetch-head", "--"])
        .arg(remote)
        .args(refspecs)
        .env("GIT_EDITOR", "true");
    for (k, v) in &net.env {
        g = g.env(k.clone(), v);
    }
    g.run().map(|_| ())
}

/// Commits of a fetched pull request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrRefs {
    pub head: Oid,
    pub base: Oid,
    /// Where the PR branched off the base (the diff's start).
    pub merge_base: Option<Oid>,
}

/// Fetches the PR head (`spec`) and the base branch `base_ref` from
/// `base_remote` and resolves both plus their merge base.
pub fn fetch_pr(
    repo: &Repo,
    net: &NetOptions,
    spec: &FetchSpec,
    base_remote: &str,
    base_ref: &str,
    number: u64,
) -> anyhow::Result<PrRefs> {
    let base_spec = format!("+refs/heads/{base_ref}:{}", base_local_ref(number));
    if spec.remote == base_remote {
        fetch_refspecs(repo, net, base_remote, &[full_refspec(spec), base_spec])?;
    } else {
        fetch_refspecs(repo, net, &spec.remote, &[full_refspec(spec)])?;
        fetch_refspecs(repo, net, base_remote, &[base_spec])?;
    }
    let head = repo
        .rev_parse(&spec.local_ref)?
        .ok_or_else(|| anyhow!("{} was not fetched", spec.local_ref))?;
    let base = repo
        .rev_parse(&base_local_ref(number))?
        .ok_or_else(|| anyhow!("base branch {base_ref} was not fetched"))?;
    let merge_base = merge_base(repo, base.as_str(), head.as_str())?;
    Ok(PrRefs {
        head,
        base,
        merge_base,
    })
}

/// `git merge-base a b` (None when unrelated).
pub fn merge_base(repo: &Repo, a: &str, b: &str) -> Result<Option<Oid>, git_core::Error> {
    let out = repo.read().args(["merge-base", a, b]).output()?;
    let s = out.stdout_str();
    Ok(out
        .success()
        .then(|| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(|s| Oid::from(s.as_str())))
}

/// Checks out the fetched PR as branch `pr/{n}`: creates it at `local_ref`,
/// or fast-forwards an existing one. Returns the branch name.
pub fn checkout_branch(repo: &Repo, local_ref: &str, number: u64) -> anyhow::Result<String> {
    let name = branch_name(number);
    let exists = repo.rev_parse(&format!("refs/heads/{name}"))?.is_some();
    if !exists {
        git_core::branch::create(repo, &name, Some(local_ref), true)?;
        return Ok(name);
    }
    if repo.head_branch()?.as_deref() == Some(name.as_str()) {
        repo.git()
            .args(["merge", "--ff-only", "--quiet", local_ref])
            .run()
            .with_context(|| format!("{name} has local commits; it was not updated"))?;
    } else {
        git_core::branch::fast_forward_branch(repo, &name, local_ref)?;
        git_core::branch::checkout_branch(repo, &name)?;
    }
    Ok(name)
}

/// `<parent of workdir>/<repo folder>-pr-<n>`.
pub fn default_worktree_path(repo: &Repo, number: u64) -> PathBuf {
    let folder = repo
        .workdir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "repo".into());
    let parent = repo.workdir.parent().unwrap_or(Path::new("/"));
    parent.join(format!("{folder}-pr-{number}"))
}

/// Adds a worktree at `path` on branch `pr/{n}` (created at `local_ref`,
/// or the existing branch). Returns the worktree's path.
pub fn add_worktree(
    repo: &Repo,
    path: &Path,
    local_ref: &str,
    number: u64,
) -> anyhow::Result<PathBuf> {
    let name = branch_name(number);
    let target = if repo.rev_parse(&format!("refs/heads/{name}"))?.is_some() {
        WorktreeTarget::ExistingBranch(name)
    } else {
        WorktreeTarget::NewBranch {
            name,
            start: Some(local_ref.to_string()),
        }
    };
    Ok(git_core::worktree::add_worktree(repo, path, target)?.path)
}

/// `(subject, body)` of the commits in `base..head`, oldest first (at most 50).
pub fn branch_commits(repo: &Repo, base: &str, head: &str) -> Vec<(String, String)> {
    let range = format!("{base}..{head}");
    let Ok(out) = repo
        .read()
        .args([
            "log",
            "--reverse",
            "-n",
            "50",
            "--format=%s%x1f%b%x1e",
            &range,
            "--",
        ])
        .run()
    else {
        return Vec::new();
    };
    out.split('\x1e')
        .filter_map(|rec| {
            let rec = rec.trim_start_matches('\n');
            if rec.is_empty() {
                return None;
            }
            let (s, b) = rec.split_once('\x1f').unwrap_or((rec, ""));
            Some((s.trim().to_string(), b.trim().to_string()))
        })
        .collect()
}

/// Whether `branch` has an upstream configured.
pub fn has_upstream(repo: &Repo, branch: &str) -> bool {
    repo.config_get(&format!("branch.{branch}.remote"))
        .ok()
        .flatten()
        .is_some()
}

/// The remote `branch` pushes to / tracks, after a push.
pub fn upstream_remote(repo: &Repo, branch: &str) -> Option<String> {
    repo.config_get(&format!("branch.{branch}.remote"))
        .ok()
        .flatten()
        .filter(|r| r != ".")
}

/// Pushes `branch`, setting the upstream when it has none (same as
/// `repo_view::push_branch`, but blocking so the create flow can continue).
pub fn push_branch(
    repo: &Repo,
    net: &NetOptions,
    branch: &str,
    progress: &mut dyn FnMut(Progress),
) -> anyhow::Result<()> {
    let opts = PushOptions {
        local_branch: Some(branch.to_string()),
        set_upstream: !has_upstream(repo, branch),
        ..Default::default()
    };
    git_core::remote::push(repo, &opts, net, progress)?;
    Ok(())
}

/// Forge overrides from `[forge "host"] type = gitlab` sections.
pub fn read_overrides(repo: &Repo) -> Vec<(String, ProviderKind)> {
    repo.read()
        .args(["config", "--get-regexp", r"^forge\..*\.type$"])
        .output()
        .map(|o| super::logic::parse_overrides(&o.stdout_str()))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{TestRepo, test_env};
    use git_core::cli::Git;

    fn spec(n: u64) -> FetchSpec {
        FetchSpec {
            remote: "origin".into(),
            refspec: format!("refs/pull/{n}/head:refs/fuji/pr/{n}"),
            local_ref: format!("refs/fuji/pr/{n}"),
        }
    }

    /// A repo with `main` pushed to a bare origin and a PR head published
    /// as `refs/pull/7/head` there.
    fn setup() -> (TestRepo, String, String) {
        let t = TestRepo::new();
        let base = t.commit("base", &[("a.txt", "a\n")]);
        let bare = t.add_bare_origin();
        t.git(&["push", "-q", "origin", "main"]);
        t.git(&["checkout", "-q", "-b", "feature"]);
        t.commit("Add b", &[("b.txt", "b\n")]);
        let head = t.commit("Tweak b\n\nMore words.", &[("b.txt", "bb\n")]);
        t.git(&["push", "-q", "origin", "HEAD:refs/pull/7/head"]);
        t.git(&["checkout", "-q", "main"]);
        t.git(&["branch", "-q", "-D", "feature"]);
        // Base moves on after the PR branched off.
        test_env(Git::new(t.path()))
            .args(["commit", "-q", "--allow-empty", "-m", "later"])
            .run()
            .unwrap();
        t.git(&["push", "-q", "origin", "main"]);
        let _ = bare;
        (t, base, head)
    }

    #[test]
    fn refspecs_are_forced_and_complete() {
        assert_eq!(full_refspec(&spec(3)), "+refs/pull/3/head:refs/fuji/pr/3");
        let bare = FetchSpec {
            remote: "origin".into(),
            refspec: "refs/pull/3/head".into(),
            local_ref: "refs/fuji/pr/3".into(),
        };
        assert_eq!(full_refspec(&bare), "+refs/pull/3/head:refs/fuji/pr/3");
        let forced = FetchSpec {
            refspec: "+refs/x:refs/y".into(),
            ..bare
        };
        assert_eq!(full_refspec(&forced), "+refs/x:refs/y");
    }

    #[test]
    fn fetches_head_base_and_merge_base() {
        let (t, base, head) = setup();
        let refs = fetch_pr(
            &t.repo,
            &NetOptions::default(),
            &spec(7),
            "origin",
            "main",
            7,
        )
        .unwrap();
        assert_eq!(refs.head.as_str(), head);
        assert_eq!(
            refs.merge_base.as_ref().map(|o| o.as_str()),
            Some(base.as_str())
        );
        assert_ne!(refs.base.as_str(), base);
        assert_eq!(
            t.repo.rev_parse("refs/fuji/pr-base/7").unwrap().as_ref(),
            Some(&refs.base)
        );
        // An unknown PR is a git error with stderr.
        let err = fetch_pr(
            &t.repo,
            &NetOptions::default(),
            &spec(8),
            "origin",
            "main",
            8,
        )
        .unwrap_err();
        assert!(format!("{err:#}").contains("refs/pull/8/head"), "{err:#}");
    }

    #[test]
    fn checkout_creates_then_fast_forwards() {
        let (t, _, head) = setup();
        fetch_pr(
            &t.repo,
            &NetOptions::default(),
            &spec(7),
            "origin",
            "main",
            7,
        )
        .unwrap();
        // Make the PR branch exist one commit behind, not checked out.
        t.git(&["branch", "-q", "pr/7", &format!("{head}~1")]);
        assert_eq!(
            checkout_branch(&t.repo, "refs/fuji/pr/7", 7).unwrap(),
            "pr/7"
        );
        assert_eq!(t.repo.head_branch().unwrap().as_deref(), Some("pr/7"));
        assert_eq!(t.git(&["rev-parse", "HEAD"]).trim(), head);
        // Checked out and already there: still fine.
        checkout_branch(&t.repo, "refs/fuji/pr/7", 7).unwrap();
        // Fresh branch.
        t.git(&["checkout", "-q", "main"]);
        t.git(&["branch", "-q", "-D", "pr/7"]);
        checkout_branch(&t.repo, "refs/fuji/pr/7", 7).unwrap();
        assert_eq!(t.git(&["rev-parse", "pr/7"]).trim(), head);
    }

    #[test]
    fn worktree_on_pr_branch() {
        let (t, _, head) = setup();
        fetch_pr(
            &t.repo,
            &NetOptions::default(),
            &spec(7),
            "origin",
            "main",
            7,
        )
        .unwrap();
        let path = default_worktree_path(&t.repo, 7);
        assert!(path.ends_with("repo-pr-7"));
        let wt = add_worktree(&t.repo, &path, "refs/fuji/pr/7", 7).unwrap();
        let wt_repo = Repo::open(&wt).unwrap();
        assert_eq!(wt_repo.head_branch().unwrap().as_deref(), Some("pr/7"));
        assert_eq!(
            wt_repo.rev_parse("HEAD").unwrap().unwrap().as_str(),
            head.as_str()
        );
    }

    #[test]
    fn commits_for_prefill() {
        let (t, base, head) = setup();
        fetch_pr(
            &t.repo,
            &NetOptions::default(),
            &spec(7),
            "origin",
            "main",
            7,
        )
        .unwrap();
        let commits = branch_commits(&t.repo, &base, &head);
        assert_eq!(
            commits,
            vec![
                ("Add b".to_string(), String::new()),
                ("Tweak b".to_string(), "More words.".to_string()),
            ]
        );
        assert!(branch_commits(&t.repo, "nope", &head).is_empty());
    }

    #[test]
    fn push_sets_upstream_and_overrides_parse() {
        let t = TestRepo::new();
        t.commit("one", &[("a", "1")]);
        t.add_bare_origin();
        t.git(&["checkout", "-q", "-b", "topic"]);
        assert!(!has_upstream(&t.repo, "topic"));
        push_branch(&t.repo, &NetOptions::default(), "topic", &mut |_| {}).unwrap();
        assert!(has_upstream(&t.repo, "topic"));
        assert_eq!(upstream_remote(&t.repo, "topic").as_deref(), Some("origin"));
        t.git(&["config", "forge.git.example.com.type", "gitlab"]);
        assert_eq!(
            read_overrides(&t.repo),
            vec![("git.example.com".to_string(), ProviderKind::GitLab)]
        );
    }
}
