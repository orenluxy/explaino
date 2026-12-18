// Full in-memory fake of the settings backend for `?mock=1` (the browser and the tests).
// Scenarios, comma separated in `?scenario=`: dropped (legacy key fields were dropped on load),
// googlepaid (Google key tier is paid), failparts (languages/providers/paused/app_info reject), slowsave (settings_save takes 1 s), hangsave / hangcheck (settings_save / hotkey_check never answer), slowdelete (delete_everything takes 1 s), failcheck (hotkey_check rejects), keysavefail (provider_key_save rejects), corrupt (settings file was recovered), toolarge (every save answers ValueTooLarge(about_me)),
// nostore (the build has no update client: the update switch is hidden),
// conflict (hotkey_check reports a clash), dark / light (start with that appearance), nokeys (nothing saved), slow (every call waits 400 ms).
// Keys typed into the fake are kept in a closure only and never returned.
import languages from "../../crates/prompt/data/languages.json";
import type { Invoke } from "./ipc";
import type {
  BlockRule, HotkeyReport, KeyTestResult, LoadedSettings, ProviderId, ProviderStatus, Settings,
} from "./types";

export function defaultSettings(): Settings {
  return {
    schema_version: 1, ui_language: "he", appearance: "system", glass: "full", language_mode: "same_as_text",
    level: "highschool", depth_start: "one", about_me: "", provider: null, hotkey: "", region_hotkey: null,
    preview_before_send: false, confirm_low_privacy: true, redaction: true, history_mode: "off", block_rules: [],
    alive_ping: true, auto_update: true, wizard_done: false,
  };
}

const SHIPPED_RULES: BlockRule[] = [
  { pattern: "keepass*", action: "never" },
  { pattern: "*bank*", action: "ask_first" },
];

export function createSettingsMock(search: string): Invoke {
  const scenarios = new Set((new URLSearchParams(search).get("scenario") ?? "").split(",").filter(Boolean));
  const keys = new Map<ProviderId, string>();
  let settings: Settings = { ...defaultSettings(), hotkey: "Ctrl+Shift+E", block_rules: SHIPPED_RULES.map((r) => ({ ...r })) };
  if (!scenarios.has("nokeys")) {
    keys.set("anthropic", "mock-key-not-real");
    settings.provider = "anthropic";
  }
  if (scenarios.has("dark")) settings.appearance = "dark";
  if (scenarios.has("light")) settings.appearance = "light";
  let signedIn = false;
  let paused = false;
  // Test hook (mock build only): change the stored copy behind the page's back, like another window's save.
  (globalThis as { __mockStore?: unknown }).__mockStore = { patch: (p: Partial<Settings>) => { settings = { ...settings, ...p }; } };
  const wait = () => new Promise<void>((r) => setTimeout(r, scenarios.has("slow") ? 400 : 0));

  const status = (): ProviderStatus[] =>
    (["anthropic", "openai", "google", "deepseek", "openrouter"] as ProviderId[]).map((provider) => ({
      provider,
      has_key: keys.has(provider),
      signed_in: provider === "openrouter" && signedIn,
      ...(provider === "google" ? { tier: scenarios.has("googlepaid") ? ("paid" as const) : ("unknown" as const) } : {}),
    }));

  return async (cmd, args = {}) => {
    await wait();
    if (scenarios.has("failparts") && ["languages_list", "providers_status", "capture_paused_get", "app_info"].includes(cmd)) {
      throw { code: "io", message: "mock failure" };
    }
    switch (cmd) {
      case "settings_load": {
        const out: LoadedSettings = {
          settings: structuredClone(settings),
          status: scenarios.has("corrupt") ? "recovered_from_corrupt" : "loaded",
          dropped_secret_fields: scenarios.has("dropped") ? ["providers.openai.api_key", "legacy_token"] : [],
        };
        return out;
      }
      case "settings_save": {
        if (scenarios.has("hangsave")) await new Promise(() => {});
        if (scenarios.has("slowsave")) await new Promise((r) => setTimeout(r, 1000));
        if (scenarios.has("toolarge")) throw { code: "value_too_large", field: "about_me" };
        settings = structuredClone(args.settings as Settings);
        return undefined;
      }
      case "languages_list": return languages;
      case "hotkey_check": {
        if (scenarios.has("failcheck")) throw { code: "io" };
        if (scenarios.has("hangcheck")) await new Promise(() => {});
        const hotkey = String(args.hotkey ?? "");
        const r: HotkeyReport = { ok: true, conflicts: [] };
        if (hotkey !== "" && scenarios.has("conflict")) {
          r.ok = false;
          r.conflicts.push({ kind: "in_use_by_other_app" });
        } else if (hotkey === "Ctrl+Alt+Delete" || hotkey === "Win+L" || hotkey === "Ctrl+Alt+R") {
          r.ok = false;
          r.conflicts.push({ kind: "os_reserved" });
        }
        return r;
      }
      case "providers_status": return status();
      case "provider_key_save": {
        if (scenarios.has("keysavefail")) throw { code: "io" };
        const key = String(args.key ?? "");
        if (key === "") throw { code: "empty_value" };
        keys.set(args.provider as ProviderId, key);
        return undefined;
      }
      case "provider_key_test": {
        const key = (args.key as string | null) ?? keys.get(args.provider as ProviderId) ?? "";
        const res: KeyTestResult = key.includes("bad") ? { ok: false, error: "auth" } : key === "" ? { ok: false, error: "other" } : { ok: true };
        return res;
      }
      case "provider_key_delete": {
        keys.delete(args.provider as ProviderId);
        if (args.provider === "openrouter") signedIn = false;
        return undefined;
      }
      case "openrouter_sign_in": signedIn = true; settings = { ...settings, provider: "openrouter" }; return undefined; // like the backend: signing in makes it the stored provider
      case "capture_paused_get": return paused;
      case "capture_paused_set": paused = Boolean(args.paused); return undefined;
      case "alive_ping_preview":
        return '{"install_id":"3f9c1e5a7b2d4c68a0e1f3b5d7c9a2e4","app_version":"0.1.0","os_build_major":22631,"ui_language":"' + settings.ui_language + '"}';
      case "delete_everything": {
        if (scenarios.has("slowdelete")) await new Promise((r) => setTimeout(r, 1000));
        keys.clear(); signedIn = false; paused = false;
        settings = defaultSettings();
        return undefined;
      }
      case "app_info": return { version: "0.1.0", updated_date: "2026-11-30", updates_available: !scenarios.has("nostore") };
      case "wizard_close": settings = { ...settings, wizard_done: true }; return undefined;
      case "open_selftest": {
        const l = new URLSearchParams(search);
        globalThis.location.assign(`../selftest/index.html?${l.toString()}`);
        return undefined;
      }
      default: throw new Error(`settings mock: unknown command "${cmd}"`);
    }
  };
}
