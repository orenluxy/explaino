#!/usr/bin/env node
// WCAG contrast gate for ui/theme/theme.css (PLAN 20.3). No dependencies.
// For light and dark (and the system-dark copy): every text token over every glass fill (full,
// reduced, solid; with and without the top specular), composited by alpha over each worst-case
// backdrop (white, black, mid-grey, and a set of busy-image colours). Needs ratio >= 4.5.
// Usage: node ui/theme/test/contrast.mjs [path/to/theme.css]      exit 1 on any failure.
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const MIN = 4.5;
const here = dirname(fileURLToPath(import.meta.url));
const cssPath = process.argv[2] ?? join(here, "..", "theme.css");
const css = readFileSync(cssPath, "utf8").replace(/\/\*[\s\S]*?\*\//g, "");

// ---- parse token blocks ----
function block(selectorRe, label) {
  const m = css.match(new RegExp(selectorRe + "\\s*\\{([^}]*)\\}"));
  if (!m) throw new Error(`token block not found: ${label}`);
  const tokens = {};
  for (const d of m[1].matchAll(/--([a-z0-9-]+)\s*:\s*([^;]+);/g)) tokens[d[1]] = d[2].trim();
  return tokens;
}
const light = block(String.raw`:root,\s*:root\[data-theme="light"\]`, "light");
const dark = block(String.raw`:root\[data-theme="dark"\]`, "dark");
const sysDark = block(String.raw`:root:not\(\[data-theme="light"\]\):not\(\[data-theme="dark"\]\)`, "system-dark");

const problems = [];
for (const k of new Set([...Object.keys(dark), ...Object.keys(sysDark)])) {
  if (dark[k] !== sysDark[k]) problems.push(`system-dark block differs from dark block at --${k}: "${sysDark[k]}" vs "${dark[k]}"`);
}

// ---- colour maths ----
function parseColor(s) {
  s = s.trim();
  let m = s.match(/^#([0-9a-f]{3}|[0-9a-f]{6})$/i);
  if (m) {
    let h = m[1];
    if (h.length === 3) h = [...h].map((c) => c + c).join("");
    return { r: parseInt(h.slice(0, 2), 16), g: parseInt(h.slice(2, 4), 16), b: parseInt(h.slice(4, 6), 16), a: 1 };
  }
  m = s.match(/^rgba?\(\s*([\d.]+)\s*,\s*([\d.]+)\s*,\s*([\d.]+)\s*(?:,\s*([\d.]+)\s*)?\)$/i);
  if (m) return { r: +m[1], g: +m[2], b: +m[3], a: m[4] === undefined ? 1 : +m[4] };
  if (s === "transparent") return { r: 0, g: 0, b: 0, a: 0 };
  throw new Error(`cannot parse colour "${s}"`);
}
const over = (top, bottom) => { // alpha-composite top over an opaque bottom
  const a = top.a;
  return { r: top.r * a + bottom.r * (1 - a), g: top.g * a + bottom.g * (1 - a), b: top.b * a + bottom.b * (1 - a), a: 1 };
};
const lin = (c) => { c /= 255; return c <= 0.03928 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4; };
const lum = (c) => 0.2126 * lin(c.r) + 0.7152 * lin(c.g) + 0.0722 * lin(c.b);
const ratio = (a, b) => { const [x, y] = [lum(a), lum(b)].sort((p, q) => q - p); return (x + 0.05) / (y + 0.05); };

// ---- worst-case backdrops (opaque; the blur averages the page behind, so single colours bound it) ----
const BACKDROPS = {
  white: ["#ffffff"],
  black: ["#000000"],
  "mid-grey": ["#808080"],
  busy: ["#ff3b30", "#34c759", "#0a84ff", "#ffd60a", "#bf5af2", "#ff9f0a", "#00e5ff", "#1a1a2e", "#f8f8c0", "#ffffff", "#000000"],
};
const TEXT = ["color-text", "color-text-muted", "color-danger", "color-warning", "color-ok"];

const rows = [];
function check(theme, tokens) {
  const col = (n) => { if (!(n in tokens)) throw new Error(`${theme}: missing --${n}`); return parseColor(tokens[n]); };
  const fills = { "glass-fill": col("glass-fill"), "glass-fill-reduced": col("glass-fill-reduced"), "glass-fill-solid": col("glass-fill-solid") };
  const spec = col("glass-specular");
  for (const [bgName, list] of Object.entries(BACKDROPS)) {
    for (const bgHex of list) {
      const bg = parseColor(bgHex);
      for (const [fillName, fill] of Object.entries(fills)) {
        for (const withSpec of [false, true]) {
          let surface = over(fill, bg);
          if (withSpec) surface = over(spec, surface); // specular at its strongest (top edge)
          for (const t of TEXT) {
            rows.push({ theme, text: t, on: `${fillName}${withSpec ? "+specular" : ""} over ${bgName}${list.length > 1 ? " " + bgHex : ""}`, r: ratio(col(t), surface) });
          }
        }
      }
    }
  }
  // opaque pairs (cards, buttons, chips, inputs sit on solid colours)
  for (const s of ["color-surface", "color-surface-raised"]) {
    for (const t of TEXT) rows.push({ theme, text: t, on: s, r: ratio(col(t), col(s)) });
  }
  rows.push({ theme, text: "color-accent-text", on: "color-accent", r: ratio(col("color-accent-text"), col("color-accent")) });
}
check("light", light);
check("dark", dark);

let fail = 0;
for (const theme of ["light", "dark"]) {
  const mine = rows.filter((x) => x.theme === theme);
  const worst = mine.reduce((p, q) => (q.r < p.r ? q : p));
  const bad = mine.filter((x) => x.r < MIN);
  fail += bad.length;
  console.log(`${theme}: ${mine.length} pairs, worst ${worst.r.toFixed(2)}:1 (--${worst.text} on ${worst.on}), failing ${bad.length}`);
  const seen = new Set();
  for (const b of bad) {
    const key = `${b.text}|${b.on}`;
    if (seen.has(key)) continue;
    seen.add(key);
    if (seen.size <= 12) console.log(`  FAIL ${b.r.toFixed(2)}:1  --${b.text} on ${b.on}`);
  }
}
for (const p of problems) console.log(`  PROBLEM ${p}`);
if (fail || problems.length) {
  console.log(`contrast FAILED (min ${MIN}:1)`);
  process.exit(1);
}
console.log(`contrast OK (all pairs >= ${MIN}:1)`);
