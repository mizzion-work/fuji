import { useEffect, useRef } from "react";

// The mountain is drawn from the same outline as fuji's app icon
// (crates/app/assets/icon/fuji.svg), scaled 1.15x into a 1600x760 scene.
const FUJI =
  "M170,742 C322,716 392,540 428,360 L480,350 L512,374 L544,350 L596,360 C632,540 702,716 854,742 Z";
const CAP =
  "M395.8,486.0 C408.9,445.5 419.4,402.9 428.0,360.0 L480,350 L512,374 L544,350 L596,360 C604.6,402.9 615.1,445.5 628.2,486.0 L570.1,556.0 L512.0,494.0 L453.9,556.0 Z";
// Right-hand face in shadow, so the cone reads as a volume, not a cut-out.
const SHADE =
  "M512,374 L544,350 L596,360 C632,540 702,716 854,742 L560,742 C548,640 530,520 512,374 Z";

// Deterministic stars so server and client render the same sky.
function stars(n: number) {
  let s = 7;
  const r = () => ((s = (s * 16807) % 2147483647) / 2147483647);
  return Array.from({ length: n }, (_, i) => ({
    x: r() * 1600,
    y: r() * 380,
    rad: 0.6 + r() * 1.3,
    d: (i % 7) * 0.6,
  }));
}
const STARS = stars(70);

function MistBand({ y, scale = 1 }: { y: number; scale?: number }) {
  // Two identical halves so a -50% drift loops without a seam.
  const half = (ox: number) => (
    <g transform={`translate(${ox} 0)`}>
      <ellipse cx={180} cy={y} rx={260 * scale} ry={16 * scale} />
      <ellipse cx={560} cy={y + 14} rx={200 * scale} ry={12 * scale} />
      <ellipse cx={930} cy={y - 6} rx={300 * scale} ry={18 * scale} />
      <ellipse cx={1340} cy={y + 10} rx={230 * scale} ry={13 * scale} />
    </g>
  );
  return (
    <>
      {half(0)}
      {half(1600)}
    </>
  );
}

/** Parallax: each layer drifts at its own speed while the hero is on screen. */
function useParallax(root: React.RefObject<SVGSVGElement | null>) {
  useEffect(() => {
    const el = root.current;
    if (!el || matchMedia("(prefers-reduced-motion: reduce)").matches) return;
    const layers = Array.from(el.querySelectorAll<SVGGElement>("[data-depth]"));
    let raf = 0;
    const onScroll = () => {
      cancelAnimationFrame(raf);
      raf = requestAnimationFrame(() => {
        const y = Math.min(window.scrollY, 900);
        for (const l of layers) l.style.transform = `translateY(${y * Number(l.dataset.depth)}px)`;
      });
    };
    onScroll();
    window.addEventListener("scroll", onScroll, { passive: true });
    return () => {
      window.removeEventListener("scroll", onScroll);
      cancelAnimationFrame(raf);
    };
  }, [root]);
}

export function Mountain({ className = "" }: { className?: string }) {
  const ref = useRef<SVGSVGElement>(null);
  useParallax(ref);
  return (
    <svg
      ref={ref}
      viewBox="0 0 1600 760"
      preserveAspectRatio="xMidYMax slice"
      className={className}
      aria-hidden="true"
    >
      <defs>
        <filter id="m-soft" x="-20%" y="-200%" width="140%" height="500%">
          <feGaussianBlur stdDeviation="9" />
        </filter>
        <radialGradient id="m-glow" cx="50%" cy="50%" r="50%">
          <stop offset="0" style={{ stopColor: "var(--glow)" }} />
          <stop offset="1" style={{ stopColor: "var(--glow)", stopOpacity: 0 }} />
        </radialGradient>
        <clipPath id="m-sun">
          <circle cx={676} cy={330} r={160} />
        </clipPath>
        <clipPath id="m-cone">
          <path d={FUJI} />
        </clipPath>
        <linearGradient id="m-fade" x1="0" x2="0" y1="0" y2="1">
          <stop offset="0.55" style={{ stopColor: "var(--fuji)", stopOpacity: 0 }} />
          <stop offset="1" style={{ stopColor: "var(--mid)", stopOpacity: 0.55 }} />
        </linearGradient>
      </defs>

      {/* night sky */}
      <g data-depth="0.05">
        {STARS.map((s, i) => (
          <circle
            key={i}
            cx={s.x}
            cy={s.y}
            r={s.rad}
            className={i % 3 === 0 ? "twinkle" : ""}
            style={{ fill: "var(--star)", animationDelay: `${s.d}s` }}
          />
        ))}
      </g>

      {/* sun with its glow, top right of the peak as in the icon */}
      <g data-depth="0.22">
        <g className="breathe" style={{ transformOrigin: "1199px 266px", transformBox: "view-box" }}>
          <circle cx={1199} cy={266} r={380} fill="url(#m-glow)" />
        </g>
        <circle cx={1199} cy={266} r={152} style={{ fill: "var(--color-sun)" }} />
      </g>

      {/* far range */}
      <g data-depth="0.16">
        <path
          d="M0,560 C140,532 250,500 380,516 C520,534 600,500 700,512 C820,526 900,540 1000,540 C1120,540 1200,500 1330,488 C1440,478 1520,500 1600,512 L1600,760 L0,760 Z"
          style={{ fill: "var(--far)" }}
        />
      </g>

      {/* the mountain */}
      <g data-depth="0.1">
        <g transform="translate(421 -113) scale(1.15)">
          <path
            d={FUJI}
            fill="none"
            strokeWidth={36}
            strokeLinejoin="round"
            clipPath="url(#m-sun)"
            style={{ stroke: "var(--sky-mid)" }}
          />
          <path d={FUJI} style={{ fill: "var(--fuji)" }} />
          <path d={SHADE} clipPath="url(#m-cone)" style={{ fill: "var(--fuji-shade)" }} />
          <path d={CAP} style={{ fill: "var(--cap)" }} />
          <path
            d="M512,374 L544,350 L596,360 C604.6,402.9 615.1,445.5 628.2,486.0 L570.1,556.0 L512.0,494.0 Z"
            style={{ fill: "var(--cap-shade)" }}
          />
          <path
            d={FUJI}
            fill="none"
            strokeWidth={44}
            strokeLinejoin="round"
            clipPath="url(#m-cone)"
            style={{ stroke: "var(--fuji)" }}
          />
          <path d={FUJI} fill="url(#m-fade)" />
        </g>
      </g>

      {/* mist drifting across the slopes */}
      <g data-depth="0.07">
        <g className="drift-slow" filter="url(#m-soft)" style={{ fill: "var(--mist)", transformBox: "fill-box" }}>
          <MistBand y={590} />
        </g>
      </g>

      {/* foothills */}
      <g data-depth="0.04">
        <path
          d="M0,650 C180,612 330,600 470,632 C610,664 760,690 900,700 C1100,712 1240,640 1400,630 C1500,624 1560,640 1600,646 L1600,760 L0,760 Z"
          style={{ fill: "var(--mid)" }}
        />
        <g className="drift-fast" filter="url(#m-soft)" style={{ fill: "var(--mist)", opacity: 0.6, transformBox: "fill-box" }}>
          <MistBand y={676} scale={0.8} />
        </g>
      </g>

      {/* the page itself is the foreground ridge */}
      <path
        d="M0,716 C220,694 470,728 760,720 C1060,712 1330,688 1600,704 L1600,760 L0,760 Z"
        style={{ fill: "var(--bg)" }}
      />
    </svg>
  );
}
