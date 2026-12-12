// Fake popup backend for ?mock=1. Compatible with ui/mock/backend.ts `Backend` (invoke + listen).
// Query switches (all optional):
//   scenario = basic (default) | mixed | long | malicious | error | ask | region | pdf | custom | none (no session: empty state) | hostile (hostile thumbnails) | flood (flood=words|fences|links|list|brk&kb=N)
//   text     = answer text for every stage when scenario=custom (the DOM check passes its own payloads)
//   error    = auth | rate_limited | network | bad_request | unsupported | server | other   (scenario=error)
//   answer   = language code of the explanation (default: he, or en when ?lang=en)
//   fail     = comma list of commands that throw (e.g. fail=popup_copy_text,popup_open_link)
//   theme    = light | dark | system      speed = ms between chunks (default 35; 0 = as fast as possible)
import type { Backend, Unlisten } from "../mock/backend";
import { EV } from "./ipc";
import type { AttachResult, AttachmentView, FilePayload, LevelId, PopupContext, SentInfo, StageId } from "./types";

type Texts = Record<StageId, string>;

const HE: Texts = {
  one: "המסמך הזה הוא חשבונית מס שמראה כמה צריך לשלם ועד מתי.",
  more:
    "זה אומר שהספק מבקש תשלום של **1,250 ₪** עד סוף החודש. אם לא משלמים בזמן, אפשר שתתווסף ריבית.\n\nמה כדאי לבדוק:\n- שהסכום תואם להצעת המחיר\n- שמספר החשבונית מופיע פעם אחת בלבד\n- שפרטי החשבון לתשלום נכונים",
  full:
    "## פירוט מלא\n\nחשבונית מס היא מסמך רשמי. היא מפרטת **מה נמכר**, **באיזה מחיר** ו*מתי* צריך לשלם.\n\n1. סכום לפני מע״מ: 1,068 ₪\n2. מע״מ (17%): 182 ₪\n3. סך הכול לתשלום: 1,250 ₪\n\nאם יש טעות, בקש מהספק חשבונית זיכוי. הקוד שבתחתית המסמך, `INV-2041`, הוא מספר החשבונית.\n\nאין צורך לשלם פעמיים. שמור את אישור התשלום.",
};
const EN: Texts = {
  one: "This document is a tax invoice that shows how much to pay and by when.",
  more:
    "It means the supplier asks for **$320** by the end of the month. If you pay late, interest may be added.\n\nWhat to check:\n- The amount matches the quote\n- The invoice number appears only once\n- The bank details are correct",
  full:
    "## Full breakdown\n\nA tax invoice is an official document. It lists **what was sold**, **at what price** and *when* to pay.\n\n1. Amount before tax: $273\n2. Tax (17%): $47\n3. Total due: $320\n\nIf there is a mistake, ask the supplier for a credit note. The code at the bottom, `INV-2041`, is the invoice number.\n\nYou do not need to pay twice. Keep the payment receipt.",
};
const AR: Texts = {
  one: "هذه فاتورة ضريبية تبين المبلغ المستحق وموعد السداد.",
  more: "يطلب المورد دفع **1,250** قبل نهاية الشهر.\n\nما يجب فحصه:\n- أن المبلغ يطابق عرض السعر\n- أن رقم الفاتورة يظهر مرة واحدة",
  full: "## التفاصيل\n\nالفاتورة الضريبية وثيقة رسمية.\n\n1. المبلغ قبل الضريبة\n2. الضريبة\n3. المجموع",
};
const MIXED: Texts = {
  one: "המשפט “Payment due within 30 days” אומר שצריך לשלם תוך 30 יום.",
  more:
    "המונח `net 30` נפוץ בחשבוניות. כשכתוב \"Late fee applies\" זה אומר שיש קנס איחור.\n\nדוגמה בכתב לועזי: «Terms and Conditions» הם התנאים וההגבלות.",
  full: "## תנאי תשלום\n\nבחשבוניות בינלאומיות מופיע לעיתים “Net 30”. פירוש הדבר: תשלום תוך 30 יום מתאריך החשבונית.\n\n- “Overdue” הוא איחור\n- “Remittance advice” הוא הודעת תשלום",
};
const MALICIOUS: Texts = {
  one: 'Click <img src=x onerror=alert(1)> and [open it](javascript:alert(1)) now. <script>alert(2)</script>',
  more:
    'Read **this** carefully.\n\n- <b onmouseover=alert(3)>hover</b>\n- [data link](data:text/html,<script>alert(4)</script>)\n\n<iframe src="javascript:alert(5)"></iframe>',
  full: "![pixel](x)\n\n<a href=\"javascript:alert(6)\">plain anchor</a> and `<img src=x onerror=alert(7)>` as code.",
};
const LONG_PARA =
  "זו פסקה ארוכה שנועדה לבדוק גלילה ושבירת שורות בתוך החלון הקטן. היא כוללת מילים רבות כדי שהטקסט יתפרס על כמה שורות, ויראה איך החלון מתנהג כשהתשובה גדלה בזמן שהיא מוזרמת.";
