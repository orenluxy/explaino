# UI build (owner: UI0)

One Vite multi-page build. Do not add a second bundler or a per-screen build config.

## Layout
- Source: `ui/<name>/index.html` + `main.ts` + `strings.he.json` + `strings.en.json` for `popup settings menu preview region wizard selftest`.
- Shared: `ui/shared/boot.ts` (`bootPage({he,en})`: sets lang/dir/title, mounts Svelte), `ui/shared/Page.svelte` (placeholder), `ui/theme/theme.css` (G1), `ui/mock/backend.ts`.
- Output: `dist/ui/<name>/index.html` + `dist/ui/assets/*` (relative URLs, `base: "./"`). `src-tauri/tauri.conf.json` `frontendDist` = `../dist/ui`; windows load `<name>/index.html`.
- Screens replace `Page.svelte` use in their own `main.ts` (mount their own component); keep each screen's files inside `ui/<name>/`.
- Language: `?lang=en` for English, default Hebrew (rtl). Mock: `?mock=1` (bundled; `isMockRequested()` in `ui/mock/backend.ts`; works in the built output, verified).

## Commands
`npm ci` · `npm run build` · `npm run check` (svelte-check + tsc strict) · `npm test` (vitest, node env) · `npm run check:dist` · `npm run shots -- <name> <out.png> <WxH> "<query>"`. `scripts/check-all.sh` runs build + check-dist (needs `npm ci` first).

## Dependencies (exact pins, committed lockfile)
- `vite` - bundler. `svelte` - UI (PLAN 2). `@sveltejs/vite-plugin-svelte` - compiles `.svelte`.
- `typescript` (5.9.3, not 7: svelte-check supports 5/6 only) + `svelte-check` - strict type check.
- `vitest` - tests (no DOM lib: pure-function and file tests; add `happy-dom` only when a component test needs a DOM).
- `@types/node` - types for `vite.config.ts` and tests.

## CSP (PLAN 4 item 8)
Config keeps the emitted html free of inline script/style: `modulePreload.polyfill=false`, `assetsInlineLimit=0`, css as files. `scripts/check-dist.mjs` scans the BUILT html (inline script/style, style attr, on*=, javascript:, remote URLs, missing targets), built css (remote url/@import) and built js (remote URLs except XML namespace constants and `svelte.dev/e/` error strings, which are text). Fonts and images must be same-origin files under `ui/`.

## tauri.conf.json
`build.beforeBuildCommand` and `beforeDevCommand` = `npm run build`. UNVERIFIED: key names, and the working directory Tauri runs them in (assumed repo root). No `devUrl` (no dev server); first Windows CI run (T1) checks.

## Headless screenshots (verified on this server)
Snap Chromium has a private `/tmp`: `--screenshot=/tmp/...` fails with "No such file". It can write to `/root/snap/chromium/common/`. `npm run shots` does this and copies the file out:
```
npm run build
npm run shots -- popup /tmp/claude-0/s/282646676890/scratchpad/ui0-popup.png 420x260 "mock=1&lang=he"
```
Raw form (serve `dist/ui` over http first; `file://` breaks module scripts):
`/usr/bin/chromium-browser --headless --no-sandbox --disable-gpu --virtual-time-budget=3000 --window-size=420,260 --screenshot=/root/snap/chromium/common/x.png http://127.0.0.1:PORT/popup/index.html?mock=1`
DOM check: same flags with `--dump-dom`. Noise: `xdg-settings: not found` and dbus AppArmor errors are harmless. The script must use async `spawn` (a sync spawn blocks its own server). Not simulated: OS backdrop (Mica/Acrylic), see PLAN 20.3.
