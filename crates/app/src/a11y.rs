//! Keyboard and screen reader support that spans panes: F6 pane cycling and
//! spoken results of git operations (a live region that VoiceOver, Narrator
//! and Orca read when its text changes).

use gpui_kit::{
    App, Global, InteractiveElement as _, IntoElement, SharedString,
    StatefulInteractiveElement as _, Styled as _, div, px,
};

/// One of a repository window's panes, in F6 order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pane {
    Sidebar,
    Center,
    Detail,
    Terminal,
}

/// The pane F6 (⇧F6 when `back`) moves to. `open` lists the panes on
/// screen, in order; `current` is the one holding focus. From outside every
/// pane, F6 starts at the first and ⇧F6 at the last.
pub fn cycle(open: &[Pane], current: Option<Pane>, back: bool) -> Option<Pane> {
    if open.is_empty() {
        return None;
    }
    let n = open.len();
    let next = match current.and_then(|c| open.iter().position(|p| *p == c)) {
        Some(i) if back => (i + n - 1) % n,
        Some(i) => (i + 1) % n,
        None if back => n - 1,
        None => 0,
    };
    Some(open[next])
}

/// The words read out when a git operation ends.
pub fn op_announcement(label: &str, error: Option<&str>) -> String {
    match error {
        None => format!("{label}: done"),
        Some(e) => {
            // The first line carries the message; the rest is git's detail.
            let first = e
                .lines()
                .find(|l| !l.trim().is_empty())
                .unwrap_or("")
                .trim();
            if first.is_empty() {
                format!("{label} failed")
            } else {
                format!("{label} failed: {first}")
            }
        }
    }
}

/// The latest announcement, read by every window's live region.
#[derive(Default)]
struct Announcer {
    text: SharedString,
    /// Flips on every announcement so the same words twice still change
    /// the region (screen readers only speak a change).
    flip: bool,
}

impl Global for Announcer {}

/// Has screen readers speak `text` (politely, after what they're saying).
pub fn announce(text: impl Into<SharedString>, cx: &mut App) {
    let a = cx.default_global::<Announcer>();
    a.text = text.into();
    a.flip = !a.flip;
    cx.refresh_windows();
}

/// The live region: an invisible status node whose name is the latest
/// announcement. Render one per window.
pub fn live_region(cx: &App) -> impl IntoElement {
    let (text, flip) = cx
        .try_global::<Announcer>()
        .map(|a| (a.text.clone(), a.flip))
        .unwrap_or_default();
    // A trailing space on every other announcement: a change for the
    // screen reader, nothing extra to hear.
    let name: SharedString = if flip {
        text
    } else {
        format!("{text} ").into()
    };
    div()
        .id("a11y-live")
        .role(gpui_kit::Role::Status)
        .aria_label(name)
        .a11y_synthetic_children(|b| {
            b.parent_node().set_live(gpui_kit::accesskit::Live::Polite);
        })
        .absolute()
        .size(px(1.))
        .overflow_hidden()
}

#[cfg(test)]
mod tests {
    use super::*;
    use Pane::*;

    #[test]
    fn f6_cycles_open_panes_both_ways() {
        let open = [Sidebar, Center, Detail, Terminal];
        assert_eq!(cycle(&open, Some(Sidebar), false), Some(Center));
        assert_eq!(cycle(&open, Some(Terminal), false), Some(Sidebar));
        assert_eq!(cycle(&open, Some(Sidebar), true), Some(Terminal));
        assert_eq!(cycle(&open, None, false), Some(Sidebar));
        assert_eq!(cycle(&open, None, true), Some(Terminal));
        // A hidden pane is skipped; focus in it counts as outside.
        assert_eq!(cycle(&[Center, Detail], Some(Sidebar), false), Some(Center));
        assert_eq!(cycle(&[Center], Some(Center), false), Some(Center));
        assert_eq!(cycle(&[], None, false), None);
    }

    #[test]
    fn announcements_are_short() {
        assert_eq!(op_announcement("Push main", None), "Push main: done");
        assert_eq!(
            op_announcement("Pull", Some("\nfatal: no upstream\nhint: set one")),
            "Pull failed: fatal: no upstream"
        );
        assert_eq!(op_announcement("Fetch", Some("  ")), "Fetch failed");
    }
}
