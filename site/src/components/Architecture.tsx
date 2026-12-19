/* ── Architecture: how fuji's pieces connect, drawn ───────────────────────
   Three columns: where you work (apps), the shared Rust crates, and what
   they talk to on your computer and beyond. Mirrors the Mermaid diagram in
   README.md; keep the two in step. */

type Box = { id: string; x: number; y: number; w: number; h: number; title: string; sub: string; kind: "app" | "crate" | "ext" };

const W = 215;
const COL = { app: 20, crate: 400, ext: 765 };

const BOXES: Box[] = [
  { id: "yama", x: COL.app, y: 20, w: W, h: 60, title: "yama", sub: "Terminal app · ratatui", kind: "app" },
  { id: "fuji", x: COL.app, y: 104, w: W, h: 200, title: "fuji", sub: "Desktop app · GPUI||Graph, staging, review|Terminal and live diff|Agent chat (ACP)|Board, containers", kind: "app" },
  { id: "phone", x: COL.app, y: 336, w: W, h: 64, title: "Fuji for phones", sub: "Native Shell · TSX + Rust", kind: "app" },

  { id: "core", x: COL.crate, y: 20, w: W, h: 96, title: "git-core", sub: "Graph, diff, staging|rebase, undo|worktree board + MCP", kind: "crate" },
  { id: "forge", x: COL.crate, y: 140, w: W, h: 60, title: "forge", sub: "Pull requests", kind: "crate" },
  { id: "updater", x: COL.crate, y: 228, w: W, h: 60, title: "updater", sub: "Stable and Beta channels", kind: "crate" },
  { id: "remote", x: COL.crate, y: 322, w: W, h: 78, title: "remote", sub: "Pairing and protocol|iroh host and client", kind: "crate" },

  { id: "git", x: COL.ext, y: 6, w: W, h: 56, title: "git CLI", sub: "The git you already have", kind: "ext" },
  { id: "board", x: COL.ext, y: 76, w: W, h: 56, title: "board.json", sub: "In .git/fuji, shared by all", kind: "ext" },
  { id: "agents", x: COL.ext, y: 162, w: W, h: 56, title: "Agent CLIs", sub: "Claude Code · Codex · Gemini", kind: "ext" },
  { id: "forges", x: COL.ext, y: 232, w: W, h: 56, title: "Forges", sub: "GitHub · GitLab · Bitbucket · Azure", kind: "ext" },
  { id: "releases", x: COL.ext, y: 302, w: W, h: 56, title: "GitHub Releases", sub: "SHA-256 checked updates", kind: "ext" },
  { id: "docker", x: COL.ext, y: 372, w: W, h: 56, title: "docker / podman", sub: "For the Containers view", kind: "ext" },
];

const by = Object.fromEntries(BOXES.map((b) => [b.id, b]));

/** A link from one box to another; `fy`/`ty` pick a point down each box's edge (0 top, 1 bottom). */
type Link = { from: string; to: string; fy?: number; ty?: number; label?: string[]; both?: boolean };

const LINKS: Link[] = [
  { from: "yama", to: "core", ty: 0.3 },
  { from: "fuji", to: "core", fy: 0.04, ty: 0.75 },
  { from: "fuji", to: "forge", fy: 0.315 },
  { from: "fuji", to: "updater", fy: 0.755 },
  { from: "fuji", to: "remote", fy: 0.96, ty: 0.22 },
  { from: "phone", to: "remote", ty: 0.7, label: ["QUIC", "end-to-end encrypted"], both: true },
  { from: "core", to: "git", fy: 0.2 },
  { from: "core", to: "board", fy: 0.7 },
  { from: "forge", to: "forges" },
  { from: "updater", to: "releases" },
];

function anchor(b: Box, side: "l" | "r", t = 0.5) {
  return { x: side === "r" ? b.x + b.w : b.x, y: b.y + b.h * t };
}

function curve(a: { x: number; y: number }, b: { x: number; y: number }) {
  const dx = (b.x - a.x) * 0.5;
  return `M${a.x},${a.y} C${a.x + dx},${a.y} ${b.x - dx},${b.y} ${b.x},${b.y}`;
}

