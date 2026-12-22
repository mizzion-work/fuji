//! Icons fuji uses beyond gpui-kit's default component set.
//!
//! `gpui_kit::assets::Assets` embeds only ~100 component icons. The git
//! icons below are selected from the bundled Lucide catalog (ISC licence) at
//! compile time; [`AppAssets`] serves them and falls back to `Assets`.
//!
//! Use with `gpui_kit::component::Icon::new(IconName::GitBranch)`. Every
//! icon used in the app must be listed in [`FujiIcons`], or it renders blank.

use std::borrow::Cow;

use gpui_kit::{AssetSource, Result, SharedString};

#[allow(unused_imports)] // used by the pane modules
pub use gpui_kit::assets::IconName;

gpui_kit::assets::icon_assets!(
    pub FujiIcons,
    [
        Archive,
        ArchiveRestore,
        ArrowDownToLine,
        ArrowUpDown,
        ArrowUpFromLine,
        Bot,
        Cherry,
        CircleDashed,
        CircleDot,
        Clock,
        ClockArrowLeft,
        Cloud,
        CloudDownload,
        CloudUpload,
        Columns2,
        Command,
        FileClock,
        FileCode,
        FileCog,
        FileDiff,
        FileImage,
        Files,
        FolderGit2,
        GitBranch,
        GitBranchPlus,
        GitCommitHorizontal,
        GitCommitVertical,
        GitCompare,
        GitFork,
        GitGraph,
        GitMerge,
        GitMergeConflict,
        GitPullRequest,
        GitPullRequestArrow,
        GitPullRequestClosed,
        GitPullRequestDraft,
        Hash,
        KeyRound,
        Layers,
        List,
        ListOrdered,
        PanelBottom,
        LocateFixed,
        PanelBottomClose,
        PanelLeft,
        PanelRight,
        ListTree,
        MessageSquare,
        Monitor,
        Package,
        RotateCcw,
        Rows2,
        ScrollText,
        Space,
        Sparkles,
        Tag,
        Tags,
        Terminal,
        TextWrap,
        UserRound,
        Combine,
        Pencil,
        FileX,
        GripVertical,
        Pause,
        Merge,
        Trash,
        // Settings
        SlidersHorizontal,
        Blocks,
        Bell,
        Smartphone,
        Plus,
        X,
        // Git LFS
        Lock,
        // Expanded and popped-out diffs
        Maximize2,
        Minimize2,
        PictureInPicture2,
        // Containers
        Container,
        Play,
        Square,
        RotateCw,
        Link,
        Unlink,
        // Review comments for agents
        Send,
        // CI runs
        Workflow,
    ]
);

/// fuji's asset source: [`FujiIcons`] first, then gpui-kit's defaults.
pub struct AppAssets;

impl AssetSource for AppAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if let Some(bytes) = FujiIcons.load(path)? {
            return Ok(Some(bytes));
        }
        gpui_kit::assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut paths = gpui_kit::assets::Assets.list(path)?;
        paths.extend(FujiIcons.list(path)?);
        paths.sort();
        paths.dedup();
        Ok(paths)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn git_icons_resolve() {
        for name in [
            IconName::GitBranch,
            IconName::CloudDownload,
            IconName::Archive,
        ] {
            let path = gpui_kit::component::IconNamed::path(name);
            assert!(AppAssets.load(&path).unwrap().is_some(), "{path}");
        }
        // Defaults still come through.
        let search = gpui_kit::component::IconNamed::path(IconName::Search);
        assert!(AppAssets.load(&search).unwrap().is_some());
    }
}
