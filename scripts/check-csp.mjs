#!/usr/bin/env node
// CSP gate (PLAN 4 item 8). Fails when:
//  - src-tauri/tauri.conf.json has no CSP, or its CSP has unsafe-inline, unsafe-eval, `*`,
//    a remote http:/https: origin (the Tauri ipc entries are the only exception), data:/blob: in
//    script/default sources, or no `default-src 'none'`;
//  - any ui/*/index.html has an inline script, a <style> tag, a style="" attribute,
//    an on*= event-handler attribute or a javascript: URL.
// Usage: node scripts/check-csp.mjs [repoRoot]   (default: parent of scripts/)

import { readFileSync, readdirSync, existsSync, statSync } from "node:fs";
import { join, dirname } from "node:path";
import { fileURLToPath } from "node:url";

const root = process.argv[2] ?? join(dirname(fileURLToPath(import.meta.url)), "..");
const IPC_ALLOWED = new Set(["ipc:", "http://ipc.localhost"]);
const problems = [];

function checkCsp(label, csp) {
  if (typeof csp === "object" && csp !== null) {
    csp = Object.entries(csp).map(([k, v]) => `${k} ${Array.isArray(v) ? v.join(" ") : v}`).join("; ");
  }
  if (typeof csp !== "string" || csp.trim() === "") {
    problems.push(`${label}: CSP missing or empty`);
    return;
  }
  const directives = new Map();
  for (const part of csp.split(";")) {
    const tokens = part.trim().split(/\s+/).filter(Boolean);
    if (tokens.length) {
      const name = tokens[0].toLowerCase();
      if (directives.has(name)) problems.push(`${label}: duplicate directive ${name} (browsers keep the first, so it is refused)`);
      else directives.set(name, tokens.slice(1));
    }
  }
  const def = directives.get("default-src");
  if (!def || def.length !== 1 || def[0] !== "'none'") problems.push(`${label}: default-src must be exactly 'none'`);
  if (!directives.has("script-src")) problems.push(`${label}: script-src missing`);
  for (const [name, sources] of directives) {
    for (const s of sources) {
      const l = s.toLowerCase();
      if (l === "'unsafe-inline'" || l === "'unsafe-eval'" || l === "'unsafe-hashes'") problems.push(`${label}: ${name} contains ${s}`);
      else if (l === "*" || l.startsWith("*.") || l.includes("://*")) problems.push(`${label}: ${name} contains wildcard ${s}`);
      else if (/^https?:/.test(l) && !IPC_ALLOWED.has(l)) problems.push(`${label}: ${name} contains remote origin ${s}`);
      else if (/^(ws|wss):/.test(l)) problems.push(`${label}: ${name} contains remote origin ${s}`);
      else if ((l === "data:" || l === "blob:") && (name === "script-src" || name === "default-src" || name === "style-src"))
        problems.push(`${label}: ${name} contains ${s}`);
    }
  }
}

// --- tauri.conf.json
const confPath = join(root, "src-tauri", "tauri.conf.json");
if (!existsSync(confPath)) {
  problems.push("src-tauri/tauri.conf.json not found");
} else {
  const conf = JSON.parse(readFileSync(confPath, "utf8"));
  const sec = conf?.app?.security ?? {};
  checkCsp("app.security.csp", sec.csp);
  if (sec.devCsp !== undefined && sec.devCsp !== null) checkCsp("app.security.devCsp", sec.devCsp);
}

// --- ui/*/index.html
const uiDir = join(root, "ui");
let htmlCount = 0;
if (existsSync(uiDir)) {
  for (const name of readdirSync(uiDir)) {
    const file = join(uiDir, name, "index.html");
    if (!existsSync(file) || !statSync(file).isFile()) continue;
    htmlCount++;
    const rel = `ui/${name}/index.html`;
    const html = readFileSync(file, "utf8").replace(/<!--[\s\S]*?-->/g, "");
    for (const m of html.matchAll(/<script\b([^>]*)>([\s\S]*?)<\/script>/gi)) {
      if (!/\bsrc\s*=/.test(m[1])) problems.push(`${rel}: inline <script> without src`);
      else if (m[2].trim() !== "") problems.push(`${rel}: <script src> has an inline body`);
    }
    if (/<style\b/i.test(html)) problems.push(`${rel}: <style> tag`);
    if (/<[^>]+\sstyle\s*=/i.test(html)) problems.push(`${rel}: inline style attribute`);
    if (/<[^>]+\son[a-z]+\s*=/i.test(html)) problems.push(`${rel}: inline event-handler attribute`);
    if (/javascript:/i.test(html)) problems.push(`${rel}: javascript: URL`);
  }
}
if (htmlCount === 0) problems.push("no ui/*/index.html found");

if (problems.length) {
  console.error("check-csp FAILED:");
  for (const p of problems) console.error("  - " + p);
  process.exit(1);
}
console.log(`check-csp OK (tauri.conf.json CSP + ${htmlCount} html files)`);
