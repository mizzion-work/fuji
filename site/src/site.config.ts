// ─────────────────────────────────────────────────────────────────────────────
//  Site settings. Everything that is not decided yet lives here, in one place.
//  Leave a value as "" until it is decided; the site shows a sensible fallback.
// ─────────────────────────────────────────────────────────────────────────────

declare const __FUJI_VERSION__: string;

export const site = {
  /**
   * TODO(domain): the public origin, e.g. "https://fuji.example".
   * Used for the canonical link and Open Graph URLs. Empty = no canonical tag.
   */
  siteUrl: "",

  /**
   * TODO(download): where "Download for macOS" points, e.g. a public .dmg URL
   * or a Releases page. The repo and its Releases are private and no release
   * is published yet, so this is empty and the button leads to
   * /download#source (build from source) with a "first release soon" note.
   */
  downloadUrl: "",

  /** TODO(download): file size shown under the button once a .dmg exists, e.g. "18 MB". */
  downloadSize: "",

  /**
   * Public source / issues link. The repo is private, so leave empty to hide
   * every GitHub link on the site.
   */
  repoUrl: "",

  /** App version, read from the workspace Cargo.toml at build time. */
  version: __FUJI_VERSION__,

  /** From tools/bundle.sh (LSMinimumSystemVersion) and the arm64-only release job. */
  minMacOS: "11 Big Sur",
  arch: "Apple Silicon",
} as const;

export const hasDownload = site.downloadUrl !== "";
export const downloadHref = hasDownload ? site.downloadUrl : "/download#source";
