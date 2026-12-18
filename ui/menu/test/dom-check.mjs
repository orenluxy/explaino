// Chromium DOM check for the mini menu (docs/UI-BUILD.md "DOM check").
// Usage: npm run build && node ui/menu/test/dom-check.mjs
// Serves dist/ui over http on a free port, asks headless Chromium for the rendered DOM, and asserts the menu.
import { createServer } from "node:http";
import { readFile } from "node:fs/promises";
import { mkdirSync, readFileSync } from "node:fs";
import { spawn } from "node:child_process";
import { extname, join, normalize, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const root = resolve(fileURLToPath(new URL("../../../dist/ui", import.meta.url)));
const chromium = process.env.CHROMIUM ?? "/usr/bin/chromium-browser";
const types = { ".html": "text/html", ".js": "text/javascript", ".css": "text/css", ".json": "application/json", ".svg": "image/svg+xml" };

const server = createServer(async (req, res) => {
  const path = decodeURIComponent(new URL(req.url ?? "/", "http://x").pathname);
  const file = normalize(join(root, path.endsWith("/") ? path + "index.html" : path));
  if (!file.startsWith(root)) { res.writeHead(403).end(); return; }
  try {
    const body = await readFile(file);
    res.writeHead(200, { "content-type": types[extname(file)] ?? "application/octet-stream" }).end(body);
  } catch {
    res.writeHead(404).end();
  }
});

await new Promise((ok) => server.listen(0, "127.0.0.1", ok));
const port = server.address().port;

function dump(url) {
  return new Promise((ok, fail) => {
    const child = spawn(chromium, [
      "--headless", "--no-sandbox", "--disable-gpu", "--virtual-time-budget=3000",
      "--window-size=360,260", "--dump-dom", url,
    ]);
    let out = "";
    let err = "";
    child.stdout.on("data", (d) => (out += d));
    child.stderr.on("data", (d) => (err += d));
    child.on("error", fail);
    child.on("close", (code) => (code === 0 ? ok(out) : fail(new Error(`chromium exit ${code}: ${err.slice(-400)}`))));
  });
}

const checks = [];
function check(name, ok, detail = "") {
  checks.push({ name, ok });
  console.log(`${ok ? "PASS" : "FAIL"} ${name}${detail ? ` (${detail})` : ""}`);
}

try {
  const he = await dump(`http://127.0.0.1:${port}/menu/index.html?mock=1&lang=he`);
  check("hebrew: html lang/dir", /<html[^>]*lang="he"[^>]*dir="rtl"|<html[^>]*dir="rtl"[^>]*lang="he"/.test(he));
  check("hebrew: title", he.includes("<title>תפריט קטן</title>"));
  check("hebrew: five menu items", (he.match(/role="menuitem"/g) ?? []).length === 5);
  check("hebrew: mark-region entry", he.includes('data-action="mark_region"') && he.includes("סמן אזור"));
  check("hebrew: exactly one tab stop", (he.match(/tabindex="0"/g) ?? []).length === 1);
  check("hebrew: flat native surface (no glass)", /class="menu native"/.test(he) && !/class="glass/.test(he));
  check("hebrew: mock marker", he.includes('data-mock="1"'));
  check("no inline style attribute", !/\sstyle=/.test(he));
  check("no inline script", !/<script(?![^>]*src=)[^>]*>/.test(he));

  const en = await dump(`http://127.0.0.1:${port}/menu/index.html?mock=1&lang=en`);
  check("english: html lang/dir", /<html[^>]*lang="en"[^>]*dir="ltr"|<html[^>]*dir="ltr"[^>]*lang="en"/.test(en));
  check("english: Mark a region label", en.includes("Mark a region"));

  // ---- fit check: the window size in tauri.conf.json is LOGICAL px; Windows scales it by the monitor (114% here).
  // A 1.14 device pixel ratio gives the same CSS size as the real window. Content must fit with no scrollbar.
  const conf = JSON.parse(readFileSync(resolve(fileURLToPath(new URL("../../../src-tauri/tauri.conf.json", import.meta.url))), "utf8"));
  const win = conf.app.windows.find((w) => w.label === "menu");
  const cdpPort = 9222 + Math.floor(Math.random() * 700);
  const profile = "/root/snap/chromium/common/menu-fit-" + cdpPort;
  mkdirSync(profile, { recursive: true });
  const chrome = spawn(chromium, ["--headless", "--no-sandbox", "--disable-gpu", `--remote-debugging-port=${cdpPort}`, `--user-data-dir=${profile}`, "about:blank"], { stdio: "ignore" });
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  let wsUrl = "";
  for (let i = 0; i < 60 && !wsUrl; i++) {
    try { wsUrl = (await (await fetch(`http://127.0.0.1:${cdpPort}/json`)).json()).find((t) => t.type === "page")?.webSocketDebuggerUrl ?? ""; } catch { /* not up yet */ }
    if (!wsUrl) await sleep(250);
  }
  const ws = new WebSocket(wsUrl);
  await new Promise((r) => ws.addEventListener("open", r));
  let id = 0; const waiting = new Map();
  ws.addEventListener("message", (m) => { const d = JSON.parse(m.data); if (d.id && waiting.has(d.id)) { waiting.get(d.id)(d); waiting.delete(d.id); } });
  const send = (method, params = {}) => new Promise((res) => { const i = ++id; waiting.set(i, res); ws.send(JSON.stringify({ id: i, method, params })); });
  const ev = async (expr) => (await send("Runtime.evaluate", { expression: expr, returnByValue: true })).result.result.value;
  try {
    for (const lang of ["he", "en"]) {
      await send("Emulation.setDeviceMetricsOverride", { width: win.width, height: win.height, deviceScaleFactor: 1.14, mobile: false });
      await send("Page.navigate", { url: `http://127.0.0.1:${port}/menu/index.html?mock=1&lang=${lang}` });
      for (let i = 0; i < 40; i++) { await sleep(150); if (await ev(`document.querySelectorAll('[role=menuitem]').length`) === 5) break; }
      const m = JSON.parse(await ev(`(()=>{const items=[...document.querySelectorAll('[role=menuitem]')].map(e=>e.getBoundingClientRect());const last=items[items.length-1];const b=document.querySelector('[role=menuitem]');const d=document.documentElement;
        return JSON.stringify({n:items.length,dpr:devicePixelRatio,vw:innerWidth,vh:innerHeight,lastBottom:Math.round(last.bottom),maxRight:Math.round(Math.max(...items.map(r=>r.right))),minLeft:Math.round(Math.min(...items.map(r=>r.left))),
          rowH:Math.round(items[0].height),font:parseFloat(getComputedStyle(b).fontSize),vscroll:d.scrollHeight>d.clientHeight||document.body.scrollHeight>document.body.clientHeight,hscroll:d.scrollWidth>d.clientWidth,
          clipped:[...document.querySelectorAll('[role=menuitem] span')].some(s=>s.scrollWidth>s.clientWidth)})})()`));
      check(`${lang}: menu fits ${win.width}x${win.height} at 114% with no scrollbar (last row ends at ${m.lastBottom} of ${m.vh})`, Math.abs(m.dpr - 1.14) < 0.001 && m.n === 5 && m.lastBottom <= m.vh && m.maxRight <= m.vw && m.minLeft >= 0 && !m.vscroll && !m.hscroll && !m.clipped, JSON.stringify(m));
      check(`${lang}: menu text 13-15px and rows 28-36px tall`, m.font >= 13 && m.font <= 15 && m.rowH >= 28 && m.rowH <= 36, `font=${m.font} row=${m.rowH}`);
    }
  } finally {
    ws.close(); chrome.kill();
  }
} catch (e) {
  check("chromium ran", false, String(e.message ?? e));
} finally {
  server.close();
}

const failed = checks.filter((c) => !c.ok).length;
console.log(`${checks.length - failed}/${checks.length} checks passed`);
process.exitCode = failed ? 1 : 0;
