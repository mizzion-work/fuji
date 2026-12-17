//! The repository's file list and the tree built from it (pure, tested).
//!
//! * [`list_files`] runs `git ls-files -co --exclude-standard -z`: tracked
//!   files plus untracked files that are not ignored.
//! * [`FileTree`] nests the flat list into folders once; [`FileTree::rows`]
//!   flattens it into the visible rows for a set of expanded folders and a
//!   filter.
//! * [`status_marks`] turns `git status` into one mark per file (letter +
//!   colour class) and marks folders that contain changes.

use std::collections::{BTreeMap, HashMap, HashSet};

use git_core::Repo;
use git_core::status::{FileState, Status};

/// Every tracked and untracked-not-ignored file, repo-relative with `/`,
/// sorted bytewise. Deleted-but-tracked files are included (git still lists
/// them; the status mark shows `D`).
pub fn list_files(repo: &Repo) -> git_core::Result<Vec<String>> {
    let out = repo
        .read()
        .args(["ls-files", "-co", "--exclude-standard", "-z"])
        .run_bytes()?;
    let mut files: Vec<String> = out
        .split(|&b| b == 0)
        .filter(|f| !f.is_empty())
        .map(|f| String::from_utf8_lossy(f).into_owned())
        .collect();
    files.sort();
    files.dedup();
    Ok(files)
}

// ---------------------------------------------------------------------------
// Tree

#[derive(Debug, Default, Clone)]
struct Node {
    dirs: BTreeMap<String, Node>,
    /// File names in this folder.
    files: Vec<String>,
}

/// Folder structure of a file list.
#[derive(Debug, Default, Clone)]
pub struct FileTree {
    root: Node,
    count: usize,
}

/// What a row shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RowKind {
    Dir { expanded: bool },
    File,
}

/// One visible row of the tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeRow {
    /// Repo-relative path of the folder or file (no trailing `/`).
    pub path: String,
    /// Last path component.
    pub name: String,
    /// Nesting level, 0 for the top.
    pub depth: usize,
    pub kind: RowKind,
}

impl TreeRow {
    pub fn is_dir(&self) -> bool {
        matches!(self.kind, RowKind::Dir { .. })
    }
}

/// Case-insensitive name order, ties broken bytewise so it is total.
fn name_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    a.to_lowercase().cmp(&b.to_lowercase()).then(a.cmp(b))
}

impl FileTree {
    pub fn new(files: &[String]) -> Self {
        let mut root = Node::default();
        for f in files {
            let mut node = &mut root;
            let mut parts = f.split('/').peekable();
            while let Some(part) = parts.next() {
                if parts.peek().is_none() {
                    node.files.push(part.to_string());
                } else {
                    node = node.dirs.entry(part.to_string()).or_default();
                }
            }
        }
        sort_node(&mut root);
        Self {
            root,
            count: files.len(),
        }
    }

    /// Number of files.
    pub fn len(&self) -> usize {
        self.count
    }

    /// Visible rows. With an empty `filter`, folders show their children only
    /// when expanded. With a filter, only files whose path contains every
    /// whitespace-separated word of it (case-insensitive) are shown, with
    /// their folders forced open.
    pub fn rows(&self, expanded: &HashSet<String>, filter: &str) -> Vec<TreeRow> {
        let words: Vec<String> = filter.split_whitespace().map(str::to_lowercase).collect();
        let mut out = Vec::new();
        if words.is_empty() {
            flatten(&self.root, "", 0, expanded, &mut out);
        } else {
            flatten_filtered(&self.root, "", 0, &words, &mut out);
        }
        out
    }
}

fn sort_node(node: &mut Node) {
    node.files.sort_by(|a, b| name_cmp(a, b));
    for child in node.dirs.values_mut() {
        sort_node(child);
    }
}

fn join(prefix: &str, name: &str) -> String {
    if prefix.is_empty() {
        name.to_string()
    } else {
        format!("{prefix}/{name}")
    }
}

fn sorted_dirs(node: &Node) -> Vec<(&String, &Node)> {
    let mut dirs: Vec<_> = node.dirs.iter().collect();
    dirs.sort_by(|a, b| name_cmp(a.0, b.0));
    dirs
}

fn flatten(
    node: &Node,
    prefix: &str,
    depth: usize,
    expanded: &HashSet<String>,
    out: &mut Vec<TreeRow>,
) {
    for (name, child) in sorted_dirs(node) {
        let path = join(prefix, name);
        let open = expanded.contains(&path);
        out.push(TreeRow {
            path: path.clone(),
            name: name.clone(),
            depth,
            kind: RowKind::Dir { expanded: open },
        });
        if open {
            flatten(child, &path, depth + 1, expanded, out);
        }
    }
    for name in &node.files {
        out.push(TreeRow {
            path: join(prefix, name),
            name: name.clone(),
            depth,
            kind: RowKind::File,
        });
    }
}

fn matches_words(path: &str, words: &[String]) -> bool {
    let lower = path.to_lowercase();
    words.iter().all(|w| lower.contains(w.as_str()))
}

