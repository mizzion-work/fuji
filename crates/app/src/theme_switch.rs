//! The Light ↔ Dark switch animation.
//!
//! When the appearance flips (the toolbar's sun/moon button, View ▸ Toggle
//! Appearance, Settings, or the system appearance while fuji follows it),
//! the window takes the new theme at once and a sheet in the *old* theme's
//! background covers it. The new theme shows through a hole shaped like the
//! icon's mountain and sun: the hole pops up in the middle of the window,
//! holds, then grows until it covers the window and the sheet is gone.
//! The rhythm follows the Elysia docs site's theme switch (grow, hold,
//! expand); the shape is Fuji's own.
//!
//! GPUI can't keep a picture of the old frame, so the sheet is a flat
//! colour rather than the old UI. It is one path per frame, so the cost
//! doesn't depend on the repository's size.
//!
//! Timing uses the motion tokens: [`motion::REVEAL`] the first time,
//! [`motion::PANEL`] when switching again within three minutes. Nothing
//! moves under Reduce motion (the theme just changes).

use std::time::{Duration, Instant};

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::{
    AnyElement, App, Bounds, Global, Hsla, IntoElement as _, PathBuilder, Pixels, Point,
    Styled as _, Window, canvas, point, px,
};

use crate::motion;

/// A switch in progress.
#[derive(Clone, Copy, Debug)]
struct Running {
    start: Instant,
    duration: Duration,
    /// The old theme's background: the sheet's colour.
    from: Hsla,
}

#[derive(Default)]
struct ThemeSwitch {
    running: Option<Running>,
    last_start: Option<Instant>,
}

impl Global for ThemeSwitch {}

/// Switching again within this long plays the quick version.
const QUICK_WINDOW: Duration = Duration::from_secs(3 * 60);

/// Phase boundaries as fractions of the duration: the hole pops up until
/// `.0`, holds until `.1`, then grows over the window.
const PHASES: (f32, f32) = (0.12, 0.80);
const QUICK_PHASES: (f32, f32) = (0.10, 0.78);

/// Width of the shape while it holds, as a share of the window's longer
/// side.
const HOLD_SHARE: f32 = 0.30;

/// The current background, to hand to [`begin`] after the theme changes.
pub fn background(cx: &App) -> (Hsla, bool) {
    (cx.theme().background, crate::theme::is_dark(cx))
}

/// Starts the animation if the appearance went from `before` (from
/// [`background`]) to the other mode. Call right after applying the theme.
pub fn begin(before: (Hsla, bool), window: &mut Window, cx: &mut App) {
    let (from, was_dark) = before;
    if was_dark == crate::theme::is_dark(cx) || cx.reduce_motion() {
        return;
    }
    let now = Instant::now();
    let state = cx.default_global::<ThemeSwitch>();
    let quick = state
        .last_start
        .is_some_and(|t| now.duration_since(t) < QUICK_WINDOW);
    state.last_start = Some(now);
    state.running = Some(Running {
        start: now,
        duration: if quick { motion::PANEL } else { motion::REVEAL },
        from,
    });
    window.refresh();
}

/// The sheet with the mountain-shaped hole, for a window's root to add as
/// its last child. `None` when nothing is animating.
pub fn overlay(cx: &App) -> Option<AnyElement> {
    let run = cx.try_global::<ThemeSwitch>()?.running?;
    Some(
        canvas(
            |_, _, _| {},
            move |bounds, _, window, cx| {
                let now = Instant::now();
                let p = (now.duration_since(run.start).as_secs_f32() / run.duration.as_secs_f32())
                    .min(1.0);
                if p >= 1.0 || cx.reduce_motion() {
                    if cx.has_global::<ThemeSwitch>() {
                        cx.global_mut::<ThemeSwitch>().running = None;
                    }
                    window.refresh();
                    return;
                }
                let quick = run.duration < motion::REVEAL;
                let width = shape_width(
                    p,
                    quick,
                    f32::from(bounds.size.width),
                    f32::from(bounds.size.height),
                );
                paint_sheet(bounds, width, run.from, window);
                window.request_animation_frame();
            },
        )
        .absolute()
        .inset_0()
        .size_full()
        .into_any_element(),
    )
}

// ---- The shape -----------------------------------------------------------
//
// In the icon's units (`assets/icon/fuji.svg`, a 1024 canvas). The sun is
// moved up and right of where the icon has it so the two holes don't
// overlap (overlapping holes would fill back in under the even-odd rule).

