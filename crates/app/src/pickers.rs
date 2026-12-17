//! The repository and branch pickers at the left end of the toolbar, and
//! the Pull options menu next to the Pull button.
//!
//! * Repository picker: the current repository (folder name) with a menu of
//!   its worktrees, the recently opened repositories and Open / Open Folder /
//!   Clone. Picking a repository emits `RepoEvent::OpenRepository`, which the
//!   workspace turns into a new tab (or focuses the tab that has it open).
//! * Branch picker: the checked-out branch with a menu of local branches;
//!   picking one checks it out (`branch_ops::checkout_branch`, undoable).
//! * Pull menu: Fetch, Pull (as configured), Pull with Rebase / Merge, and
//!   Fast-forward Only.
//!
//! The menu contents come from plain functions (unit tested); the recent
//! list reaches the toolbar through the [`RecentRepos`] global, kept by the
//! workspace.

use std::path::{Path, PathBuf};

use git_core::remote::PullMode;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, Sizable as _, h_flex};
use gpui_kit::{
    Action, App, Context, FocusHandle, Global, IntoElement, ParentElement as _, Styled as _,
    WeakEntity, div, px,
};

use crate::actions::*;
use crate::icons::IconName;
use crate::repo_view::RepoView;

/// Recently opened repositories, newest first (set by the workspace).
#[derive(Debug, Clone, Default)]
pub struct RecentRepos(pub Vec<PathBuf>);

impl Global for RecentRepos {}

/// Recently opened repositories, or none before the workspace set them.
pub fn recent_repos(cx: &App) -> Vec<PathBuf> {
    cx.try_global::<RecentRepos>()
        .map(|r| r.0.clone())
        .unwrap_or_default()
}

/// One repository in the picker's menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoEntry {
    pub path: PathBuf,
    pub label: String,
    /// Where it lives (`~/work/fuji`), to tell same-named folders apart.
    pub detail: String,
    /// The repository this tab shows.
    pub current: bool,
}

/// The folder name of `path` (`fuji` for `/x/fuji`).
pub fn folder_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

/// `path` with the home directory shown as `~`.
pub fn tilde(path: &Path, home: Option<&Path>) -> String {
    if let Some(home) = home
        && let Ok(rest) = path.strip_prefix(home)
    {
        if rest.as_os_str().is_empty() {
            return "~".into();
        }
        return format!("~/{}", rest.display());
    }
    path.display().to_string()
}

pub fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from)
}

fn entry(path: &Path, current: &Path, home: Option<&Path>) -> RepoEntry {
    RepoEntry {
        path: path.to_path_buf(),
        label: folder_name(path),
        detail: tilde(path.parent().unwrap_or(path), home),
        current: path == current,
    }
}

/// The picker's two lists: this repository's worktrees (when it has linked
/// ones) and the recent repositories, without repeats.
pub fn repo_entries(
    current: &Path,
    worktrees: &[PathBuf],
    recent: &[PathBuf],
    home: Option<&Path>,
    max_recent: usize,
) -> (Vec<RepoEntry>, Vec<RepoEntry>) {
    let wts: Vec<RepoEntry> = if worktrees.len() > 1 {
        worktrees.iter().map(|p| entry(p, current, home)).collect()
    } else {
        Vec::new()
    };
    let recent: Vec<RepoEntry> = recent
        .iter()
        .filter(|p| p.as_path() != current && !worktrees.contains(p))
        .take(max_recent)
        .map(|p| entry(p, current, home))
        .collect();
    (wts, recent)
}

/// The branch picker's text: the branch, `detached @abc1234` or `—`.
pub fn branch_label(head: Option<&git_core::refs::HeadState>) -> String {
    use git_core::refs::HeadState;
    match head {
        Some(HeadState::Branch(b)) | Some(HeadState::Unborn(b)) => b.clone(),
        Some(HeadState::Detached(oid)) => format!("detached @{}", &oid.0[..oid.0.len().min(7)]),
        None => "—".into(),
    }
}

