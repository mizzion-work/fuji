//! Helpers for integration tests against real temporary repositories.

use std::path::{Path, PathBuf};

use crate::cli::Git;
use crate::repo::Repo;

pub struct TestRepo {
    pub dir: tempfile::TempDir,
    pub repo: Repo,
}

/// Fixed identity and dates so tests are deterministic.
pub fn test_env(g: Git<'_>) -> Git<'_> {
    g.env("GIT_AUTHOR_NAME", "Tester")
        .env("GIT_AUTHOR_EMAIL", "tester@example.com")
        .env("GIT_COMMITTER_NAME", "Tester")
        .env("GIT_COMMITTER_EMAIL", "tester@example.com")
        .env("GIT_AUTHOR_DATE", "2026-01-01T00:00:00Z")
        .env("GIT_COMMITTER_DATE", "2026-01-01T00:00:00Z")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
}

impl Default for TestRepo {
    fn default() -> Self {
        Self::new()
    }
}

impl TestRepo {
    /// `git init -b main` in a fresh temp dir, with identity configured locally.
    pub fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("repo");
        std::fs::create_dir_all(&path).unwrap();
        test_env(Git::new(&path))
            .args(["init", "-q", "-b", "main"])
            .run()
            .unwrap();
        for (k, v) in [
            ("user.name", "Tester"),
            ("user.email", "tester@example.com"),
            ("commit.gpgsign", "false"),
            ("tag.gpgsign", "false"),
            ("core.autocrlf", "false"),
            ("init.defaultBranch", "main"),
            ("pull.rebase", "false"),
            // The developer's own git config must not change a result: their
            // global ignores and `i/`, `w/` diff prefixes.
            ("core.excludesFile", "/dev/null"),
            ("diff.mnemonicPrefix", "false"),
        ] {
            Git::new(&path).args(["config", k, v]).run().unwrap();
        }
        let repo = Repo::open(&path).unwrap();
        Self { dir, repo }
    }

    pub fn path(&self) -> &Path {
        &self.repo.workdir
    }

    pub fn write(&self, rel: &str, content: &str) -> PathBuf {
        let p = self.path().join(rel);
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&p, content).unwrap();
        p
    }

    pub fn read(&self, rel: &str) -> String {
        std::fs::read_to_string(self.path().join(rel)).unwrap()
    }

    /// Runs a git command in the repo with the test identity, panicking on error.
    pub fn git(&self, args: &[&str]) -> String {
        test_env(Git::new(self.path())).args(args).run().unwrap()
    }

    /// Writes files, stages everything and commits. Returns the new HEAD oid.
    pub fn commit(&self, msg: &str, files: &[(&str, &str)]) -> String {
        for (p, c) in files {
            self.write(p, c);
        }
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "--allow-empty", "-m", msg]);
        self.git(&["rev-parse", "HEAD"]).trim().to_string()
    }

    /// A bare repo next to this one, added as remote `origin`.
    pub fn add_bare_origin(&self) -> PathBuf {
        let bare = self.dir.path().join("origin.git");
        test_env(Git::new(self.dir.path()))
            .args(["init", "-q", "--bare", "-b", "main"])
            .arg(&bare)
            .run()
            .unwrap();
        self.git(&["remote", "add", "origin", bare.to_str().unwrap()]);
        bare
    }
}
