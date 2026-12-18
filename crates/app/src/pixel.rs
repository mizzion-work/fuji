//! Pixel style (Settings ▸ General ▸ Appearance ▸ Pixel style): an optional
//! dithered, pixel-art look.
//!
//! * **Off** (default): nothing changes.
//! * **Art**: the Welcome screen and the empty states of panes show a small
//!   dithered Mt Fuji scene drawn by [`art`].
//! * **Full**: Art, plus square corners on buttons, fields, menus and
//!   Islands cards.
//!
//! The graph, the file lists and diffs never get the texture, so text stays
//! as readable as with the style off.
//!
//! The scene is computed here, not loaded from an image: every cell gets a
//! tone between "paper" and "ink", ordered (Bayer) dithering turns the tones
//! into four flat levels, and the levels take their colours from the active
//! theme's background, accent and text when they are painted. So the art
//! follows every theme and both modes, and it uses one hue at a time
//! (lightness carries the picture, never red against green). Level 0 is
//! paper and paints nothing, so the scene fades into whatever it sits on.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use gpui_kit::component::{ActiveTheme as _, Theme};
use gpui_kit::{
    App, Bounds, Hsla, IntoElement, Pixels, Rgba, Styled as _, canvas, fill, point, px, size,
};

use crate::state::PixelStylePref;

/// The current preference.
pub fn style(cx: &App) -> PixelStylePref {
    crate::state::ui_prefs(cx).general.pixel_style
}

/// Pixel art is on (Art or Full).
pub fn art_on(cx: &App) -> bool {
    style(cx) != PixelStylePref::Off
}

/// Square corners are on (Full).
pub fn square(cx: &App) -> bool {
    style(cx) == PixelStylePref::Full
}

// ---- Square corners ------------------------------------------------------

/// The theme's own corner radii while Full has squared them.
#[derive(Default)]
struct Squared {
    saved: Option<(Pixels, Pixels)>,
}

impl gpui_kit::Global for Squared {}

/// Squares or restores the theme's corner radii for the preference. Cheap
/// when nothing changed; call after every preference or theme change (a
/// theme change may put the theme's radii back).
pub fn apply(cx: &mut App) {
    if !cx.has_global::<Theme>() {
        return;
    }
    let full = square(cx);
    let (radius, radius_lg) = {
        let t = cx.theme();
        (t.radius, t.radius_lg)
    };
    let squared = cx.default_global::<Squared>();
    if full {
        if radius == px(0.) && radius_lg == px(0.) {
            return;
        }
        squared.saved = Some((radius, radius_lg));
        Theme::update(cx, |t| {
            t.radius = px(0.);
            t.radius_lg = px(0.);
        });
    } else if let Some((r, r_lg)) = squared.saved.take() {
        // Put the radii back only if nothing else changed them meanwhile.
        if radius == px(0.) && radius_lg == px(0.) {
            Theme::update(cx, |t| {
                t.radius = r;
                t.radius_lg = r_lg;
            });
        }
    }
}

// ---- The scene -------------------------------------------------------------

/// Level of a cell: 0 paper (not painted), 1–3 ink from light to dark,
/// 4 highlight (snow and sun).
pub type Level = u8;
pub const HIGHLIGHT: Level = 4;

/// 4×4 Bayer matrix, the classic ordered-dither pattern.
const BAYER: [[u8; 4]; 4] = [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];

fn bayer(x: usize, y: usize) -> f32 {
    (BAYER[y % 4][x % 4] as f32 + 0.5) / 16.
}

/// A tone in `0.0..=3.0` to a level in `0..=3`, dithered by position.
pub fn dither(tone: f32, x: usize, y: usize) -> Level {
    (tone + bayer(x, y) - 0.5).round().clamp(0., 3.) as Level
}

fn hash(x: i32, y: i32, seed: u32) -> f32 {
    let mut h = (x as u32).wrapping_mul(0x8da6_b343)
        ^ (y as u32).wrapping_mul(0xd816_3841)
        ^ seed.wrapping_mul(0xcb1a_b31f);
    h ^= h >> 13;
    h = h.wrapping_mul(0x5bd1_e995);
    h ^= h >> 15;
    (h & 0xffff) as f32 / 65535.
}

