//! The file lists of the working-copy pane, as plain data: which files go
//! in which section, how they sort, and the rows of the list or tree view.
//! No GPUI here; everything is unit tested.

use std::collections::{BTreeMap, HashSet};

use git_core::status::{ConflictKind, FileState, Status, StatusEntry};

/// One of the lists of the pane, top to bottom.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Section {
    /// Unmerged files (shown first, only when there are any).
    Conflicts,
    /// Worktree changes not in the index, untracked files included.
    Unstaged,
    /// Index changes against HEAD.
    Staged,
}

impl Section {
    pub const ALL: [Section; 3] = [Section::Conflicts, Section::Unstaged, Section::Staged];

    pub fn title(self) -> &'static str {
        match self {
            Section::Conflicts => "Conflicts",
            Section::Unstaged => "Unstaged",
            Section::Staged => "Staged",
        }
    }

    /// Whether the section's diff is the staged (HEAD → index) one.
    pub fn is_staged(self) -> bool {
        self == Section::Staged
    }

    fn key_prefix(self) -> &'static str {
        match self {
            Section::Conflicts => "c",
            Section::Unstaged => "u",
            Section::Staged => "s",
        }
    }

    /// Row key of a file in this section.
    pub fn file_key(self, path: &str) -> String {
        format!("{}:f:{path}", self.key_prefix())
    }

    /// Row key of a folder (tree view) in this section.
    pub fn folder_key(self, dir: &str) -> String {
        format!("{}:d:{dir}/", self.key_prefix())
    }
}

/// A file as shown in one section.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileItem {
    /// Current path, relative to the worktree root.
    pub path: String,
    /// Previous path of a rename or copy (staged section only).
    pub orig_path: Option<String>,
    /// The change this section shows (index side for staged, worktree side
    /// for unstaged).
    pub state: FileState,
    /// Set in the conflicts section.
    pub conflict: Option<ConflictKind>,
    pub submodule: bool,
}

impl FileItem {
    /// Last path component.
    pub fn name(&self) -> &str {
        file_name(&self.path)
    }

    /// Parent directory without a trailing slash ("" at the root).
    pub fn dir(&self) -> &str {
        parent_dir(&self.path)
    }

    pub fn is_untracked(&self) -> bool {
        self.state == FileState::Untracked
    }

    /// The status letter shown next to the file (never colour alone).
    pub fn letter(&self) -> &'static str {
        if self.conflict.is_some() {
            return "U";
        }
        crate::theme::file_state_glyph(self.state)
    }

    /// Human description for tooltips.
    pub fn describe(&self) -> &'static str {
        if let Some(kind) = self.conflict {
            return conflict_text(kind);
        }
        match self.state {
            FileState::Added => "Added",
            FileState::Deleted => "Deleted",
            FileState::Modified => "Modified",
            FileState::TypeChanged => "Type changed",
            FileState::Renamed => "Renamed",
            FileState::Copied => "Copied",
            FileState::Untracked => "Untracked",
            FileState::Ignored => "Ignored",
            FileState::Unmodified => "Unmodified",
        }
    }

    /// What goes before the bold new name of a rename/copy ("old.rs →" in
    /// the same folder, the full old path when it moved). `None` otherwise.
    pub fn rename_from(&self) -> Option<String> {
        let orig = self.orig_path.as_deref()?;
        if orig == self.path {
            return None;
        }
        if parent_dir(orig) == self.dir() {
            Some(file_name(orig).to_string())
        } else {
            Some(orig.to_string())
        }
    }
}

pub fn conflict_text(kind: ConflictKind) -> &'static str {
    match kind {
        ConflictKind::BothModified => "Conflict: both modified",
        ConflictKind::BothAdded => "Conflict: both added",
        ConflictKind::BothDeleted => "Conflict: both deleted",
        ConflictKind::AddedByUs => "Conflict: added by us",
        ConflictKind::AddedByThem => "Conflict: added by them",
        ConflictKind::DeletedByUs => "Conflict: deleted by us",
        ConflictKind::DeletedByThem => "Conflict: deleted by them",
    }
}

pub fn file_name(path: &str) -> &str {
    let p = path.trim_end_matches('/');
    p.rsplit_once('/').map_or(p, |(_, n)| n)
}

pub fn parent_dir(path: &str) -> &str {
    let p = path.trim_end_matches('/');
    p.rsplit_once('/').map_or("", |(d, _)| d)
}

