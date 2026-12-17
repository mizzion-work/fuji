//! Pure row logic of the graph pane: which display row is what, ref pills,
//! dates. No GPUI types, unit-tested.

use git_core::log::{RefKind, RefLabel};

use super::query::ViewOptions;

// ---------------------------------------------------------------------------
// Display rows

/// Maps display rows to commit indices. Row 0 is the "Uncommitted changes"
/// row when `working_copy` is set; the commits follow in log order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RowMap {
    pub working_copy: bool,
    pub commits: usize,
}

/// What a display row shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowKind {
    WorkingCopy,
    Commit(usize),
}

impl RowMap {
    pub fn new(working_copy: bool, commits: usize) -> Self {
        Self {
            working_copy,
            commits,
        }
    }

    fn offset(&self) -> usize {
        usize::from(self.working_copy)
    }

    /// Number of display rows.
    pub fn len(&self) -> usize {
        self.commits + self.offset()
    }

    pub fn kind(&self, row: usize) -> Option<RowKind> {
        if row >= self.len() {
            None
        } else if self.working_copy && row == 0 {
            Some(RowKind::WorkingCopy)
        } else {
            Some(RowKind::Commit(row - self.offset()))
        }
    }

    /// Commit index shown in `row`.
    pub fn commit_index(&self, row: usize) -> Option<usize> {
        match self.kind(row)? {
            RowKind::Commit(i) => Some(i),
            RowKind::WorkingCopy => None,
        }
    }

    /// Display row of commit `index`.
    pub fn row_of(&self, index: usize) -> usize {
        index + self.offset()
    }
}

// ---------------------------------------------------------------------------
// Ref pills

/// What a pill stands for. Each kind has its own glyph and outline style, so
/// pills can be told apart without colour.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PillKind {
    /// Detached HEAD at this commit.
    DetachedHead,
    /// A local branch; `remotes` are remote branches with the same short name
    /// on the same commit (`origin/main` next to `main`), shown as a marker.
    Branch {
        is_head: bool,
        remotes: Vec<String>,
    },
    /// A remote branch with no local branch of that name here.
    Remote,
    Tag,
    Stash,
}

/// One label next to a commit's subject.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pill {
    pub kind: PillKind,
    /// Display name (`main`, `origin/main`, `v1.0`, `stash@{0}`, `HEAD`).
    pub name: String,
}

impl Pill {
    /// Text glyph for the kind (the pane draws icons; kept for plain-text
    /// uses and tests).
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn glyph(&self) -> &'static str {
        match &self.kind {
            PillKind::DetachedHead => "◉",
            PillKind::Branch { is_head: true, .. } => "◉",
            PillKind::Branch { .. } => "⎇",
            PillKind::Remote => "☁",
            PillKind::Tag => "◇",
            PillKind::Stash => "≡",
        }
    }

    /// Text marker for combined remote branches (the pane draws a cloud
    /// icon and the count).
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn suffix(&self) -> Option<String> {
        match &self.kind {
            PillKind::Branch { remotes, .. } if remotes.len() == 1 => Some("☁".into()),
            PillKind::Branch { remotes, .. } if remotes.len() > 1 => {
                Some(format!("☁{}", remotes.len()))
            }
            _ => None,
        }
    }

    /// Hover text naming every ref the pill stands for.
    pub fn tooltip(&self) -> String {
        match &self.kind {
            PillKind::DetachedHead => "HEAD (detached)".into(),
            PillKind::Branch { is_head, remotes } => {
                let mut s = format!("Branch {}", self.name);
                if *is_head {
                    s.push_str(" (checked out)");
                }
                if !remotes.is_empty() {
                    s.push_str(&format!(" = {}", remotes.join(", ")));
                }
                s
            }
            PillKind::Remote => format!("Remote branch {}", self.name),
            PillKind::Tag => format!("Tag {}", self.name),
            PillKind::Stash => format!("Stash {}", self.name),
        }
    }

    pub fn is_current_branch(&self) -> bool {
        matches!(self.kind, PillKind::Branch { is_head: true, .. })
    }
}

