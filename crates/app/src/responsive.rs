//! How a repository tab fits a small window.
//!
//! The centre pane always keeps [`CENTER_MIN`]. As the window narrows the
//! side panels give up width first (the details panel keeps its width
//! longest), then stop docking: the sidebar goes first, then the details
//! panel. A panel that is turned on but doesn't fit is a *drawer*: its
//! toolbar toggle slides it in over the centre pane instead of changing the
//! saved layout, so making the window wider brings the docked layout back.
//!
//! The terminal does the same vertically: it never takes so much height
//! that the panes above drop below [`PANES_MIN_H`].

/// Narrowest the centre pane (graph, files, pull requests) gets.
pub const CENTER_MIN: f32 = 360.;
/// Narrowest docked sidebar.
pub const SIDEBAR_MIN: f32 = 160.;
/// Widest sidebar a drag can make.
pub const SIDEBAR_MAX: f32 = 640.;
/// Narrowest docked details panel.
pub const DETAIL_MIN: f32 = 300.;
/// Widest details panel a drag can make.
pub const DETAIL_MAX: f32 = 1600.;
/// Shortest the terminal gets.
pub const TERMINAL_MIN_H: f32 = 120.;
/// Narrowest each half of the agent split (terminal | live diff) gets.
pub const SPLIT_MIN: f32 = 240.;
/// Height kept for the panes above the terminal.
pub const PANES_MIN_H: f32 = 180.;
/// Room left beside a drawer, so the pane under it stays in view.
pub const DRAWER_GAP: f32 = 56.;

/// Smallest window Fuji opens to: the centre pane plus a little chrome.
pub const WINDOW_MIN_W: f32 = 560.;
pub const WINDOW_MIN_H: f32 = 400.;

/// Which side panel a drawer shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
}

/// Where the two side panels go in a body `width` wide.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PaneFit {
    /// Docked in the split.
    pub dock_sidebar: bool,
    pub dock_detail: bool,
    /// Widest each may be laid out while docked (its saved width is kept
    /// as the preference and comes back when there's room).
    pub sidebar_max: f32,
    pub detail_max: f32,
    /// Would not fit docked even if turned on: the toggle opens a drawer.
    pub sidebar_compact: bool,
    pub detail_compact: bool,
}

impl PaneFit {
    /// Everything docked as asked: before the body has been measured.
    pub fn unmeasured(want_sidebar: bool, want_detail: bool) -> Self {
        Self {
            dock_sidebar: want_sidebar,
            dock_detail: want_detail,
            sidebar_max: SIDEBAR_MAX,
            detail_max: DETAIL_MAX,
            sidebar_compact: false,
            detail_compact: false,
        }
    }

    /// Whether `side` is a drawer at this width.
    pub fn compact(&self, side: Side) -> bool {
        match side {
            Side::Left => self.sidebar_compact,
            Side::Right => self.detail_compact,
        }
    }
}

/// Fits the panels into `width`. `want_*` is the saved layout (toolbar
/// toggles); `detail_pref` is the details panel's saved width.
pub fn fit(width: f32, want_sidebar: bool, want_detail: bool, detail_pref: f32) -> PaneFit {
    if width <= 0. {
        return PaneFit::unmeasured(want_sidebar, want_detail);
    }
    let room = width - CENTER_MIN;
    // The details panel (commit box, file lists) is what a small window
    // keeps; the sidebar is a navigator and goes first.
    let detail_fits = room >= DETAIL_MIN;
    let dock_detail = want_detail && detail_fits;
    // Room for the sidebar is what the details panel leaves when it's on,
    // even as a drawer: the sidebar doesn't come back as the details go.
    let sidebar_fits = room - if want_detail { DETAIL_MIN } else { 0. } >= SIDEBAR_MIN;
    let dock_sidebar = want_sidebar && sidebar_fits;

    let detail_max = if dock_detail {
        (room - if dock_sidebar { SIDEBAR_MIN } else { 0. }).clamp(DETAIL_MIN, DETAIL_MAX)
    } else {
        DETAIL_MAX
    };
    let detail_w = if dock_detail {
        detail_pref.clamp(DETAIL_MIN, detail_max)
    } else {
        0.
    };
    let sidebar_max = if dock_sidebar {
        (room - detail_w).clamp(SIDEBAR_MIN, SIDEBAR_MAX)
    } else {
        SIDEBAR_MAX
    };
    PaneFit {
        dock_sidebar,
        dock_detail,
        sidebar_max,
        detail_max,
        sidebar_compact: !sidebar_fits,
        detail_compact: !detail_fits,
    }
}

