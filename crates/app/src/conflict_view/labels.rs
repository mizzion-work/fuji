//! Names for the two sides of a conflict, by branch rather than by git's
//! "ours" / "theirs" (which swap meaning during a rebase), plus the
//! human text for each kind of conflicted file.

use git_core::Oid;
use git_core::conflict::ConflictKind;
use git_core::ops::OpState;

/// One side of a conflict as shown to the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SideLabel {
    /// Branch or commit name: `main`, `feature`, `1a2b3c4 Fix typo`.
    pub name: String,
    /// Short note shown after the name: `HEAD`, `rebasing onto`.
    pub note: Option<String>,
}

impl SideLabel {
    fn new(name: impl Into<String>, note: Option<&str>) -> Self {
        Self {
            name: name.into(),
            note: note.map(str::to_string),
        }
    }

    /// `main (HEAD)` / `feature`.
    pub fn title(&self) -> String {
        match &self.note {
            Some(n) => format!("{} ({n})", self.name),
            None => self.name.clone(),
        }
    }
}

/// Both sides plus the explanation of git's terms for them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SideLabels {
    /// Stage 2 (`--ours`).
    pub ours: SideLabel,
    /// Stage 3 (`--theirs`).
    pub theirs: SideLabel,
    /// The operation in progress: `merge`, `rebase`, `cherry-pick`, `revert`.
    pub op: Option<&'static str>,
    /// Git's "ours" is not the user's own work (rebase).
    pub swapped: bool,
    /// Tooltip for the ours column header.
    pub ours_tooltip: String,
    /// Tooltip for the theirs column header.
    pub theirs_tooltip: String,
}

/// What [`side_labels`] needs to know about the repository.
pub struct LabelFacts<'a> {
    pub op: Option<&'a OpState>,
    /// The checked-out branch (`None` when HEAD is detached, as in a rebase).
    pub head_branch: Option<&'a str>,
    /// A ref name pointing at a commit (local branch first), if any.
    pub branch_at: &'a dyn Fn(&Oid) -> Option<String>,
    /// Labels written after `<<<<<<<` and `>>>>>>>` in the file, if any.
    pub markers: Option<(&'a str, &'a str)>,
}

fn usable(label: &str) -> Option<&str> {
    let l = label.trim();
    (!l.is_empty() && l != "HEAD" && l != "ours" && l != "theirs").then_some(l)
}

/// Labels both sides by branch for the operation in progress.
pub fn side_labels(f: &LabelFacts<'_>) -> SideLabels {
    let head = |note: Option<&str>| match f.head_branch {
        Some(b) => SideLabel::new(b, note.or(Some("HEAD"))),
        None => SideLabel::new("HEAD", note),
    };
    let marker_ours = f.markers.and_then(|(o, _)| usable(o));
    let marker_theirs = f.markers.and_then(|(_, t)| usable(t));
    let name_or_short = |oid: Option<&Oid>| -> Option<String> {
        let oid = oid?;
        Some((f.branch_at)(oid).unwrap_or_else(|| oid.short().to_string()))
    };
    let stage_note = |side: &str, stage: u8| {
        format!("Git calls this side “{side}” (index stage {stage}, `git checkout --{side}`).")
    };

    match f.op {
        Some(OpState::Rebase(r)) => {
            let onto = name_or_short(r.onto.as_ref()).unwrap_or_else(|| "upstream".into());
            let branch = r
                .head_name
                .clone()
                .unwrap_or_else(|| "detached HEAD".into());
            let commit = r
                .stopped_at
                .as_ref()
                .map(|o| format!("commit {}", o.short()));
            let ours = SideLabel::new(onto.clone(), Some("rebasing onto"));
            let theirs = SideLabel {
                name: branch.clone(),
                note: commit.clone().or_else(|| Some("your commit".into())),
            };
            let why = format!(
                "During a rebase git swaps the names: “ours” is {onto}, the branch being rebased onto, and “theirs” is your {} from {branch} being replayed on top of it.",
                commit.unwrap_or_else(|| "commit".into())
            );
            SideLabels {
                ours,
                theirs,
                op: Some("rebase"),
                swapped: true,
                ours_tooltip: format!("{} {why}", stage_note("ours", 2)),
                theirs_tooltip: format!("{} {why}", stage_note("theirs", 3)),
            }
        }
        Some(OpState::Merge { head: merge_head }) => {
            let ours = head(None);
            let theirs_name = merge_head
                .as_ref()
                .and_then(|o| (f.branch_at)(o))
                .or_else(|| marker_theirs.map(str::to_string))
                .or_else(|| merge_head.as_ref().map(|o| o.short().to_string()))
                .unwrap_or_else(|| "MERGE_HEAD".into());
            let why = format!(
                "In a merge “ours” is the checked-out branch {} and “theirs” is {theirs_name}, the branch being merged in.",
                ours.name
            );
            SideLabels {
                theirs: SideLabel::new(theirs_name, None),
                ours,
                op: Some("merge"),
                swapped: false,
                ours_tooltip: format!("{} {why}", stage_note("ours", 2)),
                theirs_tooltip: format!("{} {why}", stage_note("theirs", 3)),
            }
        }
        Some(OpState::CherryPick { head: pick }) => {
            let ours = head(None);
            let name = marker_theirs
                .map(str::to_string)
                .or_else(|| pick.as_ref().map(|o| o.short().to_string()))
                .unwrap_or_else(|| "picked commit".into());
            let why = format!(
                "In a cherry-pick “ours” is the checked-out branch {} and “theirs” is the commit being picked.",
                ours.name
            );
            SideLabels {
                ours,
                theirs: SideLabel::new(name, Some("cherry-picked")),
                op: Some("cherry-pick"),
                swapped: false,
                ours_tooltip: format!("{} {why}", stage_note("ours", 2)),
                theirs_tooltip: format!("{} {why}", stage_note("theirs", 3)),
            }
        }
        Some(OpState::Revert { head: reverted }) => {
            let ours = head(None);
            let name = marker_theirs
                .map(str::to_string)
                .or_else(|| {
                    reverted
                        .as_ref()
                        .map(|o| format!("parent of {}", o.short()))
                })
                .unwrap_or_else(|| "reverted commit".into());
            let why = format!(
                "In a revert “ours” is the checked-out branch {} and “theirs” is the state before the reverted commit.",
                ours.name
            );
            SideLabels {
                ours,
                theirs: SideLabel::new(name, Some("revert")),
                op: Some("revert"),
                swapped: false,
                ours_tooltip: format!("{} {why}", stage_note("ours", 2)),
                theirs_tooltip: format!("{} {why}", stage_note("theirs", 3)),
            }
        }
        Some(OpState::Bisect) | None => {
            // Stash apply/pop, `checkout -m`, ...: the markers name the sides.
            let ours = match marker_ours {
                Some(l) => SideLabel::new(l, None),
                None => head(None),
            };
            let theirs = SideLabel::new(marker_theirs.unwrap_or("incoming"), None);
            SideLabels {
                ours_tooltip: format!(
                    "{} This is the version that was checked out.",
                    stage_note("ours", 2)
                ),
                theirs_tooltip: format!(
                    "{} This is the version being applied.",
                    stage_note("theirs", 3)
                ),
                ours,
                theirs,
                op: None,
                swapped: false,
            }
        }
    }
}

