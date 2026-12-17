// SSR build for scripts/prerender.mjs. Kept apart from vite.config.ts on purpose: a plugin added
// there (Cloudflare's automatic setup adds @cloudflare/vite-plugin) turns `vite build --ssr` into a
// client build that drops the `render` export, and prerendering then fails.
import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
import { define } from "./vite.shared";

export default defineConfig({
  plugins: [react()],
  define,
  publicDir: false,
});
