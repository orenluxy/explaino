import { describe, expect, it } from "vitest";
import type { Backend } from "../mock/backend";
import { CMD, type PreviewPayload } from "./ipc";
import { createController, GRACE_MS } from "./controller";
import { scenarioPayload } from "./mock";

const GOOD = "data:image/png;base64,iVBORw0KGgo=";

function pl(id: string, over: Partial<PreviewPayload> = {}): PreviewPayload {
  const p = scenarioPayload("normal", GOOD);
  return { ...p, request_id: id, ...over };
}

function setup() {
  let t = 1000;
  const decisions: string[] = [];
  const settles: Array<(err?: boolean) => void> = [];
  let hold = false;
  const backend: Backend = {
    async invoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
      if (cmd === CMD.decide) {
        decisions.push(`${String(args?.request_id)}:${String(args?.decision)}`);
        if (hold) await new Promise<void>((res, rej) => settles.push((err) => (err ? rej(new Error("x")) : res())));
      }
      if (cmd === CMD.setAlways && (args as { value: boolean }).value === false && failSave) throw new Error("x");
      return undefined as T;
    },
    async listen() { return () => {}; },
  };
  let failSave = false;
  const ctl = createController({ backend, onChange: () => {}, now: () => t, setTimer: () => 0 });
  const enter = (over: Record<string, unknown> = {}) => ctl.keydown({ key: "Enter", ...over }, { targetTag: "BODY", lightboxOpen: false });
  const press = async (k: "Enter" | "Escape" = "Enter") => {
    const a = ctl.keydown({ key: k }, { targetTag: "BODY", lightboxOpen: false });
    ctl.keyup(k);
    if (a === "send") await ctl.send();
    if (a === "cancel") await ctl.cancel();
    return a;
  };
  return {
    ctl, decisions, settles, enter, press,
    advance: (ms: number) => { t += ms; },
    hold: (h: boolean) => { hold = h; },
    failSave: (f: boolean) => { failSave = f; },
    loaded: () => ctl.imageLoaded(),
  };
}

describe("finding 1: a swapped-in request cannot be sent before the user saw it", () => {
  it("show R1, emit R2, Enter at once => no decide; after the grace period Enter decides R2 only", async () => {
    const s = setup();
    s.ctl.show(pl("R1")); s.loaded(); s.advance(GRACE_MS + 1);
    s.ctl.show(pl("R2")); s.loaded();
    expect(s.ctl.view().payload?.request_id).toBe("R2");
    expect(await s.press()).toBeNull();
    expect(s.decisions).toEqual([]);
    s.advance(GRACE_MS - 1);
    expect(await s.press()).toBeNull(); // 1 ms short
    s.advance(1);
    expect(await s.press()).toBe("send");
    expect(s.decisions).toEqual(["R2:send"]);
  });
  it("the very first show has the same grace period", async () => {
    const s = setup();
    s.ctl.show(pl("R1")); s.loaded();
    expect(await s.press()).toBeNull();
    s.advance(GRACE_MS);
    expect(await s.press()).toBe("send");
  });
  it("every swap bumps the focus token (the UI then focuses the heading, not Send)", () => {
    const s = setup();
    s.ctl.show(pl("R1")); const a = s.ctl.view().focusToken;
    s.ctl.show(pl("R2")); expect(s.ctl.view().focusToken).toBe(a + 1);
  });
  it("Send is not available during the grace period, Cancel is", () => {
    const s = setup();
    s.ctl.show(pl("R1")); s.loaded();
    expect(s.ctl.view().canSend).toBe(false);
    expect(s.ctl.view().canCancel).toBe(true);
    s.advance(GRACE_MS);
    expect(s.ctl.view().canSend).toBe(true);
  });
});

