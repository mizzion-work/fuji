//! The repository and branch pickers at the left end of the toolbar, and
//! the Pull options menu next to the Pull button.
//!
//! * Repository picker: the current repository (folder name) with a list of
//!   its worktrees, the recently opened repositories and Open / Open Folder /
//!   Clone. Picking a repository emits `RepoEvent::OpenRepository`, which the
//!   workspace turns into a new tab (or focuses the tab that has it open).
//! * Branch picker: the checked-out branch with a list of local branches,
//!   then each remote's; picking a local one checks it out
//!   (`branch_ops::checkout_branch`, undoable), a remote one checks out a
//!   local branch tracking it (`branch_ops::checkout_remote`).
//!
//! Both lists have a filter field on top ([`crate::picker_list`]).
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
use gpui_kit::component::popover::Popover;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, Sizable as _, h_flex};
use gpui_kit::{
    Action, App, AppContext as _, Context, Entity, FocusHandle, Focusable as _, Global,
    IntoElement, ParentElement as _, Styled as _, Window, div, px,
};

use crate::actions::*;
use crate::icons::IconName;
use crate::picker_list::{OnPick, PickerItem, PickerList};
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

/// Most recent repositories listed in the picker (it scrolls and filters).
const MAX_RECENT: usize = 40;

fn chevron(cx: &App) -> Icon {
    Icon::new(IconName::ChevronDown)
        .size(px(12.))
        .text_color(cx.theme().muted_foreground)
}

/// A picker button: icon, text that shortens when space runs out, chevron.
fn picker_button(id: &'static str, icon: IconName, text: String, max_w: f32, cx: &App) -> Button {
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

/// Which toolbar picker is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickerKind {
    Repository,
    Branch,
}

/// Wraps a picker button in a popover showing the filterable list while
/// `view` has that picker open.
fn picker_popover(
    kind: PickerKind,
    trigger: Button,
    view: &RepoView,
    cx: &mut Context<RepoView>,
) -> impl IntoElement {
    let list = view.open_picker(kind);
    let weak = cx.entity().downgrade();
    let id = match kind {
        PickerKind::Repository => "tb-repo-popover",
        PickerKind::Branch => "tb-branch-popover",
    };
    Popover::new(id)
        .trigger(trigger)
        .open(list.is_some())
        .on_open_change(move |open, window, cx| {
            let open = *open;
            weak.update(cx, |v, cx| {
                if open {
                    v.show_picker(kind, window, cx);
                } else {
                    v.hide_picker(kind, window, cx);
                }
            })
            .ok();
        })
        .p_0()
        .content(move |_, _, _| div().children(list.clone()))
}

/// The filterable list for `kind`, built from `view`'s current state.
pub fn build_list(
    kind: PickerKind,
    view: &RepoView,
    close: OnPick,
    window: &mut Window,
    cx: &mut Context<RepoView>,
) -> Entity<PickerList> {
    let (placeholder, items, width) = match kind {
        PickerKind::Repository => ("Filter repositories", repo_items(view, cx), 360.),
        PickerKind::Branch => ("Filter branches", branch_items(view, cx), 340.),
    };
    cx.new(|cx| PickerList::new(placeholder, items, width, close, window, cx))
}

/// Dispatches `action` to the repository tab (after the picker closed).
fn command(
    focus: &FocusHandle,
    label: &'static str,
    icon: IconName,
    action: Box<dyn Action>,
) -> PickerItem {
    let focus = focus.clone();
    PickerItem::new("", icon, label, move |window, cx| {
        window.focus(&focus, cx);
        window.dispatch_action(action.boxed_clone(), cx);
    })
    .command()
}

