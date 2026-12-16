//! Merge conflicts: listing, reading the three versions, parsing conflict
//! markers, building a resolution, and marking paths resolved.

use std::collections::BTreeMap;

use crate::error::{Error, Result};
use crate::repo::Repo;

/// Which sides of a conflict still have the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictKind {
    /// Changed on both sides (`UU`).
    BothModified,
    /// Added on both sides with different content (`AA`).
    BothAdded,
    /// Deleted on both sides (`DD`, usually from a rename).
    BothDeleted,
    /// We deleted it, they modified it (`DU`).
    DeletedByUs,
    /// They deleted it, we modified it (`UD`).
    DeletedByThem,
    /// Only we added it (`AU`, rename-related).
    AddedByUs,
    /// Only they added it (`UA`, rename-related).
    AddedByThem,
}

/// One conflicted path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConflictEntry {
    /// Path relative to the workdir.
    pub path: String,
    /// What kind of conflict it is.
    pub kind: ConflictKind,
}

/// The versions of a conflicted file. A side is `None` when it does not
/// have the file (deleted / never added).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ConflictVersions {
    /// Common ancestor (stage 1).
    pub base: Option<Vec<u8>>,
    /// Our side (stage 2; during a rebase this is the branch being rebased onto).
    pub ours: Option<Vec<u8>>,
    /// Their side (stage 3; during a rebase this is the commit being replayed).
    pub theirs: Option<Vec<u8>>,
    /// The working tree file, usually with conflict markers.
    pub merged_worktree: Option<Vec<u8>>,
}

/// A piece of a file with conflict markers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Region {
    /// Text outside any conflict, with its original line endings.
    Common(String),
    /// One conflict hunk. Each side keeps its original line endings.
    Conflict {
        ours: String,
        /// Present with `diff3` / `zdiff3` conflict style.
        base: Option<String>,
        theirs: String,
        /// Label after `<<<<<<<` (e.g. `HEAD`).
        ours_label: String,
        /// Label after `>>>>>>>` (e.g. a branch name).
        theirs_label: String,
    },
}

/// A parsed file with conflict markers.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ConflictFile {
    /// Regions in file order.
    pub regions: Vec<Region>,
}

impl ConflictFile {
    /// Number of conflict regions.
    pub fn conflict_count(&self) -> usize {
        self.regions
            .iter()
            .filter(|r| matches!(r, Region::Conflict { .. }))
            .count()
    }

    /// See [`render`].
    pub fn render(&self, choices: &[Choice]) -> String {
        render(&self.regions, choices)
    }
}

/// How to resolve one conflict region.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Choice {
    /// Keep our side.
    Ours,
    /// Keep their side.
    Theirs,
    /// Ours followed by theirs.
    Both,
    /// The common ancestor (empty when the markers had no base section).
    Base,
    /// Arbitrary replacement text.
    Custom(String),
}

/// Lists conflicted paths with their kind (`ls-files -u -z`), sorted by path.
pub fn conflicts(repo: &Repo) -> Result<Vec<ConflictEntry>> {
    let mut stages: BTreeMap<String, [bool; 3]> = BTreeMap::new();
    for (path, stage, _) in unmerged(repo, None)? {
        stages.entry(path).or_default()[stage - 1] = true;
    }
    Ok(stages
        .into_iter()
        .map(|(path, s)| {
            let kind = match (s[0], s[1], s[2]) {
                (true, true, true) => ConflictKind::BothModified,
                (false, true, true) => ConflictKind::BothAdded,
                (true, true, false) => ConflictKind::DeletedByThem,
                (true, false, true) => ConflictKind::DeletedByUs,
                (true, false, false) => ConflictKind::BothDeleted,
                (false, true, false) => ConflictKind::AddedByUs,
                (false, false, true) => ConflictKind::AddedByThem,
                (false, false, false) => unreachable!("entry has at least one stage"),
            };
            ConflictEntry { path, kind }
        })
        .collect())
}

/// Just the conflicted paths, sorted.
pub(crate) fn conflicted_paths(repo: &Repo) -> Result<Vec<String>> {
    Ok(conflicts(repo)?.into_iter().map(|c| c.path).collect())
}

