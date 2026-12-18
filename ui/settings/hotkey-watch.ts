// The hotkey conflict check shared by the settings screen and the wizard: debounced, and a stale answer is dropped.
// The component keeps its own `slots` state and hands in a setter; this module keeps only the counters.
import { emptySlot, guardedHotkeyCheck, type SlotCheck } from "./save-logic";
import type { HotkeyReport, HotkeySlot } from "./types";

export type HotkeyCheckFn = (slot: HotkeySlot, hotkey: string, other: string | null) => Promise<HotkeyReport>;

export function createHotkeyWatch(check: HotkeyCheckFn, set: (slot: HotkeySlot, s: SlotCheck) => void) {
  const seq: Record<HotkeySlot, number> = { main: 0, region: 0 };
  /** Check `value` after `delay` ms. Returns the cancel function (an effect cleanup). */
  function run(slot: HotkeySlot, value: string, other: string | null, delay: number): () => void {
    const id = ++seq[slot];
    set(slot, { value, report: null, checking: true, failed: false });
    const timer = setTimeout(() => {
      guardedHotkeyCheck(check)(slot, value, other).then(
        (r) => { if (id === seq[slot]) set(slot, { value, report: r, checking: false, failed: false }); },
        () => { if (id === seq[slot]) set(slot, { value, report: null, checking: false, failed: true }); },
      );
    }, delay);
    return () => clearTimeout(timer);
  }
  /** An empty value resets the slot; anything else is checked after the 250 ms debounce. */
  function watch(slot: HotkeySlot, value: string | null, other: string | null): (() => void) | undefined {
    if (!value) { seq[slot]++; set(slot, emptySlot()); return undefined; }
    return run(slot, value, other, 250);
  }
  return { run, watch };
}
