import { useEffect, useState, type ReactNode } from "react";
import { downloadHref, hasDownload, site, type PlatformId } from "../site.config";

/* ── Theme ─────────────────────────────────────────────────────────────── */

function setTheme(dark: boolean) {
  const root = document.documentElement;
  root.classList.add("theme-fade");
  root.classList.toggle("dark", dark);
  try {
    localStorage.setItem("fuji-theme", dark ? "dark" : "light");
  } catch {}
  window.setTimeout(() => root.classList.remove("theme-fade"), 600);
}

/** A tiny Fuji: the sun sets behind the cone and a moon rises in its place. */
export function ThemeToggle() {
  const [dark, setDark] = useState(false);
  useEffect(() => setDark(document.documentElement.classList.contains("dark")), []);
  return (
    <button
      type="button"
      onClick={() => {
        setTheme(!dark);
        setDark(!dark);
      }}
      className="group relative grid size-9 place-items-center overflow-hidden rounded-full border border-line bg-card/70 backdrop-blur transition hover:border-accent/50"
      aria-label={dark ? "Switch to light theme" : "Switch to dark theme"}
      title={dark ? "Light" : "Dark"}
    >
      <svg viewBox="0 0 36 36" className="size-9" aria-hidden="true">
        <g
          style={{ transition: "transform 520ms cubic-bezier(.2,.7,.2,1)" }}
          transform={dark ? "translate(0 14)" : "translate(0 0)"}
        >
          <circle cx="24" cy="12" r="5" className="fill-sun" />
        </g>
        <g
          style={{ transition: "transform 520ms cubic-bezier(.2,.7,.2,1)" }}
          transform={dark ? "translate(0 0)" : "translate(0 14)"}
        >
          <path d="M26.5 7.5a5 5 0 1 0 2 8.4 4 4 0 0 1-2-8.4Z" className="fill-snow" />
        </g>
        <path d="M5 29c4-1 6-6 7.5-12h3l1.5 1.2 1.5-1.2h3C23 23 25 28 31 29Z" className="fill-navy dark:fill-[#3f6592]" />
        <path d="M13.6 21.5c.5-1.4.9-2.9 1.2-4.5h1.7l1.5 1.2 1.5-1.2h1.7c.3 1.6.7 3.1 1.2 4.5l-2 2.2-2.4-2.4-2.4 2.4Z" className="fill-snow" />
      </svg>
    </button>
  );
}

/* ── Altimeter: page scroll as altitude, from sea level to Fuji's summit ── */

export function Altimeter() {
  const [m, setM] = useState(0);
  useEffect(() => {
    const on = () => {
      const max = document.documentElement.scrollHeight - innerHeight;
      setM(max > 0 ? Math.round(((scrollY / max) * 3776) / 10) * 10 : 0);
    };
    on();
    addEventListener("scroll", on, { passive: true });
    return () => removeEventListener("scroll", on);
  }, []);
  const top = m >= 3770;
  return (
    <span className="hidden font-mono text-[11px] tabular-nums text-muted lg:inline" title="How far up the page you are">
      <span className={top ? "text-sun" : ""}>▲</span> {(top ? 3776 : m).toLocaleString("en-US")} m
    </span>
  );
}

/* ── Logo, nav, footer ─────────────────────────────────────────────────── */

export function Logo({ className = "size-8" }: { className?: string }) {
  return <img src="/fuji-icon.svg" alt="" className={className} width={32} height={32} />;
}

const links = [
  { href: "/#graph", label: "Features" },
  { href: "/#agents", label: "Agents" },
  { href: "/#roots", label: "Under the hood" },
  { href: "/download", label: "Download" },
];