/// (path, stage 1..=3, blob oid) for each unmerged index entry.
fn unmerged(repo: &Repo, path: Option<&str>) -> Result<Vec<(String, usize, String)>> {
    let mut g = repo
        .read()
        .args(["--literal-pathspecs", "ls-files", "-u", "-z", "--full-name"]);
    if let Some(p) = path {
        g = g.arg("--").arg(p);
    }
    let raw = g.run_bytes()?;
    let mut out = Vec::new();
    for rec in raw.split(|b| *b == 0).filter(|r| !r.is_empty()) {
        let rec = String::from_utf8_lossy(rec);
        let (meta, p) = rec
            .split_once('\t')
            .ok_or_else(|| Error::Parse(format!("ls-files -u: {rec}")))?;
        let mut parts = meta.split_whitespace();
        let (_mode, oid, stage) = (parts.next(), parts.next(), parts.next());
        let stage: usize = stage
            .and_then(|s| s.parse().ok())
            .filter(|s| (1..=3).contains(s))
            .ok_or_else(|| Error::Parse(format!("ls-files -u stage: {rec}")))?;
        let oid = oid.ok_or_else(|| Error::Parse(format!("ls-files -u oid: {rec}")))?;
        if path.is_none_or(|want| want == p) {
            out.push((p.to_string(), stage, oid.to_string()));
        }
    }
    Ok(out)
}

/// Reads base / ours / theirs (stages 1/2/3) and the worktree file.
pub fn versions(repo: &Repo, path: &str) -> Result<ConflictVersions> {
    let mut v = ConflictVersions::default();
    for (_, stage, oid) in unmerged(repo, Some(path))? {
        let blob = repo.read().args(["cat-file", "blob", &oid]).run_bytes()?;
        match stage {
            1 => v.base = Some(blob),
            2 => v.ours = Some(blob),
            _ => v.theirs = Some(blob),
        }
    }
    v.merged_worktree = std::fs::read(repo.workdir.join(path)).ok();
    Ok(v)
}

/// Classifies a line as a conflict marker of the default size (7).
/// Returns the marker char and its label.
fn marker(line: &str) -> Option<(char, String)> {
    let body = line.strip_suffix('\n').unwrap_or(line);
    let body = body.strip_suffix('\r').unwrap_or(body);
    for c in ['<', '|', '=', '>'] {
        let m: String = std::iter::repeat_n(c, 7).collect();
        if let Some(rest) = body.strip_prefix(m.as_str()) {
            if rest.is_empty() {
                return Some((c, String::new()));
            }
            if c != '=' && rest.starts_with(' ') {
                return Some((c, rest[1..].to_string()));
            }
        }
    }
    None
}

/// Parses a file with conflict markers (`merge`, `diff3` and `zdiff3`
/// styles, LF or CRLF). Unterminated conflicts are kept as common text.
pub fn parse_markers(text: &str) -> ConflictFile {
    enum St {
        Common,
        Ours,
        Base,
        Theirs,
    }
    let mut regions = Vec::new();
    let mut common = String::new();
    // Raw text of the conflict being read, used if it is never closed.
    let mut raw = String::new();
    let (mut ours, mut base, mut theirs) = (String::new(), None::<String>, String::new());
    let mut ours_label = String::new();
    let mut st = St::Common;

    for line in text.split_inclusive('\n') {
        let m = marker(line);
        match st {
            St::Common => {
                if let Some(('<', label)) = m {
                    st = St::Ours;
                    raw = line.to_string();
                    ours_label = label;
                    ours.clear();
                    base = None;
                    theirs.clear();
                } else {
                    common.push_str(line);
                }
            }
            St::Ours | St::Base | St::Theirs => {
                raw.push_str(line);
                match (&st, m) {
                    (St::Ours, Some(('|', _))) => {
                        st = St::Base;
                        base = Some(String::new());
                    }
                    (St::Ours | St::Base, Some(('=', _))) => st = St::Theirs,
                    (St::Theirs, Some(('>', label))) => {
                        if !common.is_empty() {
                            regions.push(Region::Common(std::mem::take(&mut common)));
                        }
                        regions.push(Region::Conflict {
                            ours: std::mem::take(&mut ours),
                            base: base.take(),
                            theirs: std::mem::take(&mut theirs),
                            ours_label: std::mem::take(&mut ours_label),
                            theirs_label: label,
                        });
                        raw.clear();
                        st = St::Common;
                    }
                    (St::Ours, _) => ours.push_str(line),
                    (St::Base, _) => base.get_or_insert_with(String::new).push_str(line),
                    (St::Theirs, _) => theirs.push_str(line),
                    (St::Common, _) => unreachable!(),
                }
            }
        }
    }
    if !matches!(st, St::Common) {
        common.push_str(&raw);
    }
    if !common.is_empty() {
        regions.push(Region::Common(common));
    }
    ConflictFile { regions }
}

