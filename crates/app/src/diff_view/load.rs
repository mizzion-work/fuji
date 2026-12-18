//! Background loading for the diff view: runs the git-core diff for a
//! [`DiffSource`], and for binary files reads both blob versions (sizes and
//! image previews). Blocking; call from `cx.background_spawn`.

use git_core::diff::{self, BlobSpec, DiffOptions, FileDiff};
use git_core::no_index::{self, Sides};
use git_core::{Oid, Repo};

use super::DiffSource;

/// Files above this size (either side) are not diffed unless the user asks.
pub const DEFAULT_MAX_BYTES: u64 = 4 * 1024 * 1024;
/// Binary blobs above this size are not read for previews or sizes.
const MAX_PREVIEW_BYTES: u64 = 32 * 1024 * 1024;

/// One version of a binary file.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BlobSide {
    /// Size in bytes, when the version exists and was read.
    pub size: Option<u64>,
    /// The bytes, kept only for images.
    pub image: Option<Vec<u8>>,
}

/// Extra data for a binary file (only for single-file diffs).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BinaryInfo {
    pub old: BlobSide,
    pub new: BlobSide,
}

/// The result of one load.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Loaded {
    pub files: Vec<FileDiff>,
    /// `binary[i]` belongs to `files[i]` (None for text files and multi-file diffs).
    pub binary: Vec<Option<BinaryInfo>>,
}

/// Where the old and new versions of the files of a source live.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Rev {
    Head,
    Index,
    Worktree,
    Commit(Oid),
}

impl Rev {
    fn spec(&self, path: &str) -> BlobSpec {
        match self {
            Rev::Head => BlobSpec::Head(path.to_string()),
            Rev::Index => BlobSpec::Index(path.to_string()),
            Rev::Worktree => BlobSpec::Worktree(path.to_string()),
            Rev::Commit(o) => BlobSpec::Commit(o.clone(), path.to_string()),
        }
    }
}

/// Runs the diff for `source`.
pub fn load_diff(
    repo: &Repo,
    source: &DiffSource,
    opts: &DiffOptions,
) -> git_core::Result<Vec<FileDiff>> {
    match source {
        DiffSource::WorkingCopy { path, staged } => {
            let paths = [path.clone()];
            if *staged {
                diff::diff_staged(repo, &paths, opts)
            } else {
                diff::diff_unstaged(repo, &paths, opts)
            }
        }
        DiffSource::Commit { oid, path } => {
            let paths: Vec<String> = path.iter().cloned().collect();
            diff::diff_commit(repo, oid.as_str(), &paths, opts)
        }
        DiffSource::Stash { index, path } => {
            let mut files = diff::diff_stash(repo, *index, opts)?;
            if let Some(p) = path {
                files.retain(|f| &f.new_path == p || &f.old_path == p);
            }
            Ok(files)
        }
        DiffSource::Range { from, to, path } => {
            let paths: Vec<String> = path.iter().cloned().collect();
            match from {
                Some(f) => diff::diff_range(repo, f.as_str(), to.as_str(), &paths, opts),
                None => diff_from_root(repo, to, &paths, opts),
            }
        }
        DiffSource::Paths(sides) => no_index::diff_paths(sides, opts),
        DiffSource::Live { path, .. } => {
            let paths: Vec<String> = path.iter().cloned().collect();
            diff::diff_worktree_head(repo, &paths, opts)
        }
    }
}

/// The well-known empty tree (SHA-1 repositories).
pub const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";

/// `to` against the empty tree: everything in `to` as added.
///
/// `diff_range` only takes commits, so a root commit uses `diff_commit`
/// (which compares a root with the empty tree itself) and a longer range
/// starting at a root runs `git diff <empty tree> <to>` here (no
/// `max_bytes` handling on that path).
fn diff_from_root(
    repo: &Repo,
    to: &Oid,
    paths: &[String],
    opts: &DiffOptions,
) -> git_core::Result<Vec<FileDiff>> {
    if repo.rev_parse(&format!("{}^1", to.as_str()))?.is_none() {
        return diff::diff_commit(repo, to.as_str(), paths, opts);
    }
    let empty = if to.as_str().len() == 40 {
        EMPTY_TREE.to_string()
    } else {
        repo.read()
            .args(["hash-object", "-t", "tree", "--stdin"])
            .stdin(Vec::new())
            .run()?
            .trim()
            .to_string()
    };
    let mut g = repo.read().env("GIT_LITERAL_PATHSPECS", "1").args([
        "diff",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        "--submodule=short",
        "--src-prefix=a/",
        "--dst-prefix=b/",
        "--full-index",
        "--no-relative",
    ]);
    g = g.arg(format!("-U{}", opts.context.min(999_999_999)));
    if opts.ignore_whitespace {
        g = g.arg("--ignore-all-space");
    }
    g = g.arg(if opts.detect_renames {
        "-M"
    } else {
        "--no-renames"
    });
    let raw = g
        .arg(&empty)
        .arg(to.as_str())
        .arg("--")
        .args(paths)
        .run_bytes()?;
    diff::parse_unified(&raw)
}