/// The Pull menu: label, mode (`None` = as configured) for every pull entry.
pub const PULL_MODES: [(&str, Option<PullMode>); 4] = [
    ("Pull", None),
    ("Pull with Rebase", Some(PullMode::Rebase)),
    ("Pull with Merge", Some(PullMode::Merge)),
    ("Pull Fast-forward Only", Some(PullMode::FfOnly)),
];

/// Most recent repositories listed in the picker.
const MAX_RECENT: usize = 12;

fn chevron(cx: &App) -> Icon {
    Icon::new(IconName::ChevronDown)
        .size(px(12.))
        .text_color(cx.theme().muted_foreground)
}

/// A picker button: icon, text that shortens when space runs out, chevron.
fn picker_button(
    id: &'static str,
    icon: IconName,
    text: String,
    max_w: f32,
    cx: &App,
) -> Button {
    let muted = cx.theme().muted_foreground;
    Button::new(id).ghost().small().child(
        h_flex()
            .gap_1()
            .items_center()
            .child(Icon::new(icon).size(px(14.)).text_color(muted))
            .child(
                div()
                    .max_w(px(max_w))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .font_weight(gpui_kit::FontWeight::MEDIUM)
                    .child(text),
            )
            .child(chevron(cx)),
    )
}

fn open_item(view: &WeakEntity<RepoView>, e: RepoEntry) -> PopupMenuItem {
    let view = view.clone();
    let path = e.path.clone();
    PopupMenuItem::new(format!("{}  ·  {}", e.label, e.detail))
        .checked(e.current)
        .on_click(move |_, _, cx| {
            if !e.current {
                view.update(cx, |v, cx| v.open_repository(path.clone(), cx))
                    .ok();
            }
        })
}

/// The repository picker.
pub fn repo_picker(view: &RepoView, focus: &FocusHandle, cx: &mut Context<RepoView>) -> impl IntoElement {
    let model = view.model();
    let current = model.repo.workdir.clone();
    let worktrees: Vec<PathBuf> = model.worktrees.iter().map(|w| w.path.clone()).collect();
    let recent = recent_repos(cx);
    let (wts, recent) = repo_entries(&current, &worktrees, &recent, home_dir().as_deref(), MAX_RECENT);
    let icon = if model.repo.is_linked_worktree() {
        IconName::GitFork
    } else {
        IconName::FolderGit2
    };
    let weak = cx.entity().downgrade();
    let focus = focus.clone();
    picker_button("tb-repo", icon, folder_name(&current), 160., cx)
        .tooltip(tilde(&current, home_dir().as_deref()))
        .dropdown_menu(move |menu: PopupMenu, _, _| {
            let mut menu = menu.max_h(px(460.)).scrollable(true).action_context(focus.clone());
            if !wts.is_empty() {
                menu = menu.label("Worktrees");
                for e in wts.clone() {
                    menu = menu.item(open_item(&weak, e));
                }
                menu = menu.separator();
            }
            if !recent.is_empty() {
                menu = menu.label("Recent");
                for e in recent.clone() {
                    menu = menu.item(open_item(&weak, e));
                }
                menu = menu.separator();
            }
            menu.menu("Open Repository…", OpenRepository.boxed_clone())
                .menu("Open Folder of Repositories…", OpenFolder.boxed_clone())
                .menu("Clone Repository…", CloneRepository.boxed_clone())
        })
}

/// The branch picker: check out a local branch.
pub fn branch_picker(view: &RepoView, focus: &FocusHandle, busy: bool, cx: &mut Context<RepoView>) -> impl IntoElement {
    let refs = view.model().refs.as_ref();
    let label = branch_label(refs.map(|r| &r.head));
    let current = refs.and_then(|r| r.head.branch()).map(str::to_string);
    let branches: Vec<String> = refs
        .map(|r| r.branches.iter().map(|b| b.name.clone()).collect())
        .unwrap_or_default();
    let loaded = refs.is_some();
    let weak = cx.entity().downgrade();
    let focus = focus.clone();
    picker_button("tb-branch-pick", IconName::GitBranch, label, 180., cx)
        .disabled(!loaded)
        .tooltip("Switch branch")
        .dropdown_menu(move |menu: PopupMenu, _, _| {
            let mut menu = menu
                .max_h(px(460.))
                .scrollable(true)
                .action_context(focus.clone())
                .menu("New Branch…", NewBranch.boxed_clone())
                .separator()
                .label("Local branches");
            for name in branches.clone() {
                let is_current = current.as_deref() == Some(name.as_str());
                let weak = weak.clone();
                let target = name.clone();
                menu = menu.item(
                    PopupMenuItem::new(name)
                        .checked(is_current)
                        .disabled(busy && !is_current)
                        .on_click(move |_, window, cx| {
                            if is_current {
                                return;
                            }
                            let target = target.clone();
                            weak.update(cx, |v, cx| {
                                crate::branch_ops::checkout_branch(v, target, window, cx)
                            })
                            .ok();
                        }),
                );
            }
            menu
        })
}

