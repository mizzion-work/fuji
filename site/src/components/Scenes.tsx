import { DownloadButton } from "./ui";
import { site } from "../site.config";

/* ── A small diff, drawn the way fuji draws it ─────────────────────────── */

type Row = { k: " " | "+" | "-"; n: [number | "", number | ""]; t: string; staged?: boolean };
const ROWS: Row[] = [
  { k: " ", n: [12, 12], t: "pub fn nights(a: u32, b: u32) -> u32 {" },
  { k: "-", n: [13, ""], t: "    b - a" },
  { k: "+", n: ["", 13], t: "    b.saturating_sub(a)", staged: true },
  { k: " ", n: [14, 14], t: "}" },
  { k: " ", n: [15, 15], t: "" },
  { k: "+", n: ["", 16], t: "pub const TZ: &str = \"Asia/Bangkok\";", staged: true },
  { k: "+", n: ["", 17], t: "// TODO: read from config" },
];

export function MiniDiff() {
  return (
    <div className="window-shadow overflow-hidden rounded-xl bg-card font-mono text-[12.5px]">
      <div className="flex items-center gap-2 border-b border-line px-4 py-2.5">
        <span className="flex gap-1.5">
          <i className="size-2.5 rounded-full bg-line" />
          <i className="size-2.5 rounded-full bg-line" />
          <i className="size-2.5 rounded-full bg-line" />
        </span>
        <span className="ml-3 font-sans text-[13px] font-medium">src/booking.rs</span>
        <span className="ml-auto flex overflow-hidden rounded-md border border-line font-sans text-[11px]">
          <span className="bg-paper px-2 py-0.5 text-ink">Unified</span>
          <span className="px-2 py-0.5 text-muted">Split</span>
          <span className="px-2 py-0.5 text-muted">Syntax</span>
        </span>
      </div>
      <div className="flex items-center justify-between bg-paper/70 px-4 py-1.5 text-[11px] text-muted">
        <span>@@ -12,4 +12,6 @@</span>
        <span className="font-sans">2 of 3 lines staged</span>
      </div>
      <div className="overflow-x-auto py-1">
        <div className="w-max min-w-full">
        {ROWS.map((r, i) => {
          const tone =
            r.k === "+" ? "bg-add/10 dark:bg-add/15" : r.k === "-" ? "bg-del/10 dark:bg-del/15" : "";
          const mark = r.k === "+" ? "text-add" : r.k === "-" ? "text-del" : "text-transparent";
          return (
            <div key={i} className={`group flex items-center ${tone}`}>
              <span className="flex w-8 justify-center">
                {r.k !== " " && (
                  <span
                    className={`grid size-3.5 place-items-center rounded-[4px] border text-[9px] ${
                      r.staged ? "border-navy bg-navy text-white dark:border-[#8fb2d9] dark:bg-[#8fb2d9] dark:text-navy-deep" : "border-muted/50"
                    }`}
                    title={r.staged ? "Staged" : "Not staged"}
                  >
                    {r.staged ? "✓" : ""}
                  </span>
                )}
              </span>
              <span className="w-8 select-none text-right text-muted/70">{r.n[0]}</span>
              <span className="w-8 select-none text-right text-muted/70">{r.n[1]}</span>
              <span className={`w-6 select-none text-center font-bold ${mark}`}>{r.k === "-" ? "−" : r.k}</span>
              <span className="whitespace-pre pr-4">{r.t}</span>
            </div>
          );
        })}
        </div>
      </div>
      <div className="flex items-center gap-3 border-t border-line px-4 py-2.5 font-sans text-[12px] text-muted">
        <span className="flex items-center gap-1.5">
          <b className="text-add">+</b> added in blue
        </span>
        <span className="flex items-center gap-1.5">
          <b className="text-del">−</b> removed in orange
        </span>
      </div>
    </div>
  );
}

/* ── Agents: each worktree is a trail up the mountain ──────────────────── */

const TRAILS = [
  { x: 150, start: 330, top: 120, merged: true, color: "var(--color-add)", label: "agent-1", branch: "fix/timezone", status: "✓ merged" },
  { x: 270, start: 370, top: 150, merged: false, color: "var(--color-del)", label: "agent-2", branch: "feature/search", status: "● running" },
  { x: 390, start: 410, top: 180, merged: false, color: "var(--color-sun)", label: "agent-3", branch: "docs/deploy", status: "◆ needs you" },
];

