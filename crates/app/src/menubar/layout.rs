//! Pure logic of the menu bar popover: where it opens, what its texts say,
//! which buttons are live, which ref chips a row gets. No GPUI types, so
//! `macos.rs` can share [`Anchor`] and everything here is unit-tested.

use git_core::log::{RefKind, RefLabel};
use git_core::refs::{AheadBehind, HeadState, LocalBranch};

/// Where the menu bar icon is, in the coordinates GPUI uses for a window's
/// origin: points from the top-left corner of the display, y down.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Anchor {
    /// `CGDirectDisplayID` of the screen with the icon (GPUI's `DisplayId`).
    pub display_id: u32,
    /// Left edge of the icon.
    pub x: f64,
    /// Bottom edge of the icon (the top of the area under the menu bar).
    pub y: f64,
    /// Width of the icon.
    pub width: f64,
    /// Width of the display.
    pub screen_width: f64,
}

/// AppKit frames (global, y up from the bottom of the main screen) to an
/// [`Anchor`] (local to the screen, y down from its top). `icon` is
/// `(x, y, width)` of the icon's window, `screen` is `(x, y, w, h)`.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn anchor_from_frames(
    display_id: u32,
    (x, y, width): (f64, f64, f64),
    (sx, sy, sw, sh): (f64, f64, f64, f64),
) -> Anchor {
    Anchor {
        display_id,
        x: x - sx,
        y: (sy + sh) - y,
        width,
        screen_width: sw,
    }
}

/// Width of the popover window.
pub const WIDTH: f32 = 360.;
/// Gap between the menu bar and the popover, and the popover and the
/// screen edge.
pub const MARGIN: f32 = 6.;
/// Commit rows shown under the WIP row.
pub const COMMIT_ROWS: usize = 9;
/// Height of a graph row in the popover.
pub const ROW_H: f32 = 28.;
/// Header + branch card + footer + paddings.
const CHROME_H: f32 = 64. + 74. + 54. + 18.;

/// Top-left of the popover: centred under the icon, kept on the screen.
pub fn popover_origin(anchor: &Anchor) -> (f32, f32) {
    let w = WIDTH as f64;
    let m = MARGIN as f64;
    let centred = anchor.x + anchor.width / 2.0 - w / 2.0;
    let max_x = (anchor.screen_width - w - m).max(m);
    let x = centred.clamp(m, max_x);
    (x as f32, (anchor.y + m) as f32)
}

/// Popover height for `rows` graph rows (WIP + commits), at least one row
/// tall so an empty repository still has room for its message.
pub fn popover_height(rows: usize) -> f32 {
    CHROME_H + ROW_H * rows.max(2) as f32
}

/// "1 file", "3 files" (like the graph's working copy row).
pub fn files_label(n: usize) -> String {
    if n == 1 {
        "1 file".into()
    } else {
        format!("{n} files")
    }
}

/// Compact age for a row: "now", "5m", "3h", "4d", "2w", "5mo", "2y".
/// Rounded down like the rest of the app.
pub fn compact_age(now: i64, then: i64) -> String {
    let d = (now - then).max(0);
    let min = d / 60;
    let hours = min / 60;
    let days = hours / 24;
    if min < 1 {
        "now".into()
    } else if hours < 1 {
        format!("{min}m")
    } else if days < 1 {
        format!("{hours}h")
    } else if days < 14 {
        format!("{days}d")
    } else if days < 60 {
        format!("{}w", days / 7)
    } else if days < 365 {
        format!("{}mo", days / 30)
    } else {
        format!("{}y", days / 365)
    }
}

/// The checked-out branch as the branch card shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchCard {
    /// Branch name, or "HEAD" when detached.
    pub name: String,
    /// "origin/main", "no upstream", "upstream gone", "detached at abc1234".
    pub upstream: String,
    /// Counts when there is a live upstream.
    pub counts: Option<AheadBehind>,
}

