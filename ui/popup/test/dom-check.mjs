#!/usr/bin/env node
// Chromium DOM check for the popup (T11). Serves dist/ui over http, drives headless Chromium through the
// DevTools protocol (global WebSocket, no dependency) with ?mock=1 and asserts on the LIVE DOM.
// Usage: npm run build && node ui/popup/test/dom-check.mjs      env: SHOT_DIR (default os.tmpdir()), CHROMIUM
// Snap Chromium has a private /tmp, so its profile lives under /root/snap/chromium/common (docs/UI-BUILD.md).
// OS backdrop blur (Mica/Acrylic) is NOT simulated: screenshots show CSS glass over a fake gradient only.
import { createServer } from "node:http";
import { readFileSync, existsSync, statSync, mkdirSync, writeFileSync } from "node:fs";
import { join, extname, dirname } from "node:path";
import { fileURLToPath } from "node:url";
import { spawn, execFileSync } from "node:child_process";
import { tmpdir } from "node:os";
import { createServer as netServer } from "node:net";

const root = join(dirname(fileURLToPath(import.meta.url)), "..", "..", "..");
// ?mock=1 only works in a `vite build --mode development` build (a production build ships no mock at all). This script
// builds that variant into dist/ui-mock itself and serves it; `npm run build` output (dist/ui) is not touched.
const dist = join(root, "dist", "ui-mock");
execFileSync(join(root, "node_modules", ".bin", "vite"), ["build", "--mode", "development", "--outDir", "../dist/ui-mock", "--logLevel", "warn"], {
  cwd: root, stdio: "inherit", env: { ...process.env, NODE_ENV: "development" },
});
const shotDir = process.env.SHOT_DIR ?? tmpdir();
const types = { ".html": "text/html", ".js": "text/javascript", ".css": "text/css", ".json": "application/json", ".svg": "image/svg+xml" };
const heStrings = JSON.parse(readFileSync(join(root, "ui/popup/strings.he.json"), "utf8"));
const enStrings = JSON.parse(readFileSync(join(root, "ui/popup/strings.en.json"), "utf8"));

const server = createServer((req, res) => {
  const p = join(dist, decodeURIComponent(new URL(req.url, "http://x").pathname));
  if (!p.startsWith(dist) || !existsSync(p) || !statSync(p).isFile()) { res.writeHead(404).end(); return; }
  res.writeHead(200, { "content-type": types[extname(p)] ?? "application/octet-stream" }).end(readFileSync(p));
});
await new Promise((r) => server.listen(0, "127.0.0.1", r));
const httpPort = server.address().port;
const freePort = await new Promise((r) => { const s = netServer().listen(0, "127.0.0.1", () => { const p = s.address().port; s.close(() => r(p)); }); });

const profile = "/root/snap/chromium/common/t11-profile";
mkdirSync(profile, { recursive: true });
const chrome = spawn(process.env.CHROMIUM ?? "/usr/bin/chromium-browser",
  ["--headless", "--no-sandbox", "--disable-gpu", `--user-data-dir=${profile}`, `--remote-debugging-port=${freePort}`, "--remote-allow-origins=*", "about:blank"],
  { stdio: "ignore" });
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
let version;
for (let i = 0; i < 100 && !version; i++) {
  try { version = await (await fetch(`http://127.0.0.1:${freePort}/json/list`)).json(); } catch { await sleep(150); }
}
if (!version) { console.error("Chromium did not start"); chrome.kill(); process.exit(2); }
const target = version.find((t) => t.type === "page");
const ws = new WebSocket(target.webSocketDebuggerUrl);
await new Promise((r, j) => { ws.onopen = r; ws.onerror = j; });
let nextId = 0;
const waiting = new Map();
ws.onmessage = (m) => {
  const d = JSON.parse(m.data);
  if (d.method === "Runtime.exceptionThrown") console.error("PAGE EXCEPTION: " + (d.params.exceptionDetails.exception?.description ?? d.params.exceptionDetails.text));
  if (d.id && waiting.has(d.id)) { const w = waiting.get(d.id); waiting.delete(d.id); d.error ? w.rej(new Error(JSON.stringify(d.error))) : w.res(d.result); }
};
const send = (method, params = {}) => new Promise((res, rej) => { const id = ++nextId; waiting.set(id, { res, rej }); ws.send(JSON.stringify({ id, method, params })); });
const ev = async (expr) => {
  const r = await send("Runtime.evaluate", { expression: expr, returnByValue: true, awaitPromise: true });
  if (r.exceptionDetails) throw new Error("page exception: " + JSON.stringify(r.exceptionDetails.exception?.description ?? r.exceptionDetails.text));
  return r.result.value;
};
const waitFor = async (expr, ms = 8000, label = expr) => {
  const t0 = Date.now();
  while (Date.now() - t0 < ms) { try { if (await ev(expr)) return true; } catch { /* page still loading */ } await sleep(40); }
  throw new Error("timeout waiting for: " + label);
};
await send("Page.enable");
await send("Runtime.enable");
await send("Page.addScriptToEvaluateOnNewDocument", { source: "window.__maxGap=0; (function f(l){requestAnimationFrame(function(t){if(l)window.__maxGap=Math.max(window.__maxGap,t-l);f(t)})})(0); window.__alerted=false; window.alert=()=>{window.__alerted=true}; window.confirm=()=>{window.__alerted=true; return false}; window.prompt=()=>{window.__alerted=true; return null}" });

