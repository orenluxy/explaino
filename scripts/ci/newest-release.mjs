#!/usr/bin/env node
// Replay guard for the weekly re-sign (docs/UPDATE-KEYS.md section 6a): the live manifest must not be OLDER than the newest published
// GitHub Release of its channel. Otherwise someone put an old (validly signed) manifest back on gh-pages, and re-signing it would make
// it fresh again.
// Usage: node scripts/ci/newest-release.mjs <releases.json> <stable|beta> <live version>
//   releases.json = output of `gh api repos/<owner>/<repo>/releases --paginate --slurp` flattened or a plain array.
// A tag vX.Y.Z[-pre] belongs to beta when it has a pre-release part, else to stable (same rule as release.yml). Drafts are ignored.
// Exit 0 ok (no releases at all is ok), 1 live is older than the newest release, 2 usage.
import { readFileSync } from 'node:fs';
import { pathToFileURL } from 'node:url';
import { compareVersions } from '../make-manifest.mjs';

export function newestVersion(releases, channel) {
  const flat = releases.flat(Infinity);
  let best = null;
  for (const r of flat) {
    if (!r || r.draft) continue;
    const m = /^v(\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?)$/.exec(String(r.tag_name ?? ''));
    if (!m) continue;
    const v = m[1];
    if ((v.includes('-') ? 'beta' : 'stable') !== channel) continue;
    if (best === null || compareVersions(v, best) > 0) best = v;
  }
  return best;
}

export function main(argv) {
  const [file, channel, live] = argv;
  if (!file || !['stable', 'beta'].includes(channel) || !live) { console.error('usage: newest-release.mjs <releases.json> stable|beta <live version>'); return 2; }
  const best = newestVersion(JSON.parse(readFileSync(file, 'utf8')), channel);
  if (best !== null && compareVersions(live, best) < 0) {
    console.error(`REFUSED: live ${channel} manifest is version ${live}, but release v${best} exists: a replayed old manifest? not re-signing`);
    return 1;
  }
  console.log(`newest ${channel} release: ${best ?? 'none'}; live manifest: ${live}: ok`);
  return 0;
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? '').href) process.exit(main(process.argv.slice(2)));