/// Returns whether anything below `node` matched.
fn flatten_filtered(
    node: &Node,
    prefix: &str,
    depth: usize,
    words: &[String],
    out: &mut Vec<TreeRow>,
) -> bool {
    let mut any = false;
    for (name, child) in sorted_dirs(node) {
        let path = join(prefix, name);
        let at = out.len();
        out.push(TreeRow {
            path: path.clone(),
            name: name.clone(),
            depth,
            kind: RowKind::Dir { expanded: true },
        });
        if flatten_filtered(child, &path, depth + 1, words, out) {
            any = true;
        } else {
            out.truncate(at);
        }
    }
    for name in &node.files {
        let path = join(prefix, name);
        if matches_words(&path, words) {
            out.push(TreeRow {
                path,
                name: name.clone(),
                depth,
                kind: RowKind::File,
            });
            any = true;
        }
    }
    any
}

/// Every folder on the way to `path` (`a/b/c.txt` → `a`, `a/b`).
pub fn ancestors(path: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut end = 0;
    while let Some(i) = path[end..].find('/') {
        end += i;
        out.push(path[..end].to_string());
        end += 1;
    }
    out
}

/// The folder of `path` (`""` at the top).
pub fn parent(path: &str) -> &str {
    path.rfind('/').map(|i| &path[..i]).unwrap_or("")
}

// ---------------------------------------------------------------------------
// Status marks

/// Colour class of a mark (the view maps it to `theme.rs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarkColor {
    Added,
    Modified,
    Deleted,
    Renamed,
    Conflict,
    Untracked,
}

/// A file's git state: one letter plus a colour class (never colour alone).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mark {
    pub letter: &'static str,
    pub color: MarkColor,
}

impl Mark {
    pub fn label(self) -> &'static str {
        match self.color {
            MarkColor::Added => "Added",
            MarkColor::Modified => "Modified",
            MarkColor::Deleted => "Deleted",
            MarkColor::Renamed => "Renamed",
            MarkColor::Conflict => "Conflict",
            MarkColor::Untracked => "Untracked",
        }
    }
}

fn mark_for_state(state: FileState) -> Option<Mark> {
    let (letter, color) = match state {
        FileState::Added => ("A", MarkColor::Added),
        FileState::Modified => ("M", MarkColor::Modified),
        FileState::TypeChanged => ("T", MarkColor::Modified),
        FileState::Deleted => ("D", MarkColor::Deleted),
        FileState::Renamed => ("R", MarkColor::Renamed),
        FileState::Copied => ("C", MarkColor::Renamed),
        FileState::Untracked => ("?", MarkColor::Untracked),
        FileState::Ignored | FileState::Unmodified => return None,
    };
    Some(Mark { letter, color })
}

/// Marks per file, and the folders that contain a marked file.
#[derive(Debug, Default, Clone)]
pub struct StatusMarks {
    pub files: HashMap<String, Mark>,
    pub dirs: HashSet<String>,
}

/// Conflicts win, then the worktree side, then the index side.
pub fn status_marks(status: &Status) -> StatusMarks {
    let mut out = StatusMarks::default();
    for e in &status.entries {
        let mark = if e.conflict.is_some() {
            Some(Mark {
                letter: "U",
                color: MarkColor::Conflict,
            })
        } else {
            mark_for_state(e.worktree).or_else(|| mark_for_state(e.index))
        };
        let Some(mark) = mark else { continue };
        let path = e.path.trim_end_matches('/').to_string();
        out.dirs.extend(ancestors(&path));
        out.files.insert(path, mark);
    }
    out
}

