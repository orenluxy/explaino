// node --test scripts/make-manifest.test.mjs
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { mkdtempSync, writeFileSync, readFileSync, existsSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import {
  buildManifest, resignManifest, assertOnlySignedAtChanged, compareVersions, serialize, main, Refusal, FIELDS, installerComment, manifestComment, trustedCommentOf, sha256Hex,
} from './make-manifest.mjs';

const SHA = 'a'.repeat(64);
const sigFor = (version, sha = SHA) =>
  `untrusted comment: signature from minisign secret key\nRUQfakefakefake\ntrusted comment: ${installerComment(version, sha)}\nfakefake==\n`;
const NOW = 1_800_000_000;
const good = () => ({
  channel: 'beta', version: '1.2.3', urls: ['https://example.com/x.exe'], sha256: SHA, size: 10,
  signature: sigFor('1.2.3'), signed_at: NOW,
});
const refuses = (fn, re) => assert.throws(fn, (e) => e instanceof Refusal && re.test(e.message));

test('good input builds a manifest with exactly the fields crates/updater parses, in order', () => {
  const m = buildManifest(good());
  assert.deepEqual(Object.keys(m), FIELDS);
  assert.deepEqual(FIELDS, ['schema', 'channel', 'version', 'urls', 'sha256', 'size', 'signature', 'signed_at', 'pause', 'min_safe_version', 'rollout_percent']);
  assert.equal(m.schema, 1);
  assert.equal(m.pause, false);
  assert.equal(m.rollout_percent, 100);
  assert.equal(m.min_safe_version, '0.0.0');
  assert.deepEqual(Object.keys(JSON.parse(serialize(m))), FIELDS);
});

test('trusted comments match the client format character for character', () => {
  assert.equal(installerComment('1.2.3', SHA), `kind=installer version=1.2.3 sha256=${SHA}`);
  assert.equal(manifestComment('stable', '1.2.3', 1700000000), 'kind=manifest channel=stable version=1.2.3 signed_at=1700000000');
  assert.equal(trustedCommentOf(sigFor('1.2.3')), installerComment('1.2.3', SHA));
  assert.equal(trustedCommentOf('no comment here'), null);
});

test('installer signature with a wrong or missing trusted comment is refused', () => {
  refuses(() => buildManifest({ ...good(), signature: sigFor('1.2.4') }), /trusted comment/);
  refuses(() => buildManifest({ ...good(), signature: sigFor('1.2.3', 'b'.repeat(64)) }), /trusted comment/);
  refuses(() => buildManifest({ ...good(), signature: 'untrusted comment: x\nRUQabc\nno-tc\nzz\n' }), /trusted comment/);
});

test('version must be greater than the previous manifest', () => {
  buildManifest({ ...good(), version: '1.2.4', signature: sigFor('1.2.4') }, { version: '1.2.3' });
  refuses(() => buildManifest(good(), { version: '1.2.3' }), /not greater/);
  refuses(() => buildManifest(good(), { version: '1.3.0' }), /not greater/);
  const pre = { ...good(), version: '1.2.3-beta.1', signature: sigFor('1.2.3-beta.1') };
  refuses(() => buildManifest(pre, { version: '1.2.3' }), /not greater/);
  buildManifest(good(), { version: '1.2.3-rc.1' });
});

test('same version only with the explicit option, lower never', () => {
  const o = { allowSameVersion: true };
  assert.equal(buildManifest({ ...good(), pause: true }, { version: '1.2.3' }, o).pause, true);
  refuses(() => buildManifest(good(), { version: '1.2.4' }, o), /not greater/);
});

test('semver ordering and format', () => {
  assert.equal(compareVersions('1.10.0', '1.9.0'), 1);
  assert.equal(compareVersions('1.0.0-alpha', '1.0.0-alpha.1'), -1);
  assert.equal(compareVersions('1.0.0-alpha.2', '1.0.0-alpha.10'), -1);
  assert.equal(compareVersions('1.0.0-1', '1.0.0-alpha'), -1);
  assert.equal(compareVersions('2.0.0', '2.0.0'), 0);
  refuses(() => compareVersions('1.2', '1.2.3'), /not a version/);
  refuses(() => compareVersions('01.2.3', '1.2.3'), /not a version/);
  refuses(() => compareVersions('1.2.3+build5', '1.2.3'), /not a version/);
});

test('rollout_percent outside 0..100 or not an integer is refused', () => {
  for (const bad of [-1, 101, 50.5, NaN, '50']) refuses(() => buildManifest({ ...good(), rollout_percent: bad }), /rollout_percent/);
  for (const ok of [0, 1, 100]) assert.equal(buildManifest({ ...good(), rollout_percent: ok }).rollout_percent, ok);
});

test('missing or malformed signature is refused', () => {
  for (const bad of [undefined, '', '   ', 'RUQabc', 'untrusted comment: x\nonly two lines', 'untrusted comment: ' + 'x'.repeat(3000) + '\na\nb\nc\n']) {
    refuses(() => buildManifest({ ...good(), signature: bad }), /signature/);
  }
});

test('non-https, empty or too many urls are refused', () => {
  for (const bad of ['http://example.com/x.exe', 'ftp://example.com/x', 'file:///x.exe', 'example.com/x.exe', '', 'https://u:p@example.com/x.exe']) {
    refuses(() => buildManifest({ ...good(), urls: [bad] }), /url/);
  }
  refuses(() => buildManifest({ ...good(), urls: [] }), /urls must hold/);
  refuses(() => buildManifest({ ...good(), urls: Array(5).fill('https://example.com/x.exe') }), /urls must hold/);
  buildManifest({ ...good(), urls: Array(4).fill('https://example.com/x.exe') });
});

test('other fields are validated', () => {
  refuses(() => buildManifest({ ...good(), channel: 'nightly' }), /channel/);
  refuses(() => buildManifest({ ...good(), sha256: 'A'.repeat(64) }), /sha256/);
  refuses(() => buildManifest({ ...good(), size: 0 }), /size/);
  refuses(() => buildManifest({ ...good(), pause: 'yes' }), /pause/);
  refuses(() => buildManifest({ ...good(), min_safe_version: '1.2.4' }), /min_safe_version/);
  refuses(() => buildManifest({ ...good(), signed_at: '2026-12-06T10:00:00Z' }), /signed_at/);
  refuses(() => buildManifest({ ...good(), signed_at: 1.5 }), /signed_at/);
  assert.equal(buildManifest({ ...good(), min_safe_version: '1.0.0', pause: true }).pause, true);
});

test('signed_at must be inside the window clients accept', () => {
  buildManifest(good(), null, { now: NOW });
  buildManifest({ ...good(), signed_at: NOW - 14 * 24 * 3600 }, null, { now: NOW });
  refuses(() => buildManifest({ ...good(), signed_at: NOW - 14 * 24 * 3600 - 1 }, null, { now: NOW }), /14 days/);
  refuses(() => buildManifest({ ...good(), signed_at: NOW + 24 * 3600 + 1 }, null, { now: NOW }), /future/);
});

test('CLI: comment commands, build, and refusals with exit 1', () => {
  const quiet = (f) => { const l = console.log, e = console.error; console.log = console.error = () => {}; try { return f(); } finally { console.log = l; console.error = e; } };
  const d = mkdtempSync(join(tmpdir(), 'mm-'));
  const exe = join(d, 'setup.exe'), sig = join(d, 'setup.exe.minisig'), out = join(d, 'latest.json');
  writeFileSync(exe, 'hello installer');
  const sha = sha256Hex(readFileSync(exe));
  writeFileSync(sig, sigFor('1.2.3', sha));
  const now = Math.floor(Date.now() / 1000);
  const base = ['build', '--installer', exe, '--installer-sig', sig, '--channel', 'stable', '--version', '1.2.3', '--url', 'https://example.com/setup.exe', '--signed-at', String(now)];
  assert.equal(quiet(() => main([...base, '--out', out])), 0);
  const m = JSON.parse(readFileSync(out, 'utf8'));
  assert.equal(m.size, 'hello installer'.length);
  assert.equal(m.sha256, sha);
  assert.equal(m.signed_at, now);
  assert.deepEqual(Object.keys(m), FIELDS);
  // comment-installer prints what the signature must carry
  const lines = []; const l = console.log; console.log = (s) => lines.push(s);
  try { main(['comment-installer', '--version', '1.2.3', '--installer', exe]); main(['comment-manifest', '--channel', 'stable', '--version', '1.2.3', '--signed-at', String(now)]); } finally { console.log = l; }
  assert.equal(lines[0], installerComment('1.2.3', sha));
  assert.equal(lines[1], manifestComment('stable', '1.2.3', now));
  // same version with the first manifest as previous: refused, output not written
  const out2 = join(d, 'second.json');
  assert.equal(quiet(() => main([...base, '--out', out2, '--previous', out])), 1);
  assert.equal(existsSync(out2), false);
  // missing signature file; stale signed_at; usage error
  assert.equal(quiet(() => main(['build', ...base.slice(1, 3), '--installer-sig', join(d, 'nope'), ...base.slice(5), '--out', out2])), 1);
  assert.equal(quiet(() => main([...base.slice(0, -1), String(now - 15 * 24 * 3600), '--out', out2])), 1);
  // rollout-percent that is empty, negative, fractional or text is refused (never read as 0)
  for (const bad of ['', '-1', '5.5', 'abc', '101']) assert.equal(quiet(() => main([...base, '--out', out2, '--rollout-percent', bad])), 1, `rollout ${bad}`);
  assert.equal(existsSync(out2), false);
  assert.equal(quiet(() => main(['build', '--version', '1.0.0'])), 2);
  assert.equal(quiet(() => main(['nonsense'])), 2);
});

// ---- weekly re-sign (docs/UPDATE-KEYS.md section 6a): only signed_at may change ----
const liveManifest = (extra = {}) => ({ ...buildManifest({ ...good(), pause: true, rollout_percent: 40, min_safe_version: '1.0.0', ...extra }, null, { now: NOW }) });
const liveSigFor = (m) => `untrusted comment: signature from minisign secret key\nRUQfake\ntrusted comment: ${manifestComment(m.channel, m.version, m.signed_at)}\nfake==\n`;

test('re-sign renews signed_at and nothing else (pause, rollout, min_safe_version, urls, hash, size, signature kept)', () => {
  const live = liveManifest();
  const next = resignManifest(live, NOW + 7 * 24 * 3600, { now: NOW + 7 * 24 * 3600 }, liveSigFor(live));
  assert.equal(next.signed_at, NOW + 7 * 24 * 3600);
  for (const k of FIELDS) if (k !== 'signed_at') assert.deepEqual(next[k], live[k], k);
  assert.equal(next.pause, true);
  assert.equal(next.rollout_percent, 40);
  assert.deepEqual(Object.keys(JSON.parse(serialize(next))), FIELDS);
  assert.doesNotThrow(() => assertOnlySignedAtChanged(live, next));
});

test('re-sign guard: every field other than signed_at is compared, any difference is refused', () => {
  const live = liveManifest();
  const base = { ...live, signed_at: live.signed_at + 1 };
  assert.doesNotThrow(() => assertOnlySignedAtChanged(live, base));
  const changes = {
    schema: 2, channel: 'stable', version: '1.2.4', urls: ['https://example.com/other.exe'], sha256: 'b'.repeat(64), size: 11,
    signature: sigFor('1.2.3', 'c'.repeat(64)), pause: false, min_safe_version: '1.1.0', rollout_percent: 100,
  };
  assert.deepEqual(Object.keys(changes), FIELDS.filter((k) => k !== 'signed_at'), 'the test covers every field');
  for (const [k, v] of Object.entries(changes)) refuses(() => assertOnlySignedAtChanged(live, { ...base, [k]: v }), new RegExp('`' + k + '`'));
  // an extra, a missing field, an extra url
  refuses(() => assertOnlySignedAtChanged(live, { ...base, notes: 'x' }), /fields are not exactly/);
  const { pause, ...missing } = base; void pause;
  refuses(() => assertOnlySignedAtChanged(live, missing), /fields are not exactly/);
  refuses(() => assertOnlySignedAtChanged(live, { ...base, urls: [...live.urls, 'https://example.com/y.exe'] }), /`urls`/);
  // signed_at must move forward
  refuses(() => assertOnlySignedAtChanged(live, { ...live }), /move forward/);
  refuses(() => assertOnlySignedAtChanged(live, { ...live, signed_at: live.signed_at - 1 }), /move forward/);
  refuses(() => assertOnlySignedAtChanged(live, 'x'), /JSON object/);
});

test('re-sign refuses a live manifest that is itself bad, or whose signature belongs to something else', () => {
  const live = liveManifest();
  const t = NOW + 3600;
  // a live manifest with an unknown extra field (a client would reject it): not re-signed
  refuses(() => resignManifest({ ...live, extra: 1 }, t, { now: t }), /fields are not exactly|unknown/);
  // installer signature that does not match sha256 / version
  refuses(() => resignManifest({ ...live, sha256: 'd'.repeat(64) }, t, { now: t }), /trusted comment/);
  // live .minisig carries another version's comment
  refuses(() => resignManifest(live, t, { now: t }, liveSigFor({ ...live, version: '9.9.9' })), /trusted comment/);
  refuses(() => resignManifest(live, t, { now: t }, 'no comment here'), /trusted comment/);
  // signed_at not newer, or outside the window clients accept
  refuses(() => resignManifest(live, live.signed_at, { now: t }), /move forward/);
  refuses(() => resignManifest(live, t + 3 * 24 * 3600, { now: t }), /future/);
  refuses(() => resignManifest(null, t, { now: t }), /JSON object/);
  // an expired live manifest (older than 14 days) is not revived
  const old = live.signed_at + 14 * 24 * 3600 + 1;
  refuses(() => resignManifest(live, old, { now: old }), /older than 14 days/);
  assert.doesNotThrow(() => resignManifest(live, old - 1, { now: old - 1 }));
});

test('CLI resign / verify-resign: writes only a signed_at change, refuses a tampered output, exit codes', () => {
  const quiet = (f) => { const l = console.log, e = console.error; console.log = console.error = () => {}; try { return f(); } finally { console.log = l; console.error = e; } };
  const d = mkdtempSync(join(tmpdir(), 'rs-'));
  const now = Math.floor(Date.now() / 1000);
  const live = buildManifest({ ...good(), signed_at: now - 6 * 24 * 3600, rollout_percent: 25 }, null, { now });
  const livePath = join(d, 'live.json'), sigPath = join(d, 'live.json.minisig'), out = join(d, 'new.json');
  writeFileSync(livePath, serialize(live));
  writeFileSync(sigPath, liveSigFor(live));
  assert.equal(quiet(() => main(['resign', '--live', livePath, '--live-sig', sigPath, '--signed-at', String(now), '--out', out])), 0);
  const next = JSON.parse(readFileSync(out, 'utf8'));
  assert.equal(next.signed_at, now);
  assert.equal(next.rollout_percent, 25);
  assert.equal(quiet(() => main(['verify-resign', '--live', livePath, '--next', out])), 0);
  // a tampered output (different version) fails the independent check
  const bad = join(d, 'bad.json');
  writeFileSync(bad, serialize({ ...next, version: '1.2.4' }));
  assert.equal(quiet(() => main(['verify-resign', '--live', livePath, '--next', bad])), 1);
  // the same live file renewed with an old time, and a wrong live signature: refused, nothing written
  const out2 = join(d, 'x.json');
  assert.equal(quiet(() => main(['resign', '--live', livePath, '--signed-at', String(now - 7 * 24 * 3600), '--out', out2])), 1);
  writeFileSync(sigPath, liveSigFor({ ...live, signed_at: 5 }));
  assert.equal(quiet(() => main(['resign', '--live', livePath, '--live-sig', sigPath, '--signed-at', String(now), '--out', out2])), 1);
  assert.equal(existsSync(out2), false);
  assert.equal(quiet(() => main(['resign', '--live', livePath])), 2);
});