export function AgentTrails() {
  return (
    <div className="relative overflow-hidden rounded-2xl border border-line bg-card">
      <div className="grid-paper absolute inset-0" />
      <svg viewBox="0 0 480 460" className="relative w-full" role="img" aria-label="Three agents working in their own worktrees. One is merged into main, one is running, one needs you.">
        {/* faint mountain behind the trails */}
        <path
          d="M10,450 C120,440 170,350 200,190 L232,182 L240,192 L248,182 L280,190 C310,350 360,440 470,450 Z"
          style={{ fill: "var(--fuji)", opacity: 0.08 }}
        />
        {/* main trunk */}
        <path d="M60,440 L60,40" pathLength={1} className="trail-draw" stroke="var(--accent)" strokeWidth={3} fill="none" />
        {TRAILS.map((t, i) => {
          const d =
            `M60,${t.start} C60,${t.start - 25} ${t.x},${t.start - 15} ${t.x},${t.start - 50} L${t.x},${t.top + 40}` +
            (t.merged ? ` C${t.x},${t.top} 60,${t.top + 10} 60,${t.top - 20}` : ` L${t.x},${t.top}`);
          const mid = (t.start - 50 + t.top + 40) / 2;
          return (
            <g key={t.label}>
              <path d={d} pathLength={1} className="trail-draw" stroke={t.color} strokeWidth={2.5} fill="none" style={{ animationDelay: `${0.4 + i * 0.25}s` }} />
              {[t.start - 70, t.top + 60].map((y) => (
                <circle key={y} cx={t.x} cy={y} r={5} fill="var(--card)" stroke={t.color} strokeWidth={2.5} />
              ))}
              {!t.merged && (
                <circle
                  cx={t.x}
                  cy={t.top}
                  r={7}
                  fill={t.status.startsWith("◆") ? t.color : "var(--card)"}
                  stroke={t.color}
                  strokeWidth={2.5}
                  className="breathe"
                  style={{ transformOrigin: `${t.x}px ${t.top}px` }}
                />
              )}
              <g transform={`translate(${t.x - 52} ${mid - 26})`}>
                <rect width={104} height={52} rx={9} fill="var(--card)" stroke="var(--line)" />
                <text x={10} y={17} fontSize={11} fontWeight={600} fill="var(--ink)" fontFamily="var(--font-sans)">
                  {t.label}
                </text>
                <text x={10} y={31} fontSize={9.5} fill="var(--muted)" fontFamily="var(--font-mono)">
                  {t.branch}
                </text>
                <text x={10} y={45} fontSize={9.5} fill="var(--ink)" fontFamily="var(--font-mono)">
                  {t.status}
                </text>
              </g>
            </g>
          );
        })}
        {/* trunk commits */}
        {[420, 360, 290, 220, 150, 80].map((y) => (
          <circle key={y} cx={60} cy={y} r={5} fill="var(--accent)" />
        ))}
        <circle cx={60} cy={40} r={9} fill="var(--color-sun)" className="breathe" style={{ transformOrigin: "60px 40px" }} />
        <text x={78} y={44} fontSize={12} fontWeight={600} fill="var(--ink)" fontFamily="var(--font-sans)">
          main
        </text>
      </svg>
    </div>
  );
}

/* ── Pull requests: a small list, drawn ───────────────────────────────── */

const PRS = [
  { n: 42, title: "Search: Thai word segmentation", branch: "feature/search", who: "MT", checks: "✓ checks passed", review: "Approved", tone: "add" },
  { n: 41, title: "Payments: tax calculation", branch: "feature/payments", who: "NC", checks: "● checks running", review: "Review requested", tone: "muted" },
  { n: 39, title: "Docs: deployment notes", branch: "docs/deploy", who: "PS", checks: "✕ 1 check failed", review: "Changes requested", tone: "del" },
] as const;

