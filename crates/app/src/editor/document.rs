//! File loading, saving and change detection for the editor (pure, tested).

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// Files above this size are not opened in the editor.
pub const MAX_EDIT_BYTES: u64 = 5 * 1024 * 1024;
/// Images above this size are not previewed.
pub const MAX_IMAGE_BYTES: u64 = 64 * 1024 * 1024;

/// What a file is, for choosing how to show it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Loaded {
    /// UTF-8 text, editable.
    Text { text: String, stamp: Stamp },
    /// An image to preview (png, jpg, gif, svg, webp, ...).
    Image,
    /// Too big to edit.
    TooLarge(u64),
    /// Not UTF-8 text.
    Binary,
    /// Missing or unreadable (message).
    Error(String),
}

/// Size and modification time, to skip re-reading unchanged files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stamp {
    pub len: u64,
    pub modified: Option<SystemTime>,
}

impl Stamp {
    pub fn of(path: &Path) -> Option<Stamp> {
        let m = std::fs::metadata(path).ok()?;
        Some(Stamp {
            len: m.len(),
            modified: m.modified().ok(),
        })
    }
}

const IMAGE_EXTS: &[&str] = &[
    "png", "jpg", "jpeg", "gif", "svg", "webp", "bmp", "ico", "tif", "tiff",
];

fn extension(path: &Path) -> Option<String> {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
}

pub fn is_image(path: &Path) -> bool {
    extension(path).is_some_and(|e| IMAGE_EXTS.contains(&e.as_str()))
}

pub fn is_markdown(path: &Path) -> bool {
    extension(path).is_some_and(|e| matches!(e.as_str(), "md" | "markdown" | "mdown" | "mkd"))
}

/// Heuristic: a NUL byte in the first 8000 bytes (what git uses).
pub fn looks_binary(bytes: &[u8]) -> bool {
    bytes.iter().take(8000).any(|&b| b == 0)
}

/// Reads `path` and classifies it.
pub fn load(path: &Path) -> Loaded {
    let meta = match std::fs::metadata(path) {
        Ok(m) => m,
        Err(e) => return Loaded::Error(e.to_string()),
    };
    if meta.is_dir() {
        return Loaded::Error("This is a folder.".into());
    }
    if is_image(path) {
        return if meta.len() > MAX_IMAGE_BYTES {
            Loaded::TooLarge(meta.len())
        } else {
            Loaded::Image
        };
    }
    if meta.len() > MAX_EDIT_BYTES {
        return Loaded::TooLarge(meta.len());
    }
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) => return Loaded::Error(e.to_string()),
    };
    if looks_binary(&bytes) {
        return Loaded::Binary;
    }
    let stamp = Stamp {
        len: bytes.len() as u64,
        modified: meta.modified().ok(),
    };
    match String::from_utf8(bytes) {
        Ok(text) => Loaded::Text { text, stamp },
        Err(_) => Loaded::Binary,
    }
}

/// Human size ("6.2 MB").
pub fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["bytes", "KB", "MB", "GB"];
    let mut v = bytes as f64;
    let mut u = 0;
    while v >= 1024.0 && u < UNITS.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 {
        format!("{bytes} bytes")
    } else {
        format!("{v:.1} {}", UNITS[u])
    }
}

/// Language token for the highlighter: the extension, or the file name for
/// well-known extensionless files, else `text`.
pub fn language_for(path: &Path) -> String {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    match name {
        "Makefile" | "makefile" | "GNUmakefile" => return "make".into(),
        "Dockerfile" => return "Dockerfile".into(),
        "CMakeLists.txt" => return "cmake".into(),
        ".bashrc" | ".zshrc" | ".profile" | ".bash_profile" => return "bash".into(),
        _ => {}
    }
    match extension(path) {
        Some(e) if e == "markdown" || e == "mdown" || e == "mkd" => "markdown".into(),
        Some(e) if e == "h" || e == "hpp" || e == "hh" => "cpp".into(),
        Some(e) if e == "zsh" || e == "sh" => "bash".into(),
        Some(e) => e,
        None => "text".into(),
    }
}

/// Writes `contents` to `path` atomically: a temp file in the same folder,
/// flushed, given the original file's permissions, then renamed over it.
/// A symlink is followed so the link itself stays. Returns the new stamp.
pub fn save_atomic(path: &Path, contents: &[u8]) -> std::io::Result<Stamp> {
    let target: PathBuf = match std::fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() => std::fs::canonicalize(path)?,
        _ => path.to_path_buf(),
    };
    let dir = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    let name = target
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".into());
    let perms = std::fs::metadata(&target).ok().map(|m| m.permissions());

    let mut attempt = 0u32;
    let (tmp, mut file) = loop {
        let tmp = dir.join(format!(
            ".{name}.fuji-save-{}-{attempt}",
            std::process::id()
        ));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
        {
            Ok(f) => break (tmp, f),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && attempt < 100 => {
                attempt += 1;
            }
            Err(e) => return Err(e),
        }
    };
    let result = (|| {
        file.write_all(contents)?;
        file.sync_all()?;
        drop(file);
        if let Some(perms) = perms {
            std::fs::set_permissions(&tmp, perms)?;
        }
        std::fs::rename(&tmp, &target)
    })();
    if let Err(e) = result {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(Stamp::of(&target).unwrap_or(Stamp {
        len: contents.len() as u64,
        modified: None,
    }))
}

