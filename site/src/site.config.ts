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
   * TODO(download): where this platform's Download button points, e.g. a
   * public file URL or a Releases page. The repo and its Releases are private
   * and no release is published yet, so these are empty and the button leads
   * to /download#source (build from source) with a "first release soon" note.
   */
  downloadUrl: string;
  /** TODO(download): file size shown under the button once a file exists, e.g. "18 MB". */
  downloadSize: string;
  /** The file the main button gives, for the note under it. */
  file: string;
  /** One line under the button. */
  requirement: string;
};

export const site = {
  /**
   * TODO(domain): the public origin, e.g. "https://fuji.example".
   * Used for the canonical link and Open Graph URLs. Empty = no canonical tag.
   */
  siteUrl: "",

  /**
   * TODO(download): a page that lists every file of the latest release (all
   * Linux and Windows formats). Empty = no "All files" link.
   */
  releasesUrl: "",

  /**
   * Public source / issues link. The repo is private, so leave empty to hide
   * every GitHub link on the site.
   */
  repoUrl: "",

  /** App version, read from the workspace Cargo.toml at build time. */
  version: __FUJI_VERSION__,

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
      downloadUrl: "",
      downloadSize: "",
      file: ".dmg",
      requirement: "Apple Silicon · macOS 11 Big Sur or later",
    },
    linux: {
      id: "linux",
      name: "Linux",
      downloadUrl: "",
      downloadSize: "",
      file: ".AppImage",
      requirement: "x86_64 · glibc 2.35+ (Ubuntu 22.04, Debian 12, Fedora 36 or newer)",
    },
    windows: {
      id: "windows",
      name: "Windows",
      downloadUrl: "",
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
