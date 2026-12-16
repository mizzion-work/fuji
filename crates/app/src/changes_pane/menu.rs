//! Context menu contents of the working-copy file lists, as plain data
//! (built per right-click, run by the pane). Tested without a window.

use git_core::stage::IgnoreTarget;
use git_core::status::FileState;

use super::lists::{
    FileItem, Row, RowKind, Section, ignore_pattern_for_dir, ignore_pattern_for_extension,
    ignore_pattern_for_path, with_rename_sources,
};
use super::ops::reveal_label;

/// What a menu entry does. Paths are relative to the worktree root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuCmd {
    Stage(Vec<String>),
    Unstage(Vec<String>),
    StageAll,
    UnstageAll,
    MarkResolved(Vec<String>),
    /// Open the conflicted file in the conflict tool.
    Resolve(String),
    Discard {
        tracked: Vec<String>,
        untracked: Vec<String>,
    },
    Ignore(String, IgnoreTarget),
    Open(String),
    /// Open the file in fuji's own editor (Files pane).
    OpenInEditor(String),
    Reveal(String),
    CopyPaths(Vec<String>),
    CopyFullPaths(Vec<String>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuEntry {
    Item {
        label: String,
        enabled: bool,
        danger: bool,
        cmd: MenuCmd,
    },
    Separator,
}

fn item(label: impl Into<String>, cmd: MenuCmd) -> MenuEntry {
    MenuEntry::Item {
        label: label.into(),
        enabled: true,
        danger: false,
        cmd,
    }
}

/// All files of `rows`, without duplicates, in row order.
pub fn row_paths(rows: &[Row]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for r in rows {
        for p in r.paths() {
            if !out.contains(&p) {
                out.push(p);
            }
        }
    }
    out
}

/// Splits paths of the unstaged section into tracked and untracked ones.
pub fn split_untracked(paths: &[String], items: &[FileItem]) -> (Vec<String>, Vec<String>) {
    paths.iter().cloned().partition(|p| {
        !items
            .iter()
            .any(|i| &i.path == p && i.state == FileState::Untracked)
    })
}

/// The stage/unstage command for `paths` of `section` (Space, Enter,
/// double-click, drag).
pub fn toggle_cmd(section: Section, paths: Vec<String>, items: &[FileItem]) -> MenuCmd {
    match section {
        Section::Unstaged => MenuCmd::Stage(paths),
        Section::Staged => MenuCmd::Unstage(with_rename_sources(&paths, items)),
        Section::Conflicts => MenuCmd::MarkResolved(paths),
    }
}

/// The menu of a section header (`items` are the section's files).
pub fn header_menu_entries(section: Section, items: &[FileItem]) -> Vec<MenuEntry> {
    let any = !items.is_empty();
    let entry = |label: &str, danger: bool, cmd: MenuCmd| MenuEntry::Item {
        label: label.into(),
        enabled: any,
        danger,
        cmd,
    };
    match section {
        Section::Unstaged => {
            let all: Vec<String> = items.iter().map(|i| i.path.clone()).collect();
            let (tracked, untracked) = split_untracked(&all, items);
            vec![
                entry("Stage All", false, MenuCmd::StageAll),
                MenuEntry::Separator,
                entry(
                    "Discard All Changes…",
                    true,
                    MenuCmd::Discard { tracked, untracked },
                ),
            ]
        }
        Section::Staged => vec![entry("Unstage All", false, MenuCmd::UnstageAll)],
        Section::Conflicts => {
            let all: Vec<String> = items.iter().map(|i| i.path.clone()).collect();
            vec![entry(
                "Mark All as Resolved",
                false,
                MenuCmd::MarkResolved(all),
            )]
        }
    }
}

/// The menu for right-clicking `rows` (the selection, or the clicked row)
/// of `section`; `items` are that section's files.
pub fn menu_entries(section: Section, rows: &[Row], items: &[FileItem]) -> Vec<MenuEntry> {
    let paths = row_paths(rows);
    if paths.is_empty() {
        return Vec::new();
    }
    let single_file: Option<&FileItem> = match rows {
        [r] => r.file(),
        _ => None,
    };
    let single_folder: Option<&str> = match rows {
        [
            Row {
                kind: RowKind::Folder { dir, .. },
                ..
            },
        ] => Some(dir.as_str()),
        _ => None,
    };
    let mut out = Vec::new();
    match section {
        Section::Unstaged => {
            out.push(item("Stage", MenuCmd::Stage(paths.clone())));
            let (tracked, untracked) = split_untracked(&paths, items);
            let label = if tracked.is_empty() {
                "Delete…"
            } else {
                "Discard Changes…"
            };
            out.push(MenuEntry::Item {
                label: label.into(),
                enabled: true,
                danger: true,
                cmd: MenuCmd::Discard { tracked, untracked },
            });
            let mut ignore = Vec::new();
            if let Some(f) = single_file.filter(|f| f.is_untracked()) {
                let name = f.name();
                ignore.push(item(
                    format!("Ignore “{name}”"),
                    MenuCmd::Ignore(ignore_pattern_for_path(&f.path), IgnoreTarget::Gitignore),
                ));
                if let Some(ext) = ignore_pattern_for_extension(&f.path) {
                    ignore.push(item(
                        format!("Ignore All “{ext}” Files"),
                        MenuCmd::Ignore(ext, IgnoreTarget::Gitignore),
                    ));
                }
                if !f.dir().is_empty() {
                    ignore.push(item(
                        format!("Ignore Folder “{}/”", f.dir()),
                        MenuCmd::Ignore(ignore_pattern_for_dir(f.dir()), IgnoreTarget::Gitignore),
                    ));
                }
                ignore.push(item(
                    format!("Exclude “{name}” Locally"),
                    MenuCmd::Ignore(ignore_pattern_for_path(&f.path), IgnoreTarget::InfoExclude),
                ));
            }
            if let Some(dir) = single_folder {
                ignore.push(item(
                    format!("Ignore Folder “{dir}/”"),
                    MenuCmd::Ignore(ignore_pattern_for_dir(dir), IgnoreTarget::Gitignore),
                ));
            }
            if !ignore.is_empty() {
                out.push(MenuEntry::Separator);
                out.extend(ignore);
            }
        }
        Section::Staged => {
            out.push(item(
                "Unstage",
                MenuCmd::Unstage(with_rename_sources(&paths, items)),
            ));
        }
        Section::Conflicts => {
            if let Some(f) = single_file {
                out.push(item("Resolve…", MenuCmd::Resolve(f.path.clone())));
            }
            out.push(item(
                "Mark as Resolved",
                MenuCmd::MarkResolved(paths.clone()),
            ));
        }
    }
    out.push(MenuEntry::Separator);
    if let Some(f) = single_file {
        let exists = f.state != FileState::Deleted;
        out.push(MenuEntry::Item {
            label: "Open in Editor".into(),
            enabled: exists,
            danger: false,
            cmd: MenuCmd::OpenInEditor(f.path.clone()),
        });
        out.push(MenuEntry::Item {
            label: "Open in External Editor".into(),
            enabled: exists,
            danger: false,
            cmd: MenuCmd::Open(f.path.clone()),
        });
        out.push(MenuEntry::Item {
            label: reveal_label().into(),
            enabled: exists,
            danger: false,
            cmd: MenuCmd::Reveal(f.path.clone()),
        });
    } else if let Some(dir) = single_folder {
        out.push(item(reveal_label(), MenuCmd::Reveal(dir.to_string())));
    }
    let copy_paths = match single_folder {
        Some(dir) => vec![dir.to_string()],
        None => paths.clone(),
    };
    let copy_label = if copy_paths.len() == 1 {
        "Copy Path".to_string()
    } else {
        format!("Copy {} Paths", copy_paths.len())
    };
    out.push(item(copy_label, MenuCmd::CopyPaths(copy_paths.clone())));
    out.push(item("Copy Full Path", MenuCmd::CopyFullPaths(copy_paths)));
    out
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::super::lists::{SortMode, ViewMode, build_rows};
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

    fn labels(entries: &[MenuEntry]) -> Vec<String> {
        entries
            .iter()
            .map(|e| match e {
                MenuEntry::Item { label, .. } => label.clone(),
                MenuEntry::Separator => "-".into(),
            })
            .collect()
    }

    fn cmd<'a>(entries: &'a [MenuEntry], label: &str) -> &'a MenuCmd {
        entries
            .iter()
            .find_map(|e| match e {
                MenuEntry::Item { label: l, cmd, .. } if l == label => Some(cmd),
                _ => None,
            })
            .unwrap()
    }

    #[test]
    fn header_menus() {
        let items = vec![
            f("a.txt", FileState::Modified),
            f("n.txt", FileState::Untracked),
        ];
        let m = header_menu_entries(Section::Unstaged, &items);
        assert_eq!(labels(&m), vec!["Stage All", "-", "Discard All Changes…"]);
        assert_eq!(
            cmd(&m, "Discard All Changes…"),
            &MenuCmd::Discard {
                tracked: vec!["a.txt".into()],
                untracked: vec!["n.txt".into()]
            }
        );
        match &header_menu_entries(Section::Staged, &[])[0] {
            MenuEntry::Item { enabled, cmd, .. } => {
                assert!(!enabled);
                assert_eq!(cmd, &MenuCmd::UnstageAll);
            }
            _ => panic!(),
        }
    }

    #[test]
    fn untracked_file_menu_offers_ignore_rules() {
        let items = vec![f("logs/app.log", FileState::Untracked)];
        let rows = build_rows(
            Section::Unstaged,
            &items,
            SortMode::Path,
            ViewMode::List,
            &HashSet::new(),
        );
        let m = menu_entries(Section::Unstaged, &rows, &items);
        let l = labels(&m);
        assert_eq!(l[0], "Stage");
        assert_eq!(l[1], "Delete…");
        assert!(l.contains(&"Ignore “app.log”".to_string()));
        assert!(l.contains(&"Ignore All “*.log” Files".to_string()));
        assert!(l.contains(&"Ignore Folder “logs/”".to_string()));
        assert_eq!(
            cmd(&m, "Exclude “app.log” Locally"),
            &MenuCmd::Ignore("/logs/app.log".into(), IgnoreTarget::InfoExclude)
        );
        assert_eq!(
            cmd(&m, "Delete…"),
            &MenuCmd::Discard {
                tracked: vec![],
                untracked: vec!["logs/app.log".into()]
            }
        );
    }

    #[test]
    fn mixed_selection_discards_and_has_no_ignore() {
        let items = vec![
            f("a.txt", FileState::Modified),
            f("b.txt", FileState::Untracked),
        ];
        let rows = build_rows(
            Section::Unstaged,
            &items,
            SortMode::Path,
            ViewMode::List,
            &HashSet::new(),
        );
        let m = menu_entries(Section::Unstaged, &rows, &items);
        assert!(labels(&m).iter().all(|l| !l.starts_with("Ignore")));
        assert_eq!(
            cmd(&m, "Discard Changes…"),
            &MenuCmd::Discard {
                tracked: vec!["a.txt".into()],
                untracked: vec!["b.txt".into()]
            }
        );
        assert_eq!(
            cmd(&m, "Copy 2 Paths"),
            &MenuCmd::CopyPaths(vec!["a.txt".into(), "b.txt".into()])
        );
        assert!(!labels(&m).contains(&"Open in External Editor".to_string()));
    }

    #[test]
    fn staged_and_conflict_menus() {
        let mut r = f("new.rs", FileState::Renamed);
        r.orig_path = Some("old.rs".into());
        let items = vec![r];
        let rows = build_rows(
            Section::Staged,
            &items,
            SortMode::Path,
            ViewMode::List,
            &HashSet::new(),
        );
        let m = menu_entries(Section::Staged, &rows, &items);
        assert_eq!(
            cmd(&m, "Unstage"),
            &MenuCmd::Unstage(vec!["new.rs".into(), "old.rs".into()])
        );
        assert_eq!(
            toggle_cmd(Section::Staged, vec!["new.rs".into()], &items),
            MenuCmd::Unstage(vec!["new.rs".into(), "old.rs".into()])
        );

        let items = vec![f("c.txt", FileState::Modified)];
        let rows = build_rows(
            Section::Conflicts,
            &items,
            SortMode::Path,
            ViewMode::List,
            &HashSet::new(),
        );
        let m = menu_entries(Section::Conflicts, &rows, &items);
        assert_eq!(cmd(&m, "Resolve…"), &MenuCmd::Resolve("c.txt".into()));
        assert_eq!(
            cmd(&m, "Mark as Resolved"),
            &MenuCmd::MarkResolved(vec!["c.txt".into()])
        );
    }

    #[test]
    fn deleted_file_cannot_be_opened_and_folders_expand() {
        let items = vec![
            f("src/gone.rs", FileState::Deleted),
            f("src/x.rs", FileState::Modified),
        ];
        let rows = build_rows(
            Section::Unstaged,
            &items,
            SortMode::Path,
            ViewMode::Tree,
            &HashSet::new(),
        );
        // rows[0] is the folder, rows[1] gone.rs.
        let m = menu_entries(Section::Unstaged, &rows[1..2], &items);
        match m.iter().find(
            |e| matches!(e, MenuEntry::Item { label, .. } if label == "Open in External Editor"),
        ) {
            Some(MenuEntry::Item { enabled, .. }) => assert!(!enabled),
            _ => panic!("missing open item"),
        }
        let m = menu_entries(Section::Unstaged, &rows[0..1], &items);
        assert_eq!(
            cmd(&m, "Stage"),
            &MenuCmd::Stage(vec!["src/gone.rs".into(), "src/x.rs".into()])
        );
        assert_eq!(
            cmd(&m, "Copy Path"),
            &MenuCmd::CopyPaths(vec!["src".into()])
        );
        assert!(labels(&m).contains(&"Ignore Folder “src/”".to_string()));
    }
}
