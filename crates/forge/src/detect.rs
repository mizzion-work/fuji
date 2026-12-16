//! Work out which forge a remote URL points at.
//!
//! Field mapping of the returned [`RemoteRepo`]:
//!
//! | provider | `owner` | `name` | `api_base` |
//! |---|---|---|---|
//! | GitHub | owner | repo | `https://api.github.com`; Enterprise (`*github*` host): `https://{host}/api/v3` |
//! | GitLab | full namespace (`group/sub`) | project | `https://{host}/api/v4` |
//! | Bitbucket Cloud | workspace | repo slug | `https://api.bitbucket.org/2.0` |
//! | Azure DevOps | `"{org}/{project}"` | repo | `https://dev.azure.com/{org}` |
//!
//! `host` is the web host without userinfo or port (`github.com`,
//! `dev.azure.com`, `{org}.visualstudio.com`). `.git` suffixes are stripped
//! and Azure path segments are percent-decoded (`My%20Project`).
//!
//! Self-hosted instances reached over `http://` or on a non-default port
//! keep that scheme and port in `api_base` (an SSH port never does).

use crate::{ProviderKind, RemoteRepo};

/// The pieces of a remote URL.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Parsed {
    /// `http`/`https` for web URLs, `ssh` otherwise.
    scheme: String,
    /// Lower-cased host without userinfo or port.
    host: String,
    /// Port of an `http(s)` URL, when given.
    web_port: Option<u16>,
    /// User name of the authority (`org` in `org@vs-ssh.visualstudio.com`).
    user: Option<String>,
    /// Path segments (no empty ones), last one without `.git`.
    segments: Vec<String>,
}

/// `(user, host)` of `[user[:password]@]host`.
fn split_user(authority: &str) -> (Option<String>, &str) {
    match authority.rsplit_once('@') {
        Some((user, host)) => {
            let user = user.split(':').next().unwrap_or("");
            ((!user.is_empty()).then(|| user.to_string()), host)
        }
        None => (None, authority),
    }
}

fn split_url(url: &str) -> Option<Parsed> {
    let url = url.trim();
    let (scheme, rest) = if let Some((scheme, rest)) = url.split_once("://") {
        (scheme.to_ascii_lowercase(), rest)
    } else {
        // scp-style `[user@]host:path`: a ':' before any '/'.
        let colon = url.find(':')?;
        if url[..colon].contains('/') || colon == 0 {
            return None;
        }
        let (authority, path) = (&url[..colon], &url[colon + 1..]);
        let (user, host) = split_user(authority);
        return Some(Parsed {
            scheme: "ssh".into(),
            host: host.to_ascii_lowercase(),
            web_port: None,
            user,
            segments: segments(path),
        });
    };
    let scheme = match scheme.as_str() {
        "http" | "https" => scheme,
        "ssh" | "git" | "git+ssh" | "ssh+git" => "ssh".into(),
        _ => return None,
    };
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    let (user, hostport) = split_user(authority);
    let (host, port) = match hostport.rsplit_once(':') {
        Some((h, p)) if !p.is_empty() && p.bytes().all(|c| c.is_ascii_digit()) => {
            (h, p.parse::<u16>().ok())
        }
        _ => (hostport, None),
    };
    let host = host.to_ascii_lowercase();
    if host.is_empty() {
        return None;
    }
    let default_port = match scheme.as_str() {
        "http" => Some(80),
        "https" => Some(443),
        _ => None,
    };
    let web_port = match (scheme.as_str(), port) {
        ("http" | "https", Some(p)) if Some(p) != default_port => Some(p),
        _ => None,
    };
    Some(Parsed {
        scheme,
        host,
        web_port,
        user,
        segments: segments(path),
    })
}

fn segments(path: &str) -> Vec<String> {
    let path = path.split(['?', '#']).next().unwrap_or("");
    let mut segs: Vec<String> = path
        .split('/')
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    if let Some(last) = segs.last_mut() {
        if let Some(stripped) = last.strip_suffix(".git") {
            *last = stripped.to_string();
        }
        if last.is_empty() {
            segs.pop();
        }
    }
    segs
}

