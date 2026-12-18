#!/usr/bin/env node
// DOM check of the settings screen in real Chromium (docs/UI-BUILD.md). Needs `npm run build` first.
// Drives the page over the DevTools protocol (Node's built-in WebSocket; no dependency).
// Run: node ui/settings/test/dom-check.mjs   Exit code 1 on any failed check.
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
const mockDist = join(mkdtempSync(join(tmpdir(), "t12-mock-")), "ui");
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
let base = `http://127.0.0.1:${server.address().port}/settings/index.html`;
const normalBase = `http://127.0.0.1:${server2.address().port}/settings/index.html`;
const port = 9333 + Math.floor(Math.random() * 500);
const profile = "/root/snap/chromium/common/t12-profile-" + port;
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
async function open(query, root = base, sel = ".se-bar") {
  await send("Page.navigate", { url: `${root}?${query}` });
  for (let i = 0; i < 50; i++) { await sleep(150); if (await ev(`!!document.querySelector(${JSON.stringify(sel)})`)) return; }
  throw new Error("settings did not render: " + query);
}
const setValue = (sel, v) => ev(`(()=>{const e=document.querySelector(${JSON.stringify(sel)});e.value=${JSON.stringify(v)};e.dispatchEvent(new Event('input',{bubbles:true}));})()`);
const click = (sel) => ev(`document.querySelector(${JSON.stringify(sel)}).click()`);

// Only one provider card exists at a time: choose it in the dropdown (the app's own <select>).
const pick = (id) => ev(`(()=>{const e=document.querySelector('#pv-pick');e.value=${JSON.stringify(id)};e.dispatchEvent(new Event('change',{bubbles:true}));})()`).then(() => sleep(60));
const visibleSections = () => ev(`[...document.querySelectorAll('.se-page')].filter(p=>getComputedStyle(p).display!=='none').map(p=>p.id)`);

let failed = 0;
const check = (name, ok, extra = "") => { console.log(`${ok ? "PASS" : "FAIL"}  ${name}${extra ? "  [" + extra + "]" : ""}`); if (!ok) failed++; };

