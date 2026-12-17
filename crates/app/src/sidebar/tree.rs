//! Sidebar rows: the flattened, filtered tree of refs. Pure and tested.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use git_core::Oid;
use git_core::refs::{BranchFolder, FolderEntry, branch_folders};

use crate::model::RepoModel;

/// Top-level sidebar sections, in display order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Section {
    Branches,
    Remotes,
    Tags,
    Stashes,
    Worktrees,
    Submodules,
}

impl Section {
    #[allow(dead_code)] // shared API for the pane modules
    pub const ALL: [Section; 6] = [
        Section::Branches,
        Section::Remotes,
        Section::Tags,
        Section::Stashes,
        Section::Worktrees,
        Section::Submodules,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Section::Branches => "BRANCHES",
            Section::Remotes => "REMOTES",
            Section::Tags => "TAGS",
            Section::Stashes => "STASHES",
            Section::Worktrees => "WORKTREES",
            Section::Submodules => "SUBMODULES",
        }
    }

    fn id(self) -> &'static str {
        match self {
            Section::Branches => "branches",
            Section::Remotes => "remotes",
            Section::Tags => "tags",
            Section::Stashes => "stashes",
            Section::Worktrees => "worktrees",
            Section::Submodules => "submodules",
        }
    }

    /// Collapse key of the section header.
    pub fn key(self) -> String {
        format!("section:{}", self.id())
    }

    /// What the section header's "+" button (and ⌘N in the sidebar) makes.
    pub fn create_label(self) -> &'static str {
        match self {
            Section::Branches => "New Branch…",
            Section::Remotes => "Add Remote…",
            Section::Tags => "New Tag…",
            Section::Stashes => "Stash Changes…",
            Section::Worktrees => "Add Worktree…",
            Section::Submodules => "Add Submodule…",
        }
    }

    /// The section whose header is `key`, if it is one.
    pub fn from_key(key: &str) -> Option<Section> {
        Section::ALL.into_iter().find(|s| s.key() == key)
    }
}

/// The section row `ix` sits in: the nearest section header at or above it.
pub fn section_of(rows: &[Row], ix: usize) -> Option<Section> {
    rows.get(..=ix)?.iter().rev().find_map(|r| match r.kind {
        RowKind::Section { section, .. } => Some(section),
        _ => None,
    })
}

/// What a sidebar row shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RowKind {
    Section {
        section: Section,
        count: usize,
        expanded: bool,
    },
    /// A `/` folder of branches, remote branches or tags.
    Folder {
        name: String,
        count: usize,
        expanded: bool,
    },
    Branch {
        /// Full short name (`feature/login`).
        name: String,
        oid: Oid,
        is_head: bool,
        /// `origin/feature/login`.
        upstream: Option<String>,
        upstream_gone: bool,
        ahead: u32,
        behind: u32,
    },
    Remote {
        name: String,
        count: usize,
        expanded: bool,
    },
    RemoteBranch {
        remote: String,
        /// Branch name on the remote (`feature/login`).
        branch: String,
        /// `origin/feature/login`.
        short_name: String,
        oid: Oid,
    },
    Tag {
        name: String,
        oid: Oid,
        annotated: bool,
    },
    Stash {
        index: usize,
        oid: Oid,
        message: String,
    },
    Worktree {
        path: PathBuf,
        title: String,
        branch: Option<String>,
        changed: Option<usize>,
        locked: bool,
        prunable: bool,
        is_main: bool,
        /// The worktree this tab shows.
        is_current: bool,
    },
    Submodule {
        path: String,
        initialized: bool,
    },
}

/// One visible row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    /// Stable key (collapse state and keyboard selection).
    pub key: String,
    /// Indent level (sections are 0).
    pub depth: usize,
    /// Last path segment or the item's label.
    pub label: String,
    pub kind: RowKind,
}

