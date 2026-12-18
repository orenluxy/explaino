import { describe, expect, it, vi } from "vitest";
import { existsSync, readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { LIMITS, checkLimits, clampChars, countChars } from "./limits";
import { DEFAULT_NEW_RULE_ACTION, addRule, validatePattern } from "./globs";
import { HARD_CONFLICTS, blockingReasons, canDelete, deleteErrorDetail, emptySlot, hasHardConflict, normalizeSettings, reconcileAfterSave, runDelete, runSave, withTimeout, CALL_TIMEOUT_MS, beginSave, endSave, beginDelete, endDelete, initialOps, canRevert, canSave, describeSaveError, guardedHotkeyCheck, type Slots } from "./save-logic";
import { FALLBACK_LANGUAGES, loadScreen, mayReloadOnShow, type LoadDeps } from "./load-logic";
import { privacyFor, warnKey } from "./privacy";
import { createSettingsMock, defaultSettings } from "./mock";
import type { HotkeyReport, Settings } from "./types";

const ok: HotkeyReport = { ok: true, conflicts: [] };
const slotsFor = (s: Settings, r: Partial<Record<"main" | "region", HotkeyReport>> = {}): Slots => ({
  main: s.hotkey ? { value: s.hotkey, report: r.main ?? ok, checking: false, failed: false } : emptySlot(),
  region: s.region_hotkey ? { value: s.region_hotkey, report: r.region ?? ok, checking: false, failed: false } : emptySlot(),
});
const base = (over: Partial<Settings> = {}): Settings => ({ ...defaultSettings(), hotkey: "Ctrl+Shift+E", ...over });
function deps(s: Settings, over: Record<string, unknown> = {}) {
  const save = vi.fn(async () => {});
  const checkHotkey = vi.fn(async () => ok);
  return { save, checkHotkey, d: { draft: s, slots: slotsFor(s), saving: false, checkHotkey, save, ...over } as Parameters<typeof runSave>[0] };
}

describe("runSave: finding 1 (hotkey checks) and 10 (blocking)", () => {
  it("saves a clean draft after a fresh hotkey check", async () => {
    const s = base();
    const { d, save, checkHotkey } = deps(s);
    expect((await runSave(d)).kind).toBe("saved");
    expect(checkHotkey).toHaveBeenCalledTimes(1);
    expect(save).toHaveBeenCalledTimes(1);
  });
  it("hard conflict blocks (cached report)", async () => {
    const s = base({ hotkey: "Win+L" });
    expect(blockingReasons(s, slotsFor(s, { main: { ok: false, conflicts: [{ kind: "os_reserved" }] } }))).toContain("hotkey_text"); // reserved locally
    const s2 = base();
    expect(blockingReasons(s2, slotsFor(s2, { main: { ok: false, conflicts: [{ kind: "os_reserved" }] } }))).toContain("hotkey_conflict");
    for (const kind of HARD_CONFLICTS) expect(blockingReasons(s2, slotsFor(s2, { main: { ok: false, conflicts: [{ kind }] } })), kind).toContain("hotkey_conflict");
    expect(blockingReasons(s2, slotsFor(s2, { main: { ok: false, conflicts: [{ kind: "in_use_by_other_app" }] } }))).toEqual([]);
  });
  it("hard conflict found by the FRESH check blocks, even if the cached answer was fine", async () => {
    const s = base();
    const { d, save, checkHotkey } = deps(s);
    checkHotkey.mockResolvedValue({ ok: false, conflicts: [{ kind: "os_reserved" }] });
    const out = await runSave(d);
    expect(out).toMatchObject({ kind: "blocked", reasons: ["hotkey_conflict"] });
    expect(save).not.toHaveBeenCalled();
  });
  it("an in-flight check blocks Save", async () => {
    const s = base();
    const slots = slotsFor(s);
    slots.main = { ...slots.main, checking: true, report: null };
    expect(blockingReasons(s, slots)).toContain("hotkey_checking");
    const { d, save } = deps(s, { slots });
    expect(await runSave(d)).toMatchObject({ kind: "blocked", reasons: ["hotkey_checking"] });
    expect(save).not.toHaveBeenCalled();
  });
  it("a check for an older hotkey text counts as pending", () => {
    const s = base();
    const slots = slotsFor(s);
    slots.main = { ...slots.main, value: "Ctrl+Alt+Q" };
    expect(blockingReasons(s, slots)).toContain("hotkey_checking");
  });
  it("a failed (rejected) check blocks Save, in the cache and in the fresh run", async () => {
    const s = base();
    const slots = slotsFor(s);
    slots.main = { value: s.hotkey, report: null, checking: false, failed: true };
    expect(blockingReasons(s, slots)).toContain("hotkey_failed");
    const { d, save, checkHotkey } = deps(s);
    checkHotkey.mockRejectedValue(new Error("down"));
    expect(await runSave(d)).toMatchObject({ kind: "blocked", reasons: ["hotkey_failed"] });
    expect(save).not.toHaveBeenCalled();
  });
  it("a cached failure is retried inside save and can succeed", async () => {
    const s = base();
    const slots = slotsFor(s);
    slots.main = { value: s.hotkey, report: null, checking: false, failed: true };
    const { d, save } = deps(s, { slots });
    expect((await runSave(d)).kind).toBe("saved");
    expect(save).toHaveBeenCalled();
  });
  it("limits block Save and the backend is never called", async () => {
    const s = base({ about_me: "x".repeat(LIMITS.aboutMeChars + 1) });
    const { d, save, checkHotkey } = deps(s);
    expect(await runSave(d)).toMatchObject({ kind: "blocked", reasons: ["limits"] });
    expect(save).not.toHaveBeenCalled();
    expect(checkHotkey).not.toHaveBeenCalled();
  });
  it("an invalid rule blocks Save", async () => {
    const s = base({ block_rules: [{ pattern: "*.*", action: "never" }] });
    const { d, save } = deps(s);
    expect(await runSave(d)).toMatchObject({ kind: "blocked", reasons: ["rules"] });
    expect(save).not.toHaveBeenCalled();
  });
  it("equal hotkeys and a reserved hotkey block Save", async () => {
    const s = base({ region_hotkey: "ctrl+shift+e" });
    expect(blockingReasons(s, slotsFor(s))).toContain("hotkey_same");
    const r = base({ hotkey: "Ctrl+C" });
    const { d, save } = deps(r);
    expect((await runSave(d)).kind).toBe("blocked");
    expect(save).not.toHaveBeenCalled();
  });
  it("not ready blocks", async () => {
    const s = base();
    const { d, save } = deps(s, { ready: false });
    expect((await runSave(d)).kind).toBe("blocked");
    expect(save).not.toHaveBeenCalled();
  });
  it("double click: a save in flight is refused", async () => {
    const s = base();
    const { d, save } = deps(s, { saving: true });
    expect(await runSave(d)).toEqual({ kind: "busy" });
    expect(save).not.toHaveBeenCalled();
  });
  it("two overlapping calls through the same guard save once", async () => {
    const s = base();
    let saving = false;
    const save = vi.fn(async () => { await new Promise((r) => setTimeout(r, 5)); });
    const click = async () => {
      if (saving) return runSave({ ...deps(s).d, saving: true, save });
      saving = true;
      try { return await runSave({ ...deps(s).d, save }); } finally { saving = false; }
    };
    const [a, b] = await Promise.all([click(), click()]);
    expect([a.kind, b.kind].sort()).toEqual(["busy", "saved"]);
    expect(save).toHaveBeenCalledTimes(1);
  });
  it("backend error comes back as error (ValueTooLarge shape kept)", async () => {
    const s = base();
    const { d } = deps(s);
    d.save = async () => { throw { code: "value_too_large", field: "about_me" }; };
    expect(await runSave(d)).toMatchObject({ kind: "error", error: { field: "about_me" } });
  });
  it("trims rule patterns and hotkeys on save (finding 3)", async () => {
    const s = base({ block_rules: [{ pattern: "  keepass*  ", action: "never" }], region_hotkey: "  " });
    expect(normalizeSettings(s).block_rules[0]!.pattern).toBe("keepass*");
    expect(normalizeSettings(s).region_hotkey).toBeNull();
    const { d, save } = deps(s);
    await runSave(d);
    expect((save.mock.calls[0] as unknown as [Settings])[0].block_rules[0]!.pattern).toBe("keepass*");
  });
});

describe("blocklist rules (finding 3, 10)", () => {
  it("new rule default action is never", () => {
    expect(DEFAULT_NEW_RULE_ACTION).toBe("never");
    expect(addRule([], "keepass*").rules).toEqual([{ pattern: "keepass*", action: "never" }]);
  });
  it("*.* and friends match everything", () => {
    for (const p of ["*", "*.*", "?.*", "**"]) expect(validatePattern(p), p).toBe("matches_everything");
    expect(validatePattern("*.exe")).toBeNull();
  });
  it("addRule trims, rejects duplicates and a full list", () => {
    const r = addRule([{ pattern: "a*", action: "allow" }], "  A* ");
    expect(r.problem).toBe("duplicate");
    expect(addRule([], "  ").problem).toBe("empty");
    const full = Array.from({ length: LIMITS.blockRules }, (_, i) => ({ pattern: `p${i}`, action: "never" as const }));
    expect(addRule(full, "new").problem).toBe("limit");
  });
});

describe("limits use code points (finding 9, 10)", () => {
  it("20000 emoji are within the limit, 20001 are not", () => {
    const s = defaultSettings();
    s.about_me = "😀".repeat(LIMITS.aboutMeChars);
    expect(s.about_me.length).toBe(LIMITS.aboutMeChars * 2);
    expect(countChars(s.about_me)).toBe(LIMITS.aboutMeChars);
    expect(checkLimits(s)).toEqual([]);
    s.about_me += "😀";
    expect(checkLimits(s).map((i) => i.field)).toEqual(["about_me"]);
  });
  it("clampChars cuts by code points and never splits an emoji", () => {
    expect(clampChars("a😀b😀c", 3)).toEqual({ text: "a😀b", cut: true });
    expect(clampChars("abc", 3)).toEqual({ text: "abc", cut: false });
    expect(clampChars("😀😀", 1).text).toBe("😀");
  });
});

describe("delete everything (finding 10)", () => {
  it("needs the phrase and no job in flight", () => {
    expect(canDelete("delete", "DELETE", false)).toBe(true);
    expect(canDelete("delet", "DELETE", false)).toBe(false);
    expect(canDelete("delete", "DELETE", true)).toBe(false);
    expect(canDelete("", "", false)).toBe(false);
  });
  it("the Enter path (runDelete) cannot skip the guard", async () => {
    const del = vi.fn(async () => {});
    expect(await runDelete({ typed: "nope", phrase: "DELETE", busy: false, del })).toEqual({ kind: "skipped" });
    expect(await runDelete({ typed: "DELETE", phrase: "DELETE", busy: true, del })).toEqual({ kind: "skipped" });
    expect(del).not.toHaveBeenCalled();
    expect(await runDelete({ typed: "DELETE", phrase: "DELETE", busy: false, del })).toEqual({ kind: "done" });
    expect(del).toHaveBeenCalledTimes(1);
  });
  it("a failure keeps the raw reason separate", async () => {
    const e = { code: "io", message: "delete everything did not finish: 1 step(s) failed: x" };
    const out = await runDelete({ typed: "DELETE", phrase: "DELETE", busy: false, del: async () => { throw e; } });
    expect(out).toMatchObject({ kind: "error" });
    expect(deleteErrorDetail(e)).toContain("did not finish");
    expect(deleteErrorDetail(42)).toBe("");
  });
  it("he wraps the failure in Hebrew, the raw reason is not part of the sentence", () => {
    const he = JSON.parse(readFileSync(join(__dirname, "strings.he.json"), "utf8")) as Record<string, string>;
    expect(he["pr.delete.failed"]).toMatch(/[֐-׿]/);
    expect(he["pr.delete.failed"]).not.toContain("{detail}");
  });
});

describe("reload on show (a stale copy must not be saved over a newer one)", () => {
  const base = { phase: "ready" as const, dirty: false, saving: false, deleting: false };
  it("reloads only a ready, clean screen with no save or delete running", () => {
    expect(mayReloadOnShow(base)).toBe(true);
    expect(mayReloadOnShow({ ...base, dirty: true })).toBe(false);
    expect(mayReloadOnShow({ ...base, saving: true })).toBe(false);
    expect(mayReloadOnShow({ ...base, deleting: true })).toBe(false);
    expect(mayReloadOnShow({ ...base, phase: "loading" })).toBe(false);
    expect(mayReloadOnShow({ ...base, phase: "failed" })).toBe(false);
  });
});

describe("load (finding 2)", () => {
  const good = (): LoadDeps => ({
    settingsLoad: async () => ({ settings: defaultSettings(), status: "loaded", dropped_secret_fields: [] }),
    languagesList: async () => [{ code: "he", english_name: "Hebrew", native_name: "עברית", dir: "rtl" }],
    providersStatus: async () => [{ provider: "openai", has_key: true, signed_in: false }],
    capturePausedGet: async () => true,
    appInfo: async () => ({ version: "1", updated_date: null, updates_available: true }),
  });
  it("everything loads", async () => {
    const r = await loadScreen(good());
    expect(r.failed).toEqual([]);
    expect(r.paused).toBe(true);
  });
  it("each non-settings part degrades to a default and is reported", async () => {
    const d = good();
    d.languagesList = async () => { throw new Error("x"); };
    d.providersStatus = async () => { throw new Error("x"); };
    d.capturePausedGet = async () => { throw new Error("x"); };
    d.appInfo = async () => { throw new Error("x"); };
    const r = await loadScreen(d);
    expect(r.failed.sort()).toEqual(["info", "languages", "paused", "providers"]);
    expect(r.languages).toEqual(FALLBACK_LANGUAGES);
    expect(r.statuses).toEqual([]);
    expect(r.paused).toBe(false);
    expect(r.info).toBeNull();
    expect(r.loaded.settings).toBeTruthy();
  });
  it("settings_load failing is fatal", async () => {
    const d = good();
    d.settingsLoad = async () => { throw new Error("x"); };
    await expect(loadScreen(d)).rejects.toThrow();
  });
  it("the mock's failparts scenario exercises it end to end", async () => {
    const inv = createSettingsMock("?scenario=failparts");
    const r = await loadScreen({
      settingsLoad: () => inv("settings_load") as never, languagesList: () => inv("languages_list") as never,
      providersStatus: () => inv("providers_status") as never, capturePausedGet: () => inv("capture_paused_get") as never,
      appInfo: () => inv("app_info") as never,
    });
    expect(r.failed).toHaveLength(4);
  });
});

describe("privacy ratings follow PLAN 6 / S3 data (finding 4)", () => {
  it("pins each card", () => {
    expect(privacyFor("anthropic", undefined)).toEqual({ rating: "high", trains: "no", warn: false });
    expect(privacyFor("openai", undefined)).toEqual({ rating: "high", trains: "no", warn: false });
    expect(privacyFor("google", "paid")).toEqual({ rating: "medium_high", trains: "no", warn: false });
    expect(privacyFor("google", "free")).toEqual({ rating: "low", trains: "yes", warn: true });
    expect(privacyFor("google", "unknown")).toEqual({ rating: "low", trains: "unknown", warn: true });
    expect(privacyFor("google", undefined).rating).toBe("low");
    expect(privacyFor("deepseek", undefined)).toEqual({ rating: "low", trains: "unknown", warn: true });
    expect(privacyFor("openrouter", undefined)).toEqual({ rating: "medium_high", trains: "varies", warn: false });
  });
  it("rating values equal the S3 file", () => {
    // read-only copy of the S3 data lives on lane/s3 / main; when present in this tree, compare
    const p = join(__dirname, "../../crates/providers/data/privacy.json");
    if (!existsSync(p)) return;
    const prof = (JSON.parse(readFileSync(p, "utf8")) as { profiles: { key: string; rating: string; warn: boolean }[] }).profiles;
    const want = (key: string) => prof.find((x) => x.key === key)!;
    const norm = (r: string) => r.replace(/([a-z])([A-Z])/g, "$1_$2").toLowerCase();
    expect(norm(want("anthropic").rating)).toBe(privacyFor("anthropic", undefined).rating);
    expect(norm(want("gemini_paid").rating)).toBe(privacyFor("google", "paid").rating);
    expect(norm(want("gemini_free").rating)).toBe(privacyFor("google", "free").rating);
    expect(norm(want("deepseek").rating)).toBe(privacyFor("deepseek", undefined).rating);
    expect(norm(want("openrouter").rating)).toBe(privacyFor("openrouter", undefined).rating);
    expect(want("gemini_free").warn).toBe(privacyFor("google", "free").warn);
  });
  it("the warning says 'asks once each start' only while the setting is on", () => {
    expect(warnKey(true)).toBe("pv.warn.low.on");
    expect(warnKey(false)).toBe("pv.warn.low.off");
    for (const l of ["en", "he"]) {
      const s = JSON.parse(readFileSync(join(__dirname, `strings.${l}.json`), "utf8")) as Record<string, string>;
      expect(s["pv.warn.low.on"]).not.toBe(s["pv.warn.low.off"]);
    }
    const en = JSON.parse(readFileSync(join(__dirname, "strings.en.json"), "utf8")) as Record<string, string>;
    expect(en["pv.warn.low.off"]).toMatch(/switched off/);
    expect(en["pv.warn.low.off"]).not.toMatch(/asks you once/);
  });
});

describe("mock is not shipped in a production build (finding 5)", () => {
  const assets = join(__dirname, "../../dist/ui/assets");
  it("a normal build has no mock chunk and no mock strings", () => {
    if (!existsSync(assets)) return; // no build yet: check-all builds first
    const files = readdirSync(assets);
    expect(files.filter((f) => /^mock-/.test(f))).toEqual([]);
    for (const f of files.filter((x) => x.endsWith(".js"))) {
      expect(readFileSync(join(assets, f), "utf8"), f).not.toContain("settings mock: unknown command");
    }
  });
});

describe("re-review: edit during save is kept (item 1)", () => {
  const snap = base({ about_me: "first", block_rules: [{ pattern: "  a*  ", action: "never" }] });
  const normalized = normalizeSettings(snap);
  it("draft unchanged since the snapshot: takes the trimmed values, and is clean", () => {
    const r = reconcileAfterSave(structuredClone(snap), snap, normalized);
    expect(r.draft.block_rules[0]!.pattern).toBe("a*");
    expect(JSON.stringify(r.draft)).toBe(r.saved);
  });
  it("draft edited during the save: the newer draft is kept as is and stays unsaved", () => {
    const cur = { ...structuredClone(snap), about_me: "first plus edit during save" };
    const r = reconcileAfterSave(cur, snap, normalized);
    expect(r.draft.about_me).toBe("first plus edit during save");
    expect(r.draft).toEqual(cur);
    expect(r.saved).toBe(JSON.stringify(normalized));
    expect(JSON.stringify(r.draft)).not.toBe(r.saved);
  });
});

describe("re-review: timeouts (item 2)", () => {
  it("withTimeout rejects with code timeout and passes results through", async () => {
    vi.useFakeTimers();
    const hung = withTimeout(new Promise<never>(() => {}), 1000);
    const caught = hung.catch((e) => e);
    await vi.advanceTimersByTimeAsync(1001);
    expect(await caught).toEqual({ code: "timeout" });
    await expect(withTimeout(Promise.resolve(5), 1000)).resolves.toBe(5);
    vi.useRealTimers();
  });
  it("a hung hotkey check blocks with hotkey_failed and never saves", async () => {
    vi.useFakeTimers();
    const s = base();
    const { d, save } = deps(s, { timeoutMs: 1000 });
    d.checkHotkey = () => new Promise(() => {});
    const p = runSave(d);
    await vi.advanceTimersByTimeAsync(1001);
    expect(await p).toMatchObject({ kind: "blocked", reasons: ["hotkey_failed"] });
    expect(save).not.toHaveBeenCalled();
    vi.useRealTimers();
  });
  it("a hung settings_save returns a timeout error", async () => {
    vi.useFakeTimers();
    const s = base();
    const { d } = deps(s, { timeoutMs: 1000 });
    d.save = () => new Promise(() => {});
    const p = runSave(d);
    await vi.advanceTimersByTimeAsync(1001);
    expect(await p).toEqual({ kind: "error", error: { code: "timeout" } });
    vi.useRealTimers();
  });
});

describe("re-review: not-ok answer without a reason is a hard conflict (item 3)", () => {
  it("blocks", () => {
    expect(hasHardConflict({ ok: false, conflicts: [] })).toBe(true);
    const s = base();
    expect(blockingReasons(s, slotsFor(s, { main: { ok: false, conflicts: [] } }))).toContain("hotkey_conflict");
  });
  it("but ok:true and a warn-only conflict do not", () => {
    expect(hasHardConflict({ ok: true, conflicts: [] })).toBe(false);
    expect(hasHardConflict({ ok: false, conflicts: [{ kind: "in_use_by_other_app" }] })).toBe(false);
    expect(hasHardConflict(null)).toBe(false);
  });
  it("blocks in the fresh check too", async () => {
    const s = base();
    const { d, save, checkHotkey } = deps(s);
    checkHotkey.mockResolvedValue({ ok: false, conflicts: [] });
    expect(await runSave(d)).toMatchObject({ kind: "blocked", reasons: ["hotkey_conflict"] });
    expect(save).not.toHaveBeenCalled();
  });
});

describe("third review: save and delete never overlap (item 1)", () => {
  it("delete is refused while a save runs, and save while a delete runs", () => {
    const o = initialOps();
    const tok = beginSave(o);
    expect(tok).not.toBeNull();
    expect(beginDelete(o)).toBe(false);
    endSave(o, tok!, "ok");
    expect(beginDelete(o)).toBe(true);
    expect(beginSave(o)).toBeNull();
    endDelete(o);
    expect(beginSave(o)).not.toBeNull();
  });
  it("a save result that lands after a delete is dropped", () => {
    const o = initialOps();
    const tok = beginSave(o)!;
    endSave(o, tok, "timeout"); // the UI gave up on it, the call may still land
    expect(beginDelete(o)).toBe(true);
    endDelete(o);
    expect(endSave(o, tok, "ok")).toBe(false);
  });
  it("the delete button and the Enter path are blocked while a save runs", async () => {
    const del = vi.fn(async () => {});
    expect(canDelete("DELETE", "DELETE", true)).toBe(false); // App passes busy || saving
    expect(await runDelete({ typed: "DELETE", phrase: "DELETE", busy: true, del })).toEqual({ kind: "skipped" });
    expect(del).not.toHaveBeenCalled();
  });
});

describe("third review: after a timed-out save (item 2)", () => {
  it("the saved copy is unknown: Revert is off until a result is known", () => {
    const o = initialOps();
    expect(canRevert(o, true)).toBe(true);
    const tok = beginSave(o)!;
    expect(canRevert(o, true)).toBe(false); // while saving
    expect(endSave(o, tok, "timeout")).toBe(true);
    expect(o.saveUnknown).toBe(true);
    expect(canRevert(o, true)).toBe(false);
    const tok2 = beginSave(o)!;
    endSave(o, tok2, "ok");
    expect(o.saveUnknown).toBe(false);
    expect(canRevert(o, true)).toBe(true);
  });
  it("a plain error or a block keeps the old state known", () => {
    const o = initialOps();
    endSave(o, beginSave(o)!, "error");
    endSave(o, beginSave(o)!, "blocked");
    expect(o.saveUnknown).toBe(false);
  });
  it("Save is enabled only when dirty, not blocked, and no operation runs", () => {
    const o = initialOps();
    expect(canSave(o, true, false)).toBe(true);
    expect(canSave(o, false, false)).toBe(false);
    expect(canSave(o, true, true)).toBe(false);
    beginDelete(o);
    expect(canSave(o, true, false)).toBe(false);
  });
});

describe("third review: a second Save after a timeout supersedes the first (item 3)", () => {
  it("the older result is dropped and cannot change the state", () => {
    const o = initialOps();
    const t1 = beginSave(o)!;
    endSave(o, t1, "timeout");
    const t2 = beginSave(o)!;
    expect(o.saving).toBe(true);
    expect(endSave(o, t1, "ok")).toBe(false); // old call lands late
    expect(o.saving).toBe(true); // still the second save's turn
    expect(o.saveUnknown).toBe(true);
    expect(endSave(o, t2, "ok")).toBe(true);
    expect(o.saving).toBe(false);
    expect(o.saveUnknown).toBe(false);
  });
});

describe("third review: pins (item 4)", () => {
  it("call timeout is 12 s", () => {
    expect(CALL_TIMEOUT_MS).toBe(12_000);
  });
  it("save errors map to too_large / timeout / failed", () => {
    expect(describeSaveError({ code: "value_too_large", field: "hotkey" })).toEqual({ kind: "too_large", field: "hotkey" });
    expect(describeSaveError("settings value too large: about_me")).toEqual({ kind: "too_large", field: "about_me" });
    expect(describeSaveError({ code: "timeout" })).toEqual({ kind: "timeout" });
    expect(describeSaveError({ code: "io" })).toEqual({ kind: "failed" });
    expect(describeSaveError(undefined)).toEqual({ kind: "failed" });
  });
  it("the timeout message differs from the failed message in both languages", () => {
    for (const l of ["en", "he"]) {
      const s = JSON.parse(readFileSync(join(__dirname, `strings.${l}.json`), "utf8")) as Record<string, string>;
      expect(s["save.timeout"]).toBeTruthy();
      expect(s["save.timeout"]).not.toBe(s["save.failed"]);
    }
  });
  it("the background hotkey check is guarded by the timeout", async () => {
    vi.useFakeTimers();
    const g = guardedHotkeyCheck(() => new Promise(() => {}));
    const caught = g("main", "Ctrl+Alt+Q", null).catch((e) => e);
    await vi.advanceTimersByTimeAsync(CALL_TIMEOUT_MS + 1);
    expect(await caught).toEqual({ code: "timeout" });
    vi.useRealTimers();
  });
  it("App wires the guarded check (source pin)", () => {
    const app = readFileSync(join(__dirname, "App.svelte"), "utf8");
    // The guarded check now lives in the shared watcher (settings screen and wizard), which App builds on the real api.
    expect(app).toMatch(/createHotkeyWatch\(api\.hotkeyCheck/);
    expect(readFileSync(join(__dirname, "hotkey-watch.ts"), "utf8")).toMatch(/guardedHotkeyCheck\(check\)/);
    expect(app).toMatch(/describeSaveError/);
    expect(app).toMatch(/beginSave\(/);
    expect(app).toMatch(/beginDelete|onBeginDelete/);
  });
});