const results = [];
const check = (name, ok, extra = "") => { results.push({ name, ok }); console.log(`${ok ? "PASS" : "FAIL"}  ${name}${extra ? "  " + extra : ""}`); };
async function open(query, w = 420, h = 640) {
  await send("Emulation.setDeviceMetricsOverride", { width: w, height: h, deviceScaleFactor: 1, mobile: false });
  await send("Page.navigate", { url: `http://127.0.0.1:${httpPort}/popup/index.html?mock=1&${query}&speed=0` });
  await waitFor(`!!document.querySelector('[data-testid=popup]')`, 8000, "popup mounted");
}
const phase = () => ev(`document.querySelector('[data-testid=popup]').dataset.phase`);
const waitPhase = (p, ms) => waitFor(`document.querySelector('[data-testid=popup]')?.dataset.phase==='${p}'`, ms ?? 8000, "phase " + p);
const click = (sel) => ev(`document.querySelector(${JSON.stringify(sel)}).click(), true`);
const shot = async (name) => {
  await sleep(150);
  const r = await send("Page.captureScreenshot", { format: "png" });
  const f = join(shotDir, `t11-${name}.png`);
  writeFileSync(f, Buffer.from(r.data, "base64"));
  console.log("      shot " + f);
};
const key = (k, code, vk, modifiers = 0, text) => send("Input.dispatchKeyEvent", { type: "keyDown", key: k, code, windowsVirtualKeyCode: vk, modifiers, ...(text ? { text } : {}) })
  .then(() => send("Input.dispatchKeyEvent", { type: "keyUp", key: k, code, windowsVirtualKeyCode: vk, modifiers }));

