// Regenerates netguard/fixtures/*.json (negative fixtures) from declaration.json.
// Run: node netguard/make-fixtures.mjs   (fixtures are committed; this keeps them honest)
import { readFileSync, writeFileSync, mkdirSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const base = () => JSON.parse(readFileSync(resolve(here, "declaration.json"), "utf8"));
const out = resolve(here, "fixtures");
mkdirSync(out, { recursive: true });
const cases = {
  "bad-missing-purpose": (d) => { delete d.entries[0].purpose; },
  "bad-empty-english": (d) => { d.entries[0].purpose.en = " "; },
  "bad-duplicate-host": (d) => { d.entries[1].host = d.entries[0].host; },
  "bad-duplicate-id": (d) => { d.entries[1].id = d.entries[0].id; },
  "bad-wildcard-no-rule": (d) => { d.entries[3].host = "*.deepseek.com"; },
  "bad-missing-provider-entry": (d) => { d.entries = d.entries.filter((e) => e.provider !== "deepseek"); },
  "bad-unknown-field": (d) => { d.entries[0].surprise = true; },
  "bad-http-host": (d) => { d.entries[1].scheme = "http"; },
  "bad-localhost": (d) => { d.entries[1].host = "localhost"; },
};
for (const [name, mutate] of Object.entries(cases)) {
  const d = base();
  mutate(d);
  writeFileSync(resolve(out, name + ".json"), JSON.stringify(d, null, 2) + "\n");
}
console.log(`wrote ${Object.keys(cases).length} fixtures`);
