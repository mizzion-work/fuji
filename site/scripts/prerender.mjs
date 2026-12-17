// Renders each page to static HTML inside dist/, so the site reads without JavaScript
// and search engines see the content. Run by `npm run build` after the two Vite builds.
import { readFile, rm, writeFile } from "node:fs/promises";
import { fileURLToPath } from "node:url";
import { dirname, join } from "node:path";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const dist = join(root, "dist");
const { render } = await import(join(root, ".ssr", "entry-server.js"));
const config = await readFile(join(root, "src", "site.config.ts"), "utf8");
const siteUrl = /siteUrl:\s*"([^"]*)"/.exec(config)?.[1].replace(/\/$/, "") ?? "";

const pages = [
  ["index.html", "home", "/"],
  ["download/index.html", "download", "/download"],
  ["404.html", "notFound", null],
];

for (const [file, page, path] of pages) {
  const target = join(dist, file);
  let html = await readFile(target, "utf8");
  html = html.replace("<!--app-->", render(page));
  const canonical =
    siteUrl && path ? `<link rel="canonical" href="${siteUrl}${path}" />\n    <meta property="og:url" content="${siteUrl}${path}" />` : "";
  html = html.replace("<!--canonical-->", canonical);
  await writeFile(target, html);
  console.log(`prerendered ${file}`);
}
await rm(join(root, ".ssr"), { recursive: true, force: true });
