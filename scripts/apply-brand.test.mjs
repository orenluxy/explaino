import { test } from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, mkdirSync, writeFileSync, readFileSync, cpSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { spawnSync } from "node:child_process";
import { validateBrand, render, computeTargets, diffTargets, orphans, loadBrand } from "./apply-brand.mjs";

const good = {
  name: "Testname", display_he: "בדיקה", identifier: "app.testname.desktop", publisher: "TBD", domain: "TBD",
  description_en: "Desc.", description_he: "תיאור.", copyright_holder: "TBD",
};
const repo = join(fileURLToPath(import.meta.url), "../..");

test("valid brand passes", () => assert.deepEqual(validateBrand(good), []));
test("missing key reported", () => {
  const { name, ...rest } = good;
  assert.match(validateBrand(rest).join(), /missing key "name"/);
});
test("unknown key reported", () => assert.match(validateBrand({ ...good, extra: "x" }).join(), /unknown key "extra"/));
test("bad identifier reported", () => {
  for (const id of ["single", "a.b", "App.x.y", "a..b.c", "a.b.c."])
    assert.match(validateBrand({ ...good, identifier: id }).join(), /reverse-DNS/, id);
});
test("TBD only where allowed", () => {
  assert.match(validateBrand({ ...good, name: "TBD" }).join(), /"name" must not be "TBD"/);
  assert.deepEqual(validateBrand({ ...good, domain: "TBD" }), []);
});
test("domain format", () => {
  assert.match(validateBrand({ ...good, domain: "not a domain" }).join(), /hostname/);
  assert.deepEqual(validateBrand({ ...good, domain: "example.com" }), []);
});
test("Hebrew fields need Hebrew; empty and non-string rejected", () => {
  assert.match(validateBrand({ ...good, display_he: "abc" }).join(), /no Hebrew/);
  assert.match(validateBrand({ ...good, name: "  " }).join(), /non-empty/);
  assert.match(validateBrand({ ...good, name: 5 }).join(), /non-empty string/);
  assert.match(validateBrand({ ...good, name: "A{{b" }).join(), /must not contain/);
  assert.match(validateBrand([]).join(), /JSON object/);
});

test("render substitutes and filters", () => {
  assert.equal(render("a {{brand.name}} b {{ brand.name }}", good), "a Testname b Testname");
  assert.equal(render("{{brand.description_en|xml}}", { ...good, description_en: `<a & "b">` }), "&lt;a &amp; &quot;b&quot;&gt;");
  assert.equal(render("{{brand.name|json}}", { ...good, name: 'a"b' }), 'a\\"b');
});
test("render errors are clear", () => {
  assert.throws(() => render("{{brand.nope}}", good, "t.tmpl"), /t\.tmpl: unknown brand key "nope"/);
  assert.throws(() => render("{{brand.name|bad}}", good), /unknown filter "bad"/);
  assert.throws(() => render("{{name}}", good), /malformed tag/);
  assert.throws(() => render("a {{brand.name", good), /unterminated/);
});

function scratch() {
  const d = mkdtempSync(join(tmpdir(), "brand-"));
  for (const p of ["brand", "src-tauri/tauri.conf.json", "ui/shared"]) {
    mkdirSync(join(d, p, ".."), { recursive: true });
  }
  cpSync(join(repo, "brand"), join(d, "brand"), { recursive: true });
  cpSync(join(repo, "src-tauri/tauri.conf.json"), join(d, "src-tauri/tauri.conf.json"));
  return d;
}

test("check/write cycle on a scratch copy", () => {
  const d = scratch();
  writeFileSync(join(d, "brand/brand.json"), JSON.stringify(good));
  const t = computeTargets(d, loadBrand(d));
  assert.ok(diffTargets(d, t).includes("src-tauri/tauri.conf.json"));
  for (const [rel, c] of t) { mkdirSync(join(d, rel, ".."), { recursive: true }); writeFileSync(join(d, rel), c); }
  assert.deepEqual(diffTargets(d, t), []);
  const conf = JSON.parse(readFileSync(join(d, "src-tauri/tauri.conf.json"), "utf8"));
  assert.equal(conf.productName, "Testname");
  assert.equal(conf.identifier, "app.testname.desktop");
  writeFileSync(join(d, "src-tauri/tauri.conf.json"), readFileSync(join(d, "src-tauri/tauri.conf.json"), "utf8").replace("Testname", "Hand"));
  assert.deepEqual(diffTargets(d, t), ["src-tauri/tauri.conf.json"]);
});

test("invalid brand.json makes loadBrand throw with all errors", () => {
  const d = scratch();
  writeFileSync(join(d, "brand/brand.json"), JSON.stringify({ ...good, identifier: "x", domain: "no" }));
  assert.throws(() => loadBrand(d), /identifier[\s\S]*domain/);
});

