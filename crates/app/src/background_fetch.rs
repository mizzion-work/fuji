//! Background fetch: every open repository fetches all remotes (with
//! prune) every N minutes, once when its tab opens, and when the window
//! becomes active after being inactive for longer than N minutes.
//!
//! It never prompts: git runs without askpass, with `GIT_TERMINAL_PROMPT=0`
//! and ssh in batch mode, so missing credentials just fail. Failures are
//! not notified; the status bar shows "Fetched 3 min ago" or a "fetch
//! failed" glyph with the error on hover ([`FetchStatus`]).
//!
//! [`FetchScheduler`] holds the timing (plain, unit-tested);
//! [`RepoView::quiet_fetch`] runs one fetch in a tab.

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use git_core::Repo;
use git_core::remote::{FetchOptions, NetOptions};
use gpui_kit::{AppContext as _, Context};

use crate::model::RefreshScope;
use crate::repo_view::RepoView;

/// How often the workspace asks the scheduler what is due.
pub const TICK: Duration = Duration::from_secs(30);

/// Two automatic fetches of one repository are at least this far apart.
pub const MIN_GAP: Duration = Duration::from_secs(60);

/// When each open repository should fetch.
#[derive(Debug, Clone)]
pub struct FetchScheduler {
    /// `None`: background fetch is off.
    interval: Option<Duration>,
    /// Open repositories → when their last automatic fetch started.
    repos: HashMap<PathBuf, Option<Instant>>,
    /// When the window became inactive (`None` while active).
    inactive_since: Option<Instant>,
}

impl FetchScheduler {
    /// `minutes == 0` turns background fetch off.
    pub fn new(minutes: u32) -> Self {
        Self {
            interval: interval_from_minutes(minutes),
            repos: HashMap::new(),
            inactive_since: None,
        }
    }

    pub fn set_interval_minutes(&mut self, minutes: u32) {
        self.interval = interval_from_minutes(minutes);
    }

    #[cfg(test)]
    pub fn interval(&self) -> Option<Duration> {
        self.interval
    }

    /// A repository tab opened. Returns whether to fetch it now.
    pub fn repo_opened(&mut self, path: &Path) -> bool {
        let new = !self.repos.contains_key(path);
        self.repos.entry(path.to_path_buf()).or_insert(None);
        new && self.interval.is_some()
    }

    /// A repository tab closed.
    pub fn repo_closed(&mut self, path: &Path) {
        self.repos.remove(path);
    }

    /// Records that a fetch of `path` started at `now`.
    pub fn started(&mut self, path: &Path, now: Instant) {
        if let Some(slot) = self.repos.get_mut(path) {
            *slot = Some(now);
        }
    }

    /// Repositories whose periodic fetch is due at `now`, sorted. Never
    /// fetched ones are due at once.
    pub fn due(&self, now: Instant) -> Vec<PathBuf> {
        let Some(interval) = self.interval else {
            return Vec::new();
        };
        let mut v: Vec<PathBuf> = self
            .repos
            .iter()
            .filter(|(_, last)| match last {
                None => true,
                Some(t) => now.saturating_duration_since(*t) >= interval,
            })
            .map(|(p, _)| p.clone())
            .collect();
        v.sort();
        v
    }

    /// The window lost focus at `now`.
    pub fn window_deactivated(&mut self, now: Instant) {
        if self.inactive_since.is_none() {
            self.inactive_since = Some(now);
        }
    }

    /// The window became active at `now`. Returns the repositories to fetch:
    /// all of them if it was inactive for longer than the interval (skipping
    /// any fetched within [`MIN_GAP`]), none otherwise.
    pub fn window_activated(&mut self, now: Instant) -> Vec<PathBuf> {
        let since = self.inactive_since.take();
        let (Some(interval), Some(since)) = (self.interval, since) else {
            return Vec::new();
        };
        if now.saturating_duration_since(since) <= interval {
            return Vec::new();
        }
        let mut v: Vec<PathBuf> = self
            .repos
            .iter()
            .filter(|(_, last)| last.is_none_or(|t| now.saturating_duration_since(t) >= MIN_GAP))
            .map(|(p, _)| p.clone())
            .collect();
        v.sort();
        v
    }
}

fn interval_from_minutes(minutes: u32) -> Option<Duration> {
    (minutes > 0).then(|| Duration::from_secs(u64::from(minutes) * 60))
}

