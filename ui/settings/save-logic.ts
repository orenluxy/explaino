// Save and delete decisions as pure, testable functions (no component test library exists).
// The components call these; they hold no rules of their own.
import { checkLimits } from "./limits";
import { validateRules } from "./globs";
import { isReserved, sameHotkey, validateHotkeyText } from "./hotkey";
import { confirmMatches } from "./i18n";
import { toIpcError } from "./errors";
import type { HotkeyReport, HotkeySlot, Settings } from "./types";

export interface SlotCheck {
  /** The hotkey text this state is about. A report for an older text is stale and does not count. */
  value: string | null;
  report: HotkeyReport | null;
  checking: boolean;
  /** hotkey_check rejected. */
  failed: boolean;
}
export type Slots = Record<HotkeySlot, SlotCheck>;
export const emptySlot = (): SlotCheck => ({ value: null, report: null, checking: false, failed: false });

export type Reason =
  | "not_ready" | "limits" | "rules" | "hotkey_text" | "hotkey_same"
  | "hotkey_checking" | "hotkey_failed" | "hotkey_conflict";

/** Conflicts that stop Save. `in_use_by_other_app` only warns: the user may close that program. */
export const HARD_CONFLICTS = ["invalid", "os_reserved", "same_as_other_hotkey"];
export function hasHardConflict(r: HotkeyReport | null): boolean {
  if (!r) return false;
  return r.conflicts.some((c) => HARD_CONFLICTS.includes(c.kind)) || (!r.ok && r.conflicts.length === 0);
}

const hotkeyOf = (s: Settings, slot: HotkeySlot): string | null => (slot === "main" ? s.hotkey || null : s.region_hotkey || null);

/** Problems that need no backend call. */
export function structuralReasons(s: Settings): Reason[] {
  const out: Reason[] = [];
  if (checkLimits(s).length) out.push("limits");
  if (validateRules(s.block_rules).some((p) => p !== null)) out.push("rules");
  if ((s.hotkey && validateHotkeyText(s.hotkey)) || (s.region_hotkey && validateHotkeyText(s.region_hotkey)) ||
      (s.hotkey && isReserved(s.hotkey)) || (s.region_hotkey && isReserved(s.region_hotkey))) out.push("hotkey_text");
  if (sameHotkey(s.hotkey, s.region_hotkey)) out.push("hotkey_same");
  return out;
}

/** Everything that blocks the Save button right now, including in-flight, stale and failed hotkey checks. */
export function blockingReasons(s: Settings, slots: Slots, ready = true): Reason[] {
  if (!ready) return ["not_ready"];
  const out = structuralReasons(s);
  for (const slot of ["main", "region"] as HotkeySlot[]) {
    const v = hotkeyOf(s, slot);
    if (!v) continue;
    const st = slots[slot];
    if (st.checking || st.value !== v) out.push("hotkey_checking");
    else if (st.failed) out.push("hotkey_failed");
    else if (hasHardConflict(st.report)) out.push("hotkey_conflict");
  }
  return [...new Set(out)];
}

/** Trim what the user may have padded. Rule patterns and hotkeys are stored without outer spaces. */
export function normalizeSettings(s: Settings): Settings {
  return {
    ...s,
    hotkey: s.hotkey.trim(),
    region_hotkey: s.region_hotkey === null || s.region_hotkey.trim() === "" ? null : s.region_hotkey.trim(),
    block_rules: s.block_rules.map((r) => ({ ...r, pattern: r.pattern.trim() })),
  };
}

export const CALL_TIMEOUT_MS = 12_000;

/** Rejects with `{code:"timeout"}` if `p` has not settled in `ms`. The late result, if any, is ignored. */
export function withTimeout<T>(p: Promise<T>, ms: number): Promise<T> {
  return new Promise<T>((resolve, reject) => {
    const timer = setTimeout(() => reject({ code: "timeout" }), ms);
    p.then(
      (v) => { clearTimeout(timer); resolve(v); },
      (e) => { clearTimeout(timer); reject(e); },
    );
  });
}

/**
 * After a save: what the draft and the "saved" copy become. The draft is NEVER replaced by the pre-save
 * snapshot when the user kept typing: then the newer draft stays and shows as unsaved. If nothing changed
 * meanwhile, the draft takes the normalized (trimmed) values.
 */
export function reconcileAfterSave(current: Settings, snapshot: Settings, normalized: Settings): { draft: Settings; saved: string } {
  const unchanged = JSON.stringify(current) === JSON.stringify(snapshot);
  return { draft: unchanged ? normalized : current, saved: JSON.stringify(normalized) };
}

export type SaveOutcome =
  | { kind: "busy" }
  | { kind: "blocked"; reasons: Reason[]; fresh: Partial<Record<HotkeySlot, SlotCheck>> }
  | { kind: "saved"; settings: Settings; fresh: Partial<Record<HotkeySlot, SlotCheck>> }
  | { kind: "error"; error: unknown };

export interface SaveDeps {
  draft: Settings;
  slots: Slots;
  /** A save is already running (double click). */
  saving: boolean;
  ready?: boolean;
  /** Per backend call, ms. A hung call ends as "failed, try again" instead of waiting forever. Default 12 s. */
  timeoutMs?: number;
  checkHotkey: (slot: HotkeySlot, hotkey: string, other: string | null) => Promise<HotkeyReport>;
  save: (s: Settings) => Promise<void>;
}

/**
 * The only path to `settings_save`. Order: busy guard, structural checks, in-flight guard, then a FRESH
 * hotkey_check for every set hotkey (the cached answer may be stale or missing). Any hard conflict or failed
 * check blocks; only then is the backend asked to save.
 */