/// Decodes `%XX` escapes (invalid ones are kept as they are).
fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2]))
        {
            out.push(h * 16 + l);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| s.to_string())
}

fn hex(c: u8) -> Option<u8> {
    (c as char).to_digit(16).map(|d| d as u8)
}

/// Which provider a host belongs to, without overrides.
fn kind_for_host(host: &str) -> Option<ProviderKind> {
    if host == "github.com" || host == "www.github.com" || host.contains("github") {
        Some(ProviderKind::GitHub)
    } else if host == "gitlab.com" || host.contains("gitlab") {
        Some(ProviderKind::GitLab)
    } else if host == "bitbucket.org" || host == "www.bitbucket.org" {
        Some(ProviderKind::Bitbucket)
    } else if host == "dev.azure.com"
        || host == "ssh.dev.azure.com"
        || host.ends_with(".visualstudio.com")
    {
        Some(ProviderKind::Azure)
    } else {
        None
    }
}

/// `scheme://host[:port]` for API URLs of self-hosted instances.
fn web_root(p: &Parsed) -> String {
    let scheme = if p.scheme == "http" { "http" } else { "https" };
    match p.web_port {
        Some(port) => format!("{scheme}://{}:{port}", p.host),
        None => format!("{scheme}://{}", p.host),
    }
}

/// Parse a remote URL (`https://`, `ssh://`, scp-style `git@host:path`).
/// `overrides` maps self-hosted hosts to a provider (e.g. a GitLab
/// instance at `git.example.com`). Returns `None` for unknown hosts.
pub fn parse_remote(
    remote: &str,
    url: &str,
    overrides: &[(String, ProviderKind)],
) -> Option<RemoteRepo> {
    let p = split_url(url)?;
    let overridden = overrides
        .iter()
        .find(|(h, _)| h.trim().eq_ignore_ascii_case(&p.host))
        .map(|(_, k)| *k);
    let kind = overridden.or_else(|| kind_for_host(&p.host))?;
    let make = |host: String, api_base: String, owner: String, name: String| {
        (!owner.is_empty() && !name.is_empty()).then(|| RemoteRepo {
            kind,
            host,
            api_base,
            owner,
            name,
            remote: remote.to_string(),
        })
    };
    let segs = &p.segments;
    match kind {
        ProviderKind::GitHub => {
            if segs.len() < 2 {
                return None;
            }
            let (host, api) = if p.host == "github.com" || p.host == "www.github.com" {
                (
                    "github.com".to_string(),
                    "https://api.github.com".to_string(),
                )
            } else {
                (p.host.clone(), format!("{}/api/v3", web_root(&p)))
            };
            make(host, api, segs[0].clone(), segs[1].clone())
        }
        ProviderKind::GitLab => {
            if segs.len() < 2 {
                return None;
            }
            let (ns, name) = segs.split_at(segs.len() - 1);
            make(
                p.host.clone(),
                format!("{}/api/v4", web_root(&p)),
                ns.join("/"),
                name[0].clone(),
            )
        }
        ProviderKind::Bitbucket => {
            if segs.len() < 2 {
                return None;
            }
            let (host, api) = if p.host == "bitbucket.org" || p.host == "www.bitbucket.org" {
                (
                    "bitbucket.org".to_string(),
                    "https://api.bitbucket.org/2.0".to_string(),
                )
            } else {
                (p.host.clone(), format!("{}/api/2.0", web_root(&p)))
            };
            make(host, api, segs[0].clone(), segs[1].clone())
        }
        ProviderKind::Azure => azure(&p, overridden.is_some(), make),
    }
}

