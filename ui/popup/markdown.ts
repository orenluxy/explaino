// Tiny safe markdown subset for model output: paragraphs, bullet/numbered lists, fenced code,
// **bold**, *italic*, `inline code`, [label](https://url) and bare http(s) URLs, quoted spans.
// Output is an AST only. render.ts builds DOM with createElement/createTextNode: no HTML parsing,
// no innerHTML, no {@html}. Anything outside the subset stays literal text.
// Worst-case guard: every parse has a work budget (8 units per input char + 20k). When it runs out the rest of
// the text is kept as plain text, so hostile input (1 MB of `“ ` or `[a](`) stays linear.

export type Inline =
  | { t: "text"; v: string }
  | { t: "strong"; c: Inline[] }
  | { t: "em"; c: Inline[] }
  | { t: "code"; v: string }
  | { t: "quote"; open: string; close: string; c: Inline[] }
  | { t: "link"; label: string; url: string };

export type Block =
  | { t: "p"; c: Inline[] }
  | { t: "ul"; items: Inline[][] }
  | { t: "ol"; items: Inline[][] }
  | { t: "pre"; v: string };

/** Only http(s) may ever become a clickable link. javascript:, data:, file: etc. stay inert text. */
export function safeUrl(u: string): string | null {
  try {
    const p = new URL(u);
    return p.protocol === "https:" || p.protocol === "http:" ? p.href : null;
  } catch {
    return null;
  }
}

interface Budget { left: number; nodes: number; links: number }
const budgetFor = (len: number): Budget => ({ left: 20_000 + 8 * len, nodes: 0, links: 0 });

/** Same value as MAX_TURN_CHARS in state.ts: nothing longer is ever parsed or put in the DOM. */
export const MAX_PARSE_CHARS = 200_000;
export const MAX_BLOCKS = 3000;
export const MAX_NODES = 10_000;
/** A link is a button with three children and a click handler: far heavier than a text node. Past this they stay text. */
export const MAX_LINKS = 300;

/** Bidi embeddings/overrides/isolates and the Arabic letter mark: never shown in plain text. U+200E/200F stay. */
const PLAIN_BIDI = /[\u202A-\u202E\u2066-\u2069\u061C]/g;
/** Everything that could hide where a link goes. A link TARGET with one of these is not a link. */
const TARGET_HIDDEN = /[\u202A-\u202E\u2066-\u2069\u200B-\u200F\u2060\uFEFF\u061C]/;
const TARGET_HIDDEN_G = new RegExp(TARGET_HIDDEN.source, "g");
/** Show the hidden character as text instead of rewriting the string behind it. */
/** Bidi controls inside code stay in the string but are made visible, so code is never reordered silently. */
export function visibleBidi(s: string): string {
  return s.replace(PLAIN_BIDI, (ch) => `[U+${ch.charCodeAt(0).toString(16).toUpperCase().padStart(4, "0")}]`);
}

/** Cut to at most n UTF-16 units without leaving half of a surrogate pair at the end. */
export function safeCut(s: string, n: number): string {
  if (s.length <= n) return s;
  const r = s.slice(0, n);
  const c = r.charCodeAt(r.length - 1);
  return c >= 0xd800 && c <= 0xdbff ? r.slice(0, -1) : r;
}

const EDGE_HIDDEN = new RegExp(`^(?:${TARGET_HIDDEN.source})+|(?:${TARGET_HIDDEN.source})+$`, "g");
/** Format marks (RLM, LRM, ZWSP, bidi) at the EDGES of a URL are typesetting around it, not part of it. */
export function trimEdgeMarks(u: string): string {
  return u.replace(EDGE_HIDDEN, "");
}

export function visibleEscapes(s: string): string {
  return s.replace(TARGET_HIDDEN_G, (ch) => `[U+${ch.charCodeAt(0).toString(16).toUpperCase().padStart(4, "0")}]`);
}

