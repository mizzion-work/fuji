//! fuji's motion system: one set of timings and curves for everything that
//! moves, so the app glides instead of snapping.
//!
//! Four durations and three curves, used by role:
//!
//! | role                                   | duration          | curve   |
//! |----------------------------------------|-------------------|---------|
//! | hover, press, colour                   | [`FAST`] 120ms    | [`swap`]|
//! | toggles, menus, tab switches, small moves | [`TOGGLE`] 240ms | [`swap`]|
//! | panels, dialogs, toasts, cards         | [`PANEL`] 520ms   | [`grow`]|
//! | reveals, the graph's lanes drawing in  | [`REVEAL`] 1100ms | [`grow`]|
//!
//! * [`grow`] `cubic-bezier(0.16, 1, 0.3, 1)`: fast start, long soft stop.
//!   Things that enter, open or draw in.
//! * [`swap`] `cubic-bezier(0.65, 0, 0.35, 1)`: ease in and out. A state
//!   that changes in place (a toggle, a selection, a colour).
//! * [`pop`] `cubic-bezier(0.34, 1.56, 0.64, 1)`: overshoots a little and
//!   settles. Small things that appear: badges, switches, new graph nodes.
//!
//! Everything here stops moving when the system asks for less motion
//! (macOS *Reduce motion*, Windows *Animation effects* off, GNOME *Reduce
//! animation*): [`sync_reduce_motion`]
//! copies that setting into GPUI, whose animation and transition helpers
//! then render the end state straight away.
//!
//! The same tokens are handed to gpui-component ([`install`]) so its
//! dialogs, switches, tabs and collapsibles move on fuji's timing too.

use std::time::{Duration, Instant};

use gpui_kit::base::motion::{Easing, Spring, Transition, transition};
use gpui_kit::component::Theme;
use gpui_kit::{
    Animation, App, Div, ElementId, Entity, Hsla, Stateful, StatefulInteractiveElement as _, Styled as _,
    Window,
};

/// Hover, press and colour changes.
pub const FAST: Duration = Duration::from_millis(120);
/// Toggles, menus, popovers, tab switches and other small moves.
pub const TOGGLE: Duration = Duration::from_millis(240);
/// Panels sliding in and out, dialogs, toasts and cards.
pub const PANEL: Duration = Duration::from_millis(520);
/// Reveals: the graph's lanes drawing in, new commits arriving.
pub const REVEAL: Duration = Duration::from_millis(1100);

/// Control points of the three curves (CSS `cubic-bezier`).
pub const GROW_CURVE: [f32; 4] = [0.16, 1.0, 0.3, 1.0];
pub const SWAP_CURVE: [f32; 4] = [0.65, 0.0, 0.35, 1.0];
pub const POP_CURVE: [f32; 4] = [0.34, 1.56, 0.64, 1.0];

fn easing([x1, y1, x2, y2]: [f32; 4]) -> Easing {
    Easing::cubic_bezier(x1, y1, x2, y2).expect("motion curves have x in 0..=1")
}

/// Entrances, reveals, panels: fast start, long soft stop.
pub fn grow() -> Easing {
    easing(GROW_CURVE)
}

/// State changes in place: ease in and out.
pub fn swap() -> Easing {
    easing(SWAP_CURVE)
}

/// `curve` as a plain function, for GPUI's `Animation::with_easing` and for
/// painting code that eases its own clock.
pub fn ease_fn(curve: [f32; 4]) -> impl Fn(f32) -> f32 + Clone + 'static {
    let e = std::rc::Rc::new(easing(curve));
    move |t| e.sample(t.clamp(0.0, 1.0))
}

/// A one-shot GPUI [`Animation`] of `duration` on `curve`. GPUI skips it
/// (renders the end state) under Reduce motion.
pub fn animation(duration: Duration, curve: [f32; 4]) -> Animation {
    Animation::new(duration).with_easing(ease_fn(curve))
}

/// Transition policies for [`transition`]-driven values.
pub fn hover_policy() -> Transition {
    Transition::new(FAST).easing(swap())
}