impl BranchCard {
    /// The card for `head`, with `branch` the local branch HEAD is on.
    pub fn new(head: &HeadState, branch: Option<&LocalBranch>) -> Self {
        match head {
            HeadState::Detached(oid) => Self {
                name: "HEAD".into(),
                upstream: format!("detached at {}", oid.short()),
                counts: None,
            },
            HeadState::Unborn(name) => Self {
                name: name.clone(),
                upstream: "no commits yet".into(),
                counts: None,
            },
            HeadState::Branch(name) => {
                let Some(b) = branch else {
                    return Self {
                        name: name.clone(),
                        upstream: "no upstream".into(),
                        counts: None,
                    };
                };
                match (&b.upstream, b.upstream_gone, b.ahead_behind) {
                    (None, _, _) => Self {
                        name: name.clone(),
                        upstream: "no upstream".into(),
                        counts: None,
                    },
                    (Some(u), true, _) => Self {
                        name: name.clone(),
                        upstream: format!("{} (gone)", u.short_name),
                        counts: None,
                    },
                    (Some(u), false, ab) => Self {
                        name: name.clone(),
                        upstream: u.short_name.clone(),
                        counts: Some(ab.unwrap_or_default()),
                    },
                }
            }
        }
    }
}

/// A ref chip on a commit row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Chip {
    /// A local branch; `current` when checked out.
    Branch {
        name: String,
        current: bool,
    },
    Remote(String),
    Tag(String),
    /// "+2": chips that didn't fit.
    More(usize),
}

/// At most `max` chips for a commit's refs: the checked-out branch, other
/// local branches, remote branches, tags; HEAD and stashes are left out
/// (the node shape shows them). The rest collapse into [`Chip::More`].
pub fn chips(refs: &[RefLabel], max: usize) -> Vec<Chip> {
    let mut all: Vec<Chip> = Vec::new();
    let mut locals: Vec<&RefLabel> = refs
        .iter()
        .filter(|r| r.kind == RefKind::LocalBranch)
        .collect();
    locals.sort_by_key(|r| !r.is_head);
    all.extend(locals.into_iter().map(|r| Chip::Branch {
        name: r.name.clone(),
        current: r.is_head,
    }));
    all.extend(
        refs.iter()
            .filter(|r| r.kind == RefKind::RemoteBranch)
            .map(|r| Chip::Remote(r.name.clone())),
    );
    all.extend(
        refs.iter()
            .filter(|r| r.kind == RefKind::Tag)
            .map(|r| Chip::Tag(r.name.clone())),
    );
    if all.len() > max {
        let rest = all.len() - max;
        all.truncate(max);
        all.push(Chip::More(rest));
    }
    all
}

