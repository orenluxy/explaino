// node --test scripts/ci/pages.test.mjs   (uses a local bare git repo as the remote; no network)
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdtempSync, writeFileSync, readFileSync, existsSync, mkdirSync, symlinkSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

const script = new URL('./pages.sh', import.meta.url).pathname;
const sh = (args, env = {}) => spawnSync('bash', [script, ...args], { encoding: 'utf8', env: { ...process.env, ...env } });
const git = (cwd, ...a) => spawnSync('git', a, { cwd, encoding: 'utf8' });

function setup() {
  const d = mkdtempSync(join(tmpdir(), 'pg-'));
  const remote = join(d, 'remote.git');
  assert.equal(git(d, 'init', '--bare', '-b', 'gh-pages', remote).status, 0);
  const put = (name, m, s) => { const p = join(d, name); mkdirSync(p, { recursive: true }); writeFileSync(join(p, 'latest.json'), m); writeFileSync(join(p, 'latest.json.minisig'), s); return p; };
  return { d, remote, put, env: { PAGES_REMOTE: remote, GITHUB_REPOSITORY: 'x/y' } };
}

test('read on an empty remote says exit 3; write creates the branch; read returns the same bytes', () => {
  const { d, put, env } = setup();
  const out = join(d, 'out');
  assert.equal(sh(['read', 'beta', out], env).status, 3);
  const a = put('a', '{"v":1}\n', 'sig1\n');
  const w = sh(['write', 'beta', a], env);
  assert.equal(w.status, 0, w.stderr);
  assert.equal(sh(['read', 'beta', out], env).status, 0);
  assert.equal(readFileSync(join(out, 'latest.json'), 'utf8'), '{"v":1}\n');
  assert.equal(readFileSync(join(out, 'latest.json.minisig'), 'utf8'), 'sig1\n');
  assert.equal(sh(['read', 'stable', join(d, 'out2')], env).status, 3, 'the other channel is still empty');
});

test('writing one channel leaves the other untouched; an identical write is a no-op', () => {
  const { d, remote, put, env } = setup();
  assert.equal(sh(['write', 'beta', put('b', 'B1\n', 'Bs1\n')], env).status, 0);
  assert.equal(sh(['write', 'stable', put('s', 'S1\n', 'Ss1\n')], env).status, 0);
  assert.equal(sh(['write', 'beta', put('b2', 'B2\n', 'Bs2\n')], env).status, 0);
  const again = sh(['write', 'beta', put('b3', 'B2\n', 'Bs2\n')], env);
  assert.equal(again.status, 0);
  assert.match(again.stdout, /nothing to push/);
  const show = (p) => git(remote, 'show', `gh-pages:${p}`).stdout;
  assert.equal(show('beta/latest.json'), 'B2\n');
  assert.equal(show('stable/latest.json'), 'S1\n');
  assert.equal(show('.nojekyll'), '');
  assert.equal(git(remote, 'ls-tree', '-r', '--name-only', 'gh-pages').stdout.trim().split('\n').sort().join(','), '.nojekyll,beta/latest.json,beta/latest.json.minisig,stable/latest.json,stable/latest.json.minisig');
  assert.equal(git(remote, 'rev-list', '--count', 'gh-pages').stdout.trim(), '3', 'one commit per real change');
  void d;
});

test('bad input is refused: unknown channel, missing signature, oversized manifest, no dir', () => {
  const { d, put, env } = setup();
  assert.equal(sh(['write', 'nightly', put('a', 'x', 'y')], env).status, 2);
  assert.equal(sh(['write', 'beta'], env).status, 2);
  const e = join(d, 'empty'); mkdirSync(e); writeFileSync(join(e, 'latest.json'), 'x');
  assert.equal(sh(['write', 'beta', e], env).status, 1);
  assert.equal(sh(['write', 'beta', put('big', 'x'.repeat(16385), 'y')], env).status, 1);
  assert.equal(existsSync(join(d, 'remote.git', 'refs', 'heads', 'gh-pages')), false, 'nothing was pushed');
});

test('a push the remote rejects (for example a non-fast-forward) fails and changes nothing', () => {
  const { d, remote, put, env } = setup();
  assert.equal(sh(['write', 'beta', put('a', 'A\n', 'a\n')], env).status, 0);
  // simulate the race: a second publisher moves the branch after our clone but before our push, via a wrapper remote hook
  const hook = join(remote, 'hooks', 'pre-receive');
  writeFileSync(hook, '#!/bin/sh\necho rejected-by-test >&2\nexit 1\n', { mode: 0o755 });
  const r = sh(['write', 'beta', put('b', 'B\n', 'b\n')], env);
  assert.notEqual(r.status, 0);
  assert.equal(git(remote, 'show', 'gh-pages:beta/latest.json').stdout, 'A\n');
  void d;
});

test('symlinks are refused on read (branch) and on write (input dir)', () => {
  const { d, remote, put, env } = setup();
  // a branch whose latest.json is a symlink to another file
  const w = join(d, 'w'); assert.equal(git(d, 'clone', '-q', remote, w).status, 0);
  git(w, 'checkout', '-q', '-b', 'gh-pages');
  mkdirSync(join(w, 'beta')); writeFileSync(join(w, 'secret.txt'), 'SECRET');
  symlinkSync('../secret.txt', join(w, 'beta', 'latest.json')); writeFileSync(join(w, 'beta', 'latest.json.minisig'), 's');
  git(w, 'add', '-A'); git(w, '-c', 'user.name=t', '-c', 'user.email=t@t', 'commit', '-qm', 'x'); assert.equal(git(w, 'push', '-q', 'origin', 'gh-pages').status, 0);
  const out = join(d, 'out');
  const r = sh(['read', 'beta', out], env);
  assert.equal(r.status, 1); assert.match(r.stderr, /symlink/);
  assert.equal(existsSync(join(out, 'latest.json')), false, 'nothing copied');
  // input dir with a symlinked manifest
  const e = join(d, 'e'); mkdirSync(e); writeFileSync(join(d, 'real.json'), 'x');
  symlinkSync(join(d, 'real.json'), join(e, 'latest.json')); writeFileSync(join(e, 'latest.json.minisig'), 's');
  assert.equal(sh(['write', 'stable', e], env).status, 1);
  void put;
});
