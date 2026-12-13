// node --test scripts/ci/check-update-hosts.test.mjs
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { hostAllowed } from './check-update-hosts.mjs';

const decl = JSON.parse(readFileSync(new URL('../../netguard/declaration.json', import.meta.url), 'utf8'));

test('the three update hosts are allowed, nothing near them is', () => {
  for (const u of [
    'https://orenluxy.github.io/p',
    'https://github.com/o/r/releases/download/v1.0.0/a.exe',
    'https://release-assets.githubusercontent.com/github-production-release-asset/1/x?sig=y',
  ]) assert.equal(hostAllowed(u, decl), null, u);
  for (const u of [
    'http://github.com/x', 'https://objects.githubusercontent.com/x', 'https://api.github.com/x', 'https://github.com.evil.example/x',
    'https://github.com:8443/x', 'https://u@github.com/x', 'https://TBD-alive-host/x', 'https://other.github.io/x', 'not a url',
  ]) assert.notEqual(hostAllowed(u, decl), null, u);
});

test('a store-only entry does not count for the direct build', () => {
  const d = { entries: [{ host: 'a.example', placeholder: false, channel: 'store' }, { host: '*.w.example', channel: 'direct' }] };
  assert.notEqual(hostAllowed('https://a.example/', d), null);
  assert.equal(hostAllowed('https://x.w.example/', d), null);
  assert.notEqual(hostAllowed('https://x.y.w.example/', d), null);
});