test("the repo itself is in sync", () => {
  assert.deepEqual(diffTargets(repo, computeTargets(repo, loadBrand(repo))), []);
});

const cli = (args) => spawnSync("node", [join(repo, "scripts/apply-brand.mjs"), ...args], { encoding: "utf8" });
function put(d, brand) { writeFileSync(join(d, "brand/brand.json"), JSON.stringify(brand)); }

test("allow-list patterns follow a rename (check-all.sh uses --patterns)", () => {
  const d = scratch();
  put(d, good);
  const r = cli(["--patterns", "--root", d]);
  assert.equal(r.status, 0);
  assert.deepEqual(r.stdout.trim().split("\n"), ["Testname", "בדיקה"]);
  mkdirSync(join(d, "docs"), { recursive: true });
  writeFileSync(join(d, "docs/unlisted.txt"), "I am TESTNAME here");
  const pats = r.stdout.trim().split("\n").flatMap((p) => ["-e", p]);
  const g = spawnSync("grep", ["-rIl", "-i", "-F", ...pats, d], { encoding: "utf8" });
  assert.match(g.stdout, /unlisted\.txt/);
  assert.match(readFileSync(join(repo, "scripts/check-all.sh"), "utf8"), /apply-brand\.mjs --patterns/);
});

test("CRLF copies do not fail --check (JSON parsed, text normalized)", () => {
  const d = scratch();
  put(d, good);
  const t = computeTargets(d, loadBrand(d));
  for (const [rel, c] of t) { mkdirSync(join(d, rel, ".."), { recursive: true }); writeFileSync(join(d, rel), c.replace(/\n/g, "\r\n")); }
  assert.deepEqual(diffTargets(d, t), []);
  writeFileSync(join(d, "ui/shared/brand.generated.json"), "{ not json");
  assert.deepEqual(diffTargets(d, t), ["ui/shared/brand.generated.json"]);
});

test("CRLF template renders to LF output", () => {
  const d = scratch();
  put(d, good);
  writeFileSync(join(d, "brand/templates/example.txt.tmpl"), "A {{brand.name}}\r\nB\r\n");
  assert.equal(computeTargets(d, loadBrand(d)).get("brand/generated/example.txt"), "A Testname\nB\n");
});

test("name is restricted to a safe set", () => {
  for (const n of ["a/b", "a\\b", "a:b", "a*b", "a?b", 'a"b', "a<b", "a>b", "a|b", "a&b", "a{b", "a}b", "-lead", "a_b"])
    assert.match(validateBrand({ ...good, name: n }).join(), /"name" may contain only/, n);
  for (const n of ["Test name 2.0", "Ab-c", "שלום עולם"]) assert.deepEqual(validateBrand({ ...good, name: n }), [], n);
});

test("unfiltered tag refuses XML/JSON-special values, filters still work", () => {
  for (const v of ["a&b", "a<b", "a>b", 'a"b', "a'b", "a\\b"])
    assert.throws(() => render("{{brand.description_en}}", { ...good, description_en: v }), /XML\/JSON-special/, v);
  assert.equal(render("{{brand.description_en|xml}}", { ...good, description_en: "a&b" }), "a&amp;b");
  assert.equal(render("{{brand.description_en}}", { ...good, description_en: "plain text." }), "plain text.");
});

test("legit JSON template with }} renders", () => {
  assert.equal(render('{"a":{"b":"{{brand.name}}"}}', good), '{"a":{"b":"Testname"}}');
});

test("orphan file in brand/generated/ is reported and fails --check", () => {
  const d = scratch();
  put(d, good);
  const t = computeTargets(d, loadBrand(d));
  for (const [rel, c] of t) { mkdirSync(join(d, rel, ".."), { recursive: true }); writeFileSync(join(d, rel), c); }
  assert.deepEqual(orphans(d, t), []);
  writeFileSync(join(d, "brand/generated/stale.txt"), "x");
  assert.deepEqual(orphans(d, t), ["brand/generated/stale.txt"]);
  const r = cli(["--check", "--root", d]);
  assert.equal(r.status, 1);
  assert.match(r.stderr, /stale\.txt \(orphan/);
  assert.equal(cli(["--write", "--root", d]).status, 0);
  assert.equal(cli(["--check", "--root", d]).status, 0);
});

test("--root without a value prints usage, exit 2, no stack", () => {
  for (const a of [["--check", "--root"], ["--check", "--root", "--write"]]) {
    const r = cli(a);
    assert.equal(r.status, 2, a.join(" "));
    assert.match(r.stderr, /^usage:/);
    assert.doesNotMatch(r.stderr, /at .*\.mjs|Error/);
  }
});