/// The icon's mountain: start point, then cubic, three lines, cubic.
const MOUNTAIN_START: (f32, f32) = (170., 742.);
const MOUNTAIN_LEFT: [(f32, f32); 3] = [(322., 716.), (392., 540.), (428., 360.)];
const MOUNTAIN_PEAK: [(f32, f32); 3] = [(480., 350.), (512., 374.), (544., 350.)];
const MOUNTAIN_RIGHT_START: (f32, f32) = (596., 360.);
const MOUNTAIN_RIGHT: [(f32, f32); 3] = [(632., 540.), (702., 716.), (854., 742.)];
const SUN: (f32, f32, f32) = (726., 276., 104.);

/// Left and right edge of the shape, and the point (inside the mountain,
/// far from its edges) that stays at the window's centre as it scales.
const SHAPE_LEFT: f32 = 170.;
const SHAPE_RIGHT: f32 = 854.;
const ANCHOR: (f32, f32) = (512., 594.);
/// How far the anchor is from the mountain's nearest edge, in icon units:
/// once the window's half-diagonal fits inside this, the window is covered.
const ANCHOR_CLEARANCE: f32 = 140.;

const SHAPE_W: f32 = SHAPE_RIGHT - SHAPE_LEFT;

/// The shape's on-screen width (px) at progress `p` in a `w`×`h` window.
pub fn shape_width(p: f32, quick: bool, w: f32, h: f32) -> f32 {
    let (a, b) = if quick { QUICK_PHASES } else { PHASES };
    let hold = HOLD_SHARE * w.max(h);
    // Wide enough that the window sits inside the mountain around the
    // anchor, with a margin.
    let half_diag = (w * w + h * h).sqrt() / 2.0;
    let end = half_diag / ANCHOR_CLEARANCE * SHAPE_W * 1.1;
    let p = p.clamp(0.0, 1.0);
    if p < a {
        hold * motion::ease_fn(motion::GROW_CURVE)(p / a)
    } else if p < b {
        hold
    } else {
        // Grow in log space so the zoom reads evenly.
        let t = motion::ease_fn(motion::SWAP_CURVE)((p - b) / (1.0 - b));
        hold * (end / hold).powf(t)
    }
}

/// Maps an icon-space point into the window for a shape `width` px wide,
/// anchored at the window's centre.
fn map(bounds: Bounds<Pixels>, width: f32, (x, y): (f32, f32)) -> Point<Pixels> {
    let k = width / SHAPE_W;
    let c = bounds.center();
    point(c.x + px((x - ANCHOR.0) * k), c.y + px((y - ANCHOR.1) * k))
}

