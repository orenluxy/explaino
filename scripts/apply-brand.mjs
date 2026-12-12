#!/usr/bin/env node
// apply-brand: the product name lives in brand/brand.json only. This script writes it to every target.
// Usage: node scripts/apply-brand.mjs --check|--write [--root <repoRoot>]
//   --check  exit 1 if any target differs from what brand.json produces (CI mode, writes nothing)
//   --write  rewrite the targets
//
// brand.json schema (all keys required, no unknown keys, no silent defaults):
//   name              product name, 1-40 chars: letters, digits, space, dot, hyphen only (safe for file names, XML, JSON)
//   display_he        Hebrew display name; must contain a Hebrew letter
//   identifier        reverse-DNS app id, 3+ lowercase segments (e.g. a.b.c); goes to tauri.conf.json
//   publisher         string, or "TBD"
//   domain            hostname (a.b), or "TBD"
//   description_en    short description, English
//   description_he    short description, Hebrew; must contain a Hebrew letter
//   copyright_holder  string, or "TBD"
// "TBD" is the only documented placeholder; it is accepted for publisher, domain, copyright_holder.
//
// Targets: (1) src-tauri/tauri.conf.json (productName, identifier, bundle.copyright, bundle.shortDescription)
//          (2) ui/shared/brand.generated.json (UI strings read the display name from here)
//          (3) brand/templates/<x>.tmpl -> brand/generated/<x>   ({{brand.key}} substitution)
//          Files in brand/generated/ with no template are orphans: --check fails, --write deletes them.
//   --patterns  prints the product-name search patterns (name, display_he), one per line (used by check-all.sh)
// CRLF: JSON targets compare as parsed JSON; text targets compare after CRLF -> LF. --write always writes LF.
// Template syntax: {{brand.<key>}} or {{brand.<key>|xml}} or {{brand.<key>|json}}. Unknown key or filter = error.
// An unfiltered {{brand.<key>}} escapes nothing and fails if the value has & < > " ' \\ (use |xml or |json).

