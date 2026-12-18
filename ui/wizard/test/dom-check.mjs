#!/usr/bin/env node
// DOM check of the first-run wizard in real Chromium (docs/UI-BUILD.md). Needs `npm run build` first.
// Drives the page over the DevTools protocol (Node's built-in WebSocket; no dependency).
// Run: node ui/wizard/test/dom-check.mjs   Exit code 1 on any failed check.
import { createServer } from "node:http";
import { readFileSync, existsSync, statSync, mkdirSync, mkdtempSync } from "node:fs";
import { join, extname, dirname } from "node:path";
import { tmpdir } from "node:os";
import { fileURLToPath } from "node:url";
import { spawn, execFileSync } from "node:child_process";

// Two builds are served: the NORMAL build (dist/ui, from `npm run build`; ?mock=1 must do nothing there)
// and a MOCK build made here with VITE_MOCK=1 into a temp folder (the only build that has the fake backend).
const repo = join(dirname(fileURLToPath(import.meta.url)), "../../..");
const normalDist = join(repo, "dist/ui");
const mockDist = join(mkdtempSync(join(tmpdir(), "wz-mock-")), "ui");
execFileSync(join(repo, "node_modules/.bin/vite"), ["build", "--outDir", mockDist, "--emptyOutDir", "--logLevel", "error"],
  { cwd: repo, env: { ...process.env, VITE_MOCK: "1" }, stdio: "inherit" });
const dist = mockDist;
const types = { ".html": "text/html", ".js": "text/javascript", ".css": "text/css", ".json": "application/json" };
const serve = (root) => createServer((req, res) => {
  const p = join(root, decodeURIComponent(new URL(req.url, "http://x").pathname));
  if (!p.startsWith(root) || !existsSync(p) || !statSync(p).isFile()) { res.writeHead(404).end(); return; }
  res.writeHead(200, { "content-type": types[extname(p)] ?? "application/octet-stream" }).end(readFileSync(p));
});
const server = serve(dist);
const server2 = serve(normalDist);
await new Promise((r) => server.listen(0, "127.0.0.1", r));
await new Promise((r) => server2.listen(0, "127.0.0.1", r));
let base = `http://127.0.0.1:${server.address().port}/wizard/index.html`;
const normalBase = `http://127.0.0.1:${server2.address().port}/wizard/index.html`;
const port = 9333 + Math.floor(Math.random() * 500);
const profile = "/root/snap/chromium/common/wz-profile-" + port;
mkdirSync(profile, { recursive: true });
const chrome = spawn(process.env.CHROMIUM ?? "/usr/bin/chromium-browser",
  ["--headless", "--no-sandbox", "--disable-gpu", `--remote-debugging-port=${port}`, `--user-data-dir=${profile}`, "about:blank"], { stdio: "ignore" });

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
async function connect() {
  for (let i = 0; i < 60; i++) {
    try {
      const list = await (await fetch(`http://127.0.0.1:${port}/json`)).json();
      const page = list.find((t) => t.type === "page");
      if (page) return page.webSocketDebuggerUrl;
    } catch { /* not up yet */ }
    await sleep(250);
  }
  throw new Error("chromium did not start");
}
const ws = new WebSocket(await connect());
await new Promise((r) => ws.addEventListener("open", r));
let id = 0; const waiting = new Map();
ws.addEventListener("message", (m) => { const d = JSON.parse(m.data); if (d.id && waiting.has(d.id)) { waiting.get(d.id)(d); waiting.delete(d.id); } });
const send = (method, params = {}) => new Promise((res) => { const i = ++id; waiting.set(i, res); ws.send(JSON.stringify({ id: i, method, params })); });
const ev = async (expr) => {
  const r = await send("Runtime.evaluate", { expression: expr, awaitPromise: true, returnByValue: true });
  if (r.result?.exceptionDetails) throw new Error(JSON.stringify(r.result.exceptionDetails.exception?.description ?? r.result.exceptionDetails));
  return r.result.result.value;
};
async function open(query, root = base, sel = ".wz-shell .wz-body") {
  await send("Page.navigate", { url: `${root}?${query}` });
  for (let i = 0; i < 50; i++) { await sleep(150); if (await ev(`!!document.querySelector(${JSON.stringify(sel)})`)) return; }
  throw new Error("wizard did not render: " + query);
}
const click = (sel) => ev(`document.querySelector(${JSON.stringify(sel)}).click()`);
const step = () => ev(`document.querySelector('.wz-body').dataset.step`);
const vis = (sel) => ev(`(()=>{const e=document.querySelector(${JSON.stringify(sel)});return !!e && e.offsetParent!==null})()`);
let failed = 0;
const check = (name, ok, extra = "") => { console.log(`${ok ? "PASS" : "FAIL"}  ${name}${extra ? "  [" + extra + "]" : ""}`); if (!ok) failed++; };