const LONG: Texts = {
  one: HE.one,
  more: HE.more,
  full: Array.from({ length: 12 }, (_, i) => `**חלק ${i + 1}.** ${LONG_PARA}`).join("\n\n"),
};

function flood(kind: string, kb: number): string {
  if (kind === "cut") return "a".repeat(199_990) + " https://example.com/" + "z".repeat(5000); // the 200,000-char cap falls inside the URL
  const unit = kind === "fences" ? "```\n" : kind === "links" ? "[a](https://example.com/x) " : kind === "list" ? "- item\n" : kind === "brk" ? "[a](" : kind === "run" ? "x" : "word ";
  return unit.repeat(Math.ceil((kb * 1024) / unit.length));
}

function textsFor(scenario: string, lang: string, custom: string, floodText = ""): Texts {
  if (scenario === "flood") return { one: floodText, more: floodText, full: floodText };
  if (scenario === "custom") return { one: custom, more: custom, full: custom };
  if (scenario === "mixed") return MIXED;
  if (scenario === "malicious") return MALICIOUS;
  if (scenario === "long") return LONG;
  if (lang === "he") return HE;
  if (lang === "ar") return AR;
  return EN;
}

function svgThumb(label: string, w = 160, h = 100): string {
  const svg = `<svg xmlns="http://www.w3.org/2000/svg" width="${w}" height="${h}" viewBox="0 0 ${w} ${h}"><rect width="${w}" height="${h}" fill="#dfe6f3"/><rect x="8" y="8" width="${w - 16}" height="14" fill="#8aa4d6"/><rect x="8" y="30" width="${w * 0.6}" height="8" fill="#b4c3e0"/><rect x="8" y="46" width="${w * 0.8}" height="8" fill="#b4c3e0"/><rect x="8" y="62" width="${w * 0.5}" height="8" fill="#b4c3e0"/><text x="8" y="${h - 10}" font-size="11" fill="#33415c" font-family="sans-serif">${label}</text></svg>`;
  return "data:image/svg+xml;charset=utf-8," + encodeURIComponent(svg);
}

function sniff(b64: string): { kind: "image" | "pdf"; mime: string } | null {
  let head: string;
  try {
    head = atob(b64.slice(0, 24));
  } catch {
    return null;
  }
  const byte = (i: number) => head.charCodeAt(i);
  if (byte(0) === 0x89 && head.slice(1, 4) === "PNG") return { kind: "image", mime: "image/png" };
  if (byte(0) === 0xff && byte(1) === 0xd8 && byte(2) === 0xff) return { kind: "image", mime: "image/jpeg" };
  if (head.slice(0, 4) === "RIFF" && head.slice(8, 12) === "WEBP") return { kind: "image", mime: "image/webp" };
  if (head.slice(0, 4) === "%PDF") return { kind: "pdf", mime: "application/pdf" };
  return null;
}

