// Backend contract of the popup screen. This file is the only place that knows command and event names.
// The Rust side (T9 window shell, T10 engine) implements them; ?mock=1 uses ui/popup/mock.ts instead.
//
// COMMANDS (UI -> backend), all via invoke, snake_case args:
//   popup_get_context()                          -> PopupContext | null   first paint; null = no session yet.
//                                                                         If a turn is already running it returns turn_id and
//                                                                         buffered_text (the text so far). The UI registers every
//                                                                         listener BEFORE calling this, and parks early events.
//   popup_more()                                 -> void                  next depth stage (one -> more -> full)
//   popup_follow_up({text, attachment_ids})      -> void                  follow-up question
//   popup_stop()                                 -> void                  cancel the running stream
//   popup_retry()                                -> void                  redo the last request
//   popup_set_language({code})                   -> void                  ONE-ANSWER switch: redo this answer in `code`
//                                                                         (also the choice of "ask each time")
//   popup_set_level({level})                     -> void                  ONE-ANSWER switch of level
//   popup_attach_files({files:[FilePayload]})    -> AttachResult[]        backend sniffs magic bytes (never the extension)
//   popup_remove_attachment({id})                -> void
//   popup_get_sent_image({id})                   -> string | null         full-size `data:image/...` of what was sent
//   popup_copy_text({text})                      -> void                  clipboard, written by Rust
//   popup_open_link({url})                       -> void                  Rust validates http(s) and opens the browser
//   popup_open_settings()                        -> void
//   popup_close()                                -> void
//
// STREAM RULES (the UI relies on them):
//   * Every turn has an id. popup://turn and popup://stream carry it; the UI drops events of any other turn.
//   * done and error are terminal for a turn. The backend sends nothing more for it.
//   * popup_more, popup_follow_up, popup_retry, popup_set_language, popup_set_level, popup_stop and popup_close
//     MUST cancel the running stream on the backend. The UI also ignores the old turn, but the backend must stop it
//     (cost, and a late `cancelled` error must not be mistaken for the new turn).
//   * `offset` on a delta = UTF-16 CODE UNIT count (JavaScript string length) of the turn's text before this delta;
//     lets the UI drop a delta that is already inside buffered_text. RUST MUST CONVERT: `str::len()` is UTF-8 bytes
//     and is wrong for every non-ASCII text; use `s.encode_utf16().count()`.
//     Test vector (pinned in review3.test.ts): Hebrew "שלום" is 4 UTF-16 units but 8 UTF-8 bytes. A delta "שלום"
//     at offset 0 followed by a delta at offset 4 is correct. Offset 8 (the byte count) is a gap: contract error.
//     An emoji such as U+1F600 is 2 units (4 bytes). T9/T10: compute offsets with encode_utf16, never with len().
//
// STARTUP CONTRACT (decisions; each one is pinned by a test in popup.test.ts / review2.test.ts):
//   * The backend sends `popup://turn` BEFORE the first delta of that turn, on the same ordered channel. A delta whose
//     turn is not open is dropped (it cannot be told from a late event of a dead turn).
//   * `popup://turn` is accepted only while the UI waits for an answer (it asked: more, follow-up, retry, switch, or
//     the first context). A turn event while an answer is streaming or done is ignored: only the UI opens turns.
//   * buffered_text WITHOUT turn_id, a delta without offset after buffered_text, and a delta whose offset is ahead of
//     the text received (a gap) are CONTRACT ERRORS: the popup shows an error state with the detail, it never guesses
//     or joins silently. Deltas of a live turn started after the context may omit offset.
//   * Events that arrive before the first context are parked (up to 5000). More than that is a contract error.
//   * Text per turn is capped at 200,000 characters; the popup shows "answer shortened on screen". `offset` keeps
//     counting the received text, so the cap never looks like a gap.
//
// FAILURE SEMANTICS the backend must know:
//   * A failed popup_stop leaves the backend stream running. The UI has already stopped listening to that turn
//     (it ignores every further event of it) and shows a toast; the backend should retry the cancel or finish the turn.
//   * Argument structs of these commands must deserialize snake_case field names exactly as written above
//     (`attachment_ids`, `data_base64`, `bytes_len`, ...): `#[serde(rename_all = "snake_case")]` on the Rust side,
//     NOT camelCase. (Tauri's own top-level command argument names default to camelCase, so T9/T10 must set
//     `#[tauri::command(rename_all = "snake_case")]` on every popup_* command.)
//
// EVENTS (backend -> UI):
//   popup://context     PopupContext   a new session starts (also resets the screen)
//   popup://turn        {turn_id, stage}  a new answer turn starts (after context, more, follow-up, retry, switch)
//   popup://stream      {turn_id, event, offset?, provider_name?}  event = contracts::Event {type:"delta"|"done"|"error"}
//   popup://sent        SentInfo       what was sent for the answer that just finished
//   popup://appearance  {appearance, glass, no_glass}   theme push
import { createTauriBackend, isMockRequested, type Backend, type Unlisten } from "../mock/backend";
import type {
  AttachResult,
  FilePayload,
  LevelId,
  PopupContext,
  SentInfo,
  StageId,
  StreamEvent,
  TurnId,
} from "./types";


