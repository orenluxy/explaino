#!/usr/bin/env node
// Supply-chain gate (PLAN section 4 item 9): every third-party `uses:` must be a full 40-hex commit SHA.
// No dependencies. Usage: node scripts/ci/check-pins.mjs [dir ...]   (default: .github/workflows .github/actions)
// Exit 0 = all pinned, 1 = at least one violation (or PIN_ME placeholder, or an unclassifiable uses line), 2 = no workflow files found.
// Arguments may be directories or single files.
import { readdirSync, readFileSync, statSync, existsSync } from 'node:fs';
import { join } from 'node:path';

const dirs = process.argv.slice(2);
if (dirs.length === 0) dirs.push('.github/workflows', '.github/actions');

function* walk(dir) {
  if (!existsSync(dir)) return;
  if (statSync(dir).isFile()) { yield dir; return; }
  for (const name of readdirSync(dir).sort()) {
    const p = join(dir, name);
    if (statSync(p).isDirectory()) yield* walk(p);
    else if (/\.ya?ml$/i.test(name)) yield p;
  }
}

// Any key-like `uses` (block, flow `{uses: x}`, quoted `"uses":`, spaced `uses :`) is inspected.
const KEYLIKE = /(?:^|[\s{,\[-])["']?uses["']?\s*:/;
const VALUE = /(?:^|[\s{,\[-])["']?uses["']?\s*:\s*(['"]?)([^\s'",}\]#]+)\1/;
const SHA_REF = /^[A-Za-z0-9_.-]+\/[A-Za-z0-9_.-]+(?:\/[^@\s]+)?@[0-9a-f]{40}$/;
const DOCKER_DIGEST = /^docker:\/\/\S+@sha256:[0-9a-f]{64}$/;

let files = 0, checked = 0, bad = 0, noTag = 0;
for (const dir of dirs) {
  for (const file of walk(dir)) {
    files++;
    readFileSync(file, 'utf8').split(/\r?\n/).forEach((line, i) => {
      const hash = line.indexOf('#');
      const code = hash >= 0 ? line.slice(0, hash) : line;
      const comment = hash >= 0 ? line.slice(hash) : '';
      if (!KEYLIKE.test(code)) return;
      const m = VALUE.exec(code);
      if (!m) {
        bad++;
        console.log(`FAIL ${file}:${i + 1}  cannot classify this uses line: ${line.trim()}`);
        if (process.env.GITHUB_ACTIONS) console.log(`::error file=${file},line=${i + 1}::cannot classify uses line`);
        return;
      }
      const ref = m[2];
      if (ref.startsWith('./')) return; // local action or reusable workflow in this repo
      checked++;
      let why = null;
      if (/PIN_ME/.test(ref)) why = 'placeholder PIN_ME: resolve the commit SHA of the tag and replace it';
      else if (!(SHA_REF.test(ref) || DOCKER_DIGEST.test(ref))) why = 'not pinned by a full 40-hex commit SHA';
      if (why) {
        bad++;
        console.log(`FAIL ${file}:${i + 1}  ${ref}  (${why})`);
        if (process.env.GITHUB_ACTIONS) console.log(`::error file=${file},line=${i + 1}::${ref}: ${why}`);
      } else if (!/#\s*v?\d/.test(comment)) {
        noTag++;
        console.log(`note ${file}:${i + 1}  ${ref}  (no trailing "# vX.Y.Z" tag comment)`);
      }
    });
  }
}
if (files === 0) { console.log(`check-pins: no workflow files found in: ${dirs.join(', ')}`); process.exit(2); }
console.log(`check-pins: ${files} workflow file(s), ${checked} external uses, ${bad} violation(s), ${noTag} missing tag comment(s)`);
process.exit(bad ? 1 : 0);
