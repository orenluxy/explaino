import { describe, expect, it } from "vitest";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { countMasked, displayText, effectiveVariant, fill, fillParts, formatBytes, isAllowedImageSrc, keyAction, knownOr, normalizeSegments, selectVariant, showsLowWarning, trapTab } from "./logic";
import type { ProviderInfo } from "./ipc";
import { scenarioPayload, EVIL } from "./mock";

const prov = (rating: ProviderInfo["rating"]): ProviderInfo => ({ id: "x", name: "X", rating });
const img = { src: "a.png", origin: "screenshot" as const, width: 1, height: 1, bytes_len: 1, masked_areas: 0 };
const base = (o: Record<string, unknown>) => ({
  preview_before_send: false,
  confirm_low_privacy: true,
  confirmed_this_session: false,
  image: img as typeof img | null,
  provider: prov("high"),
  ...o,
});

describe("normalizeSegments", () => {
  it("merges adjacent text, drops empty, keeps masked in order", () => {
    const r = normalizeSegments([{ kind: "text", text: "a" }, { kind: "text", text: "b" }, { kind: "text", text: "" }, { kind: "masked", mask: "card" }, { kind: "text", text: "c" }]);
    expect(r).toEqual([{ kind: "text", text: "ab" }, { kind: "masked", mask: "card" }, { kind: "text", text: "c" }]);
    expect(countMasked(r)).toBe(1);
  });
  it("unknown mask kind becomes other; junk is dropped; non-array gives empty", () => {
    expect(normalizeSegments([{ kind: "masked", mask: "nope" }, 5, null, { kind: "text", text: 3 }, { kind: "zzz" }])).toEqual([{ kind: "masked", mask: "other" }]);
    expect(normalizeSegments("x")).toEqual([]);
  });
  it("never alters malicious text: it stays a plain string", () => {
    expect(normalizeSegments([{ kind: "text", text: EVIL }])).toEqual([{ kind: "text", text: EVIL }]);
  });
  it("a masked run carries no text field", () => {
    const r = normalizeSegments([{ kind: "masked", mask: "api_key", text: "sk-SECRET" }]);
    expect(JSON.stringify(r)).not.toContain("SECRET");
  });
});

describe("variant selection", () => {
  it("setting ON gives the normal preview for any provider", () => {
    expect(selectVariant(base({ preview_before_send: true, provider: prov("low") }))).toBe("preview");
    expect(selectVariant(base({ preview_before_send: true }))).toBe("preview");
  });
  it("D14: setting OFF + low provider + rule on + not confirmed + image = confirm_once", () => {
    expect(selectVariant(base({ provider: prov("low") }))).toBe("confirm_once");
  });
  it.each([
    ["rule switched off", { confirm_low_privacy: false }],
    ["already confirmed this session", { confirmed_this_session: true }],
    ["no image goes out", { image: null }],
    ["provider medium", { provider: prov("medium") }],
    ["provider unknown", { provider: prov("unknown") }],
    ["provider high", { provider: prov("high") }],
  ])("no variant when %s", (_n, o) => {
    const p = base({ provider: prov("low"), ...o });
    expect(selectVariant(p)).toBeNull();
    expect(effectiveVariant(p)).toBe("preview");
  });
  it("mock scenarios pick the expected variant", () => {
    expect(effectiveVariant(scenarioPayload("normal"))).toBe("preview");
    expect(effectiveVariant(scenarioPayload("confirm"))).toBe("confirm_once");
  });
});

