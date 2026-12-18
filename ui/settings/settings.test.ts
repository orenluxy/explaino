import { describe, expect, it } from "vitest";
import { readdirSync, readFileSync, statSync } from "node:fs";
import { join } from "node:path";
import { LIMITS, checkLimits, clampChars, countChars } from "./limits";
import { DEFAULT_NEW_RULE_ACTION, addRule, guessKind, validatePattern, validateRules } from "./globs";
import { captureHotkey, formatHotkey, hotkeyParts, isReserved, keyName, sameHotkey, validateHotkeyText } from "./hotkey";
import { cleanKey, looksLikeProviderKey, validateKey } from "./keys";
import { confirmMatches, fill, formatDate, makeT } from "./i18n";
import { droppedProviders, fieldKey, toIpcError } from "./errors";
import { createSettingsMock, defaultSettings } from "./mock";
import { SECTIONS, keyTarget, rememberSection, rememberedSection, sectionForReason } from "./nav-logic";

const dir = __dirname;
const rust = readFileSync(join(dir, "../../crates/settings/src/lib.rs"), "utf8");
const rustConst = (name: string) => Number(new RegExp(`pub const ${name}: usize = ([0-9_]+);`).exec(rust)![1]!.replace(/_/g, ""));

describe("limits", () => {
  it("match the numbers in crates/settings", () => {
    expect(LIMITS.aboutMeChars).toBe(rustConst("MAX_ABOUT_ME_CHARS"));
    expect(LIMITS.blockRules).toBe(rustConst("MAX_BLOCK_RULES"));
    expect(LIMITS.blockPatternChars).toBe(rustConst("MAX_BLOCK_PATTERN_CHARS"));
    expect(LIMITS.hotkeyChars).toBe(rustConst("MAX_HOTKEY_CHARS"));
    expect(LIMITS.languageChars).toBe(rustConst("MAX_LANGUAGE_CHARS"));
  });
  it("counts code points like Rust chars()", () => {
    expect(countChars("a😀b")).toBe(3);
    expect("a😀b".length).toBe(4);
  });
  it("reports each field past its limit", () => {
    const s = defaultSettings();
    expect(checkLimits(s)).toEqual([]);
    s.about_me = "x".repeat(LIMITS.aboutMeChars);
    expect(checkLimits(s)).toEqual([]);
    s.about_me += "x";
    s.region_hotkey = "x".repeat(101);
    s.language_mode = { always: "x".repeat(65) };
    s.block_rules = [{ pattern: "y".repeat(501), action: "never" }];
    expect(checkLimits(s).map((i) => i.field)).toEqual(["about_me", "region_hotkey", "language_mode", "block_rules_pattern"]);
    s.block_rules = Array.from({ length: 1001 }, (_, i) => ({ pattern: `p${i}`, action: "never" as const }));
    expect(checkLimits(s).some((i) => i.field === "block_rules_count")).toBe(true);
  });
});

describe("glob validation", () => {
  it("rejects empty, long, control and match-all patterns", () => {
    expect(validatePattern("  ")).toBe("empty");
    expect(validatePattern("a".repeat(501))).toBe("too_long");
    expect(validatePattern("a\nb")).toBe("control_chars");
    expect(validatePattern("**")).toBe("matches_everything");
    expect(validatePattern("*?")).toBe("matches_everything");
    expect(validatePattern("keepass*")).toBeNull();
    expect(validatePattern("*סיסמ*")).toBeNull();
  });
  it("flags duplicates ignoring case", () => {
    expect(validateRules([
      { pattern: "KeePass*", action: "never" }, { pattern: "keepass* ", action: "allow" }, { pattern: "x", action: "never" },
    ])).toEqual([null, "duplicate", null]);
  });
  it("guesses a display kind", () => {
    expect(guessKind("https://mail.example.com/*")).toBe("url");
    expect(guessKind("www.bank.co.il*")).toBe("url");
    expect(guessKind("keepass.exe")).toBe("process");
    expect(guessKind("*חשבון בנק*")).toBe("title");
    expect(guessKind("*bank*")).toBe("any");
  });
});