/// Hands fuji's timings to gpui-component, whose dialogs, switches, tabs,
/// collapsibles, settings fades and resize handles read them from the
/// theme. Call after [`crate::theme::install`].
pub fn install(cx: &mut App) {
    Theme::update(cx, |theme| {
        let m = &mut theme.motion;
        m.duration_fast = FAST;
        m.duration_normal = TOGGLE;
        m.duration_slow = PANEL;
        m.easing_enter = grow();
        m.easing_exit = swap();
        m.easing_move = swap();
        m.spring_control = Spring::new(TOGGLE);
        m.spring_move = Spring::new(PANEL).with_damping(0.85).with_epsilon(0.1);
    });
    sync_reduce_motion(cx);
}

/// Copies the system's *Reduce motion* (macOS), *Animation effects*
/// (Windows) or *Reduce animation* (GNOME) into GPUI. Cheap; call it when the app
/// starts and whenever a window becomes active (the setting can change
/// while fuji runs).
pub fn sync_reduce_motion(cx: &mut App) {
    let reduce = system_reduce_motion();
    if cx.reduce_motion() != reduce {
        cx.set_reduce_motion(reduce);
    }
}

#[cfg(target_os = "macos")]
fn system_reduce_motion() -> bool {
    if let Some(forced) = forced_reduce_motion() {
        return forced;
    }
    use objc2_app_kit::NSWorkspace;
    // Safe to read on the main thread, where GPUI calls us.
    NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion()
}

#[cfg(windows)]
fn system_reduce_motion() -> bool {
    if let Some(forced) = forced_reduce_motion() {
        return forced;
    }
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SPI_GETCLIENTAREAANIMATION, SystemParametersInfoW,
    };
    // Settings ▸ Accessibility ▸ Visual effects ▸ Animation effects.
    let mut on: i32 = 1;
    // SAFETY: SPI_GETCLIENTAREAANIMATION writes one BOOL to the pointer.
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            (&mut on as *mut i32).cast(),
            0,
        )
    };
    ok != 0 && on == 0
}

#[cfg(all(unix, not(target_os = "macos")))]
fn system_reduce_motion() -> bool {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};
    if let Some(forced) = forced_reduce_motion() {
        return forced;
    }
    // GNOME's (and most GTK desktops') *Reduce animation* switch. Read at
    // most every few seconds: this runs whenever a window becomes active.
    static CACHE: Mutex<Option<(Instant, bool)>> = Mutex::new(None);
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, value)) = *cache
        && at.elapsed() < Duration::from_secs(5)
    {
        return value;
    }
    let value = git_core::tools::find("gsettings").is_some_and(|gsettings| {
        let mut cmd = git_core::tools::command(&gsettings);
        cmd.args(["get", "org.gnome.desktop.interface", "enable-animations"])
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        cmd.output()
            .ok()
            .filter(|o| o.status.success())
            .is_some_and(|o| String::from_utf8_lossy(&o.stdout).trim() == "false")
    });
    *cache = Some((Instant::now(), value));
    value
}

#[cfg(not(any(unix, windows)))]
fn system_reduce_motion() -> bool {
    forced_reduce_motion().unwrap_or(false)
}

/// `FUJI_REDUCE_MOTION=1` (or `0`) overrides the system setting, for
/// testing and screenshots.
fn forced_reduce_motion() -> Option<bool> {
    std::env::var_os("FUJI_REDUCE_MOTION").map(|v| v != "0")
}

/// A colour with no alpha, for fading `color` in from nothing.
pub fn clear(color: Hsla) -> Hsla {
    Hsla { a: 0.0, ..color }
}

/// A row or button background that fades (120ms) instead of snapping, in
/// place of GPUI's instant `.hover(|s| s.bg(..))` and `.when(selected,
/// |d| d.bg(..))`. `rest` is the background with the pointer away (`None`:
/// none), `hover` the one under it (`None`: hovering changes nothing).
/// Worked out in two steps, for lists that work out their rows' colours
/// before building them (while the rows borrow the app).
pub struct Fade {
    pub bg: Hsla,
    hovered: Entity<bool>,
}

