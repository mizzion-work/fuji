import { resolve } from "node:path";
import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";
import { define } from "./vite.shared";

export default defineConfig({
  plugins: [react(), tailwindcss()],
  define,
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