export function Nav() {
  return (
    <header className="fixed inset-x-0 top-0 z-50">
      <div className="mx-auto mt-3 flex max-w-6xl items-center gap-4 rounded-2xl border border-line/70 bg-bg/70 px-3 py-2 backdrop-blur-xl sm:px-4">
        <a href="/" className="flex items-center gap-2.5 font-display text-[17px] font-semibold tracking-tight">
          <Logo className="size-8 -my-1" />
          fuji
        </a>
        <nav className="ml-4 hidden items-center gap-1 text-sm text-muted md:flex">
          {links.map((l) => (
            <a key={l.href} href={l.href} className="rounded-lg px-3 py-1.5 transition hover:bg-paper hover:text-ink">
              {l.label}
            </a>
          ))}
        </nav>
        <div className="ml-auto flex items-center gap-3">
          <Altimeter />
          <ThemeToggle />
          <a
            href="/download"
            className="hidden rounded-full bg-navy px-4 py-2 text-sm font-medium text-white shadow-sm transition hover:bg-navy-deep sm:inline-flex dark:bg-snow dark:text-navy-deep dark:hover:bg-white"
          >
            Download
          </a>
        </div>
      </div>
    </header>
  );
}

/**
 * The visitor's platform, guessed from the browser after the page loads.
 * Prerendered HTML (and browsers that don't say) get macOS.
 */
export function usePlatform(): PlatformId {
  const [p, setP] = useState<PlatformId>("macos");
  useEffect(() => {
    const nav = navigator as Navigator & { userAgentData?: { platform?: string } };
    const hint = `${nav.userAgentData?.platform ?? ""} ${navigator.platform} ${navigator.userAgent}`.toLowerCase();
    if (hint.includes("win")) setP("windows");
    else if (hint.includes("android") || hint.includes("iphone") || hint.includes("ipad")) setP("macos");
    else if (hint.includes("linux") || hint.includes("x11") || hint.includes("cros")) setP("linux");
  }, []);
  return p;
}

/** The key fuji uses for shortcuts on this visitor's platform: ⌘ on a Mac, Ctrl elsewhere. */
export function useMod(): string {
  return usePlatform() === "macos" ? "⌘" : "Ctrl";
}

export function DownloadButton({ big = false, platform }: { big?: boolean; platform?: PlatformId }) {
  const guessed = usePlatform();
  const id = platform ?? guessed;
  const p = site.platforms[id];
  return (
    <div className="flex flex-col items-start gap-2">
      <a
        href={downloadHref(id)}
        className={`group inline-flex items-center gap-3 rounded-full bg-navy font-medium text-white shadow-lg shadow-navy/25 transition hover:-translate-y-0.5 hover:bg-navy-deep dark:bg-snow dark:text-navy-deep dark:shadow-black/40 dark:hover:bg-white ${
          big ? "px-7 py-4 text-lg" : "px-6 py-3"
        }`}
      >
        <DownloadMark className={big ? "size-5" : "size-4"} />
        Download for {p.name}
        <span aria-hidden="true" className="transition group-hover:translate-x-0.5">
          →
        </span>
      </a>
      <span className="pl-1 font-mono text-xs text-muted">
        {hasDownload(id)
          ? `v${site.version} · ${p.requirement}${p.downloadSize ? ` · ${p.downloadSize}` : ""}`
          : "Build it from source"}
        {platform === undefined && (
          <>
            {" · "}
            <a href="/download#platforms" className="underline decoration-line underline-offset-4 transition hover:text-ink">
              Other platforms
            </a>
          </>
        )}
      </span>
    </div>
  );
}

export function DownloadMark({ className = "size-4" }: { className?: string }) {
  return (
    <svg viewBox="0 0 24 24" className={className} fill="none" stroke="currentColor" strokeWidth={2} strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="M12 4v11M7 10.5 12 15.5l5-5M5 20h14" />
    </svg>
  );
}

