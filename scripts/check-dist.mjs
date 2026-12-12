#!/usr/bin/env node
// Built-output gate (PLAN 4 item 8; sibling of check-csp.mjs, which scans the SOURCE html).
// Scans dist/ui after `npm run build`. Fails on, in any built html:
//  - an inline <script> (no src, or src with a body), <style>, style="" attribute, on*= attribute, javascript: URL;
//  - a remote URL (http(s):, ws(s):, protocol-relative //host) in any src/href/action/srcset;
//  - a src/href that points to a file missing from dist.
// In built css: remote url()/@import. In built js: any http(s) URL except the allow-list below
// (XML namespace constants and svelte.dev/e/ error-doc strings, which are text, never fetched).
//  - a mock fixture marker (MOCK_FIXTURE_MARKERS below): a bundled mock would show a fake report in production
//    (if a mock's marker string changes, update the list, or the check passes silently).
// Also expects the 7 window pages. Usage: node scripts/check-dist.mjs [distDir]   (default dist/ui)

import { readFileSync, readdirSync, existsSync, statSync } from "node:fs";
import { join, dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const dist = resolve(process.argv[2] ?? join(root, "dist", "ui"));
const PAGES = ["popup", "settings", "menu", "preview", "region", "wizard", "selftest"];
const JS_URL_ALLOW = [/^http:\/\/www\.w3\.org\/(1999\/xhtml|1999\/xlink|2000\/svg|1998\/Math\/MathML)\b/, /^https:\/\/svelte\.dev\/e\//];
const problems = [];

if (!existsSync(dist)) {
  console.error(`check-dist FAILED: ${dist} not found (run npm run build)`);
  process.exit(1);
}

const walk = (d) =>
  readdirSync(d).flatMap((n) => {
    const p = join(d, n);
    return statSync(p).isDirectory() ? walk(p) : [p];
  });
const files = walk(dist);
const rel = (f) => f.slice(dist.length + 1);
const isRemote = (u) => /^(https?:|wss?:|\/\/)/i.test(u.trim());

// Strings that exist only inside a screen's mock fixture. If one is in a built .js, a mock was bundled (a fake
// all-green report would show in production), even when it was merged into a chunk that is not named mock-*.js.
// Add one marker per screen whose mock has a fixed fake payload.
const MOCK_FIXTURE_MARKERS = ["self-test report v1"];

let htmlCount = 0;
for (const page of PAGES) if (!existsSync(join(dist, page, "index.html"))) problems.push(`${page}/index.html missing in dist`);

for (const f of files) {
  const r = rel(f);
  // The mock backends of the UI screens must never ship: a built mock chunk means a dev-only gate was removed.
  if (/(^|\/)mock-[^/]*\.js$/.test(r)) problems.push(`${r}: mock chunk in the production build`);
  if (r.endsWith(".html")) {
    htmlCount++;
    const html = readFileSync(f, "utf8").replace(/<!--[\s\S]*?-->/g, "");
    for (const m of html.matchAll(/<script\b([^>]*)>([\s\S]*?)<\/script>/gi)) {
      if (!/\bsrc\s*=/.test(m[1])) problems.push(`${r}: inline <script> without src`);
      else if (m[2].trim() !== "") problems.push(`${r}: <script src> has an inline body`);
    }
    if (/<style\b/i.test(html)) problems.push(`${r}: <style> tag`);
    if (/<[^>]+\sstyle\s*=/i.test(html)) problems.push(`${r}: inline style attribute`);
    if (/<[^>]+\son[a-z]+\s*=/i.test(html)) problems.push(`${r}: inline event-handler attribute`);
    if (/javascript:/i.test(html)) problems.push(`${r}: javascript: URL`);
    for (const m of html.matchAll(/\b(?:src|href|action|srcset|poster|data)\s*=\s*["']([^"']*)["']/gi)) {
      const u = m[1];
      if (isRemote(u)) problems.push(`${r}: remote URL ${u}`);
      else if (!/^(data:|#|mailto:)/i.test(u) && !u.startsWith("/")) {
        const target = resolve(dirname(f), u.split(/[?#]/)[0]);
        if (!existsSync(target)) problems.push(`${r}: ${u} points to a missing file`);
      }
    }
  } else if (r.endsWith(".css")) {
    const css = readFileSync(f, "utf8");
    for (const m of css.matchAll(/(?:url\(\s*["']?|@import\s+["']?)([^"')\s]+)/gi))
      if (isRemote(m[1])) problems.push(`${r}: remote URL ${m[1]}`);
  } else if (r.endsWith(".js")) {
    const js = readFileSync(f, "utf8");
    for (const marker of MOCK_FIXTURE_MARKERS)
      if (js.includes(marker)) problems.push(`${r}: mock fixture string "${marker}" in the production build`);
    for (const m of js.matchAll(/https?:\/\/[^\s"'`)<>\\]+/gi))
      if (!JS_URL_ALLOW.some((re) => re.test(m[0]))) problems.push(`${r}: remote URL ${m[0]}`);
  }
}

if (problems.length) {
  console.error("check-dist FAILED:");
  for (const p of problems) console.error("  - " + p);
  process.exit(1);
}
console.log(`check-dist OK (${htmlCount} built html files, ${files.length} files in ${dist})`);
