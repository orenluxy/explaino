// Wire types for the popup. They mirror crates/contracts/src/lib.rs (serde snake_case rules).
// Raw bytes never appear here except the base64 of a file the user picked (see ipc.ts).

export type StageId = "one" | "more" | "full";
export type LevelId = "grade1" | "highschool" | "university" | "professional";
export const LEVELS: readonly LevelId[] = ["grade1", "highschool", "university", "professional"];
export type AttachmentKind = "image" | "pdf";
export type AttachmentOrigin = "screenshot" | "region" | "file" | "clipboard";

/** contracts::LanguageMode on the wire: `{always:"he"}` | "same_as_text" | "ask_each_time". */
export type LanguageMode = { always: string } | "same_as_text" | "ask_each_time";

/** One attachment as the UI may see it: metadata and an optional small thumbnail (data: URL). */
export interface AttachmentView {
  id: string;
  kind: AttachmentKind;
  mime: string;
  origin: AttachmentOrigin;
  bytes_len: number;
  /** File name for origin "file"; absent for captures. */
  name?: string;
  /** Small preview, `data:image/...` only. Never a remote URL. */
  thumbnail?: string | null;
}

export type TurnId = string | number;

export interface PopupContext {
  session_id: string;
  /** Turn already running when the popup asks (startup race); null/absent = none yet. */
  turn_id?: TurnId | null;
  /** Text of that turn received so far; the reducer applies it before live deltas. */
  buffered_text?: string;
  /** Selected text the question is about (quoted source chip). */
  source_text: string | null;
  window_title: string;
  language_mode: LanguageMode;
  level: LevelId;
  /** Stage the first answer starts at (settings "depth start"). */
  start_stage: StageId;
  /** What was captured for this question (region crop, screenshot, ...). */
  attachments: AttachmentView[];
  /** Ask-each-time mode: the popup shows the language chooser before the first answer. */
  awaiting_language?: boolean;
  appearance?: "light" | "dark" | "system";
  glass?: "full" | "reduced" | "off";
  no_glass?: boolean;
}

/** After an answer: exactly what was sent (PLAN 20.1). */
export interface SentInfo {
  text: string | null;
  attachments: AttachmentView[];
}

export interface FilePayload {
  name: string;
  size: number;
  data_base64: string;
}

export type AttachRejection = "unsupported" | "too_large" | "provider_no_pdf" | "other";
export interface AttachResult {
  name: string;
  ok: boolean;
  attachment?: AttachmentView;
  rejection?: AttachRejection;
}

/** contracts::ProviderError after normalisation (see errors.ts). */
export type ErrorKind =
  | "auth"
  | "rate_limited"
  | "network"
  | "bad_request"
  | "unsupported"
  | "server"
  | "cancelled"
  | "other";

export interface ErrorInfo {
  kind: ErrorKind;
  detail?: string;
  retryAfterSecs?: number;
  status?: number;
  /** Display name of the provider the request went to (from the backend), for the error text. */
  provider?: string;
}

/** contracts::Event on the wire (tag "type"). */
export type StreamEvent =
  | { type: "delta"; text: string }
  | { type: "done" }
  | { type: "error"; error: unknown };

export interface LanguageEntry {
  code: string;
  english_name: string;
  native_name: string;
  dir: "rtl" | "ltr";
  script_note?: string;
}

export interface MenuItem {
  id: string;
  label: string;
  hint?: string;
  dir?: "rtl" | "ltr";
}