/// Azure DevOps URL shapes:
/// * `https://[org@]dev.azure.com/{org}/{project}/_git/{repo}`
/// * `https://{org}.visualstudio.com/[DefaultCollection/]{project}/_git/{repo}`
/// * `git@ssh.dev.azure.com:v3/{org}/{project}/{repo}`
/// * `{org}@vs-ssh.visualstudio.com:v3/{org}/{project}/{repo}`
/// * Azure DevOps Server (override): `https://host/{collection}/{project}/_git/{repo}`
fn azure(
    p: &Parsed,
    overridden: bool,
    make: impl Fn(String, String, String, String) -> Option<RemoteRepo>,
) -> Option<RemoteRepo> {
    let segs: Vec<String> = p.segments.iter().map(|s| percent_decode(s)).collect();
    let after_marker = |segs: &[String]| -> Option<(Vec<String>, String)> {
        let i = segs.iter().position(|s| s == "_git" || s == "_ssh")?;
        let repo = segs.get(i + 1)?.clone();
        Some((segs[..i].to_vec(), repo))
    };
    // SSH v3 forms.
    if segs.first().map(String::as_str) == Some("v3") && segs.len() >= 4 {
        let (org, project, repo) = (&segs[1], &segs[2], &segs[3]);
        let host = if p.host == "vs-ssh.visualstudio.com" {
            format!("{org}.visualstudio.com")
        } else if p.host == "ssh.dev.azure.com" {
            "dev.azure.com".to_string()
        } else {
            p.host.clone()
        };
        let api = if overridden && !host.ends_with("visualstudio.com") && host != "dev.azure.com" {
            format!("https://{host}/{org}")
        } else {
            format!("https://dev.azure.com/{org}")
        };
        return make(host, api, format!("{org}/{project}"), repo.clone());
    }
    if p.host == "vs-ssh.visualstudio.com" {
        // Old SSH form: `{org}@vs-ssh.visualstudio.com:22/[DefaultCollection/]{project}/_ssh/{repo}`.
        let org = p.user.clone()?;
        let (before, repo) = after_marker(&segs)?;
        let project = before
            .iter()
            .rfind(|s| !s.eq_ignore_ascii_case("DefaultCollection"))?;
        return make(
            format!("{org}.visualstudio.com"),
            format!("https://dev.azure.com/{org}"),
            format!("{org}/{project}"),
            repo,
        );
    }
    if let Some(org) = p
        .host
        .strip_suffix(".visualstudio.com")
        .filter(|o| *o != "vs-ssh")
    {
        // {org}.visualstudio.com/[DefaultCollection/]{project}/_git/{repo}
        let (before, repo) = after_marker(&segs)?;
        let before: Vec<&String> = before
            .iter()
            .filter(|s| !s.eq_ignore_ascii_case("DefaultCollection"))
            .collect();
        let project = before.last()?;
        return make(
            p.host.clone(),
            format!("https://dev.azure.com/{org}"),
            format!("{org}/{project}"),
            repo,
        );
    }
    // dev.azure.com/{org}/{project}/_git/{repo} (also Azure DevOps Server).
    let (before, repo) = after_marker(&segs)?;
    if before.len() < 2 {
        return None;
    }
    let org = &before[0];
    let project = &before[before.len() - 1];
    let api = if p.host == "dev.azure.com" {
        format!("https://dev.azure.com/{org}")
    } else {
        format!("{}/{org}", web_root(p))
    };
    make(p.host.clone(), api, format!("{org}/{project}"), repo)
}

/// Rank of a remote name for [`detect_all`]: `upstream`, `origin`, others.
fn remote_rank(name: &str) -> u8 {
    match name {
        "upstream" => 0,
        "origin" => 1,
        _ => 2,
    }
}

/// Sorts detected repos: `upstream`, `origin`, then the rest in their
/// original order.
pub fn order_remotes(repos: &mut [RemoteRepo]) {
    repos.sort_by_key(|r| remote_rank(&r.remote));
}