/// Smooth value noise in `0.0..=1.0`; `scale` is the feature size in the
/// unit square.
fn noise(u: f32, v: f32, scale: f32, seed: u32) -> f32 {
    let (x, y) = (u / scale, v / scale);
    let (x0, y0) = (x.floor(), y.floor());
    let (fx, fy) = (x - x0, y - y0);
    let (sx, sy) = (fx * fx * (3. - 2. * fx), fy * fy * (3. - 2. * fy));
    let (i, j) = (x0 as i32, y0 as i32);
    let a = hash(i, j, seed);
    let b = hash(i + 1, j, seed);
    let c = hash(i, j + 1, seed);
    let d = hash(i + 1, j + 1, seed);
    let top = a + (b - a) * sx;
    let bottom = c + (d - c) * sx;
    top + (bottom - top) * sy
}

fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0., 1.);
    t * t * (3. - 2. * t)
}

/// The scene at `(u, v)` (0..1, `v` down): a tone for dithering, or the
/// highlight level.
enum Cell {
    Tone(f32),
    Highlight,
}

/// Where the mountain's slope is at horizontal position `u`: the top of the
/// silhouette. Fuji's concave slopes: steep under the flat summit, flatter
/// toward the base.
fn mountain_top(u: f32) -> f32 {
    let d = ((u - 0.5).abs() - 0.03).max(0.);
    0.26 + 0.58 * (d / 0.36).powf(0.6)
}

/// Two octaves of [`noise`], for clouds and leaves.
fn fbm(u: f32, v: f32, scale: f32, seed: u32) -> f32 {
    0.65 * noise(u, v, scale, seed) + 0.35 * noise(u, v, scale / 2.3, seed ^ 0x9e37)
}

/// `detail`: trees and more clouds, for scenes big enough to show them.
fn scene(u: f32, v: f32, aspect: f32, seed: u32, detail: bool) -> Cell {
    // Square units: `x` runs 0..aspect while `v` runs 0..1.
    let x = u * aspect;

    // Sun: upper right, its place nudged by the seed.
    let sun_u = 0.80 + (hash(1, 0, seed) - 0.5) * 0.08;
    let sun_v = 0.24 + (hash(2, 0, seed) - 0.5) * 0.08;
    let (du, dv) = ((u - sun_u) * aspect, v - sun_v);
    let sun_d = (du * du + dv * dv).sqrt();

    let ridge = mountain_top(u);
    let hill = 0.72 + 0.04 * (u * 7. + seed as f32 * 0.37).sin() + 0.05 * noise(u, 0.5, 0.2, seed);

    let mut tone = if v > hill {
        // Foreground meadow with grass texture, darker toward the bottom.
        let grass = noise(x * 1.5, v * 5.0, 0.05, seed ^ 7);
        1.35 + (v - hill) * 3.5 + (grass - 0.5) * 1.2
    } else if v > ridge {
        // The snow cap: below the summit down to a ragged line.
        let snow_line =
            0.40 + 0.05 * noise(u, 0.1, 0.03, seed ^ 3) - 0.035 * ((u - 0.5) * 80.).sin().abs();
        if v < snow_line {
            return Cell::Highlight;
        }
        // The body: the left face catches the light; the shadow's edge
        // wanders down from the summit.
        let edge = 0.5 + 0.06 * (v - ridge) + 0.03 * (noise(0.3, v, 0.06, seed ^ 9) - 0.5);
        let shade = if u < edge { 2.05 } else { 2.85 };
        let streak = noise(u * 3.0, v * 0.6, 0.03, seed ^ 5);
        shade + (streak - 0.5) * 0.8 + (v - ridge) * 0.5
    } else {
        // Sky: deep at the top, lighter at the horizon, with clouds.
        let mut t = 1.9 - 1.3 * v;
        let cloud = fbm(x * 0.55, v * 2.2, 0.16, seed ^ 11);
        let cloudy = if detail { 0.58 } else { 0.66 };
        if cloud > cloudy && v < 0.66 {
            t = (0.2 + (0.72 - cloud) * 3.).max(0.1);
        }
        if sun_d < 0.06 {
            return Cell::Highlight;
        }
        if sun_d < 0.1 {
            t = t.min(0.5);
        }
        t
    };

    // Branches framing the lower corners, as in a view through trees.
    let near = |cx: f32| {
        let (dx, dy) = (x - cx, v - 1.05);
        (1. - (dx * dx + dy * dy).sqrt() / 0.78).max(0.)
    };
    let corner = near(0.).max(near(aspect));
    if detail && corner > 0. {
        let leaves = fbm(x * 1.2, v * 1.2, 0.07, seed ^ 13);
        if leaves > 0.70 - corner * 0.9 {
            tone = 3.0;
        }
    }

    // Fade to paper at the edges so the scene sits on any surface.
    let ex = (2. * u - 1.).abs();
    let ey = (2. * v - 1.).abs();
    let r = (ex.powi(6) + ey.powi(6)).powf(1. / 6.);
    let fade = 1. - smoothstep(0.78, 0.97, r);
    Cell::Tone(tone * fade)
}