/// The chevron next to Pull: fetch and the pull modes.
pub fn pull_menu(focus: &FocusHandle, can_fetch: bool, can_pull: bool, cx: &mut Context<RepoView>) -> impl IntoElement {
    let weak = cx.entity().downgrade();
    let focus = focus.clone();
    Button::new("tb-pull-menu")
        .ghost()
        .xsmall()
        .icon(chevron(cx))
        .disabled(!can_fetch && !can_pull)
        .tooltip("Pull options")
        .dropdown_menu(move |menu: PopupMenu, _, _| {
            let mut menu = menu
                .action_context(focus.clone())
                .menu_with_disabled("Fetch All Remotes", Fetch.boxed_clone(), !can_fetch)
                .separator();
            for (label, mode) in PULL_MODES {
                let weak = weak.clone();
                menu = menu.item(PopupMenuItem::new(label).disabled(!can_pull).on_click(
                    move |_, window, cx| {
                        weak.update(cx, |v, cx| v.pull_with(mode, window, cx)).ok();
                    },
                ));
            }
            menu
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use git_core::Oid;
    use git_core::refs::HeadState;

    fn p(s: &str) -> PathBuf {
        PathBuf::from(s)
    }

    #[test]
    fn tilde_and_names() {
        let home = p("/Users/mee");
        assert_eq!(tilde(&p("/Users/mee/work/x"), Some(&home)), "~/work/x");
        assert_eq!(tilde(&home, Some(&home)), "~");
        assert_eq!(tilde(&p("/opt/x"), Some(&home)), "/opt/x");
        assert_eq!(tilde(&p("/Users/meeko/x"), Some(&home)), "/Users/meeko/x");
        assert_eq!(folder_name(&p("/a/fuji")), "fuji");
    }

    #[test]
    fn entries_skip_current_and_worktrees() {
        let home = p("/h");
        let cur = p("/h/w/app");
        let recent = vec![p("/h/w/app"), p("/h/w/lib"), p("/h/w/app-wt"), p("/h/o/x")];
        // No linked worktrees: no worktree list, recent without current.
        let (wts, rec) = repo_entries(&cur, &[cur.clone()], &recent, Some(&home), 10);
        assert!(wts.is_empty());
        assert_eq!(
            rec.iter().map(|e| e.label.as_str()).collect::<Vec<_>>(),
            ["lib", "app-wt", "x"]
        );
        assert_eq!(rec[0].detail, "~/w");
        // With a linked worktree: listed once, under worktrees.
        let worktrees = vec![cur.clone(), p("/h/w/app-wt")];
        let (wts, rec) = repo_entries(&cur, &worktrees, &recent, Some(&home), 1);
        assert_eq!(wts.len(), 2);
        assert!(wts[0].current && !wts[1].current);
        assert_eq!(rec.len(), 1, "capped");
        assert_eq!(rec[0].label, "lib");
    }

    #[test]
    fn branch_labels() {
        assert_eq!(branch_label(Some(&HeadState::Branch("main".into()))), "main");
        assert_eq!(branch_label(Some(&HeadState::Unborn("dev".into()))), "dev");
        assert_eq!(
            branch_label(Some(&HeadState::Detached(Oid("abcdef1234".into())))),
            "detached @abcdef1"
        );
        assert_eq!(branch_label(None), "—");
    }
}
