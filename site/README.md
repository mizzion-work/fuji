# fuji website

The fuji website: Vite + React + Tailwind v4, prerendered to static HTML at build time (readable even with JS off)

```sh
cd site
npm install
npm run dev        # http://localhost:5173
npm run build      # static files in site/dist
npm run preview    # serve dist to check it
```

Pages: `/` (index.html), `/download` (download/index.html), `404.html`

## Undecided values

All in one place: `src/site.config.ts`

- `siteUrl` — the real domain (used for canonical / og:url); empty = tags omitted
- `platforms.macos|linux|windows.downloadUrl` — where each OS's Download button points. Set to the file in the latest GitHub release (`releases/latest/download/Fuji-<version>…`), using the version in `Cargo.toml`; empty = the button goes to `/download#source`
- `platforms.*.downloadSize` — file size shown under the button
- `releasesUrl` — the page with every file of the latest release (the "All files" link); empty = hidden

The Download button guesses the visitor's OS from the browser after the page loads (the prerendered HTML is macOS)
- `repoUrl` — public GitHub link (`https://github.com/mizzion-work/fuji`); empty = all GitHub links hidden

The version is read automatically from the workspace `Cargo.toml`.

## Hosting

Cloudflare Pages builds and deploys every push to `main` through its Git integration (the "Cloudflare Pages" check on
each commit links to the deploy). `npm run build` writes the static site to `dist`.

The site is served at https://gitfuji.dev, a custom domain on the Pages project (Custom domains tab).

`wrangler.jsonc` is for Cloudflare Workers instead: it names the Worker `fuji` and serves `dist`, so Workers Builds
doesn't rewrite the Vite config (deploy command `npx wrangler deploy`).

The download links use the version from `Cargo.toml`, so after a version bump they 404 until that release is published.

## Screenshots

`public/shots/*-light.webp` / `*-dark.webp` switch with the site theme; taken from a Linux build with `tools/shot.sh`

`graph`, `board` and `agent` are cropped below the menu bar (1600×975). `agent` uses a stand-in ACP agent from
`chat_agents` in `terminal.json` (FUJI_TERMINAL_JSON), `board` a demo repo whose worktrees reported through `fuji mcp`,
`containers` a Compose stack, cropped to the view (1339×697), and `pair` the Settings ▸ Mobile dialog (858×649).

The shots use Inter for the interface and Cascadia Mono for code (`tools/shot.sh` sets them; install `fonts-inter fonts-cascadia-code` first), because Linux's default DejaVu looks rough. `graph` is cropped below the Linux in-window menu bar (1600×975); `conflict` is cropped to the ours and result columns (822×484) and `rebase` to the commit list (640×376). Save with `cwebp -q 90`.
