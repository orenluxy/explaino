// Request / decision state machine for the preview window (T14). No DOM: unit-tested with a fake backend and clock.
// Rules it enforces:
//  - A request can be decided only once (`decided`), and never while a decision for it is in flight.
//  - A new payload that arrives while a decision is unsettled is queued, not shown, and never resets busy.
//  - A freshly shown payload cannot be sent for GRACE_MS (the user must have had it on screen), and the UI
//    moves focus to the heading, not to Send.
//  - Send needs the image (when there is one) to be loaded: the user must not send what they could not see.
//  - Held or repeated keys never act, and a key must be released before it can act again.
import type { Backend } from "../mock/backend";
import { decide as ipcDecide, setAlways as ipcSetAlways, type Decision, type PreviewPayload } from "./ipc";
import { effectiveVariant, isAllowedImageSrc, keyAction, type KeyAction } from "./logic";

export const GRACE_MS = 600;

export type ImageState = "none" | "pending" | "loaded" | "failed" | "refused";
export type UiError = "" | "send" | "save";

export interface View {
  payload: PreviewPayload | null;
  busy: boolean;
  /** Send is allowed now (grace over, image loaded, not decided). */
  canSend: boolean;
  canCancel: boolean;
  imageState: ImageState;
  always: boolean;
  error: UiError;
  /** Changes on every swap: the UI moves focus to the heading when it changes. */
  focusToken: number;
  queued: boolean;
}

export interface ControllerDeps {
  backend: Backend;
  onChange: () => void;
  now?: () => number;
  setTimer?: (fn: () => void, ms: number) => unknown;
}

export interface Controller {
  view(): View;
  show(p: PreviewPayload): void;
  send(): Promise<void>;
  cancel(): Promise<void>;
  setAlways(value: boolean): Promise<void>;
  imageLoaded(): void;
  imageError(): void;
  /** Returns the gated action; the controller already armed/disarmed the key. The caller runs it. */
  keydown(e: { key: string; repeat?: boolean; shiftKey?: boolean; ctrlKey?: boolean; altKey?: boolean; metaKey?: boolean; isComposing?: boolean },
    ctx: { targetTag: string; editable?: boolean; lightboxOpen: boolean }): KeyAction;
  keyup(key: string): void;
}

export function createController(deps: ControllerDeps): Controller {
  const now = deps.now ?? (() => Date.now());
  const setTimer = deps.setTimer ?? ((fn, ms) => setTimeout(fn, ms));
  let current: PreviewPayload | null = null;
  let queued: PreviewPayload | null = null;
  let shownAt = 0;
  let imageState: ImageState = "none";
  let always = false;
  let error: UiError = "";
  let focusToken = 0;
  const inFlight = new Set<string>();
  const decided = new Set<string>();
  const armed: Record<string, boolean> = { Enter: true, Escape: true };

  const isBusy = (): boolean => current !== null && (inFlight.has(current.request_id) || decided.has(current.request_id));
  const graceOver = (): boolean => now() - shownAt >= GRACE_MS;
  const canSend = (): boolean => current !== null && !isBusy() && graceOver() && (imageState === "none" || imageState === "loaded");
  const canCancel = (): boolean => current !== null && !isBusy();

  function setCurrent(p: PreviewPayload): void {
    current = p;
    shownAt = now();
    always = p.preview_before_send;
    error = "";
    focusToken++;
    imageState = p.image === null ? "none" : isAllowedImageSrc(p.image.src) ? "pending" : "refused";
    setTimer(() => deps.onChange(), GRACE_MS + 10); // re-render when the grace period ends
  }

  function show(p: PreviewPayload): void {
    if (decided.has(p.request_id)) return; // a decided request is never shown again
    if (current && current.request_id === p.request_id) return;
    if (current && inFlight.has(current.request_id)) { queued = p; deps.onChange(); return; }
    queued = null;
    setCurrent(p);
    deps.onChange();
  }

  async function decideNow(decision: Decision): Promise<void> {
    if (!current) return;
    const p = current;
    const id = p.request_id;
    if (inFlight.has(id) || decided.has(id)) return;
    inFlight.add(id); decided.add(id); error = "";
    deps.onChange();
    try {
      await ipcDecide(deps.backend, id, decision, effectiveVariant(p));
      inFlight.delete(id);
      if (queued) { const q = queued; queued = null; if (!decided.has(q.request_id)) setCurrent(q); }
    } catch {
      // The backend did not take the decision: allow one more try on this same request.
      inFlight.delete(id); decided.delete(id); error = "send";
    }
    deps.onChange();
  }

  return {
    view(): View {
      return { payload: current, busy: isBusy(), canSend: canSend(), canCancel: canCancel(), imageState, always, error, focusToken, queued: queued !== null };
    },
    show,
    async send() { if (canSend()) await decideNow("send"); },
    async cancel() { if (canCancel()) await decideNow("cancel"); },
    async setAlways(value: boolean) {
      const before = always;
      always = value; error = ""; deps.onChange();
      try { await ipcSetAlways(deps.backend, value); }
      catch { always = before; error = "save"; }
      deps.onChange();
    },
    imageLoaded() { if (imageState === "pending") { imageState = "loaded"; deps.onChange(); } },
    imageError() { if (imageState === "pending" || imageState === "loaded") { imageState = "failed"; deps.onChange(); } },
    keydown(e, ctx) {
      if (e.repeat) return null;
      if (e.key in armed && !armed[e.key]) return null;
      let a = keyAction(e, { targetTag: ctx.targetTag, editable: ctx.editable, lightboxOpen: ctx.lightboxOpen, busy: isBusy() });
      if (a === "send" && !canSend()) a = null;
      if (a === "cancel" && !canCancel()) a = null;
      if (a !== null && e.key in armed) armed[e.key] = false;
      return a;
    },
    keyup(key: string) { if (key in armed) armed[key] = true; },
  };
}