/// This frame's colour of a [`fade`] background.
pub fn fade(
    key: impl Into<ElementId>,
    rest: Option<Hsla>,
    hover: Option<Hsla>,
    window: &mut Window,
    cx: &mut App,
) -> Fade {
    let key: ElementId = key.into();
    let hovered = window.use_keyed_state(
        ElementId::NamedChild(std::sync::Arc::new(key.clone()), "hovered".into()),
        cx,
        |_, _| false,
    );
    let target = bg_target(*hovered.read(cx), rest, hover);
    let bg = transition((key, "fade-bg"), target, hover_policy(), window, cx);
    Fade { bg, hovered }
}

impl Fade {
    /// Paints the colour on `el` and tracks the pointer for the next frame.
    pub fn apply(self, el: Stateful<Div>) -> Stateful<Div> {
        let hovered = self.hovered;
        el.bg(self.bg).on_hover(move |h, _, cx| {
            hovered.update(cx, |s, cx| {
                if *s != *h {
                    *s = *h;
                    cx.notify();
                }
            });
        })
    }
}

/// The colour [`fade`] heads for. "Nothing" is the visible colour made
/// transparent, so a fade only changes alpha rather than sweeping hue.
fn bg_target(hovered: bool, rest: Option<Hsla>, hover: Option<Hsla>) -> Hsla {
    match (hovered, rest, hover) {
        (true, _, Some(h)) => h,
        (_, Some(r), _) => r,
        (_, None, Some(h)) => clear(h),
        (_, None, None) => Hsla::transparent_black(),
    }
}

/// Linear progress of `now` through `start..start + duration`; `None` when
/// done.
pub fn linear_progress(start: Instant, now: Instant, duration: Duration) -> Option<f32> {
    let elapsed = now.saturating_duration_since(start);
    if duration.is_zero() || elapsed >= duration {
        return None;
    }
    Some(elapsed.as_secs_f32() / duration.as_secs_f32())
}

/// A number fuji moves by hand, such as how far a panel has slid in:
/// `from` to `to` over `duration` on `curve`. [`Tween::retarget`] turns it
/// round mid-flight from wherever it is, so a quick double toggle never
/// jumps.
#[derive(Debug, Clone, Copy)]
pub struct Tween {
    from: f32,
    to: f32,
    start: Instant,
    duration: Duration,
    curve: [f32; 4],
}

impl Tween {
    /// A tween resting at `value`.
    pub fn settled(value: f32) -> Self {
        Self {
            from: value,
            to: value,
            start: Instant::now(),
            duration: Duration::ZERO,
            curve: GROW_CURVE,
        }
    }

    /// Where it is heading.
    pub fn target(&self) -> f32 {
        self.to
    }

    /// The value at `now`; the target under Reduce motion or once done.
    pub fn value_at(&self, now: Instant, reduce_motion: bool) -> f32 {
        if reduce_motion {
            return self.to;
        }
        match linear_progress(self.start, now, self.duration) {
            Some(t) => {
                let e = ease_fn(self.curve)(t);
                self.from + (self.to - self.from) * e
            }
            None => self.to,
        }
    }

    /// Whether it is still moving at `now` (callers keep asking for frames
    /// while it is).
    pub fn is_running_at(&self, now: Instant, reduce_motion: bool) -> bool {
        !reduce_motion
            && self.from != self.to
            && linear_progress(self.start, now, self.duration).is_some()
    }

    /// Heads for `to` from the current value over `duration` on `curve`.
    pub fn retarget(
        &mut self,
        to: f32,
        duration: Duration,
        curve: [f32; 4],
        now: Instant,
        reduce_motion: bool,
    ) {
        if to == self.to {
            return;
        }
        let from = self.value_at(now, reduce_motion);
        *self = Self {
            from,
            to,
            start: now,
            duration,
            curve,
        };
    }

    /// A panel sliding in (`to` 1) or out (`to` 0): [`PANEL`] long, on
    /// [`grow`] in and [`swap`] out.
    pub fn slide(&mut self, shown: bool, now: Instant, reduce_motion: bool) {
        let (to, curve) = if shown {
            (1.0, GROW_CURVE)
        } else {
            (0.0, SWAP_CURVE)
        };
        self.retarget(to, PANEL, curve, now, reduce_motion);
    }
}

