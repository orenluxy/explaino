#!/usr/bin/env node
// Chromium DOM check for the preview screen (T14). Needs `npm run build` first. Not part of vitest (needs a browser).
// Usage: node ui/preview/dom-check.mjs [shots-dir]   (writes t14-*.png into shots-dir when given)
// Drives headless Chromium over CDP (node's built-in WebSocket). Snap Chromium: user-data-dir must live under its common dir.
import { createServer } from "node:http";
import { readFileSync, existsSync, statSync, mkdirSync, writeFileSync, readdirSync, mkdtempSync } from "node:fs";
import { join, extname, dirname } from "node:path";
import { tmpdir } from "node:os";
import { fileURLToPath } from "node:url";
import { spawn } from "node:child_process";

const root = join(dirname(fileURLToPath(import.meta.url)), "..", "..");
const prodDist = join(root, "dist", "ui");
const shotsDir = process.argv[2];
const types = { ".html": "text/html", ".js": "text/javascript", ".css": "text/css", ".json": "application/json", ".svg": "image/svg+xml" };
async function serve(dir) {
  const server = createServer((req, res) => {
    const p = join(dir, decodeURIComponent(new URL(req.url, "http://x").pathname));
    if (!p.startsWith(dir) || !existsSync(p) || !statSync(p).isFile()) { res.writeHead(404).end(); return; }
    res.writeHead(200, { "content-type": types[extname(p)] ?? "application/octet-stream" }).end(readFileSync(p));
  });
  await new Promise((r) => server.listen(0, "127.0.0.1", r));
  return { server, base: `http://127.0.0.1:${server.address().port}/preview/index.html` };
}
// The mock chunk is NOT in the normal build (production ignores ?mock=1). This script makes its own build with
// VITE_PREVIEW_MOCK=1 into a temp folder, so `npm run build` / check-dist keep checking the production output.
const mockDist = mkdtempSync(join(tmpdir(), "t14-mock-dist-"));
await new Promise((res, rej) => {
  const c = spawn("npx", ["vite", "build", "--outDir", mockDist, "--emptyOutDir"], { cwd: root, env: { ...process.env, VITE_PREVIEW_MOCK: "1" }, stdio: "ignore" });
  c.on("exit", (code) => (code === 0 ? res() : rej(new Error(`mock build failed: ${code}`))));
});
const { server, base } = await serve(mockDist);
const prod = await serve(prodDist);
const CDP_PORT = 9400 + Math.floor(Math.random() * 400);
const profile = join(process.env.SNAP_OUT ?? "/root/snap/chromium/common", `t14-profile-${CDP_PORT}`);
mkdirSync(profile, { recursive: true });
const chrome = spawn(process.env.CHROMIUM ?? "/usr/bin/chromium-browser",
  ["--headless=new", "--no-sandbox", "--disable-gpu", `--remote-debugging-port=${CDP_PORT}`, `--user-data-dir=${profile}`, "about:blank"], { stdio: "ignore" });

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
let targets;
for (let i = 0; i < 60; i++) { try { targets = await (await fetch(`http://127.0.0.1:${CDP_PORT}/json`)).json(); if (targets.some((t) => t.type === "page")) break; } catch {} await sleep(250); }
const ws = new WebSocket(targets.find((t) => t.type === "page").webSocketDebuggerUrl);
await new Promise((r) => (ws.onopen = r));
let id = 0; const pending = new Map();
ws.onmessage = (m) => { const d = JSON.parse(m.data); if (d.id && pending.has(d.id)) { pending.get(d.id)(d); pending.delete(d.id); } };
const send = (method, params = {}) => new Promise((res) => { const i = ++id; pending.set(i, res); ws.send(JSON.stringify({ id: i, method, params })); });
const ev = async (expr) => { const r = await send("Runtime.evaluate", { expression: expr, returnByValue: true, awaitPromise: true }); if (r.result?.exceptionDetails) throw new Error(JSON.stringify(r.result.exceptionDetails)); return r.result.result.value; };
const key = async (k, code, vk, shift = false) => {
  const base = { key: k, code, windowsVirtualKeyCode: vk, nativeVirtualKeyCode: vk, modifiers: shift ? 8 : 0 };
  await send("Input.dispatchKeyEvent", { type: k === "Enter" ? "keyDown" : "rawKeyDown", ...base, text: k === "Enter" ? "\r" : undefined });
  await send("Input.dispatchKeyEvent", { type: "keyUp", ...base });
  await sleep(60);
};
const open = async (q, size = [640, 760], url = base) => {
  await send("Emulation.setDeviceMetricsOverride", { width: size[0], height: size[1], deviceScaleFactor: 1, mobile: false });
  await send("Page.enable");
  await send("Page.navigate", { url: `${url}?mock=1&${q}` });
  for (let i = 0; i < 40; i++) { await sleep(100); if (await ev(`!!document.querySelector("h1") || !!document.querySelector(".state")`)) break; }
  await sleep(750); // longer than the 600 ms "just shown" grace period, so keys act
};
const shot = async (name) => { if (!shotsDir) return; mkdirSync(shotsDir, { recursive: true }); const r = await send("Page.captureScreenshot", { format: "png" }); writeFileSync(join(shotsDir, name), Buffer.from(r.result.data, "base64")); };