impl Row {
    /// The commit this row points at, if any.
    pub fn oid(&self) -> Option<&Oid> {
        match &self.kind {
            RowKind::Branch { oid, .. }
            | RowKind::RemoteBranch { oid, .. }
            | RowKind::Tag { oid, .. }
            | RowKind::Stash { oid, .. } => Some(oid),
            _ => None,
        }
    }

    /// What a screen reader says for the row. Expanded/collapsed and the
    /// selection are reported separately.
    pub fn a11y_label(&self) -> String {
        fn items(n: usize, one: &str, many: &str) -> String {
            format!("{n} {}", if n == 1 { one } else { many })
        }
        match &self.kind {
            RowKind::Section { section, count, .. } => {
                format!("{}, {}", title_case(section.title()), items(*count, "item", "items"))
            }
            RowKind::Folder { name, count, .. } => {
                format!("Folder {name}, {}", items(*count, "item", "items"))
            }
            RowKind::Branch {
                name,
                is_head,
                upstream,
                upstream_gone,
                ahead,
                behind,
                ..
            } => {
                let mut s = format!("Branch {name}");
                if *is_head {
                    s.push_str(", checked out");
                }
                if *upstream_gone {
                    s.push_str(", upstream gone");
                } else if let Some(up) = upstream {
                    s.push_str(&format!(", tracks {up}"));
                }
                if *ahead > 0 {
                    s.push_str(&format!(", {ahead} ahead"));
                }
                if *behind > 0 {
                    s.push_str(&format!(", {behind} behind"));
                }
                s
            }
            RowKind::Remote { name, count, .. } => {
                format!("Remote {name}, {}", items(*count, "branch", "branches"))
            }
            RowKind::RemoteBranch { short_name, .. } => format!("Remote branch {short_name}"),
            RowKind::Tag {
                name, annotated, ..
            } => {
                if *annotated {
                    format!("Tag {name}, annotated")
                } else {
                    format!("Tag {name}")
                }
            }
            RowKind::Stash { index, message, .. } => format!("Stash {index}, {message}"),
            RowKind::Worktree {
                title,
                branch,
                changed,
                locked,
                prunable,
                is_main,
                is_current,
                ..
            } => {
                let mut s = format!("Worktree {title}");
                match branch {
                    Some(b) => s.push_str(&format!(", on {b}")),
                    None => s.push_str(", detached"),
                }
                if let Some(n) = changed.filter(|n| *n > 0) {
                    s.push_str(&format!(", {} changed", items(n, "file", "files")));
                }
                for (on, word) in [
                    (*is_main, "main worktree"),
                    (*is_current, "open here"),
                    (*locked, "locked"),
                    (*prunable, "prunable"),
                ] {
                    if on {
                        s.push_str(", ");
                        s.push_str(word);
                    }
                }
                s
            }
            RowKind::Submodule { path, initialized } => {
                if *initialized {
                    format!("Submodule {path}")
                } else {
                    format!("Submodule {path}, not initialized")
                }
            }
        }
    }

    /// Expanded state for rows that collapse; `None` for leaves.
    pub fn expanded(&self) -> Option<bool> {
        match &self.kind {
            RowKind::Section { expanded, .. }
            | RowKind::Folder { expanded, .. }
            | RowKind::Remote { expanded, .. } => Some(*expanded),
            _ => None,
        }
    }

    /// Whether clicking it toggles collapse.
    pub fn is_group(&self) -> bool {
        matches!(
            self.kind,
            RowKind::Section { .. } | RowKind::Folder { .. } | RowKind::Remote { .. }
        )
    }
}