/// Paints the window's rectangle with the mountain and sun cut out.
fn paint_sheet(bounds: Bounds<Pixels>, width: f32, color: Hsla, window: &mut Window) {
    let mut b = PathBuilder::fill();
    // The sheet.
    b.add_polygon(
        &[
            bounds.origin,
            bounds.top_right(),
            bounds.bottom_right(),
            bounds.bottom_left(),
        ],
        true,
    );
    if width >= 1.0 {
        let m = |p| map(bounds, width, p);
        // The mountain.
        b.move_to(m(MOUNTAIN_START));
        b.cubic_bezier_to(
            m(MOUNTAIN_LEFT[2]),
            m(MOUNTAIN_LEFT[0]),
            m(MOUNTAIN_LEFT[1]),
        );
        for p in MOUNTAIN_PEAK {
            b.line_to(m(p));
        }
        b.line_to(m(MOUNTAIN_RIGHT_START));
        b.cubic_bezier_to(
            m(MOUNTAIN_RIGHT[2]),
            m(MOUNTAIN_RIGHT[0]),
            m(MOUNTAIN_RIGHT[1]),
        );
        b.close();
        // The sun.
        let (cx, cy, r) = SUN;
        let sun: Vec<Point<Pixels>> = (0..72)
            .map(|i| {
                let a = i as f32 / 72.0 * std::f32::consts::TAU;
                m((cx + r * a.cos(), cy + r * a.sin()))
            })
            .collect();
        b.add_polygon(&sun, true);
    }
    if let Ok(path) = b.build() {
        window.paint_path(path, color);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pops_up_holds_then_covers() {
        let (w, h) = (1600.0, 1000.0);
        assert_eq!(shape_width(0.0, false, w, h), 0.0);
        let hold = HOLD_SHARE * w;
        assert!((shape_width(0.3, false, w, h) - hold).abs() < 0.01);
        assert!((shape_width(0.7, false, w, h) - hold).abs() < 0.01);
        // Grows monotonically through the last phase.
        let mut last = hold;
        for i in 1..=20 {
            let p = PHASES.1 + (1.0 - PHASES.1) * i as f32 / 20.0;
            let s = shape_width(p, false, w, h);
            assert!(s >= last - 0.01, "shrank at {p}");
            last = s;
        }
        // At the end the window's half-diagonal fits in the clearance.
        let k = last / SHAPE_W;
        let half_diag = (w * w + h * h).sqrt() / 2.0;
        assert!(half_diag / k <= ANCHOR_CLEARANCE);
    }

    fn mountain_x_range_at(y: f32) -> (f32, f32) {
        // Sample the two cubic slopes densely and find where they cross `y`.
        let cubic = |p0: (f32, f32), c: [(f32, f32); 3], t: f32| {
            let u = 1.0 - t;
            let f = |a: f32, b: f32, c2: f32, d: f32| {
                u * u * u * a + 3.0 * u * u * t * b + 3.0 * u * t * t * c2 + t * t * t * d
            };
            (
                f(p0.0, c[0].0, c[1].0, c[2].0),
                f(p0.1, c[0].1, c[1].1, c[2].1),
            )
        };
        let cross = |p0, c| {
            let mut best = (f32::MAX, 0.0);
            for i in 0..=2000 {
                let (x, yy) = cubic(p0, c, i as f32 / 2000.0);
                if (yy - y).abs() < best.0 {
                    best = ((yy - y).abs(), x);
                }
            }
            best.1
        };
        (
            cross(MOUNTAIN_START, MOUNTAIN_LEFT),
            cross(MOUNTAIN_RIGHT_START, MOUNTAIN_RIGHT),
        )
    }

    /// Points along the mountain's outline, densely.
    fn outline() -> Vec<(f32, f32)> {
        let cubic = |p0: (f32, f32), c: [(f32, f32); 3], t: f32| {
            let u = 1.0 - t;
            let f = |a: f32, b: f32, c2: f32, d: f32| {
                u * u * u * a + 3.0 * u * u * t * b + 3.0 * u * t * t * c2 + t * t * t * d
            };
            (
                f(p0.0, c[0].0, c[1].0, c[2].0),
                f(p0.1, c[0].1, c[1].1, c[2].1),
            )
        };
        let mut pts = Vec::new();
        for i in 0..=2000 {
            let t = i as f32 / 2000.0;
            pts.push(cubic(MOUNTAIN_START, MOUNTAIN_LEFT, t));
            pts.push(cubic(MOUNTAIN_RIGHT_START, MOUNTAIN_RIGHT, t));
            // The base.
            pts.push((
                SHAPE_LEFT + (SHAPE_RIGHT - SHAPE_LEFT) * t,
                MOUNTAIN_START.1,
            ));
        }
        // The notched peak, as line segments.
        let mut peak = vec![MOUNTAIN_LEFT[2]];
        peak.extend(MOUNTAIN_PEAK);
        peak.push(MOUNTAIN_RIGHT_START);
        for w in peak.windows(2) {
            for i in 0..=200 {
                let t = i as f32 / 200.0;
                pts.push((
                    w[0].0 + (w[1].0 - w[0].0) * t,
                    w[0].1 + (w[1].1 - w[0].1) * t,
                ));
            }
        }
        pts
    }

    #[test]
    fn anchor_clearance_holds() {
        // Every point of the outline is at least ANCHOR_CLEARANCE from the
        // anchor, so a window whose half-diagonal fits in it is covered.
        let min = outline()
            .into_iter()
            .map(|(x, y)| ((x - ANCHOR.0).powi(2) + (y - ANCHOR.1).powi(2)).sqrt())
            .fold(f32::MAX, f32::min);
        assert!(min >= ANCHOR_CLEARANCE, "nearest edge at {min}");
    }

    #[test]
    fn sun_does_not_touch_the_mountain() {
        let (cx, cy, r) = SUN;
        for i in 0..360 {
            let a = (i as f32).to_radians();
            let (x, y) = (cx + r * a.cos(), cy + r * a.sin());
            if y <= 350.0 {
                continue; // above the peak: nothing to touch
            }
            let (_, right) = mountain_x_range_at(y);
            assert!(x > right + 8.0, "sun meets the slope at ({x}, {y})");
        }
    }
}
