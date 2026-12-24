//! Temp-repo helpers for app tests (same pattern as git-core's testutil).

use std::path::{Path, PathBuf};

use git_core::Repo;
use git_core::cli::Git;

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

    #[allow(dead_code)] // for pane tests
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

/// Leaves a socket at `path` that nobody listens on, as a crash does.
///
/// Not by dropping a listener: other tests spawn git at the same time, and
/// a child between fork and exec holds a copy of every open socket, so a
/// dropped listener can still accept for a moment. This socket is bound but
/// never listens, so connects to it are always refused. (Same helper as in
/// git-core's local_ipc tests.)
#[cfg(unix)]
pub fn leave_stale_socket(path: &Path) {
    use std::os::unix::ffi::OsStrExt as _;
    let bytes = path.as_os_str().as_bytes();
    // SAFETY: socket, bind and close on our own fd, with a zeroed
    // sockaddr_un whose path fits (checked) and ends in a NUL.
    unsafe {
        let mut addr: libc::sockaddr_un = std::mem::zeroed();
        assert!(bytes.len() < addr.sun_path.len(), "socket path too long");
        addr.sun_family = libc::AF_UNIX as libc::sa_family_t;
        for (d, s) in addr.sun_path.iter_mut().zip(bytes) {
            *d = *s as libc::c_char;
        }
        let fd = libc::socket(libc::AF_UNIX, libc::SOCK_STREAM, 0);
        assert!(fd >= 0, "{}", std::io::Error::last_os_error());
        let rc = libc::bind(
            fd,
            (&raw const addr).cast(),
            std::mem::size_of::<libc::sockaddr_un>() as libc::socklen_t,
        );
        let err = std::io::Error::last_os_error();
        libc::close(fd);
        assert_eq!(rc, 0, "{err}");
    }
}

/// Windows sockets aren't inherited by child processes, so dropping a
/// listener closes it at once and leaves its address file behind.
#[cfg(not(unix))]
pub fn leave_stale_socket(path: &Path) {
    drop(git_core::local_ipc::LocalListener::bind(path).unwrap());
}