/// Old side and candidate new sides of `source`.
fn revs(repo: &Repo, source: &DiffSource) -> git_core::Result<(Option<Rev>, Vec<Rev>)> {
    Ok(match source {
        DiffSource::WorkingCopy { staged: false, .. } => (Some(Rev::Index), vec![Rev::Worktree]),
        DiffSource::WorkingCopy { staged: true, .. } => (Some(Rev::Head), vec![Rev::Index]),
        DiffSource::Commit { oid, .. } => {
            let parent = repo.rev_parse(&format!("{}^1", oid.as_str()))?;
            (parent.map(Rev::Commit), vec![Rev::Commit(oid.clone())])
        }
        DiffSource::Range { from, to, .. } => {
            (from.clone().map(Rev::Commit), vec![Rev::Commit(to.clone())])
        }
        DiffSource::Stash { index, .. } => {
            let Some(stash) = repo.rev_parse(&format!("refs/stash@{{{index}}}"))? else {
                return Ok((None, Vec::new()));
            };
            let base = repo.rev_parse(&format!("{}^1", stash.0))?;
            let mut new = vec![Rev::Commit(stash.clone())];
            if let Some(u) = repo.rev_parse(&format!("{}^3", stash.0))? {
                new.push(Rev::Commit(u));
            }
            (base.map(Rev::Commit), new)
        }
        DiffSource::Paths(_) => (None, Vec::new()),
        DiffSource::Live { .. } => (Some(Rev::Head), vec![Rev::Worktree]),
    })
}

fn read_side(repo: &Repo, spec: BlobSpec, keep: bool) -> BlobSide {
    match diff::read_blob(repo, &spec) {
        Ok(Some(bytes)) => {
            let size = bytes.len() as u64;
            BlobSide {
                size: Some(size),
                image: (keep && size <= MAX_PREVIEW_BYTES).then_some(bytes),
            }
        }
        _ => BlobSide::default(),
    }
}

/// True when the file is shown as an image preview.
pub fn wants_preview(f: &FileDiff) -> bool {
    f.is_image && f.binary && !f.too_large && !f.is_submodule
}

/// Lower-case extension of an image the renderer can decode.
pub fn image_format_ext(path: &str) -> Option<&'static str> {
    let ext = std::path::Path::new(path)
        .extension()?
        .to_str()?
        .to_ascii_lowercase();
    Some(match ext.as_str() {
        "png" => "png",
        "jpg" | "jpeg" => "jpeg",
        "gif" => "gif",
        "webp" => "webp",
        "svg" => "svg",
        "bmp" => "bmp",
        "tif" | "tiff" => "tiff",
        "ico" => "ico",
        _ => return None,
    })
}

/// Outcome of [`apply_syntax`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyntaxOutcome {
    /// difftastic ran (or had nothing to do).
    Applied,
    /// `difft` is not installed: the line diff stays.
    Missing,
}

/// Files with more changed files than this keep the line diff in Syntax
/// mode (each file is one `difft` run).
const MAX_SYNTAX_FILES: usize = 200;

/// True when difftastic can diff the file: text, both versions exist.
fn syntax_candidate(f: &FileDiff) -> bool {
    !f.binary
        && !f.too_large
        && !f.is_submodule
        && !f.hunks.is_empty()
        && matches!(
            f.change,
            diff::ChangeKind::Modified
                | diff::ChangeKind::Renamed { .. }
                | diff::ChangeKind::Copied { .. }
        )
}

/// Replaces the line hunks of each text file with difftastic's
/// syntax-aware hunks. A file difft fails on keeps its line diff.
pub fn apply_syntax(
    repo: &Repo,
    source: &DiffSource,
    files: &mut [FileDiff],
    context: u32,
) -> git_core::Result<SyntaxOutcome> {
    if git_core::difftastic::find_difft().is_none() {
        return Ok(SyntaxOutcome::Missing);
    }
    if !files.iter().any(syntax_candidate) {
        return Ok(SyntaxOutcome::Applied);
    }
    let (old_rev, new_revs) = revs(repo, source)?;
    let Some(old_rev) = old_rev else {
        return Ok(SyntaxOutcome::Applied);
    };
    let read = |rev: &Rev, path: &str| diff::read_blob(repo, &rev.spec(path)).ok().flatten();
    Ok(syntax_with(files, context, |f| {
        let old = read(&old_rev, &f.old_path)?;
        let new = new_revs.iter().find_map(|r| read(r, &f.new_path))?;
        Some((old, new))
    }))
}