/// Builds merged output. `choices[i]` resolves the i-th conflict region;
/// conflicts without a choice are written back with their markers.
pub fn render(regions: &[Region], choices: &[Choice]) -> String {
    let crlf = regions.iter().any(|r| match r {
        Region::Common(s) => s.contains("\r\n"),
        Region::Conflict { ours, theirs, .. } => ours.contains("\r\n") || theirs.contains("\r\n"),
    });
    let eol = if crlf { "\r\n" } else { "\n" };
    let mut out = String::new();
    let push_block = |out: &mut String, s: &str| {
        if !s.is_empty() && !out.is_empty() && !out.ends_with('\n') {
            out.push_str(eol);
        }
        out.push_str(s);
    };
    let mut i = 0;
    for r in regions {
        match r {
            Region::Common(s) => push_block(&mut out, s),
            Region::Conflict {
                ours,
                base,
                theirs,
                ours_label,
                theirs_label,
            } => {
                match choices.get(i) {
                    Some(Choice::Ours) => push_block(&mut out, ours),
                    Some(Choice::Theirs) => push_block(&mut out, theirs),
                    Some(Choice::Base) => push_block(&mut out, base.as_deref().unwrap_or("")),
                    Some(Choice::Both) => {
                        push_block(&mut out, ours);
                        push_block(&mut out, theirs);
                    }
                    Some(Choice::Custom(s)) => push_block(&mut out, s),
                    None => {
                        let label = |m: &str, l: &str| {
                            if l.is_empty() {
                                m.to_string()
                            } else {
                                format!("{m} {l}")
                            }
                        };
                        push_block(&mut out, &format!("{}{eol}", label("<<<<<<<", ours_label)));
                        push_block(&mut out, ours);
                        if let Some(b) = base {
                            push_block(&mut out, &format!("|||||||{eol}"));
                            push_block(&mut out, b);
                        }
                        push_block(&mut out, &format!("======={eol}"));
                        push_block(&mut out, theirs);
                        push_block(
                            &mut out,
                            &format!("{}{eol}", label(">>>>>>>", theirs_label)),
                        );
                    }
                }
                i += 1;
            }
        }
    }
    out
}

/// Writes `content` as the resolution of `path` and stages it.
pub fn resolve_with(repo: &Repo, path: &str, content: &[u8]) -> Result<()> {
    let full = repo.workdir.join(path);
    if let Some(parent) = full.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&full, content)?;
    add(repo, path)
}

fn add(repo: &Repo, path: &str) -> Result<()> {
    repo.git()
        .args(["--literal-pathspecs", "add", "-f", "--"])
        .arg(path)
        .run()?;
    Ok(())
}

fn remove(repo: &Repo, path: &str) -> Result<()> {
    repo.git()
        .args([
            "--literal-pathspecs",
            "rm",
            "-q",
            "-f",
            "--ignore-unmatch",
            "--",
        ])
        .arg(path)
        .run()?;
    Ok(())
}

fn take_side(repo: &Repo, path: &str, stage: usize, flag: &str) -> Result<()> {
    let entries = unmerged(repo, Some(path))?;
    if entries.is_empty() {
        return Err(Error::Other(format!("{path} is not conflicted")));
    }
    if entries.iter().any(|(_, s, _)| *s == stage) {
        repo.git()
            .args(["--literal-pathspecs", "checkout", flag, "--"])
            .arg(path)
            .run()?;
        add(repo, path)
    } else {
        // The chosen side deleted the file.
        remove(repo, path)
    }
}