describe("keys and focus trap", () => {
  const ctx = { targetTag: "DIV", lightboxOpen: false, busy: false };
  it("Enter sends, Esc cancels", () => {
    expect(keyAction({ key: "Enter" }, ctx)).toBe("send");
    expect(keyAction({ key: "Escape" }, ctx)).toBe("cancel");
  });
  it("Enter on a button keeps the button's own action", () => {
    expect(keyAction({ key: "Enter" }, { ...ctx, targetTag: "BUTTON" })).toBeNull();
  });
  it("Esc closes the enlarged image first; Enter does nothing there", () => {
    expect(keyAction({ key: "Escape" }, { ...ctx, lightboxOpen: true })).toBe("close_lightbox");
    expect(keyAction({ key: "Enter" }, { ...ctx, lightboxOpen: true })).toBeNull();
  });
  it("busy blocks send and cancel; IME and modifiers are ignored", () => {
    expect(keyAction({ key: "Enter" }, { ...ctx, busy: true })).toBeNull();
    expect(keyAction({ key: "Escape" }, { ...ctx, busy: true })).toBeNull();
    expect(keyAction({ key: "Enter", isComposing: true }, ctx)).toBeNull();
    expect(keyAction({ key: "Enter", ctrlKey: true }, ctx)).toBeNull();
  });
  it("Tab wraps at both ends", () => {
    expect(trapTab(4, 3, false)).toBe(0);
    expect(trapTab(4, 0, true)).toBe(3);
    expect(trapTab(4, 1, false)).toBeNull();
    expect(trapTab(4, -1, false)).toBe(0);
    expect(trapTab(0, 0, false)).toBeNull();
  });
});

describe("helpers", () => {
  it("formatBytes", () => {
    expect(formatBytes(512)).toBe("512 B");
    expect(formatBytes(183_420)).toBe("179 KB");
    expect(formatBytes(2_411_008)).toBe("2.3 MB");
    expect(formatBytes(-1)).toBe("?");
  });
  it("fill replaces known names only", () => {
    expect(fill("a {x} b {y}", { x: 1 })).toBe("a 1 b {y}");
  });
});