/// [`apply_syntax`] for a diff of two paths outside a repository.
pub fn apply_syntax_paths(sides: &Sides, files: &mut [FileDiff], context: u32) -> SyntaxOutcome {
    syntax_with(files, context, |f| {
        let (old, new) = no_index::side_files(sides, f);
        Some((std::fs::read(old?).ok()?, std::fs::read(new?).ok()?))
    })
}

/// Runs difftastic on every candidate in `files`, with both versions of
/// a file from `read` (None = keep the line diff).
fn syntax_with(
    files: &mut [FileDiff],
    context: u32,
    read: impl Fn(&FileDiff) -> Option<(Vec<u8>, Vec<u8>)> + Sync,
) -> SyntaxOutcome {
    use git_core::difftastic;
    let Some(difft) = difftastic::find_difft() else {
        return SyntaxOutcome::Missing;
    };
    let targets: Vec<usize> = (0..files.len())
        .filter(|&i| syntax_candidate(&files[i]))
        .collect();
    if targets.is_empty() || targets.len() > MAX_SYNTAX_FILES {
        return SyntaxOutcome::Applied;
    }
    let threads = std::thread::available_parallelism()
        .map_or(4, |n| n.get())
        .clamp(1, 8);
    let chunks: Vec<Vec<usize>> = targets
        .chunks(targets.len().div_ceil(threads))
        .map(|c| c.to_vec())
        .collect();
    let results: Vec<(usize, FileDiff)> = std::thread::scope(|s| {
        let handles: Vec<_> = chunks
            .into_iter()
            .map(|chunk| {
                let (difft, read) = (&difft, &read);
                let files = &*files;
                s.spawn(move || {
                    let mut out = Vec::new();
                    for i in chunk {
                        let mut f = files[i].clone();
                        let Some((old, new)) = read(&f) else {
                            continue;
                        };
                        if old.len() > difftastic::MAX_BYTES
                            || new.len() > difftastic::MAX_BYTES
                            || old.contains(&0)
                            || new.contains(&0)
                        {
                            continue;
                        }
                        if difftastic::apply(difft, &mut f, &old, &new, context).is_ok() {
                            out.push((i, f));
                        }
                    }
                    out
                })
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|h| h.join().unwrap_or_default())
            .collect()
    });
    for (i, f) in results {
        files[i] = f;
    }
    SyntaxOutcome::Applied
}

/// Loads the diff and, for a single binary file, both versions of it.
pub fn load(repo: &Repo, source: &DiffSource, opts: &DiffOptions) -> git_core::Result<Loaded> {
    let files = load_diff(repo, source, opts)?;
    let mut binary = vec![None; files.len()];
    if files.len() == 1 {
        let f = &files[0];
        if (f.binary || wants_preview(f)) && !f.too_large && !f.is_submodule {
            let (old_rev, new_revs) = revs(repo, source)?;
            let keep = wants_preview(f) && image_format_ext(f.path()).is_some();
            let old = match (&f.change, old_rev) {
                (diff::ChangeKind::Added, _) | (_, None) => BlobSide::default(),
                (_, Some(r)) => read_side(repo, r.spec(&f.old_path), keep),
            };
            let new = if f.change == diff::ChangeKind::Deleted {
                BlobSide::default()
            } else {
                new_revs
                    .iter()
                    .map(|r| read_side(repo, r.spec(&f.new_path), keep))
                    .find(|s| s.size.is_some())
                    .unwrap_or_default()
            };
            binary[0] = Some(BinaryInfo { old, new });
        }
    }
    Ok(Loaded { files, binary })
}

/// [`load`] for two files or directories outside a repository
/// (`fuji difftool`).
pub fn load_paths(sides: &Sides, opts: &DiffOptions) -> git_core::Result<Loaded> {
    let files = no_index::diff_paths(sides, opts)?;
    let single = files.len() == 1;
    let binary = files
        .iter()
        .map(|f| {
            if !single || !(f.binary || wants_preview(f)) || f.too_large || f.is_submodule {
                return None;
            }
            let keep = wants_preview(f) && image_format_ext(f.path()).is_some();
            let (old, new) = no_index::side_files(sides, f);
            let read = |p: Option<std::path::PathBuf>| {
                let Some(p) = p else {
                    return BlobSide::default();
                };
                let Ok(meta) = std::fs::metadata(&p) else {
                    return BlobSide::default();
                };
                let size = meta.len();
                BlobSide {
                    size: Some(size),
                    image: (keep && size <= MAX_PREVIEW_BYTES)
                        .then(|| std::fs::read(&p).ok())
                        .flatten(),
                }
            };
            Some(BinaryInfo {
                old: read(old),
                new: read(new),
            })
        })
        .collect();
    Ok(Loaded { files, binary })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TestRepo;

    fn opts() -> DiffOptions {
        DiffOptions {
            max_bytes: Some(DEFAULT_MAX_BYTES),
            ..DiffOptions::default()
        }
    }

    #[test]
    fn loads_ranges_including_from_the_root() {
        let t = TestRepo::new();
        let c1 = Oid(t.commit("one", &[("a.txt", "1\n")]));
        let c2 = Oid(t.commit("two", &[("a.txt", "1\n2\n"), ("b.txt", "b\n")]));
        let c3 = Oid(t.commit("three", &[("a.txt", "1\n2\n3\n")]));
        let path_of = |f: &FileDiff| f.path().to_string();

        // c1..c3: changes of c2 and c3 combined.
        let r = DiffSource::Range {
            from: Some(c1.clone()),
            to: c3.clone(),
            path: None,
        };
        let files = load(&t.repo, &r, &opts()).unwrap().files;
        let mut paths: Vec<String> = files.iter().map(path_of).collect();
        paths.sort();
        assert_eq!(paths, vec!["a.txt", "b.txt"]);
        let a = files.iter().find(|f| f.path() == "a.txt").unwrap();
        assert_eq!(a.change, diff::ChangeKind::Modified);

        // One file of the range.
        let one = DiffSource::Range {
            from: Some(c1.clone()),
            to: c3.clone(),
            path: Some("b.txt".into()),
        };
        let files = load(&t.repo, &one, &opts()).unwrap().files;
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].change, diff::ChangeKind::Added);

        // From the root (empty tree) to c2: everything added.
        let root = DiffSource::Range {
            from: None,
            to: c2.clone(),
            path: None,
        };
        let files = load(&t.repo, &root, &opts()).unwrap().files;
        assert_eq!(files.len(), 2);
        assert!(files.iter().all(|f| f.change == diff::ChangeKind::Added));
        let a = files.iter().find(|f| f.path() == "a.txt").unwrap();
        let added: usize = a.hunks.iter().map(|h| h.lines.len()).sum();
        assert_eq!(added, 2);

        // A root-only range is the root commit's own diff.
        let only_root = DiffSource::Range {
            from: None,
            to: c1.clone(),
            path: None,
        };
        let files = load(&t.repo, &only_root, &opts()).unwrap().files;
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].change, diff::ChangeKind::Added);
    }

    #[test]
    fn loads_every_source() {
        let t = TestRepo::new();
        let c1 = t.commit("one", &[("a.txt", "1\n2\n3\n")]);
        t.write("a.txt", "1\nTWO\n3\n");
        let wc = DiffSource::WorkingCopy {
            path: "a.txt".into(),
            staged: false,
        };
        let l = load(&t.repo, &wc, &opts()).unwrap();
        assert_eq!(l.files.len(), 1);
        assert_eq!(l.files[0].stats(), (1, 1));
        assert_eq!(l.binary, vec![None]);

        t.git(&["add", "a.txt"]);
        let staged = DiffSource::WorkingCopy {
            path: "a.txt".into(),
            staged: true,
        };
        assert_eq!(load(&t.repo, &staged, &opts()).unwrap().files.len(), 1);
        assert!(load(&t.repo, &wc, &opts()).unwrap().files.is_empty());

        let c2 = t.commit("two", &[("b.txt", "b\n")]);
        let all = DiffSource::Commit {
            oid: git_core::Oid(c2.clone()),
            path: None,
        };
        let files = load(&t.repo, &all, &opts()).unwrap().files;
        assert_eq!(files.len(), 2, "{files:#?}");
        let one = DiffSource::Commit {
            oid: git_core::Oid(c1),
            path: Some("a.txt".into()),
        };
        assert_eq!(
            load(&t.repo, &one, &opts()).unwrap().files[0].stats(),
            (3, 0)
        );

        t.write("a.txt", "x\n");
        t.write("b.txt", "y\n");
        t.git(&["stash", "push", "-q"]);
        let st = DiffSource::Stash {
            index: 0,
            path: Some("b.txt".into()),
        };
        let files = load(&t.repo, &st, &opts()).unwrap().files;
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].new_path, "b.txt");
    }

    #[test]
    fn row_selection_stages_exact_lines() {
        use super::super::rows::{Layout, RowSelection, Side, build_rows, line_selection};
        let t = TestRepo::new();
        t.commit("one", &[("f.txt", "a\nb\nc\n")]);
        t.write("f.txt", "a\nB\nc\nd\n");
        let wc = DiffSource::WorkingCopy {
            path: "f.txt".into(),
            staged: false,
        };
        for layout in [Layout::Unified, Layout::Split] {
            t.git(&["reset", "-q"]);
            let files = load(&t.repo, &wc, &opts()).unwrap().files;
            let rows = build_rows(&files, layout);
            // Select only the row holding the added `d` line.
            let row = rows
                .iter()
                .position(|r| match *r {
                    super::super::rows::Row::Line { hunk, line, .. } => {
                        files[0].hunks[hunk].lines[line].text == "d"
                    }
                    super::super::rows::Row::Split {
                        hunk,
                        right: Some(l),
                        ..
                    } => files[0].hunks[hunk].lines[l].text == "d",
                    _ => false,
                })
                .unwrap();
            let side = if layout == Layout::Split {
                Side::New
            } else {
                Side::Both
            };
            let sel = line_selection(&files, &rows, &RowSelection::single(row, side), 0);
            assert_eq!(sel.lines.len(), 1);
            git_core::stage::stage_lines(&t.repo, &files[0], &sel).unwrap();
            assert_eq!(t.git(&["show", ":f.txt"]), "a\nb\nc\nd\n", "{layout:?}");
        }
    }

    #[test]
    fn binary_sizes_and_image_bytes() {
        let t = TestRepo::new();
        t.commit("one", &[("x.png", "\u{0}png-old")]);
        t.write("x.png", "\u{0}png-new-longer");
        let wc = DiffSource::WorkingCopy {
            path: "x.png".into(),
            staged: false,
        };
        let l = load(&t.repo, &wc, &opts()).unwrap();
        assert!(l.files[0].binary);
        let b = l.binary[0].clone().unwrap();
        assert_eq!(b.old.size, Some(8));
        assert_eq!(b.new.size, Some(15));
        assert_eq!(b.new.image.as_deref(), Some(&b"\0png-new-longer"[..]));
        assert!(wants_preview(&l.files[0]));
    }

    #[test]
    fn syntax_mode_uses_difftastic_when_installed() {
        if git_core::difftastic::find_difft().is_none() {
            eprintln!("difft not installed; skipped");
            return;
        }
        let t = TestRepo::new();
        t.commit(
            "one",
            &[("a.rs", "fn f() {\n    let x = 1;\n}\n"), ("new.rs", "x")],
        );
        t.write("a.rs", "fn f() {\n    let x = 2;\n}\n");
        let wc = DiffSource::WorkingCopy {
            path: "a.rs".into(),
            staged: false,
        };
        let mut files = load(&t.repo, &wc, &opts()).unwrap().files;
        assert!(files[0].hunks.iter().all(|h| h.align.is_none()));
        let out = apply_syntax(&t.repo, &wc, &mut files, 3).unwrap();
        assert_eq!(out, SyntaxOutcome::Applied);
        let h = &files[0].hunks[0];
        assert!(h.align.is_some());
        let removed = h
            .lines
            .iter()
            .find(|l| l.kind == diff::LineKind::Removed)
            .unwrap();
        // Only the literal changed, not the whole line.
        assert_eq!(removed.intra, vec![12..13]);
    }

    #[test]
    fn too_large_and_show_anyway() {
        let t = TestRepo::new();
        t.commit("one", &[("big.txt", "a\n")]);
        t.write("big.txt", &"line\n".repeat(100));
        let wc = DiffSource::WorkingCopy {
            path: "big.txt".into(),
            staged: false,
        };
        let small = DiffOptions {
            max_bytes: Some(50),
            ..DiffOptions::default()
        };
        let l = load(&t.repo, &wc, &small).unwrap();
        assert!(l.files[0].too_large && l.files[0].hunks.is_empty());
        let l = load(&t.repo, &wc, &DiffOptions::default()).unwrap();
        assert!(!l.files[0].too_large && !l.files[0].hunks.is_empty());
    }
}
