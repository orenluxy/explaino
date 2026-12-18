// Backend contract of the first-run wizard. The UI calls ONLY the typed functions in `api`; each is one Tauri
// command, called as invoke(name, args). The permission file src-tauri/capabilities/commands-wizard.json lists
// exactly these (a test in src-tauri/src/contract.rs compares). The settings screen's commands and types are
// reused on purpose: one definition of a key, a hotkey check and a save.
//
//  settings_load()                          -> LoadedSettings
//  settings_save({settings})                -> void
//  hotkey_check({slot, hotkey, other})      -> HotkeyReport
//  providers_status()                       -> ProviderStatus[]   key present / signed in. NEVER a key.
//  provider_key_save({provider, key})       -> void
//  provider_key_test({provider, key|null})  -> KeyTestResult
//  provider_key_delete({provider})          -> void
//  openrouter_sign_in()                     -> void               opens the browser OAuth
//  wizard_close()                           -> void               remembers "done" (finished OR skipped) and hides the window
//  ui_ready()                               -> void               the page rendered: the shell may now show the window
//
// Real transport: Tauri 2 `window.__TAURI_INTERNALS__.invoke`. `?mock=1` (only in a build made with VITE_MOCK=1)
// uses the settings screen's in-memory fake. Rejections: {code, field?, message?} or a plain string.
import { isMockRequested } from "../mock/backend";
import type { Invoke } from "../settings/ipc";
import type { HotkeyReport, HotkeySlot, KeyTestResult, LoadedSettings, ProviderId, ProviderStatus, Settings } from "../settings/types";

function tauriInvoke(): Invoke {
  const internals = (globalThis as { __TAURI_INTERNALS__?: { invoke?: Invoke } }).__TAURI_INTERNALS__;
  if (!internals?.invoke) throw new Error("backend not available");
  return (cmd, args) => internals.invoke!(cmd, args);
}

// The fake backend exists only in a build made with VITE_MOCK=1 (compile-time constant, like the settings screen).
const MOCK_BUILD = import.meta.env.VITE_MOCK === "1";

let transport: Promise<Invoke> | null = null;
function getTransport(): Promise<Invoke> {
  transport ??= MOCK_BUILD && isMockRequested()
    ? import("../settings/mock").then((m) => m.createSettingsMock(globalThis.location?.search ?? ""))
    : Promise.resolve().then(tauriInvoke);
  return transport;
}

async function call<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  const invoke = await getTransport();
  return (await invoke(cmd, args)) as T;
}

export const api = {
  settingsLoad: () => call<LoadedSettings>("settings_load"),
  settingsSave: (settings: Settings) => call<void>("settings_save", { settings }),
  hotkeyCheck: (slot: HotkeySlot, hotkey: string, other: string | null) =>
    call<HotkeyReport>("hotkey_check", { slot, hotkey, other }),
  providersStatus: () => call<ProviderStatus[]>("providers_status"),
  providerKeySave: (provider: ProviderId, key: string) => call<void>("provider_key_save", { provider, key }),
  providerKeyTest: (provider: ProviderId, key: string | null) => call<KeyTestResult>("provider_key_test", { provider, key }),
  providerKeyDelete: (provider: ProviderId) => call<void>("provider_key_delete", { provider }),
  openrouterSignIn: () => call<void>("openrouter_sign_in"),
  wizardClose: () => call<void>("wizard_close"),
  /** The page mounted: the shell shows the window only after this (no blank window). */
  uiReady: () => call<void>("ui_ready"),
};
export type WizardApi = typeof api;
