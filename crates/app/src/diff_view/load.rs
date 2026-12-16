//! Background loading for the diff view: runs the git-core diff for a
//! [`DiffSource`], and for binary files reads both blob versions (sizes and
//! image previews). Blocking; call from `cx.background_spawn`.

use git_core::diff::{self, BlobSpec, DiffOptions, FileDiff};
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
    }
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
