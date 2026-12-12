// Run: node --test netguard/check-declaration.test.mjs
import { test } from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { readdirSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const script = resolve(here, "check-declaration.mjs");
const run = (...a) => spawnSync(process.execPath, [script, ...a], { encoding: "utf8" });

const expect = {
  "bad-missing-purpose": "purpose missing",
  "bad-empty-english": "purpose.en is empty",
  "bad-duplicate-host": "duplicate host",
  "bad-duplicate-id": "duplicate id",
  "bad-wildcard-no-rule": "wildcard host without a wildcard_rule",
  "bad-missing-provider-entry": 'ProviderId "deepseek"',
  "bad-unknown-field": 'unknown field "surprise"',
  "bad-http-host": "http is allowed only for 127.0.0.1",
  "bad-localhost": "localhost is never declarable",
};

test("real declaration passes and the hash is stable", () => {
  const a = run(), b = run();
  assert.equal(a.status, 0, a.stderr);
  assert.match(a.stdout, /sha256 [0-9a-f]{64}/);
  assert.equal(a.stdout, b.stdout);
});

for (const f of readdirSync(resolve(here, "fixtures")).filter((x) => x.endsWith(".json"))) {
  const name = f.replace(/\.json$/, "");
  test(`negative fixture ${name} fails`, () => {
    assert.ok(expect[name], `no expectation for ${name}`);
    const r = run("--declaration", resolve(here, "fixtures", f));
    assert.equal(r.status, 1, r.stdout);
    assert.ok(r.stderr.includes(expect[name]), `stderr: ${r.stderr}`);
  });
}

test("a contracts file without a provider named in the declaration fails", () => {
  const r = run("--contracts", resolve(here, "fixtures", "contracts-extra-provider.rs"));
  assert.equal(r.status, 1);
  assert.ok(r.stderr.includes('ProviderId "mistral"'), r.stderr);
});

test("a missing contracts enum fails", () => {
  const r = run("--contracts", resolve(here, "fixtures", "contracts-no-enum.rs"));
  assert.equal(r.status, 1);
});
