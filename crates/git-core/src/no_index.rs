//! Diffs of two files or two directories outside any repository
//! (`git diff --no-index`), for `fuji difftool`.
//!
//! `git difftool --dir-diff` hands over directories whose files are
//! symlinks into the working tree; `git diff --no-index` would compare the
//! link targets, so such trees are copied with links resolved first.

use std::path::{Path, PathBuf};

use crate::cli::Git;
use crate::diff::{ChangeKind, DiffOptions, FileDiff, is_image_path, parse_unified};
use crate::error::{Error, Result};

/// The two sides being compared.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sides {
    pub left: PathBuf,
    pub right: PathBuf,
    /// Shown instead of the file names for a two-file diff (git's `$MERGED`).
    pub label: Option<String>,
}

impl Sides {
    /// Both sides are directories (`git difftool -d`).
    pub fn is_dir_diff(&self) -> bool {
        self.left.is_dir() && self.right.is_dir()
    }

    /// The name shown for a two-file diff.
    pub fn display_name(&self) -> String {
        if let Some(l) = self.label.as_deref().filter(|l| !l.trim().is_empty()) {
            return l.to_string();
        }
        let name = |p: &Path| {
            p.file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| p.display().to_string())
        };
        let (l, r) = (name(&self.left), name(&self.right));
        if is_null(&self.right) || l == r {
            l
        } else if is_null(&self.left) {
            r
        } else {
            format!("{l} → {r}")
        }
    }
}

/// The files holding the old and new versions of `f` (an entry returned
/// by [`diff_paths`] for `sides`); None where that version doesn't exist.
pub fn side_files(sides: &Sides, f: &FileDiff) -> (Option<PathBuf>, Option<PathBuf>) {
    let real = |p: PathBuf| (!is_null(&p) && p.is_file()).then_some(p);
    if sides.is_dir_diff() {
        let old = (f.change != ChangeKind::Added)
            .then(|| real(sides.left.join(&f.old_path)))
            .flatten();
        let new = (f.change != ChangeKind::Deleted)
            .then(|| real(sides.right.join(&f.new_path)))
            .flatten();
        (old, new)
    } else {
        (real(sides.left.clone()), real(sides.right.clone()))
    }
}

/// `/dev/null` (git difftool passes it for an added or deleted file).
pub fn is_null(p: &Path) -> bool {
    p == Path::new("/dev/null") || p.as_os_str() == "nul"
}

fn exists(p: &Path) -> bool {
    is_null(p) || p.exists()
}

/// Diffs `sides`. Paths of a directory diff are relative to each
/// directory; a two-file diff uses [`Sides::display_name`].
pub fn diff_paths(sides: &Sides, opts: &DiffOptions) -> Result<Vec<FileDiff>> {
    for p in [&sides.left, &sides.right] {
        if !exists(p) {
            return Err(Error::Other(format!(
                "{}: no such file or directory",
                p.display()
            )));
        }
    }
    if sides.left.is_dir() != sides.right.is_dir()
        && !is_null(&sides.left)
        && !is_null(&sides.right)
    {
        return Err(Error::Other(format!(
            "can't compare a file with a directory: {} and {}",
            sides.left.display(),
            sides.right.display()
        )));
    }
    if sides.is_dir_diff() {
        diff_dirs(sides, opts)
    } else {
        diff_files(sides, opts)
    }
}