try {
  await send("Page.enable"); await send("Runtime.enable");
  for (const lang of ["he", "en"]) {
    await open(`mock=1&lang=${lang}&scenario=nokeys`);
    const dir = await ev(`document.documentElement.dir`);
    check(`${lang}: <html dir> follows the language`, dir === (lang === "he" ? "rtl" : "ltr"), dir);
    check(`${lang}: starts on the welcome step`, (await step()) === "welcome");
    check(`${lang}: Skip is visible`, await vis("[data-testid=wz-skip]"));
    await click("[data-testid=wz-next]");
    check(`${lang}: connect step`, (await step()) === "connect");
    check(`${lang}: Next is disabled with nothing connected`, await ev(`document.querySelector('[data-testid=wz-next]').disabled`));
    check(`${lang}: the big sign-in button is visible`, await vis("[data-testid=wz-signin]"));
    check(`${lang}: the key form is hidden until asked for`, !(await vis("#wz-pick")));
    // default route = OpenRouter sign-in: the primary big button comes first, the smaller "I have a key" below it
    const route = JSON.parse(await ev(`(()=>{const s=document.querySelector('[data-testid=wz-signin]'),k=document.querySelector('[data-testid=wz-havekey]');const a=s.getBoundingClientRect(),b=k.getBoundingClientRect();return JSON.stringify({primary:s.classList.contains('glass-button--primary'),keyPrimary:k.classList.contains('glass-button--primary'),signinFirst:a.top<b.top,bigger:a.height>=b.height})})()`));
    check(`${lang}: default route is the primary sign-in button, with "I have a key" below and not primary`, route.primary && !route.keyPrimary && route.signinFirst && route.bigger, JSON.stringify(route));
    await click("[data-testid=wz-havekey]");
    check(`${lang}: "I have a key" shows the provider list and exactly one card`, (await vis("#wz-pick")) &&
      (await ev(`[...document.querySelectorAll('.se-provider')].filter(e=>e.offsetParent!==null).length`)) === 1);
    await click("[data-testid=wz-signin]");
    for (let i = 0; i < 20 && (await ev(`document.querySelector('[data-testid=wz-next]').disabled`)); i++) await sleep(100);
    check(`${lang}: one-click sign-in connects and enables Next`, !(await ev(`document.querySelector('[data-testid=wz-next]').disabled`)) && (await vis("[data-testid=wz-connected]")));
    await click("[data-testid=wz-next]");
    check(`${lang}: hotkeys step shows both pickers`, (await step()) === "hotkeys" && (await vis("#wz-hk-main")) && (await vis("#wz-hk-region")));
    const caps = await ev(`getComputedStyle(document.querySelector('[data-testid=wz-hk-main-value]')).direction`);
    check(`${lang}: hotkey caps stay LTR`, caps === "ltr", caps);
    const overflow = await ev(`document.documentElement.scrollWidth <= document.documentElement.clientWidth`);
    check(`${lang}: no horizontal scroll`, overflow);
    check(`${lang}: Finish is enabled (the fake has a hotkey)`, !(await ev(`document.querySelector('[data-testid=wz-finish]').disabled`)));
    await click("[data-testid=wz-finish]");
    for (let i = 0; i < 30 && (await ev(`!!document.querySelector('.wz-body')`)); i++) await sleep(100);
    check(`${lang}: after Finish the wizard content is gone (the shell hides the window)`, !(await ev(`!!document.querySelector('.wz-body')`)));
  }
  // The normal build ignores ?mock=1 and shows the skip button on the "could not start" screen.
  await open("mock=1", normalBase, "[data-testid=wz-skip]");
  check("normal build: no backend, the page still offers Skip", await vis("[data-testid=wz-skip]"));
} catch (e) {
  console.log("FAIL  " + (e?.stack ?? e));
  failed++;
} finally {
  ws.close(); chrome.kill(); server.close(); server2.close();
}
console.log(failed === 0 ? "\nALL DOM CHECKS PASSED" : `\n${failed} DOM CHECK(S) FAILED`);
process.exit(failed === 0 ? 1 - 1 : 1);
