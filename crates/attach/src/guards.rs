//! Guards: check a list of attachments against one provider's `ProviderCaps` before anything is sent.
//!
//! Order per attachment: sniff the bytes (the declared mime and kind are never trusted),
//! kind must match the bytes, the provider must support the type, size, PDF pages.
//! Then the list: image count and total inline bytes.
//!
//! A limit that is `None` in the table is NOT "no limit": `ProviderCaps::limit_*` fall back to the
//! lowest known value across providers (see caps.rs). Fail closed everywhere:
//! - a PDF larger than the page-scan cap is refused (`PdfTooLargeToVerify`), its tail is never scanned;
//! - a PDF whose pages cannot be counted (page tree in a compressed object stream, about 1% of real PDFs)
//!   is ALLOWED (owner decision 2026-12-05): `pages: None` in the report and a typed
//!   `GuardWarning::PageCountUnchecked` in `GuardReport::warnings`, so the engine can show
//!   "page count not checked". Every other limit still applies to it (file bytes, inline total).
//!   ADAPTER DUTY (tasks T9/T10): the provider then enforces its own page limit. The adapter must map the
//!   provider's HTTP 400 for too many pages to a plain bilingual message (he/en), never show the raw body;
//! - a GIF or WebP whose animation flag is unknown is refused.

use contracts::{Attachment, AttachmentKind};

use crate::caps::ProviderCaps;
use crate::sniff::{sniff, Format, Message, SniffError};

/// Upper bound of PDF bytes the page counter reads.
pub const PAGE_SCAN_MAX_BYTES: usize = 64 * 1024 * 1024;
const PAGE_DICT_WINDOW: usize = 2048;
const MAX_PAGES_NODES: u32 = 10_000;

/// Why a provider cannot take something at all (a choice problem, not a size problem).
/// The engine shows `message()` and asks the user to choose another provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unsupported {
    /// PDF to a provider without native PDF input.
    PdfNotNative,
    /// Images to a provider without vision.
    ImagesNotSupported,
    /// Image format the provider does not take (heic, gif ...).
    ImageFormat(Format),
    /// Animated GIF or WebP.
    Animated(Format),
    /// GIF or WebP where animation could not be ruled out (fail closed).
    AnimationUnknown(Format),
}