/// Groups a commit's refs into pills: HEAD first, then local branches (with
/// same-named remote branches folded in), remote-only branches, tags,
/// stashes. Hidden kinds (per `opts`) are left out.
pub fn group_pills(refs: &[RefLabel], opts: &ViewOptions) -> Vec<Pill> {
    if refs.is_empty() {
        return Vec::new();
    }
    let locals: Vec<&RefLabel> = refs
        .iter()
        .filter(|r| r.kind == RefKind::LocalBranch)
        .collect();
    let head_on_branch = locals.iter().any(|r| r.is_head);
    let mut out = Vec::new();

    if !head_on_branch && refs.iter().any(|r| r.kind == RefKind::Head) {
        out.push(Pill {
            kind: PillKind::DetachedHead,
            name: "HEAD".into(),
        });
    }

    let remote_short = |r: &RefLabel| -> Option<String> {
        r.name.split_once('/').map(|(_, rest)| rest.to_string())
    };
    let mut used_remote = vec![false; refs.len()];
    let mut branches: Vec<Pill> = Vec::new();
    for l in &locals {
        let mut remotes = Vec::new();
        if opts.show_remotes {
            for (i, r) in refs.iter().enumerate() {
                if r.kind == RefKind::RemoteBranch
                    && remote_short(r).as_deref() == Some(l.name.as_str())
                {
                    remotes.push(r.name.clone());
                    used_remote[i] = true;
                }
            }
        }
        branches.push(Pill {
            kind: PillKind::Branch {
                is_head: l.is_head,
                remotes,
            },
            name: l.name.clone(),
        });
    }
    // The checked-out branch leads.
    branches.sort_by_key(|p| !p.is_current_branch());
    out.extend(branches);

    if opts.show_remotes {
        for (i, r) in refs.iter().enumerate() {
            if r.kind == RefKind::RemoteBranch && !used_remote[i] {
                out.push(Pill {
                    kind: PillKind::Remote,
                    name: r.name.clone(),
                });
            }
        }
    }
    if opts.show_tags {
        out.extend(
            refs.iter()
                .filter(|r| r.kind == RefKind::Tag)
                .map(|r| Pill {
                    kind: PillKind::Tag,
                    name: r.name.clone(),
                }),
        );
    }
    out.extend(
        refs.iter()
            .filter(|r| r.kind == RefKind::Stash)
            .map(|r| Pill {
                kind: PillKind::Stash,
                name: r.name.clone(),
            }),
    );
    out
}

/// Index `n` of a `stash@{n}` label.
pub fn stash_index(name: &str) -> Option<usize> {
    name.strip_prefix("stash@{")?
        .strip_suffix('}')?
        .parse()
        .ok()
}

/// The stash index of a commit, if it is a stash entry.
pub fn commit_stash_index(refs: &[RefLabel]) -> Option<usize> {
    refs.iter()
        .find(|r| r.kind == RefKind::Stash)
        .and_then(|r| stash_index(&r.name))
}

// ---------------------------------------------------------------------------
// Dates

/// "just now", "5 min ago", "3 hours ago", "yesterday", "4 days ago",
/// "3 weeks ago", "5 months ago", "2 years ago". Future times (clock skew)
/// read "just now".
pub fn relative_time(now: i64, t: i64) -> String {
    let d = now - t;
    if d < 60 {
        return "just now".into();
    }
    let plural = |n: i64, unit: &str| {
        if n == 1 {
            format!("1 {unit} ago")
        } else {
            format!("{n} {unit}s ago")
        }
    };
    let min = d / 60;
    if min < 60 {
        return format!("{min} min ago");
    }
    let hours = min / 60;
    if hours < 24 {
        return plural(hours, "hour");
    }
    let days = hours / 24;
    if days == 1 {
        return "yesterday".into();
    }
    if days < 14 {
        return plural(days, "day");
    }
    if days < 60 {
        return plural(days / 7, "week");
    }
    if days < 365 {
        return plural(days / 30, "month");
    }
    plural(days / 365, "year")
}

/// Absolute local date and time for tooltips: `2026-01-01 14:03:59 +0700`.
pub fn absolute_time(t: i64) -> String {
    use chrono::TimeZone as _;
    match chrono::Local.timestamp_opt(t, 0).single() {
        Some(dt) => dt.format("%Y-%m-%d %H:%M:%S %z").to_string(),
        None => t.to_string(),
    }
}

