import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { createSettingsMock, defaultSettings } from "../settings/mock";
import type { HotkeyReport, ProviderId, ProviderStatus, Settings } from "../settings/types";
import { anyConfigured, createWizard, pickProvider } from "./controller";
import { api as realApi } from "./ipc";

const st = (provider: ProviderId, on = false): ProviderStatus => ({ provider, has_key: on && provider !== "openrouter", signed_in: on && provider === "openrouter" });
const NONE: ProviderStatus[] = (["anthropic", "openai", "google", "deepseek", "openrouter"] as ProviderId[]).map((p) => st(p));
const withOn = (...on: ProviderId[]): ProviderStatus[] => NONE.map((s) => (on.includes(s.provider) ? st(s.provider, true) : s));

/** A fake backend: records every call, keeps one settings object and the provider statuses. */
function fake(init: { statuses?: ProviderStatus[]; settings?: Partial<Settings>; hotkeyReport?: HotkeyReport; signInFails?: boolean; saveFails?: boolean } = {}) {
  const calls: string[] = [];
  let statuses = init.statuses ?? NONE;
  let settings: Settings = { ...defaultSettings(), ...init.settings };
  const saved: Settings[] = [];
  const api = {
    settingsLoad: async () => { calls.push("settings_load"); return { settings: structuredClone(settings), status: "loaded" as const, dropped_secret_fields: [] }; },
    settingsSave: async (s: Settings) => { calls.push("settings_save"); if (init.saveFails) throw { code: "io" }; settings = structuredClone(s); saved.push(s); },
    providersStatus: async () => { calls.push("providers_status"); return statuses; },
    openrouterSignIn: async () => { calls.push("openrouter_sign_in"); if (init.signInFails) throw { code: "io" }; statuses = withOn("openrouter"); },
    hotkeyCheck: async () => { calls.push("hotkey_check"); return init.hotkeyReport ?? { ok: true, conflicts: [] }; },
    wizardClose: async () => { calls.push("wizard_close"); },
  };
  return { api, calls, saved, setStatuses: (s: ProviderStatus[]) => { statuses = s; }, settings: () => settings };
}

describe("wizard steps", () => {
  it("starts on the welcome step; Next moves forward, Back moves back", async () => {
    const f = fake();
    const w = createWizard(f.api);
    await w.load();
    expect(w.state()).toMatchObject({ phase: "ready", step: "welcome" });
    expect(w.canNext()).toBe(true);
    w.next();
    expect(w.state().step).toBe("connect");
    w.back();
    expect(w.state().step).toBe("welcome");
  });

  it("the connect step cannot be left with Next until a provider is set up", async () => {
    const f = fake();
    const w = createWizard(f.api);
    await w.load();
    w.next();
    expect(w.canNext()).toBe(false);
    w.next();
    expect(w.state().step).toBe("connect");
    // a key saved by a card
    f.setStatuses(withOn("openai"));
    await w.refresh("openai");
    expect(w.canNext()).toBe(true);
    w.next();
    expect(w.state().step).toBe("hotkeys");
  });

  it("one click sign-in with OpenRouter configures the provider and unlocks Next", async () => {
    const f = fake();
    const w = createWizard(f.api);
    await w.load();
    w.next();
    await w.signIn();
    expect(f.calls).toContain("openrouter_sign_in");
    expect(w.state().preferred).toBe("openrouter");
    expect(anyConfigured(w.state().statuses)).toBe(true);
    expect(w.canNext()).toBe(true);
  });

  it("a failed sign-in shows an error and stays on the step", async () => {
    const f = fake({ signInFails: true });
    const w = createWizard(f.api);
    await w.load();
    w.next();
    await w.signIn();
    expect(w.state()).toMatchObject({ step: "connect", error: "signin", busy: false });
    expect(w.canNext()).toBe(false);
  });
});