/// The icon for a file in the tree, the editor tabs and Quick Open, by its
/// name: code, prose, images, config, or a plain file.
pub fn file_icon(name: &str) -> crate::icons::IconName {
    use crate::icons::IconName;
    let lower = name.to_ascii_lowercase();
    let ext = lower.rsplit_once('.').map(|(_, e)| e).unwrap_or("");
    match ext {
        "rs" | "go" | "c" | "h" | "cc" | "cpp" | "hpp" | "js" | "jsx" | "ts" | "tsx" | "mjs"
        | "py" | "rb" | "java" | "kt" | "swift" | "zig" | "dart" | "sh" | "bash" | "zsh"
        | "fish" | "lua" | "php" | "cs" | "scala" | "ex" | "exs" | "hs" | "ml" | "sql"
        | "html" | "css" | "scss" | "vue" | "svelte" => IconName::FileCode,
        "md" | "markdown" | "txt" | "rst" | "adoc" | "org" => IconName::FileText,
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "ico" | "bmp" | "tiff" | "avif" => {
            IconName::FileImage
        }
        "toml" | "json" | "yaml" | "yml" | "ini" | "cfg" | "conf" | "lock" | "xml" | "env" => {
            IconName::FileCog
        }
        _ if lower.starts_with('.') || lower == "makefile" || lower == "dockerfile" => {
            IconName::FileCog
        }
        _ if lower == "license" || lower == "readme" || lower == "changelog" => {
            IconName::FileText
        }
        _ => IconName::File,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TestRepo;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn lists_tracked_and_untracked_but_not_ignored() {
        let t = TestRepo::new();
        t.commit(
            "init",
            &[
                (".gitignore", "*.log\nbuild/\n"),
                ("src/main.rs", "fn main() {}\n"),
                ("docs/日本語 ファイル.md", "# hi\n"),
            ],
        );
        t.write("new.txt", "untracked\n");
        t.write("debug.log", "ignored\n");
        t.write("build/out.o", "ignored\n");
        t.write("ünïcode/naïve.txt", "x\n");
        let files = list_files(&t.repo).unwrap();
        assert_eq!(
            files,
            s(&[
                ".gitignore",
                "docs/日本語 ファイル.md",
                "new.txt",
                "src/main.rs",
                "ünïcode/naïve.txt",
            ])
        );
    }

    #[test]
    fn lists_deleted_tracked_files_once() {
        let t = TestRepo::new();
        t.commit("init", &[("a.txt", "a\n"), ("b.txt", "b\n")]);
        std::fs::remove_file(t.path().join("a.txt")).unwrap();
        t.write("b.txt", "changed\n");
        assert_eq!(list_files(&t.repo).unwrap(), s(&["a.txt", "b.txt"]));
    }

    fn names(rows: &[TreeRow]) -> Vec<String> {
        rows.iter()
            .map(|r| format!("{}{}", "  ".repeat(r.depth), r.name))
            .collect()
    }

    #[test]
    fn tree_shows_folders_first_and_expands_on_demand() {
        let files = s(&[
            "b.txt",
            "A.txt",
            "src/z.rs",
            "src/lib/a.rs",
            "README.md",
            "docs/x.md",
        ]);
        let tree = FileTree::new(&files);
        assert_eq!(tree.len(), 6);
        let rows = tree.rows(&HashSet::new(), "");
        assert_eq!(names(&rows), ["docs", "src", "A.txt", "b.txt", "README.md"]);
        assert_eq!(rows[1].kind, RowKind::Dir { expanded: false });

        let expanded: HashSet<String> = ["src".to_string(), "src/lib".to_string()].into();
        let rows = tree.rows(&expanded, "");
        assert_eq!(
            names(&rows),
            [
                "docs",
                "src",
                "  lib",
                "    a.rs",
                "  z.rs",
                "A.txt",
                "b.txt",
                "README.md"
            ]
        );
        assert_eq!(rows[3].path, "src/lib/a.rs");
        assert_eq!(rows[2].kind, RowKind::Dir { expanded: true });
    }

    #[test]
    fn filter_keeps_matching_files_and_opens_their_folders() {
        let files = s(&["src/main.rs", "src/lib.rs", "docs/main.md", "Cargo.toml"]);
        let tree = FileTree::new(&files);
        let rows = tree.rows(&HashSet::new(), "MAIN");
        assert_eq!(names(&rows), ["docs", "  main.md", "src", "  main.rs"]);
        // Every word must match somewhere in the path.
        let rows = tree.rows(&HashSet::new(), "src main");
        assert_eq!(names(&rows), ["src", "  main.rs"]);
        assert!(tree.rows(&HashSet::new(), "nothing").is_empty());
    }

    #[test]
    fn ancestors_and_parent() {
        assert_eq!(ancestors("a/b/c.txt"), s(&["a", "a/b"]));
        assert!(ancestors("top.txt").is_empty());
        assert_eq!(parent("a/b/c.txt"), "a/b");
        assert_eq!(parent("c.txt"), "");
    }

    #[test]
    fn status_marks_prefer_conflicts_then_worktree() {
        let t = TestRepo::new();
        t.commit(
            "init",
            &[("a.txt", "a\n"), ("dir/b.txt", "b\n"), ("c.txt", "c\n")],
        );
        t.write("a.txt", "changed\n");
        t.write("dir/new.txt", "n\n");
        t.write("staged.txt", "s\n");
        t.git(&["add", "staged.txt"]);
        std::fs::remove_file(t.path().join("c.txt")).unwrap();
        let status = git_core::status::status(&t.repo, &Default::default()).unwrap();
        let marks = status_marks(&status);
        assert_eq!(marks.files["a.txt"].letter, "M");
        assert_eq!(marks.files["dir/new.txt"].letter, "?");
        assert_eq!(marks.files["dir/new.txt"].color, MarkColor::Untracked);
        assert_eq!(marks.files["staged.txt"].letter, "A");
        assert_eq!(marks.files["c.txt"].color, MarkColor::Deleted);
        assert!(!marks.files.contains_key("dir/b.txt"));
        assert!(marks.dirs.contains("dir"));
    }

    #[test]
    fn file_icons_by_kind() {
        use crate::icons::IconName;
        assert_eq!(file_icon("main.rs"), IconName::FileCode);
        assert_eq!(file_icon("README.md"), IconName::FileText);
        assert_eq!(file_icon("LICENSE"), IconName::FileText);
        assert_eq!(file_icon("logo.PNG"), IconName::FileImage);
        assert_eq!(file_icon("Cargo.toml"), IconName::FileCog);
        assert_eq!(file_icon(".gitignore"), IconName::FileCog);
        assert_eq!(file_icon("notes"), IconName::File);
    }
}