const QUOTE_PAIRS: Record<string, string> = { "“": "”", "«": "»", "„": "”", '"': '"' };
const MD_LINK = /\[([^\]\n]{1,200})\]\(((?:[^()\s]|\([^()\s]*\)){1,2000})\)/y;
const BARE_URL = /https?:\/\/[^\s<>"'`]{1,2000}/iy;
const TRAIL = new Set([".", ",", ";", ":", "!", "?", "’", "”", "»", "…", "'", '"']);

function isWordChar(ch: string | undefined): boolean {
  return ch !== undefined && /[\p{L}\p{N}]/u.test(ch);
}

/** Cut sentence punctuation and UNBALANCED closing brackets off the end of a bare URL; balanced ones stay. */
export function trimBareUrl(u: string): string {
  let end = u.length;
  let po = 0, pc = 0, bo = 0, bc = 0;
  for (const ch of u) {
    if (ch === "(") po++;
    else if (ch === ")") pc++;
    else if (ch === "[") bo++;
    else if (ch === "]") bc++;
  }
  while (end > 0) {
    const ch = u[end - 1] as string;
    if (TRAIL.has(ch)) end--;
    else if (ch === ")" && pc > po) { pc--; end--; }
    else if (ch === "]" && bc > bo) { bc--; end--; }
    else break;
  }
  return u.slice(0, end);
}

function inline(s: string, b: Budget): Inline[] {
  const out: Inline[] = [];
  let buf = "";
  const flush = () => {
    if (buf) out.push({ t: "text", v: buf.replace(PLAIN_BIDI, "") });
    buf = "";
  };
  let i = 0;
  while (i < s.length) {
    b.left -= 1;
    if (b.nodes + out.length > MAX_NODES) b.left = 0; // too many nodes: the rest stays plain text
    if (b.left <= 0) { buf += s.slice(i); break; } // budget gone: the rest is plain text
    const c = s[i] as string;
    if (c === "`") {
      const j = s.indexOf("`", i + 1);
      b.left -= (j < 0 ? s.length : j) - i;
      if (j > i + 1) {
        flush();
        out.push({ t: "code", v: visibleBidi(s.slice(i + 1, j)) });
        i = j + 1;
        continue;
      }
    }
    if (c === "*" && s[i + 1] === "*") {
      const j = s.indexOf("**", i + 2);
      b.left -= (j < 0 ? s.length : j) - i;
      if (j > i + 2) {
        flush();
        out.push({ t: "strong", c: inline(s.slice(i + 2, j), b) });
        i = j + 2;
        continue;
      }
    }
    if (c === "*" && s[i + 1] !== undefined && s[i + 1] !== " " && s[i + 1] !== "*") {
      const j = s.indexOf("*", i + 1);
      b.left -= (j < 0 ? s.length : j) - i;
      if (j > i + 1 && s[j - 1] !== " " && s[j + 1] !== "*") {
        flush();
        out.push({ t: "em", c: inline(s.slice(i + 1, j), b) });
        i = j + 1;
        continue;
      }
    }
    if (c === "[") {
      b.left -= 20;
      MD_LINK.lastIndex = i;
      const m = MD_LINK.exec(s);
      if (m) {
        flush();
        if (b.links >= MAX_LINKS) {
          out.push({ t: "text", v: visibleEscapes(m[0]) }); // enough links: no more URL parsing, the source stays text
        } else {
          const target = trimEdgeMarks(m[2] as string); // only hidden characters INSIDE the URL make it text
          const url = TARGET_HIDDEN.test(target) ? null : safeUrl(target);
          if (url) { b.links++; out.push({ t: "link", label: m[1] as string, url }); }
          else out.push({ t: "text", v: visibleEscapes(m[0]) }); // javascript:, hidden characters: the whole source stays text
        }
        i += m[0].length;
        continue;
      }
    }
    if ((c === "h" || c === "H") && !isWordChar(s[i - 1])) {
      BARE_URL.lastIndex = i;
      const m = BARE_URL.exec(s);
      if (m) {
        b.left -= 6 * m[0].length; // every attempt pays for the characters it looked at (regex, trim, URL parse)
        let url = trimBareUrl(trimEdgeMarks(m[0]));
        for (let k = 0; k < 4 && trimEdgeMarks(url) !== url; k++) url = trimBareUrl(trimEdgeMarks(url));
        if (TARGET_HIDDEN.test(url)) {
          flush();
          out.push({ t: "text", v: visibleEscapes(url) });
          i += url.length;
          continue;
        }
        const safe = b.links >= MAX_LINKS ? null : safeUrl(url);
        if (safe) {
          b.links++;
          flush();
          out.push({ t: "link", label: url, url: safe });
          i += url.length;
          continue;
        }
      }
    }
    const close = QUOTE_PAIRS[c];
    if (close !== undefined && (c !== '"' || i === 0 || /[\s(]/.test(s[i - 1] as string))) {
      let j = i + 1;
      let found = -1;
      while (j < s.length && j - i <= 300) {
        b.left -= 1;
        const ch = s[j] as string;
        if (ch === "\n") break;
        if (ch === close || (c === "„" && ch === "“")) {
          const after = s[j + 1];
          if (c !== '"' || after === undefined || /[\s.,;:!?)\]]/.test(after)) {
            found = j;
            break;
          }
        }
        j++;
      }
      if (found > i + 1) {
        flush();
        out.push({ t: "quote", open: c, close: s[found] as string, c: inline(s.slice(i + 1, found), b) });
        i = found + 1;
        continue;
      }
    }
    buf += c;
    i++;
  }
  flush();
  b.nodes += out.length;
  return out;
}

