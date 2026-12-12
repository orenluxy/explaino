// Second review round: failing-first tests for budgets, caps, label shapes, startup contract, bidi, mock gate.
import { describe, expect, it } from "vitest";
import { existsSync, readdirSync, readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { parseMarkdown, parseInline } from "./markdown";
import { linkInfo } from "./links";
import { MAX_PRE, MAX_TURN_CHARS, answerText, initialState, reduce, type Action, type PopupState } from "./state";
import type { PopupContext } from "./types";

const ctx = (over: Partial<PopupContext> = {}): PopupContext => ({
  session_id: "s", source_text: "x", window_title: "w", language_mode: { always: "he" }, level: "highschool",
  start_stage: "one", attachments: [], ...over,
});
const run = (actions: Action[], from: PopupState = initialState) => actions.reduce(reduce, from);
const turn = (id: number): Action => ({ type: "turn", stage: "one", turn_id: id });
const delta = (id: number, text: string, offset?: number): Action => ({ type: "stream", turn_id: id, event: { type: "delta", text }, offset });
const MB = 1024 * 1024;
const timeIt = (f: () => void) => { const t0 = performance.now(); f(); return performance.now() - t0; };

describe("1. bare-URL work is budgeted", () => {
  const cases: [string, string][] = [
    ["http://[", "http://[".repeat(Math.floor(MB / 8))],
    ["http://[::", "http://[::".repeat(Math.floor(MB / 10))],
    ["http://%", "http://%".repeat(Math.floor(MB / 8))],
    ["https://a.b/ chain", "https://a.b/x ".repeat(Math.floor(MB / 14))],
  ];
  for (const [name, text] of cases) {
    it(`1 MB of ${name} parses in under 300 ms`, () => {
      expect(timeIt(() => parseMarkdown(text))).toBeLessThan(300);
      expect(timeIt(() => parseInline(text))).toBeLessThan(300);
    });
  }
});

describe("2. size and node caps", () => {
  const cases: [string, string][] = [
    ["fences", "```\n".repeat(Math.floor(MB / 4))],
    ["link openers", "[a](".repeat(Math.floor(MB / 4))],
    ["words", "word ".repeat(Math.floor(MB / 5))],
    ["list items", "- x\n".repeat(Math.floor(MB / 4))],
    ["bold pairs", "**a** ".repeat(Math.floor(MB / 6))],
    ["code spans", "`a` ".repeat(Math.floor(MB / 4))],
  ];
  for (const [name, text] of cases) {
    it(`1 MB of ${name}: fast and the result stays small`, () => {
      let blocks: ReturnType<typeof parseMarkdown> = [];
      expect(timeIt(() => { blocks = parseMarkdown(text); })).toBeLessThan(300);
      expect(blocks.length).toBeLessThanOrEqual(3001);
      const nodes = JSON.stringify(blocks).match(/"t":/g)?.length ?? 0;
      expect(nodes).toBeLessThan(60_000);
    });
  }
  it("a turn is cut at MAX_TURN_CHARS and marked as shortened; later deltas are dropped", () => {
    const big = "a".repeat(MAX_TURN_CHARS - 10);
    let s = run([{ type: "context", ctx: ctx() }, turn(1), delta(1, big, 0), delta(1, "b".repeat(100), big.length)]);
    const t = s.turns[0];
    expect(t?.text.length).toBe(MAX_TURN_CHARS);
    expect(t?.truncated).toBe(true);
    s = run([delta(1, "more", MAX_TURN_CHARS)], s);
    expect(s.turns[0]?.text.length).toBe(MAX_TURN_CHARS);
    expect(answerText(s).length).toBe(MAX_TURN_CHARS);
    expect(s.phase).toBe("streaming");
  });
});

describe("3. the mock is not in the production build", () => {
  const root = join(dirname(fileURLToPath(import.meta.url)), "..", "..");
  const assets = join(root, "dist", "ui", "assets");
  if (!existsSync(assets)) {
    it.skip("dist/ui missing: run `npm run build` first (check-all.sh builds before it tests)", () => {});
  } else {
    it("dist/ui has no mock-*.js chunk and no 'popup mock' text in any js", () => {
      const files = readdirSync(assets);
      expect(files.filter((f) => /^mock-.*\.js$/.test(f))).toEqual([]);
      const hit = files.filter((f) => f.endsWith(".js") && readFileSync(join(assets, f), "utf8").includes("popup mock"));
      expect(hit).toEqual([]);
    });
  }
});

describe("4. label shapes that name another host", () => {
  const target = "https://evil.com/";
  for (const label of ["Bank.COM:443/x", "bank.com:443", "bank.com.", "user@bank.com", "bank。com", "bank．com", "https://user:pw@bank.com:8443/p", "BANK.com/"]) {
    it(`label ${JSON.stringify(label)} -> confirm`, () => {
      expect(linkInfo(label, target).needsConfirm).toBe(true);
    });
  }
  it("the same shapes pointing at their own host need no confirm", () => {
    for (const label of ["Bank.COM:443/x", "bank.com:443", "bank.com.", "bank。com"]) {
      expect(linkInfo(label, "https://bank.com/").needsConfirm).toBe(false);
    }
  });
  it("plain words and version numbers are not host-like", () => {
    for (const label of ["the docs", "v1.2", "see below", "e.g."]) expect(linkInfo(label, target).mismatch).toBe(false);
  });
});

describe("5. startup replay contract", () => {
  it("buffered_text without turn_id is a contract error, not a stuck stream", () => {
    const s = run([{ type: "context", ctx: ctx({ buffered_text: "hello" }) }]);
    expect(s.phase).toBe("error");
    expect(s.error?.detail).toContain("turn_id");
  });
  it("a delta WITHOUT offset after buffered_text is a contract error (no silent duplicate)", () => {
    const s = run([{ type: "context", ctx: ctx({ turn_id: 4, buffered_text: "hello" }) }, delta(4, "llo")]);
    expect(s.phase).toBe("error");
    expect(s.error?.detail).toContain("offset");
  });
  it("a gap (buffered 'he', delta at offset 5) is a contract error, not a silent join", () => {
    const s = run([{ type: "context", ctx: ctx({ turn_id: 4, buffered_text: "he" }) }, delta(4, "xyz", 5)]);
    expect(s.phase).toBe("error");
    expect(s.error?.detail).toContain("gap");
  });
  it("offset dedupe: a delta fully inside the buffer is dropped; a partly overlapping one is sliced", () => {
    const base = { type: "context", ctx: ctx({ turn_id: 4, buffered_text: "hello" }) } as Action;
    expect(run([base, delta(4, "ell", 1)]).turns[0]?.text).toBe("hello");
    expect(run([base, delta(4, "lo wo", 3)]).turns[0]?.text).toBe("hello wo");
    expect(run([base, delta(4, " wo", 5)]).turns[0]?.text).toBe("hello wo");
  });
  it("MAX_PRE early events are kept, one more is a contract error at context time", () => {
    expect(MAX_PRE).toBe(5000);
    const evs = (n: number): Action[] => Array.from({ length: n }, () => delta(9, "x", 0));
    const ok = run([...evs(MAX_PRE), { type: "context", ctx: ctx({ turn_id: 4 }) }]);
    expect(ok.phase).not.toBe("error");
    const over = run([...evs(MAX_PRE + 1), { type: "context", ctx: ctx({ turn_id: 4 }) }]);
    expect(over.phase).toBe("error");
    expect(over.error?.detail).toContain("early");
  });
  it("decision: a delta that arrives before its turn event is dropped (backend must send turn first)", () => {
    const s = run([{ type: "context", ctx: ctx() }, delta(1, "x", 0), turn(1), delta(1, "y", 0)]);
    expect(s.turns[0]?.text).toBe("y");
  });
  it("decision: a backend `turn` while done or streaming is ignored (only UI requests open turns)", () => {
    const done = run([{ type: "context", ctx: ctx() }, turn(1), delta(1, "a", 0), { type: "stream", turn_id: 1, event: { type: "done" } }, turn(2), delta(2, "z", 0)]);
    expect(done.turns).toHaveLength(1);
    const streaming = run([{ type: "context", ctx: ctx() }, turn(1), delta(1, "a", 0), turn(2), delta(2, "z", 0)]);
    expect(streaming.turns[0]?.text).toBe("a");
  });
});

describe("6. bidi isolates and link targets", () => {
  const flat = (s: string) => JSON.stringify(parseMarkdown(s));
  it("isolates U+2066-2069 and U+061C are dropped from plain text; U+200E/200F stay", () => {
    const out = flat("a⁦b⁧c⁨d⁩e؜f ‏ok");
    for (const ch of ["⁦", "⁧", "⁨", "⁩", "؜"]) expect(out).not.toContain(ch);
    expect(out).toContain("‏");
  });
  it("a link target with a bidi/zero-width character is NOT rewritten: no link node, visible escape in plain text", () => {
    for (const ch of ["‮", "⁦", "​", "؜"]) {
      const n = parseInline(`[x](https://exa${ch}mple.com/)`);
      expect(n.some((i) => i.t === "link")).toBe(false);
      const text = n.map((i) => (i.t === "text" ? i.v : "")).join("");
      expect(text).not.toContain(ch);
      expect(text).toMatch(/U\+[0-9A-F]{4}/);
      const bare = parseInline(`see https://exa${ch}mple.com/x`);
      expect(bare.some((i) => i.t === "link")).toBe(false);
    }
  });
});
