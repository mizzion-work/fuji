//! The list of files a resolution session works through. Files stay in the
//! list after they are resolved (shown with ✓) until the operation moves on
//! to a new step with new conflicts.

use git_core::conflict::ConflictKind;
use git_core::ops::OpState;

/// One file of the session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileEntry {
    pub path: String,
    pub kind: ConflictKind,
    /// No longer conflicted in the index.
    pub resolved: bool,
}

/// Identifies one stop of an operation: a rebase stopping at the next
/// commit is a new stop with a fresh list of conflicts.
pub fn op_key(op: Option<&OpState>) -> Option<String> {
    let oid = |o: &Option<git_core::Oid>| o.as_ref().map(|o| o.0.clone()).unwrap_or_default();
    Some(match op? {
        OpState::Merge { head } => format!("merge:{}", oid(head)),
        OpState::Rebase(r) => format!("rebase:{}:{}", r.step, oid(&r.stopped_at)),
        OpState::CherryPick { head } => format!("cherry-pick:{}", oid(head)),
        OpState::Revert { head } => format!("revert:{}", oid(head)),
        OpState::Bisect => "bisect".into(),
    })
}

/// Updates the session list from the paths conflicted right now. With
/// `reset` (a new operation stop) the list starts over; otherwise files
/// that left the conflicted set are kept as resolved and new ones appended.
pub fn merge_file_list(
    old: &[FileEntry],
    current: &[(String, ConflictKind)],
    reset: bool,
) -> Vec<FileEntry> {
    let mut out: Vec<FileEntry> = if reset {
        Vec::new()
    } else {
        old.iter()
            .map(|e| {
                let now = current.iter().find(|(p, _)| *p == e.path);
                FileEntry {
                    path: e.path.clone(),
                    kind: now.map(|(_, k)| *k).unwrap_or(e.kind),
                    resolved: now.is_none(),
                }
            })
            .collect()
    };
    for (p, k) in current {
        if !out.iter().any(|e| &e.path == p) {
            out.push(FileEntry {
                path: p.clone(),
                kind: *k,
                resolved: false,
            });
        }
    }
    out
}

/// The next unresolved file after `from` (wrapping), else any unresolved.
pub fn next_unresolved(files: &[FileEntry], from: Option<usize>) -> Option<usize> {
    let n = files.len();
    let start = from.map(|f| f + 1).unwrap_or(0);
    (0..n)
        .map(|k| (start + k) % n)
        .find(|&i| !files[i].resolved)
}

/// "2 of 5 unresolved" / "All 5 resolved".
pub fn counter_text(unresolved: usize, total: usize) -> String {
    match (unresolved, total) {
        (_, 0) => "No conflicts".into(),
        (0, 1) => "Resolved".into(),
        (0, n) => format!("All {n} resolved"),
        (u, n) => format!("{u} of {n} unresolved"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use git_core::Oid;
    use git_core::ops::RebaseState;

    fn cur(paths: &[&str]) -> Vec<(String, ConflictKind)> {
        paths
            .iter()
            .map(|p| (p.to_string(), ConflictKind::BothModified))
            .collect()
    }

    #[test]
    fn keeps_resolved_files_and_appends_new_ones() {
        let l = merge_file_list(&[], &cur(&["a", "b"]), false);
        assert_eq!(l.len(), 2);
        assert!(l.iter().all(|e| !e.resolved));
        let l = merge_file_list(&l, &cur(&["b", "c"]), false);
        let state: Vec<(&str, bool)> = l.iter().map(|e| (e.path.as_str(), e.resolved)).collect();
        assert_eq!(state, vec![("a", true), ("b", false), ("c", false)]);
        // Reset to conflicted again.
        let l = merge_file_list(&l, &cur(&["a", "b", "c"]), false);
        assert!(l.iter().all(|e| !e.resolved));
        // A new stop starts over.
        let l = merge_file_list(&l, &cur(&["z"]), true);
        assert_eq!(l.len(), 1);
        assert_eq!(l[0].path, "z");
    }

    #[test]
    fn finds_next_unresolved_file() {
        let mut l = merge_file_list(&[], &cur(&["a", "b", "c"]), false);
        assert_eq!(next_unresolved(&l, None), Some(0));
        l[0].resolved = true;
        l[1].resolved = true;
        assert_eq!(next_unresolved(&l, Some(0)), Some(2));
        assert_eq!(next_unresolved(&l, Some(2)), Some(2));
        l[2].resolved = true;
        assert_eq!(next_unresolved(&l, Some(1)), None);
        assert_eq!(next_unresolved(&[], None), None);
    }

    #[test]
    fn op_keys_change_per_stop() {
        let r = |step, sha: &str| {
            OpState::Rebase(RebaseState {
                interactive: false,
                step,
                total: 3,
                head_name: Some("f".into()),
                onto: None,
                stopped_at: Some(Oid(sha.into())),
            })
        };
        assert_ne!(op_key(Some(&r(1, "aa"))), op_key(Some(&r(2, "bb"))));
        assert_eq!(op_key(Some(&r(1, "aa"))), op_key(Some(&r(1, "aa"))));
        assert_eq!(op_key(None), None);
        assert_eq!(
            op_key(Some(&OpState::Merge {
                head: Some(Oid("cc".into()))
            }))
            .as_deref(),
            Some("merge:cc")
        );
    }

    #[test]
    fn counts() {
        assert_eq!(counter_text(2, 5), "2 of 5 unresolved");
        assert_eq!(counter_text(0, 5), "All 5 resolved");
        assert_eq!(counter_text(0, 1), "Resolved");
        assert_eq!(counter_text(0, 0), "No conflicts");
    }
}