fn args(opts: &DiffOptions) -> Vec<String> {
    let mut v: Vec<String> = [
        "diff",
        "--no-index",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        "--src-prefix=a/",
        "--dst-prefix=b/",
        "--full-index",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    v.push(format!("-U{}", opts.context.min(999_999_999)));
    if opts.ignore_whitespace {
        v.push("--ignore-all-space".into());
    }
    v.push(if opts.detect_renames {
        "-M".into()
    } else {
        "--no-renames".into()
    });
    v
}

/// Runs `git diff --no-index` in `cwd` on two relative paths. Exit code 1
/// only means "different".
fn run(cwd: &Path, left: &Path, right: &Path, opts: &DiffOptions) -> Result<Vec<FileDiff>> {
    let out = Git::read(cwd)
        .args(args(opts))
        .arg("--")
        .arg(left)
        .arg(right)
        .output()?;
    match out.code {
        Some(0) | Some(1) => parse_unified(&out.stdout),
        _ => Err(Error::Git {
            args: "diff --no-index".into(),
            code: out.code,
            stderr: out.stderr.trim().to_string(),
            stdout: String::new(),
        }),
    }
}

fn size(p: &Path) -> u64 {
    if is_null(p) {
        0
    } else {
        std::fs::metadata(p).map(|m| m.len()).unwrap_or(0)
    }
}

fn diff_files(sides: &Sides, opts: &DiffOptions) -> Result<Vec<FileDiff>> {
    let resolve = |p: &Path| -> PathBuf {
        if is_null(p) {
            p.to_path_buf()
        } else {
            crate::cli::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
        }
    };
    let (left, right) = (resolve(&sides.left), resolve(&sides.right));
    let name = sides.display_name();
    if let Some(max) = opts.max_bytes
        && size(&left).max(size(&right)) > max
    {
        let mut f = FileDiff::new_named(&name, &name);
        f.too_large = true;
        f.is_image = is_image_path(&name);
        return Ok(vec![f]);
    }
    let mut files = run(&std::env::temp_dir(), &left, &right, opts)?;
    if files.is_empty() {
        // Identical: one unchanged entry so the view can say so.
        let mut f = FileDiff::new_named(&name, &name);
        f.is_image = is_image_path(&name);
        return Ok(vec![f]);
    }
    for f in &mut files {
        f.old_path = name.clone();
        f.new_path = name.clone();
        f.is_image = is_image_path(&name);
        if !matches!(f.change, ChangeKind::Added | ChangeKind::Deleted) {
            f.change = ChangeKind::Modified;
        }
    }
    Ok(files)
}

fn has_symlinks(dir: &Path) -> bool {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return false;
    };
    rd.flatten().any(|e| match e.file_type() {
        Ok(t) if t.is_symlink() => true,
        Ok(t) if t.is_dir() => has_symlinks(&e.path()),
        _ => false,
    })
}

/// Copies `from` into `to`, following symlinks (broken links are skipped).
fn copy_resolved(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        let src = e.path();
        let dst = to.join(e.file_name());
        let Ok(meta) = std::fs::metadata(&src) else {
            continue;
        };
        if meta.is_dir() {
            copy_resolved(&src, &dst)?;
        } else {
            std::fs::copy(&src, &dst)?;
        }
    }
    Ok(())
}

/// A temp dir removed on drop.
struct TempDir(PathBuf);

