// node --test scripts/ci/newest-release.test.mjs
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { mkdtempSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { newestVersion, main } from './newest-release.mjs';

const rel = (tag, draft = false) => ({ tag_name: tag, draft });
const all = [rel('v1.0.0'), rel('v1.1.0'), rel('v2.0.0', true), rel('v1.2.0-beta.1'), rel('v1.2.0-beta.3'), rel('nightly'), rel('v1.10.0-rc.1')];

test('newest version per channel; drafts and foreign tags ignored; nested pages flattened', () => {
  assert.equal(newestVersion(all, 'stable'), '1.1.0');
  assert.equal(newestVersion(all, 'beta'), '1.10.0-rc.1');
  assert.equal(newestVersion([all.slice(0, 2), all.slice(2)], 'stable'), '1.1.0');
  assert.equal(newestVersion([], 'stable'), null);
});

test('CLI: older live manifest is refused, equal or newer is fine, no releases is fine', () => {
  const f = join(mkdtempSync(join(tmpdir(), 'nr-')), 'r.json');
  const q = (fn) => { const e = console.error, l = console.log; console.error = console.log = () => {}; try { return fn(); } finally { console.error = e; console.log = l; } };
  writeFileSync(f, JSON.stringify(all));
  assert.equal(q(() => main([f, 'stable', '1.0.0'])), 1);
  assert.equal(q(() => main([f, 'stable', '1.1.0'])), 0);
  assert.equal(q(() => main([f, 'stable', '1.2.0'])), 0);
  assert.equal(q(() => main([f, 'beta', '1.2.0-beta.3'])), 1);
  writeFileSync(f, '[]');
  assert.equal(q(() => main([f, 'beta', '0.0.1'])), 0);
  assert.equal(q(() => main([f])), 2);
});
