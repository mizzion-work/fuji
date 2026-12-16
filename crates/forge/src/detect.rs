//! Work out which forge a remote URL points at.

use crate::{ProviderKind, RemoteRepo};

/// Parse a remote URL (`https://`, `ssh://`, scp-style `git@host:path`).
/// `overrides` maps self-hosted hosts to a provider (e.g. a GitLab
/// instance at `git.example.com`). Returns `None` for unknown hosts.
pub fn parse_remote(
    remote: &str,
    url: &str,
    overrides: &[(String, ProviderKind)],
) -> Option<RemoteRepo> {
    let _ = (remote, url, overrides);
    None // TODO(m5-F): implemented by the forge agent
}
