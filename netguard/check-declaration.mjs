#!/usr/bin/env node
// Validates netguard/declaration.json (CI-able, no dependencies).
// Usage: node netguard/check-declaration.mjs [--declaration FILE] [--contracts FILE]
// Exit 0 = valid; exit 1 = problems listed on stderr. Prints a stable hash on success.
// The rules mirror crates/netguard/src/declaration.rs; the Rust tests and this script must agree.

import { readFileSync } from "node:fs";
import { createHash } from "node:crypto";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const args = process.argv.slice(2);
const opt = (name, def) => {
  const i = args.indexOf(name);
  return i >= 0 && args[i + 1] ? resolve(args[i + 1]) : def;
};
const declPath = opt("--declaration", resolve(here, "declaration.json"));
const contractsPath = opt("--contracts", resolve(here, "../crates/contracts/src/lib.rs"));

const errors = [];
const err = (m) => errors.push(m);

const isObj = (v) => v !== null && typeof v === "object" && !Array.isArray(v);
const hasHebrew = (s) => /[֐-׿]/.test(s);
const validHostname = (h) =>
  h.length > 0 &&
  h.length <= 253 &&
  h.split(".").every((l) => /^[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?$/.test(l));
const looksLikeIp = (h) => {
  const last = h.split(".").pop();
  return /^[0-9]+$/.test(last) || /^0x[0-9a-fA-F]+$/.test(last);
};

// ProviderId serde names, parsed from crates/contracts (frozen).
function contractProviders() {
  const src = readFileSync(contractsPath, "utf8");
  const start = src.indexOf("pub enum ProviderId {");
  if (start < 0) {
    err(`cannot find "pub enum ProviderId" in ${contractsPath}`);
    return [];
  }
  const body = src.slice(start, src.indexOf("}", start));
  const names = [...body.matchAll(/rename\s*=\s*"([^"]+)"/g)].map((m) => m[1]);
  if (names.length === 0) err("found ProviderId but parsed no serde names");
  return names;
}

// Canonical JSON: keys sorted, no whitespace. The hash does not change on reformatting.
function canonical(v) {
  if (Array.isArray(v)) return "[" + v.map(canonical).join(",") + "]";
  if (isObj(v)) return "{" + Object.keys(v).sort().map((k) => JSON.stringify(k) + ":" + canonical(v[k])).join(",") + "}";
  return JSON.stringify(v);
}

const ENTRY_KEYS = new Set([
  "id", "host", "wildcard_rule", "scheme", "ports", "placeholder", "provider", "channel",
  "host_verified", "purpose", "data_sent", "when", "how_to_switch_off",
]);
const TEXT_FIELDS = ["purpose", "data_sent", "when", "how_to_switch_off"];

function checkEntry(e, i) {
  const at = `entries[${i}]`;
  if (!isObj(e)) return err(`${at}: not an object`);
  const id = typeof e.id === "string" ? e.id : "";
  const where = `${at} (${id || "no id"})`;
  for (const k of Object.keys(e)) if (!ENTRY_KEYS.has(k)) err(`${where}: unknown field "${k}"`);
  if (!/^[a-z0-9-]+$/.test(id)) err(`${where}: id must be lowercase letters, digits, hyphens`);
  if (typeof e.host !== "string" || e.host === "") return err(`${where}: host missing`);
  if (typeof e.host_verified !== "boolean") err(`${where}: host_verified must be true or false`);
  if (!["direct", "store", "both"].includes(e.channel)) err(`${where}: channel must be direct, store or both`);
  if (!("provider" in e)) err(`${where}: provider missing (use null when none)`);
  for (const f of TEXT_FIELDS) {
    const t = e[f];
    if (!isObj(t)) { err(`${where}: ${f} missing`); continue; }
    for (const k of Object.keys(t)) if (k !== "he" && k !== "en") err(`${where}: ${f} has unknown key "${k}"`);
    for (const lang of ["he", "en"]) {
      if (typeof t[lang] !== "string" || t[lang].trim() === "") err(`${where}: ${f}.${lang} is empty`);
    }
    if (typeof t.he === "string" && t.he.trim() !== "" && !hasHebrew(t.he)) err(`${where}: ${f}.he has no Hebrew letters`);
  }
  if (e.scheme !== undefined && !["https", "http"].includes(e.scheme)) err(`${where}: scheme must be https or http`);
  if (e.ports !== undefined) {
    const p = e.ports;
    if (!isObj(p) || !Number.isInteger(p.min) || !Number.isInteger(p.max) || p.min < 1 || p.max > 65535 || p.min > p.max)
      err(`${where}: ports must be {min,max} with 1 <= min <= max <= 65535`);
  }
  if (e.placeholder !== undefined && typeof e.placeholder !== "boolean") err(`${where}: placeholder must be boolean`);

  if (e.placeholder === true) {
    if (!/^TBD-[A-Za-z0-9-]+$/.test(e.host)) err(`${where}: a placeholder host must look like TBD-name`);
    if (e.wildcard_rule !== undefined || e.ports !== undefined || e.scheme === "http") err(`${where}: a placeholder carries no rule yet`);
  } else if (e.host.startsWith("*.")) {
    const rest = e.host.slice(2);
    if (!validHostname(rest) || !rest.includes(".")) err(`${where}: wildcard must be *.name.tld`);
    if (typeof e.wildcard_rule !== "string" || e.wildcard_rule.trim() === "") err(`${where}: wildcard host without a wildcard_rule`);
  } else {
    if (e.wildcard_rule !== undefined) err(`${where}: wildcard_rule on a non-wildcard host`);
    if (e.host === "127.0.0.1") {
      if (e.scheme !== "http" || e.ports === undefined) err(`${where}: the loopback entry must declare scheme http and a port range`);
    } else if (e.host === "localhost" || e.host.endsWith(".localhost")) {
      err(`${where}: localhost is never declarable`);
    } else {
      if (!validHostname(e.host) || looksLikeIp(e.host)) err(`${where}: host "${e.host}" is not a plain lowercase DNS name`);
      if (e.scheme === "http") err(`${where}: http is allowed only for 127.0.0.1`);
    }
  }
}

let decl;
try {
  decl = JSON.parse(readFileSync(declPath, "utf8"));
} catch (x) {
  console.error(`check-declaration: cannot read ${declPath}: ${x.message}`);
  process.exit(1);
}

if (!isObj(decl)) err("top level must be an object");
else {
  for (const k of Object.keys(decl)) if (k !== "version" && k !== "entries") err(`unknown top-level field "${k}"`);
  if (decl.version !== 1) err(`version must be 1, got ${JSON.stringify(decl.version)}`);
  if (!Array.isArray(decl.entries) || decl.entries.length === 0) err("entries must be a non-empty array");
  else {
    decl.entries.forEach(checkEntry);
    const seenId = new Set(), seenHost = new Set();
    for (const e of decl.entries) {
      if (!isObj(e)) continue;
      if (seenId.has(e.id)) err(`duplicate id "${e.id}"`);
      seenId.add(e.id);
      const h = String(e.host).toLowerCase();
      if (seenHost.has(h)) err(`duplicate host "${e.host}"`);
      seenHost.add(h);
    }
    const providers = contractProviders();
    for (const p of providers) {
      if (!decl.entries.some((e) => isObj(e) && e.provider === p)) err(`ProviderId "${p}" (crates/contracts) has no entry`);
    }
    for (const e of decl.entries) {
      if (isObj(e) && typeof e.provider === "string" && providers.length && !providers.includes(e.provider))
        err(`entry "${e.id}": provider "${e.provider}" is not a ProviderId in crates/contracts`);
    }
  }
}

if (errors.length) {
  console.error(`check-declaration: ${errors.length} problem(s) in ${declPath}`);
  for (const m of errors) console.error(`  - ${m}`);
  process.exit(1);
}

const hash = createHash("sha256").update(canonical(decl)).digest("hex");
const unverified = decl.entries.filter((e) => e.host_verified === false).length;
const placeholders = decl.entries.filter((e) => e.placeholder === true).length;
console.log(`declaration OK: ${decl.entries.length} entries, ${placeholders} placeholder host(s), ${unverified} host(s) not verified at source`);
console.log(`sha256 ${hash}`);