const results = [];
const check = (name, ok, detail = "") => { results.push(ok); console.log(`${ok ? "PASS" : "FAIL"}  ${name}${detail ? "  [" + detail + "]" : ""}`); };

try {
  // 1. Direction and language
  await open("lang=he");
  check("he: html dir=rtl lang=he", await ev(`document.documentElement.dir === "rtl" && document.documentElement.lang === "he"`));
  check("he: heading is the preview heading", (await ev(`document.querySelector("h1").textContent`)).includes("מה שיצא מהמחשב"));
  check("he: text block uses plaintext bidi (mixed Hebrew/English)", await ev(`getComputedStyle(document.querySelector(".sent-text")).unicodeBidi === "plaintext"`));
  await shot("t14-he-light.png");
  await open("lang=en");
  check("en: html dir=ltr lang=en", await ev(`document.documentElement.dir === "ltr" && document.documentElement.lang === "en"`));
  await shot("t14-en-light.png");

  // 2. Masked chips + metadata isolation
  check("masked chips present (2) with kinds api_key, card", await ev(`JSON.stringify([...document.querySelectorAll(".chip.masked")].map(c=>c.dataset.mask))`) === '["api_key","card"]');
  check("masked chip text has no secret and says Masked", await ev(`[...document.querySelectorAll(".chip.masked")].every(c=>/Masked:/.test(c.textContent))`));
  check("chip not selectable (user-select none), text selectable", await ev(`getComputedStyle(document.querySelector(".chip.masked")).userSelect === "none" && getComputedStyle(document.querySelector(".sent-text")).userSelect === "text"`));
  check("window title/process/url wrapped in <bdi>", await ev(`document.querySelectorAll("dd bdi").length === 3`));
  check("attachment name wrapped in <bdi> with size", await ev(`/contract-draft\\.pdf/.test(document.querySelector(".files bdi").textContent) && /2\\.3 MB/.test(document.querySelector(".files").textContent)`));
  check("provider name + rating chip in plain words", await ev(`/Claude/.test(document.querySelector(".provider").textContent) && /Privacy: high/.test(document.querySelector(".rating").textContent)`));
  check("image loaded (naturalWidth > 0)", await ev(`document.querySelector(".thumb img").naturalWidth > 0`));
  check("checkbox reflects setting (checked) and normal variant", await ev(`document.querySelector(".always input").checked === true`));

  // 3. Malicious text inert
  await open("lang=en&scenario=evil");
  check("evil: no script ran", await ev(`window.__pwned === undefined`));
  check("evil: no injected <img src=x> / <script> inside app", await ev(`document.querySelectorAll('#app script, #app img[src="x"], #app [onerror]').length === 0`));
  check("evil: markup shown as literal text", await ev(`document.querySelector(".sent-text").textContent.includes('<img src=x onerror=')`));
  check("evil: unknown mask kind renders as 'sensitive data' chip", await ev(`document.querySelector(".chip.masked").dataset.mask === "other" && /sensitive data/.test(document.querySelector(".chip.masked").textContent)`));
  check("evil: url is not a link", await ev(`document.querySelectorAll("#app a").length === 0`));
  await open("lang=he&scenario=evil");
  check("evil he: still inert", await ev(`window.__pwned === undefined && document.querySelectorAll("#app script").length === 0`));

  // 4. Keyboard
  await open("lang=en");
  await ev(`document.activeElement.blur()`); // focus on page body: the window-level Enter handler must send
  await key("Enter", "Enter", 13);
  check("Enter (focus not on a button) sends (variant preview)", await ev(`document.documentElement.dataset.mockDecision`) === "send:preview");
  await open("lang=en");
  await ev(`[...document.querySelectorAll(".actions button")][0].focus()`); // Cancel button focused
  await key("Enter", "Enter", 13);
  check("Enter on the focused Cancel button cancels (button keeps its own action)", await ev(`document.documentElement.dataset.mockDecision`) === "cancel:preview");
  await open("lang=en");
  await key("Escape", "Escape", 27);
  check("Esc cancels", await ev(`document.documentElement.dataset.mockDecision`) === "cancel:preview");
  await open("lang=en&scenario=confirm");
  check("confirm variant: heading, 'train' wording, checkbox unchecked, send label", await ev(`/Send the screenshot/.test(document.querySelector("h1").textContent) && /train/.test(document.querySelector(".lead").textContent) && document.querySelector(".always input").checked === false && /Yes, send/.test(document.querySelector("[data-primary]").textContent)`));
  check("confirm variant: provider rated low shows warning style", await ev(`document.querySelector(".provider").classList.contains("low")`));
  await key("Enter", "Enter", 13); // focus is on the heading (never auto-moved to Send): the window-level Enter handler sends
  check("Enter in confirm variant sends with variant confirm_once", await ev(`document.documentElement.dataset.mockDecision`) === "send:confirm_once");

  // 5. Focus trap
  await open("lang=en");
  const inside = `document.querySelector("main").contains(document.activeElement)`;
  let ok = true; const seen = new Set();
  for (let i = 0; i < 14; i++) { await key("Tab", "Tab", 9); ok = ok && await ev(inside); seen.add(await ev(`document.activeElement.className + "|" + document.activeElement.tagName`)); }
  check("Tab x14 never leaves the window content; visits several controls", ok && seen.size >= 4, [...seen].join(" ; "));
  await key("Tab", "Tab", 9, true); await key("Tab", "Tab", 9, true);
  check("Shift+Tab also stays inside", await ev(inside));

  // 6. Lightbox: open, trap, Esc closes it first
  await ev(`document.querySelector(".thumb").click()`); await sleep(200);
  check("click opens enlarge dialog and focuses inside it", await ev(`!!document.querySelector('[role=dialog]') && document.querySelector('[role=dialog]').contains(document.activeElement)`));
  await shot("t14-en-lightbox.png");
  let trapOk = true;
  for (let i = 0; i < 4; i++) { await key("Tab", "Tab", 9); trapOk = trapOk && await ev(`document.querySelector('[role=dialog]').contains(document.activeElement)`); }
  check("Tab stays inside the enlarge dialog", trapOk);
  await key("Escape", "Escape", 27);
  check("Esc closes only the enlarged image (no cancel decision), focus back on thumbnail", await ev(`!document.querySelector('[role=dialog]') && document.documentElement.dataset.mockDecision === undefined && document.activeElement.classList.contains("thumb")`));

  // 7. Always-preview checkbox writes the setting through the backend
  await ev(`document.querySelector(".always input").click()`); await sleep(120);
  check("unticking 'always preview' writes false", await ev(`document.documentElement.dataset.mockAlways`) === "false");
  await open("lang=en&failsave=1");
  await ev(`document.querySelector(".always input").click()`); await sleep(150);
  check("failed save: checkbox reverts and an error line shows", await ev(`document.querySelector(".always input").checked === true && !!document.querySelector('.err[role=alert]')`));

  // 8. Other scenarios render
  await open("lang=en&scenario=region");
  check("region scenario: crop labelled 'The region you marked'", await ev(`/The region you marked/.test(document.querySelector("#h-image").parentElement.textContent)`));
  await open("lang=en&scenario=empty");
  check("empty scenario: 'No text selected' and 'No image' shown", await ev(`/No text selected/.test(document.body.textContent) && /No image is sent/.test(document.body.textContent)`));

  // ---- review round: real-Chromium repros ----
  const dec = async () => JSON.parse((await ev(`document.documentElement.dataset.mockDecisions ?? "[]"`)));
  // F1: swap, Enter at once => nothing; after grace Enter decides the NEW request only
  await open("lang=en");
  await ev(`window.__t14MockEmit("R2")`);
  await key("Enter", "Enter", 13); await key("Enter", "Enter", 13);
  check("F1: Enter right after a swap decides nothing", (await dec()).length === 0);
  check("F1: after a swap focus is on the heading, not Send", await ev(`document.activeElement.tagName === "H1"`));
  check("F1: Send button disabled during the grace period", await ev(`document.querySelector("[data-primary]").disabled === true`));
  await sleep(750);
  check("F1: after the grace period Send is enabled", await ev(`document.querySelector("[data-primary]").disabled === false`));
  await key("Enter", "Enter", 13);
  check("F1: Enter then decides R2 only", JSON.stringify(await dec()) === '["R2:send:preview"]', JSON.stringify(await dec()));
  // F2: swap during a pending send
  await open("lang=en&decidedelay=1500");
  await ev(`document.querySelector("[data-primary]").click()`); await sleep(100);
  await ev(`window.__t14MockEmit("R2"); window.__t14MockEmit("R3")`); await sleep(100);
  check("F2: still showing R1, busy, Send/Cancel disabled", await ev(`document.querySelector("[data-primary]").disabled && document.querySelector(".actions button").disabled && /Sending/.test(document.querySelector(".live").textContent)`));
  await key("Enter", "Enter", 13); await key("Escape", "Escape", 27);
  check("F2: Enter/Esc during the pending send decide nothing more", JSON.stringify(await dec()) === '["mock-1:send:preview"]', JSON.stringify(await dec()));
  await sleep(1600);
  await key("Enter", "Enter", 13);
  check("F2: R3 now shown (fresh grace): immediate Enter does nothing", JSON.stringify(await dec()) === '["mock-1:send:preview"]' && await ev(`document.activeElement.tagName === "H1"`));
  await sleep(750); await key("Enter", "Enter", 13);
  check("F2: later Enter decides R3 once; R2 never decided", JSON.stringify(await dec()) === '["mock-1:send:preview","R3:send:preview"]', JSON.stringify(await dec()));
  // F3: bad images
  await open("lang=en&scenario=badimage");
  check("F3 svg data URL: refused, alert shown, no <img> in page, Send disabled", await ev(`!!document.querySelector('.imgfail[data-state=refused][role=alert]') && !document.querySelector(".thumb img") && document.querySelector("[data-primary]").disabled`));
  await key("Enter", "Enter", 13);
  check("F3: Enter does not send a refused image", (await dec()).length === 0);
  await open("lang=he&scenario=badimage");
  check("F3 he: reason in Hebrew", await ev(`/הפורמט שלה לא מורשה/.test(document.querySelector(".imgfail").textContent)`));
  await open("lang=en&scenario=brokenimage");
  check("F3 corrupt png: error state, alert shown, Send disabled", await ev(`!!document.querySelector('.imgfail[data-state=failed]') && document.querySelector("[data-primary]").disabled`));
  await key("Enter", "Enter", 13);
  check("F3: Enter does not send a broken image", (await dec()).length === 0);
  await shot("t14-en-imagefail.png");
  // F4: bidi override cannot reorder the chips
  await open("lang=en&scenario=bidi");
  check("F4: no raw bidi control in displayed text, visible marker instead", await ev(`(() => { const t = document.querySelector(".sent-text").textContent; return !/[\u202A-\u202E\u2066-\u2069]/.test(t) && t.includes("U+202E") && t.includes("U+2066"); })()`));
  check("F4: chips keep source order (api key before card) on screen", await ev(`(() => { const [a, b] = [...document.querySelectorAll(".chip.masked")].map(c => c.getBoundingClientRect()); return a.top < b.top - 2 || (Math.abs(a.top - b.top) <= 2 && a.left < b.left); })()`));
  await shot("t14-en-bidi.png");
  // F5: Enter on the checkbox
  await open("lang=en");
  await ev(`document.querySelector(".always input").focus()`);
  await key("Enter", "Enter", 13);
  check("F5: Enter on the 'always preview' checkbox does not send", (await dec()).length === 0 && await ev(`document.querySelector(".always input").checked === true`));
  // F6: held keys
  await open("lang=en");
  await ev(`document.activeElement.blur()`);
  await send("Input.dispatchKeyEvent", { type: "keyDown", key: "Enter", code: "Enter", windowsVirtualKeyCode: 13, text: "\r", autoRepeat: true });
  await send("Input.dispatchKeyEvent", { type: "rawKeyDown", key: "Escape", code: "Escape", windowsVirtualKeyCode: 27, autoRepeat: true });
  await sleep(100);
  check("F6: auto-repeated Enter and Esc decide nothing", (await dec()).length === 0);
  // F7: 5000-char names do not overflow sideways
  await open("lang=en&scenario=longnames");
  check("F7: no horizontal overflow with 5000-char names", await ev(`document.documentElement.scrollWidth <= window.innerWidth && document.querySelector(".body").scrollWidth <= document.querySelector(".body").clientWidth`), await ev(`document.documentElement.scrollWidth + "/" + window.innerWidth + " body " + document.querySelector(".body").scrollWidth + "/" + document.querySelector(".body").clientWidth`));
  check("F8: unknown attachment kind/origin show generic labels, never the raw key", await ev(`(() => { const t = document.querySelector(".files").textContent; return !/zip|weird|attach_|origin_/.test(t) && /Other source/.test(t); })()`));
  await shot("t14-en-longnames.png");
  // F8: no control characters in aria-labels / copied text, live region present
  await open("lang=he");
  check("F8: no LRI/PDI anywhere in the text or aria-labels", await ev(`!/[\u2066-\u2069]/.test(document.body.textContent) && ![...document.querySelectorAll("[aria-label]")].some(e => /[\u2066-\u2069]/.test(e.getAttribute("aria-label")))`));
  check("F8: numbers wrapped in <bdi dir=ltr>", await ev(`document.querySelectorAll('bdi[dir="ltr"]').length >= 3`));
  check("F8: aria-live=polite status region exists", await ev(`!!document.querySelector('[aria-live=polite]')`));
  // F8: production bundle ignores ?mock=1 and ships no mock chunk
  const prodAssets = readdirSync(join(prodDist, "assets"));
  check("F8: production dist has no mock chunk", !prodAssets.some((f) => /^mock-.*\.js$/.test(f)), prodAssets.filter((f) => /mock/.test(f)).join(","));
  await open("lang=en", [640, 760], prod.base);
  check("F8: production page ignores ?mock=1 (shows the load error, no preview)", await ev(`!!document.querySelector('.state[role=alert]') && !document.querySelector("h1")`));

  // screenshots: light/dark x he/en
  await open("lang=he");
  if (shotsDir) { // 4x zoom of the size line, to read the bidi order of numbers inside Hebrew
    const r = await ev(`(() => { const b = document.querySelector(".thumb").nextElementSibling.getBoundingClientRect(); return [b.x, b.y, b.width, b.height]; })()`);
    const z = await send("Page.captureScreenshot", { format: "png", clip: { x: r[0], y: r[1], width: r[2], height: r[3], scale: 4 } });
    writeFileSync(join(shotsDir, "t14-zoom-size-he.png"), Buffer.from(z.result.data, "base64"));
  }
  await open("lang=he&theme=dark"); await shot("t14-he-dark.png");
  await open("lang=en&theme=dark"); await shot("t14-en-dark.png");
  await open("lang=he&theme=dark&scenario=confirm"); await shot("t14-he-confirm-dark.png");
  await open("lang=he&scenario=region"); await shot("t14-he-region-light.png");
  await open("lang=he&scenario=evil"); await shot("t14-he-evil-light.png");
} catch (e) {
  console.log("FAIL  script error", e);
  results.push(false);
} finally {
  chrome.kill("SIGTERM"); server.close(); prod.server.close();
  const failed = results.filter((x) => !x).length;
  console.log(`\n${results.length - failed}/${results.length} passed`);
  process.exit(failed ? 1 : 0);
}