/// `BRANCHES` → `Branches`, so screen readers don't spell it out.
fn title_case(s: &str) -> String {
    let lower = s.to_lowercase();
    let mut chars = lower.chars();
    match chars.next() {
        Some(c) => c.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// Case-insensitive substring filter; empty matches everything.
pub struct Filter {
    needle: String,
}

impl Filter {
    pub fn new(text: &str) -> Self {
        Self {
            needle: text.trim().to_lowercase(),
        }
    }
    pub fn is_empty(&self) -> bool {
        self.needle.is_empty()
    }
    pub fn matches(&self, hay: &str) -> bool {
        self.needle.is_empty() || hay.to_lowercase().contains(&self.needle)
    }
}

struct Builder<'a> {
    rows: Vec<Row>,
    collapsed: &'a HashSet<String>,
    /// Filtering expands everything so matches are visible.
    force_open: bool,
}

impl Builder<'_> {
    fn expanded(&self, key: &str) -> bool {
        self.force_open || !self.collapsed.contains(key)
    }

    fn section(&mut self, section: Section, count: usize) -> bool {
        let key = section.key();
        let expanded = self.expanded(&key);
        self.rows.push(Row {
            key,
            depth: 0,
            label: section.title().to_string(),
            kind: RowKind::Section {
                section,
                count,
                expanded,
            },
        });
        expanded
    }

    /// Emits a folder tree; `leaf` builds the row of one full name.
    fn folders(
        &mut self,
        folder: &BranchFolder,
        prefix: &str,
        depth: usize,
        leaf: &mut dyn FnMut(&str, usize) -> Row,
    ) {
        for child in &folder.children {
            match child {
                FolderEntry::Folder(f) => {
                    let key = format!("folder:{prefix}:{}", f.path);
                    let expanded = self.expanded(&key);
                    self.rows.push(Row {
                        key,
                        depth,
                        label: f.name.clone(),
                        kind: RowKind::Folder {
                            name: f.name.clone(),
                            count: f.leaf_count(),
                            expanded,
                        },
                    });
                    if expanded {
                        self.folders(f, prefix, depth + 1, leaf);
                    }
                }
                FolderEntry::Leaf { full_name, .. } => {
                    let row = leaf(full_name, depth);
                    self.rows.push(row);
                }
            }
        }
    }
}

fn last_segment(name: &str) -> String {
    name.rsplit('/').next().unwrap_or(name).to_string()
}