/// "Fetched 2 min ago", from the unix time of the last fetch.
pub fn fetched_label(now: i64, last: Option<i64>) -> String {
    match last {
        Some(t) => format!("Fetched {}", crate::commit_details::relative_time(t, now)),
        None => "Not fetched yet".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use git_core::refs::Upstream;
    use git_core::types::Oid;

    fn anchor(x: f64, width: f64, screen_width: f64) -> Anchor {
        Anchor {
            display_id: 1,
            x,
            y: 24.0,
            width,
            screen_width,
        }
    }

    #[test]
    fn anchor_flips_y_and_is_local_to_the_screen() {
        // A 1440x900 screen right of the main one; the icon's window is
        // 24pt tall at its very top.
        let a = anchor_from_frames(7, (2000.0, 876.0, 30.0), (1440.0, 0.0, 1440.0, 900.0));
        assert_eq!(
            a,
            Anchor {
                display_id: 7,
                x: 560.0,
                y: 24.0,
                width: 30.0,
                screen_width: 1440.0,
            }
        );
    }

    #[test]
    fn popover_is_centred_under_the_icon_and_stays_on_screen() {
        let (x, y) = popover_origin(&anchor(700.0, 30.0, 1440.0));
        assert_eq!(x, 715.0 - WIDTH / 2.0);
        assert_eq!(y, 24.0 + MARGIN);
        // Icon near the right edge: pushed left.
        let (x, _) = popover_origin(&anchor(1420.0, 20.0, 1440.0));
        assert_eq!(x, 1440.0 - WIDTH - MARGIN);
        // Icon near the left edge: pushed right.
        let (x, _) = popover_origin(&anchor(2.0, 20.0, 1440.0));
        assert_eq!(x, MARGIN);
        // A screen narrower than the popover: left margin wins.
        let (x, _) = popover_origin(&anchor(100.0, 20.0, 200.0));
        assert_eq!(x, MARGIN);
    }

    #[test]
    fn height_grows_with_rows() {
        assert!(popover_height(10) > popover_height(3));
        assert_eq!(popover_height(0), popover_height(2));
    }

    #[test]
    fn ages() {
        let now = 1_000_000_000;
        assert_eq!(compact_age(now, now), "now");
        assert_eq!(compact_age(now, now + 30), "now");
        assert_eq!(compact_age(now, now - 5 * 60), "5m");
        assert_eq!(compact_age(now, now - 3 * 3600 - 59), "3h");
        assert_eq!(compact_age(now, now - 3 * 86400), "3d");
        assert_eq!(compact_age(now, now - 20 * 86400), "2w");
        assert_eq!(compact_age(now, now - 150 * 86400), "5mo");
        assert_eq!(compact_age(now, now - 800 * 86400), "2y");
    }

    #[test]
    fn file_counts() {
        assert_eq!(files_label(1), "1 file");
        assert_eq!(files_label(0), "0 files");
        assert_eq!(files_label(3), "3 files");
    }

    fn branch(upstream: Option<&str>, gone: bool, ab: Option<(u32, u32)>) -> LocalBranch {
        LocalBranch {
            name: "main".into(),
            full_name: "refs/heads/main".into(),
            oid: Oid("a".repeat(40)),
            upstream: upstream.map(|u| Upstream {
                full_name: format!("refs/remotes/{u}"),
                short_name: u.into(),
                remote: Some("origin".into()),
            }),
            upstream_gone: gone,
            ahead_behind: ab.map(|(ahead, behind)| AheadBehind { ahead, behind }),
            is_head: true,
            time: 0,
            subject: String::new(),
        }
    }

    #[test]
    fn branch_card_states() {
        let head = HeadState::Branch("main".into());

        let b = branch(Some("origin/main"), false, Some((0, 0)));
        let c = BranchCard::new(&head, Some(&b));
        assert_eq!(c.upstream, "origin/main");
        assert_eq!(c.counts, Some(AheadBehind::default()));

        let b = branch(Some("origin/main"), false, Some((2, 1)));
        let c = BranchCard::new(&head, Some(&b));
        assert_eq!(
            c.counts,
            Some(AheadBehind {
                ahead: 2,
                behind: 1
            })
        );

        let b = branch(None, false, None);
        let c = BranchCard::new(&head, Some(&b));
        assert_eq!(c.upstream, "no upstream");
        assert_eq!(c.counts, None);

        let b = branch(Some("origin/old"), true, None);
        let c = BranchCard::new(&head, Some(&b));
        assert_eq!(c.upstream, "origin/old (gone)");
        assert_eq!(c.counts, None);

        let c = BranchCard::new(&HeadState::Detached(Oid("abcdef0123".to_string())), None);
        assert_eq!(c.name, "HEAD");
        assert_eq!(c.upstream, "detached at abcdef0");
    }

    fn label(kind: RefKind, name: &str, is_head: bool) -> RefLabel {
        RefLabel {
            kind,
            name: name.into(),
            full_name: name.into(),
            is_head,
        }
    }

    #[test]
    fn chips_put_the_current_branch_first_and_collapse_the_rest() {
        let refs = vec![
            label(RefKind::Head, "HEAD", false),
            label(RefKind::Tag, "v1", false),
            label(RefKind::RemoteBranch, "origin/main", false),
            label(RefKind::LocalBranch, "dev", false),
            label(RefKind::LocalBranch, "main", true),
            label(RefKind::Stash, "stash@{0}", false),
        ];
        assert_eq!(
            chips(&refs, 2),
            vec![
                Chip::Branch {
                    name: "main".into(),
                    current: true
                },
                Chip::Branch {
                    name: "dev".into(),
                    current: false
                },
                Chip::More(2),
            ]
        );
        assert_eq!(chips(&refs, 4).len(), 4);
        assert_eq!(chips(&refs, 4)[2], Chip::Remote("origin/main".into()));
        assert_eq!(chips(&refs, 4)[3], Chip::Tag("v1".into()));
        assert!(chips(&[label(RefKind::Head, "HEAD", false)], 2).is_empty());
    }

    #[test]
    fn fetched_text() {
        assert_eq!(fetched_label(1000, None), "Not fetched yet");
        assert_eq!(fetched_label(1000 + 120, Some(1000)), "Fetched 2 min ago");
    }
}
