// The wizard's rules as plain TypeScript (no DOM): the steps, which provider counts as "the one to use",
// what Finish saves, and what Skip does. Wizard.svelte only draws `state()` and forwards clicks.
import { emptySlot, runSave, type Slots } from "../settings/save-logic";
import type { LoadedSettings, ProviderId, ProviderStatus, Settings } from "../settings/types";
import type { WizardApi } from "./ipc";

export type Step = "welcome" | "connect" | "hotkeys";
export const STEPS: readonly Step[] = ["welcome", "connect", "hotkeys"];

/** Direct providers in the order the settings screen lists them, then the sign-in route. */
const PROVIDER_ORDER: ProviderId[] = ["anthropic", "openai", "google", "deepseek", "openrouter"];

export const isConfigured = (s: ProviderStatus): boolean => s.has_key || s.signed_in;
export const anyConfigured = (statuses: ProviderStatus[]): boolean => statuses.some(isConfigured);

/** The provider to store in settings: the one the user just set up, else the one already chosen, else the first set up. */
export function pickProvider(statuses: ProviderStatus[], preferred: ProviderId | null, current: ProviderId | null): ProviderId | null {
  const ok = (p: ProviderId | null): p is ProviderId => p !== null && statuses.some((s) => s.provider === p && isConfigured(s));
  if (ok(preferred)) return preferred;
  if (ok(current)) return current;
  return PROVIDER_ORDER.find((p) => ok(p)) ?? null;
}

/** The two button rules as functions of the state, so a component can derive them reactively. */
export const canNextOf = (s: WizardState): boolean =>
  s.phase === "ready" && !s.busy && (s.step === "welcome" || (s.step === "connect" && anyConfigured(s.statuses)));
// Finish needs a provider AND the main hotkey: without them the app cannot do anything.
export const canFinishOf = (s: WizardState): boolean =>
  s.phase === "ready" && !s.busy && s.step === "hotkeys" && anyConfigured(s.statuses) && s.hotkey.trim() !== "";

export type WizardError = "load" | "signin" | "save" | "hotkey" | null;

export interface WizardState {
  phase: "loading" | "ready" | "failed" | "closed";
  step: Step;
  statuses: ProviderStatus[];
  settings: Settings | null;
  /** The provider the user acted on last (a saved key, a sign-in). */
  preferred: ProviderId | null;
  hotkey: string;
  region: string | null;
  busy: boolean;
  error: WizardError;
}

export interface Wizard {
  state(): WizardState;
  subscribe(fn: (s: WizardState) => void): () => void;
  load(): Promise<void>;
  /** After a card saved or deleted a key: read the statuses again. `provider` = the card that changed. */
  refresh(provider?: ProviderId): Promise<void>;
  signIn(): Promise<void>;
  prefer(provider: ProviderId): void;
  setHotkey(v: string | null): void;
  setRegion(v: string | null): void;
  canNext(): boolean;
  canFinish(): boolean;
  next(): void;
  back(): void;
  /** "Skip": remember "done" and close. Always allowed, in every phase. */
  skip(): Promise<void>;
  /** "Finish": save provider and hotkeys, then remember "done" and close. */
  finish(): Promise<void>;
}

export function createWizard(api: Pick<WizardApi, "settingsLoad" | "settingsSave" | "providersStatus" | "openrouterSignIn" | "hotkeyCheck" | "wizardClose">): Wizard {
  let s: WizardState = {
    phase: "loading", step: "welcome", statuses: [], settings: null, preferred: null, hotkey: "", region: null, busy: false, error: null,
  };
  const subs = new Set<(x: WizardState) => void>();
  const set = (patch: Partial<WizardState>) => {
    s = { ...s, ...patch };
    for (const f of subs) f(s);
  };

  const readStatuses = async (): Promise<ProviderStatus[] | null> => {
    try { return await api.providersStatus(); } catch { return null; }
  };

  async function close(): Promise<void> {
    set({ busy: true });
    try {
      await api.wizardClose();
    } catch {
      // The window is hidden by the shell even when the "done" note could not be written; nothing to show here.
    }
    set({ phase: "closed", busy: false });
  }

  const canNext = () => canNextOf(s);
  const canFinish = () => canFinishOf(s);

  return {
    state: () => s,
    subscribe(fn) {
      subs.add(fn);
      return () => subs.delete(fn);
    },
    async load() {
      set({ phase: "loading", error: null });
      let loaded: LoadedSettings;
      try {
        loaded = await api.settingsLoad();
      } catch {
        set({ phase: "failed", error: "load" });
        return;
      }
      const statuses = (await readStatuses()) ?? [];
      set({
        phase: "ready", settings: loaded.settings, statuses,
        hotkey: loaded.settings.hotkey, region: loaded.settings.region_hotkey,
      });
    },
    async refresh(provider) {
      const statuses = await readStatuses();
      if (statuses) set({ statuses, preferred: provider ?? s.preferred, error: null });
    },
    async signIn() {
      set({ busy: true, error: null });
      try {
        await api.openrouterSignIn();
      } catch {
        set({ busy: false, error: "signin" });
        return;
      }
      const statuses = await readStatuses();
      set({ busy: false, ...(statuses ? { statuses } : {}), preferred: "openrouter" });
    },
    prefer: (provider) => set({ preferred: provider }),
    setHotkey: (v) => set({ hotkey: v ?? "", error: null }),
    setRegion: (v) => set({ region: v && v.trim() !== "" ? v : null, error: null }),
    canNext,
    canFinish,
    next() {
      const i = STEPS.indexOf(s.step);
      if (canNext() && i < STEPS.length - 1) set({ step: STEPS[i + 1]!, error: null });
    },
    back() {
      const i = STEPS.indexOf(s.step);
      if (!s.busy && i > 0) set({ step: STEPS[i - 1]!, error: null });
    },
    skip: close,
    async finish() {
      if (!canFinish() || !s.settings) return;
      set({ busy: true, error: null });
      // Start from what is stored now, not from the copy read at start: the settings window may have saved since.
      let base: Settings;
      try {
        base = (await api.settingsLoad()).settings;
      } catch {
        set({ busy: false, error: "save" });
        return;
      }
      const draft: Settings = {
        ...base,
        provider: pickProvider(s.statuses, s.preferred, base.provider),
        hotkey: s.hotkey,
        region_hotkey: s.region,
      };
      // `runSave` is the settings screen's only path to `settings_save`: it checks both hotkeys with the backend first.
      const slots: Slots = { main: emptySlot(), region: emptySlot() };
      const out = await runSave({ draft, slots, saving: false, checkHotkey: api.hotkeyCheck, save: api.settingsSave });
      if (out.kind === "saved") {
        await close();
      } else if (out.kind === "blocked") {
        set({ busy: false, error: "hotkey" });
      } else {
        set({ busy: false, error: "save" });
      }
    },
  };
}