describe("strings and source rules", () => {
  const dir = __dirname;
  const he = JSON.parse(readFileSync(join(dir, "strings.he.json"), "utf8")) as Record<string, string>;
  const en = JSON.parse(readFileSync(join(dir, "strings.en.json"), "utf8")) as Record<string, string>;
  it("he and en have the same keys, no empty value", () => {
    expect(Object.keys(he).sort()).toEqual(Object.keys(en).sort());
    for (const v of [...Object.values(he), ...Object.values(en)]) expect(v.length).toBeGreaterThan(0);
  });
  it("placeholders match between languages", () => {
    const ph = (s: string) => (s.match(/\{\w+\}/g) ?? []).sort().join();
    for (const k of Object.keys(en)) expect(ph(he[k]!), k).toBe(ph(en[k]!));
  });
  it("covers every mask kind, rating and origin the code can ask for", () => {
    for (const k of ["api_key", "card", "iban", "token", "password", "other"]) expect(en[`mask_${k}`]).toBeTruthy();
    for (const k of ["high", "medium_high", "medium", "low", "unknown"]) {
      expect(en[`rating_${k}`]).toBeTruthy();
      expect(en[`why_${k}`]).toBeTruthy();
    }
    for (const k of ["screenshot", "region", "file", "clipboard"]) expect(en[`origin_${k}`]).toBeTruthy();
  });
  it("confirm wording says why, in plain words (D14)", () => {
    expect(en.lead_confirm).toMatch(/train/);
    expect(en.lead_confirm).toMatch(/once/);
    expect(he.lead_confirm).toMatch(/לאמן/);
  });
  it("no {@html} in the screen", () => {
    for (const f of ["Preview.svelte", "SegmentedText.svelte"]) expect(readFileSync(join(dir, f), "utf8")).not.toMatch(/\{@html/);
  });
});


describe("keyAction exclusions (each modifier and tag on its own)", () => {
  const ctx = { targetTag: "DIV", lightboxOpen: false, busy: false };
  it.each([["shiftKey"], ["altKey"], ["metaKey"], ["ctrlKey"]])("Enter with %s does not send", (m) => {
    expect(keyAction({ key: "Enter", [m]: true }, ctx)).toBeNull();
  });
  it("Escape with Alt, Meta, Ctrl does not cancel", () => {
    for (const m of ["altKey", "metaKey", "ctrlKey"]) expect(keyAction({ key: "Escape", [m]: true }, ctx)).toBeNull();
  });
  it.each(["BUTTON", "A", "SUMMARY", "INPUT", "TEXTAREA", "SELECT"])("Enter on %s is left to the control", (tag) => {
    expect(keyAction({ key: "Enter" }, { ...ctx, targetTag: tag })).toBeNull();
  });
  it("Enter in a contenteditable element is left alone", () => {
    expect(keyAction({ key: "Enter" }, { ...ctx, editable: true })).toBeNull();
  });
  it("Esc still cancels from a checkbox (INPUT)", () => {
    expect(keyAction({ key: "Escape" }, { ...ctx, targetTag: "INPUT" })).toBe("cancel");
  });
  it("held keys (repeat) never act", () => {
    expect(keyAction({ key: "Enter", repeat: true }, ctx)).toBeNull();
    expect(keyAction({ key: "Escape", repeat: true }, ctx)).toBeNull();
  });
  it("other keys do nothing", () => {
    expect(keyAction({ key: "a" }, ctx)).toBeNull();
  });
});

describe("image source gate", () => {
  const b64 = "iVBORw0KGgo=";
  it.each([
    ["png", `data:image/png;base64,${b64}`],
    ["jpeg", `data:image/jpeg;base64,${b64}`],
    ["webp", `data:image/webp;base64,${b64}`],
  ])("accepts data:%s", (_n, src) => expect(isAllowedImageSrc(src)).toBe(true));
  it.each([
    ["svg data url", `data:image/svg+xml;base64,${b64}`],
    ["svg with script", "data:image/svg+xml,<svg onload=alert(1)>"],
    ["gif", `data:image/gif;base64,${b64}`],
    ["http", "http://x/a.png"],
    ["https", "https://x/a.png"],
    ["file", "file:///etc/passwd"],
    ["blob", "blob:abc-123"],
    ["javascript", "javascript:alert(1)"],
    ["text/html data", `data:text/html;base64,${b64}`],
    ["not base64", "data:image/png,abc"],
    ["leading space", ` data:image/png;base64,${b64}`],
    ["trailing junk", `data:image/png;base64,${b64}"onerror=x`],
    ["empty", ""],
    ["same-origin path", "./a.png"],
  ])("refuses %s", (_n, src) => expect(isAllowedImageSrc(src)).toBe(false));
  it("refuses non-strings", () => {
    expect(isAllowedImageSrc(null)).toBe(false);
    expect(isAllowedImageSrc(5)).toBe(false);
  });
});

describe("displayText (bidi controls become visible markers)", () => {
  it("replaces each control with its code point, keeps everything else", () => {
    expect(displayText("a\u202Eb")).toBe("a\u27EAU+202E\u27EBb");
    expect(displayText("\u2066x\u2069")).toBe("\u27EAU+2066\u27EBx\u27EAU+2069\u27EB");
    expect(displayText("\u200E\u200F\u061C\u202A\u202B\u202C\u202D")).toContain("U+061C");
    expect(displayText("plain עברית")).toBe("plain עברית");
  });
  it("no bidi control survives", () => {
    const all = "\u200E\u200F\u061C\u202A\u202B\u202C\u202D\u202E\u2066\u2067\u2068\u2069";
    expect(/[\u200E\u200F\u061C\u202A-\u202E\u2066-\u2069]/.test(displayText(all))).toBe(false);
  });
  it("normalizeSegments keeps the original (send path) untouched", () => {
    expect(normalizeSegments([{ kind: "text", text: "a\u202Eb" }])).toEqual([{ kind: "text", text: "a\u202Eb" }]);
  });
});

describe("fillParts, knownOr, showsLowWarning", () => {
  it("flags ltr values, keeps text, no control characters", () => {
    const p = fillParts("{dims} px, {size}", { dims: "960×600", size: "179 KB" }, ["dims", "size"]);
    expect(p).toEqual([{ text: "960×600", ltr: true }, { text: " px, ", ltr: false }, { text: "179 KB", ltr: true }]);
    expect(JSON.stringify(p)).not.toMatch(/\u2066|\u2069/);
    expect(fillParts("{a} {b}", { a: 1 }, [])).toEqual([{ text: "1", ltr: false }, { text: " ", ltr: false }, { text: "{b}", ltr: false }]);
  });
  it("unknown values never reach a label key", () => {
    expect(knownOr("zip", ["image", "pdf"] as const, "other")).toBe("other");
    expect(knownOr("pdf", ["image", "pdf"] as const, "other")).toBe("pdf");
  });
  it("low warning only for low", () => {
    expect(showsLowWarning("low")).toBe(true);
    for (const r of ["high", "medium_high", "medium", "unknown"] as const) expect(showsLowWarning(r)).toBe(false);
  });
});