// ---------------------------------------------------------------------------
// Status of one repository (shown in its status bar)

/// Outcome of the last background fetch of one repository.
#[derive(Debug, Clone, Default)]
pub struct FetchStatus {
    pub running: bool,
    pub last_success: Option<Instant>,
    /// When it failed and git's error text.
    pub last_error: Option<(Instant, String)>,
}

/// What the status bar shows for a [`FetchStatus`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchBadge {
    /// "Fetched 3 min ago".
    Fetched(String),
    /// "⚠ fetch failed"; the error goes in the tooltip.
    Failed { text: String, error: String },
}

impl FetchStatus {
    /// `None` until something happened (or the repository has no remotes).
    pub fn badge(&self, now: Instant) -> Option<FetchBadge> {
        let ok = self.last_success;
        match &self.last_error {
            Some((at, err)) if ok.is_none_or(|ok| *at >= ok) => Some(FetchBadge::Failed {
                text: "⚠ fetch failed".into(),
                error: err.trim().to_string(),
            }),
            _ => ok.map(|t| FetchBadge::Fetched(format!("Fetched {}", ago(now, t)))),
        }
    }
}

/// "just now", "3 min ago", "2 h ago", "3 d ago".
pub fn ago(now: Instant, then: Instant) -> String {
    let secs = now.saturating_duration_since(then).as_secs();
    match secs {
        0..60 => "just now".into(),
        60..3600 => format!("{} min ago", secs / 60),
        3600..86400 => format!("{} h ago", secs / 3600),
        _ => format!("{} d ago", secs / 86400),
    }
}

// ---------------------------------------------------------------------------
// Running a quiet fetch

/// Environment that keeps git (and ssh, and credential managers) from
/// asking anything. `ssh_command` is the user's ssh command (from
/// `GIT_SSH_COMMAND` / `core.sshCommand`), `None` for plain `ssh`;
/// `has_git_ssh` means `GIT_SSH` is set (a wrapper we leave alone).
pub fn quiet_env(ssh_command: Option<&str>, has_git_ssh: bool) -> NetOptions {
    let mut env: Vec<(String, OsString)> = vec![
        // An empty GIT_ASKPASS disables askpass (core.askPass included)
        // without falling back to SSH_ASKPASS.
        ("GIT_ASKPASS".into(), "".into()),
        ("SSH_ASKPASS".into(), "".into()),
        ("SSH_ASKPASS_REQUIRE".into(), "never".into()),
        ("GIT_TERMINAL_PROMPT".into(), "0".into()),
        // Git Credential Manager: never show its UI.
        ("GCM_INTERACTIVE".into(), "never".into()),
        ("GIT_EDITOR".into(), "true".into()),
    ];
    if !has_git_ssh {
        let base = ssh_command
            .map(str::trim)
            .filter(|c| !c.is_empty())
            .unwrap_or("ssh");
        env.push((
            "GIT_SSH_COMMAND".into(),
            format!("{base} -o BatchMode=yes").into(),
        ));
    }
    NetOptions { env }
}

/// What a background fetch did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QuietFetch {
    /// No remotes configured: nothing to show.
    NoRemotes,
    /// Fetched; `changed` if remote-tracking refs or tags moved.
    Fetched { changed: bool },
}

/// Fetches all remotes with prune, without prompting (blocking; run it on
/// a background thread).
pub fn run_quiet_fetch(repo: &Repo) -> Result<QuietFetch, String> {
    let remotes = git_core::remote::list_remotes(repo).map_err(|e| e.to_string())?;
    if remotes.is_empty() {
        return Ok(QuietFetch::NoRemotes);
    }
    let ssh_command = std::env::var("GIT_SSH_COMMAND")
        .ok()
        .filter(|c| !c.trim().is_empty())
        .or_else(|| config_value(repo, "core.sshCommand"));
    let has_git_ssh = std::env::var_os("GIT_SSH").is_some_and(|v| !v.is_empty());
    let net = quiet_env(ssh_command.as_deref(), has_git_ssh);
    let before = remote_refs(repo);
    git_core::remote::fetch(
        repo,
        &FetchOptions {
            remote: None,
            prune: true,
            tags: false,
        },
        &net,
        &mut |_| {},
    )
    .map_err(|e| e.stderr.trim().to_string())?;
    let changed = before.is_none() || remote_refs(repo) != before;
    Ok(QuietFetch::Fetched { changed })
}