export function createPopupMock(search: string): Backend {
  const q = new URLSearchParams(search);
  const scenario = q.get("scenario") ?? "basic";
  const uiEn = q.get("lang") === "en";
  let lang = q.get("answer") ?? (uiEn ? "en" : "he");
  let level: LevelId = "highschool";
  const speed = q.has("speed") ? Math.max(0, Number(q.get("speed"))) : 35;
  const handlers = new Map<string, Set<(p: unknown) => void>>();
  let timer: ReturnType<typeof setTimeout> | null = null;
  let stage: StageId = "one";
  let errorShown = false;
  let lastKind: "stage" | "follow" = "stage";
  let lastQuestion = "";
  const attachments = new Map<string, AttachmentView>();
  let counter = 0;
  let turnSeq = 0;
  let turnId = 0;

  const emit = (event: string, payload: unknown) => handlers.get(event)?.forEach((h) => h(payload));
  const cancel = () => {
    if (timer) clearTimeout(timer);
    timer = null;
  };

  const HOSTILE = ["javascript:alert(1)", "blob:evil", "data:text/html;base64,PHNjcmlwdD4=", "//evil.invalid/x.png"];
  const ctxAttachments: AttachmentView[] =
    scenario === "hostile"
      ? HOSTILE.map((th, i) => ({ id: `ctx-h${i}`, kind: "image" as const, mime: "image/png", origin: "screenshot" as const, bytes_len: 10, thumbnail: th }))
      : scenario === "region"
      ? [{ id: "ctx-region", kind: "image", mime: "image/png", origin: "region", bytes_len: 48213, thumbnail: svgThumb("region") }]
      : scenario === "pdf"
        ? [{ id: "ctx-pdf", kind: "pdf", mime: "application/pdf", origin: "file", bytes_len: 912340, name: "invoice-2041.pdf" }]
        : [{ id: "ctx-shot", kind: "image", mime: "image/png", origin: "screenshot", bytes_len: 301122, thumbnail: svgThumb("window") }];

  const sourceText =
    scenario === "mixed" ? "Payment due within 30 days" : scenario === "region" ? null : "חשבונית מס מספר 2041, סכום לתשלום 1,250 ₪, לתשלום עד סוף החודש";

  const ctx: PopupContext = {
    session_id: "mock-1",
    source_text: sourceText,
    window_title: scenario === "mixed" ? "Invoice.pdf - Reader" : "חשבונית - מסמך",
    language_mode: scenario === "ask" ? "ask_each_time" : { always: lang },
    level,
    start_stage: "one",
    attachments: ctxAttachments,
    awaiting_language: scenario === "ask",
    appearance: (q.get("theme") as PopupContext["appearance"]) ?? undefined,
  };

  function script(): string {
    if (lastKind === "follow") {
      return lang === "he" || scenario === "mixed"
        ? `לגבי השאלה “${lastQuestion}”: זה תלוי בתנאי התשלום. אם כתוב **net 30**, יש 30 יום.`
        : `About “${lastQuestion}”: it depends on the payment terms. If it says **net 30**, you have 30 days.`;
    }
    const t = textsFor(scenario, lang, q.get("text") ?? "", scenario === "flood" ? flood(q.get("flood") ?? "words", Number(q.get("kb") ?? 100)) : "")[stage];
    return level === "grade1" ? t + "\n\n(grade1)" : t;
  }

  function runStream(text: string, failWith?: unknown) {
    cancel();
    const id = ++turnSeq;
    turnId = id;
    emit(EV.turn, { turn_id: id, stage });
    let sentLen = 0;
    const out = (event: unknown, offset?: number) => { mockStats.emitted++; emit(EV.stream, { turn_id: id, event, offset }); };
    const chunks: string[] = [];
    const src = failWith ? text.slice(0, Math.min(text.length, 30)) : text;
    const step = Math.max(1, Number(q.get("chunk") ?? 9));
    for (let i = 0; i < src.length; i += step) chunks.push(src.slice(i, i + step));
    let i = 0;
    const tick = () => {
      if (i < chunks.length) {
        const piece = chunks[i++] as string;
        out({ type: "delta", text: piece }, sentLen);
        sentLen += piece.length;
        timer = setTimeout(tick, speed);
        return;
      }
      if (failWith) {
        out({ type: "error", error: failWith });
        return;
      }
      out({ type: "done" });
      const sent: SentInfo = { text: sourceText, attachments: [...ctxAttachments, ...attachments.values()] };
      emit(EV.sent, sent);
    };
    timer = setTimeout(tick, speed === 0 ? 0 : 250); // short "loading" phase first
  }

  const errorValue = (): unknown => {
    switch (q.get("error") ?? "network") {
      case "auth": return "auth";
      case "rate_limited": return { rate_limited: { retry_after_secs: 12 } };
      case "bad_request": return { bad_request: "payload too large" };
      case "unsupported": return { unsupported: "pdf input" };
      case "server": return { server: { status: 503 } };
      case "other": return { other: "unexpected" };
      default: return { network: "connection reset" };
    }
  };

  function begin() {
    if (scenario === "error" && !errorShown) {
      errorShown = true;
      runStream(script(), errorValue());
    } else runStream(script());
  }

  const replies: Record<string, (a: Record<string, unknown>) => unknown> = {
    popup_get_context: () => {
      if (scenario === "none") return null;
      if (!ctx.awaiting_language) setTimeout(begin, 30);
      return ctx;
    },
    popup_more: () => {
      const order: StageId[] = ["one", "more", "full"];
      stage = order[Math.min(order.indexOf(stage) + 1, 2)] as StageId;
      lastKind = "stage";
      begin();
    },
    popup_follow_up: (a) => {
      lastKind = "follow";
      lastQuestion = String(a.text ?? "");
      attachments.clear();
      begin();
    },
    popup_stop: () => {
      cancel();
      mockCalls.push("stop");
      emit(EV.stream, { turn_id: turnId, event: { type: "error", error: "cancelled" } });
    },
    popup_retry: () => begin(),
    popup_set_language: (a) => {
      lang = String(a.code);
      ctx.awaiting_language = false;
      begin();
    },
    popup_set_level: (a) => {
      level = a.level as LevelId;
      begin();
    },
    popup_attach_files: (a): AttachResult[] =>
      (a.files as FilePayload[]).map((f) => {
        if (f.size > 50 * 1024 * 1024) return { name: f.name, ok: false, rejection: "too_large" as const };
        const s = sniff(f.data_base64);
        if (!s) return { name: f.name, ok: false, rejection: "unsupported" as const };
        const v: AttachmentView = {
          id: `att-${++counter}`, kind: s.kind, mime: s.mime, origin: "file", bytes_len: f.size, name: f.name,
          thumbnail: s.kind === "image" ? svgThumb(f.name.slice(0, 14), 60, 40) : null,
        };
        attachments.set(v.id, v);
        return { name: f.name, ok: true, attachment: v };
      }),
    popup_remove_attachment: (a) => void attachments.delete(String(a.id)),
    popup_get_sent_image: (a) => (String(a.id) === "ctx-pdf" ? null : svgThumb("full size " + String(a.id), 640, 400)),
    popup_copy_text: (a) => {
      mockClipboard.push(String(a.text));
    },
    popup_open_link: (a) => {
      mockOpened.push(String(a.url));
    },
    popup_open_settings: () => {
      mockCalls.push("settings");
    },
    popup_close: () => {
      cancel();
      mockCalls.push("close");
    },
  };

  return {
    async invoke<T>(cmd: string, args: Record<string, unknown> = {}): Promise<T> {
      if ((q.get("fail") ?? "").split(",").includes(cmd)) throw new Error(`popup mock: ${cmd} failed on purpose`);
      const f = replies[cmd];
      if (!f) throw new Error(`popup mock: no reply for command "${cmd}"`);
      return (await f(args)) as T;
    },
    async listen<T>(event: string, handler: (p: T) => void): Promise<Unlisten> {
      const set = handlers.get(event) ?? new Set();
      set.add(handler as (p: unknown) => void);
      handlers.set(event, set);
      return () => set.delete(handler as (p: unknown) => void);
    },
  };
}

// Observable side effects, read by the Chromium check through window.__popupMock.
export const mockClipboard: string[] = [];
export const mockOpened: string[] = [];
export const mockCalls: string[] = [];
export const mockStats = { emitted: 0 };
if (typeof window !== "undefined") {
  (window as unknown as { __popupMock: unknown }).__popupMock = { clipboard: mockClipboard, opened: mockOpened, calls: mockCalls, stats: mockStats };
}