describe("hotkey", () => {
  const ev = (code: string, m: Partial<{ ctrlKey: boolean; altKey: boolean; shiftKey: boolean; metaKey: boolean }> = {}) =>
    ({ code, key: code, ctrlKey: false, altKey: false, shiftKey: false, metaKey: false, ...m });
  it("formats in a fixed modifier order", () => {
    expect(formatHotkey({ ctrl: true, alt: true, shift: true, win: true }, "E")).toBe("Ctrl+Alt+Shift+Win+E");
    expect(captureHotkey(ev("KeyE", { shiftKey: true, ctrlKey: true }))).toEqual({ kind: "ok", text: "Ctrl+Shift+E" });
    expect(captureHotkey(ev("Digit7", { altKey: true }))).toEqual({ kind: "ok", text: "Alt+7" });
    expect(captureHotkey(ev("ArrowUp", { metaKey: true }))).toEqual({ kind: "ok", text: "Win+Up" });
  });
  it("handles modifier-only, Escape, bare keys", () => {
    expect(captureHotkey(ev("ControlLeft", { ctrlKey: true })).kind).toBe("pending");
    expect(captureHotkey(ev("Escape")).kind).toBe("cancel");
    expect(captureHotkey(ev("KeyE")).kind).toBe("need_modifier");
    expect(captureHotkey(ev("KeyE", { shiftKey: true })).kind).toBe("need_modifier");
    expect(captureHotkey(ev("F9")).kind).toBe("need_modifier");
    expect(captureHotkey(ev("Tab")).kind).toBe("cancel");
    expect(captureHotkey(ev("KeyC", { ctrlKey: true })).kind).toBe("reserved");
    for (const k of ["KeyV", "KeyX", "KeyZ", "KeyA", "KeyS"]) expect(captureHotkey(ev(k, { ctrlKey: true })).kind, k).toBe("reserved");
    expect(captureHotkey(ev("KeyC", { ctrlKey: true, shiftKey: true })).kind).toBe("ok");
    expect(keyName("Unidentified")).toBeNull();
  });
  it("validates stored text", () => {
    expect(validateHotkeyText("")).toBeNull();
    expect(validateHotkeyText("Ctrl+Shift+E")).toBeNull();
    expect(validateHotkeyText("E")).toBe("need_modifier");
    expect(validateHotkeyText("F9")).toBe("need_modifier");
    expect(validateHotkeyText("Ctrl+S")).toBe("reserved");
    expect(isReserved("win+l")).toBe(true);
    expect(validateHotkeyText("Ctrl+")).toBe("no_key");
    expect(validateHotkeyText("Hyper+E")).toBe("unknown_modifier");
    expect(validateHotkeyText("Ctrl+" + "x".repeat(100))).toBe("too_long");
    expect(sameHotkey("ctrl+e", "Ctrl+E")).toBe(true);
    expect(sameHotkey("", "")).toBe(false);
    expect(hotkeyParts("Ctrl+E")).toEqual(["Ctrl", "E"]);
  });
});

describe("key handling", () => {
  it("validates and trims", () => {
    expect(cleanKey("  abc \n")).toBe("abc");
    expect(validateKey("")).toBe("empty");
    expect(validateKey("abc def ghij")).toBe("whitespace");
    expect(validateKey("short")).toBe("too_short");
    expect(validateKey("x".repeat(513))).toBe("too_long");
    expect(validateKey("מפתח-עברי-ארוך")).toBe("non_ascii");
    expect(validateKey("  sk-abcdefgh1234\n")).toBeNull();
  });
  it("refuses a Claude sign-in token or admin key as an Anthropic API key, with a string in both languages", () => {
    expect(validateKey("sk-ant-oat01-abcdefgh", "anthropic")).toBe("wrong_kind");
    expect(validateKey(" sk-ant-admin01-abcdefgh\n", "anthropic")).toBe("wrong_kind");
    expect(validateKey("sk-ant-api03-abcdefgh", "anthropic")).toBeNull();
    expect(validateKey("sk-ant-oat01-abcdefgh", "openai")).toBeNull();
    for (const lang of ["he", "en"]) {
      const s = JSON.parse(readFileSync(join(dir, `strings.${lang}.json`), "utf8")) as Record<string, string>;
      expect(s["pv.key.err.wrong_kind"]).toBeTruthy();
    }
  });
  it("soft shape hint", () => {
    expect(looksLikeProviderKey("anthropic", "sk-ant-xyz")).toBe(true);
    expect(looksLikeProviderKey("anthropic", "AIzaXXXX")).toBe(false);
    expect(looksLikeProviderKey("google", "AIzaXXXX")).toBe(true);
    expect(looksLikeProviderKey("deepseek", "anything")).toBe(true);
  });
});

