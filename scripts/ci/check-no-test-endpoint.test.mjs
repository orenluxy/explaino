// Unit test of scripts/ci/check-no-test-endpoint.sh: runs it against throwaway trees.
import { test } from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, mkdirSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { spawnSync } from "node:child_process";

const script = join(fileURLToPath(import.meta.url), "..", "check-no-test-endpoint.sh");

function tree(files) {
  const d = mkdtempSync(join(tmpdir(), "nte-"));
  for (const [p, c] of Object.entries(files)) {
    mkdirSync(join(d, p, ".."), { recursive: true });
    writeFileSync(join(d, p), c);
  }
  return d;
}
const run = (args) => spawnSync("bash", [script, ...args], { encoding: "utf8" });

const okManifest = `[features]\ndefault = ["client"]\nstore = []\ntest-endpoint = ["client"]\n`;

test("clean tree passes", () => {
  const d = tree({ "crates/updater/Cargo.toml": okManifest, "src-tauri/Cargo.toml": `[dependencies]\nupdater = { path = "../crates/updater" }\n` });
  const r = run(["--root", d]);
  assert.equal(r.status, 0, r.stdout + r.stderr);
});

test("feature in default list fails", () => {
  const d = tree({ "crates/updater/Cargo.toml": `[features]\ndefault = ["test-endpoint"]\ntest-endpoint = []\n` });
  const r = run(["--root", d]);
  assert.equal(r.status, 1);
  assert.match(r.stdout, /FAIL .*Cargo\.toml:2/);
});

test("multi-line default list fails", () => {
  const d = tree({ "crates/updater/Cargo.toml": `[features]\ndefault = [\n  "store",\n  "test-endpoint",\n]\ntest-endpoint = []\n` });
  assert.equal(run(["--root", d]).status, 1);
});

test("a dependency that switches it on fails", () => {
  const d = tree({
    "crates/updater/Cargo.toml": okManifest,
    "src-tauri/Cargo.toml": `[dependencies]\nupdater = { path = "../crates/updater", features = ["test-endpoint"] }\n`,
  });
  const r = run(["--root", d]);
  assert.equal(r.status, 1);
  assert.match(r.stdout, /src-tauri/);
});

test("a mention in a comment only is fine", () => {
  const d = tree({ "crates/updater/Cargo.toml": `# never put test-endpoint in default\n${okManifest}` });
  assert.equal(run(["--root", d]).status, 0);
});

test("a binary containing the marker fails, a clean one passes", () => {
  const d = tree({ "crates/updater/Cargo.toml": okManifest, "bad.bin": "xx UPDATER_TEST_ENDPOINT xx", "good.bin": "nothing here" });
  assert.equal(run(["--root", d, "--binary", join(d, "bad.bin")]).status, 1);
  assert.equal(run(["--root", d, "--binary", join(d, "good.bin")]).status, 0);
  assert.equal(run(["--root", d, "--binary", join(d, "missing.bin")]).status, 1);
});

// A stub `cargo` first on PATH, to prove step 2 fails closed.
function stubCargo(script) {
  const d = mkdtempSync(join(tmpdir(), "cargo-stub-"));
  writeFileSync(join(d, "cargo"), `#!/usr/bin/env bash\n${script}\n`, { mode: 0o755 });
  return d;
}
const runWith = (stubDir, args) =>
  spawnSync("bash", [script, ...args], { encoding: "utf8", env: { ...process.env, PATH: `${stubDir}:${process.env.PATH}` } });

test("failing cargo tree makes the script FAIL (no fail-open)", () => {
  const d = tree({ "crates/updater/Cargo.toml": okManifest });
  const r = runWith(stubCargo('echo "error: no matching package" >&2; exit 101'), ["--root", d, "--with-cargo"]);
  assert.equal(r.status, 1, r.stdout + r.stderr);
  assert.match(r.stdout, /cargo tree failed/);
});

test("cargo tree showing the feature makes the script FAIL", () => {
  const d = tree({ "crates/updater/Cargo.toml": okManifest });
  const r = runWith(stubCargo('echo \'updater feature "test-endpoint"\''), ["--root", d, "--with-cargo"]);
  assert.equal(r.status, 1, r.stdout + r.stderr);
});

test("cargo tree clean output passes", () => {
  const d = tree({ "crates/updater/Cargo.toml": okManifest });
  const r = runWith(stubCargo('echo \'updater feature "default"\''), ["--root", d, "--with-cargo"]);
  assert.equal(r.status, 0, r.stdout + r.stderr);
});

test("a cargo that is not installed is a FAIL when cargo is required", () => {
  const d = tree({ "crates/updater/Cargo.toml": okManifest });
  const r = spawnSync("/usr/bin/env", ["-i", "PATH=/nonexistent", "/bin/bash", script, "--root", d, "--with-cargo"], { encoding: "utf8" });
  assert.equal(r.status, 1, r.stdout + r.stderr);
  assert.match(r.stdout, /cargo not found/);
});

test("bad usage exits 2", () => {
  assert.equal(run(["--nope"]).status, 2);
});

test("the real repo is clean", () => {
  const r = run([]);
  assert.equal(r.status, 0, r.stdout + r.stderr);
});
