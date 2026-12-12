// Chromium DOM check for the mini menu (docs/UI-BUILD.md "DOM check").
// Usage: npm run build && node ui/menu/test/dom-check.mjs
// Serves dist/ui over http on a free port, asks headless Chromium for the rendered DOM, and asserts the menu.
import { createServer } from "node:http";
import { readFile } from "node:fs/promises";
import { spawn } from "node:child_process";
import { extname, join, normalize, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const root = resolve(fileURLToPath(new URL("../../../dist/ui", import.meta.url)));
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
      "--window-size=360,260", "--dump-dom", url,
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
  const he = await dump(`http://127.0.0.1:${port}/menu/index.html?mock=1&lang=he`);
  check("hebrew: html lang/dir", /<html[^>]*lang="he"[^>]*dir="rtl"|<html[^>]*dir="rtl"[^>]*lang="he"/.test(he));
  check("hebrew: title", he.includes("<title>תפריט קטן</title>"));
  check("hebrew: five menu items", (he.match(/role="menuitem"/g) ?? []).length === 5);
  check("hebrew: mark-region entry", he.includes('data-action="mark_region"') && he.includes("סמן אזור"));
  check("hebrew: exactly one tab stop", (he.match(/tabindex="0"/g) ?? []).length === 1);
  check("hebrew: glass surface", /class="glass"/.test(he));
  check("hebrew: mock marker", he.includes('data-mock="1"'));
  check("no inline style attribute", !/\sstyle=/.test(he));
  check("no inline script", !/<script(?![^>]*src=)[^>]*>/.test(he));

  const en = await dump(`http://127.0.0.1:${port}/menu/index.html?mock=1&lang=en`);
  check("english: html lang/dir", /<html[^>]*lang="en"[^>]*dir="ltr"|<html[^>]*dir="ltr"[^>]*lang="en"/.test(en));
  check("english: Mark a region label", en.includes("Mark a region"));
} catch (e) {
  check("chromium ran", false, String(e.message ?? e));
} finally {
  server.close();
}

const failed = checks.filter((c) => !c.ok).length;
console.log(`${checks.length - failed}/${checks.length} checks passed`);
process.exitCode = failed ? 1 : 0;
