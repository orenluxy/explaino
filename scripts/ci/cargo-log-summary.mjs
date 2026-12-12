#!/usr/bin/env node
// Turns a cargo log (check/test) into GitHub annotations + a short step summary, so a first-compile
// failure of src-tauri is readable without scrolling 5000 lines. Usage: node cargo-log-summary.mjs <logfile> <title>
import { readFileSync, appendFileSync } from 'node:fs';
const [file, title = 'cargo'] = process.argv.slice(2);
const lines = readFileSync(file, 'utf8').split(/\r?\n/);
const out = [];
for (let i = 0; i < lines.length; i++) {
  const m = /^(error(?:\[E\d+\])?|warning: unused): (.+)$/.exec(lines[i]);
  if (m && !/^error: aborting|^error: could not compile/.test(lines[i])) {
    const loc = /^\s*--> (.+?):(\d+):(\d+)/.exec(lines[i + 1] || '');
    out.push({ msg: m[2], file: loc && loc[1].replace(/\\/g, '/'), line: loc && loc[2] });
    continue;
  }
  const t = /^test (.+) \.\.\. FAILED$/.exec(lines[i]);
  if (t) out.push({ msg: `test failed: ${t[1]}` });
  const c = /^error: could not compile `([^`]+)`/.exec(lines[i]);
  if (c) out.push({ msg: `could not compile crate ${c[1]}` });
}
const seen = new Set();
const uniq = out.filter(o => { const k = JSON.stringify(o); if (seen.has(k)) return false; seen.add(k); return true; });
for (const o of uniq.slice(0, 40)) {
  const at = o.file ? `file=${o.file},line=${o.line},` : '';
  console.log(`::error ${at}title=${title}::${o.msg}`);
}
const md = [`### ${title}: ${uniq.length} problem(s)`, ''].concat(
  uniq.slice(0, 40).map(o => `- ${o.file ? '`' + o.file + ':' + o.line + '` ' : ''}${o.msg}`));
if (uniq.length === 0) md.push('No error lines parsed; open the full log above (last 60 lines printed).', '', '```', ...lines.slice(-60), '```');
if (process.env.GITHUB_STEP_SUMMARY) appendFileSync(process.env.GITHUB_STEP_SUMMARY, md.join('\n') + '\n');
else console.log(md.join('\n'));
