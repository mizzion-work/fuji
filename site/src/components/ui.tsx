import { useEffect, useId, useState, type ReactNode } from "react";
import { downloadHref, hasDownload, platformOrder, site, type PlatformId } from "../site.config";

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
  { href: "/#phone", label: "Phone" },
  { href: "/#stack", label: "Tech stack" },
  { href: "/download", label: "Download" },
];

export function Nav() {
  const [open, setOpen] = useState(false);
  useEffect(() => {
    if (!open) return;
    const close = (e: KeyboardEvent) => e.key === "Escape" && setOpen(false);
    addEventListener("keydown", close);
    return () => removeEventListener("keydown", close);
  }, [open]);
  return (
    <header className="fixed inset-x-0 top-0 z-50 px-3 sm:px-4">
      <div className="mx-auto mt-3 max-w-6xl rounded-2xl border border-line/70 bg-bg/80 backdrop-blur-xl">
        <div className="flex items-center gap-4 px-3 py-2 sm:px-4">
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
          <div className="ml-auto flex items-center gap-2 sm:gap-3">
            <Altimeter />
            <ThemeToggle />
            <a
              href="/download"
              className="hidden rounded-full bg-navy px-4 py-2 text-sm font-medium text-white shadow-sm transition hover:bg-navy-deep sm:inline-flex dark:bg-snow dark:text-navy-deep dark:hover:bg-white"
            >
              Download
            </a>
            <button
              type="button"
              onClick={() => setOpen(!open)}
              className="grid size-9 place-items-center rounded-full border border-line bg-card/70 md:hidden"
              aria-label={open ? "Close menu" : "Open menu"}
              aria-expanded={open}
              aria-controls="mobile-menu"
            >
              <svg viewBox="0 0 24 24" className="size-5" fill="none" stroke="currentColor" strokeWidth={2} strokeLinecap="round" aria-hidden="true">
                {open ? <path d="M6 6l12 12M18 6 6 18" /> : <path d="M4 7h16M4 12h16M4 17h16" />}
              </svg>
            </button>
          </div>
        </div>
        {open && (
          <nav id="mobile-menu" className="grid gap-1 border-t border-line/70 p-2 text-[15px] md:hidden">
            {links.map((l) => (
              <a key={l.href} href={l.href} onClick={() => setOpen(false)} className="rounded-xl px-3 py-2.5 transition hover:bg-paper">
                {l.label}
              </a>
            ))}
          </nav>
        )}
      </div>
    </header>
  );
}

/**
 * The visitor's desktop platform, as the inline script in each page's <head>
 * guessed it before first paint (html[data-os]). null = no guess: the
 * prerendered HTML, and phones and tablets, which can't run fuji themselves.
 */
export function usePlatform(): PlatformId | null {
  const [p, setP] = useState<PlatformId | null>(null);
  useEffect(() => {
    const os = document.documentElement.getAttribute("data-os");
    setP(os === "macos" || os === "windows" || os === "linux" ? os : null);
  }, []);
  return p;
}

/** The key fuji uses for shortcuts on this visitor's platform: Ctrl on Windows and Linux, ⌘ otherwise. */
export function useMod(): string {
  const p = usePlatform();
  return p === "windows" || p === "linux" ? "Ctrl" : "⌘";
}

/** Each platform's own mark, drawn in the current text colour. */
export function PlatformIcon({ id, className = "size-4" }: { id: PlatformId; className?: string }) {
  const mask = useId();
  if (id === "macos")
    return (
      <svg viewBox="0 0 24 24" className={className} fill="currentColor" aria-hidden="true">
        <path d="M16.6 12.7c0-2.4 2-3.5 2.1-3.6-1.1-1.7-2.9-1.9-3.5-1.9-1.5-.2-2.9.9-3.7.9-.8 0-1.9-.9-3.2-.8-1.6 0-3.1 1-4 2.4-1.7 2.9-.4 7.3 1.2 9.7.8 1.2 1.8 2.5 3 2.4 1.2 0 1.7-.8 3.1-.8 1.5 0 1.9.8 3.2.8 1.3 0 2.2-1.2 3-2.4.9-1.4 1.3-2.7 1.3-2.8 0 0-2.5-1-2.5-3.9ZM14.2 5.7c.7-.8 1.1-1.9 1-3-1 0-2.1.7-2.8 1.5-.6.7-1.2 1.8-1 2.9 1.1.1 2.1-.6 2.8-1.4Z" />
      </svg>
    );
  if (id === "windows")
    return (
      <svg viewBox="0 0 24 24" className={className} fill="currentColor" aria-hidden="true">
        <path d="M3 5.6 10.4 4.6v6.9H3ZM11.4 4.4 21 3v8.5h-9.6ZM3 12.5h7.4v6.9L3 18.4ZM11.4 12.5H21V21l-9.6-1.4Z" />
      </svg>
    );
  return (
    <svg viewBox="0 0 24 24" className={className} aria-hidden="true">
      <defs>
        <mask id={mask}>
          <rect width="24" height="24" fill="white" />
          <ellipse cx="12" cy="15.4" rx="3.6" ry="5" fill="black" />
          <circle cx="10.4" cy="6.8" r="1" fill="black" />
          <circle cx="13.6" cy="6.8" r="1" fill="black" />
        </mask>
      </defs>
      <path
        mask={`url(#${mask})`}
        fill="currentColor"
        d="M12 2c-2.8 0-4.3 2.3-4.3 5 0 1.4-.6 2.6-1.6 4-1.2 1.6-2.2 3.6-2.2 6 0 1.5.6 2.7 1.6 3.4L6.4 21h11.2l.9-.6c1-.7 1.6-1.9 1.6-3.4 0-2.4-1-4.4-2.2-6-1-1.4-1.6-2.6-1.6-4C16.3 4.3 14.8 2 12 2Z"
      />
      <path fill="var(--color-sun-soft)" d="M10.6 8.4h2.8L12 10.2ZM5.4 20.2c.8-.8 2.7-.9 3.8 0 .3.9-.6 1.6-2 1.6s-2.4-.6-1.8-1.6ZM18.6 20.2c-.8-.8-2.7-.9-3.8 0-.3.9.6 1.6 2 1.6s2.4-.6 1.8-1.6Z" />
    </svg>
  );
}