export function parseInline(s: string): Inline[] {
  return inline(s, budgetFor(s.length));
}

const UL = /^\s*[-*•]\s+(.*)$/;
const OL = /^\s*\d{1,3}[.)]\s+(.*)$/;
const HEADING = /^\s{0,3}#{1,6}\s+(.*)$/;

/**
 * `final` = the text will not grow any more. While it is still streaming (`false`), a URL that touches the end of
 * the text may be cut in the middle of its host, so it stays plain text until the turn is final. A complete
 * markdown link `[l](url)` at the end is kept as a link.
 */
export function parseMarkdown(text: string, final = true): Block[] {
  if (final) return parseAll(text);
  const cutAt = text.length > MAX_PARSE_CHARS ? safeCut(text, MAX_PARSE_CHARS).length : text.length;
  let ws = cutAt - 1;
  while (ws >= 0 && !/\s/.test(text[ws] as string)) ws--;
  const tokenStart = ws + 1;
  const token = text.slice(tokenStart, cutAt);
  const at = token.search(/https?:\/\//i);
  if (at < 0) return parseAll(text);
  const urlStart = tokenStart + at;
  if (token.endsWith(")") && text.slice(urlStart - 2, urlStart) === "](") return parseAll(text); // complete [l](url)
  const blocks = parseAll(text.slice(0, urlStart));
  const tail = text.slice(urlStart, cutAt).replace(PLAIN_BIDI, "");
  const node: Inline = { t: "text", v: tail };
  const last = blocks[blocks.length - 1];
  if (last?.t === "p") last.c.push(node);
  else if ((last?.t === "ul" || last?.t === "ol") && last.items.length) last.items[last.items.length - 1]?.push(node);
  else blocks.push({ t: "p", c: [node] });
  return blocks;
}

function parseAll(text: string): Block[] {
  if (text.length > MAX_PARSE_CHARS) text = safeCut(text, MAX_PARSE_CHARS);
  const b = budgetFor(text.length);
  const lines = text.replace(/\r\n?/g, "\n").split("\n");
  const blocks: Block[] = [];
  let para: string[] = [];
  const flushPara = () => {
    if (para.length) blocks.push({ t: "p", c: inline(para.join("\n"), b) });
    para = [];
  };
  let i = 0;
  while (i < lines.length) {
    if (blocks.length >= MAX_BLOCKS || b.nodes > MAX_NODES) {
      // too much structure: the rest is ONE plain paragraph, so the DOM stays small
      flushPara();
      blocks.push({ t: "p", c: [{ t: "text", v: lines.slice(i).join("\n").replace(PLAIN_BIDI, "") }] });
      return blocks;
    }
    const line = lines[i] as string;
    if (/^\s*```/.test(line)) {
      flushPara();
      const body: string[] = [];
      i++;
      while (i < lines.length && !/^\s*```/.test(lines[i] as string)) body.push(lines[i++] as string);
      i++; // closing fence (or end of a still-streaming block)
      blocks.push({ t: "pre", v: visibleBidi(body.join("\n")) });
      b.nodes++;
      continue;
    }
    if (line.trim() === "") {
      flushPara();
      i++;
      continue;
    }
    const h = HEADING.exec(line);
    if (h) {
      flushPara();
      blocks.push({ t: "p", c: [{ t: "strong", c: inline(h[1] as string, b) }] });
      i++;
      continue;
    }
    const ul = UL.exec(line);
    const ol = ul ? null : OL.exec(line);
    if (ul || ol) {
      flushPara();
      const re = ul ? UL : OL;
      const items: Inline[][] = [];
      while (i < lines.length) {
        const m = re.exec(lines[i] as string);
        if (!m) break;
        items.push(inline(m[1] as string, b));
        b.nodes++;
        i++;
        if (b.nodes > MAX_NODES) break;
      }
      blocks.push(ul ? { t: "ul", items } : { t: "ol", items });
      continue;
    }
    para.push(line);
    i++;
  }
  flushPara();
  return blocks;
}