fn item(e: &StatusEntry, section: Section) -> FileItem {
    let state = match section {
        Section::Conflicts => FileState::Modified,
        Section::Unstaged => e.worktree,
        Section::Staged => e.index,
    };
    let orig_path = match section {
        Section::Staged if matches!(e.index, FileState::Renamed | FileState::Copied) => {
            e.orig_path.clone()
        }
        _ => None,
    };
    FileItem {
        path: e.path.clone(),
        orig_path,
        state,
        conflict: if section == Section::Conflicts {
            e.conflict
        } else {
            None
        },
        submodule: e.is_submodule(),
    }
}

/// The files of `section`, in git's order (sort with [`sort_items`]).
pub fn section_items(status: &Status, section: Section) -> Vec<FileItem> {
    let entries = match section {
        Section::Conflicts => status.conflicted(),
        Section::Unstaged => status.unstaged(),
        Section::Staged => status.staged(),
    };
    entries.into_iter().map(|e| item(e, section)).collect()
}

/// How files are ordered in list view.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SortMode {
    /// By full path (folders group together).
    #[default]
    Path,
    /// By file name, then path.
    Name,
    /// By kind of change, then path.
    Status,
}

impl SortMode {
    pub const ALL: [SortMode; 3] = [SortMode::Path, SortMode::Name, SortMode::Status];

    pub fn label(self) -> &'static str {
        match self {
            SortMode::Path => "Sort by Path",
            SortMode::Name => "Sort by Name",
            SortMode::Status => "Sort by Status",
        }
    }
}

/// How the files are laid out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ViewMode {
    #[default]
    List,
    /// Folders with their files; single-child folder chains are merged.
    Tree,
}

fn status_rank(i: &FileItem) -> u8 {
    if i.conflict.is_some() {
        return 0;
    }
    match i.state {
        FileState::Added => 1,
        FileState::Modified => 2,
        FileState::TypeChanged => 3,
        FileState::Renamed => 4,
        FileState::Copied => 5,
        FileState::Deleted => 6,
        FileState::Untracked => 7,
        FileState::Ignored | FileState::Unmodified => 8,
    }
}

/// Case-insensitive natural-ish compare with a case-sensitive tie break, so
/// the order is total and stable.
fn ci_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    a.to_lowercase()
        .cmp(&b.to_lowercase())
        .then_with(|| a.cmp(b))
}

/// Sorts files for list view.
pub fn sort_items(items: &mut [FileItem], mode: SortMode) {
    match mode {
        SortMode::Path => items.sort_by(|a, b| ci_cmp(&a.path, &b.path)),
        SortMode::Name => items.sort_by(|a, b| {
            a.name()
                .to_lowercase()
                .cmp(&b.name().to_lowercase())
                .then_with(|| ci_cmp(&a.path, &b.path))
        }),
        SortMode::Status => items.sort_by(|a, b| {
            status_rank(a)
                .cmp(&status_rank(b))
                .then_with(|| ci_cmp(&a.path, &b.path))
        }),
    }
}

/// What a row shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RowKind {
    /// A folder of the tree view. `name` may be several merged levels
    /// ("src/app"); `files` are every file below it.
    Folder {
        dir: String,
        name: String,
        expanded: bool,
        files: Vec<String>,
    },
    File(FileItem),
}

/// One visible row of a section.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    /// Unique across sections; also the selection key.
    pub key: String,
    pub section: Section,
    /// Indentation level (0 in list view).
    pub depth: usize,
    pub kind: RowKind,
}

impl Row {
    /// The files this row stands for (one, or all below a folder).
    pub fn paths(&self) -> Vec<String> {
        match &self.kind {
            RowKind::File(f) => vec![f.path.clone()],
            RowKind::Folder { files, .. } => files.clone(),
        }
    }

    pub fn file(&self) -> Option<&FileItem> {
        match &self.kind {
            RowKind::File(f) => Some(f),
            RowKind::Folder { .. } => None,
        }
    }

    /// What a screen reader says for the row.
    pub fn a11y_label(&self) -> String {
        match &self.kind {
            RowKind::Folder { name, files, .. } => {
                let n = files.len();
                format!("Folder {name}, {n} file{}", if n == 1 { "" } else { "s" })
            }
            RowKind::File(f) => {
                let mut s = format!("{}, {}", f.path, f.describe().to_lowercase());
                if let Some(from) = &f.orig_path {
                    s.push_str(&format!(" from {from}"));
                }
                if f.submodule {
                    s.push_str(", submodule");
                }
                s.push_str(&format!(", {}", self.section.title().to_lowercase()));
                s
            }
        }
    }
}

