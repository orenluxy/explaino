import { describe, expect, it } from "vitest";
import { createSelfTest, parseReport, type ViewState } from "./logic";
import { CMD_COPY, CMD_RUN, createSelfTestIpc, type SelfTestIpc } from "./ipc";
import { SAMPLE, registerSelfTestMock } from "./mock";
import { createMockBackend } from "../mock/backend";
import he from "./strings.he.json";
import en from "./strings.en.json";

function ipcOf(opts: { run?: () => Promise<unknown>; copy?: (t: string) => Promise<void> }): SelfTestIpc {
  return { run: opts.run ?? (async () => SAMPLE), copy: opts.copy ?? (async () => {}) };
}

describe("parseReport", () => {
  it("accepts the sample and recomputes the summary from the lines", () => {
    const wrong = { ...SAMPLE, summary: { ok: 99, fail: 99, unknown: 99 } };
    expect(parseReport(wrong)?.summary).toEqual({ ok: 10, fail: 0, unknown: 1 });
  });
  it("rejects wrong shapes", () => {
    expect(parseReport(null)).toBeNull();
    expect(parseReport({ text: 1, results: [] })).toBeNull();
    expect(parseReport({ text: "x", results: [{ name: "a", status: "great", detail: "" }] })).toBeNull();
    expect(parseReport({ text: "x", results: [null] })).toBeNull();
  });
});

describe("controller", () => {
  it("run: idle -> running -> done", async () => {
    const seen: string[] = [];
    const c = createSelfTest(ipcOf({}), null, (s) => seen.push(s.phase));
    await c.run();
    expect(seen).toEqual(["running", "done"]);
    expect(c.state.report?.results.length).toBe(11);
  });

  it("a rejected run becomes error, and a later run can succeed", async () => {
    let n = 0;
    const c = createSelfTest(ipcOf({ run: async () => { if (n++ === 0) throw new Error("secret user text"); return SAMPLE; } }), null, () => {});
    await c.run();
    expect(c.state.phase).toBe("error");
    expect(c.state.report).toBeNull();
    await c.run();
    expect(c.state.phase).toBe("done");
  });

  it("a malformed answer is an error, not a half report", async () => {
    const c = createSelfTest(ipcOf({ run: async () => ({ text: "x" }) }), null, () => {});
    await c.run();
    expect(c.state.phase).toBe("error");
  });

  it("two clicks while running start one run", async () => {
    let calls = 0;
    let release: (v: unknown) => void = () => {};
    const c = createSelfTest(ipcOf({ run: () => { calls++; return new Promise((r) => (release = r)); } }), null, () => {});
    const first = c.run();
    await c.run();
    release(SAMPLE);
    await first;
    expect(calls).toBe(1);
  });

  it("copy: uses the webview clipboard with the exact report text", async () => {
    const written: string[] = [];
    const backendCopies: string[] = [];
    const c = createSelfTest(
      ipcOf({ copy: async (t) => void backendCopies.push(t) }),
      { writeText: async (t) => void written.push(t) },
      () => {},
    );
    await c.run();
    await c.copy();
    expect(written).toEqual([SAMPLE.text]);
    expect(backendCopies).toEqual([]);
    expect(c.state.copy).toBe("copied");
  });

  it("copy: falls back to the backend when the webview clipboard refuses", async () => {
    const backendCopies: string[] = [];
    const c = createSelfTest(
      ipcOf({ copy: async (t) => void backendCopies.push(t) }),
      { writeText: async () => { throw new Error("denied"); } },
      () => {},
    );
    await c.run();
    await c.copy();
    expect(backendCopies).toEqual([SAMPLE.text]);
    expect(c.state.copy).toBe("copied");
  });

  it("copy: with no clipboard at all, the backend is used; if that fails too, state is failed", async () => {
    const c = createSelfTest(ipcOf({ copy: async () => { throw new Error("no"); } }), null, () => {});
    await c.run();
    await c.copy();
    expect(c.state.copy).toBe("failed");
  });

  it("copy before a report exists does nothing", async () => {
    const states: ViewState[] = [];
    const c = createSelfTest(ipcOf({}), { writeText: async () => {} }, (s) => states.push(s));
    await c.copy();
    expect(states).toEqual([]);
  });

  it("a new run clears the copied marker", async () => {
    const c = createSelfTest(ipcOf({}), { writeText: async () => {} }, () => {});
    await c.run();
    await c.copy();
    expect(c.state.copy).toBe("copied");
    await c.run();
    expect(c.state.copy).toBe("none");
  });
});

describe("ipc and mock", () => {
  it("the mock backend answers both commands", async () => {
    registerSelfTestMock();
    const ipc = createSelfTestIpc(createMockBackend());
    expect(parseReport(await ipc.run())).not.toBeNull();
    await expect(ipc.copy("x")).resolves.toBeUndefined();
  });
  it("command names are the documented strings", () => {
    expect(CMD_RUN).toBe("selftest_run");
    expect(CMD_COPY).toBe("selftest_copy");
  });
});

describe("strings", () => {
  it("he and en have the same keys", () => {
    expect(Object.keys(he).sort()).toEqual(Object.keys(en).sort());
  });
  it("every sample check name has a label in both languages", () => {
    for (const r of SAMPLE.results) {
      expect(he).toHaveProperty(r.name);
      expect(en).toHaveProperty(r.name);
    }
  });
  it("summary templates keep their three placeholders", () => {
    for (const s of [he.summary, en.summary]) for (const p of ["{ok}", "{fail}", "{unknown}"]) expect(s).toContain(p);
  });
});