/** macOS, Windows and Linux in a row, each with its mark. */
export function PlatformList({ className = "" }: { className?: string }) {
  return (
    <span className={`inline-flex flex-wrap items-center gap-x-3 gap-y-1 ${className}`}>
      {platformOrder.map((id) => (
        <span key={id} className="inline-flex items-center gap-1.5">
          <PlatformIcon id={id} className="size-3.5" />
          {site.platforms[id].name}
        </span>
      ))}
    </span>
  );
}

const primary =
  "group inline-flex items-center justify-center gap-3 rounded-full bg-navy font-medium text-white shadow-lg shadow-navy/25 transition hover:-translate-y-0.5 hover:bg-navy-deep dark:bg-snow dark:text-navy-deep dark:shadow-black/40 dark:hover:bg-white";
const secondary =
  "inline-flex items-center justify-center gap-2 rounded-full border border-line bg-card/80 font-medium backdrop-blur transition hover:border-accent/50";

/**
 * The main download: one big button for the visitor's computer and a button
 * for each other platform. Every variant is in the prerendered HTML and CSS
 * shows the one that matches html[data-os] (set before first paint), so the
 * label is right from the first frame. With no guess (phones, tablets, no
 * JS) the three platforms get equal buttons named only by platform.
 */
export function DownloadButton({ big = false, center = false }: { big?: boolean; center?: boolean }) {
  const size = big ? "px-5 py-3 text-[15px]" : "px-4 py-2.5 text-sm";
  const row = `grid w-full grid-cols-2 gap-2 sm:flex sm:w-auto sm:flex-wrap ${center ? "sm:justify-center" : ""}`;
  return (
    <div className={`flex w-full max-w-xl flex-col gap-3 ${center ? "items-center" : "items-start"}`}>
      {platformOrder.map((id) => (
        <div key={id} className={`dl-guess dl-for-${id} w-full flex-col gap-3 ${center ? "items-center" : "items-start"}`}>
          <a href={downloadHref(id)} className={`${primary} ${big ? "px-7 py-4 text-lg" : "px-6 py-3"} max-sm:w-full`}>
            <PlatformIcon id={id} className={big ? "size-5" : "size-4"} />
            Download for {site.platforms[id].name}
            <span aria-hidden="true" className="transition group-hover:translate-x-0.5">
              →
            </span>
          </a>
          <div className={row}>
            {platformOrder
              .filter((o) => o !== id)
              .map((o) => (
                <a key={o} href={downloadHref(o)} className={`${secondary} ${size}`}>
                  <PlatformIcon id={o} className="size-4" />
                  {site.platforms[o].name}
                </a>
              ))}
          </div>
        </div>
      ))}
      <div className={`dl-none w-full flex-col gap-2 ${center ? "items-center" : "items-start"}`}>
        <span className="pl-1 text-sm text-muted">fuji runs on your computer. Pick yours:</span>
        <div className={`grid w-full grid-cols-1 gap-2 sm:flex sm:w-auto sm:flex-wrap ${center ? "sm:justify-center" : ""}`}>
          {platformOrder.map((id) => (
            <a key={id} href={downloadHref(id)} className={`${primary} ${size}`}>
              <PlatformIcon id={id} className="size-4" />
              {site.platforms[id].name}
            </a>
          ))}
        </div>
      </div>
      <span className="pl-1 font-mono text-xs text-muted">
        {platformOrder.some(hasDownload) ? `v${site.version} · free` : "Build it from source"}
        {" · "}
        <a href="/download#platforms" className="underline decoration-line underline-offset-4 transition hover:text-ink">
          Requirements and other files
        </a>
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
      <div className="mx-auto grid max-w-6xl grid-cols-2 gap-10 px-6 py-14 sm:grid-cols-[1.4fr_1fr_1fr]">
        <div className="col-span-2 sm:col-span-1">
          <a href="/" className="flex items-center gap-2.5 font-display text-lg font-semibold">
            <Logo className="size-9" />
            fuji
          </a>
          <p className="mt-3 max-w-xs text-sm leading-relaxed text-muted">
            A Git client for macOS, Linux and Windows, written in Rust on GPUI. Made for reviewing what your agents built.
          </p>
          <PlatformList className="mt-4 text-sm text-muted" />
        </div>
        <FooterCol
          title="Product"
          items={[
            ["Features", "/#graph"],
            ["Agents & worktrees", "/#agents"],
            ["Phone companion", "/#phone"],
            ["Under the hood", "/#roots"],
            ["Tech stack", "/#stack"],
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
    <pre className="overflow-x-auto rounded-xl border border-line bg-navy-deep p-4 font-mono text-[12px] sm:p-5 sm:text-[13px] leading-relaxed text-snow dark:bg-[#0a1119]">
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