/// Short text for a conflict kind, as in the file list.
pub fn kind_text(kind: ConflictKind) -> &'static str {
    match kind {
        ConflictKind::BothModified => "both modified",
        ConflictKind::BothAdded => "both added",
        ConflictKind::BothDeleted => "both deleted",
        ConflictKind::DeletedByUs => "deleted by us",
        ConflictKind::DeletedByThem => "deleted by them",
        ConflictKind::AddedByUs => "added by us",
        ConflictKind::AddedByThem => "added by them",
    }
}

/// [`kind_text`] with branch names instead of us/them.
pub fn kind_text_named(kind: ConflictKind, l: &SideLabels) -> String {
    let (o, t) = (&l.ours.name, &l.theirs.name);
    match kind {
        ConflictKind::BothModified => "modified on both sides".into(),
        ConflictKind::BothAdded => "added on both sides".into(),
        ConflictKind::BothDeleted => "deleted on both sides".into(),
        ConflictKind::DeletedByUs => format!("deleted in {o}"),
        ConflictKind::DeletedByThem => format!("deleted in {t}"),
        ConflictKind::AddedByUs => format!("only in {o}"),
        ConflictKind::AddedByThem => format!("only in {t}"),
    }
}

/// Which side keeps the file when one side deleted it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Keeper {
    Ours,
    Theirs,
    /// Neither side has the file.
    Neither,
}

