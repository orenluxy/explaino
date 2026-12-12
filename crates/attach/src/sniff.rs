//! File type detection by magic bytes only. A file name or extension is never an input.
//!
//! Accepted: png, jpeg, webp, gif, heic, heif, pdf. Everything else is a typed error.
//! A PDF must start with `%PDF-` at byte 0 (stricter than the spec, which allows junk before it:
//! this refuses polyglot files that hide a PDF behind another header).

use contracts::AttachmentKind;

/// Bilingual, plain-words message. `key` is stable for the UI; `he` and `en` are the texts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Message {
    pub key: &'static str,
    pub he: &'static str,
    pub en: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Format {
    Png,
    Jpeg,
    Webp,
    Gif,
    Heic,
    Heif,
    Pdf,
}

impl Format {
    /// Lower-case name, as used in `caps.json`.
    pub fn name(self) -> &'static str {
        match self {
            Format::Png => "png",
            Format::Jpeg => "jpeg",
            Format::Webp => "webp",
            Format::Gif => "gif",
            Format::Heic => "heic",
            Format::Heif => "heif",
            Format::Pdf => "pdf",
        }
    }

    pub fn from_name(s: &str) -> Option<Format> {
        Some(match s {
            "png" => Format::Png,
            "jpeg" => Format::Jpeg,
            "webp" => Format::Webp,
            "gif" => Format::Gif,
            "heic" => Format::Heic,
            "heif" => Format::Heif,
            "pdf" => Format::Pdf,
            _ => return None,
        })
    }

    pub fn mime(self) -> &'static str {
        match self {
            Format::Png => "image/png",
            Format::Jpeg => "image/jpeg",
            Format::Webp => "image/webp",
            Format::Gif => "image/gif",
            Format::Heic => "image/heic",
            Format::Heif => "image/heif",
            Format::Pdf => "application/pdf",
        }
    }

    pub fn kind(self) -> AttachmentKind {
        match self {
            Format::Pdf => AttachmentKind::Pdf,
            _ => AttachmentKind::Image,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sniffed {
    pub format: Format,
    /// `Some(true)` animated, `Some(false)` single frame, `None` not applicable or unknown.
    /// Best effort for gif and webp.
    pub animated: Option<bool>,
}

impl Sniffed {
    pub fn mime(&self) -> &'static str {
        self.format.mime()
    }
    pub fn kind(&self) -> AttachmentKind {
        self.format.kind()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SniffError {
    #[error("the file is empty")]
    Empty,
    #[error("the file type is not recognised")]
    Unrecognized,
}

impl SniffError {
    pub fn message(&self) -> Message {
        match self {
            SniffError::Empty => Message {
                key: "attach.empty",
                he: "הקובץ ריק.",
                en: "The file is empty.",
            },
            SniffError::Unrecognized => Message {
                key: "attach.unrecognized",
                he: "סוג הקובץ לא נתמך. אפשר לצרף תמונה (PNG, JPEG, WebP, GIF) או PDF.",
                en: "This file type is not supported. You can attach an image (PNG, JPEG, WebP, GIF) or a PDF.",
            },
        }
    }
}

const PNG_SIG: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

/// Identify `bytes` by content. Never panics, reads at most a bounded prefix
/// (plus a bounded walk of the first GIF blocks).
pub fn sniff(bytes: &[u8]) -> Result<Sniffed, SniffError> {
    if bytes.is_empty() {
        return Err(SniffError::Empty);
    }
    let some = |format, animated| Ok(Sniffed { format, animated });

    if bytes.starts_with(&PNG_SIG) {
        // APNG would be flagged by an `acTL` chunk, but decoders read the first frame: not animated for our purposes.
        return some(Format::Png, None);
    }
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return some(Format::Jpeg, None);
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        // the first chunk tag must be a real WebP one; anything else is not a WebP we accept
        if bytes.len() >= 16 && matches!(&bytes[12..16], b"VP8X" | b"VP8 " | b"VP8L") {
            return some(Format::Webp, webp_animated(bytes));
        }
        return Err(SniffError::Unrecognized);
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return some(Format::Gif, gif_animated(bytes));
    }
    if bytes.len() >= 12 && &bytes[4..8] == b"ftyp" {
        let brand = &bytes[8..12];
        match brand {
            b"heic" | b"heix" | b"hevc" | b"hevx" | b"heim" | b"heis" => return some(Format::Heic, None),
            b"mif1" | b"msf1" => return some(Format::Heif, None),
            _ => return Err(SniffError::Unrecognized), // avif, mp4, mov ... are not accepted
        }
    }
    if bytes.starts_with(b"%PDF-") {
        return some(Format::Pdf, None);
    }
    Err(SniffError::Unrecognized)
}

fn webp_animated(bytes: &[u8]) -> Option<bool> {
    // Extended format: "VP8X" chunk at 12, flags byte at 20, animation bit = 0x02.
    if bytes.len() >= 21 && &bytes[12..16] == b"VP8X" {
        return Some(bytes[20] & 0x02 != 0);
    }
    if bytes.len() >= 16 && matches!(&bytes[12..16], b"VP8 " | b"VP8L") {
        return Some(false);
    }
    None
}

/// Walk GIF blocks (bounded) and count image descriptors. More than one frame = animated.
fn gif_animated(bytes: &[u8]) -> Option<bool> {
    const MAX_STEPS: usize = 4096;
    let mut i = 13usize; // header 6 + logical screen descriptor 7
    let packed = *bytes.get(10)?;
    if packed & 0x80 != 0 {
        i = i.checked_add(3usize << ((packed & 0x07) as usize + 1))?;
    }
    let mut frames = 0u32;
    for _ in 0..MAX_STEPS {
        match *bytes.get(i)? {
            0x3B => return Some(frames > 1),
            0x21 => {
                // extension: label, then sub-blocks
                i = skip_sub_blocks(bytes, i.checked_add(2)?)?;
            }
            0x2C => {
                frames += 1;
                if frames > 1 {
                    return Some(true);
                }
                let p = *bytes.get(i.checked_add(9)?)?;
                i = i.checked_add(10)?;
                if p & 0x80 != 0 {
                    i = i.checked_add(3usize << ((p & 0x07) as usize + 1))?;
                }
                i = i.checked_add(1)?; // LZW minimum code size
                i = skip_sub_blocks(bytes, i)?;
            }
            _ => return None,
        }
    }
    None
}

fn skip_sub_blocks(bytes: &[u8], mut i: usize) -> Option<usize> {
    loop {
        let len = *bytes.get(i)? as usize;
        i = i.checked_add(1)?;
        if len == 0 {
            return Some(i);
        }
        i = i.checked_add(len)?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(b: &[u8]) -> Result<Format, SniffError> {
        sniff(b).map(|x| x.format)
    }

    // 1x1 GIF, one frame.
    const GIF1: &[u8] = &[
        b'G', b'I', b'F', b'8', b'9', b'a', 1, 0, 1, 0, 0x80, 0, 0, 0, 0, 0, 0xFF, 0xFF, 0xFF, 0x2C, 0, 0, 0, 0, 1, 0, 1,
        0, 0, 2, 2, 0x44, 1, 0, 0x3B,
    ];

    #[test]
    fn table() {
        let mut png = PNG_SIG.to_vec();
        png.extend_from_slice(b"rest");
        assert_eq!(s(&png), Ok(Format::Png));
        assert_eq!(s(&[0xFF, 0xD8, 0xFF, 0xE0, 0, 0x10]), Ok(Format::Jpeg));
        assert_eq!(s(b"RIFF\x10\0\0\0WEBPVP8L\0\0\0\0"), Ok(Format::Webp));
        assert_eq!(s(b"RIFF\x10\0\0\0WEBPVP8 \0\0\0\0"), Ok(Format::Webp));
        assert_eq!(s(b"GIF87a"), Ok(Format::Gif));
        assert_eq!(s(b"\0\0\0\x18ftypheic\0\0\0\0"), Ok(Format::Heic));
        assert_eq!(s(b"\0\0\0\x18ftypmif1\0\0\0\0"), Ok(Format::Heif));
        assert_eq!(s(b"%PDF-1.7\n"), Ok(Format::Pdf));
    }

    #[test]
    fn mime_and_kind() {
        let p = sniff(b"%PDF-1.4").unwrap();
        assert_eq!(p.mime(), "application/pdf");
        assert_eq!(p.kind(), AttachmentKind::Pdf);
        let j = sniff(&[0xFF, 0xD8, 0xFF]).unwrap();
        assert_eq!(j.kind(), AttachmentKind::Image);
    }

    #[test]
    fn empty_and_truncated_and_unknown() {
        assert_eq!(s(b""), Err(SniffError::Empty));
        assert_eq!(s(&[0x89, b'P', b'N']), Err(SniffError::Unrecognized)); // truncated PNG signature
        assert_eq!(s(&[0xFF, 0xD8]), Err(SniffError::Unrecognized)); // truncated JPEG
        assert_eq!(s(b"RIFF\0\0\0\0WAVE"), Err(SniffError::Unrecognized)); // RIFF but not WEBP
        assert_eq!(s(b"RIFF\0\0\0\0WEB"), Err(SniffError::Unrecognized));
        assert_eq!(s(b"RIFF\0\0\0\0WEBPJUNK\0\0\0\0"), Err(SniffError::Unrecognized)); // wrong inner tag
        assert_eq!(s(b"RIFF\0\0\0\0WEBP"), Err(SniffError::Unrecognized)); // no inner tag
        assert_eq!(s(&[0x89, b'P', b'N', b'G']), Err(SniffError::Unrecognized)); // 4-byte PNG prefix: full 8-byte magic needed
        assert_eq!(s(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A]), Err(SniffError::Unrecognized)); // 7 of 8
        let mut bad = PNG_SIG.to_vec();
        bad[7] = 0x0B;
        assert_eq!(s(&bad), Err(SniffError::Unrecognized));
        assert_eq!(s(b"%PDF"), Err(SniffError::Unrecognized)); // no dash
        assert_eq!(s(b"MZ\x90\0"), Err(SniffError::Unrecognized)); // exe
        assert_eq!(s(b"PK\x03\x04"), Err(SniffError::Unrecognized)); // zip/docx
        assert_eq!(s(b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>"), Err(SniffError::Unrecognized));
        assert_eq!(s(b"\0\0\0\x18ftypavif\0\0\0\0"), Err(SniffError::Unrecognized));
        assert_eq!(s(b"\0\0\0\x18ftypisom\0\0\0\0"), Err(SniffError::Unrecognized)); // mp4
        assert_eq!(s(b"ftyp"), Err(SniffError::Unrecognized));
    }

    #[test]
    fn polyglot_junk_before_pdf_is_refused() {
        assert_eq!(s(b"\n\n%PDF-1.7"), Err(SniffError::Unrecognized));
        assert_eq!(s(b"MZ....%PDF-1.7"), Err(SniffError::Unrecognized));
    }

    #[test]
    fn polyglot_first_magic_wins() {
        // A PNG header followed by a PDF body is a PNG; a JPEG start with PDF text later is a JPEG.
        let mut v = PNG_SIG.to_vec();
        v.extend_from_slice(b"%PDF-1.7");
        assert_eq!(s(&v), Ok(Format::Png));
        let mut v = b"GIF89a".to_vec();
        v.extend_from_slice(b"%PDF-1.7");
        assert_eq!(s(&v), Ok(Format::Gif));
    }

    #[test]
    fn extension_is_not_an_input() {
        // The API takes bytes only: a PNG named .pdf is a PNG by construction (nothing to pass).
        let mut v = PNG_SIG.to_vec();
        v.push(0);
        assert_eq!(s(&v), Ok(Format::Png));
    }

    #[test]
    fn gif_animation_flag() {
        assert_eq!(sniff(GIF1).unwrap().animated, Some(false));
        // two frames: duplicate the image descriptor block before the trailer
        let mut two = GIF1[..GIF1.len() - 1].to_vec();
        two.extend_from_slice(&GIF1[19..GIF1.len() - 1]);
        two.push(0x3B);
        assert_eq!(sniff(&two).unwrap().animated, Some(true));
        // second frame starts but the file is cut right after its 0x2C: still animated (decided at the marker)
        let cut = GIF1.len() - 1 + 1; // first frame complete + second 0x2C
        let mut cut_two = GIF1[..GIF1.len() - 1].to_vec();
        cut_two.push(0x2C);
        assert_eq!(cut, cut_two.len());
        assert_eq!(sniff(&cut_two).unwrap().animated, Some(true));
        cut_two.extend_from_slice(&[0, 0, 0]);
        assert_eq!(sniff(&cut_two).unwrap().animated, Some(true));
        // truncated: unknown, never a panic
        assert_eq!(sniff(&GIF1[..20]).unwrap().animated, None);
        assert_eq!(sniff(b"GIF89a").unwrap().animated, None);
    }

    #[test]
    fn webp_animation_flag() {
        let mut v = b"RIFF\0\0\0\0WEBPVP8X\x0a\0\0\0".to_vec();
        v.push(0x02);
        v.extend_from_slice(&[0; 9]);
        assert_eq!(sniff(&v).unwrap().animated, Some(true));
        v[20] = 0;
        assert_eq!(sniff(&v).unwrap().animated, Some(false));
    }

    #[test]
    fn never_panics_on_random_prefixes() {
        let mut x = 0x1234_5678u32;
        for _ in 0..2000 {
            let len = (x % 40) as usize;
            let mut b = Vec::new();
            for _ in 0..len {
                x = x.wrapping_mul(1664525).wrapping_add(1013904223);
                b.push((x >> 24) as u8);
            }
            let _ = sniff(&b);
        }
        // every prefix of valid-looking headers
        for full in [GIF1, b"RIFF\0\0\0\0WEBPVP8X\x0a\0\0\0\x02\0\0\0\0\0\0\0\0\0".as_slice()] {
            for n in 0..full.len() {
                let _ = sniff(&full[..n]);
            }
        }
    }

    #[test]
    fn messages_have_keys_and_both_languages() {
        for e in [SniffError::Empty, SniffError::Unrecognized] {
            let m = e.message();
            assert!(m.key.starts_with("attach.") && !m.he.is_empty() && !m.en.is_empty());
        }
    }
}
