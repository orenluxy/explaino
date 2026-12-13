// node --test scripts/ci/verify-published.test.mjs   (needs the minisign binary; skipped without it. Loopback http server, no internet)
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { createServer } from 'node:http';
import { mkdtempSync, writeFileSync, readFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { sha256Hex, serialize, buildManifest, installerComment, manifestComment } from '../make-manifest.mjs';

const script = new URL('./verify-published.sh', import.meta.url).pathname;
const haveMinisign = spawnSync('minisign', ['-v']).status === 0;
const opts = { skip: haveMinisign ? false : 'minisign not installed' };

function sign(dir, key, file, comment) {
  const r = spawnSync('minisign', ['-S', '-s', key, '-m', file, '-x', `${file}.minisig`, '-t', comment], { encoding: 'utf8' });
  assert.equal(r.status, 0, r.stderr);
}

async function fixture(mutate = () => {}) {
  const d = mkdtempSync(join(tmpdir(), 'vp-'));
  const key = join(d, 'k.key'), pub = join(d, 'k.pub');
  assert.equal(spawnSync('minisign', ['-G', '-W', '-p', pub, '-s', key], { encoding: 'utf8' }).status, 0);
  const exe = join(d, 'setup.exe');
  writeFileSync(exe, Buffer.from('installer bytes '.repeat(50)));
  const sha = sha256Hex(readFileSync(exe));
  sign(d, key, exe, installerComment('1.0.0', sha));
  const now = Math.floor(Date.now() / 1000);
  const state = { files: {}, redirects: {} };
  const server = createServer((req, res) => {
    if (state.redirects[req.url]) { res.writeHead(302, { Location: state.redirects[req.url] }); return res.end(); }
    const f = state.files[req.url];
    if (!f) { res.writeHead(404); return res.end(); }
    res.writeHead(200); res.end(f);
  });
  await new Promise((r) => server.listen(0, '127.0.0.1', r));
  const base = `http://127.0.0.1:${server.address().port}`;
  const m = buildManifest({ channel: 'beta', version: '1.0.0', urls: [`https://example.com/x.exe`], sha256: sha, size: readFileSync(exe).length, signature: readFileSync(`${exe}.minisig`, 'utf8'), signed_at: now }, null, { now });
  // the test serves the installer through a redirect, like GitHub does; https is only checked outside test mode
  m.urls = [`${base}/dl/setup.exe`];
  const mp = join(d, 'latest.json');
  writeFileSync(mp, serialize(m));
  sign(d, key, mp, manifestComment('beta', '1.0.0', now));
  state.files['/beta/latest.json'] = readFileSync(mp);
  state.files['/beta/latest.json.minisig'] = readFileSync(`${mp}.minisig`);
  state.files['/blob/setup.exe'] = readFileSync(exe);
  state.redirects['/dl/setup.exe'] = `${base}/blob/setup.exe`;
  mutate({ state, d, key, exe, mp, base });
  return { d, pub, mp, base, state, close: () => server.close() };
}

const run = (args, env = {}) => new Promise((res) => {
  const p = spawn('bash', [script, ...args], { env: { ...process.env, VERIFY_TEST_MODE: '1', WAIT_SECS: '2', INTERVAL_SECS: '1', ...env } });
  let out = ''; p.stdout.on('data', (c) => (out += c)); p.stderr.on('data', (c) => (out += c));
  p.on('close', (code) => res({ code, out }));
});

test('a good publication verifies end to end (manifest, redirect, hash, size, both signatures)', opts, async () => {
  const f = await fixture();
  const r = await run([f.base, 'beta', f.pub, f.mp]);
  f.close();
  assert.equal(r.code, 0, r.out);
  assert.match(r.out, /VERIFIED: beta 1\.0\.0/);
});

test('refuses: tampered installer, wrong public key, served manifest differs from the published one, wrong channel', opts, async () => {
  let f = await fixture(({ state }) => { state.files['/blob/setup.exe'] = Buffer.from('evil'); });
  let r = await run([f.base, 'beta', f.pub]); f.close();
  assert.notEqual(r.code, 0); assert.match(r.out, /sha256|size/);

  f = await fixture();
  const other = join(f.d, 'o.pub');
  spawnSync('minisign', ['-G', '-W', '-p', other, '-s', join(f.d, 'o.key')]);
  r = await run([f.base, 'beta', other]); f.close();
  assert.notEqual(r.code, 0); assert.match(r.out, /manifest signature does not verify/);

  f = await fixture();
  const stale = join(f.d, 'other-latest.json'); writeFileSync(stale, 'something else');
  r = await run([f.base, 'beta', f.pub, stale]); f.close();
  assert.notEqual(r.code, 0); assert.match(r.out, /differs from the one just published/);

  f = await fixture();
  r = await run([f.base, 'stable', f.pub]); f.close();
  assert.notEqual(r.code, 0);

  f = await fixture(({ state }) => { delete state.files['/beta/latest.json']; });
  r = await run([f.base, 'beta', f.pub]); f.close();
  assert.notEqual(r.code, 0); assert.match(r.out, /download failed/);
});

test('without test mode, a non-https or undeclared base is refused before any request', opts, async () => {
  const f = await fixture(); f.close();
  const p = spawnSync('bash', [script, 'http://127.0.0.1:1', 'beta', f.pub], { encoding: 'utf8', env: { ...process.env, VERIFY_TEST_MODE: '' } });
  assert.notEqual(p.status, 0);
  assert.match(p.stdout + p.stderr, /not an allowed update host|REFUSED/);
});
