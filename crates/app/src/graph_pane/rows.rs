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

/// Width the leading pill of the Branch / Tag column may take: the column
/// less its left padding, the "+N" badge (when refs are hidden) and room for
/// the connector to the graph.
pub fn lead_pill_width(column: f32, hidden: usize) -> f32 {
    const PAD: f32 = 8.0;
    const LINK: f32 = 12.0;
    const BADGE: f32 = 34.0;
    let badge = if hidden > 0 { BADGE } else { 0.0 };
    (column - PAD - LINK - badge).max(40.0)
}

/// Hover text of the "+N" badge: one line per ref it stands for.
pub fn hidden_pills_tooltip(hidden: &[Pill]) -> String {
    let mut lines: Vec<String> = hidden.iter().map(Pill::tooltip).collect();
    lines.push("Right-click for actions".into());
    lines.join("\n")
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

/// Relative date for the date column; same format as everywhere else
/// (see [`crate::commit_details::relative_time`]).
#[cfg_attr(not(test), allow(dead_code))]
pub fn relative_time(now: i64, t: i64) -> String {
    crate::commit_details::relative_time(t, now)
}

/// The date column: relative or absolute, as chosen in Settings.
pub fn date_label(now: i64, t: i64) -> String {
    crate::commit_details::when(t, now)
}

/// What a screen reader says for a commit row: subject first, then who,
/// when, the refs on it and the short id.
pub fn commit_a11y_label(
    subject: &str,
    author: &str,
    when: &str,
    short_oid: &str,
    pills: &[Pill],
    merge: bool,
) -> String {
    let mut s = subject.to_string();
    if merge {
        s.push_str(", merge");
    }
    s.push_str(&format!(", {author}, {when}"));
    for p in pills {
        s.push_str(", ");
        s.push_str(&p.tooltip());
    }
    s.push_str(&format!(", commit {short_oid}"));
    s
}

/// What a screen reader says for the uncommitted-changes row.
pub fn working_copy_a11y_label(files: usize, op: Option<&str>) -> String {
    let mut s = format!(
        "Uncommitted changes, {files} file{}",
        if files == 1 { "" } else { "s" }
    );
    if let Some(op) = op {
        s.push_str(&format!(", {op} in progress"));
    }
    s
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

    #[test]
    fn a11y_labels_for_rows() {
        let pills = vec![Pill {
            kind: PillKind::Branch {
                is_head: true,
                remotes: vec!["origin/main".into()],
            },
            name: "main".into(),
        }];
        assert_eq!(
            commit_a11y_label("Fix it", "Mee", "2h ago", "abc1234", &pills, false),
            "Fix it, Mee, 2h ago, Branch main (checked out) = origin/main, commit abc1234"
        );
        assert_eq!(
            working_copy_a11y_label(1, Some("rebase")),
            "Uncommitted changes, 1 file, rebase in progress"
        );
    }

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
    fn branch_tag_column_layout() {
        assert_eq!(lead_pill_width(190.0, 0), 170.0);
        assert_eq!(lead_pill_width(190.0, 2), 136.0);
        assert_eq!(lead_pill_width(50.0, 3), 40.0);
        let hidden = vec![
            Pill {
                kind: PillKind::Tag,
                name: "v1".into(),
            },
            Pill {
                kind: PillKind::Remote,
                name: "origin/x".into(),
            },
        ];
        assert_eq!(
            hidden_pills_tooltip(&hidden),
            "Tag v1\nRemote branch origin/x\nRight-click for actions"
        );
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
