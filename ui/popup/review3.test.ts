// Third review round: failing-first tests.
import { describe, expect, it } from "vitest";
import { MAX_NODES, MAX_LINKS, parseMarkdown, parseInline, type Inline } from "./markdown";
import { MAX_TURN_CHARS, copyPayload, initialState, reduce, type Action, type PopupState } from "./state";
import type { PopupContext } from "./types";

const ctx = (over: Partial<PopupContext> = {}): PopupContext => ({
  session_id: "s", source_text: "x", window_title: "w", language_mode: { always: "he" }, level: "highschool",
  start_stage: "one", attachments: [], ...over,
});
const run = (actions: Action[], from: PopupState = initialState) => actions.reduce(reduce, from);
const turn = (id: number): Action => ({ type: "turn", stage: "one", turn_id: id });
const delta = (id: number, text: string, offset?: number): Action => ({ type: "stream", turn_id: id, event: { type: "delta", text }, offset });
const done = (id: number): Action => ({ type: "stream", turn_id: id, event: { type: "done" } });
const links = (n: Inline[]) => n.filter((i) => i.t === "link");
const countNodes = (b: unknown) => JSON.stringify(b).match(/"t":/g)?.length ?? 0;

describe("1. needOffset is per buffered turn", () => {
  const buffered = (): PopupState => run([{ type: "context", ctx: ctx({ turn_id: 1, buffered_text: "ab" }) }, delta(1, "cd", 2), done(1)]);
  it("'more' after a buffered start: the new turn's delta without offset is fine", () => {
    const s = run([{ type: "request", kind: "more" }, turn(2), delta(2, "next"), done(2)], buffered());
    expect(s.phase).toBe("done");
    expect(s.turns.map((t) => t.text)).toEqual(["abcd", "next"]);
  });
  it("a follow-up after a buffered start works the same", () => {
    const s = run([{ type: "request", kind: "follow", text: "q" }, turn(2), delta(2, "ans"), done(2)], buffered());
    expect(s.phase).toBe("done");
  });
  it("retry after a buffered turn ended in an error works too", () => {
    const e = run([{ type: "context", ctx: ctx({ turn_id: 1, buffered_text: "ab" }) }, { type: "stream", turn_id: 1, event: { type: "error", error: "auth" } }]);
    const s = run([{ type: "request", kind: "retry" }, turn(2), delta(2, "x")], e);
    expect(s.phase).toBe("streaming");
  });
  it("still a contract error while the buffered turn itself runs", () => {
    expect(run([{ type: "context", ctx: ctx({ turn_id: 1, buffered_text: "ab" }) }, delta(1, "cd")]).phase).toBe("error");
  });
});

describe("2. format marks around a URL do not kill the link", () => {
  const L = (s: string) => links(parseInline(s)).length;
  it("RLM, LRM, ZWSP after a bare URL keep the link", () => {
    for (const ch of ["‏", "‎", "​"]) {
      expect(L(`ראה https://x.com${ch} עכשיו`)).toBe(1);
      expect(L(`(https://x.com${ch})`)).toBe(1);
      expect(L(`[l](https://x.com${ch})`)).toBe(1);
      expect(L(`[l](${ch}https://x.com)`)).toBe(1);
    }
  });
  it("the target itself is the clean URL", () => {
    const n = links(parseInline("[l](https://x.com‏)"))[0];
    expect(n?.t === "link" && n.url).toBe("https://x.com/");
  });
  it("a hidden character INSIDE the URL still makes it plain text", () => {
    for (const ch of ["‏", "​", "‮", "⁦"]) {
      expect(L(`https://ex${ch}ample.com/x`)).toBe(0);
      expect(L(`[l](https://ex${ch}ample.com/)`)).toBe(0);
    }
  });
});

describe("3b. copying a shortened answer says so", () => {
  it("copyPayload appends the note only when a turn was cut", () => {
    const short = run([{ type: "context", ctx: ctx() }, turn(1), delta(1, "hi", 0)]);
    expect(copyPayload(short, "[cut]")).toBe("hi");
    const cut = run([{ type: "context", ctx: ctx() }, turn(1), delta(1, "a".repeat(MAX_TURN_CHARS + 5), 0)]);
    expect(copyPayload(cut, "[cut]")).toBe("a".repeat(MAX_TURN_CHARS) + "\n\n[cut]");
  });
});

describe("4. offsets are UTF-16 code units", () => {
  const start = () => run([{ type: "context", ctx: ctx({ turn_id: 1 }) }]);
  it("Hebrew 'שלום' (4 units) at 0, next delta at 4 is fine", () => {
    const s = run([delta(1, "שלום", 0), delta(1, "!", 4)], start());
    expect(s.phase).toBe("streaming");
    expect(s.turns[0]?.text).toBe("שלום!");
  });
  it("offset 8 after 'שלום' is a gap (a UTF-8 byte count would be 8)", () => {
    const s = run([delta(1, "שלום", 0), delta(1, "!", 8)], start());
    expect(s.phase).toBe("error");
    expect(s.error?.detail).toContain("gap");
  });
  it("an emoji counts as 2 units", () => {
    expect("😀".length).toBe(2);
    expect(run([delta(1, "😀", 0), delta(1, "x", 2)], start()).phase).toBe("streaming");
    expect(run([delta(1, "😀", 0), delta(1, "x", 4)], start()).phase).toBe("error"); // 4 would be the UTF-8 byte count: a gap
  });
});

