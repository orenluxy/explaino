// Chromium DOM check for the self-test screen (docs/UI-BUILD.md "DOM check").
// Usage: node ui/selftest/test/dom-check.mjs
// Serves dist/ui over http on a free port, asks headless Chromium for the rendered DOM, and asserts the screen.
import { createServer } from "node:http";
import { readFile } from "node:fs/promises";
import { spawn, execFileSync } from "node:child_process";
import { extname, join, normalize, resolve } from "node:path";
import { fileURLToPath } from "node:url";

// ?mock=1 works only in a `vite build --mode development` build. Build that variant into dist/ui-mock and serve it.
const repo = resolve(fileURLToPath(new URL("../../..", import.meta.url)));
const root = resolve(repo, "dist", "ui-mock");
execFileSync(resolve(repo, "node_modules", ".bin", "vite"), ["build", "--mode", "development", "--outDir", "../dist/ui-mock", "--logLevel", "warn"], {
  cwd: repo, stdio: "inherit", env: { ...process.env, NODE_ENV: "development" },
});
const chromium = process.env.CHROMIUM ?? "/usr/bin/chromium-browser";
const types = { ".html": "text/html", ".js": "text/javascript", ".css": "text/css", ".json": "application/json", ".svg": "image/svg+xml" };

const server = createServer(async (req, res) => {
  const path = decodeURIComponent(new URL(req.url ?? "/", "http://x").pathname);
  const file = normalize(join(root, path.endsWith("/") ? path + "index.html" : path));
  if (!file.startsWith(root)) { res.writeHead(403).end(); return; }
  try {
    const body = await readFile(file);
    res.writeHead(200, { "content-type": types[extname(file)] ?? "application/octet-stream" }).end(body);
  } catch {
    res.writeHead(404).end();
  }
});

await new Promise((ok) => server.listen(0, "127.0.0.1", ok));
const port = server.address().port;

function dump(url) {
  return new Promise((ok, fail) => {
    const child = spawn(chromium, [
      "--headless", "--no-sandbox", "--disable-gpu", "--virtual-time-budget=3000",
      "--window-size=520,760", "--dump-dom", url,
    ]);
    let out = "";
    let err = "";
    child.stdout.on("data", (d) => (out += d));
    child.stderr.on("data", (d) => (err += d));
    child.on("error", fail);
    child.on("close", (code) => (code === 0 ? ok(out) : fail(new Error(`chromium exit ${code}: ${err.slice(-400)}`))));
  });
}

const checks = [];
function check(name, ok, detail = "") {
  checks.push({ name, ok });
  console.log(`${ok ? "PASS" : "FAIL"} ${name}${detail ? ` (${detail})` : ""}`);
}

try {
  const he = await dump(`http://127.0.0.1:${port}/selftest/index.html?mock=1&lang=he`);
  check("hebrew: html lang/dir", /<html[^>]*lang="he"[^>]*dir="rtl"|<html[^>]*dir="rtl"[^>]*lang="he"/.test(he));
  check("hebrew: title", he.includes("<title>בדיקה עצמית</title>"));
  check("hebrew: finished state", he.includes('data-phase="done"'));
  check("hebrew: eleven check rows", (he.match(/class="row"/g) ?? []).length === 11 || (he.match(/<li[^>]*class="[^"]*row/g) ?? []).length === 11);
  check("hebrew: unknown row is labelled not-verified", /data-status="unknown"[\s\S]*?לא אומת/.test(he));
  check("hebrew: summary line", he.includes("10 תקין, 0 נכשל, 1 לא אומת"));
  check("hebrew: raw report box present (textarea value is a property, not in the dump)", he.includes("id=\"raw\"") && he.includes("readonly"));
  check("hebrew: copy button enabled", /id="copy"(?![^>]*disabled)/.test(he));
  check("hebrew: mock marker", he.includes('data-mock="1"'));
  check("no inline style attribute", !/\sstyle=/.test(he));
  check("no inline script", !/<script(?![^>]*src=)[^>]*>/.test(he));

  const en = await dump(`http://127.0.0.1:${port}/selftest/index.html?mock=1&lang=en`);
  check("english: html lang/dir", /<html[^>]*lang="en"[^>]*dir="ltr"|<html[^>]*dir="ltr"[^>]*lang="en"/.test(en));
  check("english: summary line", en.includes("10 ok, 0 failed, 1 not verified"));
  check("english: label", en.includes("Smart App Control") && en.includes("Copy report"));

  const noMock = await dump(`http://127.0.0.1:${port}/selftest/index.html?lang=en`);
  check("no mock + no backend: error state, no report", noMock.includes('data-phase="error"') && !noMock.includes("self-test report v1"));
} catch (e) {
  check("chromium ran", false, String(e.message ?? e));
} finally {
  server.close();
}

const failed = checks.filter((c) => !c.ok).length;
console.log(`${checks.length - failed}/${checks.length} checks passed`);
process.exitCode = failed ? 1 : 0;