export const EV = {
  context: "popup://context",
  turn: "popup://turn",
  stream: "popup://stream",
  sent: "popup://sent",
  appearance: "popup://appearance",
} as const;

export interface TurnPush { turn_id: TurnId; stage: StageId }
export interface StreamPush { turn_id: TurnId; event: StreamEvent; offset?: number; provider_name?: string }

export interface AppearancePush {
  appearance?: "light" | "dark" | "system";
  glass?: "full" | "reduced" | "off";
  no_glass?: boolean;
}

export interface PopupIpc {
  getContext(): Promise<PopupContext | null>;
  more(): Promise<void>;
  followUp(text: string, attachmentIds: string[]): Promise<void>;
  stop(): Promise<void>;
  retry(): Promise<void>;
  setLanguage(code: string): Promise<void>;
  setLevel(level: LevelId): Promise<void>;
  attachFiles(files: FilePayload[]): Promise<AttachResult[]>;
  removeAttachment(id: string): Promise<void>;
  getSentImage(id: string): Promise<string | null>;
  copyText(text: string): Promise<void>;
  openLink(url: string): Promise<void>;
  openSettings(): Promise<void>;
  close(): Promise<void>;
  /** The page mounted: tells the shell the UI rendered (optional: test fakes may omit it). */
  ready?(): Promise<void>;
  onContext(h: (c: PopupContext) => void): Promise<Unlisten>;
  onTurn(h: (p: TurnPush) => void): Promise<Unlisten>;
  onStream(h: (p: StreamPush) => void): Promise<Unlisten>;
  onSent(h: (s: SentInfo) => void): Promise<Unlisten>;
  onAppearance(h: (a: AppearancePush) => void): Promise<Unlisten>;
}

export function makeIpc(b: Backend): PopupIpc {
  const call = <T = void>(cmd: string, args?: Record<string, unknown>) => b.invoke<T>(cmd, args);
  return {
    getContext: () => call<PopupContext | null>("popup_get_context"),
    more: () => call("popup_more"),
    followUp: (text, attachment_ids) => call("popup_follow_up", { text, attachment_ids }),
    stop: () => call("popup_stop"),
    retry: () => call("popup_retry"),
    setLanguage: (code) => call("popup_set_language", { code }),
    setLevel: (level) => call("popup_set_level", { level }),
    attachFiles: (files) => call<AttachResult[]>("popup_attach_files", { files }),
    removeAttachment: (id) => call("popup_remove_attachment", { id }),
    getSentImage: (id) => call<string | null>("popup_get_sent_image", { id }),
    copyText: (text) => call("popup_copy_text", { text }),
    openLink: (url) => call("popup_open_link", { url }),
    openSettings: () => call("popup_open_settings"),
    close: () => call("popup_close"),
    ready: () => call("ui_ready"),
    onContext: (h) => b.listen<PopupContext>(EV.context, h),
    onTurn: (h) => b.listen<TurnPush>(EV.turn, h),
    onStream: (h) => b.listen<StreamPush>(EV.stream, h),
    onSent: (h) => b.listen<SentInfo>(EV.sent, h),
    onAppearance: (h) => b.listen<AppearancePush>(EV.appearance, h),
  };
}

// The real transport is shared by every page: ui/mock/backend.ts (`createTauriBackend`).
export { createTauriBackend };

/** ?mock=1 works only in a development-mode build; in a normal (production) build it does nothing and no mock code ships. */
export function mockEnabled(search: string = globalThis.location?.search ?? ""): boolean {
  return import.meta.env.DEV && isMockRequested(search);
}

export async function openIpc(search: string = globalThis.location?.search ?? ""): Promise<PopupIpc> {
  // The DEV test sits right here (not behind mockEnabled) so the bundler removes the branch and the mock chunk.
  if (import.meta.env.DEV && isMockRequested(search)) {
    const { createPopupMock } = await import("./mock");
    return makeIpc(createPopupMock(search));
  }
  return makeIpc(createTauriBackend());
}