export function Footer() {
  return (
    <footer className="relative border-t border-line bg-paper">
      <div className="mx-auto grid max-w-6xl gap-10 px-6 py-14 sm:grid-cols-[1.4fr_1fr_1fr]">
        <div>
          <a href="/" className="flex items-center gap-2.5 font-display text-lg font-semibold">
            <Logo className="size-9" />
            fuji
          </a>
          <p className="mt-3 max-w-xs text-sm leading-relaxed text-muted">
            A Git client for macOS, Linux and Windows, written in Rust on GPUI. Made for reviewing what your agents built.
          </p>
        </div>
        <FooterCol
          title="Product"
          items={[
            ["Features", "/#graph"],
            ["Agents & worktrees", "/#agents"],
            ["Under the hood", "/#roots"],
            ["Download", "/download"],
          ]}
        />
        <FooterCol
          title="Get started"
          items={[
            ["Build from source", "/download#source"],
            ["Updates & channels", "/download#updates"],
            ["Verify a download", "/download#verify"],
            ...(site.repoUrl ? ([["Source code", site.repoUrl]] as [string, string][]) : []),
          ]}
        />
      </div>
      <div className="mx-auto flex max-w-6xl flex-wrap items-center justify-between gap-2 border-t border-line px-6 py-5 font-mono text-xs text-muted">
        <span>fuji v{site.version}</span>
        <span>▲ 3,776 m</span>
      </div>
    </footer>
  );
}

function FooterCol({ title, items }: { title: string; items: [string, string][] }) {
  return (
    <div>
      <h3 className="font-mono text-xs uppercase tracking-widest text-muted">{title}</h3>
      <ul className="mt-4 space-y-2 text-sm">
        {items.map(([label, href]) => (
          <li key={href}>
            <a href={href} className="transition hover:text-sun">
              {label}
            </a>
          </li>
        ))}
      </ul>
    </div>
  );
}

/* ── Content pieces ────────────────────────────────────────────────────── */

/** App screenshot in a window frame; swaps with the site's theme. */
export function Shot({ name, alt, className = "", eager = false, w = 1600, h = 1000 }: { name: string; alt: string; className?: string; eager?: boolean; w?: number; h?: number }) {
  const load = eager ? "eager" : "lazy";
  return (
    <div className={`window-shadow overflow-hidden rounded-xl bg-card ${className}`}>
      <img src={`/shots/${name}-light.webp`} alt={alt} loading={load} decoding="async" className="block w-full dark:hidden" width={w} height={h} />
      <img src={`/shots/${name}-dark.webp`} alt={alt} loading={load} decoding="async" className="hidden w-full dark:block" width={w} height={h} />
    </div>
  );
}

/** Section label: a trail station with its altitude. */
export function Station({ n, alt, children }: { n: string; alt: string; children: ReactNode }) {
  return (
    <div className="flex items-center gap-3 font-mono text-xs tracking-wider text-muted">
      <span className="grid size-6 place-items-center rounded-full border border-accent/40 text-[10px] text-accent">{n}</span>
      <span className="uppercase">{children}</span>
      <span className="h-px w-10 bg-line" />
      <span className="tabular-nums">{alt}</span>
    </div>
  );
}

export function Reveal({ children, className = "", as: Tag = "div" }: { children: ReactNode; className?: string; as?: "div" | "section" | "li" }) {
  return <Tag className={`reveal ${className}`}>{children}</Tag>;
}

/** Adds .is-in to every .reveal once it scrolls into view. */
export function useReveal() {
  useEffect(() => {
    const els = document.querySelectorAll(".reveal");
    if (!("IntersectionObserver" in window)) {
      els.forEach((e) => e.classList.add("is-in"));
      return;
    }
    const io = new IntersectionObserver(
      (entries) =>
        entries.forEach((e) => {
          if (e.isIntersecting) {
            e.target.classList.add("is-in");
            io.unobserve(e.target);
          }
        }),
      { rootMargin: "0px 0px -8% 0px" },
    );
    els.forEach((e) => io.observe(e));
    return () => io.disconnect();
  }, []);
}

export function Code({ children }: { children: string }) {
  return (
    <pre className="overflow-x-auto rounded-xl border border-line bg-navy-deep p-5 font-mono text-[13px] leading-relaxed text-snow dark:bg-[#0a1119]">
      <code>{children}</code>
    </pre>
  );
}

export function Kbd({ children }: { children: ReactNode }) {
  return (
    <kbd className="rounded-md border border-line bg-card px-1.5 py-0.5 font-mono text-[12px] text-ink shadow-[0_1px_0_var(--line)]">
      {children}
    </kbd>
  );
}
