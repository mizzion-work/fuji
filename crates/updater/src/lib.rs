//! Fuji's self-update, without GPUI.
//!
//! Releases are GitHub Releases of the Fuji repository. Each one carries,
//! each with a `<name>.sha256` next to it:
//!
//! - `Fuji-<version>-macos-<arch>.zip`: the signed, notarized, stapled
//!   `Fuji.app`, zipped with `ditto`;
//! - `Fuji-<version>-linux-<arch>.AppImage`, `….tar.gz` (a `fuji-<version>`
//!   folder with the binary) and `….deb`;
//! - `Fuji-<version>-windows-<arch>.zip` (`fuji.exe`) and
//!   `Fuji-<version>-windows-<arch>-setup.exe`.
//!
//! `<arch>` is `arm64` or `x86_64`. The tag is the version with a `v` in
//! front (`v0.2.0`, `v0.3.0-beta.1`).
//!
//! - [`release`]: list releases with the user's GitHub token (the repository
//!   is private), pick the newest one for a [`Channel`], download an asset
//!   and check its SHA-256.
//! - [`install`]: unpack the new copy next to the running one, check it
//!   (macOS: same Apple team, right bundle identifier, accepted by
//!   Gatekeeper), swap them and relaunch once the old process exits.
//!
//! Everything here blocks; the app runs it on its background executor.

pub mod install;
pub mod release;

use serde::{Deserialize, Serialize};

pub use semver::Version;

/// Which releases to offer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Channel {
    /// Releases that are not marked pre-release and have no pre-release
    /// version (`-beta.1`).
    #[default]
    Stable,
    /// Every published release, pre-releases included.
    Beta,
}

impl Channel {
    pub const ALL: [Channel; 2] = [Channel::Stable, Channel::Beta];

    pub fn label(self) -> &'static str {
        match self {
            Channel::Stable => "Stable",
            Channel::Beta => "Beta",
        }
    }
}

/// The version of a tag or version string (`v1.2.3`, `1.2.3-beta.1`).
pub fn parse_version(text: &str) -> Option<Version> {
    let t = text.trim();
    let t = t
        .strip_prefix('v')
        .or_else(|| t.strip_prefix('V'))
        .unwrap_or(t);
    Version::parse(t).ok()
}

/// Errors from checking, downloading and installing. The messages are shown
/// to the user as they are.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// No GitHub token anywhere (the repository is private).
    #[error("no GitHub token")]
    NoToken,
    /// 401/403.
    #[error("GitHub refused the token: {0}")]
    Unauthorized(String),
    /// 404: wrong repository, or the token can't see it.
    #[error("GitHub has no {0} that this token can see")]
    NotFound(String),
    #[error("GitHub rate limit reached, try again later")]
    RateLimited,
    #[error("network error: {0}")]
    Network(String),
    #[error("{status} from GitHub: {message}")]
    Http { status: u16, message: String },
    #[error("couldn't read GitHub's answer: {0}")]
    Parse(String),
    /// The release has the app but no `.sha256` next to it.
    #[error("the release has no checksum for {0}")]
    MissingChecksum(String),
    #[error("the download is damaged (checksum {actual}, expected {expected})")]
    Checksum { expected: String, actual: String },
    /// Running from `cargo run` or a bare binary, not from `Fuji.app` (or,
    /// off macOS, not a release build).
    #[error("this copy of Fuji doesn't update itself")]
    NotBundled,
    /// This copy is unsigned and was built without a team ID, so there is
    /// nothing to compare the update's signature with.
    #[error("this copy of Fuji isn't signed, so it can't check who signed the update")]
    Unsigned,
    /// Installed by a package manager (`.deb`), which updates it.
    #[error("Fuji was installed with a package")]
    Packaged,
    #[error("Fuji can't write to {0}")]
    NotWritable(String),
    /// The new app failed a signature, identity or Gatekeeper check.
    #[error("the update failed verification: {0}")]
    Verify(String),
    #[error("{0}")]
    Io(String),
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        assert_eq!(parse_version("v0.2.0"), Some(Version::new(0, 2, 0)));
        assert_eq!(parse_version(" 1.0.0 "), Some(Version::new(1, 0, 0)));
        let beta = parse_version("v0.3.0-beta.2").unwrap();
        assert!(!beta.pre.is_empty());
        assert!(beta < Version::new(0, 3, 0));
        assert!(beta > Version::new(0, 2, 9));
        assert!(parse_version("v0.3.0-beta.10").unwrap() > beta);
        assert_eq!(parse_version("nightly"), None);
    }

    #[test]
    fn channel_serde() {
        assert_eq!(serde_json::to_string(&Channel::Beta).unwrap(), "\"beta\"");
        let c: Channel = serde_json::from_str("\"stable\"").unwrap();
        assert_eq!(c, Channel::Stable);
    }
}
