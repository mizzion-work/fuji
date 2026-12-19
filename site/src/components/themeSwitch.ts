// The Light ↔ Dark switch, as in the app (crates/app/src/theme_switch.rs):
// the page takes the new theme at once and the old one stays on top as a
// sheet; the new theme shows through a hole shaped like the icon's mountain
// and sun, which pops up in the middle, holds, then grows until it covers the
// window. Built on the View Transitions API; where that is missing the
// colours fade instead, and under Reduce Motion the theme just changes.

// The shape, in the icon's 1024 × 1024 space (same points as the app).
const SHAPE_SVG =
  '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1024 1024">' +
  '<path d="M170 742C322 716 392 540 428 360L480 350L512 374L544 350L596 360C632 540 702 716 854 742Z" fill="#fff"/>' +
  '<circle cx="726" cy="276" r="104" fill="#fff"/></svg>';
const MASK = `url("data:image/svg+xml,${encodeURIComponent(SHAPE_SVG)}")`;

const SHAPE_W = 854 - 170; // the shape's width in icon units
const ANCHOR = { x: 512, y: 594 }; // the point that sits at the window's centre
const ANCHOR_CLEARANCE = 140; // icon units around the anchor the shape surely covers
const HOLD_SHARE = 0.3; // the shape's width while it holds, of the longer side

const PANEL_MS = 520;
const TOGGLE_MS = 240;
const PHASES: [number, number] = [0.18, 0.55];
const QUICK_PHASES: [number, number] = [0.25, 0.4];
const QUICK_WINDOW_MS = 3 * 60 * 1000;

let lastStart = 0;

function bezier([x1, y1, x2, y2]: [number, number, number, number]) {
  const at = (a: number, b: number, t: number) => 3 * a * t * (1 - t) ** 2 + 3 * b * t * t * (1 - t) + t ** 3;
  return (x: number) => {
    let lo = 0;
    let hi = 1;
    for (let i = 0; i < 24; i++) {
      const mid = (lo + hi) / 2;
      if (at(x1, x2, mid) < x) lo = mid;
      else hi = mid;
    }
    return at(y1, y2, (lo + hi) / 2);
  };
}
const grow = bezier([0.16, 1, 0.3, 1]);
const swap = bezier([0.65, 0, 0.35, 1]);

/** The mask's size and position for a shape `width` px wide, anchored at the centre. */
function frame(width: number, w: number, h: number, offset: number): Keyframe {
  const box = (width * 1024) / SHAPE_W;
  const x = w / 2 - (ANCHOR.x / 1024) * box;
  const y = h / 2 - (ANCHOR.y / 1024) * box;
  return { offset, maskSize: `${box}px ${box}px`, maskPosition: `${x}px ${y}px` };
}

function keyframes(quick: boolean, w: number, h: number): Keyframe[] {
  const [a, b] = quick ? QUICK_PHASES : PHASES;
  const hold = HOLD_SHARE * Math.max(w, h);
  const end = (Math.hypot(w, h) / 2 / ANCHOR_CLEARANCE) * SHAPE_W * 1.1;
  const out: Keyframe[] = [];
  const steps = 8;
  for (let i = 0; i <= steps; i++) {
    const t = i / steps;
    out.push(frame(hold * grow(t), w, h, a * t));
  }
  out.push(frame(hold, w, h, b));
  for (let i = 1; i <= steps * 2; i++) {
    const t = i / (steps * 2);
    out.push(frame(hold * (end / hold) ** swap(t), w, h, b + (1 - b) * t));
  }
  return out;
}

/** Runs `apply` (which flips the theme) with the mountain-and-sun reveal. */
export function switchTheme(apply: () => void) {
  const root = document.documentElement;
  const reduce = matchMedia("(prefers-reduced-motion: reduce)").matches;
  const doc = document as Document & { startViewTransition?: (cb: () => void) => { ready: Promise<void> } };
  if (reduce) {
    apply();
    return;
  }
  if (!doc.startViewTransition || !("animate" in root)) {
    root.classList.add("theme-fade");
    apply();
    window.setTimeout(() => root.classList.remove("theme-fade"), 600);
    return;
  }
  const now = performance.now();
  const quick = lastStart > 0 && now - lastStart < QUICK_WINDOW_MS;
  lastStart = now;
  root.classList.add("theme-switching");
  root.style.setProperty("--theme-mask", MASK);
  const vt = doc.startViewTransition(apply);
  vt.ready
    .then(() => {
      const anim = root.animate(keyframes(quick, innerWidth, innerHeight), {
        duration: quick ? TOGGLE_MS : PANEL_MS,
        easing: "linear",
        fill: "both",
        pseudoElement: "::view-transition-new(root)",
      });
      return anim.finished;
    })
    .catch(() => {})
    .finally(() => root.classList.remove("theme-switching"));
}