try {
  await send("Page.enable"); await send("Runtime.enable");
  for (const lang of ["he", "en"]) {
    await open(`mock=1&lang=${lang}`);
    const dir = await ev(`document.documentElement.dir`);
    const htmlLang = await ev(`document.documentElement.lang`);
    check(`${lang}: <html dir> = ${lang === "he" ? "rtl" : "ltr"}`, dir === (lang === "he" ? "rtl" : "ltr") && htmlLang === lang, `dir=${dir} lang=${htmlLang}`);
    const cs = await ev(`getComputedStyle(document.querySelector('.se-shell')).direction`);
    check(`${lang}: computed direction follows`, cs === dir, cs);
    // Windows-Settings style: a vertical list at the inline start, first item on top, all items one column.
    const nav = JSON.parse(await ev(`(()=>{const l=[...document.querySelectorAll('.se-nav-link')].map(e=>e.getBoundingClientRect()),page=document.querySelector('.se-scroll').getBoundingClientRect();return JSON.stringify({vertical:l.every((r,i)=>i===0||(r.top>l[i-1].top&&Math.abs(r.left-l[0].left)<1)),navEndsBeforePage:${lang === "he"} ? l[0].left>page.right-1 : l[0].right<page.left+1,count:l.length})})()`));
    check(`${lang}: nav is a vertical list of 8 on the ${lang === "he" ? "right" : "left"}, beside the page`, nav.vertical && nav.navEndsBeforePage && nav.count === 8, JSON.stringify(nav));
    // natural desktop type and flat surfaces (no glass "app" look)
    const ty = JSON.parse(await ev(`(()=>{const f=(q)=>parseFloat(getComputedStyle(document.querySelector(q)).fontSize);const sh=getComputedStyle(document.querySelector('.se-shell'));return JSON.stringify({body:f('.se-page:not([hidden]) .se-hint'),h2:f('.se-page:not([hidden]) h2'),btn:f('[data-testid=save]'),bodyRoot:f('body'),blur:sh.backdropFilter,radius:sh.borderRadius,shadow:sh.boxShadow})})()`));
    check(`${lang}: VS Code-like type: body 13px (hint line is 12px, so read the root), page title 18px, buttons 13px`, ty.bodyRoot === 13 && ty.h2 === 18 && ty.btn === 13, JSON.stringify(ty));
    check(`${lang}: window surface is flat (no blur, no radius, no shadow)`, (ty.blur === "none" || ty.blur === "") && ty.radius === "0px" && ty.shadow === "none", JSON.stringify(ty));
    const fit = JSON.parse(await ev(`(()=>{const b=document.querySelector('.se-bar').getBoundingClientRect();return JSON.stringify({barBottom:Math.round(b.bottom),vh:innerHeight,docScroll:document.documentElement.scrollHeight>innerHeight})})()`));
    check(`${lang}: footer stays at the bottom edge and the window itself does not scroll`, Math.abs(fit.barBottom - fit.vh) <= 1 && !fit.docScroll, JSON.stringify(fit));
    // no cards: provider/field blocks have no box, only thin separators; nav rows are 28px
    const flat = JSON.parse(await ev(`(()=>{const f=document.querySelector('.se-page:not([hidden]) .se-field');const cs=getComputedStyle(f);const n=document.querySelector('.se-nav-link');const c=[...document.querySelectorAll('.glass-card')].map(e=>{const s=getComputedStyle(e);return s.borderTopWidth+s.boxShadow});return JSON.stringify({sepBottom:cs.borderBottomWidth,sepTop:cs.borderTopWidth,navH:Math.round(n.getBoundingClientRect().height),cards:c})})()`));
    check(`${lang}: no cards (cards have no border or shadow), thin separator between blocks, nav rows 28px`, flat.sepBottom === "1px" && flat.sepTop === "0px" && flat.navH === 28 && flat.cards.every((x) => x.startsWith("0px") && x.endsWith("none")), JSON.stringify(flat));
    const keycapsDir = await ev(`getComputedStyle(document.querySelector('[data-testid=hk-main-value]')).direction`);
    check(`${lang}: hotkey caps stay LTR`, keycapsDir === "ltr", keycapsDir);

    // tabs are real pages: exactly one section is visible, and a nav click switches it
    const v0 = await visibleSections();
    check(`${lang}: only one section visible at first`, v0.length === 1 && v0[0] === "page-sec-explain", JSON.stringify(v0));
    await click("#tab-sec-hotkeys");
    const v1 = await visibleSections();
    check(`${lang}: nav click shows only that section`, v1.length === 1 && v1[0] === "page-sec-hotkeys", JSON.stringify(v1));
    const sel = await ev(`JSON.stringify([...document.querySelectorAll('[role=tab]')].map(t=>t.getAttribute('aria-selected')))`);
    check(`${lang}: exactly one tab is aria-selected`, JSON.parse(sel).filter((x) => x === "true").length === 1, sel);
    // keyboard: arrow keys move through the tabs (RTL flips ArrowLeft/ArrowRight), focus follows
    await ev(`document.querySelector('#tab-sec-hotkeys').focus()`);
    const fwdKey = lang === "he" ? "ArrowLeft" : "ArrowRight";
    await ev(`document.querySelector('#tab-sec-hotkeys').dispatchEvent(new KeyboardEvent('keydown',{key:${JSON.stringify(fwdKey)},bubbles:true,cancelable:true}))`);
    await sleep(60);
    const v2 = await visibleSections();
    const foc = await ev(`document.activeElement.id`);
    check(`${lang}: ${fwdKey} goes to the next tab and moves focus`, v2.length === 1 && v2[0] === "page-sec-blocklist" && foc === "tab-sec-blocklist", `${JSON.stringify(v2)} ${foc}`);
    const tabIdx = await ev(`JSON.stringify([...document.querySelectorAll('[role=tab]')].map(t=>t.tabIndex))`);
    check(`${lang}: only the selected tab is in the tab order`, JSON.parse(tabIdx).filter((x) => x === 0).length === 1, tabIdx);
    // providers: one dropdown, exactly one card
    await click("#tab-sec-providers");
    const nCards = await ev(`[...document.querySelectorAll('.se-provider')].filter(e=>e.offsetParent!==null).length`);
    const opts = await ev(`JSON.stringify([...document.querySelectorAll('#pv-pick option')].map(o=>o.textContent.trim()))`);
    check(`${lang}: provider dropdown lists 5 providers and shows exactly one card`, nCards === 1 && JSON.parse(opts).length === 5, `${nCards} ${opts}`);
    // a key typed but not saved survives switching to another provider and back
    await pick("openai");
    await ev(`(()=>{const e=document.querySelector('#pv-openai-key');e.value='typed-not-saved';e.dispatchEvent(new Event('input',{bubbles:true}));})()`);
    await pick("deepseek");
    await pick("openai");
    const kept = await ev(`document.querySelector('#pv-openai-key').value`);
    check(`${lang}: unsaved typed key survives switching provider`, kept === "typed-not-saved", kept);
    await ev(`(()=>{const e=document.querySelector('#pv-openai-key');e.value='';e.dispatchEvent(new Event('input',{bubbles:true}));})()`);
    await pick("deepseek");
    const nCards2 = await ev(`JSON.stringify([...document.querySelectorAll('.se-provider')].filter(e=>e.offsetParent!==null).map(c=>c.dataset.provider))`);
    check(`${lang}: choosing a provider swaps the single card`, nCards2 === '["deepseek"]', nCards2);
    await pick("openai");

    // masked key field, never echoed after save
    const attrs = await ev(`(()=>{const e=document.querySelector('#pv-openai-key');return e&&{type:e.type,ac:e.autocomplete,sp:e.spellcheck}})()`);
    check(`${lang}: key input is type=password, autocomplete off`, attrs && attrs.type === "password" && attrs.ac === "off" && attrs.sp === false, JSON.stringify(attrs));
    const SECRET = "sk-DOMCHECK-SECRET-1234567890";
    await setValue("#pv-openai-key", SECRET);
    check(`${lang}: typed key is in the box (masked by type)`, (await ev(`document.querySelector('#pv-openai-key').value`)) === SECRET);
    await ev(`[...document.querySelectorAll('[data-provider=openai] button')].find(b=>b.textContent.includes(${JSON.stringify(lang === "he" ? "שמור מפתח" : "Save key")})).click()`);
    await sleep(500);
    const after = await ev(`JSON.stringify({v:document.querySelector('#pv-openai-key').value,html:document.documentElement.outerHTML.includes(${JSON.stringify(SECRET)}),url:location.href.includes(${JSON.stringify(SECRET)}),ls:JSON.stringify(localStorage)+JSON.stringify(sessionStorage),saved:document.querySelector('[data-provider=openai]').textContent})`);
    const a = JSON.parse(after);
    check(`${lang}: key box cleared after save`, a.v === "");
    check(`${lang}: key not in DOM text, URL or web storage`, !a.html && !a.url && !a.ls.includes("SECRET") && !a.saved.includes(SECRET));
    check(`${lang}: card says a key is saved`, a.saved.includes(lang === "he" ? "יש מפתח שמור" : "A key is saved"));

    // CSP shape of the live DOM
    const inl = await ev(`JSON.stringify({style:document.querySelectorAll('[style]').length,inlineScript:[...document.scripts].filter(s=>!s.src).length,styleTags:[...document.querySelectorAll('style')].filter(s=>s.textContent.trim()).length,handlers:[...document.querySelectorAll('*')].filter(e=>[...e.attributes].some(x=>/^on/i.test(x.name))).length})`);
    const i = JSON.parse(inl);
    check(`${lang}: no inline style attribute, script, <style> or on* attribute in the live DOM`, i.style === 0 && i.inlineScript === 0 && i.styleTags === 0 && i.handlers === 0, inl);
  }

  // ValueTooLarge from the backend names the field
  for (const lang of ["he", "en"]) {
    await open(`mock=1&lang=${lang}&scenario=toolarge`);
    await setValue("#about-me", "hello");
    await sleep(600); // let the hotkey check finish: Save is disabled while it runs
    await click("[data-testid=save]");
    await sleep(400);
    const msg = await ev(`document.querySelector('[data-testid=save-message]').textContent.trim()`);
    const field = lang === "he" ? "עליי" : "About me";
    check(`${lang}: ValueTooLarge message names the field`, msg.includes(field) && msg.length > field.length + 10, msg);
  }

  // the window is reused (hidden, shown again): a copy saved elsewhere meanwhile is read on show, but never over unsaved edits
  await open(`mock=1&lang=en`);
  await ev(`globalThis.__mockStore.patch({hotkey:'Ctrl+Alt+K'})`);
  await ev(`document.dispatchEvent(new Event('visibilitychange'))`);
  await sleep(400);
  await click("#tab-sec-hotkeys");
  const reloaded = await ev(`document.querySelector('[data-testid=hk-main-value]').textContent`);
  check("show again: a newer stored hotkey is loaded (no stale draft to save back)", reloaded.includes("K"), reloaded);
  await setValue("#about-me", "typed, unsaved");
  await ev(`globalThis.__mockStore.patch({hotkey:'Ctrl+Alt+J', about_me:'from elsewhere'})`);
  await ev(`document.dispatchEvent(new Event('visibilitychange'))`);
  await sleep(400);
  const kept2 = await ev(`JSON.stringify({about:document.querySelector('#about-me').value,hk:document.querySelector('[data-testid=hk-main-value]').textContent})`);
  check("show again with unsaved edits: the draft is kept, nothing is overwritten", kept2.includes("typed, unsaved") && kept2.includes("K") && !kept2.includes("J"), kept2);

  // nothing set up yet: the default provider card is the OpenRouter sign-in
  await open(`mock=1&lang=en&scenario=nokeys`);
  await click("#tab-sec-providers");
  const defCard = await ev(`JSON.stringify([...document.querySelectorAll('.se-provider')].filter(e=>e.offsetParent!==null).map(c=>c.dataset.provider))`);
  check("nothing configured: the default provider card is OpenRouter sign-in", defCard === '["openrouter"]', defCard);

  // hiding the window drops a key that was typed but not saved
  await open(`mock=1&lang=en`);
  await click("#tab-sec-providers");
  await pick("openai");
  await setValue("#pv-openai-key", "typed-then-hidden");
  await ev(`(()=>{Object.defineProperty(document,'visibilityState',{configurable:true,get:()=>'hidden'});document.dispatchEvent(new Event('visibilitychange'));})()`);
  await sleep(100);
  const hiddenVal = await ev(`document.querySelector('#pv-openai-key').value`);
  check("hiding the window clears an unsaved typed key", hiddenVal === "", JSON.stringify(hiddenVal));

  // dropped legacy key fields are shown, and the matching card is flagged
  await open(`mock=1&lang=en&scenario=dropped,nokeys`);
  await pick("openai");
  const note = await ev(`document.querySelector('[data-testid=dropped-notice]')?.textContent ?? ''`);
  const card = await ev(`document.querySelector('[data-provider=openai]').textContent`);
  check("dropped fields listed by name and OpenAI card flagged", note.includes("providers.openai.api_key") && card.includes("Enter this key again"), note.slice(0, 120));

  // the notice's link switches to the AI provider section first
  await open(`mock=1&lang=en&scenario=dropped,nokeys`);
  const before = await visibleSections();
  await click("[data-testid=dropped-goto]");
  const after2 = await visibleSections();
  check("notice link switches to the AI provider section", before[0] === "page-sec-explain" && after2.length === 1 && after2[0] === "page-sec-providers", `${before} -> ${after2}`);

  // configured providers are marked in the dropdown; OpenRouter sign-in is one visible button
  await open(`mock=1&lang=en`);
  await click("#tab-sec-providers");
  const marks = await ev(`JSON.stringify(Object.fromEntries([...document.querySelectorAll('#pv-pick option')].map(o=>[o.value,o.textContent.includes('configured')])))`);
  check("dropdown marks only the configured provider (anthropic in the mock)", marks === '{"anthropic":true,"openai":false,"google":false,"deepseek":false,"openrouter":false}', marks);
  await click("[data-testid=pv-quick-openrouter]");
  const orCard = await ev(`JSON.stringify({card:[...document.querySelectorAll('.se-provider')].filter(e=>e.offsetParent!==null).map(c=>c.dataset.provider),signin:[...document.querySelectorAll('.se-provider button')].filter(e=>e.offsetParent!==null).some(b=>b.textContent.includes('Sign in'))})`);
  check("OpenRouter quick button shows its card with the sign-in button", orCard === '{"card":["openrouter"],"signin":true}', orCard);

  // sign in: "Signed in." appears exactly once, and the stored provider becomes OpenRouter without an "unsaved" bar
  await ev(`[...document.querySelectorAll('.se-provider button')].filter(e=>e.offsetParent!==null).find(b=>b.textContent.includes('Sign in')).click()`);
  await sleep(300);
  const signedTxt = await ev(`JSON.stringify({n:[...document.querySelectorAll('.se-provider')].filter(e=>e.offsetParent!==null).map(c=>c.textContent.split('Signed in.').length-1)[0],bar:document.querySelector('.se-bar')?.textContent??''})`);
  const signedObj = JSON.parse(signedTxt);
  check("after sign-in the 'Signed in.' text appears once", signedObj.n === 1, signedTxt);
  check("after sign-in OpenRouter is the stored provider: no unsaved-changes bar", !signedObj.bar.includes("unsaved"), signedTxt);

  // about-me: a long paste is cut by code points, and the user is told
  await open(`mock=1&lang=en`);
  await setValue("#about-me", "x".repeat(20005));
  await sleep(100);
  const am = await ev(`JSON.stringify({len:document.querySelector('#about-me').value.length,msg:document.querySelector('[data-testid=about-cut]')?.textContent??''})`);
  const amj = JSON.parse(am);
  check("about-me: paste past 20000 is cut and a message says so", amj.len === 20000 && amj.msg.includes("20000"), am.slice(0, 120));

  // about-me: one hint line sits right under the section title (it IS sent in the system prompt: crates/prompt)
  await open(`mock=1&lang=en`);
  await click("#tab-sec-aboutme");
  const hint = JSON.parse(await ev(`(()=>{const h=document.querySelector('#h-aboutme').getBoundingClientRect(),p=document.querySelector('[data-testid=about-hint]');const r=p.getBoundingClientRect();return JSON.stringify({text:p.textContent.trim(),gap:Math.round(r.top-h.bottom)})})()`));
  check("about-me: hint under the title says it is added to every request", hint.text.startsWith("Added to every") && hint.gap >= 0 && hint.gap < 24, JSON.stringify(hint));

  // PLAN 6 / S3 ratings and the D14 warning text
  await open(`mock=1&lang=en`);
  const rate = async (p) => { await pick(p); return ev(`document.querySelector('[data-provider=${p}]').dataset.rating`); };
  check("ratings: anthropic high, openai high, google (tier unknown) low, deepseek low, openrouter medium_high",
    (await rate("anthropic")) === "high" && (await rate("openai")) === "high" && (await rate("google")) === "low" &&
    (await rate("deepseek")) === "low" && (await rate("openrouter")) === "medium_high");
  await pick("google");
  const warnOn = await ev(`document.querySelector('[data-testid=warn-google]')?.textContent ?? ''`);
  check("google (tier unknown): warning strip says it asks once each start", warnOn.includes("asks you once"), warnOn);
  await click("#pr-confirm");
  await pick("deepseek");
  const warnOff = await ev(`document.querySelector('[data-testid=warn-deepseek]')?.textContent ?? ''`);
  check("confirm switched off: warning says the question is switched off", warnOff.includes("switched off") && !warnOff.includes("asks you once"), warnOff);
  await open(`mock=1&lang=en&scenario=googlepaid`);
  check("google paid: medium_high and no warning strip", (await rate("google")) === "medium_high" && (await ev(`!document.querySelector('[data-testid=warn-google]')`)));

  // alive ping text when off
  await open(`mock=1&lang=en`);
  const aliveOn = await ev(`document.querySelector('[data-testid=alive-bytes]')?.textContent ?? ''`);
  await click("#pr-alive");
  const aliveOff = await ev(`document.querySelector('[data-testid=alive-off]')?.textContent ?? ''`);
  check("alive ping: on shows the bytes, off says nothing is sent", aliveOn.includes("install_id") && aliveOff.includes("Nothing is sent"), aliveOff);

  // automatic updates: on by default, the off note appears when switched off
  await open(`mock=1&lang=en`);
  const auOn = await ev(`document.querySelector('#ab-autoupdate')?.checked === true && !document.querySelector('[data-testid=autoupdate-off]')`);
  await click("#ab-autoupdate");
  const auOff = await ev(`document.querySelector('#ab-autoupdate')?.checked === false && !!document.querySelector('[data-testid=autoupdate-off]')`);
  check("automatic updates: default on, switching off shows the off note", auOn === true && auOff === true, `${auOn} ${auOff}`);

  // partial load: every part failing still leaves the screen usable (delete everything reachable) with retry lines
  await open(`mock=1&lang=en&scenario=failparts`);
  const fp = await ev(`JSON.stringify({lines:document.querySelectorAll('.se-loaderr').length,retry:document.querySelectorAll('.se-loaderr button').length,del:!!document.querySelector('.se-danger button')})`);
  const fpj = JSON.parse(fp);
  check("failed parts show retry lines and delete-everything is reachable", fpj.lines >= 4 && fpj.retry >= 4 && fpj.del, fp);

  // hotkey: Save cannot slip past the conflict check
  async function recordKey(code, mods) {
    await click("#hk-main");
    return ev(`(()=>{const b=document.querySelector('#hk-main');const e=new KeyboardEvent('keydown',{code:${JSON.stringify(code)},key:'x',bubbles:true,cancelable:true,ctrlKey:${!!mods.ctrl},altKey:${!!mods.alt},shiftKey:${!!mods.shift},metaKey:${!!mods.meta}});b.dispatchEvent(e);return e.defaultPrevented})()`);
  }
  await open(`mock=1&lang=en`);
  await recordKey("KeyR", { ctrl: true, alt: true });
  await click("[data-testid=save]"); // immediately: inside the 250 ms debounce
  await sleep(700);
  const m1 = await ev(`document.querySelector('[data-testid=save-message]').textContent.trim()`);
  const dis1 = await ev(`document.querySelector('[data-testid=save]').disabled`);
  check("os_reserved hotkey recorded then Save at once: NOT saved, Save stays disabled", !m1.includes("Saved") && dis1 === true, `${m1} | disabled=${dis1}`);
  await open(`mock=1&lang=en&scenario=failcheck`);
  await recordKey("KeyQ", { ctrl: true, alt: true });
  await sleep(700);
  const fc = await ev(`JSON.stringify({dis:document.querySelector('[data-testid=save]').disabled,retry:!![...document.querySelectorAll('#hk-main-status button')].length})`);
  check("hotkey_check rejecting blocks Save and offers a retry", JSON.parse(fc).dis === true && JSON.parse(fc).retry, fc);
  // Tab while recording is not swallowed and ends recording; Esc too; reserved combos are refused
  await open(`mock=1&lang=en`);
  const prevented = await recordKey("Tab", {});
  const rec = await ev(`document.querySelector('#hk-main').textContent.trim()`);
  check("Tab while recording: not prevented, recording ends", prevented === false && !rec.includes("Press the new keys"), rec);
  await recordKey("KeyC", { ctrl: true });
  const warnText = await ev(`document.querySelector('#hk-main-status').textContent`);
  check("Ctrl+C refused with the os_reserved message", warnText.includes("Windows keeps this combination"), warnText);

  // an edit made while Save runs must survive (re-review item 1)
  await open(`mock=1&lang=en&scenario=slowsave`);
  await setValue("#about-me", "first");
  await sleep(600);
  await click("[data-testid=save]");
  await sleep(300);
  await setValue("#about-me", "first plus edit during save");
  await sleep(1700);
  const ds = await ev(`JSON.stringify({v:document.querySelector('#about-me').value,dis:document.querySelector('[data-testid=save]').disabled,msg:document.querySelector('[data-testid=save-message]').textContent.trim()})`);
  const dsj = JSON.parse(ds);
  check("edit made during a slow save is kept and shown as unsaved", dsj.v === "first plus edit during save" && dsj.dis === false && !dsj.msg.includes("Saved"), ds);

  // save and delete-everything never overlap (third review item 1)
  await open(`mock=1&lang=en&scenario=slowsave`);
  await setValue("#about-me", "precious");
  await sleep(600);
  await click("[data-testid=save]");
  await sleep(200);
  const delDuringSave = await ev(`document.querySelector('.se-danger .glass-button--danger').disabled`);
  check("delete-everything start button is disabled while a save runs", delDuringSave === true, String(delDuringSave));
  await open(`mock=1&lang=en&scenario=slowdelete`);
  await setValue("#about-me", "edit before delete");
  await sleep(600);
  await click(".se-danger .glass-button--danger");
  await setValue("#del-confirm", "delete");
  await ev(`[...document.querySelectorAll('.se-danger button')].find(b=>b.textContent.includes('Delete everything now')).click()`);
  await sleep(200);
  const saveDuringDelete = await ev(`document.querySelector('[data-testid=save]').disabled`);
  check("Save is disabled while delete-everything runs", saveDuringDelete === true, String(saveDuringDelete));
  await sleep(1500);

  // a hung save times out with its own message; Revert is off and a reload is offered (items 2, 4)
  await open(`mock=1&lang=en&scenario=hangsave`);
  await setValue("#about-me", "will hang");
  await sleep(600);
  await click("[data-testid=save]");
  await sleep(13000);
  const hs = await ev(`JSON.stringify({msg:document.querySelector('[data-testid=save-message]').textContent.trim(),revert:[...document.querySelectorAll('.se-bar button')].find(b=>b.textContent.includes('Undo changes')).disabled,reload:!![...document.querySelectorAll('.se-bar button')].find(b=>b.textContent.includes('Reload'))})`);
  const hsj = JSON.parse(hs);
  check("hung save: timeout message, Undo disabled, Reload offered", hsj.msg.includes("too long") && hsj.revert === true && hsj.reload === true, hs);

  // a hung hotkey check ends in the failed-retry state (item 4)
  await open(`mock=1&lang=en&scenario=hangcheck`);
  await sleep(13500);
  const hc = await ev(`[...document.querySelectorAll('#hk-main-status button')].length`);
  check("hung hotkey check shows the retry state after the timeout", hc === 1, String(hc));

  // key box is cleared when saving fails too
  await open(`mock=1&lang=en&scenario=keysavefail`);
  await pick("openai");
  await setValue("#pv-openai-key", "sk-FAILSAVE-1234567890");
  await ev(`[...document.querySelectorAll('[data-provider=openai] button')].find(b=>b.textContent.includes('Save key')).click()`);
  await sleep(400);
  check("failed key save clears the key box", (await ev(`document.querySelector('#pv-openai-key').value`)) === "");

  // production build: ?mock=1 does nothing
  await send("Page.navigate", { url: `${normalBase}?mock=1&lang=en` });
  await sleep(1200);
  const prod = await ev(`document.body.innerText`);
  check("normal build ignores ?mock=1 (no fake backend)", prod.includes("could not be read") && !(await ev(`!!document.querySelector('.se-bar')`)), prod.slice(0, 80));

  // typed delete confirmation
  await open(`mock=1&lang=en`);
  await click(".se-danger .glass-button--danger");
  const disabled0 = await ev(`document.querySelectorAll('.se-danger .glass-button--danger')[0].disabled`);
  await setValue("#del-confirm", "DELET");
  const d1 = await ev(`document.querySelectorAll('.se-danger .glass-button--danger')[0].disabled`);
  await setValue("#del-confirm", "delete");
  const d2 = await ev(`document.querySelectorAll('.se-danger .glass-button--danger')[0].disabled`);
  check("delete everything needs the typed phrase", disabled0 === true && d1 === true && d2 === false, `${disabled0},${d1},${d2}`);
} catch (e) {
  console.log("ERROR " + e.message); failed++;
} finally {
  ws.close(); chrome.kill(); server.close(); server2.close();
}
console.log(failed ? `${failed} check(s) FAILED` : "ALL DOM CHECKS PASSED");
process.exit(failed ? 1 : 0);
