#!/usr/bin/env node
// Builds the signed-update manifest `latest.json` for one channel (PLAN section 18; task U2).
// Wire contract: crates/updater (task U1), see docs/UPDATE-KEYS.md section 5. No dependencies.
// Pure functions are exported for tests; the CLI is at the bottom.
//
// CLI:
//   node scripts/make-manifest.mjs comment-installer --version X.Y.Z --installer <file>
//       prints the exact trusted comment the installer signature must carry
//   node scripts/make-manifest.mjs comment-manifest --channel stable|beta --version X.Y.Z --signed-at <unix>
//       prints the exact trusted comment the manifest signature must carry
//   node scripts/make-manifest.mjs build --installer <file> --installer-sig <file.minisig> --channel stable|beta
//       --version X.Y.Z --url https://... [--url ...] --signed-at <unix> --out latest.json
//       [--previous prev-latest.json] [--rollout-percent 100] [--pause] [--min-safe-version X.Y.Z]
//       [--allow-same-version]   (only to re-issue the SAME version with pause / rollout changed; never lower)
//   node scripts/make-manifest.mjs resign --live <live latest.json> --signed-at <unix> --out latest.json [--live-sig <live latest.json.minisig>]
//       the weekly re-sign (docs/UPDATE-KEYS.md section 6a): copies the live manifest and renews ONLY signed_at.
//       Refuses anything else, by code: see resignManifest / assertOnlySignedAtChanged.
//   node scripts/make-manifest.mjs verify-resign --live <live latest.json> --next <new latest.json>
//       independent re-check of the file that is about to be signed: it must equal the live one except signed_at.
// Exit codes: 0 ok, 1 refused (bad input / policy), 2 usage error.
import { createHash } from 'node:crypto';
import { readFileSync, writeFileSync, statSync } from 'node:fs';
import { pathToFileURL } from 'node:url';

// Exactly the fields crates/updater parses (deny_unknown_fields: an extra field makes clients reject the manifest).
export const FIELDS = [
  'schema', 'channel', 'version', 'urls', 'sha256', 'size', 'signature',
  'signed_at', 'pause', 'min_safe_version', 'rollout_percent',
];
export const SCHEMA = 1;
export const CHANNELS = ['stable', 'beta'];
export const MAX_URLS = 4;
export const MAX_SIGNATURE_BYTES = 2048;
export const MAX_INSTALLER_BYTES = 512 * 1024 * 1024;
export const MAX_MANIFEST_BYTES = 16 * 1024;
// Clients reject a manifest older than 14 days or more than 24 h in the future.
export const MAX_AGE_SECS = 14 * 24 * 3600;
export const MAX_FUTURE_SECS = 24 * 3600;