/// Seconds since the epoch, now.
pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn label(kind: RefKind, name: &str, is_head: bool) -> RefLabel {
        RefLabel {
            kind,
            name: name.into(),
            full_name: name.into(),
            is_head,
        }
    }

    #[test]
    fn row_map_with_and_without_working_copy() {
        let m = RowMap::new(true, 3);
        assert_eq!(m.len(), 4);
        assert_eq!(m.kind(0), Some(RowKind::WorkingCopy));
        assert_eq!(m.commit_index(0), None);
        assert_eq!(m.commit_index(1), Some(0));
        assert_eq!(m.commit_index(3), Some(2));
        assert_eq!(m.kind(4), None);
        assert_eq!(m.row_of(2), 3);

        let m = RowMap::new(false, 2);
        assert_eq!(m.len(), 2);
        assert_eq!(m.commit_index(0), Some(0));
        assert_eq!(m.row_of(1), 1);
        assert_eq!(RowMap::new(false, 0).kind(0), None);
    }

    #[test]
    fn pills_combine_local_and_remote_and_order_kinds() {
        let refs = vec![
            label(RefKind::Tag, "v1", false),
            label(RefKind::RemoteBranch, "origin/main", false),
            label(RefKind::RemoteBranch, "origin/other", false),
            label(RefKind::LocalBranch, "feature", false),
            label(RefKind::Head, "HEAD", false),
            label(RefKind::LocalBranch, "main", true),
            label(RefKind::RemoteBranch, "upstream/main", false),
        ];
        let pills = group_pills(&refs, &ViewOptions::default());
        let names: Vec<&str> = pills.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["main", "feature", "origin/other", "v1"]);
        assert_eq!(
            pills[0].kind,
            PillKind::Branch {
                is_head: true,
                remotes: vec!["origin/main".into(), "upstream/main".into()]
            }
        );
        assert!(pills[0].is_current_branch());
        assert_eq!(pills[0].suffix().as_deref(), Some("☁2"));
        assert_eq!(pills[1].suffix(), None);
        assert_eq!(pills[2].kind, PillKind::Remote);
        // Every kind has a distinct glyph (no colour needed).
        let glyphs: Vec<&str> = pills.iter().map(Pill::glyph).collect();
        assert_eq!(glyphs, ["◉", "⎇", "☁", "◇"]);
    }

    #[test]
    fn pills_detached_head_and_hidden_kinds() {
        let refs = vec![
            label(RefKind::Head, "HEAD", false),
            label(RefKind::LocalBranch, "main", false),
            label(RefKind::RemoteBranch, "origin/main", false),
            label(RefKind::Tag, "v1", false),
            label(RefKind::Stash, "stash@{0}", false),
        ];
        let opts = ViewOptions {
            show_remotes: false,
            show_tags: false,
            ..Default::default()
        };
        let pills = group_pills(&refs, &opts);
        assert_eq!(pills.len(), 3);
        assert_eq!(pills[0].kind, PillKind::DetachedHead);
        assert_eq!(
            pills[1].kind,
            PillKind::Branch {
                is_head: false,
                remotes: vec![]
            }
        );
        assert_eq!(pills[2].kind, PillKind::Stash);
        assert!(group_pills(&[], &opts).is_empty());
    }

    #[test]
    fn stash_indices() {
        assert_eq!(stash_index("stash@{0}"), Some(0));
        assert_eq!(stash_index("stash@{12}"), Some(12));
        assert_eq!(stash_index("stash@{x}"), None);
        assert_eq!(stash_index("main"), None);
        let refs = vec![label(RefKind::Stash, "stash@{3}", false)];
        assert_eq!(commit_stash_index(&refs), Some(3));
        assert_eq!(commit_stash_index(&[]), None);
    }

    #[test]
    fn relative_times() {
        let now = 1_000_000_000;
        assert_eq!(relative_time(now, now + 30), "just now");
        assert_eq!(relative_time(now, now - 59), "just now");
        assert_eq!(relative_time(now, now - 5 * 60), "5 min ago");
        assert_eq!(relative_time(now, now - 3600), "1 hour ago");
        assert_eq!(relative_time(now, now - 5 * 3600), "5 hours ago");
        assert_eq!(relative_time(now, now - 30 * 3600), "yesterday");
        assert_eq!(relative_time(now, now - 4 * 86400), "4 days ago");
        assert_eq!(relative_time(now, now - 21 * 86400), "3 weeks ago");
        assert_eq!(relative_time(now, now - 90 * 86400), "3 months ago");
        assert_eq!(relative_time(now, now - 800 * 86400), "2 years ago");
        assert!(absolute_time(0).starts_with("19"));
    }
}
