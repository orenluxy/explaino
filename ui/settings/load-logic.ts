// Loading the screen. Only `settings_load` is fatal. Every other part falls back to a default and is
// reported in `failed`, so the user can still reach every section (including "delete everything") and retry.
import type { AppInfo, LanguageEntry, LoadedSettings, ProviderStatus } from "./types";

export type Part = "languages" | "providers" | "paused" | "info";

export interface LoadDeps {
  settingsLoad: () => Promise<LoadedSettings>;
  languagesList: () => Promise<LanguageEntry[]>;
  providersStatus: () => Promise<ProviderStatus[]>;
  capturePausedGet: () => Promise<boolean>;
  appInfo: () => Promise<AppInfo>;
}

/** Hebrew and English only: enough to choose a language when the real list did not load. */
export const FALLBACK_LANGUAGES: LanguageEntry[] = [
  { code: "he", english_name: "Hebrew", native_name: "עברית", dir: "rtl" },
  { code: "en", english_name: "English", native_name: "English", dir: "ltr" },
];

export interface Screen {
  loaded: LoadedSettings;
  languages: LanguageEntry[];
  statuses: ProviderStatus[];
  paused: boolean;
  info: AppInfo | null;
  failed: Part[];
}

export async function loadScreen(d: LoadDeps): Promise<Screen> {
  const loaded = await d.settingsLoad(); // throws: fatal
  const [l, p, z, i] = await Promise.allSettled([d.languagesList(), d.providersStatus(), d.capturePausedGet(), d.appInfo()]);
  const failed: Part[] = [];
  const pick = <T,>(r: PromiseSettledResult<T>, part: Part, fallback: T): T => {
    if (r.status === "fulfilled") return r.value;
    failed.push(part);
    return fallback;
  };
  return {
    loaded,
    languages: pick(l, "languages", FALLBACK_LANGUAGES),
    statuses: pick(p, "providers", [] as ProviderStatus[]),
    paused: pick(z, "paused", false),
    info: pick(i, "info", null as AppInfo | null),
    failed,
  };
}

/** The settings window is created once and only hidden. When it is shown again, the stored copy may be newer
 *  (the wizard saved a provider or hotkeys; another save ran). A save from the old draft would write the stale
 *  copy over it. So: reload on show, but only when there is nothing of the user's to lose. */
export function mayReloadOnShow(s: { phase: "loading" | "ready" | "failed"; dirty: boolean; saving: boolean; deleting: boolean }): boolean {
  return s.phase === "ready" && !s.dirty && !s.saving && !s.deleting;
}