/// Builds the visible rows for `model`. With no filter every section shows,
/// even an empty one, so its "+" button is always there; while filtering,
/// sections without matches are hidden.
pub fn build_rows(model: &RepoModel, filter: &str, collapsed: &HashSet<String>) -> Vec<Row> {
    let filter = Filter::new(filter);
    let mut b = Builder {
        rows: Vec::new(),
        collapsed,
        force_open: !filter.is_empty(),
    };
    let Some(refs) = model.refs.as_ref() else {
        return b.rows;
    };

    // Branches
    let branches: HashMap<&str, _> = refs
        .branches
        .iter()
        .map(|br| (br.name.as_str(), br))
        .collect();
    let names: Vec<&str> = refs
        .branches
        .iter()
        .map(|br| br.name.as_str())
        .filter(|n| filter.matches(n))
        .collect();
    if (!names.is_empty() || filter.is_empty()) && b.section(Section::Branches, names.len()) {
        let tree = branch_folders(&names);
        b.folders(&tree, "branches", 1, &mut |full, depth| {
            let br = branches[full];
            let (ahead, behind) = br
                .ahead_behind
                .map(|ab| (ab.ahead, ab.behind))
                .unwrap_or((0, 0));
            Row {
                key: format!("branch:{full}"),
                depth,
                label: last_segment(full),
                kind: RowKind::Branch {
                    name: full.to_string(),
                    oid: br.oid.clone(),
                    is_head: br.is_head,
                    upstream: br.upstream.as_ref().map(|u| u.short_name.clone()),
                    upstream_gone: br.upstream_gone,
                    ahead,
                    behind,
                },
            }
        });
    }

    // Remotes
    let remotes: Vec<_> = refs
        .remotes
        .iter()
        .map(|r| {
            let matching: Vec<_> = r
                .branches
                .iter()
                .filter(|rb| filter.matches(&rb.short_name()) || filter.matches(&r.name))
                .collect();
            (r, matching)
        })
        .filter(|(_, m)| !m.is_empty() || filter.is_empty())
        .collect();
    if !remotes.is_empty() || filter.is_empty() {
        let total = remotes.iter().map(|(_, m)| m.len()).sum();
        if b.section(Section::Remotes, total) {
            for (remote, matching) in remotes {
                let key = format!("remote:{}", remote.name);
                let expanded = b.expanded(&key);
                b.rows.push(Row {
                    key,
                    depth: 1,
                    label: remote.name.clone(),
                    kind: RowKind::Remote {
                        name: remote.name.clone(),
                        count: matching.len(),
                        expanded,
                    },
                });
                if expanded {
                    let by_name: HashMap<&str, _> =
                        matching.iter().map(|rb| (rb.name.as_str(), *rb)).collect();
                    let names: Vec<&str> = matching.iter().map(|rb| rb.name.as_str()).collect();
                    let tree = branch_folders(&names);
                    let prefix = format!("remote/{}", remote.name);
                    b.folders(&tree, &prefix, 2, &mut |full, depth| {
                        let rb = by_name[full];
                        Row {
                            key: format!("rbranch:{}/{full}", rb.remote),
                            depth,
                            label: last_segment(full),
                            kind: RowKind::RemoteBranch {
                                remote: rb.remote.clone(),
                                branch: full.to_string(),
                                short_name: rb.short_name(),
                                oid: rb.oid.clone(),
                            },
                        }
                    });
                }
            }
        }
    }

    // Tags
    let tags: HashMap<&str, _> = refs.tags.iter().map(|t| (t.name.as_str(), t)).collect();
    let tag_names: Vec<&str> = refs
        .tags
        .iter()
        .map(|t| t.name.as_str())
        .filter(|n| filter.matches(n))
        .collect();
    if (!tag_names.is_empty() || filter.is_empty()) && b.section(Section::Tags, tag_names.len()) {
        let tree = branch_folders(&tag_names);
        b.folders(&tree, "tags", 1, &mut |full, depth| {
            let t = tags[full];
            Row {
                key: format!("tag:{full}"),
                depth,
                label: last_segment(full),
                kind: RowKind::Tag {
                    name: full.to_string(),
                    oid: t.target.clone(),
                    annotated: t.annotated,
                },
            }
        });
    }

    // Stashes
    let stashes: Vec<_> = refs
        .stashes
        .iter()
        .filter(|s| filter.matches(&s.message))
        .collect();
    if (!stashes.is_empty() || filter.is_empty()) && b.section(Section::Stashes, stashes.len()) {
        for s in stashes {
            b.rows.push(Row {
                key: format!("stash:{}", s.oid),
                depth: 1,
                label: s.message.clone(),
                kind: RowKind::Stash {
                    index: s.index,
                    oid: s.oid.clone(),
                    message: s.message.clone(),
                },
            });
        }
    }

    // Worktrees
    let worktrees: Vec<_> = model
        .worktrees
        .iter()
        .filter(|w| {
            filter.matches(&w.display_name())
                || w.branch.as_deref().is_some_and(|br| filter.matches(br))
                || filter.matches(&w.path.to_string_lossy())
        })
        .collect();
    if (!worktrees.is_empty() || filter.is_empty())
        && b.section(Section::Worktrees, worktrees.len())
    {
        let current = std::fs::canonicalize(&model.repo.workdir)
            .unwrap_or_else(|_| model.repo.workdir.clone());
        for w in worktrees {
            let path = std::fs::canonicalize(&w.path).unwrap_or_else(|_| w.path.clone());
            b.rows.push(Row {
                key: format!("wt:{}", w.path.display()),
                depth: 1,
                label: w.display_name(),
                kind: RowKind::Worktree {
                    path: w.path.clone(),
                    title: w.display_name(),
                    branch: w.branch.clone(),
                    changed: w.changed_files,
                    locked: w.locked.is_some(),
                    prunable: w.prunable.is_some(),
                    is_main: w.is_main,
                    is_current: path == current,
                },
            });
        }
    }

    // Submodules
    let subs: Vec<_> = refs
        .submodules
        .iter()
        .filter(|s| filter.matches(&s.path))
        .collect();
    if (!subs.is_empty() || filter.is_empty()) && b.section(Section::Submodules, subs.len()) {
        for s in subs {
            b.rows.push(Row {
                key: format!("sub:{}", s.path),
                depth: 1,
                label: s.path.clone(),
                kind: RowKind::Submodule {
                    path: s.path.clone(),
                    initialized: s.initialized,
                },
            });
        }
    }

    b.rows
}

