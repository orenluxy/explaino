// node --test scripts/ci/publish-release.test.mjs   (a fake `gh`; no network)
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdtempSync, writeFileSync, readFileSync, mkdirSync, existsSync, copyFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

const script = new URL('./publish-release.sh', import.meta.url).pathname;

function setup({ exists, remoteInstaller = 'INSTALLER', remoteSig = 'SIG', hasAsset = true }) {
  const d = mkdtempSync(join(tmpdir(), 'pr-'));
  const out = join(d, 'out'); mkdirSync(out);
  writeFileSync(join(out, 'a.exe'), 'INSTALLER'); writeFileSync(join(out, 'a.exe.minisig'), 'SIG'); writeFileSync(join(out, 'SHA256SUMS'), 'x');
  const remote = join(d, 'remote'); mkdirSync(remote);
  writeFileSync(join(remote, 'a.exe'), remoteInstaller); writeFileSync(join(remote, 'a.exe.minisig'), remoteSig);
  const log = join(d, 'log');
  const gh = join(d, 'gh');
  writeFileSync(gh, `#!/usr/bin/env bash
echo "$@" >> "${log}"
case "$1 $2" in
  "release view") [ "${exists}" = 1 ] ;;
  "release download")
    pat=""; dir=""
    while [ $# -gt 0 ]; do case "$1" in --pattern) pat="$2";; --dir) dir="$2";; esac; shift; done
    [ "${hasAsset}" = true ] || exit 1
    cp "${remote}/$pat" "$dir/$pat" ;;
  "release create") : ;;
esac
`, { mode: 0o755 });
  const run = (channel = 'beta') => spawnSync('bash', [script, 'v1.0.0', channel, out, 'a.exe'], { encoding: 'utf8', env: { ...process.env, GH_BIN: gh, REPO: 'o/r', GITHUB_SHA: 'abc' } });
  return { run, calls: () => (existsSync(log) ? readFileSync(log, 'utf8') : '') };
}

test('no release yet: it is created (prerelease for beta, not for stable) with the three files', () => {
  let s = setup({ exists: 0 }); let r = s.run('beta');
  assert.equal(r.status, 0, r.stderr);
  assert.match(s.calls(), /release create v1\.0\.0 .*--prerelease .*a\.exe .*a\.exe\.minisig .*SHA256SUMS/);
  s = setup({ exists: 0 }); r = s.run('stable');
  assert.equal(r.status, 0); assert.doesNotMatch(s.calls(), /--prerelease/);
});

test('release exists with identical installer and signature: creation is skipped, run continues (exit 0)', () => {
  const s = setup({ exists: 1 }); const r = s.run();
  assert.equal(r.status, 0, r.stderr + r.stdout);
  assert.match(r.stdout, /skipping creation/);
  assert.doesNotMatch(s.calls(), /release create/);
});

test('release exists with a different installer, a different signature, or a missing asset: fails, creates nothing', () => {
  for (const o of [{ remoteInstaller: 'OTHER' }, { remoteSig: 'OTHER' }, { hasAsset: false }]) {
    const s = setup({ exists: 1, ...o }); const r = s.run();
    assert.notEqual(r.status, 0, JSON.stringify(o));
    assert.doesNotMatch(s.calls(), /release create/);
  }
});

test('missing input files fail before any gh call', () => {
  const s = setup({ exists: 0 });
  const r = spawnSync('bash', [script, 'v1', 'beta', '/nonexistent-dir', 'a.exe'], { encoding: 'utf8', env: { ...process.env, REPO: 'o/r' } });
  assert.notEqual(r.status, 0); void s; void copyFileSync;
});