impl TempDir {
    fn new() -> std::io::Result<Self> {
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let p = std::env::temp_dir().join(format!(
            "fuji-dirdiff-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&p)?;
        Ok(Self(p))
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn diff_dirs(sides: &Sides, opts: &DiffOptions) -> Result<Vec<FileDiff>> {
    // Copies named "left" / "right" side by side, or the originals.
    let io = |e: std::io::Error| Error::Other(e.to_string());
    let tmp = TempDir::new().map_err(io)?;
    let place = |p: &Path, name: &str| -> Result<PathBuf> {
        if has_symlinks(p) {
            let dst = tmp.0.join(name);
            copy_resolved(p, &dst).map_err(io)?;
            Ok(dst)
        } else {
            crate::cli::canonicalize(p).map_err(io)
        }
    };
    let left = place(&sides.left, "left")?;
    let right = place(&sides.right, "right")?;
    let mut files = run(&std::env::temp_dir(), &left, &right, opts)?;
    // git prints the paths it was given without the leading '/'.
    let prefix = |p: &Path| {
        let s = p.to_string_lossy();
        format!("{}/", s.trim_start_matches('/'))
    };
    let (lp, rp) = (prefix(&left), prefix(&right));
    let strip = |s: &str| -> String {
        s.strip_prefix(lp.as_str())
            .or_else(|| s.strip_prefix(rp.as_str()))
            .unwrap_or(s)
            .to_string()
    };
    for f in &mut files {
        f.old_path = strip(&f.old_path);
        f.new_path = strip(&f.new_path);
        if f.old_path == f.new_path
            && matches!(
                f.change,
                ChangeKind::Renamed { .. } | ChangeKind::Copied { .. }
            )
        {
            f.change = ChangeKind::Modified;
        }
    }
    files.sort_by(|a, b| a.path().cmp(b.path()));
    Ok(files)
}

/// Prints the diff of `sides` to stdout with plain `git diff --no-index`
/// (colors and pager as git decides), following symlinks in a directory
/// diff the way [`diff_paths`] does. Returns git's exit status: 1 means
/// the sides differ.
pub fn print_diff(sides: &Sides) -> std::io::Result<std::process::ExitStatus> {
    let mut cmd = crate::tools::command("git");
    // `git difftool` puts GIT_EXTERNAL_DIFF in our environment: without
    // --no-ext-diff this `git diff` would run the difftool again.
    cmd.args(["diff", "--no-index", "--no-ext-diff"])
        .env_remove("GIT_EXTERNAL_DIFF");
    let _tmp;
    if sides.is_dir_diff() && (has_symlinks(&sides.left) || has_symlinks(&sides.right)) {
        let tmp = TempDir::new()?;
        copy_resolved(&sides.left, &tmp.0.join("left"))?;
        copy_resolved(&sides.right, &tmp.0.join("right"))?;
        cmd.current_dir(&tmp.0).args(["--", "left", "right"]);
        _tmp = tmp;
    } else {
        cmd.arg("--").arg(&sides.left).arg(&sides.right);
    }
    cmd.status()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opts() -> DiffOptions {
        DiffOptions::default()
    }

    #[test]
    fn diffs_two_files_with_a_label() {
        let d = tempfile::tempdir().unwrap();
        let (a, b) = (d.path().join("x_LOCAL"), d.path().join("x_REMOTE"));
        std::fs::write(&a, "one\ntwo\n").unwrap();
        std::fs::write(&b, "one\nTWO\n").unwrap();
        let sides = Sides {
            left: a.clone(),
            right: b.clone(),
            label: Some("src/main.rs".into()),
        };
        let files = diff_paths(&sides, &opts()).unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].path(), "src/main.rs");
        assert_eq!(files[0].old_path, "src/main.rs");
        assert_eq!(files[0].change, ChangeKind::Modified);
        assert_eq!(files[0].stats(), (1, 1));

        // Without a label: both names.
        let files = diff_paths(
            &Sides {
                label: None,
                ..sides.clone()
            },
            &opts(),
        )
        .unwrap();
        assert_eq!(files[0].path(), "x_LOCAL → x_REMOTE");

        // Identical files: one entry without hunks.
        std::fs::write(&b, "one\ntwo\n").unwrap();
        let files = diff_paths(&sides, &opts()).unwrap();
        assert_eq!(files.len(), 1);
        assert!(files[0].hunks.is_empty());

        // Too large.
        let big = DiffOptions {
            max_bytes: Some(3),
            ..opts()
        };
        assert!(diff_paths(&sides, &big).unwrap()[0].too_large);
    }

    #[test]
    fn added_file_against_dev_null() {
        let d = tempfile::tempdir().unwrap();
        let b = d.path().join("new.txt");
        std::fs::write(&b, "hello\n").unwrap();
        let sides = Sides {
            left: PathBuf::from("/dev/null"),
            right: b,
            label: Some("new.txt".into()),
        };
        let files = diff_paths(&sides, &opts()).unwrap();
        assert_eq!(files[0].change, ChangeKind::Added);
        assert_eq!(files[0].path(), "new.txt");
    }

    #[test]
    fn missing_side_is_an_error() {
        let d = tempfile::tempdir().unwrap();
        let sides = Sides {
            left: d.path().join("nope"),
            right: d.path().to_path_buf(),
            label: None,
        };
        let e = diff_paths(&sides, &opts()).unwrap_err().to_string();
        assert!(e.contains("nope"), "{e}");
    }

    #[cfg(unix)]
    #[test]
    fn diffs_directories_following_symlinks() {
        let d = tempfile::tempdir().unwrap();
        let (l, r, wt) = (
            d.path().join("left"),
            d.path().join("right"),
            d.path().join("worktree"),
        );
        for p in [&l, &r, &wt] {
            std::fs::create_dir_all(p.join("src")).unwrap();
        }
        std::fs::write(l.join("src/a.rs"), "fn a() {}\n").unwrap();
        std::fs::write(l.join("gone.txt"), "bye\n").unwrap();
        std::fs::write(l.join("same.txt"), "same\n").unwrap();
        std::fs::write(r.join("same.txt"), "same\n").unwrap();
        // The right side links into the "worktree", as git difftool -d does.
        std::fs::write(wt.join("src/a.rs"), "fn a() { 1 }\n").unwrap();
        std::os::unix::fs::symlink(wt.join("src/a.rs"), r.join("src/a.rs")).unwrap();
        std::fs::write(r.join("new.txt"), "hi\n").unwrap();

        let sides = Sides {
            left: l.clone(),
            right: r.clone(),
            label: None,
        };
        assert!(sides.is_dir_diff());
        let files = diff_paths(&sides, &opts()).unwrap();
        let got: Vec<(String, ChangeKind)> = files
            .iter()
            .map(|f| (f.path().to_string(), f.change))
            .collect();
        assert_eq!(
            got,
            vec![
                ("gone.txt".to_string(), ChangeKind::Deleted),
                ("new.txt".to_string(), ChangeKind::Added),
                ("src/a.rs".to_string(), ChangeKind::Modified),
            ]
        );
        let a = &files[2];
        assert_eq!(a.new_mode, Some(0o100644));
        assert_eq!(a.stats(), (1, 1));
    }

    #[test]
    fn side_files_point_at_the_real_files() {
        let tmp = tempfile::tempdir().unwrap();
        let d = crate::cli::canonicalize(tmp.path()).unwrap();
        let (l, r) = (d.join("l"), d.join("r"));
        std::fs::create_dir_all(&l).unwrap();
        std::fs::create_dir_all(&r).unwrap();
        std::fs::write(l.join("same.txt"), "a\n").unwrap();
        std::fs::write(r.join("same.txt"), "b\n").unwrap();
        std::fs::write(r.join("new.txt"), "n\n").unwrap();
        let sides = Sides {
            left: l.clone(),
            right: r.clone(),
            label: None,
        };
        let files = diff_paths(&sides, &opts()).unwrap();
        let get = |p: &str| files.iter().find(|f| f.path() == p).unwrap();
        assert_eq!(
            side_files(&sides, get("same.txt")),
            (Some(l.join("same.txt")), Some(r.join("same.txt")))
        );
        assert_eq!(
            side_files(&sides, get("new.txt")),
            (None, Some(r.join("new.txt")))
        );
        let one = Sides {
            left: PathBuf::from("/dev/null"),
            right: r.join("new.txt"),
            label: None,
        };
        let f = &diff_paths(&one, &opts()).unwrap()[0];
        assert_eq!(side_files(&one, f), (None, Some(r.join("new.txt"))));
    }

    #[test]
    fn display_names() {
        let s = |l: &str, r: &str, label: Option<&str>| Sides {
            left: l.into(),
            right: r.into(),
            label: label.map(str::to_string),
        };
        assert_eq!(s("/t/a.rs", "/w/a.rs", None).display_name(), "a.rs");
        assert_eq!(s("/dev/null", "/w/b.rs", None).display_name(), "b.rs");
        assert_eq!(s("/t/a", "/t/b", Some(" ")).display_name(), "a → b");
        assert_eq!(s("/t/a", "/t/b", Some("x/y.rs")).display_name(), "x/y.rs");
    }
}
