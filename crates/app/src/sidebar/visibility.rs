//! Hiding branches from the graph (the eye button on sidebar rows).
//! Patterns live in git config (`git_core::hidden`); this maps rows to them.
//! Pure and tested.

use git_core::hidden::{branch_glob, covering_pattern, folder_glob, remote_glob};

use super::tree::{Row, RowKind};

/// Whether a row can be hidden and whether it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Visibility {
    /// The pattern the eye button adds or removes.
    pub pattern: String,
    /// The row's own pattern is set.
    pub hidden: bool,
    /// Hidden by a parent folder or remote (its own button can't show it).
    pub inherited: Option<String>,
}

impl Visibility {
    pub fn is_hidden(&self) -> bool {
        self.hidden || self.inherited.is_some()
    }
}

/// The ref glob that hides `row`: local branches and folders, remotes and
/// their branches and folders. Other rows can't be hidden.
pub fn row_pattern(row: &Row) -> Option<String> {
    match &row.kind {
        RowKind::Branch { name, .. } => Some(branch_glob(name)),
        RowKind::RemoteBranch { remote, branch, .. } => Some(remote_glob(remote, Some(branch))),
        RowKind::Remote { name, .. } => Some(remote_glob(name, None)),
        RowKind::Folder { .. } => {
            // key: `folder:{prefix}:{path}`, prefix `branches` or `remote/<name>`.
            let rest = row.key.strip_prefix("folder:")?;
            if let Some(path) = rest.strip_prefix("branches:") {
                Some(folder_glob(path))
            } else {
                let rest = rest.strip_prefix("remote/")?;
                // Remote names may contain `/` but not `:`.
                let (remote, path) = rest.split_once(':')?;
                Some(remote_glob(remote, Some(&format!("{path}/"))))
            }
        }
        _ => None,
    }
}

/// The ref (or glob prefix) the row stands for, to test against patterns.
fn row_ref(pattern: &str) -> &str {
    pattern.strip_suffix('*').unwrap_or(pattern)
}

/// The eye state of `row` given the repository's hidden patterns.
pub fn visibility(row: &Row, patterns: &[String]) -> Option<Visibility> {
    let pattern = row_pattern(row)?;
    let hidden = patterns.iter().any(|p| p == &pattern);
    let me = row_ref(&pattern);
    let inherited = if hidden {
        None
    } else {
        // A parent's glob (`refs/heads/2024/*`) covers this row's ref.
        patterns
            .iter()
            .filter(|p| *p != &pattern && p.ends_with('*'))
            .find(|p| covering_pattern(std::slice::from_ref(*p), me).is_some())
            .cloned()
    };
    Some(Visibility {
        pattern,
        hidden,
        inherited,
    })
}

/// Tooltip of the eye button.
pub fn eye_tooltip(v: &Visibility) -> String {
    match (&v.inherited, v.hidden) {
        (Some(parent), _) => format!("Hidden with {}", describe(parent)),
        (None, true) => "Show in graph".into(),
        (None, false) => "Hide from graph".into(),
    }
}

/// `refs/heads/2024/*` → `2024/`, `refs/remotes/origin/*` → `origin`.
fn describe(pattern: &str) -> String {
    let p = pattern
        .strip_prefix("refs/heads/")
        .or_else(|| pattern.strip_prefix("refs/remotes/"))
        .unwrap_or(pattern);
    match p.strip_suffix("/*") {
        Some(folder) if pattern.starts_with("refs/remotes/") && !folder.contains('/') => {
            folder.to_string()
        }
        Some(folder) => format!("{folder}/"),
        None => p.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use git_core::Oid;

    fn row(key: &str, kind: RowKind) -> Row {
        Row {
            key: key.into(),
            depth: 1,
            label: String::new(),
            kind,
        }
    }

    fn branch(name: &str) -> Row {
        row(
            &format!("branch:{name}"),
            RowKind::Branch {
                name: name.into(),
                oid: Oid("a".repeat(40)),
                is_head: false,
                upstream: None,
                upstream_gone: false,
                ahead: 0,
                behind: 0,
            },
        )
    }

    fn folder(key: &str) -> Row {
        row(
            key,
            RowKind::Folder {
                name: "x".into(),
                count: 1,
                expanded: true,
            },
        )
    }

    #[test]
    fn patterns_of_rows() {
        assert_eq!(row_pattern(&branch("feat/x")).unwrap(), "refs/heads/feat/x");
        assert_eq!(
            row_pattern(&folder("folder:branches:2024/q1")).unwrap(),
            "refs/heads/2024/q1/*"
        );
        assert_eq!(
            row_pattern(&folder("folder:remote/team/up:2024")).unwrap(),
            "refs/remotes/team/up/2024/*"
        );
        let remote = row(
            "remote:origin",
            RowKind::Remote {
                name: "origin".into(),
                count: 3,
                expanded: true,
            },
        );
        assert_eq!(row_pattern(&remote).unwrap(), "refs/remotes/origin/*");
        assert_eq!(row_pattern(&folder("folder:tags:v1")), None, "tags stay");
    }

    #[test]
    fn hidden_and_inherited() {
        let p = vec!["refs/heads/2024/*".to_string()];
        let f = visibility(&folder("folder:branches:2024"), &p).unwrap();
        assert!(f.hidden && f.inherited.is_none());
        assert_eq!(eye_tooltip(&f), "Show in graph");

        let b = visibility(&branch("2024/old"), &p).unwrap();
        assert!(!b.hidden && b.is_hidden());
        assert_eq!(eye_tooltip(&b), "Hidden with 2024/");

        let other = visibility(&branch("2025/new"), &p).unwrap();
        assert!(!other.is_hidden());
        assert_eq!(eye_tooltip(&other), "Hide from graph");
        // A sibling whose name only starts the same is not covered.
        let p = vec!["refs/heads/feat/*".to_string()];
        assert!(!visibility(&branch("feature"), &p).unwrap().is_hidden());
        assert_eq!(describe("refs/remotes/origin/*"), "origin");
    }
}
