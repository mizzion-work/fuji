//! Markdown view modes and link resolution (pure, tested).

use std::path::{Path, PathBuf};

/// How a Markdown tab is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MdMode {
    #[default]
    Edit,
    Preview,
    Split,
}

impl MdMode {
    pub const ALL: [MdMode; 3] = [MdMode::Edit, MdMode::Preview, MdMode::Split];

    pub fn label(self) -> &'static str {
        match self {
            MdMode::Edit => "Edit",
            MdMode::Preview => "Preview",
            MdMode::Split => "Split",
        }
    }

    /// The next mode for "Toggle Markdown Preview": Edit → Split → Preview → Edit.
    pub fn next(self) -> MdMode {
        match self {
            MdMode::Edit => MdMode::Split,
            MdMode::Split => MdMode::Preview,
            MdMode::Preview => MdMode::Edit,
        }
    }

    pub fn shows_editor(self) -> bool {
        self != MdMode::Preview
    }

    pub fn shows_preview(self) -> bool {
        self != MdMode::Edit
    }
}

/// Where a link in a Markdown preview goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkTarget {
    /// A URL with a scheme (`https:`, `mailto:`): open with the system.
    External(String),
    /// A heading in the same document (`#usage`): nothing to open.
    Anchor,
    /// Another repository file (repo-relative), optionally at a line
    /// (`#L12` / `#L12-L20`, 1-based).
    RepoFile { path: String, line: Option<u32> },
    /// A relative link that leaves the repository or is empty.
    Invalid,
}

fn has_scheme(href: &str) -> bool {
    let Some(colon) = href.find(':') else {
        return false;
    };
    let scheme = &href[..colon];
    // One letter would be a Windows drive; real schemes are longer.
    scheme.len() > 1
        && scheme
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic())
        && scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

/// Decodes `%XX` escapes (invalid ones are kept as they are).
pub fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok();
            if let Some(v) = hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Joins `rel` to the folder `base` (both repo-relative, `/`-separated),
/// resolving `.` and `..`. A leading `/` in `rel` means the repository root.
/// `None` when it climbs above the root.
pub fn join_repo_path(base: &str, rel: &str) -> Option<String> {
    let mut parts: Vec<&str> = if rel.starts_with('/') {
        Vec::new()
    } else {
        base.split('/').filter(|p| !p.is_empty()).collect()
    };
    for part in rel.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            p => parts.push(p),
        }
    }
    Some(parts.join("/"))
}

/// Parses `L12` / `L12-L20` / `L12C3` fragments into a 1-based line.
fn line_fragment(fragment: &str) -> Option<u32> {
    let rest = fragment.strip_prefix('L')?;
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok().filter(|&n: &u32| n > 0)
}

/// Resolves a link found in the Markdown file `doc` (repo-relative).
pub fn resolve_link(doc: &str, href: &str) -> LinkTarget {
    let href = href.trim();
    if href.is_empty() {
        return LinkTarget::Invalid;
    }
    if href.starts_with('#') {
        return LinkTarget::Anchor;
    }
    if has_scheme(href) || href.starts_with("//") {
        return LinkTarget::External(href.to_string());
    }
    let (rest, fragment) = match href.split_once('#') {
        Some((r, f)) => (r, Some(f)),
        None => (href, None),
    };
    let rest = rest.split_once('?').map(|(r, _)| r).unwrap_or(rest);
    if rest.is_empty() {
        return LinkTarget::Anchor;
    }
    let base = super::files::parent(doc);
    match join_repo_path(base, &percent_decode(rest)) {
        Some(path) if !path.is_empty() => LinkTarget::RepoFile {
            path,
            line: fragment.and_then(line_fragment),
        },
        _ => LinkTarget::Invalid,
    }
}