describe("finding 2: a swap during a pending send cannot cause a second decision", () => {
  it("decide(R1) pending, swap R2 then R3: only R1 is decided; busy stays on; R3 shown after R1 settles, with its own grace", async () => {
    const s = setup();
    s.hold(true);
    s.ctl.show(pl("R1")); s.loaded(); s.advance(GRACE_MS + 1);
    const sending = s.ctl.send();
    expect(s.ctl.view().busy).toBe(true);
    s.ctl.show(pl("R2")); s.ctl.show(pl("R3"));
    expect(s.ctl.view().payload?.request_id).toBe("R1");
    expect(s.ctl.view().busy).toBe(true);
    expect(s.ctl.view().queued).toBe(true);
    s.advance(5000);
    expect(await s.press()).toBeNull(); // busy: Enter does nothing
    await s.ctl.send(); await s.ctl.cancel();
    expect(s.decisions).toEqual(["R1:send"]);
    s.settles[0]!();
    await sending;
    expect(s.ctl.view().payload?.request_id).toBe("R3");
    s.loaded();
    expect(s.ctl.view().busy).toBe(false);
    expect(await s.press()).toBeNull(); // R3 is brand new: grace applies
    expect(s.decisions).toEqual(["R1:send"]);
    s.advance(GRACE_MS);
    s.hold(false);
    expect(await s.press()).toBe("send");
    expect(s.decisions).toEqual(["R1:send", "R3:send"]); // R2 was never shown and never decided
  });
  it("a request id that already had a decision never gets another, and is never shown again", async () => {
    const s = setup();
    s.ctl.show(pl("R1")); s.loaded(); s.advance(GRACE_MS + 1);
    await s.ctl.send();
    await s.ctl.send(); await s.ctl.cancel();
    expect(s.decisions).toEqual(["R1:send"]);
    s.ctl.show(pl("R9")); // window now on R9
    s.ctl.show(pl("R1")); // replay of the decided id
    expect(s.ctl.view().payload?.request_id).toBe("R9");
  });
  it("double Send in the same tick sends once", async () => {
    const s = setup();
    s.hold(true);
    s.ctl.show(pl("R1")); s.loaded(); s.advance(GRACE_MS);
    const a = s.ctl.send(); const b = s.ctl.send();
    s.settles[0]!();
    await Promise.all([a, b]);
    expect(s.decisions).toEqual(["R1:send"]);
  });
  it("if the backend rejects the decision, one more try is allowed for the same request", async () => {
    const s = setup();
    s.hold(true);
    s.ctl.show(pl("R1")); s.loaded(); s.advance(GRACE_MS);
    const a = s.ctl.send();
    s.settles[0]!(true);
    await a;
    expect(s.ctl.view().error).toBe("send");
    expect(s.ctl.view().busy).toBe(false);
    s.hold(false);
    await s.ctl.send();
    expect(s.decisions).toEqual(["R1:send", "R1:send"]);
  });
  it("a queued request is dropped if it gets decided id first (no resurrection)", async () => {
    const s = setup();
    s.hold(true);
    s.ctl.show(pl("R1")); s.loaded(); s.advance(GRACE_MS);
    const a = s.ctl.send();
    s.ctl.show(pl("R1")); // duplicate of current: ignored
    expect(s.ctl.view().queued).toBe(false);
    s.settles[0]!(); await a;
    expect(s.ctl.view().payload?.request_id).toBe("R1");
  });
});

describe("finding 3: no image, no send", () => {
  it.each(["data:image/svg+xml;base64,AAAA", "http://x/a.png", "file:///a.png", "blob:x", "javascript:alert(1)"])("refuses %s and blocks Send", async (src) => {
    const s = setup();
    s.ctl.show(pl("R1", { image: { ...pl("x").image!, src } })); s.advance(GRACE_MS + 1);
    expect(s.ctl.view().imageState).toBe("refused");
    expect(s.ctl.view().canSend).toBe(false);
    expect(await s.press()).toBeNull();
    expect(s.decisions).toEqual([]);
  });
  it("a valid source blocks Send until it has loaded; an error blocks it for good", async () => {
    const s = setup();
    s.ctl.show(pl("R1")); s.advance(GRACE_MS + 1);
    expect(s.ctl.view().imageState).toBe("pending");
    expect(s.ctl.view().canSend).toBe(false);
    s.ctl.imageError();
    expect(s.ctl.view().imageState).toBe("failed");
    s.ctl.imageLoaded();
    expect(s.ctl.view().imageState).toBe("failed");
    expect(await s.press()).toBeNull();
    expect(s.ctl.view().canCancel).toBe(true); // the user can still leave
  });
  it("no image at all is fine", async () => {
    const s = setup();
    s.ctl.show(pl("R1", { image: null })); s.advance(GRACE_MS);
    expect(s.ctl.view().canSend).toBe(true);
  });
});

describe("finding 6: held and repeated keys", () => {
  it("a repeat event never acts, and a key must be released before it acts again", () => {
    const s = setup();
    s.ctl.show(pl("R1")); s.loaded(); s.advance(GRACE_MS);
    expect(s.enter({ repeat: true })).toBeNull();
    expect(s.enter()).toBe("send");
    expect(s.enter()).toBeNull(); // not released yet
    s.ctl.keyup("Enter");
    expect(s.enter()).toBe("send");
  });
  it("Escape: same rules", () => {
    const s = setup();
    s.ctl.show(pl("R1")); s.loaded();
    expect(s.ctl.keydown({ key: "Escape", repeat: true }, { targetTag: "BODY", lightboxOpen: false })).toBeNull();
    expect(s.ctl.keydown({ key: "Escape" }, { targetTag: "BODY", lightboxOpen: false })).toBe("cancel");
    expect(s.ctl.keydown({ key: "Escape" }, { targetTag: "BODY", lightboxOpen: false })).toBeNull();
    s.ctl.keyup("Escape");
    expect(s.ctl.keydown({ key: "Escape" }, { targetTag: "BODY", lightboxOpen: false })).toBe("cancel");
  });
});

describe("finding 5 at controller level and the always checkbox", () => {
  it("Enter on the checkbox (INPUT) does not send", () => {
    const s = setup();
    s.ctl.show(pl("R1")); s.loaded(); s.advance(GRACE_MS);
    expect(s.ctl.keydown({ key: "Enter" }, { targetTag: "INPUT", lightboxOpen: false })).toBeNull();
    expect(s.decisions).toEqual([]);
  });
  it("a failed setting write reverts the checkbox and reports a save error", async () => {
    const s = setup();
    s.ctl.show(pl("R1"));
    expect(s.ctl.view().always).toBe(true);
    s.failSave(true);
    await s.ctl.setAlways(false);
    expect(s.ctl.view().always).toBe(true);
    expect(s.ctl.view().error).toBe("save");
  });
});
