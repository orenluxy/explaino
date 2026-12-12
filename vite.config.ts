/// <reference types="vitest/config" />
import { defineConfig } from "vite";
import { svelte } from "@sveltejs/vite-plugin-svelte";
import { resolve } from "node:path";

// ONE multi-page build over the 7 windows. Output: dist/ui/<name>/index.html (+ dist/ui/assets/*).
// Tauri frontendDist = ../dist/ui, so each window loads "<name>/index.html".
// CSP (PLAN 4 item 8): no inline script/style in emitted html, so modulePreload polyfill is off,
// nothing is inlined as data: URL, css is emitted as files. scripts/check-dist.mjs verifies the output.
const pages = ["popup", "settings", "menu", "preview", "region", "wizard", "selftest"];

export default defineConfig({
  root: "ui",
  base: "./",
  plugins: [svelte()],
  build: {
    outDir: "../dist/ui",
    emptyOutDir: true,
    target: "es2022",
    assetsInlineLimit: 0,
    cssCodeSplit: true,
    modulePreload: { polyfill: false },
    sourcemap: false,
    rollupOptions: {
      input: Object.fromEntries(pages.map((p) => [p, resolve(import.meta.dirname, `ui/${p}/index.html`)])),
    },
  },
  test: {
    root: ".",
    include: ["ui/**/*.test.ts"],
    environment: "node",
  },
});