/// Absolute path for an image `src` in the document `doc`, or `None` to leave
/// it to the default loader (URLs, data URIs, paths leaving the repository).
pub fn resolve_image(workdir: &Path, doc: &str, src: &str) -> Option<PathBuf> {
    match resolve_link(doc, src) {
        LinkTarget::RepoFile { path, .. } => Some(workdir.join(path)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes_cycle() {
        assert_eq!(MdMode::Edit.next(), MdMode::Split);
        assert_eq!(MdMode::Split.next(), MdMode::Preview);
        assert_eq!(MdMode::Preview.next(), MdMode::Edit);
        assert!(MdMode::Split.shows_editor() && MdMode::Split.shows_preview());
        assert!(!MdMode::Edit.shows_preview());
        assert!(!MdMode::Preview.shows_editor());
    }

    fn file(path: &str, line: Option<u32>) -> LinkTarget {
        LinkTarget::RepoFile {
            path: path.into(),
            line,
        }
    }

    #[test]
    fn relative_links_resolve_against_the_document() {
        assert_eq!(
            resolve_link("docs/guide.md", "intro.md"),
            file("docs/intro.md", None)
        );
        assert_eq!(
            resolve_link("docs/guide.md", "./a/b.md"),
            file("docs/a/b.md", None)
        );
        assert_eq!(
            resolve_link("docs/guide.md", "../src/main.rs"),
            file("src/main.rs", None)
        );
        assert_eq!(
            resolve_link("README.md", "src/lib.rs"),
            file("src/lib.rs", None)
        );
        assert_eq!(
            resolve_link("docs/x/y.md", "/Cargo.toml"),
            file("Cargo.toml", None)
        );
    }

    #[test]
    fn fragments_queries_and_escapes() {
        assert_eq!(
            resolve_link("README.md", "src/a.rs#L42"),
            file("src/a.rs", Some(42))
        );
        assert_eq!(
            resolve_link("README.md", "src/a.rs#L3-L9"),
            file("src/a.rs", Some(3))
        );
        assert_eq!(
            resolve_link("README.md", "docs/b.md#usage"),
            file("docs/b.md", None)
        );
        assert_eq!(
            resolve_link("README.md", "a.md?plain=1"),
            file("a.md", None)
        );
        assert_eq!(
            resolve_link("README.md", "my%20file.md"),
            file("my file.md", None)
        );
        assert_eq!(
            resolve_link("README.md", "d/%E6%97%A5.md"),
            file("d/日.md", None)
        );
        assert_eq!(resolve_link("README.md", "#install"), LinkTarget::Anchor);
        assert_eq!(resolve_link("README.md", "?x"), LinkTarget::Anchor);
    }

    #[test]
    fn external_and_invalid_links() {
        assert_eq!(
            resolve_link("README.md", "https://example.com/a.md"),
            LinkTarget::External("https://example.com/a.md".into())
        );
        assert_eq!(
            resolve_link("README.md", "mailto:a@b.c"),
            LinkTarget::External("mailto:a@b.c".into())
        );
        assert_eq!(
            resolve_link("README.md", "//cdn.example.com/x.png"),
            LinkTarget::External("//cdn.example.com/x.png".into())
        );
        assert_eq!(
            resolve_link("README.md", "../outside.md"),
            LinkTarget::Invalid
        );
        assert_eq!(resolve_link("README.md", ""), LinkTarget::Invalid);
        assert_eq!(resolve_link("README.md", "."), LinkTarget::Invalid);
    }

    #[test]
    fn images_resolve_inside_the_repo_only() {
        let wd = Path::new("/repo");
        assert_eq!(
            resolve_image(wd, "docs/a.md", "img/logo.png"),
            Some(PathBuf::from("/repo/docs/img/logo.png"))
        );
        assert_eq!(resolve_image(wd, "docs/a.md", "https://x/y.png"), None);
        assert_eq!(
            resolve_image(wd, "docs/a.md", "data:image/png;base64,AAAA"),
            None
        );
        assert_eq!(resolve_image(wd, "a.md", "../../etc/passwd"), None);
    }

    #[test]
    fn percent_decoding_keeps_bad_escapes() {
        assert_eq!(percent_decode("a%2"), "a%2");
        assert_eq!(percent_decode("a%zz"), "a%zz");
        assert_eq!(percent_decode("100%"), "100%");
        assert_eq!(percent_decode("%41"), "A");
    }
}
