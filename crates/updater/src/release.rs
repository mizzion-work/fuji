//! GitHub Releases: list, pick for a channel, download.

use std::fs::File;
use std::io::{Read as _, Write as _};
use std::path::Path;
use std::time::Duration;

use serde::Deserialize;
use sha2::{Digest as _, Sha256};

use crate::{Channel, Error, Result, Version, parse_version};

/// Where releases come from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    /// `https://api.github.com`, or a mock server in tests.
    pub api_base: String,
    pub owner: String,
    pub repo: String,
}

/// The repository Fuji ships from.
pub const OWNER: &str = "mizzion-work";
pub const REPO: &str = "fuji";

impl Default for Source {
    /// mizzion-work/fuji on github.com. `FUJI_UPDATE_REPO=owner/repo` and
    /// `FUJI_UPDATE_API=https://…` override it (for testing a fork).
    fn default() -> Self {
        let (mut owner, mut repo) = (OWNER.to_string(), REPO.to_string());
        if let Ok(v) = std::env::var("FUJI_UPDATE_REPO")
            && let Some((o, r)) = v.trim().split_once('/')
            && !o.is_empty()
            && !r.is_empty()
        {
            owner = o.to_string();
            repo = r.to_string();
        }
        let api_base = std::env::var("FUJI_UPDATE_API")
            .ok()
            .map(|v| v.trim().trim_end_matches('/').to_string())
            .filter(|v| v.starts_with("https://") || v.starts_with("http://"))
            .unwrap_or_else(|| "https://api.github.com".to_string());
        Source {
            api_base,
            owner,
            repo,
        }
    }
}

impl Source {
    /// `owner/repo`.
    pub fn slug(&self) -> String {
        format!("{}/{}", self.owner, self.repo)
    }

    /// The releases page on the web (github.com only).
    pub fn releases_page(&self) -> String {
        format!("https://github.com/{}/releases", self.slug())
    }
}

/// A release as GitHub returns it (the fields we use).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Release {
    pub tag_name: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub draft: bool,
    #[serde(default)]
    pub prerelease: bool,
    #[serde(default)]
    pub html_url: String,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub assets: Vec<Asset>,
}

/// A file attached to a release.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Asset {
    pub id: u64,
    pub name: String,
    #[serde(default)]
    pub size: u64,
    /// API URL of the asset (download it with `Accept:
    /// application/octet-stream`; works for private repositories).
    pub url: String,
}

/// A release that is newer than the running version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Update {
    pub version: Version,
    pub tag: String,
    pub prerelease: bool,
    /// Release notes (Markdown), possibly empty.
    pub notes: String,
    /// The release on github.com.
    pub page: String,
    /// The download for this platform (see [`crate::install::Layout::asset_suffix`]).
    pub archive: Asset,
    /// `<archive>.sha256`.
    pub checksum: Option<Asset>,
}

/// Architecture as it appears in asset names (`arm64`, `x86_64`).
pub fn arch() -> &'static str {
    match std::env::consts::ARCH {
        "aarch64" => "arm64",
        other => other,
    }
}

/// `Fuji-0.2.0-macos-arm64.zip` for suffix `macos-arm64.zip`.
pub fn archive_name(version: &Version, suffix: &str) -> String {
    format!("Fuji-{version}-{suffix}")
}

/// The newest release on `channel` that is newer than `current` and has a
/// download ending in `suffix` (`macos-arm64.zip`,
/// `linux-x86_64.AppImage`…). Drafts never count (a token with push
/// access sees them).
pub fn pick(
    releases: &[Release],
    channel: Channel,
    current: &Version,
    suffix: &str,
) -> Option<Update> {
    releases
        .iter()
        .filter(|r| !r.draft)
        .filter_map(|r| Some((r, parse_version(&r.tag_name)?)))
        .filter(|(r, v)| match channel {
            Channel::Stable => !r.prerelease && v.pre.is_empty(),
            Channel::Beta => true,
        })
        .filter(|(_, v)| v > current)
        .filter_map(|(r, v)| {
            let name = archive_name(&v, suffix);
            let archive = r.assets.iter().find(|a| a.name == name)?.clone();
            let sum_name = format!("{name}.sha256");
            let checksum = r.assets.iter().find(|a| a.name == sum_name).cloned();
            Some(Update {
                tag: r.tag_name.clone(),
                prerelease: r.prerelease || !v.pre.is_empty(),
                notes: r.body.clone().unwrap_or_default(),
                page: r.html_url.clone(),
                version: v,
                archive,
                checksum,
            })
        })
        .max_by(|a, b| a.version.cmp(&b.version))
}

