#!/usr/bin/env node
// Checks that every given URL is one the app's network allow-list (netguard/declaration.json) lets the DIRECT build
// reach: https, a declared host (wildcards honoured), not a placeholder, entry channel direct or both, default port.
// Used by release.yml (the base URL compiled into the app) and by verify-published.sh (the download host and the
// host it was redirected to). Mirrors crates/netguard; the Rust tests are the reference.
// Usage: node scripts/ci/check-update-hosts.mjs [--declaration FILE] <url> [<url> ...]   Exit 0 ok, 1 refused, 2 usage.
import { readFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));

export function hostAllowed(url, decl) {
  let u;
  try { u = new URL(url); } catch { return `not a URL: ${url}`; }
  if (u.protocol !== 'https:') return `not https: ${url}`;
  if (u.username || u.password) return `credentials in URL: ${url}`;
  if (u.port && u.port !== '443') return `port ${u.port} is not declared: ${url}`;
  const host = u.hostname.toLowerCase();
  for (const e of decl.entries) {
    if (e.placeholder) continue;
    if (e.channel !== 'direct' && e.channel !== 'both') continue;
    if ((e.scheme ?? 'https') !== 'https') continue;
    const h = e.host.toLowerCase();
    const ok = h.startsWith('*.') ? (host.endsWith(h.slice(1)) && !host.slice(0, -(h.length - 1)).includes('.') && host.length > h.length - 1) : host === h;
    if (ok) return null;
  }
  return `host ${host} is not an allowed host of the direct build (netguard/declaration.json): ${url}`;
}

export function main(argv) {
  const urls = []; let declPath = resolve(here, '../../netguard/declaration.json');
  for (let i = 0; i < argv.length; i++) {
    if (argv[i] === '--declaration') declPath = resolve(argv[++i] ?? ''); else urls.push(argv[i]);
  }
  if (urls.length === 0) { console.error('usage: check-update-hosts.mjs [--declaration FILE] <url> ...'); return 2; }
  const decl = JSON.parse(readFileSync(declPath, 'utf8'));
  let bad = 0;
  for (const u of urls) {
    const why = hostAllowed(u, decl);
    if (why) { console.error(`REFUSED: ${why}`); bad++; } else console.log(`allowed: ${u}`);
  }
  return bad ? 1 : 0;
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? '').href) process.exit(main(process.argv.slice(2)));
