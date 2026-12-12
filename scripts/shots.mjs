#!/usr/bin/env node
// Screenshot STUB for later UI tasks. Serves dist/ui on 127.0.0.1 and shoots one page with headless Chromium.
// Usage: node scripts/shots.mjs <name> [out.png] [width x height] [query]
//   e.g. node scripts/shots.mjs popup /tmp/claude-0/s/282646676890/scratchpad/ui0-popup.png 420x260 "mock=1&lang=he"
// Snap Chromium has a PRIVATE /tmp: it cannot write --screenshot there. It writes into its own common dir
// (/root/snap/chromium/common) and this script copies the file to <out.png>.
// Needs a prior `npm run build`. Chromium path: $CHROMIUM or /usr/bin/chromium-browser (snap; --no-sandbox needed as root).
import { createServer } from "node:http";
import { readFileSync, existsSync, statSync, copyFileSync, mkdirSync } from "node:fs";
import { join, extname, dirname } from "node:path";
import { fileURLToPath } from "node:url";
import { spawn } from "node:child_process";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const dist = join(root, "dist", "ui");
const [name, out = `shot-${name}.png`, size = "800x600", query = "mock=1"] = process.argv.slice(2);
if (!name) { console.error("usage: node scripts/shots.mjs <name> [out.png] [WxH] [query]"); process.exit(2); }
const types = { ".html": "text/html", ".js": "text/javascript", ".css": "text/css", ".json": "application/json", ".svg": "image/svg+xml" };
const server = createServer((req, res) => {
  const p = join(dist, decodeURIComponent(new URL(req.url, "http://x").pathname));
  if (!p.startsWith(dist) || !existsSync(p) || !statSync(p).isFile()) { res.writeHead(404).end(); return; }
  res.writeHead(200, { "content-type": types[extname(p)] ?? "application/octet-stream" }).end(readFileSync(p));
});
server.listen(0, "127.0.0.1", () => {
  const port = server.address().port;
  const snapDir = process.env.SNAP_OUT ?? "/root/snap/chromium/common";
  mkdirSync(snapDir, { recursive: true });
  const tmp = join(snapDir, "shots-tmp.png");
  // async spawn: spawnSync would block this event loop and the server could not answer Chromium.
  const child = spawn(process.env.CHROMIUM ?? "/usr/bin/chromium-browser",
    ["--headless", "--no-sandbox", "--disable-gpu", "--virtual-time-budget=3000", `--window-size=${size.replace("x", ",")}`,
     `--screenshot=${tmp}`, `http://127.0.0.1:${port}/${name}/index.html?${query}`], { stdio: "inherit" });
  const timer = setTimeout(() => child.kill(), 60000);
  child.on("exit", (code) => {
    clearTimeout(timer);
    server.close();
    if (code === 0 && existsSync(tmp)) { copyFileSync(tmp, out); console.log("wrote " + out); process.exit(0); }
    process.exit(code || 1);
  });
});
