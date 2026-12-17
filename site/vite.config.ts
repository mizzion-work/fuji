import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";

// The app version comes from the workspace Cargo.toml so the site never drifts from it.
const cargo = readFileSync(resolve(import.meta.dirname, "../Cargo.toml"), "utf8");
const version = /\[workspace\.package\][^[]*?version\s*=\s*"([^"]+)"/s.exec(cargo)?.[1] ?? "0.0.0";

export default defineConfig({
  plugins: [react(), tailwindcss()],
  define: { __FUJI_VERSION__: JSON.stringify(version) },
  build: {
    rollupOptions: {
      input: {
        home: resolve(import.meta.dirname, "index.html"),
        download: resolve(import.meta.dirname, "download/index.html"),
        notFound: resolve(import.meta.dirname, "404.html"),
      },
    },
  },
});