/// How far a staggered item `i` of `n` is along a sweep at overall progress
/// `p` (`0..=1`): items start one after another and each takes `span` of the
/// sweep. Used for the graph's lanes drawing down the visible rows.
pub fn stagger(p: f32, i: usize, n: usize, span: f32) -> f32 {
    if n == 0 {
        return 1.0;
    }
    let span = span.clamp(0.01, 1.0);
    let start = (1.0 - span) * (i as f32 / n.max(1) as f32);
    ((p - start) / span).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curves_start_and_end_in_place() {
        for c in [GROW_CURVE, SWAP_CURVE, POP_CURVE] {
            let f = ease_fn(c);
            assert!(f(0.0).abs() < 1e-3);
            assert!((f(1.0) - 1.0).abs() < 1e-3);
        }
    }

    #[test]
    fn grow_leads_swap_is_symmetric_pop_overshoots() {
        let (g, s, p) = (ease_fn(GROW_CURVE), ease_fn(SWAP_CURVE), ease_fn(POP_CURVE));
        // grow covers most of the way early.
        assert!(g(0.25) > 0.6);
        // swap is slow at both ends and half way at the middle.
        assert!(s(0.1) < 0.05 && (s(0.5) - 0.5).abs() < 0.02 && s(0.9) > 0.95);
        // pop passes its target before settling.
        assert!((0..100).map(|i| p(i as f32 / 100.0)).any(|v| v > 1.02));
    }

    #[test]
    fn durations_follow_the_scale() {
        assert!(FAST < TOGGLE && TOGGLE < PANEL && PANEL < REVEAL);
        assert_eq!(REVEAL.as_millis(), 1100);
    }

    #[test]
    fn progress_ends_with_the_duration() {
        let t0 = Instant::now();
        assert_eq!(linear_progress(t0, t0, PANEL), Some(0.0));
        let mid = linear_progress(t0, t0 + PANEL / 2, PANEL).unwrap();
        assert!((mid - 0.5).abs() < 1e-3);
        assert_eq!(linear_progress(t0, t0 + PANEL, PANEL), None);
        assert_eq!(linear_progress(t0, t0, Duration::ZERO), None);
    }

    #[test]
    fn stagger_sweeps_in_order() {
        // At the start nothing is drawn, at the end everything is.
        assert_eq!(stagger(0.0, 0, 10, 0.3), 0.0);
        assert_eq!(stagger(1.0, 9, 10, 0.3), 1.0);
        // Earlier rows are always at least as far along as later ones.
        for k in 0..=20 {
            let p = k as f32 / 20.0;
            let v: Vec<f32> = (0..10).map(|i| stagger(p, i, 10, 0.3)).collect();
            assert!(v.windows(2).all(|w| w[0] >= w[1]));
        }
    }
    #[test]
    fn fade_targets() {
        let sel = Hsla { h: 0.6, s: 0.5, l: 0.5, a: 1.0 };
        let hov = Hsla { h: 0.6, s: 0.1, l: 0.9, a: 0.5 };
        assert_eq!(bg_target(false, None, Some(hov)), clear(hov));
        assert_eq!(bg_target(true, None, Some(hov)), hov);
        assert_eq!(bg_target(true, Some(sel), None), sel);
        assert_eq!(bg_target(false, Some(sel), Some(hov)), sel);
    }

    #[test]
    fn tween_slides_and_turns_round_without_jumping() {
        let t0 = Instant::now();
        let mut tw = Tween::settled(0.0);
        assert!(!tw.is_running_at(t0, false));
        tw.slide(true, t0, false);
        assert_eq!(tw.value_at(t0, false), 0.0);
        assert!(tw.is_running_at(t0 + PANEL / 4, false));
        let mid = tw.value_at(t0 + PANEL / 4, false);
        assert!(mid > 0.3 && mid < 1.0, "grow leads: {mid}");
        assert_eq!(tw.value_at(t0 + PANEL, false), 1.0);
        // Turning round mid-flight starts from where it was.
        let t1 = t0 + PANEL / 4;
        tw.slide(false, t1, false);
        assert!((tw.value_at(t1, false) - mid).abs() < 1e-4);
        assert_eq!(tw.value_at(t1 + PANEL, false), 0.0);
        // Reduce motion: straight to the end.
        let mut tw = Tween::settled(1.0);
        tw.slide(false, t0, true);
        assert_eq!(tw.value_at(t0, true), 0.0);
        assert!(!tw.is_running_at(t0, true));
    }
}