/// Moves a keyboard selection by `delta` rows, clamped; starts at the first
/// row when nothing is selected.
pub fn step_selection(rows: &[Row], current: Option<&str>, delta: isize) -> Option<String> {
    if rows.is_empty() {
        return None;
    }
    let ix = match current.and_then(|k| rows.iter().position(|r| r.key == k)) {
        Some(i) => (i as isize + delta).clamp(0, rows.len() as isize - 1) as usize,
        None => 0,
    };
    Some(rows[ix].key.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TestRepo;

    fn row(kind: RowKind) -> Row {
        Row {
            key: "k".into(),
            depth: 1,
            label: "l".into(),
            kind,
        }
    }

    #[test]
    fn a11y_labels_read_as_words() {
        let oid = Oid::from("0123456789abcdef0123456789abcdef01234567");
        let sec = row(RowKind::Section {
            section: Section::Branches,
            count: 1,
            expanded: true,
        });
        assert_eq!(sec.a11y_label(), "Branches, 1 item");
        assert_eq!(sec.expanded(), Some(true));
        let b = row(RowKind::Branch {
            name: "feature/login".into(),
            oid: oid.clone(),
            is_head: true,
            upstream: Some("origin/feature/login".into()),
            upstream_gone: false,
            ahead: 2,
            behind: 0,
        });
        assert_eq!(
            b.a11y_label(),
            "Branch feature/login, checked out, tracks origin/feature/login, 2 ahead"
        );
        assert_eq!(b.expanded(), None);
        let w = row(RowKind::Worktree {
            path: PathBuf::from("/x"),
            title: "x".into(),
            branch: None,
            changed: Some(3),
            locked: true,
            prunable: false,
            is_main: false,
            is_current: true,
        });
        assert_eq!(w.a11y_label(), "Worktree x, detached, 3 files changed, open here, locked");
        let s = row(RowKind::Submodule {
            path: "lib/a".into(),
            initialized: false,
        });
        assert_eq!(s.a11y_label(), "Submodule lib/a, not initialized");
    }

    fn model_with_refs() -> (TestRepo, RepoModel) {
        let t = TestRepo::new();
        let first = t.commit("first", &[("a", "1")]);
        t.commit("second", &[("a", "2")]);
        for b in ["feature/login", "feature/ui/button", "bugfix", "release"] {
            t.git(&["branch", b, &first]);
        }
        t.git(&["tag", "v1.0", &first]);
        t.git(&["tag", "-a", "-m", "rel", "releases/v2"]);
        t.add_bare_origin();
        t.git(&["push", "-q", "-u", "origin", "main", "feature/login"]);
        t.write("a", "dirty");
        t.git(&["stash", "push", "-q", "-m", "wip parser"]);
        let m = RepoModel::open(t.path()).unwrap();
        (t, m)
    }

    fn labels(rows: &[Row]) -> Vec<String> {
        rows.iter()
            .map(|r| format!("{}{}", "  ".repeat(r.depth), r.label))
            .collect()
    }

    #[test]
    fn builds_folder_tree() {
        let (_t, m) = model_with_refs();
        let rows = build_rows(&m, "", &HashSet::new());
        let l = labels(&rows);
        let expected_start = [
            "BRANCHES",
            "  bugfix",
            "  feature",
            "    login",
            "    ui",
            "      button",
            "  main",
            "  release",
            "REMOTES",
            "  origin",
            "    feature",
            "      login",
            "    main",
            "TAGS",
            "  releases",
            "    v2",
            "  v1.0",
            "STASHES",
        ];
        assert_eq!(&l[..expected_start.len()], &expected_start, "{l:#?}");
        // Every section shows when nothing is filtered, even an empty one,
        // so its "+" button is reachable.
        let sections: Vec<_> = rows
            .iter()
            .filter_map(|r| match r.kind {
                RowKind::Section { section, count, .. } => Some((section, count)),
                _ => None,
            })
            .collect();
        assert_eq!(
            sections,
            vec![
                (Section::Branches, 5),
                (Section::Remotes, 2),
                (Section::Tags, 2),
                (Section::Stashes, 1),
                (Section::Worktrees, 1),
                (Section::Submodules, 0),
            ]
        );
        let head = rows.iter().find(|r| r.key == "branch:main").unwrap();
        assert!(matches!(head.kind, RowKind::Branch { is_head: true, .. }));
        let login = rows
            .iter()
            .find(|r| r.key == "branch:feature/login")
            .unwrap();
        assert!(
            matches!(&login.kind, RowKind::Branch { upstream: Some(u), .. } if u == "origin/feature/login")
        );
        assert!(
            rows.iter()
                .find(|r| r.key == "tag:releases/v2")
                .unwrap()
                .oid()
                .is_some()
        );
        let stash = rows
            .iter()
            .find(|r| matches!(r.kind, RowKind::Stash { .. }))
            .unwrap();
        assert!(stash.label.contains("wip parser"));
    }

    #[test]
    fn collapsing_hides_children() {
        let (_t, m) = model_with_refs();
        let mut collapsed = HashSet::new();
        collapsed.insert("folder:branches:feature".to_string());
        collapsed.insert(Section::Tags.key());
        collapsed.insert("remote:origin".to_string());
        let rows = build_rows(&m, "", &collapsed);
        let l = labels(&rows);
        assert!(l.contains(&"  feature".to_string()));
        assert!(!l.contains(&"    login".to_string()));
        assert!(!rows.iter().any(|r| matches!(r.kind, RowKind::Tag { .. })));
        assert!(
            !rows
                .iter()
                .any(|r| matches!(r.kind, RowKind::RemoteBranch { .. }))
        );
        let feature = rows
            .iter()
            .find(|r| r.key == "folder:branches:feature")
            .unwrap();
        assert!(matches!(
            feature.kind,
            RowKind::Folder {
                count: 2,
                expanded: false,
                ..
            }
        ));
    }

    #[test]
    fn filtering_keeps_matches_and_their_folders() {
        let (_t, m) = model_with_refs();
        let mut collapsed = HashSet::new();
        collapsed.insert("folder:branches:feature".to_string()); // ignored while filtering
        let rows = build_rows(&m, "LOGIN", &collapsed);
        let l = labels(&rows);
        assert_eq!(
            l,
            vec![
                "BRANCHES",
                "  feature",
                "    login",
                "REMOTES",
                "  origin",
                "    feature",
                "      login"
            ]
        );
        assert!(matches!(rows[0].kind, RowKind::Section { count: 1, .. }));

        let rows = build_rows(&m, "v2", &HashSet::new());
        assert_eq!(labels(&rows), vec!["TAGS", "  releases", "    v2"]);

        let rows = build_rows(&m, "parser", &HashSet::new());
        assert_eq!(rows.len(), 2);
        assert!(matches!(rows[1].kind, RowKind::Stash { index: 0, .. }));

        assert!(build_rows(&m, "no-such-thing", &HashSet::new()).is_empty());
    }

    #[test]
    fn worktrees_section_appears_with_linked_worktree() {
        let (t, _) = model_with_refs();
        let wt = t.dir.path().join("wt-release");
        t.git(&["worktree", "add", "-q", wt.to_str().unwrap(), "release"]);
        let m = RepoModel::open(t.path()).unwrap();
        let rows = build_rows(&m, "", &HashSet::new());
        let wts: Vec<_> = rows
            .iter()
            .filter(|r| matches!(r.kind, RowKind::Worktree { .. }))
            .collect();
        assert_eq!(wts.len(), 2);
        assert!(wts.iter().any(|r| matches!(
            &r.kind,
            RowKind::Worktree {
                is_current: true,
                is_main: true,
                ..
            }
        )));
        assert!(wts.iter().any(|r| matches!(&r.kind,
            RowKind::Worktree { is_current: false, branch: Some(b), .. } if b == "release")));
        // Filtering by branch finds the worktree too.
        let rows = build_rows(&m, "release", &HashSet::new());
        assert!(
            rows.iter()
                .any(|r| matches!(r.kind, RowKind::Worktree { .. }))
        );
    }

    #[test]
    fn empty_sections_show_unfiltered_only() {
        let t = TestRepo::new();
        t.commit("first", &[("a", "1")]);
        let m = RepoModel::open(t.path()).unwrap();
        let rows = build_rows(&m, "", &HashSet::new());
        assert_eq!(
            labels(&rows)
                .into_iter()
                .filter(|l| !l.starts_with(' '))
                .collect::<Vec<_>>(),
            vec![
                "BRANCHES",
                "REMOTES",
                "TAGS",
                "STASHES",
                "WORKTREES",
                "SUBMODULES"
            ]
        );
        assert!(rows.iter().any(|r| matches!(
            r.kind,
            RowKind::Section {
                section: Section::Tags,
                count: 0,
                ..
            }
        )));
        // While filtering, sections without matches stay hidden.
        assert!(build_rows(&m, "zzz", &HashSet::new()).is_empty());
    }

    #[test]
    fn rows_know_their_section() {
        let (_t, m) = model_with_refs();
        let rows = build_rows(&m, "", &HashSet::new());
        let at = |key: &str| section_of(&rows, rows.iter().position(|r| r.key == key).unwrap());
        assert_eq!(at(&Section::Branches.key()), Some(Section::Branches));
        assert_eq!(at("branch:feature/ui/button"), Some(Section::Branches));
        assert_eq!(at("rbranch:origin/main"), Some(Section::Remotes));
        assert_eq!(at("tag:v1.0"), Some(Section::Tags));
        assert_eq!(at(&Section::Submodules.key()), Some(Section::Submodules));
        assert_eq!(section_of(&rows, rows.len()), None);
        assert_eq!(section_of(&[], 0), None);
        for s in Section::ALL {
            assert_eq!(Section::from_key(&s.key()), Some(s));
            assert!(s.create_label().ends_with('…'));
        }
        assert_eq!(Section::from_key("folder:branches:feature"), None);
    }

    #[test]
    fn keyboard_steps_are_clamped() {
        let (_t, m) = model_with_refs();
        let rows = build_rows(&m, "", &HashSet::new());
        assert_eq!(
            step_selection(&rows, None, 1).as_deref(),
            Some(rows[0].key.as_str())
        );
        assert_eq!(
            step_selection(&rows, Some(&rows[0].key), -1).as_deref(),
            Some(rows[0].key.as_str())
        );
        assert_eq!(
            step_selection(&rows, Some(&rows[0].key), 2).as_deref(),
            Some(rows[2].key.as_str())
        );
        let last = &rows[rows.len() - 1].key;
        assert_eq!(
            step_selection(&rows, Some(last), 5).as_deref(),
            Some(last.as_str())
        );
        assert_eq!(step_selection(&[], None, 1), None);
    }

    #[test]
    fn empty_model_has_no_rows() {
        let t = TestRepo::new();
        let m = RepoModel::empty(t.repo.clone());
        assert!(build_rows(&m, "", &HashSet::new()).is_empty());
    }
}
