// The dithered Mt Fuji scene of the app's Pixel style (crates/app/src/pixel.rs),
// ported so the site and the app share one look. Every cell gets a tone
// between paper (0) and ink (3); a 4×4 Bayer matrix dithers the tones into
// flat levels, and CSS variables give the levels their colours, so the scene
// follows light and dark mode. Level 0 is paper and is left transparent.

export const HIGHLIGHT = 4; // snow
export const SUN = 5; // the sun (the app paints it as snow)

export type SceneOptions = {
  /** Horizontal position of the summit, 0..1. */
  peak?: number;
  /** Multiplies the sky's tone: below 1 keeps text over the sky readable. */
  sky?: number;
  /** Fade to paper at the left, right and top edges too (always at the bottom). */
  fadeEdges?: boolean;
  /** Size of the trees in the lower left and right corners, in scene heights; 0: none. */
  treesLeft?: number;
  treesRight?: number;
};

const BAYER = [
  [0, 8, 2, 10],
  [12, 4, 14, 6],
  [3, 11, 1, 9],
  [15, 7, 13, 5],
];

const bayer = (x: number, y: number) => (BAYER[y % 4][x % 4] + 0.5) / 16;

export function dither(tone: number, x: number, y: number): number {
  return Math.min(3, Math.max(0, Math.round(tone + bayer(x, y) - 0.5)));
}

function hash(x: number, y: number, seed: number): number {
  let h = (Math.imul(x, 0x8da6b343) ^ Math.imul(y, 0xd8163841) ^ Math.imul(seed, 0xcb1ab31f)) >>> 0;
  h = (h ^ (h >>> 13)) >>> 0;
  h = Math.imul(h, 0x5bd1e995) >>> 0;
  h = (h ^ (h >>> 15)) >>> 0;
  return (h & 0xffff) / 65535;
}

function noise(u: number, v: number, scale: number, seed: number): number {
  const x = u / scale;
  const y = v / scale;
  const x0 = Math.floor(x);
  const y0 = Math.floor(y);
  const fx = x - x0;
  const fy = y - y0;
  const sx = fx * fx * (3 - 2 * fx);
  const sy = fy * fy * (3 - 2 * fy);
  const a = hash(x0, y0, seed);
  const b = hash(x0 + 1, y0, seed);
  const c = hash(x0, y0 + 1, seed);
  const d = hash(x0 + 1, y0 + 1, seed);
  const top = a + (b - a) * sx;
  const bottom = c + (d - c) * sx;
  return top + (bottom - top) * sy;
}

const fbm = (u: number, v: number, scale: number, seed: number) =>
  0.65 * noise(u, v, scale, seed) + 0.35 * noise(u, v, scale / 2.3, (seed ^ 0x9e37) >>> 0);

function smoothstep(e0: number, e1: number, x: number) {
  const t = Math.min(1, Math.max(0, (x - e0) / (e1 - e0)));
  return t * t * (3 - 2 * t);
}

/** The scene as `w × h` levels, row by row. */
export function renderScene(w: number, h: number, seed = 0, opts: SceneOptions = {}): Uint8Array {
  const peak = opts.peak ?? 0.5;
  const skyScale = opts.sky ?? 1;
  const fadeEdges = opts.fadeEdges ?? true;
  const treesLeft = opts.treesLeft ?? 0.78;
  const treesRight = opts.treesRight ?? 0.78;
  const aspect = w / h;
  const out = new Uint8Array(w * h);

  const sunU = Math.min(0.92, peak + 0.3) + (hash(1, 0, seed) - 0.5) * 0.08;
  const sunV = 0.24 + (hash(2, 0, seed) - 0.5) * 0.08;

  for (let yi = 0; yi < h; yi++) {
    for (let xi = 0; xi < w; xi++) {
      const u = (xi + 0.5) / w;
      const v = (yi + 0.5) / h;
      const x = u * aspect;
      const du = (u - sunU) * aspect;
      const dv = v - sunV;
      const sunD = Math.sqrt(du * du + dv * dv);

      const d = Math.max(Math.abs(u - peak) - 0.03, 0);
      const ridge = 0.26 + 0.58 * Math.pow(d / 0.36, 0.6);
      const hill = 0.72 + 0.04 * Math.sin(u * 7 + seed * 0.37) + 0.05 * noise(u, 0.5, 0.2, seed);

      let level = -1;
      let tone: number;
      if (v > hill) {
        const grass = noise(x * 1.5, v * 5, 0.05, seed ^ 7);
        tone = 1.35 + (v - hill) * 3.5 + (grass - 0.5) * 1.2;
      } else if (v > ridge) {
        const snowLine =
          0.4 + 0.05 * noise(u, 0.1, 0.03, seed ^ 3) - 0.035 * Math.abs(Math.sin((u - peak) * 80));
        if (v < snowLine) {
          level = HIGHLIGHT;
          tone = 0;
        } else {
          const edge = peak + 0.06 * (v - ridge) + 0.03 * (noise(0.3, v, 0.06, seed ^ 9) - 0.5);
          const shade = u < edge ? 2.05 : 2.85;
          const streak = noise(u * 3, v * 0.6, 0.03, seed ^ 5);
          tone = shade + (streak - 0.5) * 0.8 + (v - ridge) * 0.5;
        }
      } else {
        tone = (1.9 - 1.3 * v) * skyScale;
        const cloud = fbm(x * 0.55, v * 2.2, 0.16, seed ^ 11);
        if (cloud > 0.58 && v < 0.66) tone = Math.max(0.1, 0.2 + (0.72 - cloud) * 3) * skyScale;
        if (sunD < 0.06) level = SUN;
        else if (sunD < 0.1) tone = Math.min(tone, 0.5);
      }

      if (treesLeft > 0 || treesRight > 0) {
        const near = (cx: number, size: number) => {
          if (size <= 0) return 0;
          const dx = x - cx;
          const dy = v - 1.05;
          return Math.max(0, 1 - Math.sqrt(dx * dx + dy * dy) / size);
        };
        const corner = Math.max(near(0, treesLeft), near(aspect, treesRight));
        if (corner > 0 && fbm(x * 1.2, v * 1.2, 0.07, seed ^ 13) > 0.7 - corner * 0.9) {
          level = -1;
          tone = 3;
        }
      }

      if (level < 0) {
        const ex = fadeEdges ? Math.abs(2 * u - 1) : 0;
        const ey = fadeEdges ? Math.abs(2 * v - 1) : Math.max(0, 2 * v - 1);
        const r = Math.pow(Math.pow(ex, 6) + Math.pow(ey, 6), 1 / 6);
        const fade = 1 - smoothstep(0.82, 1, r);
        level = dither(tone * fade, xi, yi);
      }
      out[yi * w + xi] = level;
    }
  }
  return out;
}

/** Paints `levels` into `canvas` (one canvas pixel per cell); `colors[i]` is level i + 1. */
export function paintScene(canvas: HTMLCanvasElement, w: number, h: number, levels: Uint8Array, colors: string[]) {
  canvas.width = w;
  canvas.height = h;
  const ctx = canvas.getContext("2d");
  if (!ctx) return;
  ctx.clearRect(0, 0, w, h);
  for (let y = 0; y < h; y++) {
    let x = 0;
    while (x < w) {
      const level = levels[y * w + x];
      const start = x;
      while (x < w && levels[y * w + x] === level) x++;
      if (level === 0) continue;
      ctx.fillStyle = colors[level - 1];
      ctx.fillRect(start, y, x - start, 1);
    }
  }
}
