// Mirror of crates/contracts (Settings and friends) as the UI sees them over IPC.
// Wire names are the serde names in crates/contracts/src/lib.rs. Keep in sync by hand (contracts are frozen).

export type UiLanguage = "he" | "en";
export type Appearance = "light" | "dark" | "system";
export type GlassMode = "full" | "reduced" | "off";
export type HistoryMode = "off" | "encrypted" | "keep_nothing";
export type Level = "grade1" | "highschool" | "university" | "professional";
export type Stage = "one" | "more" | "full";
export type BlockAction = "never" | "ask_first" | "allow";
export type ProviderId = "anthropic" | "openai" | "google" | "deepseek" | "openrouter" | "chatgpt_sign_in";
/** serde: `{"always":"he"}`, `"same_as_text"`, `"ask_each_time"`. */
export type LanguageMode = { always: string } | "same_as_text" | "ask_each_time";

export interface BlockRule {
  pattern: string;
  action: BlockAction;
}

export interface Settings {
  schema_version: number;
  ui_language: UiLanguage;
  appearance: Appearance;
  glass: GlassMode;
  language_mode: LanguageMode;
  level: Level;
  depth_start: Stage;
  about_me: string;
  provider: ProviderId | null;
  hotkey: string;
  region_hotkey: string | null;
  preview_before_send: boolean;
  confirm_low_privacy: boolean;
  redaction: boolean;
  history_mode: HistoryMode;
  block_rules: BlockRule[];
  alive_ping: boolean;
  /** Silent automatic updates (default on). Off: no check, no download, no install. */
  auto_update: boolean;
  /** The first-run wizard was finished or skipped. The settings page only carries it through a save. */
  wizard_done: boolean;
}

/** `LoadStatus` of crates/settings, flattened to a string for the UI. */
export type LoadStatus = "no_file" | "loaded" | "migrated" | "from_newer_version" | "recovered_from_corrupt";

export interface LoadedSettings {
  settings: Settings;
  status: LoadStatus;
  /** NAMES (dotted paths, never values) of key-like fields dropped on load. Non-empty = user must re-enter that key. */
  dropped_secret_fields: string[];
}

/** One row of crates/prompt/data/languages.json. */
export interface LanguageEntry {
  code: string;
  english_name: string;
  native_name: string;
  dir: "rtl" | "ltr";
  script_note?: string;
}

export type HotkeySlot = "main" | "region";

export type HotkeyConflictKind = "invalid" | "os_reserved" | "in_use_by_other_app" | "same_as_other_hotkey";
export interface HotkeyConflict {
  kind: HotkeyConflictKind | string;
  detail?: string;
}
export interface HotkeyReport {
  ok: boolean;
  conflicts: HotkeyConflict[];
}

/** What the UI may know about a provider. Never contains a key. */
export interface ProviderStatus {
  provider: ProviderId;
  has_key: boolean;
  /** OpenRouter: signed in through the browser. Others: always false. */
  signed_in: boolean;
  /** Google only: key tier as the backend knows it. Missing or "unknown" is rated like a free key (PLAN 6). */
  tier?: "paid" | "free" | "unknown";
}

export type KeyTestResult =
  | { ok: true }
  | {
      ok: false;
      // One cause class per answer, so "key rejected" (401) never stands for "model not available" (404).
      error:
        | "auth" | "permission" | "model_unavailable" | "wrong_key_kind" | "no_key" | "billing"
        | "rate_limited" | "network" | "server" | "unsupported" | "other";
    };

export interface AppInfo {
  version: string;
  /** ISO date `YYYY-MM-DD` of the last installed update, or null when never updated. */
  updated_date: string | null;
  /** False in a build without the update client (Store): the update switch is hidden. */
  updates_available: boolean;
}