export function MiniPRs() {
  return (
    <div className="window-shadow overflow-hidden rounded-xl border border-line bg-card text-left" role="img" aria-label="A list of three pull requests with their checks and reviews">
      <div className="flex items-center gap-2 border-b border-line px-4 py-2.5">
        <span className="flex gap-1.5">
          <i className="size-2.5 rounded-full bg-line" />
          <i className="size-2.5 rounded-full bg-line" />
          <i className="size-2.5 rounded-full bg-line" />
        </span>
        <span className="ml-2 font-sans text-[13px] font-medium">Pull Requests</span>
        <span className="ml-auto flex gap-1 rounded-md border border-line p-0.5 font-sans text-[11px] text-muted">
          <span className="rounded bg-bg px-2 py-0.5 text-ink">Open</span>
          <span className="px-2 py-0.5">Mine</span>
          <span className="px-2 py-0.5">Review requested</span>
        </span>
      </div>
      <ul>
        {PRS.map((pr, i) => (
          <li key={pr.n} className={`flex items-start gap-3 border-b border-line px-4 py-3 last:border-b-0 ${i === 0 ? "bg-bg/60" : ""}`}>
            <span className="mt-0.5 grid size-7 shrink-0 place-items-center rounded-full bg-navy text-[10px] font-semibold text-snow">{pr.who}</span>
            <div className="min-w-0 flex-1">
              <p className="truncate font-sans text-[13.5px] font-medium">
                <span className="text-muted">#{pr.n}</span> {pr.title}
              </p>
              <p className="mt-0.5 font-mono text-[11px] text-muted">{pr.branch} → main</p>
              <p className="mt-1.5 flex flex-wrap gap-x-3 gap-y-1 font-sans text-[11.5px]">
                <span className={pr.tone === "add" ? "text-add" : pr.tone === "del" ? "text-del" : "text-muted"}>{pr.checks}</span>
                <span className="text-muted">{pr.review}</span>
              </p>
            </div>
          </li>
        ))}
      </ul>
      <div className="flex items-center gap-2 border-t border-line bg-bg/60 px-4 py-2.5 font-sans text-[12px]">
        <span className="text-muted">#42 ready to merge</span>
        <span className="ml-auto rounded-md border border-line px-2.5 py-1">Check Out Branch</span>
        <span className="rounded-md bg-navy px-2.5 py-1 text-snow dark:bg-snow dark:text-navy-deep">Squash and merge</span>
      </div>
    </div>
  );
}

/* ── The summit: download ──────────────────────────────────────────────── */

export function Summit() {
  return (
    <section id="download" className="sky relative overflow-hidden">
      <div className="grid-paper pointer-events-none absolute inset-0 [mask-image:linear-gradient(to_bottom,transparent,black_30%,transparent)]" />
      <svg viewBox="0 0 1600 560" preserveAspectRatio="xMidYMax slice" className="absolute inset-0 h-full w-full" aria-hidden="true">
        <defs>
          <radialGradient id="s-glow">
            <stop offset="0" style={{ stopColor: "var(--glow)" }} />
            <stop offset="1" style={{ stopColor: "var(--glow)", stopOpacity: 0 }} />
          </radialGradient>
        </defs>
        <g className="breathe" style={{ transformOrigin: "800px 450px", transformBox: "view-box" }}>
          <circle cx={800} cy={450} r={460} fill="url(#s-glow)" />
        </g>
        <circle cx={800} cy={470} r={130} style={{ fill: "var(--color-sun)" }} />
        {/* the crater rim seen from just below the top */}
        <path
          d="M0,560 L0,480 C260,462 470,430 600,410 C660,402 700,404 740,416 L770,408 L800,420 L830,408 L860,416 C900,404 940,402 1000,410 C1130,430 1340,462 1600,480 L1600,560 Z"
          style={{ fill: "var(--fuji)" }}
        />
        <path
          d="M240,480 C380,462 500,436 600,410 C660,402 700,404 740,416 L770,408 L800,420 L830,408 L860,416 C900,404 940,402 1000,410 C1100,436 1220,462 1360,480 C1250,486 1180,478 1120,494 C1060,472 1010,490 960,476 C900,494 860,472 800,490 C740,472 700,494 640,476 C590,490 540,472 480,494 C420,478 350,486 240,480 Z"
          style={{ fill: "var(--cap)" }}
        />
        <path d="M0,560 L0,530 C400,520 1200,520 1600,530 L1600,560 Z" style={{ fill: "var(--paper)" }} />
      </svg>
      <div className="relative mx-auto flex max-w-3xl flex-col items-center px-5 pb-[23rem] pt-24 text-center sm:px-6 sm:pb-96 sm:pt-36">
        <p className="font-mono text-xs uppercase tracking-[0.3em] text-muted">Summit · 3,776 m</p>
        <h2 className="mt-5 font-display text-[clamp(2.2rem,5vw,3.8rem)] font-semibold leading-[1.05] tracking-[-0.035em]">
          The view is better from here.
        </h2>
        <p className="mt-5 max-w-lg text-lg text-muted">
          fuji for macOS, Linux and Windows. Checked downloads, updated in place.
        </p>
        <div className="mt-9 flex w-full justify-center">
          <DownloadButton big center />
        </div>
        <a href="/download" className="mt-6 text-sm text-muted underline decoration-line underline-offset-4 transition hover:text-ink">
          Install notes, update channels and building from source
        </a>
      </div>
    </section>
  );
}