/// Resolves `path` with our version (stage 2). If our side deleted the file,
/// the deletion is staged.
pub fn take_ours(repo: &Repo, path: &str) -> Result<()> {
    take_side(repo, path, 2, "--ours")
}

/// Resolves `path` with their version (stage 3). If their side deleted the
/// file, the deletion is staged.
pub fn take_theirs(repo: &Repo, path: &str) -> Result<()> {
    take_side(repo, path, 3, "--theirs")
}

/// Marks `path` resolved as it is in the worktree (`git add`), or stages
/// its deletion when the file no longer exists.
pub fn mark_resolved(repo: &Repo, path: &str) -> Result<()> {
    if repo.workdir.join(path).symlink_metadata().is_ok() {
        add(repo, path)
    } else {
        remove(repo, path)
    }
}

/// True when `text` still holds conflict markers: a complete conflict
/// region, or a stray `<<<<<<< label` / `>>>>>>> label` line left behind
/// after a partial edit. A lone `=======` (e.g. a Markdown heading) does not
/// count. Only the default marker size (7) is recognised.
pub fn text_has_markers(text: &str) -> bool {
    if parse_markers(text).conflict_count() > 0 {
        return true;
    }
    text.split_inclusive('\n')
        .any(|l| matches!(marker(l), Some(('<' | '>', label)) if !label.is_empty()))
}

