//! Credentials for a forge host.
//!
//! Lookup order used by [`find`]: an explicit token saved by the app
//! (passed in by the caller), then environment variables
//! (`GITHUB_TOKEN`/`GH_TOKEN`, `GITLAB_TOKEN`, `BITBUCKET_TOKEN`,
//! `AZURE_DEVOPS_TOKEN`), then `git credential fill` for the host (which
//! reuses whatever the user's credential helper / osxkeychain holds).

use crate::{ProviderKind, Result};
use std::path::Path;

/// How to authenticate HTTP calls.
#[derive(Clone, PartialEq, Eq)]
pub enum Credentials {
    /// `Authorization: Bearer <token>` (GitHub, GitLab PAT/OAuth, Bitbucket
    /// access token).
    Bearer(String),
    /// `Authorization: Basic base64(user:secret)` (Bitbucket app password,
    /// Azure PAT with any user name).
    Basic { user: String, secret: String },
    /// No credentials (public read-only access).
    None,
}

impl std::fmt::Debug for Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Credentials::Bearer(_) => f.write_str("Bearer(***)"),
            Credentials::Basic { user, .. } => write!(f, "Basic({user}, ***)"),
            Credentials::None => f.write_str("None"),
        }
    }
}

/// Where credentials were found (for showing to the user).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Saved,
    Environment,
    GitCredentialHelper,
}

/// Environment variables checked for a provider, in order.
pub fn env_vars(kind: ProviderKind) -> &'static [&'static str] {
    match kind {
        ProviderKind::GitHub => &["GITHUB_TOKEN", "GH_TOKEN"],
        ProviderKind::GitLab => &["GITLAB_TOKEN"],
        ProviderKind::Bitbucket => &["BITBUCKET_TOKEN"],
        ProviderKind::Azure => &["AZURE_DEVOPS_TOKEN", "AZURE_DEVOPS_EXT_PAT"],
    }
}

/// Wrap a raw secret the way each provider expects.
pub fn from_token(kind: ProviderKind, user: Option<&str>, token: &str) -> Credentials {
    match (kind, user) {
        (ProviderKind::Azure, u) => Credentials::Basic {
            user: u.unwrap_or("").to_string(),
            secret: token.to_string(),
        },
        (ProviderKind::Bitbucket, Some(u)) => Credentials::Basic {
            user: u.to_string(),
            secret: token.to_string(),
        },
        _ => Credentials::Bearer(token.to_string()),
    }
}

/// Find credentials for `host`. `saved` is a token the app stored itself.
/// `repo_dir` is used to run `git credential fill`.
pub fn find(
    kind: ProviderKind,
    host: &str,
    saved: Option<&str>,
    repo_dir: Option<&Path>,
) -> Result<Option<(Credentials, Source)>> {
    if let Some(t) = saved.filter(|t| !t.is_empty()) {
        return Ok(Some((from_token(kind, None, t), Source::Saved)));
    }
    for var in env_vars(kind) {
        if let Ok(v) = std::env::var(var)
            && !v.trim().is_empty()
        {
            return Ok(Some((
                from_token(kind, None, v.trim()),
                Source::Environment,
            )));
        }
    }
    if let Some((user, secret)) = git_credential_fill(host, repo_dir) {
        let creds = match kind {
            ProviderKind::GitHub | ProviderKind::GitLab => Credentials::Bearer(secret),
            _ => Credentials::Basic { user, secret },
        };
        return Ok(Some((creds, Source::GitCredentialHelper)));
    }
    Ok(None)
}

/// Ask git's credential helpers for `https://host` without prompting.
/// Returns (username, password).
pub fn git_credential_fill(host: &str, repo_dir: Option<&Path>) -> Option<(String, String)> {
    use std::io::Write;
    use std::process::Stdio;
    let mut cmd = git_core::tools::command("git");
    if let Some(d) = repo_dir {
        cmd.current_dir(d);
    }
    let mut child = cmd
        .args(["-c", "credential.interactive=false", "credential", "fill"])
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ASKPASS", "/usr/bin/false")
        .env("SSH_ASKPASS", "/usr/bin/false")
        .env_remove("FUJI_ASKPASS_SOCKET")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let input = format!("protocol=https\nhost={host}\n\n");
    child.stdin.take()?.write_all(input.as_bytes()).ok()?;
    let out = child.wait_with_output().ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut user = String::new();
    let mut pass = None;
    for line in text.lines() {
        if let Some(v) = line.strip_prefix("username=") {
            user = v.to_string();
        } else if let Some(v) = line.strip_prefix("password=") {
            pass = Some(v.to_string());
        }
    }
    pass.filter(|p| !p.is_empty()).map(|p| (user, p))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_hides_secrets() {
        let c = Credentials::Basic {
            user: "u".into(),
            secret: "s3cret".into(),
        };
        assert!(!format!("{c:?}").contains("s3cret"));
        assert!(!format!("{:?}", Credentials::Bearer("tok".into())).contains("tok"));
    }

    #[test]
    fn azure_tokens_are_basic() {
        assert!(matches!(
            from_token(ProviderKind::Azure, None, "x"),
            Credentials::Basic { .. }
        ));
        assert!(matches!(
            from_token(ProviderKind::GitHub, None, "x"),
            Credentials::Bearer(_)
        ));
    }
}