fn config_value(repo: &Repo, key: &str) -> Option<String> {
    let out = repo.read().args(["config", "--get", key]).output().ok()?;
    if !out.success() {
        return None;
    }
    let v = out.stdout_str().trim().to_string();
    (!v.is_empty()).then_some(v)
}

fn remote_refs(repo: &Repo) -> Option<String> {
    repo.read()
        .args([
            "for-each-ref",
            "--format=%(objectname) %(refname)",
            "refs/remotes",
            "refs/tags",
        ])
        .run()
        .ok()
}

impl RepoView {
    /// Starts a quiet background fetch unless a git operation (or another
    /// background fetch) runs in this tab. Returns whether it started.
    pub fn quiet_fetch(&mut self, cx: &mut Context<Self>) -> bool {
        if self.background_fetch.running || !self.running_ops().is_empty() {
            return false;
        }
        self.background_fetch.running = true;
        let repo = self.repo().clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { run_quiet_fetch(&repo) })
                .await;
            this.update(cx, |this, cx| {
                let now = Instant::now();
                let status = &mut this.background_fetch;
                status.running = false;
                match result {
                    Ok(QuietFetch::NoRemotes) => {
                        status.last_success = None;
                        status.last_error = None;
                    }
                    Ok(QuietFetch::Fetched { changed }) => {
                        status.last_success = Some(now);
                        if changed {
                            this.refresh(RefreshScope::REFS, cx);
                        }
                    }
                    Err(e) => status.last_error = Some((now, e)),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TestRepo;

    fn p(s: &str) -> PathBuf {
        PathBuf::from(s)
    }

    #[test]
    fn scheduler_timing() {
        let t0 = Instant::now();
        let min = Duration::from_secs(60);
        let mut s = FetchScheduler::new(5);
        assert_eq!(s.interval(), Some(5 * min));
        assert!(s.repo_opened(&p("/a")), "fetch once on open");
        assert!(!s.repo_opened(&p("/a")), "already open");
        s.started(&p("/a"), t0);
        assert!(s.repo_opened(&p("/b")));
        // b never fetched: due at once; a not yet.
        assert_eq!(s.due(t0), vec![p("/b")]);
        s.started(&p("/b"), t0 + min);
        assert!(s.due(t0 + 4 * min).is_empty());
        assert_eq!(s.due(t0 + 5 * min), vec![p("/a")]);
        assert_eq!(s.due(t0 + 6 * min), vec![p("/a"), p("/b")]);
        s.repo_closed(&p("/a"));
        assert_eq!(s.due(t0 + 6 * min), vec![p("/b")]);
        s.repo_closed(&p("/b"));
        assert!(s.due(t0 + 60 * min).is_empty());
    }

    #[test]
    fn scheduler_off() {
        let t0 = Instant::now();
        let mut s = FetchScheduler::new(0);
        assert_eq!(s.interval(), None);
        assert!(!s.repo_opened(&p("/a")));
        assert!(s.due(t0 + Duration::from_secs(99_999)).is_empty());
        s.window_deactivated(t0);
        assert!(
            s.window_activated(t0 + Duration::from_secs(99_999))
                .is_empty()
        );
        // Turning it on makes the never-fetched repo due.
        s.set_interval_minutes(1);
        assert_eq!(s.due(t0), vec![p("/a")]);
    }

    #[test]
    fn scheduler_window_activation() {
        let t0 = Instant::now();
        let min = Duration::from_secs(60);
        let mut s = FetchScheduler::new(5);
        s.repo_opened(&p("/a"));
        s.repo_opened(&p("/b"));
        s.started(&p("/a"), t0);
        s.started(&p("/b"), t0);
        // Activation without a deactivation: nothing.
        assert!(s.window_activated(t0 + 10 * min).is_empty());
        // Short absence: nothing.
        s.window_deactivated(t0);
        assert!(s.window_activated(t0 + 5 * min).is_empty());
        // Long absence: everything not fetched in the last minute.
        s.window_deactivated(t0 + 10 * min);
        s.window_deactivated(t0 + 12 * min); // keeps the first time
        s.started(&p("/b"), t0 + 16 * min);
        assert_eq!(s.window_activated(t0 + 16 * min), vec![p("/a")]);
        // The absence was consumed.
        assert!(s.window_activated(t0 + 30 * min).is_empty());
    }

    #[test]
    fn badges() {
        let t0 = Instant::now();
        let min = Duration::from_secs(60);
        let mut st = FetchStatus::default();
        assert_eq!(st.badge(t0), None);
        st.last_success = Some(t0);
        assert_eq!(
            st.badge(t0 + 3 * min),
            Some(FetchBadge::Fetched("Fetched 3 min ago".into()))
        );
        assert_eq!(
            st.badge(t0 + Duration::from_secs(5)),
            Some(FetchBadge::Fetched("Fetched just now".into()))
        );
        st.last_error = Some((t0 + min, "fatal: could not read\n".into()));
        assert_eq!(
            st.badge(t0 + 2 * min),
            Some(FetchBadge::Failed {
                text: "⚠ fetch failed".into(),
                error: "fatal: could not read".into()
            })
        );
        // A later success wins over an older failure.
        st.last_success = Some(t0 + 2 * min);
        assert!(matches!(
            st.badge(t0 + 2 * min),
            Some(FetchBadge::Fetched(_))
        ));
        assert_eq!(ago(t0 + 2 * 3600 * Duration::from_secs(1), t0), "2 h ago");
        assert_eq!(ago(t0 + Duration::from_secs(3 * 86400), t0), "3 d ago");
    }

    #[test]
    fn quiet_env_never_prompts() {
        let get = |n: &NetOptions, k: &str| {
            n.env
                .iter()
                .find(|(key, _)| key == k)
                .map(|(_, v)| v.to_string_lossy().into_owned())
        };
        let n = quiet_env(None, false);
        assert_eq!(get(&n, "GIT_ASKPASS").as_deref(), Some(""));
        assert_eq!(get(&n, "SSH_ASKPASS_REQUIRE").as_deref(), Some("never"));
        assert_eq!(get(&n, "GIT_TERMINAL_PROMPT").as_deref(), Some("0"));
        assert_eq!(
            get(&n, "GIT_SSH_COMMAND").as_deref(),
            Some("ssh -o BatchMode=yes")
        );
        let n = quiet_env(Some("ssh -i ~/.ssh/work"), false);
        assert_eq!(
            get(&n, "GIT_SSH_COMMAND").as_deref(),
            Some("ssh -i ~/.ssh/work -o BatchMode=yes")
        );
        let n = quiet_env(None, true);
        assert_eq!(get(&n, "GIT_SSH_COMMAND"), None, "GIT_SSH left alone");
    }

    #[test]
    fn quiet_fetch_against_local_remotes() {
        let a = TestRepo::new();
        a.commit("init", &[("f.txt", "one\n")]);
        let repo = a.repo.clone();
        assert_eq!(run_quiet_fetch(&repo), Ok(QuietFetch::NoRemotes));

        // Push by path so local remote-tracking refs don't move.
        let bare = a.add_bare_origin();
        let bare = bare.to_str().unwrap();
        a.git(&["push", "-q", bare, "HEAD:refs/heads/main"]);
        a.git(&["push", "-q", bare, "HEAD:refs/heads/gone"]);
        assert_eq!(
            run_quiet_fetch(&repo),
            Ok(QuietFetch::Fetched { changed: true })
        );
        assert_eq!(
            run_quiet_fetch(&repo),
            Ok(QuietFetch::Fetched { changed: false })
        );
        // Prune: a branch deleted on the remote disappears locally. Deleted
        // in the bare repo itself: newer git also drops `origin/gone` when
        // pushing a deletion by path, which would leave nothing to prune.
        a.git(&["--git-dir", bare, "update-ref", "-d", "refs/heads/gone"]);
        assert_eq!(
            run_quiet_fetch(&repo),
            Ok(QuietFetch::Fetched { changed: true })
        );
        let refs = a.git(&["for-each-ref", "--format=%(refname)", "refs/remotes"]);
        assert!(!refs.contains("origin/gone"), "{refs}");
        assert!(refs.contains("origin/main"), "{refs}");

        // A broken remote fails with git's message instead of prompting.
        a.git(&["remote", "set-url", "origin", "/nonexistent/repo.git"]);
        let err = run_quiet_fetch(&repo).unwrap_err();
        assert!(!err.is_empty());
    }
}