impl Unsupported {
    pub fn message(&self) -> Message {
        match self {
            Unsupported::PdfNotNative => Message {
                key: "attach.pdf_not_supported",
                he: "הספק הזה לא יכול לקבל קובצי PDF. בחר ספק אחר.",
                en: "This provider cannot take PDFs. Choose another provider.",
            },
            Unsupported::ImagesNotSupported => Message {
                key: "attach.images_not_supported",
                he: "הספק או המודל הזה לא יכול לקבל תמונות. בחר ספק אחר.",
                en: "This provider or model cannot take images. Choose another provider.",
            },
            Unsupported::ImageFormat(_) => Message {
                key: "attach.image_format_not_supported",
                he: "הספק הזה לא מקבל את סוג התמונה הזה. אפשר להשתמש ב-PNG או JPEG.",
                en: "This provider does not accept this image type. Use PNG or JPEG.",
            },
            Unsupported::AnimationUnknown(_) => Message {
                key: "attach.animation_unknown",
                he: "אי אפשר לוודא שהתמונה אינה מונפשת. אפשר לצרף PNG או JPEG.",
                en: "We cannot confirm this image is not animated. Attach a PNG or JPEG.",
            },
            Unsupported::Animated(_) => Message {
                key: "attach.animated_not_supported",
                he: "תמונה מונפשת לא נתמכת. אפשר לצרף תמונה רגילה.",
                en: "Animated images are not supported. Attach a still image.",
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum GuardError {
    #[error("attachment {index}: {source}")]
    Sniff { index: usize, source: SniffError },
    #[error("attachment {index}: declared kind does not match the bytes")]
    KindMismatch { index: usize },
    #[error("attachment {index}: unsupported by this provider")]
    Unsupported { index: usize, reason: Unsupported },
    #[error("attachment {index}: {size} bytes, limit {limit}")]
    TooLarge { index: usize, size: u64, limit: u64 },
    #[error("attachment {index}: {pages} pages, limit {limit}")]
    TooManyPages { index: usize, pages: u32, limit: u32 },
    #[error("attachment {index}: {size} bytes is over the {limit} byte page-scan cap")]
    PdfTooLargeToVerify { index: usize, size: u64, limit: u64 },
    #[error("{count} images, limit {limit}")]
    TooManyImages { count: u32, limit: u32 },
    #[error("{total} bytes in total, limit {limit}")]
    TotalTooLarge { total: u64, limit: u64 },
}

impl GuardError {
    /// True for "choose another provider" results (typed `Unsupported`).
    pub fn is_unsupported(&self) -> bool {
        matches!(self, GuardError::Unsupported { .. })
    }

    /// Plain-words refusal, he + en, with a stable key.
    pub fn message(&self) -> Message {
        match self {
            GuardError::Sniff { source, .. } => source.message(),
            GuardError::KindMismatch { .. } => Message {
                key: "attach.kind_mismatch",
                he: "תוכן הקובץ לא תואם לסוג שהוצהר. הקובץ לא נשלח.",
                en: "The file content does not match its declared type. The file was not sent.",
            },
            GuardError::Unsupported { reason, .. } => reason.message(),
            GuardError::TooLarge { .. } => Message {
                key: "attach.too_large",
                he: "הקובץ גדול מדי לספק הזה. צמצם אותו או בחר קובץ קטן יותר.",
                en: "The file is too large for this provider. Reduce it or choose a smaller file.",
            },
            GuardError::TooManyPages { .. } => Message {
                key: "attach.too_many_pages",
                he: "ל-PDF יש יותר מדי עמודים לספק הזה. בחר קובץ קצר יותר.",
                en: "The PDF has too many pages for this provider. Choose a shorter file.",
            },
            GuardError::PdfTooLargeToVerify { .. } => Message {
                key: "attach.pdf_too_large_to_verify",
                he: "ה-PDF גדול מדי לבדיקת עמודים. בחר קובץ קטן יותר.",
                en: "The PDF is too large to check its pages. Choose a smaller file.",
            },
            GuardError::TooManyImages { .. } => Message {
                key: "attach.too_many_images",
                he: "צירפת יותר מדי תמונות לבקשה אחת.",
                en: "Too many images in one request.",
            },
            GuardError::TotalTooLarge { .. } => Message {
                key: "attach.total_too_large",
                he: "סך הקבצים גדול מדי לבקשה אחת. הסר חלק מהם.",
                en: "The files together are too large for one request. Remove some.",
            },
        }
    }
}

/// Non-fatal note the engine shows next to an accepted attachment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuardWarning {
    /// The PDF page count could not be read (page tree inside a compressed object stream, about 1% of
    /// real PDFs). The file is sent; the provider enforces its own page limit.
    PageCountUnchecked { index: usize },
}

impl GuardWarning {
    pub fn message(&self) -> Message {
        match self {
            GuardWarning::PageCountUnchecked { .. } => Message {
                key: "attach.pages_unchecked",
                he: "לא בדקנו את מספר העמודים ב-PDF. אם הוא ארוך מדי הספק יחזיר שגיאה.",
                en: "The PDF page count was not checked. If it is too long the provider will return an error.",
            },
        }
    }
}

/// Result for one accepted attachment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CheckedItem {
    pub format: Format,
    pub bytes: u64,
    /// PDF only. `None` = could not be counted (see module doc).
    pub pages: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuardReport {
    pub items: Vec<CheckedItem>,
    pub total_bytes: u64,
    pub image_count: u32,
    pub warnings: Vec<GuardWarning>,
}

impl GuardReport {
    /// True when an accepted PDF has no page count (uncountable PDF, or a provider marked `unlimited` pages).
    pub fn has_unchecked_pages(&self) -> bool {
        self.items.iter().any(|i| i.format == Format::Pdf && i.pages.is_none())
    }
}

/// Check `list` against `caps`. Pure: no I/O.
pub fn check(list: &[Attachment], caps: &ProviderCaps) -> Result<GuardReport, GuardError> {
    let mut items = Vec::with_capacity(list.len());
    let mut total: u64 = 0;
    let mut images: u32 = 0;
    let mut warnings = Vec::new();

    for (index, a) in list.iter().enumerate() {
        let sniffed = sniff(&a.bytes).map_err(|source| GuardError::Sniff { index, source })?;
        if sniffed.kind() != a.kind {
            return Err(GuardError::KindMismatch { index });
        }
        let size = a.bytes.len() as u64;
        let mut pages = None;

        match sniffed.kind() {
            AttachmentKind::Pdf => {
                if !caps.pdf_native {
                    return Err(GuardError::Unsupported { index, reason: Unsupported::PdfNotNative });
                }
                if let Some(limit) = caps.limit_file_bytes() {
                    if size > limit {
                        return Err(GuardError::TooLarge { index, size, limit });
                    }
                }
                if let Some(limit) = caps.limit_pdf_pages() {
                    if a.bytes.len() > PAGE_SCAN_MAX_BYTES {
                        return Err(GuardError::PdfTooLargeToVerify { index, size, limit: PAGE_SCAN_MAX_BYTES as u64 });
                    }
                    match count_pdf_pages(&a.bytes) {
                        // Owner decision 2026-12-05: an uncountable PDF is allowed, with a warning.
                        None => warnings.push(GuardWarning::PageCountUnchecked { index }),
                        Some(p) if p > limit => return Err(GuardError::TooManyPages { index, pages: p, limit }),
                        Some(p) => pages = Some(p),
                    }
                }
            }
            AttachmentKind::Image => {
                if !caps.image {
                    return Err(GuardError::Unsupported { index, reason: Unsupported::ImagesNotSupported });
                }
                if !caps.image_formats.contains(&sniffed.format) {
                    return Err(GuardError::Unsupported { index, reason: Unsupported::ImageFormat(sniffed.format) });
                }
                if matches!(sniffed.format, Format::Gif | Format::Webp) {
                    match sniffed.animated {
                        Some(false) => {}
                        Some(true) => {
                            return Err(GuardError::Unsupported { index, reason: Unsupported::Animated(sniffed.format) })
                        }
                        None => {
                            return Err(GuardError::Unsupported { index, reason: Unsupported::AnimationUnknown(sniffed.format) })
                        }
                    }
                }
                if let Some(limit) = caps.limit_one_image_bytes() {
                    if size > limit {
                        return Err(GuardError::TooLarge { index, size, limit });
                    }
                }
                images += 1;
            }
        }
        total = total.saturating_add(size);
        items.push(CheckedItem { format: sniffed.format, bytes: size, pages });
    }

    if let Some(limit) = caps.limit_images() {
        if images > limit {
            return Err(GuardError::TooManyImages { count: images, limit });
        }
    }
    if let Some(limit) = caps.limit_inline() {
        if total > limit {
            return Err(GuardError::TotalTooLarge { total, limit });
        }
    }
    Ok(GuardReport { items, total_bytes: total, image_count: images, warnings })
}

// ------------------------------------------------------------------ page counter

/// Minimal, bounded PDF page counter. Not a PDF parser.
///
/// Reads at most [`PAGE_SCAN_MAX_BYTES`], never allocates per input byte, never panics.
/// Method: the larger of (a) the number of `/Type /Page` leaf dictionaries and
/// (b) the largest `/Count N` that sits in the same object as `/Type /Pages`.
/// Returns `None` when the input is not a PDF or no page marker is readable
/// (for example page tree objects inside compressed object streams).
/// A hostile file can lie about the count; the provider parses the file itself and enforces its own limit,
/// so this is a courtesy guard against honest mistakes, not a security boundary.
pub fn count_pdf_pages(bytes: &[u8]) -> Option<u32> {
    if !bytes.starts_with(b"%PDF-") {
        return None;
    }
    let data = &bytes[..bytes.len().min(PAGE_SCAN_MAX_BYTES)];
    let mut leaves: u64 = 0;
    let mut max_count: u64 = 0;
    let mut saw_pages_node = false;

    let mut i = 0usize;
    let mut pages_nodes = 0u32;
    while let Some(rest) = data.get(i..) {
        let Some(rel) = find(rest, b"/Type") else { break };
        let at = i + rel;
        i = at + 5;
        let mut j = i;
        while data.get(j).is_some_and(|c| is_ws(*c)) {
            j += 1;
        }
        if data.get(j) != Some(&b'/') {
            continue;
        }
        match read_name(data, j + 1).as_slice() {
            b"Page" => leaves += 1,
            b"Pages" => {
                saw_pages_node = true;
                // bounded work: a hostile file of repeated markers cannot make us scan windows forever
                if pages_nodes < MAX_PAGES_NODES {
                    pages_nodes += 1;
                    if let Some(c) = count_in_object(data, at) {
                        max_count = max_count.max(c);
                    }
                }
            }
            _ => {}
        }
    }
    if leaves == 0 && !saw_pages_node {
        return None;
    }
    let n = leaves.max(max_count);
    if n == 0 {
        return None;
    }
    Some(u32::try_from(n).unwrap_or(u32::MAX))
}

/// Read a PDF name starting after the `/`, decoding `#XX` escapes. At most 16 bytes are kept.
fn read_name(data: &[u8], start: usize) -> Vec<u8> {
    let mut out = Vec::new();
    let mut k = start;
    while let Some(&c) = data.get(k) {
        if out.len() >= 16 {
            break;
        }
        if c == b'#' {
            let hex = |b: Option<&u8>| b.and_then(|b| (*b as char).to_digit(16));
            if let (Some(h), Some(l)) = (hex(data.get(k + 1)), hex(data.get(k + 2))) {
                out.push((h * 16 + l) as u8);
                k += 3;
                continue;
            }
            break;
        }
        if !c.is_ascii_alphanumeric() {
            break;
        }
        out.push(c);
        k += 1;
    }
    out
}

/// Largest `/Count N` within the object around `at`, searched in a bounded window.
fn count_in_object(data: &[u8], at: usize) -> Option<u64> {
    let start = at.saturating_sub(PAGE_DICT_WINDOW);
    let end = (at + PAGE_DICT_WINDOW).min(data.len());
    // cut at the neighbouring object boundaries so another object's /Count is never read
    let obj_start = start + rfind(&data[start..at], b"endobj").map_or(0, |p| p + 6);
    let after = &data[at..end];
    let obj_end = at + find(after, b"endobj").unwrap_or(after.len());
    max_count(&data[obj_start..obj_end])
}

fn max_count(win: &[u8]) -> Option<u64> {
    let mut best: Option<u64> = None;
    let mut i = 0usize;
    while let Some(rest) = win.get(i..) {
        let Some(rel) = find(rest, b"/Count") else { break };
        let mut j = i + rel + 6;
        i = j;
        while win.get(j).is_some_and(|c| is_ws(*c)) {
            j += 1;
        }
        let ds = j;
        let mut v: u64 = 0;
        while let Some(c) = win.get(j).filter(|c| c.is_ascii_digit()) {
            v = v.saturating_mul(10).saturating_add((*c - b'0') as u64);
            j += 1;
        }
        if j > ds {
            best = Some(best.map_or(v, |b| b.max(v)));
        }
    }
    best
}

fn is_ws(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\r' | b'\n' | 0x0C | 0)
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || hay.len() < needle.len() {
        return None;
    }
    let first = needle[0];
    let last_start = hay.len() - needle.len();
    let mut i = 0;
    while i <= last_start {
        // fast skip to next candidate first byte
        i += hay[i..=last_start].iter().position(|c| *c == first)?;
        if &hay[i..i + needle.len()] == needle {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn rfind(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || hay.len() < needle.len() {
        return None;
    }
    (0..=hay.len() - needle.len()).rev().find(|&i| &hay[i..i + needle.len()] == needle)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::caps::CapsTable;
    use contracts::{AttachmentOrigin, ProviderId};

    fn table() -> CapsTable {
        CapsTable::builtin().unwrap()
    }

    fn pdf_with_pages(n: usize) -> Vec<u8> {
        let mut s = String::from("%PDF-1.4\n1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");
        let kids: Vec<String> = (0..n).map(|i| format!("{} 0 R", 3 + i)).collect();
        s.push_str(&format!("2 0 obj\n<< /Type /Pages /Kids [{}] /Count {} >>\nendobj\n", kids.join(" "), n));
        for i in 0..n {
            s.push_str(&format!("{} 0 obj\n<< /Type /Page /Parent 2 0 R >>\nendobj\n", 3 + i));
        }
        s.push_str("trailer\n<< /Root 1 0 R >>\n%%EOF\n");
        s.into_bytes()
    }

    fn png_bytes(extra: usize) -> Vec<u8> {
        let mut v = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        v.resize(8 + extra, 0);
        v
    }

    fn img(bytes: Vec<u8>) -> Attachment {
        Attachment::new(AttachmentKind::Image, "image/png", AttachmentOrigin::File, bytes)
    }
    fn pdf(bytes: Vec<u8>) -> Attachment {
        Attachment::new(AttachmentKind::Pdf, "application/pdf", AttachmentOrigin::File, bytes)
    }

    // ---- page counter

    #[test]
    fn counts_pages() {
        assert_eq!(count_pdf_pages(&pdf_with_pages(1)), Some(1));
        assert_eq!(count_pdf_pages(&pdf_with_pages(3)), Some(3));
        assert_eq!(count_pdf_pages(&pdf_with_pages(250)), Some(250));
    }

    #[test]
    fn outline_count_is_not_a_page_count() {
        let mut s = String::from("%PDF-1.4\n");
        s.push_str("5 0 obj\n<< /Type /Outlines /Count 9999 >>\nendobj\n");
        s.push_str("2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n");
        s.push_str("3 0 obj\n<< /Type /Page /Parent 2 0 R >>\nendobj\n");
        assert_eq!(count_pdf_pages(s.as_bytes()), Some(1));
    }

    #[test]
    fn no_markers_or_not_pdf_is_none() {
        assert_eq!(count_pdf_pages(b""), None);
        assert_eq!(count_pdf_pages(b"%PDF-1.5\n1 0 obj\n<< /Type /ObjStm >>\nendobj\n"), None);
        assert_eq!(count_pdf_pages(b"hello /Type /Page"), None);
    }

    #[test]
    fn truncated_real_pdf_never_panics() {
        let full = pdf_with_pages(5);
        for n in 0..=full.len() {
            let r = count_pdf_pages(&full[..n]);
            if let Some(p) = r {
                assert!(p <= 5, "truncation must not invent pages: {p} at {n}");
            }
        }
    }

    #[test]
    fn hostile_random_buffers() {
        let mut x = 0xC0FF_EE11u32;
        let mut next = || {
            x = x.wrapping_mul(1664525).wrapping_add(1013904223);
            (x >> 24) as u8
        };
        // alphabet biased toward PDF tokens so the parser paths are hit
        let toks: [&[u8]; 10] = [b"/Type", b"/Page", b"/Pages", b"/Count", b" ", b"\n", b"endobj", b"obj", b"9999999999999999999999", b"<<"];
        for round in 0..200 {
            let len = (next() as usize) * 8 + round;
            let mut buf = b"%PDF-1.7\n".to_vec();
            if round % 2 == 0 {
                for _ in 0..len {
                    buf.push(next());
                }
            } else {
                for _ in 0..len {
                    let t = toks[(next() as usize) % toks.len()];
                    buf.extend_from_slice(t);
                }
            }
            let _ = count_pdf_pages(&buf);
        }
        // pure random without header and with huge count digits
        for _ in 0..200 {
            let len = (next() as usize) * 4;
            let buf: Vec<u8> = (0..len).map(|_| next()).collect();
            assert_eq!(count_pdf_pages(&buf), None);
        }
        let huge = b"%PDF-1.7\n1 0 obj << /Type /Pages /Count 99999999999999999999999999999 >> endobj".to_vec();
        assert_eq!(count_pdf_pages(&huge), Some(u32::MAX));
    }

    #[test]
    fn scan_is_bounded() {
        // 70 MB of filler then pages: pages beyond the bound are not seen, and it finishes.
        let mut v = b"%PDF-1.4\n".to_vec();
        v.resize(PAGE_SCAN_MAX_BYTES + 1024, b' ');
        v.extend_from_slice(b"<< /Type /Page >>");
        assert_eq!(count_pdf_pages(&v), None);
    }

    // ---- guards: boundaries

    #[test]
    fn pdf_to_provider_without_native_pdf_is_typed_unsupported() {
        let t = table();
        let e = check(&[pdf(pdf_with_pages(1))], t.get(ProviderId::DeepSeek)).unwrap_err();
        assert!(e.is_unsupported());
        assert_eq!(e, GuardError::Unsupported { index: 0, reason: Unsupported::PdfNotNative });
        let m = e.message();
        assert_eq!(m.key, "attach.pdf_not_supported");
        assert!(m.en.contains("cannot take PDFs") && !m.he.is_empty());
        // the reserved provider takes nothing
        assert!(check(&[img(png_bytes(10))], t.get(ProviderId::ChatGptSignIn)).unwrap_err().is_unsupported());
    }

    #[test]
    fn pdf_page_boundary_each_provider_with_a_limit() {
        let t = table();
        for p in [ProviderId::Anthropic, ProviderId::Google] {
            let caps = t.get(p);
            let limit = caps.max_pdf_pages.unwrap() as usize;
            let ok = check(&[pdf(pdf_with_pages(limit))], caps);
            assert!(ok.is_ok(), "{p:?} exactly at the page limit must pass: {ok:?}");
            let over = check(&[pdf(pdf_with_pages(limit + 1))], caps).unwrap_err();
            assert_eq!(over, GuardError::TooManyPages { index: 0, pages: limit as u32 + 1, limit: limit as u32 });
        }
    }

    fn padded_pdf(len: usize) -> Vec<u8> {
        let mut v = pdf_with_pages(1);
        assert!(v.len() <= len);
        v.resize(len, b' ');
        v
    }

    #[test]
    fn pdf_file_size_boundary() {
        let t = table();
        for p in [ProviderId::OpenAI, ProviderId::Google] {
            let caps = t.get(p);
            let limit = caps.max_file_bytes.unwrap() as usize;
            match check(&[pdf(padded_pdf(limit))], caps) {
                Ok(_) => {}
                Err(GuardError::TotalTooLarge { .. }) => {} // google: inline 20 MiB < 50 MiB file
                Err(e) => panic!("{p:?} exactly at max_file_bytes must not be a per-file error: {e:?}"),
            }
            let e = check(&[pdf(padded_pdf(limit + 1))], caps).unwrap_err();
            assert_eq!(e, GuardError::TooLarge { index: 0, size: limit as u64 + 1, limit: limit as u64 }, "{p:?}");
        }
    }

    #[test]
    fn pdf_over_scan_cap_is_refused_when_provider_has_page_limit() {
        let t = table();
        let caps = t.get(ProviderId::Anthropic); // file limit 128 MiB > scan cap 64 MiB
        let at = check(&[pdf(padded_pdf(PAGE_SCAN_MAX_BYTES))], caps);
        assert!(at.is_ok(), "{at:?}");
        let e = check(&[pdf(padded_pdf(PAGE_SCAN_MAX_BYTES + 1))], caps).unwrap_err();
        assert_eq!(e, GuardError::PdfTooLargeToVerify { index: 0, size: PAGE_SCAN_MAX_BYTES as u64 + 1, limit: PAGE_SCAN_MAX_BYTES as u64 });
        assert!(!e.message().he.is_empty());
    }

    #[test]
    fn null_limits_fail_closed_with_conservative_defaults() {
        let t = table();
        let c = t.get(ProviderId::OpenRouter);
        assert_eq!(c.max_file_bytes, None);
        // defaults are the lowest known values across providers
        assert_eq!(c.limit_file_bytes(), Some(50 * 1024 * 1024));
        assert_eq!(c.limit_image_bytes(), Some(7_500_000));
        assert_eq!(c.limit_pdf_pages(), Some(100));
        assert_eq!(c.limit_images(), Some(100));
        assert_eq!(c.limit_inline(), Some(20 * 1024 * 1024));
        // 60 MB PDF
        assert!(matches!(check(&[pdf(padded_pdf(60_000_000))], c).unwrap_err(), GuardError::TooLarge { .. }));
        // 101 images, 1000 images
        let many = |n: usize| (0..n).map(|_| img(png_bytes(8))).collect::<Vec<_>>();
        assert!(check(&many(100), c).is_ok());
        assert!(matches!(check(&many(101), c).unwrap_err(), GuardError::TooManyImages { .. }));
        assert!(matches!(check(&many(1000), c).unwrap_err(), GuardError::TooManyImages { .. }));
        // one 8 MB image
        assert!(matches!(check(&[img(png_bytes(8_000_000))], c).unwrap_err(), GuardError::TooLarge { .. }));
        // pages
        assert!(check(&[pdf(pdf_with_pages(100))], c).is_ok());
        assert!(matches!(check(&[pdf(pdf_with_pages(101))], c).unwrap_err(), GuardError::TooManyPages { limit: 100, .. }));
        // inline total
        let big = |n: usize| (0..n).map(|_| img(png_bytes(7_000_000))).collect::<Vec<_>>();
        assert!(check(&big(2), c).is_ok());
        assert!(matches!(check(&big(3), c).unwrap_err(), GuardError::TotalTooLarge { .. }));
        // DeepSeek images use the same fallback
        assert!(matches!(check(&[img(png_bytes(8_000_000))], t.get(ProviderId::DeepSeek)).unwrap_err(), GuardError::TooLarge { .. }));
    }

    #[test]
    fn explicit_unlimited_is_the_only_way_to_skip_a_limit() {
        let t = table();
        let mut c = t.get(ProviderId::OpenRouter).clone();
        c.unlimited = vec!["max_images".into(), "max_pdf_pages".into()];
        assert_eq!(c.limit_images(), None);
        assert_eq!(c.limit_pdf_pages(), None);
        let many: Vec<_> = (0..500).map(|_| img(png_bytes(8))).collect();
        assert!(check(&many, &c).is_ok());
        // page count unknown is then accepted and reported
        let mut v = b"%PDF-1.5\n".to_vec();
        v.extend_from_slice(b"1 0 obj << /Type /ObjStm >> endobj");
        let r = check(&[pdf(v)], &c).unwrap();
        assert!(r.has_unchecked_pages());
    }

    #[test]
    fn image_limit_is_the_min_of_image_and_file_limit() {
        let t = table();
        let mut c = t.get(ProviderId::Anthropic).clone();
        c.max_image_bytes = Some(5000);
        c.max_file_bytes = Some(1000);
        assert_eq!(c.limit_one_image_bytes(), Some(1000));
        assert!(check(&[img(png_bytes(992))], &c).is_ok());
        assert_eq!(check(&[img(png_bytes(993))], &c).unwrap_err(), GuardError::TooLarge { index: 0, size: 1001, limit: 1000 });
        c.max_image_bytes = Some(500);
        c.max_file_bytes = Some(1000);
        assert_eq!(c.limit_one_image_bytes(), Some(500));
        assert_eq!(check(&[img(png_bytes(493))], &c).unwrap_err(), GuardError::TooLarge { index: 0, size: 501, limit: 500 });
    }

    #[test]
    fn provider_with_image_false_refuses_images_even_with_formats_listed() {
        let t = table();
        let mut c = t.get(ProviderId::Anthropic).clone();
        c.image = false; // formats still non-empty: only the `image` flag must decide
        assert!(!c.image_formats.is_empty());
        assert_eq!(
            check(&[img(png_bytes(10))], &c).unwrap_err(),
            GuardError::Unsupported { index: 0, reason: Unsupported::ImagesNotSupported }
        );
    }

    #[test]
    fn page_scan_node_bound_is_enforced() {
        // 10,000 Pages nodes without /Count, then one with /Count 7777: the last is beyond the bound.
        let mut s = String::from("%PDF-1.4\n");
        for i in 0..MAX_PAGES_NODES {
            s.push_str(&format!("{} 0 obj << /Type /Pages >> endobj\n", i + 1));
        }
        assert_eq!(count_pdf_pages(s.as_bytes()), None);
        s.push_str("99999 0 obj << /Type /Pages /Count 7777 >> endobj\n");
        assert_eq!(count_pdf_pages(s.as_bytes()), None, "node number 10,001 must not be examined");
        // and one node within the bound is read
        let ok = "%PDF-1.4\n1 0 obj << /Type /Pages /Count 7777 >> endobj\n";
        assert_eq!(count_pdf_pages(ok.as_bytes()), Some(7777));
    }

    #[test]
    fn name_escapes_are_decoded() {
        let s = "%PDF-1.4\n1 0 obj << /Type /Pages /Count 2 /Kids [2 0 R 3 0 R] >> endobj\n2 0 obj << /Type/#50age >> endobj\n3 0 obj << /Type /P#61ge >> endobj\n";
        assert_eq!(count_pdf_pages(s.as_bytes()), Some(2));
        let only_leaves = "%PDF-1.4\n2 0 obj << /Type/#50age >> endobj\n3 0 obj << /Type /P#61ge >> endobj\n4 0 obj << /Type /Page >> endobj\n";
        assert_eq!(count_pdf_pages(only_leaves.as_bytes()), Some(3));
        // a bad escape never panics and is not a page
        assert_eq!(count_pdf_pages(b"%PDF-1.4\n/Type /Pag#e /Type /P#"), None);
    }

    fn objstm_pdf() -> Vec<u8> {
        let mut v = b"%PDF-1.5\n".to_vec();
        v.extend_from_slice(b"1 0 obj << /Type /ObjStm >> endobj");
        v
    }

    #[test]
    fn uncountable_pdf_is_allowed_with_a_warning() {
        let t = table();
        for p in [ProviderId::Anthropic, ProviderId::OpenAI, ProviderId::Google, ProviderId::OpenRouter] {
            let r = check(&[pdf(objstm_pdf())], t.get(p)).unwrap_or_else(|e| panic!("{p:?}: {e:?}"));
            assert_eq!(r.items[0].pages, None);
            assert_eq!(r.warnings, vec![GuardWarning::PageCountUnchecked { index: 0 }], "{p:?}");
            assert!(r.has_unchecked_pages());
            let m = r.warnings[0].message();
            assert_eq!(m.key, "attach.pages_unchecked");
            assert!(!m.he.is_empty() && !m.en.is_empty());
        }
    }

    #[test]
    fn countable_pdf_has_no_warning_and_over_limit_is_still_refused() {
        let t = table();
        let caps = t.get(ProviderId::Anthropic);
        let r = check(&[pdf(pdf_with_pages(3))], caps).unwrap();
        assert!(r.warnings.is_empty());
        assert!(!r.has_unchecked_pages());
        assert_eq!(r.items[0].pages, Some(3));
        let limit = caps.max_pdf_pages.unwrap();
        assert!(matches!(
            check(&[pdf(pdf_with_pages(limit as usize + 1))], caps).unwrap_err(),
            GuardError::TooManyPages { .. }
        ));
    }

    #[test]
    fn warning_index_points_at_the_uncountable_pdf_only() {
        let t = table();
        let r = check(&[pdf(pdf_with_pages(2)), pdf(objstm_pdf())], t.get(ProviderId::Google)).unwrap();
        assert_eq!(r.warnings, vec![GuardWarning::PageCountUnchecked { index: 1 }]);
    }

    #[test]
    fn uncountable_pdf_over_the_scan_cap_is_still_refused() {
        let t = table();
        let mut v = objstm_pdf();
        v.resize(PAGE_SCAN_MAX_BYTES + 1, b' ');
        let e = check(&[pdf(v)], t.get(ProviderId::Anthropic)).unwrap_err();
        assert!(matches!(e, GuardError::PdfTooLargeToVerify { .. }), "{e:?}");
    }

    #[test]
    fn unknown_animation_is_refused_fail_closed() {
        let t = table();
        let caps = t.get(ProviderId::OpenAI);
        // GIF cut before its blocks end: animation unknown
        let cut = b"GIF89a\x01\0\x01\0\x80\0\0\0\0\0\xFF\xFF\xFF\x2C\0\0".to_vec();
        assert_eq!(
            check(&[img(cut)], caps).unwrap_err(),
            GuardError::Unsupported { index: 0, reason: Unsupported::AnimationUnknown(Format::Gif) }
        );
        // WebP with VP8X but too short to read the animation flag
        let w = b"RIFF\0\0\0\0WEBPVP8X\x0a\0\0\0".to_vec();
        assert_eq!(
            check(&[img(w)], caps).unwrap_err(),
            GuardError::Unsupported { index: 0, reason: Unsupported::AnimationUnknown(Format::Webp) }
        );
        // wrong inner tag is not a WebP at all
        let bad = b"RIFF\0\0\0\0WEBPJUNK\0\0\0\0".to_vec();
        assert!(matches!(check(&[img(bad)], caps).unwrap_err(), GuardError::Sniff { .. }));
        // a static lossless WebP header is accepted
        let ok = b"RIFF\x10\0\0\0WEBPVP8L\0\0\0\0".to_vec();
        assert!(check(&[img(ok)], caps).is_ok());
    }

    #[test]
    fn image_size_boundary_anthropic() {
        let t = table();
        let caps = t.get(ProviderId::Anthropic);
        let limit = caps.max_image_bytes.unwrap() as usize;
        assert!(check(&[img(png_bytes(limit - 8))], caps).is_ok());
        let e = check(&[img(png_bytes(limit - 8 + 1))], caps).unwrap_err();
        assert_eq!(e, GuardError::TooLarge { index: 0, size: limit as u64 + 1, limit: limit as u64 });
    }

    #[test]
    fn image_count_boundary() {
        let t = table();
        {
            let caps = t.get(ProviderId::Anthropic);
            let limit = caps.max_images.unwrap() as usize;
            let many = |n: usize| (0..n).map(|_| img(png_bytes(16))).collect::<Vec<_>>();
            assert!(check(&many(limit), caps).is_ok());
            assert_eq!(check(&many(limit + 1), caps).unwrap_err(), GuardError::TooManyImages { count: limit as u32 + 1, limit: limit as u32 });
        }
    }

    #[test]
    fn inline_total_boundary_google_20mb() {
        let t = table();
        let caps = t.get(ProviderId::Google);
        let limit = caps.inline_limit.unwrap() as usize;
        assert_eq!(limit, 20 * 1024 * 1024);
        // images are capped at 7.5 MB each (fallback), so use three that sum to exactly the limit
        let (a, b) = (7_000_000usize, 7_000_000usize);
        let c = limit - a - b;
        assert!(check(&[img(png_bytes(a - 8)), img(png_bytes(b - 8)), img(png_bytes(c - 8))], caps).is_ok());
        let e = check(&[img(png_bytes(a - 8)), img(png_bytes(b - 8)), img(png_bytes(c - 8 + 1))], caps).unwrap_err();
        assert_eq!(e, GuardError::TotalTooLarge { total: limit as u64 + 1, limit: limit as u64 });
    }

    #[test]
    fn inline_total_boundary_openai_50mb() {
        let t = table();
        let caps = t.get(ProviderId::OpenAI);
        let limit = caps.inline_limit.unwrap() as usize;
        let mut parts: Vec<usize> = vec![7_000_000; 7];
        parts.push(limit - 49_000_000);
        let list = |extra: usize| -> Vec<Attachment> {
            let n = parts.len();
            parts.iter().enumerate().map(|(i, p)| img(png_bytes(p - 8 + if i == n - 1 { extra } else { 0 }))).collect()
        };
        assert!(check(&list(0), caps).is_ok());
        assert_eq!(check(&list(1), caps).unwrap_err(), GuardError::TotalTooLarge { total: limit as u64 + 1, limit: limit as u64 });
    }

    #[test]
    fn image_images_count_openai_boundary() {
        let t = table();
        let caps = t.get(ProviderId::OpenAI);
        let limit = caps.max_images.unwrap() as usize;
        let many = |n: usize| (0..n).map(|_| img(png_bytes(8))).collect::<Vec<_>>();
        assert!(check(&many(limit), caps).is_ok());
        assert!(matches!(check(&many(limit + 1), caps).unwrap_err(), GuardError::TooManyImages { .. }));
    }

    #[test]
    fn google_images_count_boundary_is_3600() {
        let t = table();
        let caps = t.get(ProviderId::Google);
        assert_eq!(caps.max_images, Some(3600));
        // tiny pngs: 3600 * 16 bytes is far under 20 MB
        let many = |n: usize| (0..n).map(|_| img(png_bytes(8))).collect::<Vec<_>>();
        assert!(check(&many(3600), caps).is_ok());
        assert!(matches!(check(&many(3601), caps).unwrap_err(), GuardError::TooManyImages { count: 3601, limit: 3600 }));
    }

    // ---- guards: type rules

    #[test]
    fn bytes_decide_not_the_declared_type() {
        let t = table();
        let caps = t.get(ProviderId::Anthropic);
        // PDF bytes declared as image
        let lie = Attachment::new(AttachmentKind::Image, "image/png", AttachmentOrigin::File, pdf_with_pages(1));
        assert_eq!(check(&[lie], caps).unwrap_err(), GuardError::KindMismatch { index: 0 });
        // exe bytes declared as PDF
        let exe = Attachment::new(AttachmentKind::Pdf, "application/pdf", AttachmentOrigin::File, b"MZ\x90\0rest".to_vec());
        assert!(matches!(check(&[exe], caps).unwrap_err(), GuardError::Sniff { index: 0, source: SniffError::Unrecognized }));
        let empty = img(vec![]);
        assert!(matches!(check(&[empty], caps).unwrap_err(), GuardError::Sniff { source: SniffError::Empty, .. }));
    }

    #[test]
    fn heic_only_where_listed() {
        let t = table();
        let heic = || img(b"\0\0\0\x18ftypheic\0\0\0\0".to_vec());
        assert!(check(&[heic()], t.get(ProviderId::Google)).is_ok());
        assert_eq!(
            check(&[heic()], t.get(ProviderId::Anthropic)).unwrap_err(),
            GuardError::Unsupported { index: 0, reason: Unsupported::ImageFormat(Format::Heic) }
        );
    }

    #[test]
    fn animated_gif_refused_still_gif_ok() {
        let t = table();
        let caps = t.get(ProviderId::OpenAI);
        let one: &[u8] = &[
            b'G', b'I', b'F', b'8', b'9', b'a', 1, 0, 1, 0, 0x80, 0, 0, 0, 0, 0, 0xFF, 0xFF, 0xFF, 0x2C, 0, 0, 0, 0, 1, 0, 1, 0, 0, 2, 2, 0x44, 1, 0,
            0x3B,
        ];
        assert!(check(&[img(one.to_vec())], caps).is_ok());
        let mut two = one[..one.len() - 1].to_vec();
        two.extend_from_slice(&one[19..one.len() - 1]);
        two.push(0x3B);
        assert_eq!(
            check(&[img(two)], caps).unwrap_err(),
            GuardError::Unsupported { index: 0, reason: Unsupported::Animated(Format::Gif) }
        );
    }

    #[test]
    fn empty_list_is_ok() {
        let t = table();
        let r = check(&[], t.get(ProviderId::Anthropic)).unwrap();
        assert_eq!((r.total_bytes, r.image_count), (0, 0));
    }

    #[test]
    fn every_refusal_has_both_languages() {
        let errs = [
            GuardError::KindMismatch { index: 0 },
            GuardError::TooLarge { index: 0, size: 2, limit: 1 },
            GuardError::TooManyPages { index: 0, pages: 2, limit: 1 },
            GuardError::TooManyImages { count: 2, limit: 1 },
            GuardError::TotalTooLarge { total: 2, limit: 1 },
            GuardError::Sniff { index: 0, source: SniffError::Empty },
            GuardError::Unsupported { index: 0, reason: Unsupported::PdfNotNative },
            GuardError::Unsupported { index: 0, reason: Unsupported::ImagesNotSupported },
            GuardError::Unsupported { index: 0, reason: Unsupported::ImageFormat(Format::Heic) },
            GuardError::Unsupported { index: 0, reason: Unsupported::Animated(Format::Gif) },
            GuardError::Unsupported { index: 0, reason: Unsupported::AnimationUnknown(Format::Gif) },
            GuardError::PdfTooLargeToVerify { index: 0, size: 2, limit: 1 },
        ];
        let mut keys = std::collections::HashSet::new();
        for e in errs {
            let m = e.message();
            assert!(m.key.starts_with("attach.") && !m.he.is_empty() && !m.en.is_empty(), "{e:?}");
            keys.insert(m.key);
        }
        assert!(keys.len() >= 12);
    }
}