/// Width of a drawer showing a panel whose saved width is `pref`, in a
/// body `width` wide.
pub fn drawer_width(pref: f32, min: f32, width: f32) -> f32 {
    pref.max(min).min((width - DRAWER_GAP).max(min.min(width)))
}

/// Tallest the terminal may be in a body `height` tall (0: not measured).
pub fn terminal_max(height: f32) -> f32 {
    if height <= 0. {
        return 2000.;
    }
    (height - PANES_MIN_H).max(TERMINAL_MIN_H)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wide_window_docks_everything_at_its_saved_width() {
        let f = fit(1400., true, true, 400.);
        assert!(f.dock_sidebar && f.dock_detail);
        assert!(!f.sidebar_compact && !f.detail_compact);
        assert!(f.detail_max >= 400.);
        assert!(f.sidebar_max >= 240.);
    }

    #[test]
    fn narrowing_takes_width_from_the_sidebar_before_the_details() {
        // 950 - 360 = 590 of room; details keep 400, sidebar gets 190.
        let f = fit(950., true, true, 400.);
        assert!(f.dock_sidebar && f.dock_detail);
        assert_eq!(f.sidebar_max, 190.);
        assert!(f.detail_max >= 400.);
        // Then the details shrink, down to their minimum.
        let f = fit(900., true, true, 400.);
        assert_eq!(f.sidebar_max, SIDEBAR_MIN);
        assert_eq!(f.detail_max, 380.);
    }

    #[test]
    fn the_sidebar_stops_docking_first_then_the_details() {
        let f = fit(800., true, true, 400.);
        assert!(!f.dock_sidebar && f.dock_detail);
        assert!(f.sidebar_compact && !f.detail_compact);
        assert_eq!(f.detail_max, 440.);
        let f = fit(640., true, true, 400.);
        assert!(!f.dock_sidebar && !f.dock_detail);
        assert!(f.sidebar_compact && f.detail_compact);
    }

    #[test]
    fn a_hidden_details_panel_leaves_room_for_the_sidebar() {
        let f = fit(640., true, false, 400.);
        assert!(f.dock_sidebar && !f.dock_detail);
        assert_eq!(f.sidebar_max, 280.);
        // But turning the details on would make them a drawer.
        assert!(f.detail_compact);
    }

    #[test]
    fn the_centre_always_keeps_its_minimum() {
        for w in (560..2000).step_by(10) {
            let w = w as f32;
            let f = fit(w, true, true, 600.);
            let s = if f.dock_sidebar {
                240f32.clamp(SIDEBAR_MIN, f.sidebar_max)
            } else {
                0.
            };
            let d = if f.dock_detail {
                600f32.clamp(DETAIL_MIN, f.detail_max)
            } else {
                0.
            };
            assert!(w - s - d >= CENTER_MIN - 0.01, "w={w} s={s} d={d}");
        }
    }

    #[test]
    fn unmeasured_keeps_the_saved_layout() {
        assert_eq!(fit(0., true, false, 400.), PaneFit::unmeasured(true, false));
    }

    #[test]
    fn drawers_leave_a_strip_of_the_pane_beneath() {
        assert_eq!(drawer_width(400., DETAIL_MIN, 600.), 400.);
        assert_eq!(drawer_width(560., DETAIL_MIN, 600.), 544.);
        // Never narrower than the panel's minimum, unless the body is.
        assert_eq!(drawer_width(400., DETAIL_MIN, 320.), 300.);
        assert_eq!(drawer_width(400., DETAIL_MIN, 200.), 200.);
    }

    #[test]
    fn the_terminal_leaves_room_for_the_panes() {
        assert_eq!(terminal_max(0.), 2000.);
        assert_eq!(terminal_max(700.), 520.);
        assert_eq!(terminal_max(250.), TERMINAL_MIN_H);
    }
}