/// The scene as `w × h` levels, row by row.
pub fn render(w: usize, h: usize, seed: u32) -> Vec<Level> {
    let aspect = w as f32 / h.max(1) as f32;
    let detail = h >= 40;
    let mut out = Vec::with_capacity(w * h);
    for y in 0..h {
        for x in 0..w {
            let u = (x as f32 + 0.5) / w as f32;
            let v = (y as f32 + 0.5) / h as f32;
            // The outermost ring is always paper, so dithering never
            // leaves a stray dot on the edge.
            let edge = x == 0 || y == 0 || x + 1 == w || y + 1 == h;
            out.push(match scene(u, v, aspect, seed, detail) {
                _ if edge => 0,
                Cell::Highlight => HIGHLIGHT,
                Cell::Tone(t) => dither(t, x, y),
            });
        }
    }
    out
}

thread_local! {
    static CACHE: RefCell<HashMap<(usize, usize, u32), Rc<Vec<Level>>>> =
        RefCell::new(HashMap::new());
}

fn cached(w: usize, h: usize, seed: u32) -> Rc<Vec<Level>> {
    CACHE.with(|c| {
        c.borrow_mut()
            .entry((w, h, seed))
            .or_insert_with(|| Rc::new(render(w, h, seed)))
            .clone()
    })
}

// ---- Colours ---------------------------------------------------------------

fn mix(a: Hsla, b: Hsla, t: f32) -> Hsla {
    let (a, b) = (a.to_rgb(), b.to_rgb());
    Hsla::from(Rgba {
        r: a.r + (b.r - a.r) * t,
        g: a.g + (b.g - a.g) * t,
        b: a.b + (b.b - a.b) * t,
        a: 1.,
    })
}

/// Colours of levels 1–4 for the active theme: in light mode a day scene
/// (pale sky, dark mountain, white snow); in dark mode a night scene (sky a
/// little lighter than the window, the mountain darker, snow and moon in
/// the text colour). Built from one accent hue plus lightness.
pub fn palette(cx: &App) -> [Hsla; 4] {
    let t = cx.theme();
    let (bg, accent, fg) = (t.background, t.primary, t.foreground);
    if t.mode.is_dark() {
        let black = Hsla::from(Rgba {
            r: 0.,
            g: 0.,
            b: 0.,
            a: 1.,
        });
        [
            mix(bg, accent, 0.28),
            mix(bg, accent, 0.55),
            mix(bg, black, 0.45),
            mix(fg, accent, 0.12),
        ]
    } else {
        let white = Hsla::from(Rgba {
            r: 1.,
            g: 1.,
            b: 1.,
            a: 1.,
        });
        let ink = mix(accent, fg, 0.5);
        [
            mix(bg, accent, 0.28),
            mix(bg, accent, 0.62),
            mix(
                ink,
                Hsla::from(Rgba {
                    r: 0.,
                    g: 0.,
                    b: 0.,
                    a: 1.,
                }),
                0.25,
            ),
            mix(white, bg, 0.15),
        ]
    }
}

