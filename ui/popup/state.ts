// Popup state machine. Pure: a reducer over actions, no DOM, no timers, no backend.
// Every stream event carries the id of the turn it belongs to. Only the open turn is listened to:
// a new request (more, follow-up, retry, language/level switch) and stop kill the old turn, so late events
// of an old stream can never touch the new answer. done and error are terminal for a turn.
import type { ErrorInfo, PopupContext, StageId, StreamEvent, TurnId } from "./types";
import { normalizeProviderError } from "./errors";
import { safeCut } from "./markdown";

export type Phase = "empty" | "await_language" | "loading" | "streaming" | "done" | "stopped" | "error";

export interface TurnView {
  id: number;
  kind: "answer" | "question";
  stage?: StageId;
  text: string;
  /** Characters received for this turn (may exceed text.length once the cap cut it). Offsets count in these. */
  seen?: number;
  /** The text was cut at MAX_TURN_CHARS; the screen says so. */
  truncated?: boolean;
}

export interface PopupState {
  phase: Phase;
  /** Depth reached so far by the stage chain. */
  stage: StageId;
  turns: TurnView[];
  error: ErrorInfo | null;
  /** A follow-up was asked: "more" no longer continues the original chain. */
  followed: boolean;
  nextId: number;
  /** Backend turn id being listened to; null = nothing open (every stream event is stale). */
  turnId: TurnId | null;
  /** True after the first context. Before it, turn/stream events are parked in `pre` (startup race). */
  ready: boolean;
  pre: Action[];
  /** More early events than MAX_PRE arrived before the first context. */
  preOverflow: boolean;
  /** The context carried buffered_text: every delta must then carry an offset. */
  needOffset: boolean;
}

export type Action =
  | { type: "context"; ctx: PopupContext }
  | { type: "request"; kind: "more" | "follow" | "regen" | "retry"; text?: string }
  | { type: "turn"; stage: StageId; turn_id: TurnId }
  | { type: "stream"; turn_id: TurnId; event: StreamEvent; offset?: number; provider_name?: string }
  /** A stream-starting IPC call itself failed (more, retry, set_language, set_level, follow_up). */
  | { type: "fail"; error: ErrorInfo }
  | { type: "stop" };

export const STAGES: readonly StageId[] = ["one", "more", "full"];
/** Longest answer text kept per turn (same as MAX_PARSE_CHARS in markdown.ts). */
export const MAX_TURN_CHARS = 200_000;
/** Events parked before the first context. More than this is a contract error (never a silent drop). */
export const MAX_PRE = 5000;

export function nextStage(s: StageId): StageId | null {
  const i = STAGES.indexOf(s);
  return STAGES[i + 1] ?? null;
}

export const initialState: PopupState = {
  phase: "empty", stage: "one", turns: [], error: null, followed: false, nextId: 1, turnId: null, ready: false, pre: [], preOverflow: false, needOffset: false,
};

/** The backend broke the stream contract (ipc.ts): say so instead of guessing. */
function contractError(s: PopupState, detail: string): PopupState {
  return { ...s, phase: "error", error: { kind: "other", detail: "contract: " + detail }, turnId: null };
}

export function canMore(s: PopupState): boolean {
  return s.phase === "done" && !s.followed && nextStage(s.stage) !== null;
}

export function lastAnswer(s: PopupState): TurnView | undefined {
  for (let i = s.turns.length - 1; i >= 0; i--) if (s.turns[i]?.kind === "answer") return s.turns[i];
  return undefined;
}

/** All answer text joined, what Ctrl+C and the copy button copy. */
export function answerText(s: PopupState): string {
  return s.turns.filter((t) => t.kind === "answer" && t.text !== "").map((t) => t.text).join("\n\n");
}

/** What the copy button and Ctrl+C put on the clipboard: the answer, plus `note` when any turn was cut on screen. */
export function copyPayload(s: PopupState, note: string): string {
  const text = answerText(s);
  return text !== "" && s.turns.some((t) => t.truncated) ? `${text}\n\n${note}` : text;
}

export function busy(s: PopupState): boolean {
  return s.phase === "loading" || s.phase === "streaming";
}

const sameTurn = (a: TurnId | null, b: TurnId): boolean => a !== null && String(a) === String(b);