/// For conflicts where a side has no file: the explanation shown instead of
/// the three columns and which side's version "Keep file" takes.
/// `None` for content conflicts (both sides have the file).
pub fn presence_conflict(kind: ConflictKind, l: &SideLabels) -> Option<(String, Keeper)> {
    let (o, t) = (l.ours.title(), l.theirs.title());
    Some(match kind {
        ConflictKind::BothModified | ConflictKind::BothAdded => return None,
        ConflictKind::DeletedByThem => (format!("Deleted in {t}, modified in {o}."), Keeper::Ours),
        ConflictKind::DeletedByUs => (format!("Deleted in {o}, modified in {t}."), Keeper::Theirs),
        ConflictKind::AddedByUs => (
            format!("Only {o} has this file (usually after a rename on the other side)."),
            Keeper::Ours,
        ),
        ConflictKind::AddedByThem => (
            format!("Only {t} has this file (usually after a rename on the other side)."),
            Keeper::Theirs,
        ),
        ConflictKind::BothDeleted => (
            "Deleted on both sides (usually renamed differently on each side).".into(),
            Keeper::Neither,
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use git_core::ops::RebaseState;

    fn oid(s: &str) -> Oid {
        Oid(s.repeat(40 / s.len()))
    }

    fn names(o: &Oid) -> Option<String> {
        match &o.0[..1] {
            "a" => Some("main".into()),
            "b" => Some("feature".into()),
            _ => None,
        }
    }

    #[test]
    fn merge_labels_use_branch_names() {
        let op = OpState::Merge {
            head: Some(oid("b")),
        };
        let l = side_labels(&LabelFacts {
            op: Some(&op),
            head_branch: Some("main"),
            branch_at: &names,
            markers: Some(("HEAD", "feature")),
        });
        assert_eq!(l.ours.title(), "main (HEAD)");
        assert_eq!(l.theirs.title(), "feature");
        assert!(!l.swapped);
        assert_eq!(l.op, Some("merge"));
        assert!(l.ours_tooltip.contains("“ours”"));
    }

    #[test]
    fn merge_of_unnamed_commit_falls_back_to_marker_then_sha() {
        let op = OpState::Merge {
            head: Some(oid("c")),
        };
        let mk = |markers| {
            side_labels(&LabelFacts {
                op: Some(&op),
                head_branch: Some("main"),
                branch_at: &names,
                markers,
            })
        };
        assert_eq!(mk(Some(("HEAD", "origin/x"))).theirs.name, "origin/x");
        assert_eq!(mk(None).theirs.name, "ccccccc");
    }

    #[test]
    fn rebase_swaps_sides() {
        let op = OpState::Rebase(RebaseState {
            interactive: false,
            step: 1,
            total: 2,
            head_name: Some("feature".into()),
            onto: Some(oid("a")),
            stopped_at: Some(oid("d")),
        });
        let l = side_labels(&LabelFacts {
            op: Some(&op),
            head_branch: None,
            branch_at: &names,
            markers: Some(("HEAD", "ddddddd (Fix)")),
        });
        // Git's "ours" during a rebase is the upstream branch.
        assert_eq!(l.ours.name, "main");
        assert_eq!(l.ours.title(), "main (rebasing onto)");
        assert_eq!(l.theirs.name, "feature");
        assert_eq!(l.theirs.title(), "feature (commit ddddddd)");
        assert!(l.swapped);
        assert!(l.theirs_tooltip.contains("swaps"));
    }

    #[test]
    fn cherry_pick_and_revert() {
        let op = OpState::CherryPick {
            head: Some(oid("e")),
        };
        let l = side_labels(&LabelFacts {
            op: Some(&op),
            head_branch: Some("main"),
            branch_at: &names,
            markers: None,
        });
        assert_eq!(l.ours.title(), "main (HEAD)");
        assert_eq!(l.theirs.title(), "eeeeeee (cherry-picked)");
        assert_eq!(l.op, Some("cherry-pick"));

        let op = OpState::Revert {
            head: Some(oid("e")),
        };
        let l = side_labels(&LabelFacts {
            op: Some(&op),
            head_branch: None,
            branch_at: &names,
            markers: None,
        });
        assert_eq!(l.ours.title(), "HEAD");
        assert_eq!(l.theirs.name, "parent of eeeeeee");
    }

    #[test]
    fn no_operation_uses_marker_labels() {
        let l = side_labels(&LabelFacts {
            op: None,
            head_branch: Some("main"),
            branch_at: &names,
            markers: Some(("Updated upstream", "Stashed changes")),
        });
        assert_eq!(l.ours.name, "Updated upstream");
        assert_eq!(l.theirs.name, "Stashed changes");
        assert_eq!(l.op, None);
    }

    #[test]
    fn presence_conflicts_name_the_sides() {
        let op = OpState::Merge {
            head: Some(oid("b")),
        };
        let l = side_labels(&LabelFacts {
            op: Some(&op),
            head_branch: Some("main"),
            branch_at: &names,
            markers: None,
        });
        let (text, keep) = presence_conflict(ConflictKind::DeletedByThem, &l).unwrap();
        assert_eq!(text, "Deleted in feature, modified in main (HEAD).");
        assert_eq!(keep, Keeper::Ours);
        let (text, keep) = presence_conflict(ConflictKind::DeletedByUs, &l).unwrap();
        assert_eq!(text, "Deleted in main (HEAD), modified in feature.");
        assert_eq!(keep, Keeper::Theirs);
        assert_eq!(
            presence_conflict(ConflictKind::BothDeleted, &l).unwrap().1,
            Keeper::Neither
        );
        assert!(presence_conflict(ConflictKind::BothModified, &l).is_none());
        assert_eq!(kind_text(ConflictKind::DeletedByThem), "deleted by them");
        assert_eq!(
            kind_text_named(ConflictKind::DeletedByThem, &l),
            "deleted in feature"
        );
    }
}