#[derive(Default)]
struct Node {
    dirs: BTreeMap<String, Node>,
    files: Vec<FileItem>,
}

impl Node {
    fn count(&self) -> usize {
        self.files.len() + self.dirs.values().map(Node::count).sum::<usize>()
    }

    fn all_paths(&self, out: &mut Vec<String>) {
        for d in self.dirs.values() {
            d.all_paths(out);
        }
        out.extend(self.files.iter().map(|f| f.path.clone()));
    }
}

/// The rows of one section. In tree view, folders in `collapsed` (folder
/// keys, see [`Section::folder_key`]) hide their contents.
pub fn build_rows(
    section: Section,
    items: &[FileItem],
    sort: SortMode,
    view: ViewMode,
    collapsed: &HashSet<String>,
) -> Vec<Row> {
    let mut items = items.to_vec();
    match view {
        ViewMode::List => {
            sort_items(&mut items, sort);
            items
                .into_iter()
                .map(|f| Row {
                    key: section.file_key(&f.path),
                    section,
                    depth: 0,
                    kind: RowKind::File(f),
                })
                .collect()
        }
        ViewMode::Tree => {
            // Files inside a folder follow the sort mode, but by name rather
            // than full path (they share the folder).
            let file_sort = if sort == SortMode::Path {
                SortMode::Name
            } else {
                sort
            };
            sort_items(&mut items, file_sort);
            let mut root = Node::default();
            for f in items {
                let mut node = &mut root;
                let dir = f.dir().to_string();
                if !dir.is_empty() {
                    for part in dir.split('/') {
                        node = node.dirs.entry(part.to_string()).or_default();
                    }
                }
                node.files.push(f);
            }
            let mut rows = Vec::new();
            emit(&root, "", 0, section, collapsed, &mut rows);
            rows
        }
    }
}

fn emit(
    node: &Node,
    prefix: &str,
    depth: usize,
    section: Section,
    collapsed: &HashSet<String>,
    rows: &mut Vec<Row>,
) {
    let mut dirs: Vec<(&String, &Node)> = node.dirs.iter().collect();
    dirs.sort_by(|a, b| ci_cmp(a.0, b.0));
    for (name, mut child) in dirs {
        // Merge chains of folders that hold exactly one folder and no files.
        let mut label = name.clone();
        let mut dir = join(prefix, name);
        while child.files.is_empty() && child.dirs.len() == 1 {
            let (n, c) = child.dirs.iter().next().unwrap();
            label = format!("{label}/{n}");
            dir = join(&dir, n);
            child = c;
        }
        let key = section.folder_key(&dir);
        let expanded = !collapsed.contains(&key);
        let mut files = Vec::with_capacity(child.count());
        child.all_paths(&mut files);
        rows.push(Row {
            key,
            section,
            depth,
            kind: RowKind::Folder {
                dir: dir.clone(),
                name: label,
                expanded,
                files,
            },
        });
        if expanded {
            emit(child, &dir, depth + 1, section, collapsed, rows);
        }
    }
    for f in &node.files {
        rows.push(Row {
            key: section.file_key(&f.path),
            section,
            depth,
            kind: RowKind::File(f.clone()),
        });
    }
}

fn join(prefix: &str, name: &str) -> String {
    if prefix.is_empty() {
        name.to_string()
    } else {
        format!("{prefix}/{name}")
    }
}

