#!/usr/bin/env node
// Leak gate for the release pipeline (task U2). Scans files and folders for minisign key material.
// Usage: node scripts/ci/scan-secrets.mjs <file|dir> ...
// Needles (never printed): env MINISIGN_KEY (every line >= 8 chars), MINISIGN_PASSWORD, and each of those in base64;
// env SCAN_EXTRA_NEEDLES (newline separated) adds more.
// Shape patterns (need no secret): a minisign secret-key header line, and the base64 prefix of a secret key file body.
// Note: GitHub masks registered secrets as *** in logs, so the exact needles mostly bite on artifacts;
// the shape patterns are what bite on logs.
// Exit 0 = clean, 1 = leak found, 2 = nothing to scan or bad usage.
import { readdirSync, readFileSync, statSync, existsSync } from 'node:fs';
import { join } from 'node:path';

export function buildNeedles(env) {
  const out = [];
  const add = (label, s) => {
    if (typeof s !== 'string') return;
    const t = s.trim();
    if (t.length < 4) return;
    out.push({ label, text: t });
    out.push({ label: `${label} (base64)`, text: Buffer.from(t).toString('base64') });
  };
  for (const line of (env.MINISIGN_KEY ?? '').split(/\r?\n/)) if (line.trim().length >= 8) add('MINISIGN_KEY line', line);
  add('MINISIGN_PASSWORD', env.MINISIGN_PASSWORD);
  for (const line of (env.SCAN_EXTRA_NEEDLES ?? '').split(/\r?\n/)) add('extra needle', line);
  return out;
}

export const SHAPES = [
  { label: 'minisign secret-key header', re: /untrusted comment: (?:minisign|rsign) (?:encrypted )?secret key/i },
  { label: 'minisign secret-key body (base64 prefix RWRTY0Iy)', re: /RWRTY0Iy[A-Za-z0-9+/=]{40,}/ },
];

export function scanText(text, needles) {
  const hits = [];
  for (const n of needles) if (text.includes(n.text)) hits.push(n.label);
  for (const s of SHAPES) if (s.re.test(text)) hits.push(s.label);
  return hits;
}

function* walk(p) {
  const st = statSync(p);
  if (st.isFile()) { yield p; return; }
  for (const name of readdirSync(p).sort()) yield* walk(join(p, name));
}

export function main(argv, env = process.env) {
  const targets = argv.filter((a) => existsSync(a));
  if (targets.length === 0) { console.error('scan-secrets: nothing to scan'); return 2; }
  const needles = buildNeedles(env);
  let files = 0, bad = 0;
  for (const t of targets) {
    for (const f of walk(t)) {
      files++;
      const hits = scanText(readFileSync(f, 'latin1'), needles);
      for (const h of hits) { bad++; console.log(`LEAK ${f}: ${h}`); }
    }
  }
  console.log(`scan-secrets: ${files} file(s), ${needles.length} needle(s), ${SHAPES.length} shape(s), ${bad} hit(s)`);
  return bad ? 1 : 0;
}

if (import.meta.url === new URL(`file://${process.argv[1]}`).href) process.exit(main(process.argv.slice(2)));