/// True when the worktree file at `path` still holds conflict markers (see
/// [`text_has_markers`]). A missing file or a directory has none.
pub fn has_markers(repo: &Repo, path: &str) -> Result<bool> {
    let full = repo.workdir.join(path);
    if full.is_dir() {
        return Ok(false);
    }
    match std::fs::read(&full) {
        Ok(b) => Ok(text_has_markers(&String::from_utf8_lossy(&b))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

/// Like [`mark_resolved`] for many paths, but refuses files that still hold
/// conflict markers. The other paths are staged (or their deletion staged)
/// in one `git add` / `git rm` each, paths passed on stdin. Returns the
/// refused paths, in input order; empty when everything was marked.
pub fn mark_resolved_checked(repo: &Repo, paths: &[String]) -> Result<Vec<String>> {
    let mut refused = Vec::new();
    let mut present = Vec::new();
    let mut gone = Vec::new();
    for p in paths {
        if has_markers(repo, p)? {
            refused.push(p.clone());
        } else if repo.workdir.join(p).symlink_metadata().is_ok() {
            present.push(p.as_str());
        } else {
            gone.push(p.as_str());
        }
    }
    if !present.is_empty() {
        repo.git()
            .args(["--literal-pathspecs", "add", "-f"])
            .args(["--pathspec-from-file=-", "--pathspec-file-nul"])
            .stdin(crate::cli::nul_join(&present))
            .run()?;
    }
    if !gone.is_empty() {
        repo.git()
            .args(["--literal-pathspecs", "rm", "-q", "-f", "--ignore-unmatch"])
            .args(["--pathspec-from-file=-", "--pathspec-file-nul"])
            .stdin(crate::cli::nul_join(&gone))
            .run()?;
    }
    Ok(refused)
}

/// Undoes a resolution: puts `path` back in the conflicted state it had
/// when the merge (rebase, cherry-pick...) stopped, using the index's
/// resolve-undo record, and rewrites the worktree file with conflict
/// markers (`git checkout -m`). Worktree edits to the file are lost. When
/// one side deleted the file the stages come back but the worktree file is
/// left as it is (git cannot write markers for it). Fails, changing
/// nothing, when git has no conflict record for the path (never conflicted,
/// or the resolution was already committed).
pub fn reset_to_conflicted(repo: &Repo, path: &str) -> Result<()> {
    if unmerged(repo, Some(path))?.is_empty() {
        // Restores the unmerged stages from the resolve-undo extension;
        // silently does nothing when there is no record.
        repo.git()
            .args(["update-index", "--unresolve", "--"])
            .arg(path)
            .run()?;
    }
    let stages = unmerged(repo, Some(path))?;
    if stages.is_empty() {
        return Err(Error::Other(format!("{path} has no conflict to restore")));
    }
    let has = |n: usize| stages.iter().any(|(_, s, _)| *s == n);
    if has(2) && has(3) {
        repo.git()
            .args(["--literal-pathspecs", "checkout", "-m", "--"])
            .arg(path)
            .run()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::{MergeOptions, OpOutcome, merge};
    use crate::testutil::TestRepo;

    fn conflict_repo(style: &str, path: &str) -> TestRepo {
        let t = TestRepo::new();
        t.git(&["config", "merge.conflictStyle", style]);
        t.commit("base", &[(path, "one\ntwo\nthree\n")]);
        t.git(&["switch", "-q", "-c", "feature"]);
        t.commit("feature", &[(path, "one\nTHEIRS\nthree\n")]);
        t.git(&["switch", "-q", "main"]);
        t.commit("main", &[(path, "one\nOURS\nthree\n")]);
        let out = merge(&t.repo, "feature", &MergeOptions::default()).unwrap();
        assert_eq!(out, OpOutcome::Conflicts(vec![path.to_string()]));
        t
    }

    #[test]
    fn lists_and_reads_versions() {
        let t = conflict_repo("merge", "dir with space/ü 'q'.txt");
        let c = conflicts(&t.repo).unwrap();
        assert_eq!(
            c,
            vec![ConflictEntry {
                path: "dir with space/ü 'q'.txt".into(),
                kind: ConflictKind::BothModified
            }]
        );
        let v = versions(&t.repo, "dir with space/ü 'q'.txt").unwrap();
        assert_eq!(v.base.as_deref(), Some(&b"one\ntwo\nthree\n"[..]));
        assert_eq!(v.ours.as_deref(), Some(&b"one\nOURS\nthree\n"[..]));
        assert_eq!(v.theirs.as_deref(), Some(&b"one\nTHEIRS\nthree\n"[..]));
        let merged = String::from_utf8(v.merged_worktree.unwrap()).unwrap();
        let f = parse_markers(&merged);
        assert_eq!(f.conflict_count(), 1);
        assert_eq!(
            f.regions,
            vec![
                Region::Common("one\n".into()),
                Region::Conflict {
                    ours: "OURS\n".into(),
                    base: None,
                    theirs: "THEIRS\n".into(),
                    ours_label: "HEAD".into(),
                    theirs_label: "feature".into()
                },
                Region::Common("three\n".into()),
            ]
        );
        resolve_with(
            &t.repo,
            "dir with space/ü 'q'.txt",
            f.render(&[Choice::Both]).as_bytes(),
        )
        .unwrap();
        assert!(conflicts(&t.repo).unwrap().is_empty());
        assert_eq!(
            t.git(&["show", ":dir with space/ü 'q'.txt"]),
            "one\nOURS\nTHEIRS\nthree\n"
        );
    }

    #[test]
    fn diff3_and_zdiff3_markers_from_git() {
        for style in ["diff3", "zdiff3"] {
            let t = conflict_repo(style, "f.txt");
            let f = parse_markers(&t.read("f.txt"));
            let Region::Conflict {
                base, ours, theirs, ..
            } = &f.regions[1]
            else {
                panic!("{style}: {:?}", f.regions)
            };
            assert_eq!(base.as_deref(), Some("two\n"), "{style}");
            assert_eq!(ours, "OURS\n");
            assert_eq!(theirs, "THEIRS\n");
            assert_eq!(f.render(&[Choice::Base]), "one\ntwo\nthree\n");
        }
    }

    #[test]
    fn parse_crlf_and_render_choices() {
        let text = "a\r\n<<<<<<< HEAD\r\nours\r\n||||||| base\r\nbase\r\n=======\r\ntheirs\r\n>>>>>>> topic\r\nb\r\n<<<<<<< HEAD\r\nx\r\n=======\r\ny\r\n>>>>>>> topic\r\n";
        let f = parse_markers(text);
        assert_eq!(f.conflict_count(), 2);
        assert_eq!(
            f.regions[1],
            Region::Conflict {
                ours: "ours\r\n".into(),
                base: Some("base\r\n".into()),
                theirs: "theirs\r\n".into(),
                ours_label: "HEAD".into(),
                theirs_label: "topic".into()
            }
        );
        assert_eq!(
            f.render(&[Choice::Ours, Choice::Theirs]),
            "a\r\nours\r\nb\r\ny\r\n"
        );
        assert_eq!(
            f.render(&[Choice::Base, Choice::Custom("z\r\n".into())]),
            "a\r\nbase\r\nb\r\nz\r\n"
        );
        // Unchosen conflicts are written back with markers and re-parse identically.
        let partial = f.render(&[Choice::Both]);
        assert!(partial.starts_with("a\r\nours\r\ntheirs\r\nb\r\n<<<<<<< HEAD\r\n"));
        let again = parse_markers(&partial);
        assert_eq!(again.conflict_count(), 1);
        assert_eq!(again.regions.last(), f.regions.last());
        // Full roundtrip without choices keeps the content.
        assert_eq!(parse_markers(&f.render(&[])).regions, f.regions);
    }

    #[test]
    fn parse_edge_cases() {
        // No conflicts at all.
        assert_eq!(
            parse_markers("x\ny").regions,
            vec![Region::Common("x\ny".into())]
        );
        assert_eq!(parse_markers("").regions, vec![]);
        // Unterminated conflict is kept as text.
        let t = "a\n<<<<<<< HEAD\nb\n=======\n";
        assert_eq!(parse_markers(t).regions, vec![Region::Common(t.into())]);
        // Longer markers (nested recursive merges) and look-alikes are content.
        let t = "<<<<<<< A\n<<<<<<<< inner\n=======x\n=======\n>>>>>>> B";
        let f = parse_markers(t);
        assert_eq!(
            f.regions,
            vec![Region::Conflict {
                ours: "<<<<<<<< inner\n=======x\n".into(),
                base: None,
                theirs: String::new(),
                ours_label: "A".into(),
                theirs_label: "B".into()
            }]
        );
        // Conflict at EOF without trailing newline: Both still separates the sides.
        let t = "<<<<<<< HEAD\na\n=======\nb\n>>>>>>> x";
        assert_eq!(parse_markers(t).render(&[Choice::Both]), "a\nb\n");
        let t = "start\n<<<<<<<\nmine\n=======\nyours\n>>>>>>>\n";
        let f = parse_markers(t);
        assert_eq!(f.render(&[Choice::Theirs]), "start\nyours\n");
        assert_eq!(f.render(&[]), t);
    }

    #[test]
    fn take_sides_and_mark_resolved() {
        let t = conflict_repo("merge", "f.txt");
        take_ours(&t.repo, "f.txt").unwrap();
        assert_eq!(t.read("f.txt"), "one\nOURS\nthree\n");
        assert!(conflicts(&t.repo).unwrap().is_empty());
        assert!(take_ours(&t.repo, "f.txt").is_err());

        let t = conflict_repo("merge", "f.txt");
        take_theirs(&t.repo, "f.txt").unwrap();
        assert_eq!(t.git(&["show", ":f.txt"]), "one\nTHEIRS\nthree\n");

        let t = conflict_repo("merge", "f.txt");
        t.write("f.txt", "hand edited\n");
        mark_resolved(&t.repo, "f.txt").unwrap();
        assert_eq!(t.git(&["show", ":f.txt"]), "hand edited\n");
        assert_eq!(
            crate::ops::continue_op(&t.repo).unwrap(),
            OpOutcome::Completed
        );
    }

    #[test]
    fn delete_modify_conflicts() {
        let t = TestRepo::new();
        t.commit("base", &[("keep.txt", "k\n"), ("d.txt", "orig\n")]);
        t.git(&["switch", "-q", "-c", "feature"]);
        t.commit("modify", &[("d.txt", "changed\n")]);
        t.git(&["switch", "-q", "main"]);
        t.git(&["rm", "-q", "d.txt"]);
        t.git(&["commit", "-q", "-m", "delete"]);
        assert!(matches!(
            merge(&t.repo, "feature", &MergeOptions::default()).unwrap(),
            OpOutcome::Conflicts(_)
        ));
        assert_eq!(
            conflicts(&t.repo).unwrap()[0].kind,
            ConflictKind::DeletedByUs
        );
        let v = versions(&t.repo, "d.txt").unwrap();
        assert!(v.ours.is_none());
        assert_eq!(v.theirs.as_deref(), Some(&b"changed\n"[..]));

        // Taking ours (the deletion) stages the removal.
        take_ours(&t.repo, "d.txt").unwrap();
        assert!(conflicts(&t.repo).unwrap().is_empty());
        assert!(!t.path().join("d.txt").exists());
        assert_eq!(
            crate::ops::continue_op(&t.repo).unwrap(),
            OpOutcome::Completed
        );
        assert!(
            t.git(&["ls-tree", "--name-only", "HEAD"])
                .lines()
                .all(|l| l != "d.txt")
        );

        // Same conflict, taking theirs keeps the modified file.
        t.git(&["reset", "-q", "--hard", "HEAD~1"]);
        merge(&t.repo, "feature", &MergeOptions::default()).unwrap();
        take_theirs(&t.repo, "d.txt").unwrap();
        assert_eq!(t.read("d.txt"), "changed\n");
        assert!(conflicts(&t.repo).unwrap().is_empty());

        // Deleted by them: mark_resolved on a removed file stages the deletion.
        t.git(&["merge", "--abort"]);
        t.git(&["switch", "-q", "feature"]);
        assert!(matches!(
            merge(&t.repo, "main", &MergeOptions::default()).unwrap(),
            OpOutcome::Conflicts(_)
        ));
        assert_eq!(
            conflicts(&t.repo).unwrap()[0].kind,
            ConflictKind::DeletedByThem
        );
        take_theirs(&t.repo, "d.txt").unwrap();
        assert!(conflicts(&t.repo).unwrap().is_empty());
        assert!(!t.path().join("d.txt").exists());
    }

    #[test]
    fn both_added_and_binary() {
        let t = TestRepo::new();
        t.commit("base", &[("x", "x\n")]);
        t.git(&["switch", "-q", "-c", "feature"]);
        std::fs::write(t.path().join("bin.dat"), [0u8, 1, 2, 3]).unwrap();
        t.commit("theirs", &[("new.txt", "theirs\n")]);
        t.git(&["switch", "-q", "main"]);
        std::fs::write(t.path().join("bin.dat"), [0u8, 9, 9]).unwrap();
        t.commit("ours", &[("new.txt", "ours\n")]);
        merge(&t.repo, "feature", &MergeOptions::default()).unwrap();
        let c = conflicts(&t.repo).unwrap();
        assert_eq!(c.len(), 2);
        assert!(c.iter().all(|e| e.kind == ConflictKind::BothAdded));
        let v = versions(&t.repo, "bin.dat").unwrap();
        assert_eq!(v.base, None);
        assert_eq!(v.ours.as_deref(), Some(&[0u8, 9, 9][..]));
        assert_eq!(v.theirs.as_deref(), Some(&[0u8, 1, 2, 3][..]));
        take_theirs(&t.repo, "bin.dat").unwrap();
        assert_eq!(
            std::fs::read(t.path().join("bin.dat")).unwrap(),
            vec![0u8, 1, 2, 3]
        );
        resolve_with(&t.repo, "new.txt", b"both\n").unwrap();
        assert!(conflicts(&t.repo).unwrap().is_empty());
    }

    #[test]
    fn marker_detection() {
        assert!(!text_has_markers("plain\ntext\n"));
        assert!(!text_has_markers("Title\n=======\n"));
        assert!(text_has_markers(
            "a\n<<<<<<< HEAD\nx\n=======\ny\n>>>>>>> b\n"
        ));
        assert!(text_has_markers(
            "a\r\n<<<<<<< HEAD\r\nx\r\n=======\r\ny\r\n>>>>>>> b\r\n"
        ));
        // Half-edited leftovers still count.
        assert!(text_has_markers("x\n>>>>>>> feature\n"));
        assert!(text_has_markers("<<<<<<< HEAD\nx\n"));
        // Longer runs and markers inside a line are not markers.
        assert!(!text_has_markers("<<<<<<<< x\n  >>>>>>> y\n"));
    }

    #[test]
    fn mark_resolved_checked_refuses_markers() {
        let t = TestRepo::new();
        for p in ["a.txt", "b c.txt", "gone.txt"] {
            t.commit("base", &[(p, "one\ntwo\nthree\n")]);
        }
        t.git(&["switch", "-q", "-c", "feature"]);
        t.commit(
            "feature",
            &[
                ("a.txt", "one\nT\nthree\n"),
                ("b c.txt", "one\nT\nthree\n"),
                ("gone.txt", "one\nT\nthree\n"),
            ],
        );
        t.git(&["switch", "-q", "main"]);
        t.commit(
            "main",
            &[
                ("a.txt", "one\nO\nthree\n"),
                ("b c.txt", "one\nO\nthree\n"),
                ("gone.txt", "one\nO\nthree\n"),
            ],
        );
        merge(&t.repo, "feature", &MergeOptions::default()).unwrap();
        assert_eq!(conflicts(&t.repo).unwrap().len(), 3);
        assert!(has_markers(&t.repo, "a.txt").unwrap());
        assert!(!has_markers(&t.repo, "missing").unwrap());

        t.write("b c.txt", "one\nresolved\nthree\n");
        std::fs::remove_file(t.path().join("gone.txt")).unwrap();
        let paths: Vec<String> = ["a.txt", "b c.txt", "gone.txt"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let refused = mark_resolved_checked(&t.repo, &paths).unwrap();
        assert_eq!(refused, vec!["a.txt"]);
        let left: Vec<String> = conflicts(&t.repo)
            .unwrap()
            .into_iter()
            .map(|c| c.path)
            .collect();
        assert_eq!(left, vec!["a.txt"]);
        assert_eq!(t.git(&["show", ":b c.txt"]), "one\nresolved\nthree\n");
        assert_eq!(t.git(&["ls-files", "gone.txt"]), "");
        assert!(mark_resolved_checked(&t.repo, &[]).unwrap().is_empty());
    }

    #[test]
    fn reset_to_conflicted_restores_markers() {
        let t = conflict_repo("merge", "f.txt");
        let original = t.read("f.txt");
        take_ours(&t.repo, "f.txt").unwrap();
        assert!(conflicts(&t.repo).unwrap().is_empty());
        reset_to_conflicted(&t.repo, "f.txt").unwrap();
        assert_eq!(
            conflicts(&t.repo).unwrap()[0].kind,
            ConflictKind::BothModified
        );
        let f = parse_markers(&t.read("f.txt"));
        assert_eq!(f.conflict_count(), 1);
        assert!(has_markers(&t.repo, "f.txt").unwrap());
        assert!(original.contains("OURS") && t.read("f.txt").contains("THEIRS"));
        // Still conflicted: rewrites the markers over edits.
        t.write("f.txt", "half done\n");
        reset_to_conflicted(&t.repo, "f.txt").unwrap();
        assert!(has_markers(&t.repo, "f.txt").unwrap());

        // Never conflicted: refused, file untouched.
        t.write("other", "o\n");
        t.git(&["add", "other"]);
        t.write("other", "edited\n");
        assert!(reset_to_conflicted(&t.repo, "other").is_err());
        assert_eq!(t.read("other"), "edited\n");
    }

    #[test]
    fn reset_to_conflicted_delete_modify() {
        let t = TestRepo::new();
        t.commit("base", &[("f", "base\n")]);
        t.git(&["switch", "-q", "-c", "feature"]);
        t.git(&["rm", "-q", "f"]);
        t.git(&["commit", "-q", "-m", "rm"]);
        t.git(&["switch", "-q", "main"]);
        t.commit("main", &[("f", "ours\n")]);
        merge(&t.repo, "feature", &MergeOptions::default()).unwrap();
        assert_eq!(
            conflicts(&t.repo).unwrap()[0].kind,
            ConflictKind::DeletedByThem
        );
        take_theirs(&t.repo, "f").unwrap();
        assert!(conflicts(&t.repo).unwrap().is_empty());
        reset_to_conflicted(&t.repo, "f").unwrap();
        assert_eq!(
            conflicts(&t.repo).unwrap()[0].kind,
            ConflictKind::DeletedByThem
        );
    }
}
