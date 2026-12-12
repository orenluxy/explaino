// Backend contract for the preview-before-send window (T14). Types only plus thin command wrappers.
// The real backend (T10 engine / src-tauri glue) must implement these commands and events by name.
// Raw image bytes never travel through here: the backend gives the UI a same-origin or blob URL.
import type { Backend, Unlisten } from "../mock/backend";

export type MaskKind = "api_key" | "card" | "iban" | "token" | "password" | "other";
export const MASK_KINDS: readonly MaskKind[] = ["api_key", "card", "iban", "token", "password", "other"];

/** One run of the text that will be sent. A `masked` run carries NO secret: only its kind. */
export type Segment =
  | { kind: "text"; text: string }
  | { kind: "masked"; mask: MaskKind };

/** Privacy rating of the provider, from PLAN section 6 (crates/providers privacy profile). */
export type PrivacyRating = "high" | "medium_high" | "medium" | "low" | "unknown";

export interface ProviderInfo {
  /** ProviderId wire string from crates/contracts (anthropic, openai, google, deepseek, openrouter). */
  id: string;
  /** Display name, for example "Claude (Anthropic)". Backend owns the name. */
  name: string;
  rating: PrivacyRating;
}

/** The image that will be sent: the window screenshot or the region crop (PLAN 21 item 5). */
export interface PreviewImage {
  /**
   * `data:image/png|jpeg|webp;base64,...` of the EXACT bytes that will be sent (after blur and downscale).
   * data: URLs ONLY: the CSP is img-src 'self' data:, so blob: and http(s): never render. The UI refuses any other
   * scheme (svg, http, file, blob, javascript) and then disables Send. See logic.isAllowedImageSrc.
   */
  src: string;
  origin: "screenshot" | "region";
  width: number;
  height: number;
  bytes_len: number;
  /** How many areas (password fields, blocked windows) were blurred or filled before this preview. */
  masked_areas: number;
}

/** Same fields as crates/contracts AttachmentRef, plus an optional display name for files. */
export interface PreviewAttachment {
  kind: "image" | "pdf";
  mime: string;
  origin: "screenshot" | "region" | "file" | "clipboard";
  bytes_len: number;
  name?: string | null;
}

export interface PreviewPayload {
  /** Echoed back in preview_decide so the engine matches the answer to the pending request. */
  request_id: string;
  segments: Segment[];
  window_title: string;
  process_name: string;
  url: string | null;
  /** The main image. Screenshot or crop. null when none is sent. */
  image: PreviewImage | null;
  /** Files the user added (drag, pick, clipboard). The main image is NOT repeated here. */
  attachments: PreviewAttachment[];
  provider: ProviderInfo;
  /** Settings.preview_before_send now. Drives the checkbox. */
  preview_before_send: boolean;
  /** Settings.confirm_low_privacy (D14). */
  confirm_low_privacy: boolean;
  /** The D14 confirmation was already given in this app session. */
  confirmed_this_session: boolean;
  /** Optional: appearance pushed by the shell, so the window matches the rest of the app. */
  appearance?: { theme?: "light" | "dark" | "system"; glass?: "full" | "reduced" | "off"; no_glass?: boolean };
}

export type Decision = "send" | "cancel";

/** Command names (invoke). */
export const CMD = {
  /** () -> PreviewPayload. The window pulls its content at start. */
  get: "preview_get",
  /** { request_id, decision, variant } -> void. The backend closes the window and continues or aborts. */
  decide: "preview_decide",
  /** { value: boolean } -> void. Writes Settings.preview_before_send. */
  setAlways: "preview_set_always",
} as const;

/** Event names (listen). The engine re-uses one window for later requests. */
export const EVT = {
  /** payload: PreviewPayload */
  show: "preview_show",
} as const;

export function getPayload(b: Backend): Promise<PreviewPayload> {
  return b.invoke<PreviewPayload>(CMD.get);
}
export function decide(b: Backend, request_id: string, decision: Decision, variant: string): Promise<void> {
  return b.invoke<void>(CMD.decide, { request_id, decision, variant });
}
export function setAlways(b: Backend, value: boolean): Promise<void> {
  return b.invoke<void>(CMD.setAlways, { value });
}
export function onShow(b: Backend, handler: (p: PreviewPayload) => void): Promise<Unlisten> {
  return b.listen<PreviewPayload>(EVT.show, handler);
}