const SEMVER = /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-([0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?$/;

export class Refusal extends Error {}

export function parseVersion(v) {
  const m = typeof v === 'string' ? SEMVER.exec(v) : null;
  if (!m) throw new Refusal(`not a version X.Y.Z[-pre] (no build metadata): ${JSON.stringify(v)}`);
  return { core: [Number(m[1]), Number(m[2]), Number(m[3])], pre: m[4] ? m[4].split('.') : [] };
}

// Semver precedence: -1, 0, 1. A version without a pre-release is greater than the same core with one.
export function compareVersions(a, b) {
  const x = parseVersion(a), y = parseVersion(b);
  for (let i = 0; i < 3; i++) if (x.core[i] !== y.core[i]) return x.core[i] < y.core[i] ? -1 : 1;
  if (!x.pre.length && !y.pre.length) return 0;
  if (!x.pre.length) return 1;
  if (!y.pre.length) return -1;
  for (let i = 0; i < Math.max(x.pre.length, y.pre.length); i++) {
    const p = x.pre[i], q = y.pre[i];
    if (p === undefined) return -1;
    if (q === undefined) return 1;
    if (p === q) continue;
    const pn = /^\d+$/.test(p), qn = /^\d+$/.test(q);
    if (pn && qn) return Number(p) < Number(q) ? -1 : 1;
    if (pn) return -1;
    if (qn) return 1;
    return p < q ? -1 : 1;
  }
  return 0;
}

export function sha256Hex(buf) {
  return createHash('sha256').update(buf).digest('hex');
}

// The trusted comments crates/updater/src/verify.rs requires, character for character.
export function installerComment(version, sha256) {
  return `kind=installer version=${version} sha256=${sha256}`;
}
export function manifestComment(channel, version, signedAt) {
  return `kind=manifest channel=${channel} version=${version} signed_at=${signedAt}`;
}

// The trusted comment of a minisign signature file (line 3: "trusted comment: ...").
export function trustedCommentOf(sigText) {
  const line = String(sigText).split(/\r?\n/).find((l) => l.startsWith('trusted comment: '));
  return line === undefined ? null : line.slice('trusted comment: '.length);
}

function checkUrl(url) {
  let u;
  try { u = new URL(url); } catch { throw new Refusal(`url is not a valid URL: ${JSON.stringify(url)}`); }
  if (u.protocol !== 'https:') throw new Refusal(`url must be https, got ${u.protocol}`);
  if (!u.hostname) throw new Refusal('url has no host');
  if (u.username || u.password) throw new Refusal('url must not carry credentials');
}

function checkSignature(sig, expectedComment) {
  if (typeof sig !== 'string' || sig.trim() === '') throw new Refusal('signature is missing or empty');
  if (Buffer.byteLength(sig) > MAX_SIGNATURE_BYTES) throw new Refusal(`signature is longer than ${MAX_SIGNATURE_BYTES} bytes`);
  const lines = sig.trim().split(/\r?\n/);
  if (!/^untrusted comment:/.test(lines[0]) || lines.length < 4) {
    throw new Refusal('signature does not look like a minisign .minisig file (need 4 lines)');
  }
  const tc = trustedCommentOf(sig);
  if (tc !== expectedComment) {
    throw new Refusal(`installer signature trusted comment is ${JSON.stringify(tc)}, expected ${JSON.stringify(expectedComment)}`);
  }
}

// `previous` is the manifest object currently published on the channel, or null for the first release.
// `now` (unix seconds) is only used to check that signed_at is inside the window clients accept.
export function buildManifest(o, previous = null, opts = {}) {
  const { channel, version, urls, sha256, size, signature, signed_at } = o;
  const pause = o.pause ?? false;
  const rollout_percent = o.rollout_percent ?? 100;
  const min_safe_version = o.min_safe_version ?? '0.0.0';

  if (!CHANNELS.includes(channel)) throw new Refusal(`channel must be one of ${CHANNELS.join(', ')}`);
  parseVersion(version);
  if (!Array.isArray(urls) || urls.length < 1 || urls.length > MAX_URLS) throw new Refusal(`urls must hold 1 to ${MAX_URLS} entries`);
  urls.forEach(checkUrl);
  if (typeof sha256 !== 'string' || !/^[0-9a-f]{64}$/.test(sha256)) throw new Refusal('sha256 must be 64 lowercase hex characters');
  checkSignature(signature, installerComment(version, sha256));
  if (!Number.isSafeInteger(size) || size <= 0 || size > MAX_INSTALLER_BYTES) throw new Refusal(`size must be an integer 1..${MAX_INSTALLER_BYTES} bytes`);
  if (typeof pause !== 'boolean') throw new Refusal('pause must be true or false');
  if (!Number.isInteger(rollout_percent) || rollout_percent < 0 || rollout_percent > 100) {
    throw new Refusal(`rollout_percent must be an integer 0..100, got ${rollout_percent}`);
  }
  parseVersion(min_safe_version);
  if (compareVersions(min_safe_version, version) > 0) throw new Refusal('min_safe_version is higher than version');
  if (!Number.isSafeInteger(signed_at) || signed_at <= 0) throw new Refusal('signed_at must be unix seconds (positive integer)');
  if (opts.now !== undefined) {
    if (signed_at > opts.now + MAX_FUTURE_SECS) throw new Refusal('signed_at is more than 24 h in the future (clients reject it)');
    if (opts.now - signed_at > MAX_AGE_SECS) throw new Refusal('signed_at is older than 14 days (clients reject it)');
  }
  if (previous) {
    const c = compareVersions(version, previous.version);
    if (c < 0 || (c === 0 && !opts.allowSameVersion)) {
      throw new Refusal(`version ${version} is not greater than the previous manifest's ${previous.version} (clients never downgrade; to roll back publish the old code as a HIGHER version)`);
    }
  }
  return { schema: SCHEMA, channel, version, urls, sha256, size, signature, signed_at, pause, min_safe_version, rollout_percent };
}

// Re-sign guard. `live` is the manifest currently published; `next` is what is about to be signed.
// Every field except signed_at must be identical (version, installer hash/size/signature, urls, pause, rollout, min_safe_version,
// channel, schema), no field may be added or missing, and signed_at must move forward. This is what makes the weekly job
// unable to publish a different version or installer: there is no input it could take them from.
export function assertOnlySignedAtChanged(live, next) {
  const isObj = (v) => v !== null && typeof v === 'object' && !Array.isArray(v);
  if (!isObj(live) || !isObj(next)) throw new Refusal('manifest is not a JSON object');
  const keysOf = (o) => Object.keys(o).sort().join(',');
  const want = [...FIELDS].sort().join(',');
  if (keysOf(live) !== want) throw new Refusal(`live manifest fields are not exactly [${FIELDS.join(', ')}]`);
  if (keysOf(next) !== want) throw new Refusal(`new manifest fields are not exactly [${FIELDS.join(', ')}]`);
  for (const k of FIELDS) {
    if (k === 'signed_at') continue;
    if (JSON.stringify(live[k]) !== JSON.stringify(next[k])) throw new Refusal(`re-sign may change only signed_at, but \`${k}\` differs from the live manifest`);
  }
  if (!Number.isSafeInteger(next.signed_at) || !Number.isSafeInteger(live.signed_at) || next.signed_at <= live.signed_at) {
    throw new Refusal(`signed_at must move forward (live ${live.signed_at}, new ${next.signed_at})`);
  }
}

// The live manifest with a renewed signed_at. `liveSig` (text of its .minisig), when given, must carry the trusted comment
// that belongs to this manifest. The caller verifies the live signature with the public key BEFORE calling this.
export function resignManifest(live, signedAt, opts = {}, liveSig = null) {
  if (live === null || typeof live !== 'object' || Array.isArray(live)) throw new Refusal('live manifest is not a JSON object');
  if (liveSig !== null) {
    const want = manifestComment(live.channel, live.version, live.signed_at);
    const got = trustedCommentOf(liveSig);
    if (got !== want) throw new Refusal(`live manifest signature trusted comment is ${JSON.stringify(got)}, expected ${JSON.stringify(want)}`);
  }
  // An expired manifest (clients already refuse it) is never revived by the automatic job: a human must release again.
  // Otherwise a stale but validly signed manifest, put back by someone, would become fresh again (replay).
  if (opts.now !== undefined && Number.isSafeInteger(live.signed_at) && opts.now - live.signed_at > MAX_AGE_SECS) {
    throw new Refusal('live manifest is older than 14 days (already expired for clients): not re-signing it automatically');
  }
  // Full validation of the live content (installer signature comment vs sha256 and version, https urls, ranges ...).
  const next = buildManifest({ ...live, signed_at: signedAt }, live, { allowSameVersion: true, now: opts.now });
  assertOnlySignedAtChanged(live, next);
  return next;
}

export function serialize(m) {
  // Fixed key order, trailing newline: the bytes that get signed are exactly the bytes published.
  const ordered = {};
  for (const k of FIELDS) ordered[k] = m[k];
  const text = JSON.stringify(ordered, null, 2) + '\n';
  if (Buffer.byteLength(text) > MAX_MANIFEST_BYTES) throw new Refusal(`manifest is larger than ${MAX_MANIFEST_BYTES} bytes`);
  return text;
}

function parseArgs(argv) {
  const a = { url: [] };
  for (let i = 0; i < argv.length; i++) {
    const k = argv[i];
    if (!k.startsWith('--')) throw new Error(`unexpected argument ${k}`);
    const name = k.slice(2);
    if (name === 'pause') { a.pause = true; continue; }
    if (name === 'allow-same-version') { a.allowSame = true; continue; }
    const v = argv[++i];
    if (v === undefined) throw new Error(`--${name} needs a value`);
    if (name === 'url') a.url.push(v); else a[name] = v;
  }
  return a;
}

function needInt(a, name) {
  if (!/^\d+$/.test(a[name] ?? '')) throw new Error(`--${name} must be a non-negative integer`);
  return Number(a[name]);
}

export function main(argv) {
  const cmd = argv[0];
  let a;
  try { a = parseArgs(argv.slice(1)); } catch (e) { console.error(`usage error: ${e.message}`); return 2; }
  const need = (...names) => { for (const n of names) if (!a[n]) throw new Error(`--${n} is required`); };
  try {
    if (cmd === 'comment-installer') {
      need('version', 'installer');
      parseVersion(a.version);
      console.log(installerComment(a.version, sha256Hex(readFileSync(a.installer))));
      return 0;
    }
    if (cmd === 'comment-manifest') {
      need('channel', 'version', 'signed-at');
      if (!CHANNELS.includes(a.channel)) throw new Refusal('channel must be stable or beta');
      parseVersion(a.version);
      console.log(manifestComment(a.channel, a.version, needInt(a, 'signed-at')));
      return 0;
    }
    if (cmd === 'build') {
      need('installer', 'installer-sig', 'channel', 'version', 'signed-at', 'out');
      if (a.url.length === 0) throw new Error('--url is required');
      const installer = readFileSync(a.installer);
      let signature = '';
      try { signature = readFileSync(a['installer-sig'], 'utf8'); } catch { /* missing file = missing signature, refused below */ }
      let previous = null;
      if (a.previous) previous = JSON.parse(readFileSync(a.previous, 'utf8'));
      // strict: an empty or non-integer value is refused, never read as 0
      if (a['rollout-percent'] !== undefined && !/^\d+$/.test(a['rollout-percent'])) throw new Refusal(`rollout_percent must be an integer 0..100, got ${JSON.stringify(a['rollout-percent'])}`);
      const pct = a['rollout-percent'] === undefined ? 100 : Number(a['rollout-percent']);
      const m = buildManifest({
        channel: a.channel,
        version: a.version,
        urls: a.url,
        sha256: sha256Hex(installer),
        size: statSync(a.installer).size,
        signature,
        signed_at: needInt(a, 'signed-at'),
        pause: a.pause === true,
        min_safe_version: a['min-safe-version'],
        rollout_percent: pct,
      }, previous, { allowSameVersion: a.allowSame === true, now: Math.floor(Date.now() / 1000) });
      writeFileSync(a.out, serialize(m));
      console.log(`manifest ${a.out}: ${m.channel} ${m.version} size ${m.size} sha256 ${m.sha256} rollout ${m.rollout_percent}% pause ${m.pause}`);
      return 0;
    }
    if (cmd === 'resign') {
      need('live', 'signed-at', 'out');
      const liveText = readFileSync(a.live, 'utf8');
      const live = JSON.parse(liveText);
      const liveSig = a['live-sig'] ? readFileSync(a['live-sig'], 'utf8') : null;
      const m = resignManifest(live, needInt(a, 'signed-at'), { now: Math.floor(Date.now() / 1000) }, liveSig);
      writeFileSync(a.out, serialize(m));
      console.log(`re-signed manifest ${a.out}: ${m.channel} ${m.version} signed_at ${live.signed_at} -> ${m.signed_at}; nothing else changed`);
      return 0;
    }
    if (cmd === 'verify-resign') {
      need('live', 'next');
      assertOnlySignedAtChanged(JSON.parse(readFileSync(a.live, 'utf8')), JSON.parse(readFileSync(a.next, 'utf8')));
      console.log('verify-resign: only signed_at differs');
      return 0;
    }
    console.error('usage error: command must be comment-installer, comment-manifest, build, resign or verify-resign');
    return 2;
  } catch (e) {
    if (e instanceof Refusal) { console.error(`REFUSED: ${e.message}`); return 1; }
    console.error(`usage error: ${e.message}`);
    return 2;
  }
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? '').href) process.exit(main(process.argv.slice(2)));