/// What to do when the file on disk may have changed under an open editor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiskChange {
    /// Disk matches what we last loaded or saved.
    Unchanged,
    /// Changed, and the editor has no unsaved edits: replace silently.
    Reload(String),
    /// Changed while the editor has unsaved edits: ask (Reload / Keep mine).
    Conflict(String),
    /// The file is gone (or no longer text).
    Deleted,
}

/// Decides [`DiskChange`] from what we know (`known`, the text last loaded
/// or saved), whether the editor is dirty and what is on disk now.
pub fn disk_change(known: &str, dirty: bool, disk: Option<&str>) -> DiskChange {
    match disk {
        None => DiskChange::Deleted,
        Some(d) if d == known => DiskChange::Unchanged,
        Some(d) if dirty => DiskChange::Conflict(d.to_string()),
        Some(d) => DiskChange::Reload(d.to_string()),
    }
}

/// Reads the disk side for [`disk_change`]: `None` when missing, binary or
/// too large.
pub fn read_text(path: &Path) -> Option<(String, Stamp)> {
    match load(path) {
        Loaded::Text { text, stamp } => Some((text, stamp)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_files() {
        let dir = tempfile::tempdir().unwrap();
        let p = |n: &str| dir.path().join(n);
        std::fs::write(p("a.rs"), "fn main() {}\n").unwrap();
        std::fs::write(p("b.bin"), [0u8, 1, 2, 3]).unwrap();
        std::fs::write(p("c.png"), [0x89, b'P', b'N', b'G']).unwrap();
        std::fs::write(p("latin1.txt"), [b'c', b'a', b'f', 0xe9]).unwrap();
        let big = vec![b'x'; (MAX_EDIT_BYTES + 1) as usize];
        std::fs::write(p("big.txt"), &big).unwrap();
        assert!(
            matches!(load(&p("a.rs")), Loaded::Text { ref text, .. } if text == "fn main() {}\n")
        );
        assert_eq!(load(&p("b.bin")), Loaded::Binary);
        assert_eq!(load(&p("c.png")), Loaded::Image);
        assert_eq!(load(&p("latin1.txt")), Loaded::Binary);
        assert_eq!(load(&p("big.txt")), Loaded::TooLarge(MAX_EDIT_BYTES + 1));
        assert!(matches!(load(&p("missing")), Loaded::Error(_)));
        assert!(matches!(load(dir.path()), Loaded::Error(_)));
    }

    #[test]
    fn languages_and_kinds() {
        assert_eq!(language_for(Path::new("src/main.rs")), "rs");
        assert_eq!(language_for(Path::new("a/Makefile")), "make");
        assert_eq!(language_for(Path::new("x.MARKDOWN")), "markdown");
        assert_eq!(language_for(Path::new("LICENSE")), "text");
        assert!(is_markdown(Path::new("README.md")));
        assert!(is_markdown(Path::new("doc.Markdown")));
        assert!(!is_markdown(Path::new("a.mdx.rs")));
        assert!(is_image(Path::new("a/b/logo.SVG")));
        assert!(!is_image(Path::new("a.svgz.txt")));
        assert_eq!(human_size(10), "10 bytes");
        assert_eq!(human_size(6 * 1024 * 1024 + 300 * 1024), "6.3 MB");
    }

    #[test]
    fn atomic_save_keeps_content_and_mode() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("script.sh");
        std::fs::write(&path, "old\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o751)).unwrap();
        }
        let stamp = save_atomic(&path, "new ü\n".as_bytes()).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "new ü\n");
        assert_eq!(stamp.len, "new ü\n".len() as u64);
        assert_eq!(Stamp::of(&path), Some(stamp));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o751);
        }
        // No temp files left behind.
        let names: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, vec![std::ffi::OsString::from("script.sh")]);
    }

    #[test]
    fn atomic_save_creates_new_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub/new.txt");
        save_atomic(&path, b"hello").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "hello");
    }

    #[cfg(unix)]
    #[test]
    fn atomic_save_follows_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real.txt");
        let link = dir.path().join("link.txt");
        std::fs::write(&real, "a").unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        save_atomic(&link, b"b").unwrap();
        assert!(
            std::fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(std::fs::read_to_string(&real).unwrap(), "b");
    }

    #[test]
    fn disk_change_decisions() {
        assert_eq!(disk_change("a", false, Some("a")), DiskChange::Unchanged);
        assert_eq!(disk_change("a", true, Some("a")), DiskChange::Unchanged);
        assert_eq!(
            disk_change("a", false, Some("b")),
            DiskChange::Reload("b".into())
        );
        assert_eq!(
            disk_change("a", true, Some("b")),
            DiskChange::Conflict("b".into())
        );
        assert_eq!(disk_change("a", false, None), DiskChange::Deleted);
        assert_eq!(disk_change("a", true, None), DiskChange::Deleted);
    }
}