fn repo_items(view: &RepoView, cx: &mut Context<RepoView>) -> Vec<PickerItem> {
    let model = view.model();
    let current = model.repo.workdir.clone();
    let worktrees: Vec<PathBuf> = model.worktrees.iter().map(|w| w.path.clone()).collect();
    let recent = recent_repos(cx);
    let (wts, recent) = repo_entries(
        &current,
        &worktrees,
        &recent,
        home_dir().as_deref(),
        MAX_RECENT,
    );
    let weak = cx.entity().downgrade();
    let focus = view.focus_handle(cx);
    let item = |section: &'static str, icon: IconName, e: RepoEntry| {
        let weak = weak.clone();
        let path = e.path.clone();
        let current = e.current;
        PickerItem::new(section, icon, e.label, move |_, cx| {
            if !current {
                weak.update(cx, |v, cx| v.open_repository(path.clone(), cx))
                    .ok();
            }
        })
        .detail(e.detail)
        .current(e.current)
    };
    let mut items: Vec<PickerItem> = Vec::new();
    items.extend(
        wts.into_iter()
            .map(|e| item("Worktrees", IconName::GitFork, e)),
    );
    if items.is_empty() {
        // Without worktrees the open repository still heads the list.
        items.push(item(
            "This Repository",
            IconName::FolderGit2,
            entry(&current, &current, home_dir().as_deref()),
        ));
    }
    items.extend(
        recent
            .into_iter()
            .map(|e| item("Recent", IconName::FolderGit2, e)),
    );
    items.push(command(
        &focus,
        "Open Repository…",
        IconName::FolderOpen,
        OpenRepository.boxed_clone(),
    ));
    items.push(command(
        &focus,
        "Open Folder of Repositories…",
        IconName::FolderOpen,
        OpenFolder.boxed_clone(),
    ));
    items.push(command(
        &focus,
        "Clone Repository…",
        IconName::CloudDownload,
        CloneRepository.boxed_clone(),
    ));
    items
}

fn branch_items(view: &RepoView, cx: &mut Context<RepoView>) -> Vec<PickerItem> {
    let refs = view.model().refs.as_ref();
    let busy = !view.running_ops().is_empty();
    let weak = cx.entity().downgrade();
    let focus = view.focus_handle(cx);
    let mut items: Vec<PickerItem> = Vec::new();
    if let Some(refs) = refs {
        for b in &refs.branches {
            let weak = weak.clone();
            let target = b.name.clone();
            let current = b.is_head;
            items.push(
                PickerItem::new(
                    "Local",
                    IconName::GitBranch,
                    b.name.clone(),
                    move |window, cx| {
                        if current {
                            return;
                        }
                        let target = target.clone();
                        weak.update(cx, |v, cx| {
                            crate::branch_ops::checkout_branch(v, target, window, cx)
                        })
                        .ok();
                    },
                )
                .current(current)
                .disabled(busy && !current),
            );
        }
        for remote in &refs.remotes {
            for rb in &remote.branches {
                let weak = weak.clone();
                let short = format!("{}/{}", rb.remote, rb.name);
                let target = short.clone();
                items.push(
                    PickerItem::new("Remote", IconName::Cloud, short, move |window, cx| {
                        let target = target.clone();
                        weak.update(cx, |v, cx| {
                            crate::branch_ops::checkout_remote(v, target, window, cx)
                        })
                        .ok();
                    })
                    .disabled(busy),
                );
            }
        }
    }
    items.push(command(
        &focus,
        "New Branch…",
        IconName::GitBranchPlus,
        NewBranch.boxed_clone(),
    ));
    items
}

/// The repository picker.
pub fn repo_picker(
    view: &RepoView,
    _focus: &FocusHandle,
    wide: bool,
    cx: &mut Context<RepoView>,
) -> impl IntoElement {
    let current = view.model().repo.workdir.clone();
    let icon = if view.model().repo.is_linked_worktree() {
        IconName::GitFork
    } else {
        IconName::FolderGit2
    };
    let max_w = if wide { 160. } else { 96. };
    let button = picker_button("tb-repo", icon, folder_name(&current), max_w, cx)
        .tooltip(tilde(&current, home_dir().as_deref()));
    picker_popover(PickerKind::Repository, button, view, cx)
}

/// The branch picker: check out a local branch, or a remote one (which
/// makes a local branch tracking it).
pub fn branch_picker(
    view: &RepoView,
    _focus: &FocusHandle,
    _busy: bool,
    wide: bool,
    cx: &mut Context<RepoView>,
) -> impl IntoElement {
    let refs = view.model().refs.as_ref();
    let label = branch_label(refs.map(|r| &r.head));
    let loaded = refs.is_some();
    let max_w = if wide { 180. } else { 110. };
    let button = picker_button("tb-branch-pick", IconName::GitBranch, label, max_w, cx)
        .disabled(!loaded)
        .tooltip("Switch branch");
    picker_popover(PickerKind::Branch, button, view, cx)
}

/// The chevron next to Pull: fetch and the pull modes.
pub fn pull_menu(
    focus: &FocusHandle,
    can_fetch: bool,
    can_pull: bool,
    cx: &mut Context<RepoView>,
) -> impl IntoElement {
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
