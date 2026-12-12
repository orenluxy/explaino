// node --test scripts/ci/scan-secrets.test.mjs
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { mkdtempSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { main } from './scan-secrets.mjs';

const quiet = (f) => { const l = console.log, e = console.error; console.log = console.error = () => {}; try { return f(); } finally { console.log = l; console.error = e; } };
const KEY = 'untrusted comment: minisign encrypted secret key\nRWRTY0IyZfakefakefakefakefakefakefakefakefakefakefakefakefake0123456789\n';

test('clean file passes, planted password / key line / key shape fail', () => {
  const d = mkdtempSync(join(tmpdir(), 'ss-'));
  const f = join(d, 'log.txt');
  const env = { MINISIGN_PASSWORD: 'correct-horse-battery', MINISIGN_KEY: KEY };
  writeFileSync(f, 'build ok\nsigned file x\n');
  assert.equal(quiet(() => main([d], env)), 0);
  writeFileSync(f, 'debug: pw=correct-horse-battery\n');
  assert.equal(quiet(() => main([d], env)), 1);
  writeFileSync(f, Buffer.from('correct-horse-battery').toString('base64'));
  assert.equal(quiet(() => main([d], env)), 1);
  writeFileSync(f, 'x\n' + KEY.split('\n')[1] + '\n');
  assert.equal(quiet(() => main([d], env)), 1);
  writeFileSync(f, KEY);
  assert.equal(quiet(() => main([d], {})), 1); // shape patterns bite with no secret known
  assert.equal(quiet(() => main([join(d, 'nope')], env)), 2);
});