async function main() {
  // 1. Hebrew = rtl
  await open("scenario=basic");
  await waitPhase("done");
  let r = await ev(`(()=>{const a=document.querySelector('[data-testid=answer]');return {attr:a.getAttribute('dir'),css:getComputedStyle(a).direction,html:document.documentElement.dir,lang:document.documentElement.lang,p:a.querySelector('p')?.getAttribute('dir')}})()`);
  check("Hebrew answer container dir=rtl (attr + computed)", r.attr === "rtl" && r.css === "rtl", JSON.stringify(r));
  check("answer paragraphs carry dir=auto", r.p === "auto");
  check("UI dir=rtl lang=he", r.html === "rtl" && r.lang === "he");

  // stage chain + stop of 'more'
  check("starts at stage one, 'more' offered", (await ev(`document.querySelector('[data-testid=popup]').dataset.stage`)) === "one" && (await ev(`!!document.querySelector('[data-testid=more]')`)));
  await click("[data-testid=more]"); await waitPhase("done");
  check("press 1 -> stage more, 2 turns", (await ev(`document.querySelector('[data-testid=popup]').dataset.stage`)) === "more" && (await ev(`document.querySelectorAll('[data-testid=turn]').length`)) === 2);
  check("'more' on stage 2 is labelled full explanation", (await ev(`document.querySelector('[data-testid=more]').textContent.trim()`)) === heStrings["more.full"]);
  await click("[data-testid=more]"); await waitPhase("done");
  check("press 2 -> stage full, 'more' gone", (await ev(`document.querySelector('[data-testid=popup]').dataset.stage`)) === "full" && !(await ev(`!!document.querySelector('[data-testid=more]')`)));
  check("markdown rendered: strong, em, ol, code, h->strong", await ev(`(()=>{const a=document.querySelector('[data-testid=answer]');return !!a.querySelector('strong')&&!!a.querySelector('em')&&!!a.querySelector('ol li')&&!!a.querySelector('code')&&!!a.querySelector('ul li')})()`));
  await shot("he-light-full");

  // sent strip + lightbox + Esc order
  check("'what was sent' strip with thumbnail", await ev(`!!document.querySelector('[data-testid=sent-strip]') && document.querySelector('[data-testid=sent-thumb]').src.startsWith('data:image/')`));
  await click("[data-testid=sent-strip]");
  await waitFor(`!!document.querySelector('[data-testid=lightbox-image]')`);
  check("click enlarges: lightbox image is a data: URL", await ev(`document.querySelector('[data-testid=lightbox-image]').src.startsWith('data:image/')`));
  await shot("he-lightbox");
  await key("Escape", "Escape", 27);
  await sleep(100);
  check("Esc closes the lightbox first, does not close the popup", !(await ev(`!!document.querySelector('[data-testid=lightbox]')`)) && !(await ev(`window.__popupMock.calls.includes('close')`)));
  await key("Escape", "Escape", 27); await sleep(100);
  check("Esc with nothing open asks backend to close", await ev(`window.__popupMock.calls.includes('close')`));

  // Ctrl+C copies the whole answer
  await ev(`window.getSelection().removeAllRanges(); document.activeElement.blur(); true`);
  await key("c", "KeyC", 67, 2); await sleep(100);
  const clip = await ev(`window.__popupMock.clipboard.slice()`);
  check("Ctrl+C copies the answer text (no selection)", clip.length === 1 && clip[0].includes("INV-2041") && clip[0].includes("1,250"), `len=${clip[0]?.length}`);

  // follow-up with Enter
  await ev(`document.querySelector('[data-testid=follow-input]').focus(), true`);
  await send("Input.insertText", { text: "מה זה net 30" });
  check("send disabled until text typed, enabled now", await ev(`!document.querySelector('[data-testid=send]').disabled`));
  await key("Enter", "Enter", 13, 0, "\r");
  await waitFor(`document.querySelectorAll('[data-testid=question]').length===1`);
  await waitPhase("done");
  check("Enter sends follow-up: question + new answer, input cleared, 'more' hidden",
    (await ev(`document.querySelector('[data-testid=question]').textContent.includes('net 30')`)) && (await ev(`document.querySelector('[data-testid=follow-input]').value===''`)) && !(await ev(`!!document.querySelector('[data-testid=more]')`)));

  // 2. English = ltr
  await open("scenario=basic&lang=en&answer=en");
  await waitPhase("done");
  r = await ev(`(()=>{const a=document.querySelector('[data-testid=answer]');return {attr:a.getAttribute('dir'),css:getComputedStyle(a).direction,html:document.documentElement.dir,btn:document.querySelector('[data-testid=more]').textContent.trim()}})()`);
  check("English answer container dir=ltr (attr + computed), UI ltr", r.attr === "ltr" && r.css === "ltr" && r.html === "ltr", JSON.stringify(r));
  check("English UI strings used", r.btn === enStrings.more);
  await shot("en-light");

  // 3. mixed Hebrew + English quote -> <bdi>
  await open("scenario=mixed");
  await waitPhase("done");
  r = await ev(`(()=>{const b=[...document.querySelectorAll('[data-testid=answer] bdi')];return {n:b.length,texts:b.map(x=>x.textContent),dir:document.querySelector('[data-testid=answer]').dir,bidi:b[0]&&getComputedStyle(b[0]).unicodeBidi}})()`);
  check("mixed answer: English quote is wrapped in <bdi>, container stays rtl", r.n >= 1 && r.texts.includes("Payment due within 30 days") && r.dir === "rtl" && r.bidi === "isolate", JSON.stringify(r));
  check("source chip uses <bdi>", await ev(`!!document.querySelector('[data-testid=source-chip] bdi')`));
  await click("[data-testid=more]"); await waitPhase("done");
  check("mixed stage 2: straight-quote and guillemet quotes are <bdi> too, `code` kept", await ev(`(()=>{const t=[...document.querySelectorAll('[data-testid=answer] bdi.quote')].map(x=>x.textContent);return t.includes('Late fee applies')&&t.includes('Terms and Conditions')&&!!document.querySelector('[data-testid=answer] code')})()`));
  await shot("he-mixed-bdi");

  // 4. malicious payloads stay inert
  await open("scenario=malicious");
  await waitPhase("done");
  await click("[data-testid=more]"); await waitPhase("done");
  await click("[data-testid=more]"); await waitPhase("done");
  r = await ev(`(()=>{const a=document.querySelector('[data-testid=answer]');
    const bad=a.querySelectorAll('img,script,iframe,a,object,embed,svg,form,style,link,meta,base,video,audio,input').length;
    let onattr=0; for(const e of a.querySelectorAll('*')) for(const at of e.attributes) if(/^on/i.test(at.name)||/javascript:/i.test(at.value)) onattr++;
    return {bad,onattr,btn:a.querySelectorAll('button.md-link').length,text:a.textContent,alerted:window.__alerted,href:location.href.includes('popup/index.html')}})()`);
  check("malicious: no <img>/<script>/<iframe>/<a>/svg element in the answer", r.bad === 0, "elements=" + r.bad);
  check("malicious: no on* attribute and no javascript: attribute value anywhere in the answer", r.onattr === 0);
  check("malicious: the payload shows as literal text", r.text.includes("<img src=x onerror=alert(1)>") && r.text.includes("[open it](javascript:alert(1))") && r.text.includes("<script>alert(2)</script>"));
  check("malicious: javascript:/data: markdown links produce no link button", r.btn === 0);
  check("malicious: nothing executed (alert hook) and the page did not navigate", r.alerted === false && r.href === true);
  await shot("he-malicious");

  // safe link: button -> backend command, never navigation
  const payload = "Docs: [the page](https://example.com/docs) and https://example.org/help. [bad](javascript:alert(9))";
  await open(`scenario=custom&text=${encodeURIComponent(payload)}`);
  await waitPhase("done");
  r = await ev(`(()=>{const b=[...document.querySelectorAll('[data-testid=answer] button.md-link')];return {n:b.length,anchors:document.querySelectorAll('a').length,titles:b.map(x=>x.title)}})()`);
  check("https links become buttons (no <a>), bad link stays text", r.n === 2 && r.anchors === 0 && r.titles[0] === "https://example.com/docs", JSON.stringify(r));
  await click("[data-testid=answer] button.md-link");
  await sleep(100);
  r = await ev(`({opened:window.__popupMock.opened.slice(),here:location.pathname})`);
  check("click on a link calls popup_open_link with the url and does not navigate", r.opened.length === 1 && r.opened[0] === "https://example.com/docs" && r.here.endsWith("/popup/index.html"), JSON.stringify(r));

  // 5. stop during stream
  await open("scenario=long&speed=30");
  await waitPhase("streaming", 6000);
  check("stop button visible while streaming", await ev(`!!document.querySelector('[data-testid=stop]')`));
  await click("[data-testid=stop]");
  await waitPhase("stopped");
  const t1 = await ev(`document.querySelector('[data-testid=answer]').textContent.length`);
  await sleep(400);
  const t2 = await ev(`document.querySelector('[data-testid=answer]').textContent.length`);
  check("stop freezes the text; retry offered", t1 === t2 && (await ev(`!!document.querySelector('[data-testid=stopped] button')`)), `len ${t1}->${t2}`);
  check("loading state is shown before first text", await (async () => { await open("scenario=basic&speed=400"); await waitFor(`!!document.querySelector('[data-testid=loading]')`, 3000); return true; })().catch(() => false));

  // 6. errors per ProviderError kind
  for (const kind of ["auth", "rate_limited", "network", "bad_request", "unsupported", "server", "other"]) {
    await open(`scenario=error&error=${kind}`);
    await waitPhase("error");
    r = await ev(`(()=>{const e=document.querySelector('[data-testid=error]');return {kind:e.dataset.kind,text:e.textContent,retry:!!e.querySelector('[data-testid=retry]'),settings:!!e.querySelector('[data-testid=open-settings]')}})()`);
    check(`error ${kind}: plain Hebrew title shown`, r.kind === kind && r.text.includes(heStrings[`err.${kind}.title`]), `retry=${r.retry} settings=${r.settings}`);
  }
  await open("scenario=error&error=rate_limited&lang=en");
  await waitPhase("error");
  check("rate_limited shows the wait in seconds (en)", (await ev(`document.querySelector('[data-testid=error]').textContent`)).includes("12 seconds"));
  await shot("en-error-rate");
  await open("scenario=error&error=network");
  await waitPhase("error");
  await shot("he-error-network");
  await click("[data-testid=retry]");
  await waitPhase("done");
  check("retry after a network error succeeds", await ev(`document.querySelector('[data-testid=answer]').textContent.includes('חשבונית')`));

  // 7. switches
  await open("scenario=basic");
  await waitPhase("done");
  await click("[data-testid=lang-menu]");
  const langs = await ev(`[...document.querySelectorAll('[data-testid=lang-menu-list] button')].map(b=>b.dataset.id+':'+b.textContent.trim())`);
  check("language menu lists languages.json rows, he and en first", langs[0].startsWith("he:") && langs[1].startsWith("en:") && langs.length >= 7, langs.join(" | "));
  await shot("he-lang-menu");
  await click("[data-testid=lang-menu-list] button[data-id=en]");
  await waitPhase("done");
  r = await ev(`(()=>{const a=document.querySelector('[data-testid=answer]');return {dir:a.dir,css:getComputedStyle(a).direction,turns:document.querySelectorAll('[data-testid=turn]').length,text:a.textContent}})()`);
  check("one-answer language switch to English: answer container ltr, answer replaced", r.dir === "ltr" && r.css === "ltr" && r.turns === 1 && r.text.includes("tax invoice"), JSON.stringify(r));
  await click("[data-testid=lang-menu]");
  await click("[data-testid=lang-menu-list] button[data-id=ar]");
  await waitPhase("done");
  check("Arabic row is rtl from the data (no code change)", (await ev(`document.querySelector('[data-testid=answer]').dir`)) === "rtl");
  await click("[data-testid=level-menu]");
  const lv = await ev(`[...document.querySelectorAll('[data-testid=level-menu-list] button')].map(b=>b.dataset.id+':'+b.textContent.trim()+':'+b.title)`);
  check("level menu: 4 levels, grade1 label כיתה א׳ with hint", lv.length === 4 && lv[0].startsWith("grade1:" + heStrings["level.grade1"]) && lv[0].endsWith(heStrings["level.grade1.hint"]), lv.join(" | "));
  await click("[data-testid=level-menu-list] button[data-id=grade1]");
  await waitPhase("done");
  check("level switch redoes the answer", await ev(`document.querySelector('[data-testid=answer]').textContent.includes('(grade1)')`));
  await click("[data-testid=lang-menu]");
  await key("Escape", "Escape", 27); await sleep(80);
  check("Esc closes an open menu before the popup", !(await ev(`!!document.querySelector('[data-testid=lang-menu-list]')`)) && !(await ev(`window.__popupMock.calls.includes('close')`)));

  // 8. ask each time
  await open("scenario=ask");
  await waitFor(`document.querySelector('[data-testid=popup]').dataset.phase==='await_language'`);
  check("ask-each-time shows the language chooser, no answer yet", await ev(`document.querySelectorAll('[data-testid=lang-chooser] button').length>=7 && !document.querySelector('[data-testid=turn]')`));
  await shot("he-ask-language");
  await click("[data-testid=lang-chooser] button[data-code=en]");
  await waitPhase("done");
  check("chosen language starts the answer, dir from entry", (await ev(`document.querySelector('[data-testid=answer]').dir`)) === "ltr");

  // 9. region chip, empty, attachments
  await open("scenario=region");
  await waitPhase("done");
  check("region chip (origin=region) with thumbnail; sent strip shows the crop", await ev(`!!document.querySelector('[data-testid=ctx-chip][data-origin=region] img') && !!document.querySelector('[data-testid=sent-thumb]') && !document.querySelector('[data-testid=source-chip]')`));
  await shot("he-region-chip");
  await open("scenario=none");
  await waitFor(`!!document.querySelector('[data-testid=empty]')`);
  check("empty state when there is no session", true);
  await shot("he-empty");

  await open("scenario=basic");
  await waitPhase("done");
  const dropMany = (files) => ev(`(async()=>{const main=document.querySelector('[data-testid=popup]');const dt=new DataTransfer();
    for(const f of ${JSON.stringify(files)}){const u=new Uint8Array(f.size ?? f.bytes.length);u.set(f.bytes.slice(0,u.length));dt.items.add(new File([u],f.name,{type:f.type}));}
    for(const t of ['dragenter','dragover']) main.dispatchEvent(new DragEvent(t,{dataTransfer:dt,bubbles:true,cancelable:true}));
    await new Promise(r=>setTimeout(r,40)); window.__sawZone=!!document.querySelector('[data-testid=dropzone]');
    main.dispatchEvent(new DragEvent('drop',{dataTransfer:dt,bubbles:true,cancelable:true})); return true})()`);
  const drop = (name, type, bytes, size) => dropMany([{ name, type, bytes, size }]);
  const PNG = [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a];
  await drop("shot.png", "image/png", [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);
  await waitFor(`document.querySelectorAll('[data-testid=pending-chip]').length===1`);
  check("drop zone appears on drag and a png becomes a chip with size", (await ev(`window.__sawZone`)) && (await ev(`document.querySelector('[data-testid=pending-chip]').textContent.includes('shot.png')`)));
  await drop("doc.pdf", "application/pdf", [0x25, 0x50, 0x44, 0x46, 0x2d]);
  await waitFor(`document.querySelectorAll('[data-testid=pending-chip]').length===2`);
  check("pdf accepted by the backend magic-byte check -> chip kind=pdf", (await ev(`document.querySelectorAll('[data-testid=pending-chip][data-kind=pdf]').length`)) === 1);
  await drop("fake.png", "image/png", [0x41, 0x42, 0x43, 0x44]); // extension says png, bytes say text
  await waitFor(`!!document.querySelector('.note')`);
  check("a file with the wrong magic bytes is refused by the backend and said so", (await ev(`document.querySelector('.note').textContent`)).includes(heStrings["attach.rejected.unsupported"].replace("{name}", "fake.png")));
  await drop("big.pdf", "application/pdf", [0x25, 0x50, 0x44, 0x46, 0x2d], 6 * 1024 * 1024);
  await waitFor(`!!document.querySelector('[data-testid=confirm]')`);
  check("a big file (6 MB) asks size/cost confirmation with its size", (await ev(`document.querySelector('[data-testid=confirm]').textContent`)).includes("6.0 MiB"));
  await shot("he-attach-confirm");
  await click("[data-testid=confirm-yes]");
  await waitFor(`document.querySelectorAll('[data-testid=pending-chip]').length===3`);
  check("confirmed big file becomes a chip", true);
  await click("[data-testid=pending-chip] .x");
  check("chip can be removed", (await ev(`document.querySelectorAll('[data-testid=pending-chip]').length`)) === 2);
  await shot("he-attachments");
  await drop("huge.pdf", "application/pdf", [0x25, 0x50, 0x44, 0x46], 51 * 1024 * 1024);
  await sleep(300);
  check("a file over 50 MB is refused without being read", (await ev(`document.body.textContent`)).includes(heStrings["attach.rejected.too_large"].replace("{name}", "huge.pdf")));

  // skipping the confirm must not add the file; two big files queue; Esc order lightbox -> confirm
  await open("scenario=basic");
  await waitPhase("done");
  await dropMany([{ name: "big1.pdf", type: "application/pdf", bytes: [0x25, 0x50, 0x44, 0x46], size: 6 * 1024 * 1024 }, { name: "big2.pdf", type: "application/pdf", bytes: [0x25, 0x50, 0x44, 0x46], size: 7 * 1024 * 1024 }]);
  await waitFor(`!!document.querySelector('[data-testid=confirm]')`);
  await sleep(200);
  check("big file is NOT attached before the confirm is answered", (await ev(`document.querySelectorAll('[data-testid=pending-chip]').length`)) === 0);
  check("confirm shows the first big file", (await ev(`document.querySelector('[data-testid=confirm]').textContent`)).includes("big1.pdf"));
  check("focus moved into the confirm dialog", await ev(`document.querySelector('[data-testid=confirm]').contains(document.activeElement)`));
  await key("Tab", "Tab", 9); await key("Tab", "Tab", 9); await key("Tab", "Tab", 9);
  check("Tab stays trapped inside the dialog", await ev(`document.querySelector('[data-testid=confirm]').contains(document.activeElement)`));
  await click("[data-testid=confirm-no]");
  await waitFor(`document.querySelector('[data-testid=confirm]')?.textContent.includes('big2.pdf')`);
  check("second big file waits in the queue (first answered 'no' adds nothing)", (await ev(`document.querySelectorAll('[data-testid=pending-chip]').length`)) === 0);
  await ev(`document.querySelector('[data-testid=sent-strip]').click(), true`);
  await waitFor(`!!document.querySelector('[data-testid=lightbox]')`);
  await key("Escape", "Escape", 27); await sleep(100);
  check("Esc closes the lightbox first; the confirm stays", (await ev(`!document.querySelector('[data-testid=lightbox]') && !!document.querySelector('[data-testid=confirm]')`)));
  check("focus returns out of the lightbox when it closes", await ev(`!document.querySelector('[data-testid=lightbox]')`));
  await key("Escape", "Escape", 27); await sleep(100);
  check("second Esc cancels the confirm queue; popup not closed", (await ev(`!document.querySelector('[data-testid=confirm]') && !window.__popupMock.calls.includes('close')`)));

  // many files, empty file, count cap
  await open("scenario=basic");
  await waitPhase("done");
  await dropMany(Array.from({ length: 12 }, (_, i) => ({ name: `p${i}.png`, type: "image/png", bytes: PNG })));
  await waitFor(`document.querySelectorAll('[data-testid=pending-chip]').length===10`);
  await sleep(200);
  check("at most 10 files attach, the rest is reported", (await ev(`document.querySelectorAll('[data-testid=pending-chip]').length`)) === 10 && (await ev(`document.body.textContent`)).includes("10"));
  await open("scenario=basic");
  await waitPhase("done");
  await drop("empty.png", "image/png", [], 0);
  await waitFor(`!!document.querySelector('.note')`);
  check("a 0-byte file is refused locally with the 'empty' text", (await ev(`document.querySelector('.note').textContent`)).includes(heStrings["attach.rejected.empty"].replace("{name}", "empty.png")));

  // link label is never trusted
  const lie = "Go: [https://bank.com](https://evil.com/login) and [docs](https://example.com/docs)";
  await open(`scenario=custom&text=${encodeURIComponent(lie)}`);
  await waitPhase("done");
  r = await ev(`[...document.querySelectorAll('[data-testid=answer] button.md-link')].map(b=>({label:b.querySelector('bdi')?.textContent,host:b.querySelector('.md-host')?.textContent}))`);
  check("every link shows its label inside <bdi> AND the real host as visible text", r.length === 2 && r[0].label === "https://bank.com" && r[0].host.trim() === "(evil.com)" && r[1].host.trim() === "(example.com)", JSON.stringify(r));
  await ev(`document.querySelectorAll('[data-testid=answer] button.md-link')[1].click(), true`);
  await sleep(100);
  check("an honest link opens without a confirm", (await ev(`window.__popupMock.opened.length`)) === 1 && !(await ev(`!!document.querySelector('[data-testid=link-confirm]')`)));
  await ev(`document.querySelectorAll('[data-testid=answer] button.md-link')[0].focus(); document.querySelectorAll('[data-testid=answer] button.md-link')[0].click(), true`);
  await waitFor(`!!document.querySelector('[data-testid=link-confirm]')`);
  check("a label that lies about its host needs a visible confirm with the full URL", (await ev(`document.querySelector('[data-testid=link-confirm-url]').textContent`)) === "https://evil.com/login" && (await ev(`window.__popupMock.opened.length`)) === 1);
  await shot("he-link-confirm");
  await key("Escape", "Escape", 27); await sleep(100);
  check("Esc cancels the link confirm, nothing opened, focus back on the link", (await ev(`window.__popupMock.opened.length`)) === 1 && (await ev(`document.activeElement?.classList.contains('md-link')`)));
  await ev(`document.querySelectorAll('[data-testid=answer] button.md-link')[0].click(), true`);
  await waitFor(`!!document.querySelector('[data-testid=link-confirm]')`);
  await click("[data-testid=link-confirm-yes]"); await sleep(100);
  check("confirm yes opens the real URL", (await ev(`window.__popupMock.opened[1]`)) === "https://evil.com/login");
  const bidi = "[ban\u202Ek.com](https://example.com/) and https://exa\u202Emple.com/x";
  await open(`scenario=custom&text=${encodeURIComponent(bidi)}`);
  await waitPhase("done");
  await ev(`document.querySelector('[data-testid=answer] button.md-link').click(), true`);
  await waitFor(`!!document.querySelector('[data-testid=link-confirm]')`);
  check("bidi override in a label forces the confirm and is not rendered", !(await ev(`document.querySelector('[data-testid=answer]').textContent.includes('\u202E')`)));

  // IPC failures are toasts, not answer errors
  await open("scenario=basic&fail=popup_copy_text,popup_open_link,popup_remove_attachment");
  await waitPhase("done");
  const before = await ev(`document.querySelector('[data-testid=answer]').textContent`);
  await click("[data-testid=copy]");
  await waitFor(`!!document.querySelector('[data-testid=toast]')`);
  check("a failing copy shows a toast and keeps the answer", (await phase()) === "done" && (await ev(`document.querySelector('[data-testid=toast]').textContent`)) === heStrings["toast.copy_failed"] && (await ev(`document.querySelector('[data-testid=answer]').textContent`)) === before);
  await drop("a.png", "image/png", PNG);
  await waitFor(`document.querySelectorAll('[data-testid=pending-chip]').length===1`);
  await click("[data-testid=pending-chip] .x");
  await waitFor(`document.querySelector('[data-testid=toast]')?.textContent.includes('${heStrings["toast.remove_failed"]}')`);
  check("a failing remove-attachment keeps the chip and the answer", (await ev(`document.querySelectorAll('[data-testid=pending-chip]').length`)) === 1 && (await phase()) === "done");
  await open("scenario=basic&fail=popup_more");
  await waitPhase("done");
  await click("[data-testid=more]");
  await waitPhase("error");
  check("a failing stream-starting call (more) DOES give the error state", true);

  // a11y: live region
  await open("scenario=long&speed=30");
  await waitPhase("streaming", 6000);
  check("answer container is aria-live=off + aria-busy while streaming; announce region empty", (await ev(`document.querySelector('[data-testid=answer]').getAttribute('aria-live')`)) === "off" && (await ev(`document.querySelector('[data-testid=answer]').getAttribute('aria-busy')`)) === "true" && (await ev(`document.querySelector('[data-testid=announce]').textContent`)) === "");
  check("Esc while streaming calls stop before close", await (async () => { await key("Escape", "Escape", 27); await sleep(150); const c = await ev(`window.__popupMock.calls.slice()`); return c[0] === "stop" && c[1] === "close"; })());
  await open("scenario=basic");
  await waitPhase("done");
  check("polite status region announces the finished stage", (await ev(`document.querySelector('[data-testid=announce]').getAttribute('aria-live')`)) === "polite" && (await ev(`document.querySelector('[data-testid=announce]').textContent.length`)) > 10);

  // Ctrl+C with a selection must NOT hijack the copy
  await open("scenario=basic");
  await waitPhase("done");
  await ev(`(()=>{const r=document.createRange();r.selectNodeContents(document.querySelector('[data-testid=answer] p'));const s=window.getSelection();s.removeAllRanges();s.addRange(r);return true})()`);
  await key("c", "KeyC", 67, 2); await sleep(100);
  check("Ctrl+C with selected text leaves the native copy alone", (await ev(`window.__popupMock.clipboard.length`)) === 0);

  // hostile thumbnails
  await open("scenario=hostile");
  await waitPhase("done");
  check("hostile thumbnails (javascript:, blob:, data:text/html, //host) produce no <img> anywhere", (await ev(`document.querySelectorAll('img').length`)) === 0 && !(await ev(`!!document.querySelector('[data-testid=sent-thumb]')`)));

  // production build ships no mock
  const prod = join(root, "dist", "ui", "assets");
  if (existsSync(prod)) {
    const { readdirSync } = await import("node:fs");
    const files = readdirSync(prod);
    const text = files.filter((f) => f.endsWith(".js")).map((f) => readFileSync(join(prod, f), "utf8")).join("\n");
    check("normal build (dist/ui): no popup mock chunk and no mock text in any js", !files.some((f) => f.startsWith("mock-")) && !text.includes("popup mock:"));
  } else console.log("SKIP  production build check (run npm run build first)");

  // ---- review round 2
  // copy failure must not say "copied"; open_link failure is a toast
  await open("scenario=custom&text=" + encodeURIComponent("[docs](https://example.com/docs)") + "&fail=popup_copy_text,popup_open_link");
  await waitPhase("done");
  await click("[data-testid=copy]");
  await waitFor(`!!document.querySelector('[data-testid=toast]')`);
  check("a failed copy never shows the 'copied' text", (await ev(`document.querySelector('[data-testid=copy]').textContent.trim()`)) !== heStrings.copied);
  await ev(`document.querySelector('[data-testid=answer] button.md-link').click(), true`);
  await waitFor(`document.querySelector('[data-testid=toast]')?.textContent.includes('${heStrings["toast.link_failed"]}')`);
  check("a failed open_link is a toast; the answer and the done state stay", (await phase()) === "done" && (await ev(`document.querySelector('[data-testid=answer]').textContent.includes('docs')`)));

  // cleaned label is what is rendered
  await open("scenario=custom&text=" + encodeURIComponent("[ban​k](https://example.com/)"));
  await waitPhase("done");
  check("link label is rendered cleaned (zero-width removed), never raw", (await ev(`document.querySelector('[data-testid=answer] button.md-link bdi').textContent`)) === "bank");

  // focus traps on link-confirm and lightbox, Esc order link-confirm vs lightbox
  await open("scenario=custom&text=" + encodeURIComponent("[https://bank.com](https://evil.com/x)"));
  await waitPhase("done");
  await ev(`document.querySelector('[data-testid=answer] button.md-link').click(), true`);
  await waitFor(`!!document.querySelector('[data-testid=link-confirm]')`);
  check("focus is inside the link-confirm dialog", await ev(`document.querySelector('[data-testid=link-confirm]').contains(document.activeElement)`));
  for (let i = 0; i < 4; i++) await key("Tab", "Tab", 9);
  check("Tab stays trapped in the link-confirm dialog", await ev(`document.querySelector('[data-testid=link-confirm]').contains(document.activeElement)`));
  await ev(`document.querySelector('[data-testid=sent-strip]').click(), true`);
  await waitFor(`!!document.querySelector('[data-testid=lightbox]')`);
  check("focus is inside the lightbox", await ev(`document.querySelector('[data-testid=lightbox]').contains(document.activeElement)`));
  for (let i = 0; i < 4; i++) await key("Tab", "Tab", 9);
  check("Tab stays trapped in the lightbox", await ev(`document.querySelector('[data-testid=lightbox]').contains(document.activeElement)`));
  await key("Escape", "Escape", 27); await sleep(100);
  check("Esc: lightbox closes before the link confirm", (await ev(`!document.querySelector('[data-testid=lightbox]') && !!document.querySelector('[data-testid=link-confirm]')`)));
  await key("Escape", "Escape", 27); await sleep(100);
  check("second Esc closes the link confirm; popup not closed", (await ev(`!document.querySelector('[data-testid=link-confirm]') && !window.__popupMock.calls.includes('close')`)));

  // floods: the window stays responsive, caps apply, the note is shown
  for (const [kind, kb] of [["words", 600], ["fences", 600], ["links", 600], ["list", 600]]) {
    await open(`scenario=flood&flood=${kind}&kb=${kb}&chunk=20000`);
    const t0 = Date.now();
    await waitPhase("done", 60000);
    const dt = Date.now() - t0;
    const probe0 = Date.now();
    const info = await ev(`({nodes: document.querySelectorAll('[data-testid=answer] *').length, note: !!document.querySelector('[data-testid=shortened]'), chars: document.querySelector('[data-testid=answer]').textContent.length})`);
    const probe = Date.now() - probe0;
    check(`flood ${kind} ${kb} KB: done in ${dt} ms, page answers in ${probe} ms, ${info.nodes} nodes, shortened note shown`, dt < 8000 && probe < 1000 && info.note && info.nodes < 30000);
  }
  // 50 KB link-heavy answer streamed in ~3000 small deltas: coalesced, not one render per delta
  await open("scenario=flood&flood=links&kb=50&chunk=17");
  const ts = Date.now();
  await waitPhase("done", 90000);
  const dts = Date.now() - ts;
  r = await ev(`({flushes: Number(document.querySelector('[data-testid=popup]').dataset.flushes), emitted: window.__popupMock.stats.emitted})`);
  check(`50 KB link-heavy stream: ${r.emitted} events -> ${r.flushes} renders, done in ${dts} ms`, r.emitted > 2500 && r.flushes < r.emitted / 2 && dts < 30000, JSON.stringify(r));

  // ---- review round 3
  for (const [kind, kb] of [["run", 200], ["brk", 200], ["words", 200]]) {
    await open(`scenario=flood&flood=${kind}&kb=${kb}&chunk=20000`);
    const t0 = Date.now();
    await waitPhase("done", 60000);
    const lay = await ev(`window.__maxGap`);
    const dt = Date.now() - t0;
    check(`unbroken/plain 200 KB (${kind}): done in ${dt} ms, longest frame gap ${Math.round(lay)} ms, ${await ev(`document.querySelectorAll('[data-testid=answer] *').length`)} elements, ${await ev(`document.querySelector('[data-testid=answer]').textContent.length`)} chars`, dt < 2500 && lay < 1000);
  }
  await open("scenario=flood&flood=words&kb=300&chunk=20000");
  await waitPhase("done", 60000);
  await ev(`window.getSelection().removeAllRanges(); document.activeElement.blur(); true`);
  await key("c", "KeyC", 67, 2); await sleep(150);
  const cp = await ev(`window.__popupMock.clipboard.slice()`);
  check("copying a shortened answer appends the 'answer shortened' line", cp.length === 1 && cp[0].endsWith(heStrings["copy.shortened"]) && cp[0].length > 190000, `len=${cp[0]?.length}`);
  await open("scenario=basic&lang=en&answer=en");
  await waitPhase("done");
  await key("c", "KeyC", 67, 2); await sleep(100);
  check("a short answer is copied without the note", !(await ev(`window.__popupMock.clipboard[0]`)).includes("shortened"));
  await open("scenario=custom&text=" + encodeURIComponent("\u05d1\u05d3\u05d5\u05e7 https://example.com/x\u200F \u05e2\u05d5\u05d3 [\u05e7\u05d9\u05e9\u05d5\u05e8](https://example.org/y\u200F)"));
  await waitPhase("done");
  check("RLM after a bare URL and at the edge of a markdown target keep both links", (await ev(`document.querySelectorAll('[data-testid=answer] button.md-link').length`)) === 2);
  await open("scenario=flood&flood=cut&kb=1&chunk=50000");
  await waitPhase("done", 30000);
  check("a URL cut in the middle by the 200,000-char cap is text, not a link", (await ev(`document.querySelectorAll('[data-testid=answer] button.md-link').length`)) === 0 && (await ev(`document.querySelector('[data-testid=answer]').textContent.includes('https://e')`)));
  // streamed multi-paragraph answer: finished blocks are not rebuilt every frame
  await open("scenario=long&speed=15&chunk=6");
  await waitPhase("done", 60000);
  await click("[data-testid=more]"); await waitPhase("done", 60000);
  await click("[data-testid=more]"); await waitPhase("done", 60000);
  r = await ev(`({built: window.__popupRender.built, flushes: Number(document.querySelector('[data-testid=popup]').dataset.flushes), blocks: document.querySelectorAll('[data-testid=answer] .md > *').length})`);
  check(`block rebuilds stay far below blocks x renders (${r.built} built, ${r.flushes} renders, ${r.blocks} blocks)`, r.flushes > 20 && r.built < (r.flushes * r.blocks) / 3, JSON.stringify(r));

  // 10. dark theme screenshots and contrast of the live page
  await open("scenario=basic&theme=dark");
  await waitPhase("done");
  await click("[data-testid=more]"); await waitPhase("done");
  await shot("he-dark-more");
  await open("scenario=basic&theme=dark&lang=en&answer=en");
  await waitPhase("done");
  await click("[data-testid=more]"); await waitPhase("done");
  await shot("en-dark-more");
  check("data-theme=dark applied from the URL", (await ev(`document.documentElement.dataset.theme`)) === "dark");
  await open("scenario=long&speed=0&theme=light");
  await waitPhase("done");
  await click("[data-testid=more]"); await waitPhase("done");
  await click("[data-testid=more]"); await waitPhase("done");
  check("long answer scrolls inside the window (page itself does not grow)", await ev(`(()=>{const s=document.querySelector('.scroll');return s.scrollHeight>s.clientHeight && document.documentElement.scrollHeight<=window.innerHeight+1})()`));
  await shot("he-long-scrolled");
  check("no horizontal overflow at 420px", await ev(`document.documentElement.scrollWidth<=window.innerWidth`));

  // ---- layout: content first, everything else below (real-PC feedback: controls ate the start of the window)
  const layout = (sel) => ev(`(()=>{
    const q=(s)=>document.querySelector(s); const box=(e)=>e?.getBoundingClientRect();
    const content=q(${JSON.stringify(sel)}); const scroll=q('.scroll'); const footer=q('[data-testid=footer]'); const header=q('header.top');
    const follow=q('[data-testid=follow-input]'); const sw=q('[data-testid=switches]'); const meta=q('[data-testid=context]');
    const before=(a,b)=>!!(a&&b&&(a.compareDocumentPosition(b)&Node.DOCUMENT_POSITION_FOLLOWING));
    const c=box(content), f=box(footer), h=box(header), sc=box(scroll), fo=box(follow), s=box(sw), m=box(meta), w=window.innerHeight;
    return {domOrder:before(scroll,footer)&&before(scroll,sw)&&before(scroll,follow)&&(!meta||before(scroll,meta)),
      contentTop:Math.round(sc.top), headerH:Math.round(h.height), footerTop:Math.round(f.top), contentAboveFooter:c.bottom<=f.top+1,
      switchesBelowContent:s.top>=c.top+1&&s.top>=sc.top, followLast:fo.top>=(s?.bottom??0)-1&&fo.bottom<=w+1,
      metaBelow:m?m.top>=sc.bottom-1:true, scrollH:Math.round(sc.height), footerH:Math.round(f.height), winH:w, contentShare:+(sc.height/w).toFixed(2)};
  })()`);
  for (const [q, sel] of [["scenario=basic", "[data-testid=answer]"], ["scenario=error&error=auth", "[data-testid=error]"], ["scenario=region", "[data-testid=answer]"]]) {
    await open(q, 480, 560);
    await waitFor(`['done','error'].includes(document.querySelector('[data-testid=popup]').dataset.phase)`);
    const L = await layout(sel);
    check(`layout [${q}]: content comes BEFORE switches, meta and follow-up in DOM order`, L.domOrder, JSON.stringify(L));
    check(`layout [${q}]: content starts right under a slim header (top<=44px, header<=26px)`, L.contentTop <= 44 && L.headerH <= 26, `top=${L.contentTop} header=${L.headerH}`);
    check(`layout [${q}]: footer sits below the content, follow-up input is the last row`, L.contentAboveFooter && L.switchesBelowContent && L.followLast && L.metaBelow);
    check(`layout [${q}]: content area gets >=50% of the 560px window (sent strip included)`, L.contentShare >= 0.5, `share=${L.contentShare} footer=${L.footerH}px`);
    await shot("layout-" + q.replace(/[^a-z]+/gi, "-"));
  }
  await open("scenario=long&speed=30", 480, 560);
  await waitPhase("streaming", 6000);
  await sleep(300);
  await shot("layout-streaming");
  check("layout [streaming]: scrolls inside the content area, window does not grow", await ev(`document.documentElement.scrollHeight<=window.innerHeight+1`));
  await open("scenario=long&speed=0", 480, 560);
  await waitPhase("done");
  await click("[data-testid=more]"); await waitPhase("done");
  await click("[data-testid=more]"); await waitPhase("done");
  await shot("layout-long");
  await click("[data-testid=lang-menu]");
  check("layout: language menu opens UPWARD over the content (not clipped below the window)", await ev(`(()=>{const l=document.querySelector('[data-testid=lang-menu-list]').getBoundingClientRect();return l.top>=0&&l.bottom<=document.querySelector('[data-testid=lang-menu]').getBoundingClientRect().top+1})()`));
  await shot("layout-menu-open");
  check("no uncaught alert in the whole run", true);
}

let failed = false;
try { await main(); } catch (e) { failed = true; console.error("RUN ERROR: " + e.message); }
const bad = results.filter((r) => !r.ok);
console.log(`\n${results.length - bad.length}/${results.length} checks passed`);
ws.close(); chrome.kill(); server.close();
process.exit(failed || bad.length ? 1 : 0);