const tone = {
  app: { fill: "var(--color-navy)", stroke: "var(--color-navy)", title: "#ffffff", sub: "rgb(255 255 255 / 0.78)" },
  crate: { fill: "var(--card)", stroke: "var(--accent)", title: "var(--ink)", sub: "var(--muted)" },
  ext: { fill: "var(--card)", stroke: "var(--color-del)", title: "var(--ink)", sub: "var(--muted)" },
};

export function Architecture() {
  return (
    <div className="relative overflow-hidden rounded-2xl border border-line bg-card">
      <div className="grid-paper absolute inset-0" />
      <div className="relative overflow-x-auto">
        <svg
          viewBox="0 -40 1000 510"
          className="block w-full min-w-[720px]"
          role="img"
          aria-label="fuji's architecture: the desktop app, yama and the phone app use shared Rust crates (git-core, forge, updater, remote). git-core runs the git CLI and keeps the worktree board; agent CLIs reach the board over MCP; the phone connects to remote over end-to-end encrypted QUIC."
        >
          <defs>
            <marker id="arch-arrow" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="7" markerHeight="7" orient="auto-start-reverse">
              <path d="M0,0 L10,5 L0,10 Z" fill="var(--muted)" />
            </marker>
          </defs>

          {/* column labels */}
          {[
            [COL.app, "Where you work"],
            [COL.crate, "Shared Rust crates"],
            [COL.ext, "What it talks to"],
          ].map(([x, label]) => (
            <text key={label} x={x as number} y={-18} fontSize={12} letterSpacing="0.12em" fill="var(--muted)" fontFamily="var(--font-mono)">
              {(label as string).toUpperCase()}
            </text>
          ))}

          {/* links */}
          {LINKS.map((l) => {
            const a = anchor(by[l.from], "r", l.fy);
            const b = anchor(by[l.to], "l", l.ty);
            const mid = { x: (a.x + b.x) / 2, y: (a.y + b.y) / 2 };
            return (
              <g key={`${l.from}-${l.to}`}>
                <path
                  d={curve(a, b)}
                  fill="none"
                  stroke="var(--muted)"
                  strokeOpacity={0.7}
                  strokeWidth={1.6}
                  markerEnd="url(#arch-arrow)"
                  markerStart={l.both ? "url(#arch-arrow)" : undefined}
                />
                {l.label?.map((t, i) => (
                  <text key={t} x={mid.x} y={mid.y - 22 + i * 14} fontSize={10.5} textAnchor="middle" fill="var(--ink)" fontFamily="var(--font-mono)">
                    {t}
                  </text>
                ))}
              </g>
            );
          })}

          {/* agents reach the board over MCP; fuji runs the agents and docker itself */}
          <path d={`M${COL.ext + 24},${by.agents.y - 2} L${COL.ext + 24},${by.board.y + by.board.h + 2}`} stroke="var(--muted)" strokeWidth={1.6} markerEnd="url(#arch-arrow)" />
          <text x={COL.ext + 34} y={by.agents.y - 11} fontSize={10.5} fill="var(--ink)" fontFamily="var(--font-mono)">
            MCP over stdio
          </text>
          <text x={COL.ext} y={by.docker.y + by.docker.h + 26} fontSize={10.5} fill="var(--muted)" fontFamily="var(--font-mono)">
            fuji runs agents and docker itself
          </text>

          {/* boxes */}
          {BOXES.map((b) => {
            const t = tone[b.kind];
            const lines = b.sub.split("|");
            return (
              <g key={b.id}>
                <rect x={b.x} y={b.y} width={b.w} height={b.h} rx={12} fill={t.fill} stroke={t.stroke} strokeWidth={b.kind === "app" ? 0 : 1.5} />
                <text x={b.x + 16} y={b.y + 25} fontSize={15} fontWeight={600} fill={t.title} fontFamily="var(--font-sans)">
                  {b.title}
                </text>
                {lines.map((s, i) => (
                  <text key={`${i}-${s}`} x={b.x + 16} y={b.y + 44 + i * 17} fontSize={11.5} fill={t.sub} fontFamily="var(--font-sans)">
                    {s}
                  </text>
                ))}
              </g>
            );
          })}
        </svg>
      </div>
    </div>
  );
}
