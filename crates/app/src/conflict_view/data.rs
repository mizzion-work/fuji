//! Reading one conflicted file and writing its resolution. Everything here
//! blocks on git or the disk: call it from the background executor.

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use git_core::conflict::{self, ConflictFile, ConflictKind, Region};
use git_core::ops::OpState;
use git_core::refs::RefsSnapshot;
use git_core::{Oid, Repo, status};

use super::MergeFiles;
use super::labels::Keeper;
use super::resolution::Resolution;

/// What the view can do with a conflicted file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Content {
    /// Both sides have the file and it is UTF-8 text: region by region.
    Text(Resolution),
    /// Binary or not UTF-8: whole-file choices only. Sizes in bytes.
    Binary {
        ours: Option<usize>,
        theirs: Option<usize>,
    },
    /// One side has no file (deleted / added on one side): keep or delete.
    Presence,
}

/// A loaded conflicted file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileData {
    pub path: String,
    pub kind: ConflictKind,
    pub content: Content,
    /// The worktree bytes this was built from, to notice outside edits.
    pub worktree: Option<Vec<u8>>,
}

/// The status entry's conflict kind as the conflict module names it.
pub fn map_kind(k: status::ConflictKind) -> ConflictKind {
    use status::ConflictKind as S;
    match k {
        S::BothModified => ConflictKind::BothModified,
        S::BothAdded => ConflictKind::BothAdded,
        S::BothDeleted => ConflictKind::BothDeleted,
        S::AddedByUs => ConflictKind::AddedByUs,
        S::AddedByThem => ConflictKind::AddedByThem,
        S::DeletedByUs => ConflictKind::DeletedByUs,
        S::DeletedByThem => ConflictKind::DeletedByThem,
    }
}

/// Git's heuristic: a NUL byte in the first 8000 bytes.
pub fn is_binary(bytes: &[u8]) -> bool {
    bytes[..bytes.len().min(8000)].contains(&0)
}

fn as_text(bytes: &[u8]) -> Option<&str> {
    if is_binary(bytes) {
        return None;
    }
    std::str::from_utf8(bytes).ok()
}

/// A ref pointing at `oid`, for naming a side: local branch, then remote
/// branch, then tag.
pub fn branch_at(refs: &RefsSnapshot, oid: &Oid) -> Option<String> {
    refs.branches
        .iter()
        .find(|b| &b.oid == oid)
        .map(|b| b.name.clone())
        .or_else(|| {
            refs.remote_branches()
                .find(|b| &b.oid == oid)
                .map(|b| b.short_name())
        })
        .or_else(|| {
            refs.tags
                .iter()
                .find(|t| &t.target == oid)
                .map(|t| t.name.clone())
        })
}