/// The hash for `file_name` in a `shasum -a 256` file (`<hex>  <name>`
/// lines, or a bare hash).
pub fn parse_checksum(text: &str, file_name: &str) -> Option<String> {
    let is_hash = |s: &str| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit());
    let mut bare = None;
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let Some(hash) = parts.next().filter(|h| is_hash(h)) else {
            continue;
        };
        match parts.next() {
            Some(name) if name.trim_start_matches('*') == file_name => {
                return Some(hash.to_ascii_lowercase());
            }
            Some(_) => {}
            None => bare = bare.or(Some(hash.to_ascii_lowercase())),
        }
    }
    bare
}

/// Hex SHA-256 of a file.
pub fn sha256_file(path: &Path) -> Result<String> {
    let mut f = File::open(path)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(hex(&h.finalize()))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Largest app archive we accept.
const MAX_ARCHIVE: u64 = 1 << 30;

/// GitHub API client for one repository, with or without a token.
pub struct Client {
    source: Source,
    /// Sent as `Authorization: Bearer` when present. Public releases don't
    /// need it; it only raises GitHub's rate limit.
    token: Option<String>,
    agent: ureq::Agent,
}

impl Client {
    /// A client that sends `token` when it is `Some` and not blank.
    pub fn new(source: Source, token: Option<&str>) -> Self {
        let config = ureq::Agent::config_builder()
            .timeout_connect(Some(Duration::from_secs(20)))
            .timeout_recv_response(Some(Duration::from_secs(30)))
            .http_status_as_error(false)
            // Asset downloads redirect to a signed storage URL that must
            // not get the GitHub token.
            .redirect_auth_headers(ureq::config::RedirectAuthHeaders::Never)
            .user_agent("fuji-updater")
            .build();
        Client {
            source,
            token: token
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map(str::to_string),
            agent: config.into(),
        }
    }

    pub fn source(&self) -> &Source {
        &self.source
    }

    /// Whether requests carry a token.
    pub fn has_token(&self) -> bool {
        self.token.is_some()
    }

    fn get(&self, url: &str, accept: &str) -> Result<ureq::http::Response<ureq::Body>> {
        let mut req = self
            .agent
            .get(url)
            .header("Accept", accept)
            .header("X-GitHub-Api-Version", "2022-11-28");
        if let Some(token) = &self.token {
            req = req.header("Authorization", &format!("Bearer {token}"));
        }
        let resp = req.call().map_err(|e| Error::Network(e.to_string()))?;
        let status = resp.status().as_u16();
        if (200..300).contains(&status) {
            return Ok(resp);
        }
        let remaining = resp
            .headers()
            .get("x-ratelimit-remaining")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let mut resp = resp;
        let body = resp
            .body_mut()
            .with_config()
            .limit(64 * 1024)
            .read_to_string()
            .unwrap_or_default();
        let message = serde_json::from_str::<serde_json::Value>(&body)
            .ok()
            .and_then(|v| v.get("message")?.as_str().map(str::to_string))
            .unwrap_or_else(|| body.trim().chars().take(200).collect());
        Err(match status {
            403 | 429 if remaining.as_deref() == Some("0") => Error::RateLimited,
            401 | 403 => Error::Unauthorized(message),
            404 => Error::NotFound(self.source.slug()),
            _ => Error::Http { status, message },
        })
    }

    /// Recent releases, newest first (drafts included when the token may
    /// see them; [`pick`] skips them).
    pub fn releases(&self) -> Result<Vec<Release>> {
        let url = format!(
            "{}/repos/{}/{}/releases?per_page=50",
            self.source.api_base, self.source.owner, self.source.repo
        );
        let mut resp = self.get(&url, "application/vnd.github+json")?;
        let body = resp
            .body_mut()
            .with_config()
            .limit(16 << 20)
            .read_to_vec()
            .map_err(|e| Error::Network(e.to_string()))?;
        serde_json::from_slice(&body).map_err(|e| Error::Parse(e.to_string()))
    }

    /// A small text asset (the checksum file).
    pub fn asset_text(&self, asset: &Asset) -> Result<String> {
        let mut resp = self.get(&asset.url, "application/octet-stream")?;
        resp.body_mut()
            .with_config()
            .limit(64 * 1024)
            .read_to_string()
            .map_err(|e| Error::Network(e.to_string()))
    }

    /// Downloads `asset` to `dest` (through `dest.part`) and returns its
    /// hex SHA-256. `progress(done, total)` is called as bytes arrive;
    /// `total` is 0 when unknown.
    pub fn download(
        &self,
        asset: &Asset,
        dest: &Path,
        progress: &mut dyn FnMut(u64, u64),
    ) -> Result<String> {
        if let Some(dir) = dest.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let part = dest.with_extension("part");
        let mut resp = self.get(&asset.url, "application/octet-stream")?;
        let total = resp
            .headers()
            .get("content-length")
            .and_then(|v| v.to_str().ok()?.parse::<u64>().ok())
            .unwrap_or(asset.size);
        let mut reader = resp.body_mut().with_config().limit(MAX_ARCHIVE).reader();
        let mut out = File::create(&part)?;
        let mut h = Sha256::new();
        let mut buf = vec![0u8; 64 * 1024];
        let mut done = 0u64;
        progress(0, total);
        loop {
            let n = reader
                .read(&mut buf)
                .map_err(|e| Error::Network(e.to_string()))?;
            if n == 0 {
                break;
            }
            out.write_all(&buf[..n])?;
            h.update(&buf[..n]);
            done += n as u64;
            progress(done, total);
        }
        out.sync_all()?;
        drop(out);
        std::fs::rename(&part, dest)?;
        Ok(hex(&h.finalize()))
    }
}

/// Downloads `update`'s app to `dir` and checks it against the release's
/// checksum file. Reuses a file already there with the right hash. Returns
/// the archive's path.
pub fn fetch_verified(
    client: &Client,
    update: &Update,
    dir: &Path,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<std::path::PathBuf> {
    let name = &update.archive.name;
    let sum = update
        .checksum
        .as_ref()
        .ok_or_else(|| Error::MissingChecksum(name.clone()))?;
    let expected = parse_checksum(&client.asset_text(sum)?, name)
        .ok_or_else(|| Error::MissingChecksum(name.clone()))?;
    let dest = dir.join(name);
    if dest.is_file() && sha256_file(&dest).is_ok_and(|h| h == expected) {
        return Ok(dest);
    }
    let actual = client.download(&update.archive, &dest, progress)?;
    if actual != expected {
        let _ = std::fs::remove_file(&dest);
        return Err(Error::Checksum { expected, actual });
    }
    Ok(dest)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asset(id: u64, name: &str) -> Asset {
        Asset {
            id,
            name: name.into(),
            size: 10,
            url: format!("https://api.example/assets/{id}"),
        }
    }

    fn release(tag: &str, prerelease: bool, draft: bool, arch: &str) -> Release {
        let v = parse_version(tag).unwrap();
        let zip = archive_name(&v, &format!("macos-{arch}.zip"));
        Release {
            tag_name: tag.into(),
            name: None,
            draft,
            prerelease,
            html_url: format!("https://github.com/o/r/releases/tag/{tag}"),
            body: Some(format!("notes for {tag}")),
            assets: vec![asset(1, &zip), asset(2, &format!("{zip}.sha256"))],
        }
    }

    #[test]
    fn asset_names() {
        assert_eq!(
            archive_name(&Version::parse("0.2.0-beta.1").unwrap(), "macos-arm64.zip"),
            "Fuji-0.2.0-beta.1-macos-arm64.zip"
        );
        assert_eq!(
            archive_name(&Version::new(1, 0, 0), "linux-x86_64.AppImage"),
            "Fuji-1.0.0-linux-x86_64.AppImage"
        );
    }

    #[test]
    fn stable_skips_prereleases_and_drafts() {
        let rels = vec![
            release("v0.4.0", false, true, "arm64"),
            release("v0.3.0-beta.1", true, false, "arm64"),
            // A pre-release version not flagged as one still isn't stable.
            release("v0.3.0-rc.1", false, false, "arm64"),
            release("v0.2.0", false, false, "arm64"),
            release("v0.1.5", false, false, "arm64"),
        ];
        let cur = Version::new(0, 1, 0);
        let u = pick(&rels, Channel::Stable, &cur, "macos-arm64.zip").unwrap();
        assert_eq!(u.version, Version::new(0, 2, 0));
        assert!(!u.prerelease);
        assert_eq!(u.notes, "notes for v0.2.0");
        assert!(u.checksum.is_some());
        let b = pick(&rels, Channel::Beta, &cur, "macos-arm64.zip").unwrap();
        assert_eq!(b.tag, "v0.3.0-rc.1");
        assert!(b.prerelease);
    }

    #[test]
    fn nothing_newer() {
        let rels = vec![release("v0.2.0", false, false, "arm64")];
        assert_eq!(
            pick(&rels, Channel::Beta, &Version::new(0, 2, 0), "macos-arm64.zip"),
            None
        );
        assert_eq!(
            pick(&rels, Channel::Stable, &Version::new(0, 3, 0), "macos-arm64.zip"),
            None
        );
    }

    #[test]
    fn beta_user_moves_to_the_final_release() {
        let rels = vec![
            release("v0.3.0", false, false, "arm64"),
            release("v0.3.0-beta.2", true, false, "arm64"),
        ];
        let cur = parse_version("0.3.0-beta.2").unwrap();
        let u = pick(&rels, Channel::Stable, &cur, "macos-arm64.zip").unwrap();
        assert_eq!(u.tag, "v0.3.0");
    }

    #[test]
    fn needs_an_app_for_this_arch() {
        let rels = vec![
            release("v0.3.0", false, false, "x86_64"),
            release("v0.2.0", false, false, "arm64"),
        ];
        let u = pick(&rels, Channel::Stable, &Version::new(0, 1, 0), "macos-arm64.zip").unwrap();
        assert_eq!(u.tag, "v0.2.0");
        let mut bad = release("v0.5.0", false, false, "arm64");
        bad.tag_name = "latest".into();
        assert_eq!(
            pick(&[bad], Channel::Beta, &Version::new(0, 1, 0), "macos-arm64.zip"),
            None
        );
    }

    #[test]
    fn checksum_files() {
        let h = "a".repeat(64);
        let other = "b".repeat(64);
        let text = format!("{other}  other.zip\n{h}  Fuji.zip\n");
        assert_eq!(parse_checksum(&text, "Fuji.zip"), Some(h.clone()));
        assert_eq!(
            parse_checksum(&format!("{h} *Fuji.zip"), "Fuji.zip"),
            Some(h.clone())
        );
        assert_eq!(
            parse_checksum(&format!("{}\n", h.to_uppercase()), "x"),
            Some(h)
        );
        assert_eq!(parse_checksum("nope  Fuji.zip", "Fuji.zip"), None);
        assert_eq!(
            parse_checksum(&format!("{other}  other.zip"), "Fuji.zip"),
            None
        );
    }

    // ---------------------------------------------------------- mock server

    use std::sync::{Arc, Mutex};

    /// Serves the GitHub API for one release with a real archive, records
    /// the requests' Authorization headers.
    fn serve(
        archive: Vec<u8>,
        checksum: String,
        status: u16,
    ) -> (String, Arc<Mutex<Vec<(String, Option<String>)>>>) {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let base = format!("http://{}", server.server_addr());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        let base2 = base.clone();
        std::thread::spawn(move || {
            for req in server.incoming_requests() {
                let auth = req
                    .headers()
                    .iter()
                    .find(|h| h.field.equiv("Authorization"))
                    .map(|h| h.value.to_string());
                let url = req.url().to_string();
                log.lock().unwrap().push((url.clone(), auth));
                let resp = if status != 200 {
                    tiny_http::Response::from_string(r#"{"message":"Bad credentials"}"#)
                        .with_status_code(status)
                } else if url.starts_with("/repos/o/r/releases") {
                    let body = serde_json::json!([{
                        "tag_name": "v9.0.0",
                        "draft": false,
                        "prerelease": false,
                        "html_url": "https://github.com/o/r/releases/tag/v9.0.0",
                        "body": "new",
                        "assets": [
                            {"id": 1, "name": format!("Fuji-9.0.0-macos-{}.zip", arch()),
                             "size": archive.len(), "url": format!("{base2}/assets/1")},
                            {"id": 2, "name": format!("Fuji-9.0.0-macos-{}.zip.sha256", arch()),
                             "size": 90, "url": format!("{base2}/assets/2")},
                        ]
                    }]);
                    tiny_http::Response::from_string(body.to_string())
                } else if url == "/assets/1" {
                    tiny_http::Response::from_data(archive.clone())
                } else if url == "/assets/2" {
                    tiny_http::Response::from_string(checksum.clone())
                } else {
                    tiny_http::Response::from_string("{}").with_status_code(404)
                };
                let _ = req.respond(resp);
            }
        });
        (base, seen)
    }

    fn source(base: &str) -> Source {
        Source {
            api_base: base.into(),
            owner: "o".into(),
            repo: "r".into(),
        }
    }

    #[test]
    fn check_and_download() {
        let data = b"pretend this is Fuji.app".repeat(1000);
        let mut h = Sha256::new();
        h.update(&data);
        let name = format!("Fuji-9.0.0-macos-{}.zip", arch());
        let sum = format!("{}  {name}\n", hex(&h.finalize()));
        let (base, seen) = serve(data.clone(), sum, 200);
        let client = Client::new(source(&base), Some("tok"));
        let rels = client.releases().unwrap();
        let u = pick(&rels, Channel::Stable, &Version::new(0, 1, 0), &format!("macos-{}.zip", arch())).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let mut last = (0, 0);
        let path = fetch_verified(&client, &u, dir.path(), &mut |d, t| last = (d, t)).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), data);
        assert_eq!(last, (data.len() as u64, data.len() as u64));
        assert!(!path.with_extension("part").exists());
        for (_, auth) in seen.lock().unwrap().iter() {
            assert_eq!(auth.as_deref(), Some("Bearer tok"));
        }
        // A second fetch reuses the verified file.
        let n = seen.lock().unwrap().len();
        fetch_verified(&client, &u, dir.path(), &mut |_, _| {}).unwrap();
        assert_eq!(seen.lock().unwrap().len(), n + 1, "only the checksum again");
    }

    #[test]
    fn damaged_download_is_removed() {
        let name = format!("Fuji-9.0.0-macos-{}.zip", arch());
        let (base, _) = serve(b"data".to_vec(), format!("{}  {name}", "0".repeat(64)), 200);
        let client = Client::new(source(&base), Some("tok"));
        let u = pick(
            &client.releases().unwrap(),
            Channel::Beta,
            &Version::new(0, 1, 0),
            &format!("macos-{}.zip", arch()),
        )
        .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let err = fetch_verified(&client, &u, dir.path(), &mut |_, _| {}).unwrap_err();
        assert!(matches!(err, Error::Checksum { .. }));
        assert!(!dir.path().join(&name).exists());
    }

    #[test]
    fn missing_checksum_is_refused() {
        let (base, _) = serve(b"data".to_vec(), String::new(), 200);
        let client = Client::new(source(&base), Some("tok"));
        let mut u = pick(
            &client.releases().unwrap(),
            Channel::Beta,
            &Version::new(0, 1, 0),
            &format!("macos-{}.zip", arch()),
        )
        .unwrap();
        let dir = tempfile::tempdir().unwrap();
        assert!(matches!(
            fetch_verified(&client, &u, dir.path(), &mut |_, _| {}),
            Err(Error::MissingChecksum(_))
        ));
        u.checksum = None;
        assert!(matches!(
            fetch_verified(&client, &u, dir.path(), &mut |_, _| {}),
            Err(Error::MissingChecksum(_))
        ));
    }

    #[test]
    fn works_without_a_token() {
        let data = b"public release".repeat(100);
        let mut h = Sha256::new();
        h.update(&data);
        let name = format!("Fuji-9.0.0-macos-{}.zip", arch());
        let sum = format!("{}  {name}\n", hex(&h.finalize()));
        let (base, seen) = serve(data.clone(), sum, 200);
        for token in [None, Some(""), Some("  ")] {
            let client = Client::new(source(&base), token);
            assert!(!client.has_token());
            let u = pick(
                &client.releases().unwrap(),
                Channel::Stable,
                &Version::new(0, 1, 0),
                &format!("macos-{}.zip", arch()),
            )
            .unwrap();
            let dir = tempfile::tempdir().unwrap();
            let path = fetch_verified(&client, &u, dir.path(), &mut |_, _| {}).unwrap();
            assert_eq!(std::fs::read(&path).unwrap(), data);
        }
        let seen = seen.lock().unwrap();
        assert!(!seen.is_empty());
        assert!(
            seen.iter().all(|(_, auth)| auth.is_none()),
            "no Authorization header without a token"
        );
    }

    #[test]
    fn http_errors() {
        let (base, _) = serve(Vec::new(), String::new(), 401);
        let e = Client::new(source(&base), Some("bad"))
            .releases()
            .unwrap_err();
        assert_eq!(e, Error::Unauthorized("Bad credentials".into()));
        let (base, _) = serve(Vec::new(), String::new(), 404);
        let e = Client::new(source(&base), Some("t"))
            .releases()
            .unwrap_err();
        assert_eq!(e, Error::NotFound("o/r".into()));
    }
}