/// Every remote of `repo` that points at a known forge, ordered
/// `upstream`, `origin`, then the others (in `git remote` order).
pub fn detect_all(repo: &git_core::Repo, overrides: &[(String, ProviderKind)]) -> Vec<RemoteRepo> {
    let Ok(remotes) = git_core::remote::list_remotes(repo) else {
        return Vec::new();
    };
    let mut out: Vec<RemoteRepo> = remotes
        .iter()
        .filter_map(|r| parse_remote(&r.name, r.fetch_url.as_deref()?, overrides))
        .collect();
    order_remotes(&mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use ProviderKind::*;

    fn p(url: &str) -> RemoteRepo {
        parse_remote("origin", url, &[]).unwrap_or_else(|| panic!("no match for {url}"))
    }

    fn fields(r: &RemoteRepo) -> (ProviderKind, &str, &str, &str, &str) {
        (
            r.kind,
            r.host.as_str(),
            r.api_base.as_str(),
            r.owner.as_str(),
            r.name.as_str(),
        )
    }

    #[test]
    fn github_url_shapes() {
        let want = (
            GitHub,
            "github.com",
            "https://api.github.com",
            "octo",
            "hello-world",
        );
        for url in [
            "https://github.com/octo/hello-world.git",
            "https://github.com/octo/hello-world",
            "https://github.com/octo/hello-world/",
            "https://user:tok@github.com/octo/hello-world.git",
            "http://github.com/octo/hello-world",
            "https://github.com:443/octo/hello-world.git",
            "git@github.com:octo/hello-world.git",
            "github.com:octo/hello-world",
            "ssh://git@github.com/octo/hello-world.git",
            "ssh://git@github.com:22/octo/hello-world",
            "git://github.com/octo/hello-world.git",
            "  https://GitHub.com/octo/hello-world.git\n",
        ] {
            assert_eq!(fields(&p(url)), want, "{url}");
        }
        assert_eq!(p("git@github.com:o/r.git").remote, "origin");
    }

    #[test]
    fn github_enterprise() {
        let r = p("git@github.example.com:team/app.git");
        assert_eq!(
            fields(&r),
            (
                GitHub,
                "github.example.com",
                "https://github.example.com/api/v3",
                "team",
                "app"
            )
        );
        let r = p("https://github.corp.local:8443/team/app.git");
        assert_eq!(r.host, "github.corp.local");
        assert_eq!(r.api_base, "https://github.corp.local:8443/api/v3");
        // An SSH port never ends up in the API URL.
        let r = p("ssh://git@github.corp.local:2222/team/app.git");
        assert_eq!(r.api_base, "https://github.corp.local/api/v3");
    }

    #[test]
    fn gitlab_nested_groups() {
        assert_eq!(
            fields(&p("https://gitlab.com/group/sub/deeper/proj.git")),
            (
                GitLab,
                "gitlab.com",
                "https://gitlab.com/api/v4",
                "group/sub/deeper",
                "proj"
            )
        );
        assert_eq!(
            fields(&p("git@gitlab.com:group/proj.git")),
            (
                GitLab,
                "gitlab.com",
                "https://gitlab.com/api/v4",
                "group",
                "proj"
            )
        );
        assert_eq!(
            fields(&p("ssh://git@gitlab.example.org:2222/a/b/c.git")),
            (
                GitLab,
                "gitlab.example.org",
                "https://gitlab.example.org/api/v4",
                "a/b",
                "c"
            )
        );
        assert!(parse_remote("o", "https://gitlab.com/only", &[]).is_none());
    }

    #[test]
    fn bitbucket_cloud() {
        for url in [
            "https://alice@bitbucket.org/workspace/repo.git",
            "git@bitbucket.org:workspace/repo.git",
            "ssh://git@bitbucket.org/workspace/repo",
        ] {
            assert_eq!(
                fields(&p(url)),
                (
                    Bitbucket,
                    "bitbucket.org",
                    "https://api.bitbucket.org/2.0",
                    "workspace",
                    "repo"
                ),
                "{url}"
            );
        }
    }

    #[test]
    fn azure_devops_shapes() {
        let want = (
            Azure,
            "dev.azure.com",
            "https://dev.azure.com/contoso",
            "contoso/My Project",
            "web-app",
        );
        for url in [
            "https://contoso@dev.azure.com/contoso/My%20Project/_git/web-app",
            "https://dev.azure.com/contoso/My%20Project/_git/web-app",
            "https://dev.azure.com/contoso/My%20Project/_git/web-app/",
            "git@ssh.dev.azure.com:v3/contoso/My%20Project/web-app",
            "ssh://git@ssh.dev.azure.com/v3/contoso/My%20Project/web-app",
        ] {
            assert_eq!(fields(&p(url)), want, "{url}");
        }
        for url in [
            "https://contoso.visualstudio.com/My%20Project/_git/web-app",
            "https://contoso.visualstudio.com/DefaultCollection/My%20Project/_git/web-app",
            "https://contoso.visualstudio.com/defaultcollection/My%20Project/_git/web-app",
            "contoso@vs-ssh.visualstudio.com:v3/contoso/My%20Project/web-app",
            "ssh://contoso@vs-ssh.visualstudio.com:22/DefaultCollection/My%20Project/_ssh/web-app",
        ] {
            let r = p(url);
            assert_eq!(r.kind, Azure, "{url}");
            assert_eq!(r.api_base, "https://dev.azure.com/contoso", "{url}");
            assert_eq!(r.owner, "contoso/My Project", "{url}");
            assert_eq!(r.name, "web-app", "{url}");
        }
        assert_eq!(
            p("https://contoso.visualstudio.com/P/_git/r").host,
            "contoso.visualstudio.com"
        );
        assert_eq!(
            p("contoso@vs-ssh.visualstudio.com:v3/contoso/P/r").host,
            "contoso.visualstudio.com"
        );
        // Not a repository URL.
        assert!(parse_remote("o", "https://dev.azure.com/contoso/P", &[]).is_none());
    }

    #[test]
    fn overrides_map_self_hosted_hosts() {
        let ov = vec![
            ("git.example.com".to_string(), GitLab),
            ("code.corp".to_string(), GitHub),
            ("tfs.corp".to_string(), Azure),
        ];
        assert!(parse_remote("o", "git@git.example.com:team/app.git", &[]).is_none());
        let r = parse_remote("o", "git@git.example.com:team/sub/app.git", &ov).unwrap();
        assert_eq!(
            fields(&r),
            (
                GitLab,
                "git.example.com",
                "https://git.example.com/api/v4",
                "team/sub",
                "app"
            )
        );
        let r = parse_remote("o", "http://code.corp:8080/team/app", &ov).unwrap();
        assert_eq!(r.kind, GitHub);
        assert_eq!(r.api_base, "http://code.corp:8080/api/v3");
        let r = parse_remote("o", "https://tfs.corp/Coll/Proj/_git/repo", &ov).unwrap();
        assert_eq!(
            fields(&r),
            (
                Azure,
                "tfs.corp",
                "https://tfs.corp/Coll",
                "Coll/Proj",
                "repo"
            )
        );
        // Overrides win over host-name guesses and match case-insensitively.
        let ov = vec![("GitHub.Example.com".to_string(), GitLab)];
        assert_eq!(
            parse_remote("o", "https://github.example.com/a/b", &ov)
                .unwrap()
                .kind,
            GitLab
        );
    }

    #[test]
    fn unknown_and_malformed() {
        for url in [
            "",
            "/local/path/repo.git",
            "file:///tmp/repo.git",
            "../relative",
            "https://example.com/a/b.git",
            "git@example.com:a/b.git",
            "https://github.com/",
            "https://github.com/onlyowner",
            "C:/windows/path",
        ] {
            assert!(parse_remote("o", url, &[]).is_none(), "{url}");
        }
    }

    #[test]
    fn percent_decoding() {
        assert_eq!(percent_decode("My%20Project"), "My Project");
        assert_eq!(percent_decode("a%2"), "a%2");
        assert_eq!(percent_decode("%zz"), "%zz");
        assert_eq!(percent_decode("caf%C3%A9"), "café");
    }

    #[test]
    fn detect_all_orders_upstream_origin_others() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        let git = |args: &[&str]| {
            git_core::cli::Git::new(path)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .args(args)
                .run()
                .unwrap()
        };
        git(&["init", "-q", "-b", "main"]);
        git(&["remote", "add", "fork", "git@github.com:me/app.git"]);
        git(&["remote", "add", "origin", "https://github.com/team/app.git"]);
        git(&["remote", "add", "local", "/tmp/elsewhere.git"]);
        git(&["remote", "add", "upstream", "https://gitlab.com/up/app.git"]);
        let repo = git_core::Repo::open(path).unwrap();
        let found = detect_all(&repo, &[]);
        let names: Vec<_> = found.iter().map(|r| r.remote.as_str()).collect();
        assert_eq!(names, ["upstream", "origin", "fork"]);
        assert_eq!(found[0].kind, GitLab);
        assert_eq!(found[2].owner, "me");
    }
}