export function reduce(s: PopupState, a: Action): PopupState {
  if ((a.type === "turn" || a.type === "stream") && !s.ready) {
    return s.pre.length >= MAX_PRE ? { ...s, preOverflow: true } : { ...s, pre: [...s.pre, a] };
  }
  switch (a.type) {
    case "context": {
      const buffered = safeCut(a.ctx.buffered_text ?? "", MAX_TURN_CHARS);
      const open = a.ctx.turn_id ?? null;
      let base: PopupState = {
        ...initialState,
        ready: true,
        phase: a.ctx.awaiting_language ? "await_language" : "loading",
        stage: a.ctx.start_stage,
        turnId: a.ctx.awaiting_language ? null : open,
      };
      if (!a.ctx.awaiting_language && buffered !== "") {
        if (open === null) return contractError(base, "buffered_text without turn_id");
        const full = (a.ctx.buffered_text ?? "").length;
        base = {
          ...base, phase: "streaming", needOffset: true, nextId: 2,
          turns: [{ id: 1, kind: "answer", stage: a.ctx.start_stage, text: buffered, seen: full, truncated: full > MAX_TURN_CHARS }],
        };
      }
      // events that arrived before get_context resolved: replay them (stale ones are dropped by the rules below)
      const replayed = s.pre.reduce(reduce, base);
      return s.preOverflow && replayed.phase !== "error" ? contractError(replayed, "too many early events") : replayed;
    }
    case "request": {
      const turns = [...s.turns];
      let stage = s.stage;
      let followed = s.followed;
      if (a.kind === "follow") {
        turns.push({ id: s.nextId, kind: "question", text: a.text ?? "" });
        followed = true;
      } else if (a.kind === "more") {
        const n = nextStage(s.stage);
        if (!n || s.phase !== "done") return s;
        stage = n;
      } else if (a.kind === "regen" || a.kind === "retry") {
        // one-answer switch / retry: the current answer is redone, drop it
        if (turns[turns.length - 1]?.kind === "answer") turns.pop();
      }
      return { ...s, phase: "loading", turns, stage, followed, error: null, turnId: null, needOffset: false, nextId: s.nextId + 1 };
    }
    case "turn":
      if (s.phase !== "loading") return s; // a turn nobody asked for
      return {
        ...s,
        turnId: a.turn_id,
        needOffset: false, // a turn started after the context may omit offsets
        turns: [...s.turns, { id: s.nextId, kind: "answer", stage: a.stage, text: "" }],
        nextId: s.nextId + 1,
      };
    case "stream": {
      if (!sameTurn(s.turnId, a.turn_id)) return s; // stale: another turn, or none open
      if (s.phase !== "loading" && s.phase !== "streaming") return s; // terminal already
      const e = a.event;
      if (e.type === "delta") {
        const turns = [...s.turns];
        const last = turns[turns.length - 1];
        const cur = last?.kind === "answer" ? last : undefined;
        const have = cur ? (cur.seen ?? cur.text.length) : 0;
        let text = e.text;
        if (a.offset !== undefined) {
          if (a.offset > have) return contractError(s, "gap in the stream (offset ahead of the text received)");
          if (a.offset + text.length <= have) return s; // duplicate of text already shown (snapshot + event)
          if (a.offset < have) text = text.slice(have - a.offset); // partly shown already
        } else if (s.needOffset) {
          return contractError(s, "delta without offset after buffered_text");
        }
        const room = cur?.truncated ? 0 : Math.max(0, MAX_TURN_CHARS - (cur?.text.length ?? 0));
        const piece = safeCut(text, room);
        const view: TurnView = {
          id: cur?.id ?? s.nextId, kind: "answer", stage: cur?.stage ?? s.stage,
          text: (cur?.text ?? "") + piece, seen: have + text.length,
          truncated: (cur?.truncated ?? false) || piece.length < text.length,
        };
        if (cur) turns[turns.length - 1] = view;
        else turns.push(view);
        return { ...s, turns, phase: "streaming", nextId: cur ? s.nextId : s.nextId + 1 };
      }
      if (e.type === "done") return { ...s, phase: "done", turnId: null, needOffset: false };
      const info = normalizeProviderError(e.error);
      if (a.provider_name) info.provider = a.provider_name;
      if (info.kind === "cancelled") return { ...s, phase: "stopped", turnId: null, needOffset: false };
      return { ...s, phase: "error", error: info, turnId: null, needOffset: false };
    }
    case "fail":
      return busy(s) ? { ...s, phase: "error", error: a.error, turnId: null } : s;
    case "stop":
      return busy(s) ? { ...s, phase: "stopped", turnId: null } : s;
  }
}