export async function runSave(d: SaveDeps): Promise<SaveOutcome> {
  if (d.saving) return { kind: "busy" };
  const s = normalizeSettings(d.draft);
  const early = blockingReasons(s, d.slots, d.ready ?? true).filter((r) => r !== "hotkey_failed" && r !== "hotkey_conflict" && r !== "hotkey_checking");
  if (early.length) return { kind: "blocked", reasons: early, fresh: {} };
  if ((["main", "region"] as HotkeySlot[]).some((k) => d.slots[k].checking)) {
    return { kind: "blocked", reasons: ["hotkey_checking"], fresh: {} };
  }
  const fresh: Partial<Record<HotkeySlot, SlotCheck>> = {};
  const reasons: Reason[] = [];
  for (const slot of ["main", "region"] as HotkeySlot[]) {
    const v = hotkeyOf(s, slot);
    if (!v) continue;
    const other = hotkeyOf(s, slot === "main" ? "region" : "main");
    try {
      const report = await withTimeout(d.checkHotkey(slot, v, other), d.timeoutMs ?? CALL_TIMEOUT_MS);
      fresh[slot] = { value: v, report, checking: false, failed: false };
      if (hasHardConflict(report)) reasons.push("hotkey_conflict");
    } catch {
      fresh[slot] = { value: v, report: null, checking: false, failed: true };
      reasons.push("hotkey_failed");
    }
  }
  if (reasons.length) return { kind: "blocked", reasons: [...new Set(reasons)], fresh };
  try {
    await withTimeout(d.save(s), d.timeoutMs ?? CALL_TIMEOUT_MS);
  } catch (error) {
    return { kind: "error", error };
  }
  return { kind: "saved", settings: s, fresh };
}

// ---- delete everything
export function canDelete(typed: string, phrase: string, busy: boolean): boolean {
  return !busy && confirmMatches(typed, phrase);
}

/** Both the button and the Enter key go through here, so neither can skip the typed phrase. */
export async function runDelete(d: { typed: string; phrase: string; busy: boolean; del: () => Promise<void> }):
  Promise<{ kind: "skipped" } | { kind: "done" } | { kind: "error"; error: unknown }> {
  if (!canDelete(d.typed, d.phrase, d.busy)) return { kind: "skipped" };
  try {
    await d.del();
    return { kind: "done" };
  } catch (error) {
    return { kind: "error", error };
  }
}

/** The backend's raw reason (often English) is shown on its own line; the sentence around it is localized. */
export function deleteErrorDetail(e: unknown): string {
  if (e && typeof e === "object" && "message" in e && typeof (e as { message: unknown }).message === "string") return (e as { message: string }).message;
  return typeof e === "string" ? e : "";
}

// ---- operations gate: save and delete-everything never overlap; a late save result is dropped
export interface OpState {
  saving: boolean;
  deleting: boolean;
  /** Counts saves. Only the newest save's result may change anything. */
  saveSeq: number;
  /** Counts deletes. A save that started before a delete is stale after it. */
  epoch: number;
  /** A save timed out: the call may still land, so the stored copy is not known. */
  saveUnknown: boolean;
}
export interface SaveToken { seq: number; epoch: number }
export const initialOps = (): OpState => ({ saving: false, deleting: false, saveSeq: 0, epoch: 0, saveUnknown: false });

/** Returns a token, or null when a save or a delete is already running. */
export function beginSave(s: OpState): SaveToken | null {
  if (s.saving || s.deleting) return null;
  s.saving = true;
  s.saveSeq++;
  return { seq: s.saveSeq, epoch: s.epoch };
}

/** Returns whether this result may be applied (it is the newest save and no delete came after it). */
export function endSave(s: OpState, tok: SaveToken, outcome: "ok" | "timeout" | "error" | "blocked"): boolean {
  const newest = tok.seq === s.saveSeq;
  if (newest) s.saving = false;
  const applies = newest && tok.epoch === s.epoch;
  if (applies && outcome === "ok") s.saveUnknown = false;
  if (applies && outcome === "timeout") s.saveUnknown = true;
  return applies;
}

export function beginDelete(s: OpState): boolean {
  if (s.saving || s.deleting) return false;
  s.deleting = true;
  s.epoch++;
  return true;
}
export function endDelete(s: OpState): void {
  s.deleting = false;
  s.saveUnknown = false; // the screen reloads everything after a delete
}

export const canRevert = (s: OpState, dirty: boolean): boolean => dirty && !s.saving && !s.deleting && !s.saveUnknown;
export const canSave = (s: OpState, dirty: boolean, blocked: boolean): boolean => dirty && !blocked && !s.saving && !s.deleting;

export type SaveErrorView = { kind: "too_large"; field: string } | { kind: "timeout" } | { kind: "failed" };
export function describeSaveError(e: unknown): SaveErrorView {
  const err = toIpcError(e);
  if (err.code === "value_too_large" && err.field) return { kind: "too_large", field: err.field };
  if (err.code === "timeout") return { kind: "timeout" };
  return { kind: "failed" };
}

type Check = (slot: HotkeySlot, hotkey: string, other: string | null) => Promise<HotkeyReport>;
/** The background hotkey check with the same timeout as the one inside Save. */
export function guardedHotkeyCheck(check: Check, ms = CALL_TIMEOUT_MS): Check {
  return (slot, hotkey, other) => withTimeout(check(slot, hotkey, other), ms);
}