/// Copies the base section of each conflict in `from` (a diff3 rendering
/// of the same merge) into the matching conflict of `into` that has none.
/// Conflicts match when both sides are equal; order is kept.
pub fn attach_bases(into: &mut ConflictFile, from: &ConflictFile) {
    let sources: Vec<(&str, &str, &str)> = from
        .regions
        .iter()
        .filter_map(|r| match r {
            Region::Conflict {
                ours,
                base: Some(b),
                theirs,
                ..
            } => Some((ours.as_str(), b.as_str(), theirs.as_str())),
            _ => None,
        })
        .collect();
    let mut next = 0;
    for r in &mut into.regions {
        if let Region::Conflict {
            ours, base, theirs, ..
        } = r
        {
            if base.is_some() {
                continue;
            }
            if let Some(off) = sources[next.min(sources.len())..]
                .iter()
                .position(|(o, _, t)| o == ours && t == theirs)
            {
                *base = Some(sources[next + off].1.to_string());
                next += off + 1;
            }
        }
    }
}

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Re-merges the three stages with `git merge-file` in a diff3 `style`
/// (`zdiff3` or `diff3`) to recover the base text of each conflict.
fn merge_file(repo: &Repo, style: &str, base: &[u8], ours: &[u8], theirs: &[u8]) -> Option<String> {
    let dir = std::env::temp_dir().join(format!(
        "fuji-merge-{}-{}",
        std::process::id(),
        TEMP_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).ok()?;
    let files = [("ours", ours), ("base", base), ("theirs", theirs)];
    let ok = files
        .iter()
        .all(|(n, data)| std::fs::write(dir.join(n), data).is_ok());
    let out = ok.then(|| {
        repo.read()
            .args(["merge-file", "-p", &format!("--{style}")])
            .args(["-L", "ours", "-L", "base", "-L", "theirs"])
            .args(files.iter().map(|(n, _)| dir.join(n)))
            .output()
    });
    let _ = std::fs::remove_dir_all(&dir);
    let out = out?.ok()?;
    // Exit code = number of conflicts; negative on error.
    (out.code.unwrap_or(-1) >= 0).then(|| out.stdout_str())
}

/// Reads `path`'s stages and worktree file and decides how to show it.
pub fn load_file(repo: &Repo, path: &str, kind: ConflictKind) -> git_core::Result<FileData> {
    let v = conflict::versions(repo, path)?;
    let worktree = v.merged_worktree.clone();
    let data = |content| FileData {
        path: path.to_string(),
        kind,
        content,
        worktree: worktree.clone(),
    };
    if !matches!(kind, ConflictKind::BothModified | ConflictKind::BothAdded) {
        return Ok(data(Content::Presence));
    }
    let binary = [&v.base, &v.ours, &v.theirs, &v.merged_worktree]
        .iter()
        .any(|b| b.as_deref().is_some_and(|b| as_text(b).is_none()));
    if binary {
        return Ok(data(Content::Binary {
            ours: v.ours.as_ref().map(Vec::len),
            theirs: v.theirs.as_ref().map(Vec::len),
        }));
    }
    let (ours, theirs) = (
        v.ours.as_deref().unwrap_or(&[]),
        v.theirs.as_deref().unwrap_or(&[]),
    );
    // The worktree file is the truth (it keeps manual edits); rebuild the
    // markers from the stages only when it is gone.
    let worktree_text = v.merged_worktree.as_deref().and_then(as_text);
    let file = text_file(repo, worktree_text, v.base.as_deref(), ours, theirs);
    Ok(data(Content::Text(Resolution::new(file))))
}

/// The regions of a conflicted text file: parsed from `worktree` when it
/// is there, else re-merged from the versions; each conflict gets its base
/// section when one can be recovered.
fn text_file(
    repo: &Repo,
    worktree: Option<&str>,
    base: Option<&[u8]>,
    ours: &[u8],
    theirs: &[u8],
) -> ConflictFile {
    let mut file = match worktree {
        Some(text) => conflict::parse_markers(text),
        None => match merge_file(repo, "diff3", base.unwrap_or(&[]), ours, theirs) {
            Some(text) => conflict::parse_markers(&text),
            None => conflict::parse_markers(&String::from_utf8_lossy(ours)),
        },
    };
    let needs_base = file
        .regions
        .iter()
        .any(|r| matches!(r, Region::Conflict { base: None, .. }));
    if needs_base && let Some(base) = base {
        for style in ["zdiff3", "diff3"] {
            if let Some(text) = merge_file(repo, style, base, ours, theirs) {
                attach_bases(&mut file, &conflict::parse_markers(&text));
            }
        }
    }
    file
}

/// A [`Repo`] value for running repository-free git commands
/// (`git merge-file`) in `dir`.
pub fn scratch_repo(dir: &Path) -> Repo {
    Repo {
        workdir: dir.to_path_buf(),
        git_dir: dir.to_path_buf(),
        common_dir: dir.to_path_buf(),
    }
}

fn read_file(p: &Path) -> git_core::Result<Vec<u8>> {
    if git_core::no_index::is_null(p) {
        return Ok(Vec::new());
    }
    std::fs::read(p).map_err(|e| git_core::Error::Other(format!("{}: {e}", p.display())))
}

/// Loads the files git hands a merge tool (`fuji mergetool`). The merged
/// file is what git wrote into the working tree (with conflict markers);
/// it is parsed like a conflicted worktree file.
pub fn load_merge_files(f: &MergeFiles) -> git_core::Result<FileData> {
    let local = read_file(&f.local)?;
    let remote = read_file(&f.remote)?;
    let base = f.base.as_deref().map(read_file).transpose()?;
    let merged = std::fs::read(&f.merged).ok();
    let kind = if base.is_some() {
        ConflictKind::BothModified
    } else {
        ConflictKind::BothAdded
    };
    let data = |content| FileData {
        path: f.display.clone(),
        kind,
        content,
        worktree: merged.clone(),
    };
    let binary = [Some(&local), Some(&remote), base.as_ref(), merged.as_ref()]
        .iter()
        .any(|b| b.is_some_and(|b| as_text(b).is_none()));
    if binary {
        return Ok(data(Content::Binary {
            ours: Some(local.len()),
            theirs: Some(remote.len()),
        }));
    }
    let dir = f
        .merged
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(std::env::temp_dir);
    let repo = scratch_repo(&dir);
    let worktree_text = merged.as_deref().and_then(as_text);
    let file = text_file(&repo, worktree_text, base.as_deref(), &local, &remote);
    Ok(data(Content::Text(Resolution::new(file))))
}

/// What the repository around a merged file says about the merge in
/// progress, for naming the sides. Empty outside a repository.
#[derive(Debug, Clone, Default)]
pub struct MergeFacts {
    pub op: Option<OpState>,
    pub refs: Option<RefsSnapshot>,
}

pub fn merge_facts(merged: &Path) -> MergeFacts {
    let Some(repo) = merged.parent().and_then(|d| Repo::open(d).ok()) else {
        return MergeFacts::default();
    };
    MergeFacts {
        op: git_core::ops::operation_state(&repo).ok().flatten(),
        refs: git_core::refs::list_refs(&repo).ok(),
    }
}

/// Writes the merged text; with `stage`, also marks the file resolved.
pub fn save(repo: &Repo, path: &str, text: &str, stage: bool) -> git_core::Result<()> {
    if stage {
        conflict::resolve_with(repo, path, text.as_bytes())
    } else {
        std::fs::write(repo.workdir.join(path), text)?;
        Ok(())
    }
}

/// Resolves a file-presence conflict by keeping the version `keeper` has.
pub fn keep_file(repo: &Repo, path: &str, keeper: Keeper) -> git_core::Result<()> {
    match keeper {
        Keeper::Ours => conflict::take_ours(repo, path),
        Keeper::Theirs => conflict::take_theirs(repo, path),
        Keeper::Neither => delete_file(repo, path),
    }
}

/// Resolves by deleting the file (and staging the deletion).
pub fn delete_file(repo: &Repo, path: &str) -> git_core::Result<()> {
    let full = repo.workdir.join(path);
    if full.symlink_metadata().is_ok() {
        std::fs::remove_file(&full)?;
    }
    conflict::mark_resolved(repo, path)
}

/// Puts the conflict back as git first wrote it (`git checkout -m`), also
/// after it was marked resolved.
pub fn reset_conflict(repo: &Repo, path: &str) -> git_core::Result<()> {
    repo.git()
        .args(["--literal-pathspecs", "checkout", "-m", "--"])
        .arg(path)
        .run()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conflict_view::labels::{LabelFacts, side_labels};
    use crate::conflict_view::resolution::{Pick, has_markers};
    use crate::testutil::TestRepo;
    use git_core::conflict::parse_markers;
    use git_core::ops::{MergeOptions, OpOutcome};

    fn conflicted(
        files_main: &[(&str, &str)],
        files_feature: &[(&str, &str)],
        base: &[(&str, &str)],
    ) -> TestRepo {
        let t = TestRepo::new();
        t.commit("base", base);
        t.git(&["switch", "-q", "-c", "feature"]);
        for (p, c) in files_feature {
            if c.is_empty() {
                t.git(&["rm", "-q", p]);
            } else {
                t.write(p, c);
            }
        }
        t.commit("feature", &[]);
        t.git(&["switch", "-q", "main"]);
        for (p, c) in files_main {
            if c.is_empty() {
                t.git(&["rm", "-q", p]);
            } else {
                t.write(p, c);
            }
        }
        t.commit("main", &[]);
        let out = git_core::ops::merge(&t.repo, "feature", &MergeOptions::default()).unwrap();
        assert!(matches!(out, OpOutcome::Conflicts(_)), "{out:?}");
        t
    }

    #[test]
    fn loads_text_conflict_with_base_from_stages() {
        let t = conflicted(
            &[("f.txt", "one\nOURS\nthree\n")],
            &[("f.txt", "one\nTHEIRS\nthree\n")],
            &[("f.txt", "one\ntwo\nthree\n")],
        );
        let d = load_file(&t.repo, "f.txt", ConflictKind::BothModified).unwrap();
        let Content::Text(mut r) = d.content else {
            panic!("expected text")
        };
        assert_eq!(r.conflict_count(), 1);
        let s = r.sides(0).unwrap();
        assert_eq!((s.ours, s.theirs), ("OURS\n", "THEIRS\n"));
        // merge.conflictStyle is "merge", so the base comes from merge-file.
        assert_eq!(s.base, Some("two\n"));
        r.set_pick(0, Pick::Base);
        save(&t.repo, "f.txt", &r.result_text(), true).unwrap();
        assert_eq!(t.read("f.txt"), "one\ntwo\nthree\n");
        assert!(conflict::conflicts(&t.repo).unwrap().is_empty());

        // Reset brings the conflict back, even after it was resolved.
        reset_conflict(&t.repo, "f.txt").unwrap();
        assert_eq!(conflict::conflicts(&t.repo).unwrap().len(), 1);
        assert!(has_markers(&t.read("f.txt")));
    }

    #[test]
    fn save_without_staging_keeps_conflict() {
        let t = conflicted(
            &[("f.txt", "a\n")],
            &[("f.txt", "b\n")],
            &[("f.txt", "base\n")],
        );
        save(&t.repo, "f.txt", "merged\n", false).unwrap();
        assert_eq!(t.read("f.txt"), "merged\n");
        assert_eq!(conflict::conflicts(&t.repo).unwrap().len(), 1);
        // The worktree file is now the source: no markers, no conflicts.
        let d = load_file(&t.repo, "f.txt", ConflictKind::BothModified).unwrap();
        let Content::Text(r) = d.content else {
            panic!()
        };
        assert_eq!(r.conflict_count(), 0);
        assert_eq!(r.result_text(), "merged\n");
    }

    #[test]
    fn delete_modify_conflicts() {
        let t = conflicted(
            &[
                ("keep.txt", "changed on main\n"),
                ("gone.txt", "changed on main\n"),
            ],
            &[("keep.txt", ""), ("gone.txt", "")],
            &[("keep.txt", "base\n"), ("gone.txt", "base\n")],
        );
        let c = conflict::conflicts(&t.repo).unwrap();
        assert!(c.iter().all(|e| e.kind == ConflictKind::DeletedByThem));
        let d = load_file(&t.repo, "keep.txt", ConflictKind::DeletedByThem).unwrap();
        assert_eq!(d.content, Content::Presence);

        keep_file(&t.repo, "keep.txt", Keeper::Ours).unwrap();
        assert_eq!(t.read("keep.txt"), "changed on main\n");
        delete_file(&t.repo, "gone.txt").unwrap();
        assert!(!t.path().join("gone.txt").exists());
        assert!(conflict::conflicts(&t.repo).unwrap().is_empty());
        let staged = t.git(&["diff", "--cached", "--name-status"]);
        assert!(staged.contains("D\tgone.txt"), "{staged}");
    }

    #[test]
    fn binary_conflicts_offer_whole_file_choices() {
        let t = TestRepo::new();
        std::fs::write(t.path().join("img.bin"), b"\0base").unwrap();
        t.commit("base", &[]);
        t.git(&["switch", "-q", "-c", "feature"]);
        std::fs::write(t.path().join("img.bin"), b"\0theirs!").unwrap();
        t.commit("feature", &[]);
        t.git(&["switch", "-q", "main"]);
        std::fs::write(t.path().join("img.bin"), b"\0ours").unwrap();
        t.commit("main", &[]);
        git_core::ops::merge(&t.repo, "feature", &MergeOptions::default()).unwrap();
        let d = load_file(&t.repo, "img.bin", ConflictKind::BothModified).unwrap();
        assert_eq!(
            d.content,
            Content::Binary {
                ours: Some(5),
                theirs: Some(8)
            }
        );
        keep_file(&t.repo, "img.bin", Keeper::Theirs).unwrap();
        assert_eq!(
            std::fs::read(t.path().join("img.bin")).unwrap(),
            b"\0theirs!"
        );
        assert!(is_binary(b"a\0b"));
        assert!(!is_binary(b"plain"));
    }

    #[test]
    fn attaches_bases_by_matching_sides() {
        let mut target = parse_markers(
            "<<<<<<< a\nx\n=======\ny\n>>>>>>> b\nmid\n<<<<<<< a\np\n=======\nq\n>>>>>>> b\n",
        );
        let source =
            parse_markers("<<<<<<< ours\np\n||||||| base\nP\n=======\nq\n>>>>>>> theirs\n");
        attach_bases(&mut target, &source);
        let bases: Vec<Option<String>> = target
            .regions
            .iter()
            .filter_map(|r| match r {
                Region::Conflict { base, .. } => Some(base.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(bases, vec![None, Some("P\n".to_string())]);
    }

    #[test]
    fn rebase_labels_from_a_real_repository() {
        let t = TestRepo::new();
        t.commit("base", &[("f.txt", "base\n")]);
        t.git(&["switch", "-q", "-c", "feature"]);
        t.commit("feature work", &[("f.txt", "feature\n")]);
        t.git(&["switch", "-q", "main"]);
        t.commit("main work", &[("f.txt", "main\n")]);
        t.git(&["switch", "-q", "feature"]);
        let out = git_core::ops::rebase(&t.repo, "main").unwrap();
        assert!(matches!(out, OpOutcome::Conflicts(_)));
        let op = git_core::ops::operation_state(&t.repo).unwrap();
        let refs = git_core::refs::list_refs(&t.repo).unwrap();
        let d = load_file(&t.repo, "f.txt", ConflictKind::BothModified).unwrap();
        let Content::Text(r) = d.content else {
            panic!()
        };
        let names = |o: &Oid| branch_at(&refs, o);
        let l = side_labels(&LabelFacts {
            op: op.as_ref(),
            head_branch: refs.head.branch(),
            branch_at: &names,
            markers: r.marker_labels(),
        });
        // Git's stage 2 ("ours") holds main's text during the rebase...
        assert_eq!(r.sides(0).unwrap().ours, "main\n");
        // ...and the labels say so by name.
        assert_eq!(l.ours.name, "main");
        assert_eq!(l.theirs.name, "feature");
        assert!(l.swapped);
    }
}