// ---- The element -----------------------------------------------------------

/// The scene as an element: `w × h` cells of `cell` logical pixels each.
/// Same `seed`, same picture. Runs of equal cells in a row paint as one
/// rectangle.
pub fn art(w: usize, h: usize, cell: f32, seed: u32, cx: &App) -> impl IntoElement {
    let levels = cached(w, h, seed);
    let colors = palette(cx);
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let x0 = f32::from(bounds.origin.x).round();
            let y0 = f32::from(bounds.origin.y).round();
            for y in 0..h {
                let row = &levels[y * w..(y + 1) * w];
                let mut x = 0;
                while x < w {
                    let level = row[x];
                    let start = x;
                    while x < w && row[x] == level {
                        x += 1;
                    }
                    if level == 0 {
                        continue;
                    }
                    let rect = Bounds {
                        origin: point(px(x0 + start as f32 * cell), px(y0 + y as f32 * cell)),
                        size: size(px((x - start) as f32 * cell), px(cell)),
                    };
                    window.paint_quad(fill(rect, colors[level as usize - 1]));
                }
            }
        },
    )
    .flex_none()
    .w(px(w as f32 * cell))
    .h(px(h as f32 * cell))
}

/// A seed from a title, so each empty state gets its own sky.
pub fn seed_of(text: &str) -> u32 {
    text.bytes().fold(2_166_136_261u32, |h, b| {
        (h ^ b as u32).wrapping_mul(16_777_619)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_seed_same_picture() {
        assert_eq!(render(60, 30, 7), render(60, 30, 7));
        assert_ne!(render(60, 30, 7), render(60, 30, 8));
    }

    #[test]
    fn edges_fade_to_paper() {
        let (w, h) = (120, 60);
        let img = render(w, h, 1);
        for x in 0..w {
            assert_eq!(img[x], 0, "top row is paper at {x}");
            assert_eq!(img[(h - 1) * w + x], 0, "bottom row is paper at {x}");
        }
        for y in 0..h {
            assert_eq!(img[y * w], 0, "left column is paper at {y}");
            assert_eq!(img[y * w + w - 1], 0, "right column is paper at {y}");
        }
    }

    #[test]
    fn the_scene_has_snow_sky_and_mountain() {
        let (w, h) = (200, 90);
        let img = render(w, h, 3);
        let count = |l: Level| img.iter().filter(|c| **c == l).count();
        for l in 1..=4 {
            assert!(count(l) > 50, "level {l} appears ({})", count(l));
        }
        // The summit is snow.
        let summit = (0.32 * h as f32) as usize;
        assert_eq!(img[summit * w + w / 2], HIGHLIGHT);
        // The mountain is darker (more ink) than the sky beside it.
        let row = (0.6 * h as f32) as usize;
        let ink = |x0: usize, x1: usize| -> f32 {
            let cells = &img[row * w + x0..row * w + x1];
            cells.iter().map(|c| *c as f32).sum::<f32>() / cells.len() as f32
        };
        assert!(ink(w / 2 - 8, w / 2 + 8) > ink(w / 4 - 8, w / 4 + 8) + 0.3);
    }

    #[test]
    fn dithering_spreads_a_tone_between_two_levels() {
        let cells: Vec<Level> = (0..16).map(|i| dither(1.5, i % 4, i / 4)).collect();
        let ones = cells.iter().filter(|c| **c == 1).count();
        let twos = cells.iter().filter(|c| **c == 2).count();
        assert_eq!(ones + twos, 16);
        assert_eq!(ones, 8);
        assert_eq!(dither(0.0, 0, 0), 0);
        assert_eq!(dither(3.0, 3, 3), 3);
    }

    #[test]
    fn off_is_the_default() {
        assert_eq!(
            crate::state::GeneralPrefs::default().pixel_style,
            PixelStylePref::Off
        );
    }
}