describe("strings and errors", () => {
  const he = JSON.parse(readFileSync(join(dir, "strings.he.json"), "utf8")) as Record<string, string>;
  const en = JSON.parse(readFileSync(join(dir, "strings.en.json"), "utf8")) as Record<string, string>;
  const ph = (s: string) => [...s.matchAll(/\{(\w+)\}/g)].map((m) => m[1]).sort().join();
  it("he and en: same keys, same placeholders, no empty value", () => {
    expect(Object.keys(he).sort()).toEqual(Object.keys(en).sort());
    for (const k of Object.keys(en)) {
      expect(en[k], k).not.toBe("");
      expect(he[k], k).not.toBe("");
      expect(ph(he[k]!), k).toBe(ph(en[k]!));
    }
  });
  it("covers every key the code builds dynamically", () => {
    const need = [
      ...["os_reserved", "in_use_by_other_app", "same_as_other_hotkey", "invalid", "other"].map((k) => `hk.conflict.${k}`),
      ...["too_long", "no_key", "need_modifier", "unknown_modifier"].map((k) => `hk.${k}`),
      ...["empty", "too_long", "control_chars", "matches_everything", "duplicate", "limit"].map((k) => `bl.err.${k}`),
      ...["url", "process", "title", "any"].map((k) => `bl.kind.${k}`),
      ...["empty", "whitespace", "too_short", "too_long", "non_ascii", "save"].map((k) => `pv.key.err.${k}`),
      ...["ok", "auth", "rate_limited", "network", "unsupported", "other"].map((k) => `pv.test.${k}`),
      ...["anthropic", "openai", "google", "deepseek", "openrouter"].flatMap((p) => [`pv.name.${p}`, `pv.note.${p}`]),
      ...["off", "encrypted", "keep_nothing"].map((k) => `pr.history.${k}`),
      ...["high", "medium_high", "low"].map((k) => `privacy.rating.${k}`),
      ...["yes", "no", "unknown", "varies"].map((k) => `privacy.trains.${k}`),
      ...["about_me", "hotkey", "region_hotkey", "language_mode", "block_rules_count", "block_rules_pattern"].map((k) => `field.${k}`),
    ];
    for (const k of need) expect(en[k], k).toBeDefined();
  });
  it("fill / makeT / formatDate / confirm", () => {
    expect(fill("a {x} b {y}", { x: 1 })).toBe("a 1 b {y}");
    expect(makeT({ k: "v {n}" })("k", { n: 2 })).toBe("v 2");
    expect(makeT({})("missing")).toBe("missing");
    expect(formatDate("2026-11-30", "en")).toContain("2026");
    expect(formatDate("garbage", "en")).toBe("garbage");
    expect(confirmMatches(" delete ", "DELETE")).toBe(true);
    expect(confirmMatches("מחק הכל", "מחק הכל")).toBe(true);
    expect(confirmMatches("", "")).toBe(false);
    expect(confirmMatches("del", "DELETE")).toBe(false);
  });
  it("normalises value_too_large in every shape", () => {
    expect(toIpcError({ code: "value_too_large", field: "about_me" })).toMatchObject({ code: "value_too_large", field: "about_me" });
    expect(toIpcError("settings value too large: block_rules count")).toMatchObject({ code: "value_too_large", field: "block_rules count" });
    expect(toIpcError(new Error("settings value too large: hotkey"))).toMatchObject({ field: "hotkey" });
    expect(toIpcError(42).code).toBe("other");
    expect(fieldKey("block_rules count")).toBe("block_rules_count");
  });
  it("maps dropped field names to provider cards", () => {
    expect(droppedProviders(["providers.openai.api_key", "claude_token", "legacy_token"])).toEqual({
      providers: ["openai", "anthropic"], unmatched: ["legacy_token"],
    });
  });
});