describe("a configured state finishes", () => {
  it("already configured: connect -> hotkeys -> Finish saves provider and hotkey, then closes", async () => {
    const f = fake({ statuses: withOn("anthropic") });
    const w = createWizard(f.api);
    await w.load();
    w.next();
    expect(w.canNext()).toBe(true);
    w.next();
    expect(w.state().step).toBe("hotkeys");
    expect(w.canFinish()).toBe(false); // no hotkey yet
    w.setHotkey("Ctrl+Shift+E");
    expect(w.canFinish()).toBe(true);
    await w.finish();
    expect(f.saved).toHaveLength(1);
    expect(f.saved[0]).toMatchObject({ provider: "anthropic", hotkey: "Ctrl+Shift+E", region_hotkey: null });
    expect(f.calls.indexOf("settings_save")).toBeLessThan(f.calls.indexOf("wizard_close"));
    expect(w.state().phase).toBe("closed");
  });

  it("the region hotkey is optional and saved when set", async () => {
    const f = fake({ statuses: withOn("google") });
    const w = createWizard(f.api);
    await w.load();
    w.next(); w.next();
    w.setHotkey("Ctrl+Shift+E");
    w.setRegion("Ctrl+Shift+R");
    await w.finish();
    expect(f.saved[0]).toMatchObject({ provider: "google", hotkey: "Ctrl+Shift+E", region_hotkey: "Ctrl+Shift+R" });
  });

  it("the provider just set up wins over an older choice; an old choice stays when still configured", () => {
    expect(pickProvider(withOn("anthropic", "openai"), "openai", "anthropic")).toBe("openai");
    expect(pickProvider(withOn("anthropic", "openai"), null, "anthropic")).toBe("anthropic");
    expect(pickProvider(withOn("openai"), null, "anthropic")).toBe("openai"); // the old key is gone
    expect(pickProvider(NONE, "openai", "anthropic")).toBeNull();
  });

  it("Finish keeps every other stored setting (it starts from the stored copy)", async () => {
    const f = fake({ statuses: withOn("deepseek"), settings: { about_me: "x", level: "university" } });
    const w = createWizard(f.api);
    await w.load();
    w.next(); w.next();
    w.setHotkey("Alt+F9");
    await w.finish();
    expect(f.saved[0]).toMatchObject({ about_me: "x", level: "university", provider: "deepseek" });
  });

  it("a hotkey the backend refuses blocks Finish: nothing is saved, the wizard stays open", async () => {
    const f = fake({ statuses: withOn("anthropic"), hotkeyReport: { ok: false, conflicts: [{ kind: "os_reserved" }] } });
    const w = createWizard(f.api);
    await w.load();
    w.next(); w.next();
    w.setHotkey("Win+L");
    await w.finish();
    expect(f.saved).toHaveLength(0);
    expect(f.calls).not.toContain("wizard_close");
    expect(w.state()).toMatchObject({ phase: "ready", error: "hotkey", busy: false });
  });

  it("a failed save keeps the wizard open with an error", async () => {
    const f = fake({ statuses: withOn("anthropic"), saveFails: true });
    const w = createWizard(f.api);
    await w.load();
    w.next(); w.next();
    w.setHotkey("Ctrl+Shift+E");
    await w.finish();
    expect(w.state()).toMatchObject({ phase: "ready", error: "save" });
    expect(f.calls).not.toContain("wizard_close");
  });

  it("Finish is not offered without a provider, even with a hotkey", async () => {
    const f = fake();
    const w = createWizard(f.api);
    await w.load();
    w.setHotkey("Ctrl+Shift+E");
    expect(w.canFinish()).toBe(false);
  });
});

describe("skip", () => {
  it("is allowed on every step, saves no settings and closes (the backend remembers 'done')", async () => {
    for (const steps of [0, 1, 2]) {
      const f = fake({ statuses: withOn("anthropic") });
      const w = createWizard(f.api);
      await w.load();
      for (let i = 0; i < steps; i++) w.next();
      await w.skip();
      expect(f.calls).toContain("wizard_close");
      expect(f.calls).not.toContain("settings_save");
      expect(w.state().phase).toBe("closed");
    }
  });

  it("works when settings could not even be read", async () => {
    const f = fake();
    f.api.settingsLoad = async () => { throw { code: "io" }; };
    const w = createWizard(f.api);
    await w.load();
    expect(w.state()).toMatchObject({ phase: "failed", error: "load" });
    await w.skip();
    expect(f.calls).toContain("wizard_close");
    expect(w.state().phase).toBe("closed");
  });
});

describe("wiring", () => {
  it("the page's commands are the ones in its capability file", () => {
    const ipc = readFileSync(new URL("./ipc.ts", import.meta.url), "utf8");
    const cap = JSON.parse(readFileSync(new URL("../../src-tauri/capabilities/commands-wizard.json", import.meta.url), "utf8")) as { permissions: string[] };
    const called = [...ipc.matchAll(/call<[^>]*>\("([a-z_]+)"/g)].map((m) => `allow-${m[1]!.replace(/_/g, "-")}`).sort();
    expect(called.length).toBeGreaterThanOrEqual(9);
    expect([...cap.permissions].sort()).toEqual(called);
  });

  it("both languages have the same keys", () => {
    const he = JSON.parse(readFileSync(new URL("./strings.he.json", import.meta.url), "utf8")) as Record<string, string>;
    const en = JSON.parse(readFileSync(new URL("./strings.en.json", import.meta.url), "utf8")) as Record<string, string>;
    expect(Object.keys(he).sort()).toEqual(Object.keys(en).sort());
    expect(Object.keys(en).length).toBeGreaterThan(20);
  });

  it("every wizard text the screen asks for exists, and so does every shared one it borrows", () => {
    const read = (f: string) => JSON.parse(readFileSync(new URL(f, import.meta.url), "utf8")) as Record<string, string>;
    const src = ["./Wizard.svelte", "../settings/ProviderCard.svelte", "../settings/HotkeyPicker.svelte"].map((f) => readFileSync(new URL(f, import.meta.url), "utf8")).join("\n");
    for (const lang of ["he", "en"]) {
      const have = { ...read(`../settings/strings.${lang}.json`), ...read(`./strings.${lang}.json`) };
      // Plain `t("key")` and `t("key", {...})` uses; template keys (`pv.name.${id}`) are covered by their families.
      const used = [...src.matchAll(/\bt\("([a-z_.]+)"/g)].map((m) => m[1]!);
      const missing = used.filter((k) => !(k in have));
      expect(missing, `${lang}: ${missing.join(", ")}`).toEqual([]);
    }
  });

  it("the settings fake backend knows wizard_close and keeps the flag", async () => {
    const invoke = createSettingsMock("?scenario=nokeys");
    await invoke("wizard_close");
    const l = (await invoke("settings_load")) as { settings: Settings };
    expect(l.settings.wizard_done).toBe(true);
    expect(realApi.wizardClose).toBeTypeOf("function");
  });
});