describe("5. cut links, lone surrogates, bidi in code", () => {
  it("a link target cut by streaming is not linkified until the turn is final", () => {
    for (const t of ["[label](https://exam", "see https://exam", "[label](https://example.com/pa"]) {
      expect(links(parseInline(t)).length).toBeGreaterThanOrEqual(0);
      const live = parseMarkdown(t, false);
      expect(JSON.stringify(live)).not.toContain('"t":"link"');
    }
    expect(JSON.stringify(parseMarkdown("[label](https://example.com/x)", false))).toContain('"t":"link"'); // complete: stays a link
    expect(JSON.stringify(parseMarkdown("see https://exam", true))).toContain('"t":"link"');
    expect(JSON.stringify(parseMarkdown("see https://exam and more", false))).toContain('"t":"link"'); // not at the end
  });
  it("the cap never leaves half an emoji", () => {
    const text = "a".repeat(MAX_TURN_CHARS - 1) + "😀";
    const s = run([{ type: "context", ctx: ctx({ turn_id: 1 }) }, delta(1, text, 0)]);
    const t = s.turns[0]?.text ?? "";
    expect(t.length).toBe(MAX_TURN_CHARS - 1);
    expect(s.turns[0]?.truncated).toBe(true);
    const last = t.charCodeAt(t.length - 1);
    expect(last >= 0xd800 && last <= 0xdbff).toBe(false);
  });
  it("bidi controls in inline code and fenced code are shown visibly, not carried silently", () => {
    const flat = JSON.stringify(parseMarkdown("`a‮b`\n\n```\nx⁦y\n```"));
    expect(flat).not.toContain("‮");
    expect(flat).not.toContain("⁦");
    expect(flat).toContain("[U+202E]");
    expect(flat).toContain("[U+2066]");
  });
});

describe("6. mutation survivors", () => {
  it("offsets count RECEIVED text: after the cap, a correct next offset is not a gap", () => {
    const a = "a".repeat(MAX_TURN_CHARS + 50);
    const s = run([{ type: "context", ctx: ctx({ turn_id: 1 }) }, delta(1, a, 0), delta(1, "b", a.length), delta(1, "c", a.length + 1)]);
    expect(s.phase).toBe("streaming");
    expect(s.turns[0]?.text.length).toBe(MAX_TURN_CHARS);
  });
  it("buffered_text longer than the cap is cut, flagged, and offsets continue from its full length", () => {
    const big = "x".repeat(MAX_TURN_CHARS + 10);
    const s = run([{ type: "context", ctx: ctx({ turn_id: 1, buffered_text: big }) }, delta(1, "y", big.length)]);
    expect(s.turns[0]?.text.length).toBe(MAX_TURN_CHARS);
    expect(s.turns[0]?.truncated).toBe(true);
    expect(s.phase).toBe("streaming");
  });
  it("exactly MAX_LINKS markdown links and MAX_LINKS bare URLs become links, the rest stay text", () => {
    expect(MAX_LINKS).toBe(300);
    const md = "[a](https://example.com/x) ".repeat(1000);
    const bare = "https://example.com/x ".repeat(1000);
    expect(links(parseInline(md)).length).toBe(MAX_LINKS);
    expect(links(parseInline(bare)).length).toBe(MAX_LINKS);
    expect(links(parseInline(md + bare)).length).toBe(MAX_LINKS);
  });
  it("a huge list stops at the node cap (items counted, not just inline nodes)", () => {
    const b = parseMarkdown("- x\n".repeat(60_000));
    expect(countNodes(b)).toBeLessThan(MAX_NODES + 4_000);
    const items = b.reduce((n, x) => n + (x.t === "ul" ? x.items.length : 0), 0);
    expect(items).toBeLessThanOrEqual(MAX_NODES + 1);
  });
  it("the remainder paragraph after the block cap has bidi controls stripped", () => {
    const b = parseMarkdown("a\n\n".repeat(3100) + "tail ‮ evil ⁦ x");
    expect(b.length).toBeLessThanOrEqual(3001); // the block cap was reached, the last block is the remainder
    const last = b[b.length - 1];
    expect(JSON.stringify(last)).not.toContain("‮");
    expect(JSON.stringify(last)).not.toContain("⁦");
  });
  it("failed bare-URL attempts are charged by the characters they scanned (work bound)", () => {
    // 60 attempts that scan ~240 characters each and fail (host '%http'): charged 6 per character they use up the
    // parse budget, so the good URL after them stays text. Charged 1 per character they would not.
    const junk = "http://%".repeat(60);
    const good = "https://good.example/ok";
    expect(links(parseInline(good))).toHaveLength(1);
    expect(links(parseInline(junk + " " + good))).toHaveLength(0);
  });
});
