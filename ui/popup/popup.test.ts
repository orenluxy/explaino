import { describe, expect, it } from "vitest";
import { initialState, reduce, canMore, nextStage, answerText, busy, type Action, type PopupState } from "./state";
import { parseMarkdown, parseInline, safeUrl, trimBareUrl } from "./markdown";
import { linkInfo, stripHidden } from "./links";
import { nextFocusIndex } from "./focus";
import { readFileSync, readdirSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { LANGUAGES, answerDir, currentLanguageCode, findLanguage, loadLanguages } from "./languages";
import { errorKeys, fill, normalizeProviderError } from "./errors";
import { classifySize, clipText, formatSize, safeDataImage, BIG_FILE_BYTES, MAX_UI_BYTES, MAX_FILES, MIB, planFiles, rejectionKey } from "./attach";
import { LEVELS, type PopupContext } from "./types";
import he from "./strings.he.json";
import en from "./strings.en.json";

const ctx = (over: Partial<PopupContext> = {}): PopupContext => ({
  session_id: "s", source_text: "x", window_title: "w", language_mode: { always: "he" }, level: "highschool",
  start_stage: "one", attachments: [], ...over,
});
const run = (actions: Action[], from: PopupState = initialState) => actions.reduce(reduce, from);
const turn = (id: number, stage: "one" | "more" | "full" = "one"): Action => ({ type: "turn", stage, turn_id: id });
const delta = (id: number, text: string, offset?: number): Action => ({ type: "stream", turn_id: id, event: { type: "delta", text }, offset });
const done = (id: number): Action => ({ type: "stream", turn_id: id, event: { type: "done" } });
const fail = (id: number, error: unknown): Action => ({ type: "stream", turn_id: id, event: { type: "error", error } });
const start = (): PopupState => run([{ type: "context", ctx: ctx() }]);

describe("stage state machine", () => {
  it("one sentence first, then more, then full, then no further 'more'", () => {
    let s = run([turn(1), delta(1, "a"), done(1)], start());
    expect(s.phase).toBe("done");
    expect(s.stage).toBe("one");
    expect(canMore(s)).toBe(true);
    s = run([{ type: "request", kind: "more" }, turn(2, "more"), delta(2, "b"), done(2)], s);
    expect(s.stage).toBe("more");
    expect(canMore(s)).toBe(true);
    s = run([{ type: "request", kind: "more" }, turn(3, "full"), delta(3, "c"), done(3)], s);
    expect(s.stage).toBe("full");
    expect(canMore(s)).toBe(false);
    expect(s.turns.map((t) => t.text)).toEqual(["a", "b", "c"]);
    expect(answerText(s)).toBe("a\n\nb\n\nc");
  });
  it("a 'more' request is ignored at the last stage and while busy", () => {
    const full = run([{ type: "context", ctx: ctx({ start_stage: "full" }) }, turn(1, "full"), delta(1, "c"), done(1)]);
    expect(reduce(full, { type: "request", kind: "more" })).toBe(full);
    const streaming = run([turn(1), delta(1, "a")], start());
    expect(canMore(streaming)).toBe(false);
    expect(busy(streaming)).toBe(true);
    expect(reduce(streaming, { type: "request", kind: "more" })).toBe(streaming);
  });
  it("start stage comes from the context", () => {
    expect(reduce(initialState, { type: "context", ctx: ctx({ start_stage: "more" }) }).stage).toBe("more");
    expect(nextStage("full")).toBeNull();
  });
  it("deltas append to the open turn, loading becomes streaming", () => {
    let s = run([turn(1)], start());
    expect(s.phase).toBe("loading");
    s = run([delta(1, "שלו"), delta(1, "ם")], s);
    expect(s.phase).toBe("streaming");
    expect(s.turns[0]?.text).toBe("שלום");
  });
  it("stop ends the stream and ignores late events; cancelled error also means stopped", () => {
    let s = run([turn(1), delta(1, "a"), { type: "stop" }], start());
    expect(s.phase).toBe("stopped");
    s = run([delta(1, "late"), done(1)], s);
    expect(s.turns[0]?.text).toBe("a");
    expect(s.phase).toBe("stopped");
    const c = run([turn(1), fail(1, "cancelled")], start());
    expect(c.phase).toBe("stopped");
  });
  it("stop while LOADING (no turn event yet) stops, and the turn that arrives later is dropped", () => {
    let s = run([{ type: "request", kind: "retry" }], run([turn(1), delta(1, "a"), done(1)], start()));
    expect(s.phase).toBe("loading");
    s = run([{ type: "stop" }, turn(2), delta(2, "x")], s);
    expect(s.phase).toBe("stopped");
    expect(answerText(s)).toBe("");
  });
  it("stop while done does nothing", () => {
    const s = run([turn(1), delta(1, "a"), done(1)], start());
    expect(reduce(s, { type: "stop" })).toBe(s);
  });
  it("a provider error keeps the partial text and records the error", () => {
    const s = run([turn(1), delta(1, "par"), fail(1, { server: { status: 503 } })], start());
    expect(s.phase).toBe("error");
    expect(s.error).toEqual({ kind: "server", status: 503 });
    expect(s.turns[0]?.text).toBe("par");
  });
  it("the provider name from the backend lands on the error, and the texts name it", () => {
    const s = run([turn(1), { type: "stream", turn_id: 1, event: { type: "error", error: "auth" }, provider_name: "OpenRouter" }], start());
    expect(s.error).toEqual({ kind: "auth", provider: "OpenRouter" });
    expect(fill(he["err.auth.body"], { provider: "OpenRouter" })).toContain("OpenRouter דחה");
    expect(fill(he["err.server.body"], { provider: "OpenRouter", n: 502 })).toMatch(/OpenRouter.*502/);
    expect(fill(en["err.auth.body"], { provider: "OpenRouter" })).toContain("OpenRouter rejected");
  });
  it("follow-up adds a question turn, hides 'more', and a new answer streams after it", () => {
    let s = run([turn(1), delta(1, "a"), done(1)], start());
    s = run([{ type: "request", kind: "follow", text: "why?" }, turn(2), delta(2, "b"), done(2)], s);
    expect(s.turns.map((t) => t.kind)).toEqual(["answer", "question", "answer"]);
    expect(canMore(s)).toBe(false);
  });
  it("regen (one-answer switch) drops the current answer; the stage stays", () => {
    let s = run([turn(1), delta(1, "a"), done(1)], start());
    s = run([{ type: "request", kind: "regen" }, turn(2), delta(2, "b"), done(2)], s);
    expect(s.turns.map((t) => t.text)).toEqual(["b"]);
    expect(s.stage).toBe("one");
  });
  it("a new context resets everything; ask-each-time waits for the language", () => {
    const s = run([turn(1), delta(1, "a"), done(1), { type: "context", ctx: ctx({ awaiting_language: true }) }], start());
    expect(s.phase).toBe("await_language");
    expect(s.turns).toEqual([]);
  });
  it("a delta with the open turn id but no turn event still shows text", () => {
    const s = run([{ type: "context", ctx: ctx({ turn_id: 7 }) }, delta(7, "x")]);
    expect(s.turns).toHaveLength(1);
  });
  it("a failing stream-starting call ends in the error phase; a failure while idle changes nothing", () => {
    const s = run([{ type: "request", kind: "retry" }, { type: "fail", error: { kind: "other" } }], run([turn(1), done(1)], start()));
    expect(s.phase).toBe("error");
    const idle = run([turn(1), delta(1, "a"), done(1)], start());
    expect(reduce(idle, { type: "fail", error: { kind: "other" } })).toBe(idle);
  });
});

describe("stale stream events (turn ids)", () => {
  const finished = () => run([turn(1), delta(1, "a"), done(1)], start());
  it("a late delta after done does not flip back to streaming", () => {
    const s = run([delta(1, "late")], finished());
    expect(s.phase).toBe("done");
    expect(s.turns[0]?.text).toBe("a");
  });
  it("stop + retry: a late delta of the OLD turn is not appended to the new answer", () => {
    let s = run([{ type: "request", kind: "retry" }, turn(2), delta(2, "n"), { type: "stop" }], finished());
    s = run([{ type: "request", kind: "retry" }, turn(3), delta(2, "OLD"), delta(3, "new")], s);
    expect(answerText(s)).toBe("new");
    expect(s.phase).toBe("streaming");
  });
  it("language/level switch during a stream: the old stream's done leaves the new turn running", () => {
    let s = run([turn(1), delta(1, "a")], start());
    s = run([{ type: "request", kind: "regen" }, done(1)], s);
    expect(s.phase).toBe("loading"); // not done with 0 turns
    s = run([turn(2), delta(2, "b"), done(2)], s);
    expect(s.turns.map((t) => t.text)).toEqual(["b"]);
    expect(s.phase).toBe("done");
  });
  it("done after error does not hide the error", () => {
    const s = run([fail(1, "auth"), done(1)], run([turn(1), delta(1, "p")], start()));
    expect(s.phase).toBe("error");
    expect(s.error?.kind).toBe("auth");
  });
  it("error after done is ignored too (done is terminal)", () => {
    expect(run([fail(1, "auth")], finished()).phase).toBe("done");
  });
  it("a delta in await_language or before any context does not start a turn", () => {
    const w = run([{ type: "context", ctx: ctx({ awaiting_language: true }) }, delta(1, "x"), turn(1)]);
    expect(w.turns).toEqual([]);
    expect(w.phase).toBe("await_language");
    const e = run([delta(1, "x")]); // parked, shown to nobody
    expect(e.turns).toEqual([]);
    expect(e.phase).toBe("empty");
  });
  it("the old stream's `cancelled` error after a retry does not stop the new turn, later deltas still land", () => {
    let s = run([{ type: "stop" }, { type: "request", kind: "retry" }, turn(2)], run([turn(1), delta(1, "a")], start()));
    s = run([fail(1, "cancelled"), delta(2, "new"), done(2)], s);
    expect(s.phase).toBe("done");
    expect(answerText(s)).toBe("new");
  });
  it("a turn event nobody asked for (phase done) is dropped", () => {
    expect(run([turn(9), delta(9, "z")], finished()).turns).toHaveLength(1);
  });
  it("turn ids compare as strings: 5 and '5' are the same turn", () => {
    const s = run([{ type: "turn", stage: "one", turn_id: "5" }, delta(5, "x")], start());
    expect(s.turns[0]?.text).toBe("x");
  });
});

describe("startup race (context after listeners)", () => {
  it("a delta that arrives BEFORE get_context resolves is applied after it", () => {
    const early = run([turn(4), delta(4, "he", 0)]); // listener fired first
    expect(early.turns).toEqual([]);
    const s = run([{ type: "context", ctx: ctx({ turn_id: 4, buffered_text: "" }) }], early);
    expect(s.turns[0]?.text).toBe("he");
    expect(s.turnId).toBe(4);
  });
  it("buffered_text shows first; a live delta that is already inside it is not doubled", () => {
    const early = run([delta(4, "llo", 2), delta(4, " wo", 5)]);
    const s = run([{ type: "context", ctx: ctx({ turn_id: 4, buffered_text: "hello" }) }], early);
    expect(s.turns[0]?.text).toBe("hello wo");
    expect(s.phase).toBe("streaming");
    expect(run([delta(4, "rld", 8), done(4)], s).turns[0]?.text).toBe("hello world");
  });
  it("early events of another turn are dropped after the context", () => {
    const early = run([delta(3, "OLD", 0)]);
    const s = run([{ type: "context", ctx: ctx({ turn_id: 4, buffered_text: "new" }) }], early);
    expect(s.turns[0]?.text).toBe("new");
  });
});

describe("markdown subset parser", () => {
  it("parses paragraphs, lists, bold, italic, code", () => {
    const b = parseMarkdown("one **b** and *i* and `c`\n\n- x\n- y\n\n1. a\n2) b");
    expect(b.map((x) => x.t)).toEqual(["p", "ul", "ol"]);
    const p = b[0];
    expect(p?.t === "p" && p.c.map((n) => n.t)).toEqual(["text", "strong", "text", "em", "text", "code"]);
    expect(b[1]?.t === "ul" && b[1].items).toHaveLength(2);
    expect(b[2]?.t === "ol" && b[2].items).toHaveLength(2);
  });
  it("headings become bold paragraphs, fences become pre, unclosed fence while streaming is fine", () => {
    expect(parseMarkdown("## Title")[0]).toEqual({ t: "p", c: [{ t: "strong", c: [{ t: "text", v: "Title" }] }] });
    expect(parseMarkdown("```\nx < y\n```")[0]).toEqual({ t: "pre", v: "x < y" });
    expect(parseMarkdown("```\nopen")[0]).toEqual({ t: "pre", v: "open" });
  });
  it("unclosed markers stay literal", () => {
    expect(parseInline("a **b")).toEqual([{ t: "text", v: "a **b" }]);
    expect(parseInline("5 * 3 = 15")).toEqual([{ t: "text", v: "5 * 3 = 15" }]);
  });
  it("HTML is never interpreted: it stays text", () => {
    const html = '<img src=x onerror=alert(1)> <script>alert(2)</script>';
    expect(parseInline(html)).toEqual([{ t: "text", v: html }]);
  });
  it("javascript: and data: links stay inert text; http(s) links become link nodes", () => {

    const bad = parseInline("[click](javascript:alert)");
    expect(bad.every((n) => n.t === "text")).toBe(true);
    expect(bad.map((n) => (n.t === "text" ? n.v : "")).join("")).toBe("[click](javascript:alert)");
    expect(parseInline("[d](data:text/html,x)").every((n) => n.t === "text")).toBe(true);
    const ok = parseInline("[docs](https://example.com/a)");
    expect(ok).toEqual([{ t: "link", label: "docs", url: "https://example.com/a" }]);
    const bare = parseInline("see https://example.org/x.");
    expect(bare[1]).toEqual({ t: "link", label: "https://example.org/x", url: "https://example.org/x" });
    expect(safeUrl("javascript:alert(1)")).toBeNull();
    expect(safeUrl("file:///etc/passwd")).toBeNull();
    expect(safeUrl("not a url")).toBeNull();
  });
  it("quoted source text is marked so it can be wrapped in <bdi>", () => {
    const n = parseInline("הכתוב “Payment due” אומר");
    expect(n.map((x) => x.t)).toEqual(["text", "quote", "text"]);
    const q = n[1];
    expect(q?.t === "quote" && q.c).toEqual([{ t: "text", v: "Payment due" }]);
    expect(parseInline('he said "late fee" ok').some((x) => x.t === "quote")).toBe(true);
    expect(parseInline('צה"ל הודיע').some((x) => x.t === "quote")).toBe(false); // gershayim is not a quote
  });
  it("is stable on arbitrary garbage and long input", () => {
    const junk = "*`[(\"“**\n- \n1. ```\n#".repeat(200);
    expect(() => parseMarkdown(junk)).not.toThrow();
  });
});

describe("language list loader and dir selection", () => {
  it("loads the real languages.json: Hebrew and English first, dir from the entry", () => {
    expect(LANGUAGES.slice(0, 2).map((l) => l.code)).toEqual(["he", "en"]);
    expect(findLanguage(LANGUAGES, "ar")?.dir).toBe("rtl");
    expect(findLanguage(LANGUAGES, "ru")?.dir).toBe("ltr");
    expect(LANGUAGES.length).toBeGreaterThanOrEqual(7);
  });
  it("drops bad rows and duplicates, defaults dir to ltr, keeps he/en first", () => {
    const l = loadLanguages([
      { code: "fr", english_name: "French", native_name: "Français", dir: "ltr" },
      { code: "xx", english_name: "X", native_name: "X", dir: "sideways" },
      { code: "en", english_name: "English", native_name: "English", dir: "ltr" },
      { code: "fr", english_name: "dup", native_name: "dup", dir: "ltr" },
      { code: "he", english_name: "Hebrew", native_name: "עברית", dir: "rtl", script_note: "n" },
      { english_name: "no code" }, null, 5,
    ]);
    expect(l.map((x) => x.code)).toEqual(["he", "en", "fr", "xx"]);
    expect(l[3]?.dir).toBe("ltr");
    expect(l[0]?.script_note).toBe("n");
    expect(loadLanguages("nope")).toEqual([]);
  });
  it("answerDir: fixed language uses its entry, same-as-text and ask use auto, unknown code is ltr", () => {
    expect(answerDir({ always: "he" }, LANGUAGES)).toBe("rtl");
    expect(answerDir({ always: "en" }, LANGUAGES)).toBe("ltr");
    expect(answerDir({ always: "ar" }, LANGUAGES)).toBe("rtl");
    expect(answerDir("same_as_text", LANGUAGES)).toBe("auto");
    expect(answerDir("ask_each_time", LANGUAGES)).toBe("auto");
    expect(answerDir("ask_each_time", LANGUAGES, "he")).toBe("rtl"); // chosen in the popup
    expect(answerDir({ always: "he" }, LANGUAGES, "en")).toBe("ltr"); // one-answer switch wins
    expect(answerDir({ always: "zz" }, LANGUAGES)).toBe("ltr");
    expect(currentLanguageCode("same_as_text")).toBe("");
    expect(currentLanguageCode({ always: "he" }, "fr")).toBe("fr");
  });
});

describe("provider errors", () => {
  it("normalises every contracts::ProviderError wire shape", () => {
    expect(normalizeProviderError("auth")).toEqual({ kind: "auth" });
    expect(normalizeProviderError("cancelled")).toEqual({ kind: "cancelled" });
    expect(normalizeProviderError({ rate_limited: { retry_after_secs: 7 } })).toEqual({ kind: "rate_limited", retryAfterSecs: 7 });
    expect(normalizeProviderError({ rate_limited: { retry_after_secs: null } })).toEqual({ kind: "rate_limited" });
    expect(normalizeProviderError({ network: "reset" })).toEqual({ kind: "network", detail: "reset" });
    expect(normalizeProviderError({ bad_request: "big" })).toEqual({ kind: "bad_request", detail: "big" });
    expect(normalizeProviderError({ unsupported: "pdf" })).toEqual({ kind: "unsupported", detail: "pdf" });
    expect(normalizeProviderError({ server: { status: 502 } })).toEqual({ kind: "server", status: 502 });
    expect(normalizeProviderError({ other: "x" })).toEqual({ kind: "other", detail: "x" });
    expect(normalizeProviderError({ weird: 1 })).toEqual({ kind: "other" });
    expect(normalizeProviderError(null)).toEqual({ kind: "other" });
    expect(normalizeProviderError("zzz").kind).toBe("other");
  });
  it("clips long details", () => {
    const d = normalizeProviderError({ network: "x".repeat(500) }).detail ?? "";
    expect(d.length).toBeLessThan(210);
  });
  it("every kind has strings in both languages", () => {
    for (const kind of ["auth", "rate_limited", "network", "bad_request", "unsupported", "server", "cancelled", "other"] as const) {
      const k = errorKeys({ kind });
      for (const pack of [he, en] as Record<string, string>[]) {
        expect(pack[k.title], `${kind} title`).toBeTruthy();
        expect(pack[k.body], `${kind} body`).toBeTruthy();
      }
    }
    const w = errorKeys({ kind: "rate_limited", retryAfterSecs: 5 });
    expect(he[w.body as keyof typeof he]).toContain("{n}");
    expect(fill("a {n} b {x}", { n: 3 })).toBe("a 3 b {x}");
  });
});

describe("attachments helpers", () => {
  it("size classes and formatting", () => {
    expect(classifySize(1000)).toBe("ok");
    expect(classifySize(BIG_FILE_BYTES - 1)).toBe("ok");
    expect(classifySize(BIG_FILE_BYTES)).toBe("confirm");
    expect(BIG_FILE_BYTES).toBe(5 * 1024 * 1024);
    expect(classifySize(0)).toBe("empty");
    expect(classifySize(MAX_UI_BYTES)).toBe("confirm");
    expect(classifySize(MAX_UI_BYTES + 1)).toBe("too_large");
    expect(formatSize(512)).toBe("512 B");
    expect(formatSize(2048)).toBe("2.0 KiB");
    expect(formatSize(5 * MIB)).toBe("5.0 MiB");
    expect(clipText("a   b\n c", 50)).toBe("a b c");
    expect(clipText("x".repeat(100), 10)).toHaveLength(10);
  });
  it("only data: images are accepted as thumbnails", () => {
    expect(safeDataImage("data:image/png;base64,AAAA")).not.toBeNull();
    expect(safeDataImage("data:image/svg+xml;charset=utf-8,%3Csvg")).not.toBeNull();
    for (const bad of ["https://x/y.png", "javascript:alert(1)", "blob:abc", "data:text/html;base64,AA", "", null, undefined]) {
      expect(safeDataImage(bad as string | null | undefined)).toBeNull();
    }
  });
});

describe("strings files", () => {
  it("he and en have the same keys, no empty texts except optional hints, same placeholders", () => {
    const hk = Object.keys(he).sort();
    expect(hk).toEqual(Object.keys(en).sort());
    for (const k of hk) {
      const a = (he as Record<string, string>)[k] as string;
      const b = (en as Record<string, string>)[k] as string;
      if (!k.endsWith(".hint")) {
        expect(a, k).not.toBe("");
        expect(b, k).not.toBe("");
      }
      const ph = (s: string) => (s.match(/\{\w+\}/g) ?? []).sort().join(",");
      expect(ph(a), k).toBe(ph(b));
    }
  });
  it("level labels follow PLAN 20.5 and cover all four ids", () => {
    expect(LEVELS).toEqual(["grade1", "highschool", "university", "professional"]);
    expect(he["level.grade1"]).toBe("כיתה א׳");
    expect(en["level.grade1"]).toBe("First grade");
    expect(en["level.grade1.hint"]).toBe("age 6-7");
    for (const l of LEVELS) {
      expect((he as Record<string, string>)[`level.${l}`]).toBeTruthy();
      expect((en as Record<string, string>)[`level.${l}`]).toBeTruthy();
    }
  });
});

describe("link safety", () => {
  const info = (label: string, url: string) => linkInfo(label, url);
  it("shows the real host and needs no confirm for an honest link", () => {
    const i = info("the docs", "https://example.com/docs");
    expect(i.host).toBe("example.com");
    expect(i.needsConfirm).toBe(false);
    expect(info("example.com", "https://www.example.com/x").needsConfirm).toBe(false);
    expect(info("https://example.com/a", "https://example.com/b").needsConfirm).toBe(false);
  });
  it("label that names a different host forces a confirm", () => {
    const i = info("https://bank.com", "https://evil.com/");
    expect(i.mismatch).toBe(true);
    expect(i.needsConfirm).toBe(true);
    expect(i.host).toBe("evil.com");
    expect(info("bank.com", "https://evil.com/").needsConfirm).toBe(true);
    expect(info("bank.com/login", "https://evil.com/").needsConfirm).toBe(true);
  });
  it("bidi override and zero-width characters are stripped and force a confirm", () => {
    for (const ch of ["\u202E", "\u202A", "\u2066", "\u2069", "\u200B", "\u200F", "\u2060", "\uFEFF"]) {
      const i = info(`ban${ch}k`, "https://example.com/");
      expect(i.label).toBe("bank");
      expect(i.hadHidden).toBe(true);
      expect(i.needsConfirm).toBe(true);
    }
    expect(stripHidden("a\u202Eb\u200Bc")).toBe("abc");
    const bare = info("https://exa\u202Emple.com", "https://example.com/");
    expect(bare.needsConfirm).toBe(true);
  });
  it("homograph label and punycode targets force a confirm, punycode is shown as-is", () => {
    const i = info("b\u0430nk.com", "https://bank.com/"); // Cyrillic a
    expect(i.mismatch).toBe(true);
    const p = info("click", "https://b\u0430nk.com/");
    expect(p.host).toBe("xn--bnk-6cd.com");
    expect(p.punycode).toBe(true);
    expect(p.needsConfirm).toBe(true);
  });
  it("end to end through the parser: a lying markdown link is a link node whose info needs confirm", () => {
    const n = parseInline("[https://bank.com](https://evil.com)")[0];
    expect(n?.t).toBe("link");
    if (n?.t === "link") expect(linkInfo(n.label, n.url).needsConfirm).toBe(true);
  });
  it("focus cycling wraps both ways", () => {
    expect(nextFocusIndex(3, 2, false)).toBe(0);
    expect(nextFocusIndex(3, 0, true)).toBe(2);
    expect(nextFocusIndex(3, -1, false)).toBe(0);
    expect(nextFocusIndex(3, -1, true)).toBe(2);
    expect(nextFocusIndex(0, 0, false)).toBe(-1);
  });
});

describe("bidi controls in plain text", () => {
  it("overrides and embeddings are dropped from every text node, plain marks stay", () => {
    const b = parseMarkdown("a\u202Eb \u202Ac https://exa\u202Emple.com/x \u200Fok");
    const flat = JSON.stringify(b);
    expect(flat).not.toContain("\\u202e");
    expect(flat.toLowerCase()).not.toContain("\u202e");
    expect(flat).toContain("\u200F");
  });
});

describe("bare and bracketed URL parsing", () => {
  const links = (s: string) => parseInline(s).filter((n) => n.t === "link").map((n) => (n.t === "link" ? n.label : ""));
  it("strips trailing quotes, guillemets, ellipsis and sentence punctuation", () => {
    for (const tail of ["\u2019", "\u201D", "\u00BB", "\u2026", ".", ",", "!?", ")."]) {
      expect(links(`see https://example.com/a${tail}`)).toEqual(["https://example.com/a"]);
    }
  });
  it("keeps balanced parentheses, drops an unbalanced closing one", () => {
    expect(links("https://en.wikipedia.org/wiki/A_(b)")).toEqual(["https://en.wikipedia.org/wiki/A_(b)"]);
    expect(links("(see https://example.com/a)")).toEqual(["https://example.com/a"]);
    expect(links("https://en.wikipedia.org/wiki/A_(b).")).toEqual(["https://en.wikipedia.org/wiki/A_(b)"]);
    expect(trimBareUrl("https://a.com/x))")).toBe("https://a.com/x");
  });
  it("markdown link with parentheses in the target", () => {
    const n = parseInline("[a](https://x.com/(y))");
    expect(n).toEqual([{ t: "link", label: "a", url: "https://x.com/(y)" }]);
  });
});

describe("parser worst cases stay fast", () => {
  const MB = 1024 * 1024;
  const cases: [string, string][] = [
    ["quotes", "\u201C ".repeat(MB / 2)],
    ["link openers", "[a](".repeat(MB / 4)],
    ["backticks", "`a".repeat(MB / 2)],
    ["bold openers", "**a ".repeat(MB / 4)],
    ["italic openers", "*a ".repeat(MB / 3)],
    ["straight quotes", ' "a'.repeat(MB / 3)],
    ["url chars", "h".repeat(MB)],
    ["long url", "https://a" + ")".repeat(MB)],
    ["many lines", "- x\n".repeat(MB / 4)],
  ];
  for (const [name, text] of cases) {
    it(`1 MB of ${name} parses in under 300 ms`, () => {
      const t0 = performance.now();
      parseMarkdown(text);
      expect(performance.now() - t0).toBeLessThan(300);
    });
  }
  it("the plain-text fallback keeps the text (nothing is lost)", () => {
    const src = "\u201C ".repeat(200_000);
    const flat = JSON.stringify(parseMarkdown(src));
    expect(flat.length).toBeGreaterThan(src.length / 2);
  });
});

describe("attachment planning", () => {
  it("refuses empty and too-large files, queues big ones, caps the count", () => {
    const p = planFiles([0, 100, 6 * MIB, 51 * MIB, 200], 0);
    expect(p.rejected).toEqual([{ index: 0, rejection: "empty" }, { index: 3, rejection: "too_large" }]);
    expect(p.files).toEqual([{ index: 1, action: "add" }, { index: 2, action: "confirm" }, { index: 4, action: "add" }]);
    const many = planFiles(Array(15).fill(10), 3);
    expect(many.files).toHaveLength(MAX_FILES - 3);
    expect(many.overflow).toBe(15 - (MAX_FILES - 3));
  });
  it("two big files are both kept (they are queued, not overwritten)", () => {
    expect(planFiles([6 * MIB, 7 * MIB], 0).files.map((f) => f.action)).toEqual(["confirm", "confirm"]);
  });
  it("unknown rejection strings become the generic message, never the raw key", () => {
    expect(rejectionKey("weird_new_thing")).toBe("other");
    expect(rejectionKey(undefined)).toBe("other");
    expect(rejectionKey("too_large")).toBe("too_large");
    expect(rejectionKey("empty")).toBe("empty");
  });
  it("hostile sent thumbnails are all rejected", () => {
    for (const bad of ["javascript:alert(1)", "blob:evil", "data:text/html;base64,PHNjcmlwdD4=", "//evil.invalid/x.png", " data:image/png;base64,AA", "DATA:image/png,x".replace("png,", "tiff;")]) {
      expect(safeDataImage(bad)).toBeNull();
    }
  });
});

describe("strings are all used", () => {
  const dir = dirname(fileURLToPath(import.meta.url));
  const sources = readdirSync(dir).filter((f) => /\.(ts|svelte)$/.test(f) && !f.endsWith(".test.ts")).map((f) => readFileSync(join(dir, f), "utf8")).join("\n");
  const DYNAMIC = ["level.", "err.", "origin.", "stage.", "attach.rejected."];
  it("no dead key in strings.he.json", () => {
    const dead = Object.keys(he).filter((k) => k !== "title" && !DYNAMIC.some((p) => k.startsWith(p)) && !sources.includes(`"${k}"`));
    expect(dead).toEqual([]);
  });
});