/// `paths` plus the old path of every rename among `items`: unstaging a
/// rename must reset both sides, or the old path stays staged as deleted.
pub fn with_rename_sources(paths: &[String], items: &[FileItem]) -> Vec<String> {
    let mut out: Vec<String> = paths.to_vec();
    for p in paths {
        if let Some(orig) = items
            .iter()
            .find(|i| &i.path == p && i.state == FileState::Renamed)
            .and_then(|i| i.orig_path.clone())
            && !out.contains(&orig)
        {
            out.push(orig);
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Ignore patterns

/// Escapes characters that are special in a gitignore pattern.
fn escape_pattern(path: &str) -> String {
    let mut out = String::with_capacity(path.len() + 2);
    for (i, c) in path.chars().enumerate() {
        match c {
            '*' | '?' | '[' | ']' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            '!' | '#' if i == 0 => {
                out.push('\\');
                out.push(c);
            }
            _ => out.push(c),
        }
    }
    // Trailing spaces are dropped by git unless escaped.
    let trimmed = out.trim_end_matches(' ');
    let spaces = out.len() - trimmed.len();
    let mut out = trimmed.to_string();
    for _ in 0..spaces {
        out.push_str("\\ ");
    }
    out
}

/// A pattern matching exactly this file (anchored at the root).
pub fn ignore_pattern_for_path(path: &str) -> String {
    format!("/{}", escape_pattern(path.trim_start_matches('/')))
}

/// A pattern matching exactly this folder (anchored at the root).
pub fn ignore_pattern_for_dir(dir: &str) -> String {
    format!("/{}/", escape_pattern(dir.trim_matches('/')))
}

/// `*.ext` for a file with an extension (not for dot files like `.env`).
pub fn ignore_pattern_for_extension(path: &str) -> Option<String> {
    let name = file_name(path);
    let (stem, ext) = name.rsplit_once('.')?;
    if stem.is_empty() || ext.is_empty() {
        return None;
    }
    Some(format!("*.{}", escape_pattern(ext)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(path: &str, state: FileState) -> FileItem {
        FileItem {
            path: path.into(),
            orig_path: None,
            state,
            conflict: None,
            submodule: false,
        }
    }

    fn entry(path: &str, index: FileState, worktree: FileState) -> StatusEntry {
        StatusEntry {
            path: path.into(),
            orig_path: None,
            index,
            worktree,
            submodule: None,
            conflict: None,
            score: None,
        }
    }

    #[test]
    fn a11y_labels_name_file_change_and_section() {
        let mut moved = f("src/new.rs", FileState::Renamed);
        moved.orig_path = Some("src/old.rs".into());
        let r = Row {
            key: "s:src/new.rs".into(),
            section: Section::Staged,
            depth: 0,
            kind: RowKind::File(moved),
        };
        assert_eq!(r.a11y_label(), "src/new.rs, renamed from src/old.rs, staged");
        let folder = Row {
            key: "u:src".into(),
            section: Section::Unstaged,
            depth: 0,
            kind: RowKind::Folder {
                dir: "src".into(),
                name: "src".into(),
                expanded: true,
                files: vec!["src/a".into()],
            },
        };
        assert_eq!(folder.a11y_label(), "Folder src, 1 file");
    }

    #[test]
    fn splits_status_into_sections() {
        let mut renamed = entry("new.rs", FileState::Renamed, FileState::Modified);
        renamed.orig_path = Some("old.rs".into());
        let mut conflicted = entry("c.txt", FileState::Modified, FileState::Modified);
        conflicted.conflict = Some(ConflictKind::BothModified);
        let status = Status {
            entries: vec![
                entry("both.txt", FileState::Modified, FileState::Modified),
                entry("added.txt", FileState::Added, FileState::Unmodified),
                entry("wt.txt", FileState::Unmodified, FileState::Deleted),
                entry("u.txt", FileState::Untracked, FileState::Untracked),
                renamed,
                conflicted,
            ],
            ..Default::default()
        };
        let paths = |s| {
            section_items(&status, s)
                .into_iter()
                .map(|i| (i.path.clone(), i.letter()))
                .collect::<Vec<_>>()
        };
        assert_eq!(paths(Section::Conflicts), vec![("c.txt".into(), "U")]);
        assert_eq!(
            paths(Section::Unstaged),
            vec![
                ("both.txt".into(), "M"),
                ("wt.txt".into(), "D"),
                ("u.txt".into(), "?"),
                ("new.rs".into(), "M"),
            ]
        );
        assert_eq!(
            paths(Section::Staged),
            vec![
                ("both.txt".into(), "M"),
                ("added.txt".into(), "A"),
                ("new.rs".into(), "R"),
            ]
        );
        // The rename shows only on the staged side.
        let staged = section_items(&status, Section::Staged);
        assert_eq!(staged[2].rename_from().as_deref(), Some("old.rs"));
        let unstaged = section_items(&status, Section::Unstaged);
        assert_eq!(unstaged[3].rename_from(), None);
        assert!(unstaged[2].is_untracked());
    }

    #[test]
    fn rename_label_shows_full_old_path_when_moved() {
        let mut i = f("src/b.rs", FileState::Renamed);
        i.orig_path = Some("src/a.rs".into());
        assert_eq!(i.rename_from().as_deref(), Some("a.rs"));
        i.orig_path = Some("lib/a.rs".into());
        assert_eq!(i.rename_from().as_deref(), Some("lib/a.rs"));
        assert_eq!(i.name(), "b.rs");
        assert_eq!(i.dir(), "src");
        assert_eq!(f("top", FileState::Added).dir(), "");
    }

    #[test]
    fn sorts_by_path_name_and_status() {
        let items = vec![
            f("b/zeta.txt", FileState::Modified),
            f("B/alpha.txt", FileState::Added),
            f("a.txt", FileState::Untracked),
            f("c/Alpha.txt", FileState::Deleted),
        ];
        let order = |mode| {
            let mut v = items.clone();
            sort_items(&mut v, mode);
            v.into_iter().map(|i| i.path).collect::<Vec<_>>()
        };
        assert_eq!(
            order(SortMode::Path),
            vec!["a.txt", "B/alpha.txt", "b/zeta.txt", "c/Alpha.txt"]
        );
        assert_eq!(
            order(SortMode::Name),
            vec!["a.txt", "B/alpha.txt", "c/Alpha.txt", "b/zeta.txt"]
        );
        assert_eq!(
            order(SortMode::Status),
            vec!["B/alpha.txt", "b/zeta.txt", "c/Alpha.txt", "a.txt"]
        );
    }

    #[test]
    fn list_rows_have_unique_section_keys() {
        let items = vec![f("x.txt", FileState::Modified)];
        let u = build_rows(
            Section::Unstaged,
            &items,
            SortMode::Path,
            ViewMode::List,
            &HashSet::new(),
        );
        let s = build_rows(
            Section::Staged,
            &items,
            SortMode::Path,
            ViewMode::List,
            &HashSet::new(),
        );
        assert_ne!(u[0].key, s[0].key);
        assert_eq!(u[0].depth, 0);
        assert_eq!(u[0].paths(), vec!["x.txt".to_string()]);
    }

    fn describe(rows: &[Row]) -> Vec<String> {
        rows.iter()
            .map(|r| {
                let pad = "  ".repeat(r.depth);
                match &r.kind {
                    RowKind::Folder {
                        name,
                        expanded,
                        files,
                        ..
                    } => format!(
                        "{pad}{}{name}/ ({})",
                        if *expanded { "v " } else { "> " },
                        files.len()
                    ),
                    RowKind::File(f) => format!("{pad}{}", f.name()),
                }
            })
            .collect()
    }

    #[test]
    fn tree_view_groups_and_merges_single_child_folders() {
        let items = vec![
            f("src/app/main.rs", FileState::Modified),
            f("src/app/lib.rs", FileState::Modified),
            f("src/core/x.rs", FileState::Added),
            f("README.md", FileState::Modified),
            f("deep/a/b/c.txt", FileState::Added),
            f("Zed.txt", FileState::Added),
        ];
        let rows = build_rows(
            Section::Unstaged,
            &items,
            SortMode::Path,
            ViewMode::Tree,
            &HashSet::new(),
        );
        assert_eq!(
            describe(&rows),
            vec![
                "v deep/a/b/ (1)",
                "  c.txt",
                "v src/ (3)",
                "  v app/ (2)",
                "    lib.rs",
                "    main.rs",
                "  v core/ (1)",
                "    x.rs",
                "README.md",
                "Zed.txt",
            ]
        );
        // Merged folder keeps the full directory.
        match &rows[0].kind {
            RowKind::Folder { dir, files, .. } => {
                assert_eq!(dir, "deep/a/b");
                assert_eq!(files, &vec!["deep/a/b/c.txt".to_string()]);
            }
            _ => panic!(),
        }
        assert_eq!(rows[2].key, Section::Unstaged.folder_key("src"));
        let mut src_files = rows[2].paths();
        src_files.sort();
        assert_eq!(
            src_files,
            vec!["src/app/lib.rs", "src/app/main.rs", "src/core/x.rs"]
        );
    }

    #[test]
    fn collapsed_folders_hide_their_contents() {
        let items = vec![
            f("src/app/main.rs", FileState::Modified),
            f("src/core/x.rs", FileState::Added),
        ];
        let collapsed: HashSet<String> = [Section::Staged.folder_key("src/app")].into();
        let rows = build_rows(
            Section::Staged,
            &items,
            SortMode::Path,
            ViewMode::Tree,
            &collapsed,
        );
        assert_eq!(
            describe(&rows),
            vec!["v src/ (2)", "  > app/ (1)", "  v core/ (1)", "    x.rs"]
        );
        // A folder key of another section does not collapse anything.
        let other: HashSet<String> = [Section::Unstaged.folder_key("src")].into();
        let rows = build_rows(
            Section::Staged,
            &items,
            SortMode::Path,
            ViewMode::Tree,
            &other,
        );
        assert_eq!(rows.len(), 5);
    }

    #[test]
    fn unstaging_a_rename_includes_its_source() {
        let mut r = f("new.rs", FileState::Renamed);
        r.orig_path = Some("old.rs".into());
        let mut c = f("copy.rs", FileState::Copied);
        c.orig_path = Some("orig.rs".into());
        let items = vec![r, c, f("x", FileState::Modified)];
        let paths = vec!["new.rs".to_string(), "copy.rs".into(), "x".into()];
        assert_eq!(
            with_rename_sources(&paths, &items),
            vec!["new.rs", "copy.rs", "x", "old.rs"]
        );
    }

    #[test]
    fn sections_from_a_real_repo_and_rename_unstage() {
        use crate::testutil::TestRepo;
        use git_core::status::{StatusOptions, status};

        let t = TestRepo::new();
        t.commit(
            "init",
            &[("keep.txt", "1\n"), ("old.txt", "same content here\n")],
        );
        t.git(&["mv", "old.txt", "new.txt"]);
        t.write("keep.txt", "2\n");
        t.write("dir/fresh.txt", "x\n");
        let st = status(&t.repo, &StatusOptions::default()).unwrap();

        let staged = section_items(&st, Section::Staged);
        assert_eq!(staged.len(), 1);
        assert_eq!(staged[0].letter(), "R");
        assert_eq!(staged[0].rename_from().as_deref(), Some("old.txt"));
        let mut unstaged = section_items(&st, Section::Unstaged);
        sort_items(&mut unstaged, SortMode::Path);
        let got: Vec<_> = unstaged
            .iter()
            .map(|i| (i.path.as_str(), i.letter()))
            .collect();
        assert_eq!(got, vec![("dir/fresh.txt", "?"), ("keep.txt", "M")]);

        // Unstaging the rename with its source leaves nothing staged.
        let paths = with_rename_sources(&["new.txt".to_string()], &staged);
        git_core::stage::unstage_paths(&t.repo, &paths).unwrap();
        let st = status(&t.repo, &StatusOptions::default()).unwrap();
        assert!(section_items(&st, Section::Staged).is_empty());
    }

    /// `*` can't be in a file name on Windows; the escaping itself is
    /// covered by `ignore_patterns` there.
    #[cfg(unix)]
    #[test]
    fn ignore_patterns_match_only_their_file_in_git() {
        use crate::testutil::TestRepo;
        use git_core::stage::{IgnoreTarget, ignore};
        use git_core::status::{StatusOptions, status};

        let t = TestRepo::new();
        t.commit("init", &[("a.txt", "1")]);
        t.write("a[1]*.log", "x");
        t.write("a1x.log", "y");
        t.write("sub/a[1]*.log", "z");
        ignore(
            &t.repo,
            &ignore_pattern_for_path("a[1]*.log"),
            IgnoreTarget::InfoExclude,
        )
        .unwrap();
        let st = status(&t.repo, &StatusOptions::default()).unwrap();
        let mut left: Vec<String> = section_items(&st, Section::Unstaged)
            .into_iter()
            .map(|i| i.path)
            .collect();
        left.sort();
        assert_eq!(left, vec!["a1x.log", "sub/a[1]*.log"]);
        ignore(
            &t.repo,
            &ignore_pattern_for_extension("a1x.log").unwrap(),
            IgnoreTarget::Gitignore,
        )
        .unwrap();
        let st = status(&t.repo, &StatusOptions::default()).unwrap();
        let left: Vec<String> = section_items(&st, Section::Unstaged)
            .into_iter()
            .map(|i| i.path)
            .collect();
        assert_eq!(left, vec![".gitignore"]);
    }

    #[test]
    fn ignore_patterns() {
        assert_eq!(ignore_pattern_for_path("build/out.log"), "/build/out.log");
        assert_eq!(ignore_pattern_for_path("a[1]*.txt"), "/a\\[1\\]\\*.txt");
        assert_eq!(ignore_pattern_for_path("#notes"), "/\\#notes");
        assert_eq!(ignore_pattern_for_path("sp "), "/sp\\ ");
        assert_eq!(ignore_pattern_for_dir("target/"), "/target/");
        assert_eq!(
            ignore_pattern_for_extension("x/y/app.min.js").as_deref(),
            Some("*.js")
        );
        assert_eq!(ignore_pattern_for_extension(".env"), None);
        assert_eq!(ignore_pattern_for_extension("Makefile"), None);
        assert_eq!(ignore_pattern_for_extension("weird."), None);
    }
}
