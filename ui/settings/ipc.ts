// Backend contract of the settings screen (T12). The UI calls ONLY the typed functions in `api`.
// Each function is one Tauri command, called as invoke(name, args). Names, args and results:
//
//  settings_load()                          -> LoadedSettings      crates/settings `load` + `Loaded.dropped_secret_fields`
//  settings_save({settings})                -> void                `save`; rejects {code:"value_too_large", field} for ValueTooLarge(field)
//  languages_list()                         -> LanguageEntry[]     crates/prompt/data/languages.json
//  hotkey_check({slot, hotkey, other})      -> HotkeyReport        conflict report; `other` = the other slot's text (or null)
//  providers_status()                       -> ProviderStatus[]    key present / signed in. NEVER a key.
//  provider_key_save({provider, key})       -> void                key goes to the secret store only
//  provider_key_test({provider, key|null})  -> KeyTestResult       key = typed key to test before saving, null = test the saved key
//  provider_key_delete({provider})          -> void
//  openrouter_sign_in()                     -> void                opens the browser OAuth; UI re-reads providers_status after
//  capture_paused_get() / capture_paused_set({paused}) -> boolean / void   tray "pause capture" state, not part of Settings
//  alive_ping_preview()                     -> string              the exact JSON text of the next daily ping
//  delete_everything()                      -> void                history, settings, secrets, alive id; rejects with {code, message}
//  app_info()                               -> AppInfo             version + last update date
//  open_selftest()                          -> void                opens the T15 window (this screen only links to it)
//
// Real transport: Tauri 2 `window.__TAURI_INTERNALS__.invoke` (no npm dependency; UNVERIFIED until the first Windows run).
// `?mock=1` (only in a build made with VITE_MOCK=1): ./mock.ts implements every command in memory.
// Rejections: {code, field?, message?} or a plain string; `toIpcError` normalises both.
import { isMockRequested } from "../mock/backend";
import type {
  AppInfo, HotkeyReport, HotkeySlot, KeyTestResult, LanguageEntry, LoadedSettings, ProviderId, ProviderStatus, Settings,
} from "./types";

export type Invoke = (cmd: string, args?: Record<string, unknown>) => Promise<unknown>;

function tauriInvoke(): Invoke {
  const internals = (globalThis as { __TAURI_INTERNALS__?: { invoke?: Invoke } }).__TAURI_INTERNALS__;
  if (!internals?.invoke) throw new Error("backend not available");
  return (cmd, args) => internals.invoke!(cmd, args);
}

// The fake backend exists only in a build made with VITE_MOCK=1 (used by dom-check). In a normal build this
// constant is false at compile time, the import below is removed, and `?mock=1` does nothing.
const MOCK_BUILD = import.meta.env.VITE_MOCK === "1";

let transport: Promise<Invoke> | null = null;
function getTransport(): Promise<Invoke> {
  transport ??= MOCK_BUILD && isMockRequested()
    ? import("./mock").then((m) => m.createSettingsMock(globalThis.location?.search ?? ""))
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
  languagesList: () => call<LanguageEntry[]>("languages_list"),
  hotkeyCheck: (slot: HotkeySlot, hotkey: string, other: string | null) =>
    call<HotkeyReport>("hotkey_check", { slot, hotkey, other }),
  providersStatus: () => call<ProviderStatus[]>("providers_status"),
  providerKeySave: (provider: ProviderId, key: string) => call<void>("provider_key_save", { provider, key }),
  providerKeyTest: (provider: ProviderId, key: string | null) => call<KeyTestResult>("provider_key_test", { provider, key }),
  providerKeyDelete: (provider: ProviderId) => call<void>("provider_key_delete", { provider }),
  openrouterSignIn: () => call<void>("openrouter_sign_in"),
  capturePausedGet: () => call<boolean>("capture_paused_get"),
  capturePausedSet: (paused: boolean) => call<void>("capture_paused_set", { paused }),
  alivePingPreview: () => call<string>("alive_ping_preview"),
  deleteEverything: () => call<void>("delete_everything"),
  appInfo: () => call<AppInfo>("app_info"),
  openSelftest: () => call<void>("open_selftest"),
  /** The page mounted: tells the shell the UI rendered (feeds the update health check). */
  uiReady: () => call<void>("ui_ready"),
};
export type Api = typeof api;
/** The four commands a provider card uses. The first-run wizard has its own `api` with these and no more. */
export type ProviderApi = Pick<Api, "providerKeySave" | "providerKeyTest" | "providerKeyDelete" | "openrouterSignIn">;