import { readFileSync, writeFileSync, existsSync, readdirSync, mkdirSync, unlinkSync } from "node:fs";
import { isDeepStrictEqual } from "node:util";
import { join, dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

export const KEYS = ["name", "display_he", "identifier", "publisher", "domain",
  "description_en", "description_he", "copyright_holder"];
const TBD_OK = new Set(["publisher", "domain", "copyright_holder"]);
const HEBREW = /[֐-׿]/;
const CONTROL = /[\u0000-\u001F\u007F]/;

// Returns an array of error strings (empty = valid).
export function validateBrand(b) {
  const errs = [];
  if (b === null || typeof b !== "object" || Array.isArray(b)) return ["brand.json must be a JSON object"];
  for (const k of Object.keys(b)) if (!KEYS.includes(k)) errs.push(`unknown key "${k}" (allowed: ${KEYS.join(", ")})`);
  for (const k of KEYS) {
    if (!(k in b)) { errs.push(`missing key "${k}"`); continue; }
    const v = b[k];
    if (typeof v !== "string" || v.trim() === "") { errs.push(`"${k}" must be a non-empty string`); continue; }
    if (v !== v.trim()) errs.push(`"${k}" has leading or trailing whitespace`);
    if (CONTROL.test(v)) errs.push(`"${k}" contains a control character`);
    if (v.includes("{{") || v.includes("}}")) errs.push(`"${k}" must not contain "{{" or "}}"`);
    if (v === "TBD" && !TBD_OK.has(k)) errs.push(`"${k}" must not be "TBD" (only ${[...TBD_OK].join(", ")} may be)`);
  }
  const ok = (k) => typeof b[k] === "string" && b[k] !== "TBD";
  if (typeof b.name === "string" && b.name.length > 40) errs.push(`"name" is longer than 40 chars`);
  if (ok("name") && !/^[\p{L}\p{N}][\p{L}\p{N} .-]*$/u.test(b.name))
    errs.push(`"name" may contain only letters, digits, space, dot, hyphen, and must start with a letter or digit (got "${b.name}")`);
  if (typeof b.display_he === "string" && !HEBREW.test(b.display_he)) errs.push(`"display_he" has no Hebrew letter`);
  if (typeof b.description_he === "string" && !HEBREW.test(b.description_he)) errs.push(`"description_he" has no Hebrew letter`);
  if (ok("identifier") && !/^[a-z][a-z0-9-]*(\.[a-z][a-z0-9-]*){2,}$/.test(b.identifier))
    errs.push(`"identifier" must be reverse-DNS with 3+ lowercase segments, like app.example.desktop (got "${b.identifier}")`);
  if (ok("domain") && !/^([a-z0-9]([a-z0-9-]*[a-z0-9])?\.)+[a-z]{2,}$/.test(b.domain))
    errs.push(`"domain" must be a lowercase hostname like example.com, or "TBD" (got "${b.domain}")`);
  return errs;
}

const TAG = /\{\{([\s\S]*?)\}\}/g;
const XML_JSON_SPECIAL = /[&<>"'\\]/;
const FILTERS = {
  xml: (s) => s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;").replace(/'/g, "&apos;"),
  json: (s) => JSON.stringify(s).slice(1, -1),
};

// Replaces {{brand.key}} / {{brand.key|filter}}. Throws on unknown key, unknown filter or malformed tag.
export function render(template, brand, label = "template") {
  if (/\{\{/.test(template.replace(TAG, ""))) throw new Error(`${label}: "{{" without a closing "}}" (unterminated tag)`);
  return template.replace(TAG, (_m, inner) => {
    const m = /^\s*brand\.([a-z_]+)(?:\|([a-z]+))?\s*$/.exec(inner);
    if (!m) throw new Error(`${label}: malformed tag {{${inner}}}`);
    const [, key, filter] = m;
    if (!KEYS.includes(key)) throw new Error(`${label}: unknown brand key "${key}" in {{${inner}}}`);
    if (filter !== undefined && !(filter in FILTERS)) throw new Error(`${label}: unknown filter "${filter}" in {{${inner}}}`);
    if (filter) return FILTERS[filter](brand[key]);
    if (XML_JSON_SPECIAL.test(brand[key]))
      throw new Error(`${label}: {{${inner}}} has XML/JSON-special characters (& < > " ' \\); use |xml or |json`);
    return brand[key];
  });
}

const json = (o) => JSON.stringify(o, null, 2) + "\n";

// Returns Map<relativePath, expectedContent>. Throws on bad inputs.
export function computeTargets(root, brand) {
  const targets = new Map();
  const confPath = "src-tauri/tauri.conf.json";
  const conf = JSON.parse(readFileSync(join(root, confPath), "utf8"));
  conf.productName = brand.name;
  conf.identifier = brand.identifier;
  conf.bundle = { ...conf.bundle, copyright: `Copyright ${brand.copyright_holder}`, shortDescription: brand.description_en };
  targets.set(confPath, json(conf));

  targets.set("ui/shared/brand.generated.json", json({
    _generated: "by scripts/apply-brand.mjs from brand/brand.json; do not edit",
    name: brand.name, display_he: brand.display_he,
    description_en: brand.description_en, description_he: brand.description_he,
    publisher: brand.publisher, domain: brand.domain, copyright_holder: brand.copyright_holder,
  }));

  const tdir = join(root, "brand/templates");
  if (existsSync(tdir)) {
    for (const f of readdirSync(tdir).sort()) {
      if (!f.endsWith(".tmpl")) continue;
      targets.set(`brand/generated/${f.slice(0, -5)}`, render(readFileSync(join(tdir, f), "utf8").replace(/\r\n/g, "\n"), brand, `brand/templates/${f}`));
    }
  }
  return targets;
}

export function loadBrand(root) {
  const p = join(root, "brand/brand.json");
  let brand;
  try { brand = JSON.parse(readFileSync(p, "utf8")); }
  catch (e) { throw new Error(`brand/brand.json: cannot read or parse (${e.message})`); }
  const errs = validateBrand(brand);
  if (errs.length) throw new Error(`brand/brand.json is invalid:\n  - ${errs.join("\n  - ")}`);
  return brand;
}

const lf = (t) => t.replace(/\r\n/g, "\n");
function same(rel, have, want) {
  if (rel.endsWith(".json")) {
    try { return isDeepStrictEqual(JSON.parse(have), JSON.parse(want)); } catch { return false; }
  }
  return lf(have) === lf(want);
}

// Returns list of relative paths that differ (missing file counts as differing). CRLF-insensitive.
export function diffTargets(root, targets) {
  const bad = [];
  for (const [rel, want] of targets) {
    const p = join(root, rel);
    if (!existsSync(p) || !same(rel, readFileSync(p, "utf8"), want)) bad.push(rel);
  }
  return bad;
}

// Files in brand/generated/ that no template produces.
export function orphans(root, targets) {
  const dir = join(root, "brand/generated");
  if (!existsSync(dir)) return [];
  return readdirSync(dir).sort().map((f) => `brand/generated/${f}`).filter((rel) => !targets.has(rel));
}

function main() {
  const args = process.argv.slice(2);
  const mode = args.includes("--write") ? "write" : args.includes("--check") ? "check" : null;
  const ri = args.indexOf("--root");
  const patterns = args.includes("--patterns");
  const rootArg = ri >= 0 ? args[ri + 1] : undefined;
  if ((!mode && !patterns) || (args.includes("--write") && args.includes("--check")) || (ri >= 0 && (!rootArg || rootArg.startsWith("--")))) {
    console.error("usage: node scripts/apply-brand.mjs --check|--write|--patterns [--root <dir>]");
    process.exit(2);
  }
  const root = resolve(rootArg ?? join(dirname(fileURLToPath(import.meta.url)), ".."));
  try {
    if (patterns) {
      const b = loadBrand(root);
      console.log(b.name + "\n" + b.display_he);
      return;
    }
    const targets = computeTargets(root, loadBrand(root));
    const orph = orphans(root, targets);
    const bad = [...diffTargets(root, targets), ...orph.map((o) => o + " (orphan: no template)")];
    if (mode === "check") {
      if (bad.length) {
        console.error("apply-brand --check FAILED: these files differ from brand/brand.json (run: node scripts/apply-brand.mjs --write):");
        for (const f of bad) console.error("  " + f);
        process.exit(1);
      }
      console.log(`apply-brand --check OK (${targets.size} targets)`);
    } else {
      const changed = diffTargets(root, targets);
      for (const rel of changed) {
        mkdirSync(dirname(join(root, rel)), { recursive: true });
        writeFileSync(join(root, rel), targets.get(rel));
        console.log("wrote " + rel);
      }
      for (const rel of orph) { unlinkSync(join(root, rel)); console.log("removed orphan " + rel); }
      console.log(`apply-brand --write done (${changed.length} changed, ${targets.size - changed.length} already current, ${orph.length} orphans removed)`);
    }
  } catch (e) {
    console.error("apply-brand: " + e.message);
    process.exit(1);
  }
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) main();