describe("mock backend", () => {
  it("never returns a saved key and rejects ValueTooLarge on the toolarge scenario", async () => {
    const inv = createSettingsMock("?scenario=toolarge");
    await inv("provider_key_save", { provider: "openai", key: "SECRET-VALUE-123" });
    const all = JSON.stringify([await inv("providers_status"), await inv("settings_load")]);
    expect(all).not.toContain("SECRET-VALUE-123");
    await expect(inv("settings_save", { settings: defaultSettings() })).rejects.toMatchObject({ code: "value_too_large", field: "about_me" });
  });
  it("delete_everything resets", async () => {
    const inv = createSettingsMock("");
    await inv("delete_everything");
    const st = (await inv("providers_status")) as { has_key: boolean }[];
    expect(st.some((s) => s.has_key)).toBe(false);
  });
});

describe("automatic updates switch", () => {
  it("is on by default in the UI model and in the Rust contract", () => {
    expect(defaultSettings().auto_update).toBe(true);
    const contracts = readFileSync(join(dir, "../../crates/contracts/src/lib.rs"), "utf8");
    expect(contracts).toMatch(/pub auto_update: bool,/);
    expect(contracts).toMatch(/auto_update: true,/);
  });
  it("round-trips through settings_save and settings_load, and delete_everything turns it back on", async () => {
    const inv = createSettingsMock("");
    const loaded = (await inv("settings_load")) as { settings: { auto_update: boolean } };
    expect(loaded.settings.auto_update).toBe(true);
    await inv("settings_save", { settings: { ...defaultSettings(), auto_update: false } });
    expect(((await inv("settings_load")) as { settings: { auto_update: boolean } }).settings.auto_update).toBe(false);
    await inv("delete_everything");
    expect(((await inv("settings_load")) as { settings: { auto_update: boolean } }).settings.auto_update).toBe(true);
  });
  it("is hidden when the build has no update client", async () => {
    const about = readFileSync(join(dir, "sections/AboutSection.svelte"), "utf8");
    expect(about).toMatch(/\{#if info\?\.updates_available\}\s*<p class="se-hint text-muted">\{t\("ab\.updates"\)\}<\/p>\s*<Toggle id="ab-autoupdate"/);
    expect(about.match(/ab\.updates"/g)?.length).toBe(1);
    expect(about).toMatch(/updates_available\}[\s\S]*autoupdate-off[\s\S]*\{\/if\}\s*\{\/if\}/);
    expect(((await createSettingsMock("")("app_info")) as { updates_available: boolean }).updates_available).toBe(true);
    expect(((await createSettingsMock("?scenario=nostore")("app_info")) as { updates_available: boolean }).updates_available).toBe(false);
    const wire = readFileSync(join(dir, "../../crates/appcore/src/wire.rs"), "utf8");
    expect(wire).toMatch(/pub updates_available: bool,/);
  });
  it("has a labelled switch bound to the setting, with he and en text", () => {
    const about = readFileSync(join(dir, "sections/AboutSection.svelte"), "utf8");
    expect(about).toMatch(/<Toggle id="ab-autoupdate"[^>]*bind:checked=\{draft\.auto_update\}/);
    for (const lang of ["he", "en"]) {
      const j = JSON.parse(readFileSync(join(dir, `strings.${lang}.json`), "utf8")) as Record<string, string>;
      for (const k of ["ab.autoupdate", "ab.autoupdate.hint", "ab.autoupdate.off"]) expect(j[k]?.length ?? 0).toBeGreaterThan(5);
    }
  });
});

describe("source rules", () => {
  const files: string[] = [];
  const walk = (d: string) => {
    for (const n of readdirSync(d)) {
      const p = join(d, n);
      if (statSync(p).isDirectory()) { if (n !== "licence") walk(p); } else files.push(p);
    }
  };
  walk(dir);
  const code = files.filter((f) => /\.(ts|svelte|html)$/.test(f) && !f.endsWith(".test.ts"));
  it.each(code)("%s: no console, web storage, inline style/script, handler attributes", (f) => {
    const src = readFileSync(f, "utf8");
    expect(src).not.toMatch(/\bconsole\./);
    expect(src).not.toMatch(/localStorage|sessionStorage/);
    expect(src).not.toMatch(/\bstyle\s*=\s*["{]/);
    expect(src).not.toMatch(/style:[a-z-]+=/);
    expect(src).not.toMatch(/\{@html/);
    expect(src).not.toMatch(/location\.(search|hash)\s*=|history\.(push|replace)State/);
  });
});

describe("settings pages (one section at a time)", () => {
  const app = readFileSync(join(dir, "App.svelte"), "utf8");
  const providers = readFileSync(join(dir, "sections/ProvidersSection.svelte"), "utf8");
  const en = JSON.parse(readFileSync(join(dir, "strings.en.json"), "utf8")) as Record<string, string>;
  it("has one tab per section, and every tab has a title string", () => {
    expect(SECTIONS.length).toBe(8);
    for (const id of SECTIONS) {
      expect(app, id).toContain(`id="page-${id}"`);
      expect(readdirSync(join(dir, "sections")).map((f) => readFileSync(join(dir, "sections", f), "utf8")).join("\n"), id).toContain(`id="${id}"`);
    }
    expect(en["nav.providers"]).toBeDefined();
  });
  it("hides every panel except the active one", () => {
    expect((app.match(/hidden=\{activeNav !== "sec-[a-z]+"\}/g) ?? []).length).toBe(SECTIONS.length);
    expect(app).not.toMatch(/href=\{`#\$\{id\}`\}/); // no scroll-anchor nav any more
  });
  it("arrow keys move between tabs, RTL flips left/right, ends wrap", () => {
    expect(keyTarget("sec-explain", "ArrowRight", false)).toBe("sec-hotkeys");
    expect(keyTarget("sec-explain", "ArrowLeft", false)).toBe("sec-about");
    expect(keyTarget("sec-explain", "ArrowLeft", true)).toBe("sec-hotkeys");
    expect(keyTarget("sec-explain", "ArrowRight", true)).toBe("sec-about");
    expect(keyTarget("sec-about", "ArrowRight", false)).toBe("sec-explain");
    expect(keyTarget("sec-hotkeys", "Home", false)).toBe("sec-explain");
    expect(keyTarget("sec-hotkeys", "End", true)).toBe("sec-about");
    expect(keyTarget("sec-hotkeys", "a", false)).toBeNull();
  });
  it("remembers the last section for the session", () => {
    expect(rememberedSection()).toBe("sec-explain");
    rememberSection("sec-privacy");
    expect(rememberedSection()).toBe("sec-privacy");
    rememberSection("sec-explain");
  });
  it("a blocked save jumps to the section that holds the problem", () => {
    expect(sectionForReason("hotkey_conflict")).toBe("sec-hotkeys");
    expect(sectionForReason("hotkey_text")).toBe("sec-hotkeys");
    expect(sectionForReason("rules")).toBe("sec-blocklist");
    expect(sectionForReason("limits")).toBe("sec-aboutme");
    expect(sectionForReason("not_ready")).toBeNull();
  });
  it("provider list is one dropdown with one card, configured marked, OpenRouter shortcut kept", () => {
    // The dropdown and the cards are the shared ProviderPicker (settings and wizard); the section only places it.
    const picker = readFileSync(join(dir, "ProviderPicker.svelte"), "utf8");
    expect(providers).toContain("<ProviderPicker");
    expect(picker).toContain("<select");
    expect((picker.match(/<ProviderCard/g) ?? []).length).toBe(1);
    expect(picker).toContain("pv.opt.configured");
    expect(providers).toContain("pv-quick-openrouter");
    expect(picker).toContain('<option value="openrouter">');
  });
});
