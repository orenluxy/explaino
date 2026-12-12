// AST -> DOM. Only createElement / createTextNode / setAttribute of fixed names; model text is
// only ever a text node or the `title` of a link button. No innerHTML, no HTML parsing, no <a href>,
// no <img>: links are buttons that call back, so the webview can never navigate.
import type { Block, Inline } from "./markdown";
import { parseMarkdown } from "./markdown";
import { linkInfo, type LinkInfo } from "./links";

export type LinkHandler = (url: string, info: LinkInfo) => void;

/** A text run longer than this is laid out as separate inline-block chunks, so one giant paragraph does not make
 *  one giant line-breaking job; unchanged chunks keep their layout while the answer streams. */
export const CHUNK_AT = 4000;

function textNodes(doc: Document, v: string): Node {
  if (v.length <= CHUNK_AT * 2) return doc.createTextNode(v);
  const f = doc.createDocumentFragment();
  for (let i = 0; i < v.length; ) {
    let end = Math.min(v.length, i + CHUNK_AT);
    const last = v.charCodeAt(end - 1);
    if (end < v.length && last >= 0xd800 && last <= 0xdbff) end--; // never split a surrogate pair
    const span = doc.createElement("span");
    span.className = "chunk";
    span.textContent = v.slice(i, end);
    f.append(span);
    i = end;
  }
  return f;
}

function renderInline(doc: Document, nodes: Inline[], onLink: LinkHandler): Node[] {
  return nodes.map((n): Node => {
    switch (n.t) {
      case "text":
        return textNodes(doc, n.v);
      case "code": {
        const e = doc.createElement("code");
        e.textContent = n.v;
        return e;
      }
      case "strong":
      case "em": {
        const e = doc.createElement(n.t === "strong" ? "strong" : "em");
        e.append(...renderInline(doc, n.c, onLink));
        return e;
      }
      case "quote": {
        // <bdi> keeps a quoted foreign-script span from reordering the surrounding line.
        const f = doc.createDocumentFragment();
        const b = doc.createElement("bdi");
        b.className = "quote";
        b.append(...renderInline(doc, n.c, onLink));
        f.append(doc.createTextNode(n.open), b, doc.createTextNode(n.close));
        return f;
      }
      case "link": {
        // The model's label is untrusted: cleaned label + the REAL host in visible text, full URL in the title.
        const info = linkInfo(n.label, n.url);
        const b = doc.createElement("button");
        b.type = "button";
        b.className = "md-link";
        b.title = n.url;
        const bdi = doc.createElement("bdi");
        bdi.textContent = info.label || info.host;
        const host = doc.createElement("span");
        host.className = "md-host";
        host.setAttribute("dir", "ltr");
        host.textContent = ` (${info.host})`;
        b.append(bdi, host);
        b.addEventListener("click", () => onLink(n.url, info));
        return b;
      }
    }
  });
}

export function renderBlocks(doc: Document, blocks: Block[], onLink: LinkHandler): DocumentFragment {
  const frag = doc.createDocumentFragment();
  for (const b of blocks) {
    if (b.t === "p") {
      const p = doc.createElement("p");
      p.setAttribute("dir", "auto");
      p.append(...renderInline(doc, b.c, onLink));
      frag.append(p);
    } else if (b.t === "pre") {
      const pre = doc.createElement("pre");
      const code = doc.createElement("code");
      code.textContent = b.v;
      pre.append(code);
      frag.append(pre);
    } else {
      const list = doc.createElement(b.t);
      for (const item of b.items) {
        const li = doc.createElement("li");
        li.setAttribute("dir", "auto");
        li.append(...renderInline(doc, item, onLink));
        list.append(li);
      }
      frag.append(list);
    }
  }
  return frag;
}

/** Counts blocks built since load. Exposed in development builds only, so the Chromium check can see rebuild work. */
const stats = { built: 0 };
if (import.meta.env.DEV) (globalThis as unknown as { __popupRender: unknown }).__popupRender = stats;

const rendered = new WeakMap<HTMLElement, { keys: string[]; onLink: LinkHandler }>();

/**
 * Show the markdown of `text` in `target`. Blocks whose content did not change since the last call keep their DOM
 * node; only changed or new blocks are built (a streaming answer rebuilds its last block, not the whole text).
 */
export function renderInto(target: HTMLElement, text: string, onLink: LinkHandler, final = true): void {
  const doc = target.ownerDocument;
  const blocks = parseMarkdown(text, final);
  const keys = blocks.map((b) => JSON.stringify(b));
  const prev = rendered.get(target);
  rendered.set(target, { keys, onLink });
  if (!prev || prev.onLink !== onLink) {
    stats.built += blocks.length;
    target.replaceChildren(renderBlocks(doc, blocks, onLink));
    return;
  }
  const kids = target.children;
  for (let i = 0; i < blocks.length; i++) {
    const old = kids[i];
    if (old && prev.keys[i] === keys[i]) continue;
    stats.built++;
    const node = renderBlocks(doc, [blocks[i] as Block], onLink).firstChild as Node;
    if (old) old.replaceWith(node);
    else target.append(node);
  }
  while (kids.length > blocks.length) (kids[kids.length - 1] as Element).remove();
}
