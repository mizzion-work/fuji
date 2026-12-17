// ─────────────────────────────────────────────────────────────────────────────
//  Site settings. Everything that is not decided yet lives here, in one place.
//  Leave a value as "" until it is decided; the site shows a sensible fallback.
// ─────────────────────────────────────────────────────────────────────────────

declare const __FUJI_VERSION__: string;

export type PlatformId = "macos" | "linux" | "windows";

export type Platform = {
  id: PlatformId;
  /** Shown on buttons: "Download for macOS". */
  name: string;
  /**
   * Where this platform's Download button points. Empty = the button leads to
   * /download#source (build from source).
   */
  downloadUrl: string;
  /** File size shown under the button, e.g. "18 MB". Empty = not shown. */
  downloadSize: string;
  /** The file the main button gives, for the note under it. */
  file: string;
  /** One line under the button. */
  requirement: string;
};

/** The public repository. Releases are published there by .github/workflows/release.yml. */
const repo = "https://github.com/mizzion-work/fuji";
const v = __FUJI_VERSION__;
/**
 * A file of the latest published release. GitHub redirects
 * releases/latest/download/<name> to the newest release that has that file,
 * so the name must carry the version of that release: if the version in
 * Cargo.toml is bumped before its release is published, these links 404
 * until it is.
 */
const latest = (file: string) => `${repo}/releases/latest/download/${file}`;

export const site = {
  /**
   * TODO(domain): the public origin, e.g. "https://fuji.example".
   * Used for the canonical link and Open Graph URLs. Empty = no canonical tag.
   */
  siteUrl: "",

  /** Every file of the latest release (all Linux and Windows formats, fuji-tui). */
  releasesUrl: `${repo}/releases/latest`,

  /** Public source / issues link. Empty hides every GitHub link on the site. */
  repoUrl: repo,

  /** App version, read from the workspace Cargo.toml at build time. */
  version: v,

  /**
   * Per platform. Requirements come from tools/bundle.sh
   * (LSMinimumSystemVersion), the release workflow (arm64 Mac runner,
   * Ubuntu 22.04 Linux build = glibc 2.35, x86_64 Windows) and
   * docs/releasing.md.
   */
  platforms: {
    macos: {
      id: "macos",
      name: "macOS",
      downloadUrl: latest(`Fuji-${v}.dmg`),
      downloadSize: "",
      file: ".dmg",
      requirement: "Apple Silicon · macOS 12 Monterey or later",
    },
    linux: {
      id: "linux",
      name: "Linux",
      downloadUrl: latest(`Fuji-${v}-linux-x86_64.AppImage`),
      downloadSize: "",
      file: ".AppImage",
      requirement: "x86_64 · glibc 2.35+ (Ubuntu 22.04, Debian 12, Fedora 36 or newer)",
    },
    windows: {
      id: "windows",
      name: "Windows",
      downloadUrl: latest(`Fuji-${v}-windows-x86_64-setup.exe`),
      downloadSize: "",
      file: "installer (.exe)",
      requirement: "x64 · Windows 10 or 11",
    },
  } satisfies Record<PlatformId, Platform>,
} as const;

export const platformOrder: PlatformId[] = ["macos", "windows", "linux"];

export const hasDownload = (p: PlatformId) => site.platforms[p].downloadUrl !== "";
export const downloadHref = (p: PlatformId) =>
  hasDownload(p) ? site.platforms[p].downloadUrl : "/download#source";
