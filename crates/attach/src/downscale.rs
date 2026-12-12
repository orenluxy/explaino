//! Local downscale of PNG / JPEG / WebP so the long edge is at most N pixels (default 1920).
//!
//! Pure Rust (`image` crate with only png, jpeg, webp). In memory only: nothing is written to disk.
//! The pixel count is read from the header and capped BEFORE any decode, so a file that
//! claims 60000x60000 pixels is refused without allocating its pixel buffer (decompression bomb).
//! A picture already within the edge (and upright) is returned as is: no re-encode, no upscale.
//! EXIF orientation is applied before resizing, so a rotated photo is not sent sideways.
//! A re-encoded picture drops metadata (PNG stays PNG, JPEG stays JPEG, WebP becomes PNG, 16-bit becomes 8-bit).
//! With a byte cap (`downscale_with_cap`, `downscale_for`) an over-cap result falls back to JPEG at falling
//! quality when the picture has no alpha-critical content; and a re-encode never makes an already
//! small-enough picture bigger: the original is returned instead.

use std::io::Cursor;

use image::metadata::Orientation;
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits};

use crate::caps::ProviderCaps;

use crate::sniff::{sniff, Format, Message, SniffError};

/// Default long edge, pixels.
pub const DEFAULT_LONG_EDGE: u32 = 1920;
/// Most pixels (width x height) we agree to decode. 50 MP: a triple 4K strip or an 8K screen fit.
pub const MAX_DECODE_PIXELS: u64 = 50_000_000;
/// Hard cap on one side as read from the header.
pub const MAX_SIDE: u32 = 32_768;
const JPEG_QUALITY: u8 = 85;
const MAX_ALLOC_BYTES: u64 = 512 * 1024 * 1024;
/// JPEG quality steps tried when the first encode is over the byte cap.
const JPEG_LADDER: [u8; 4] = [85, 70, 55, 40];
/// Alpha below this counts as real transparency (alpha-critical): such an image stays PNG.
const ALPHA_OPAQUE_MIN: u8 = 250;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Downscaled {
    pub bytes: Vec<u8>,
    pub mime: &'static str,
    pub width: u32,
    pub height: u32,
    pub original_width: u32,
    pub original_height: u32,
    /// False when the input was already small enough and is returned unchanged.
    pub resized: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DownscaleError {
    #[error("{0}")]
    Sniff(SniffError),
    #[error("format {0:?} cannot be downscaled here")]
    NotDownscalable(Format),
    #[error("long edge must be at least 1")]
    BadTarget,
    #[error("the image header is unreadable or damaged")]
    BadHeader,
    #[error("image of {width}x{height} pixels is over the decode limit")]
    TooManyPixels { width: u32, height: u32 },
    #[error("the image could not be decoded")]
    Decode,
    #[error("the image could not be encoded")]
    Encode,
}

impl DownscaleError {
    pub fn message(&self) -> Message {
        match self {
            DownscaleError::Sniff(e) => e.message(),
            DownscaleError::NotDownscalable(_) => Message {
                key: "attach.not_downscalable",
                he: "אי אפשר לכווץ את סוג הקובץ הזה כאן.",
                en: "This file type cannot be resized here.",
            },
            DownscaleError::BadTarget => Message {
                key: "attach.bad_target",
                he: "גודל היעד לתמונה לא תקין.",
                en: "The target image size is not valid.",
            },
            DownscaleError::BadHeader | DownscaleError::Decode => Message {
                key: "attach.image_damaged",
                he: "אי אפשר לקרוא את התמונה. ייתכן שהקובץ פגום.",
                en: "The image cannot be read. The file may be damaged.",
            },
            DownscaleError::TooManyPixels { .. } => Message {
                key: "attach.image_too_many_pixels",
                he: "התמונה גדולה מדי לעיבוד (יותר מדי פיקסלים).",
                en: "The image is too large to process (too many pixels).",
            },
            DownscaleError::Encode => Message {
                key: "attach.image_encode",
                he: "לא הצלחנו לשמור את התמונה המכווצת.",
                en: "The resized image could not be saved.",
            },
        }
    }
}

fn image_format(f: Format) -> Option<ImageFormat> {
    match f {
        Format::Png => Some(ImageFormat::Png),
        Format::Jpeg => Some(ImageFormat::Jpeg),
        Format::Webp => Some(ImageFormat::WebP),
        _ => None,
    }
}

/// Dimensions from the header only. No pixel buffer is allocated.
fn header_dimensions(bytes: &[u8], fmt: ImageFormat) -> Result<(u32, u32), DownscaleError> {
    // No limits here on purpose: with an allocation limit the decoder refuses an oversized header
    // with a generic error, and we want the typed TooManyPixels answer. `into_dimensions` reads headers only.
    ImageReader::with_format(Cursor::new(bytes), fmt).into_dimensions().map_err(|_| DownscaleError::BadHeader)
}

/// Orientation from EXIF, `NoTransforms` when absent or unreadable.
fn read_orientation(bytes: &[u8], fmt: ImageFormat) -> Orientation {
    ImageReader::with_format(Cursor::new(bytes), fmt)
        .into_decoder()
        .ok()
        .and_then(|mut d| d.orientation().ok())
        .unwrap_or(Orientation::NoTransforms)
}

/// Downscale with [`DEFAULT_LONG_EDGE`], no byte cap.
pub fn downscale_default(bytes: &[u8]) -> Result<Downscaled, DownscaleError> {
    downscale(bytes, DEFAULT_LONG_EDGE)
}

/// Make the long edge at most `long_edge` pixels, keeping the aspect ratio. Never upscales. No byte cap.
pub fn downscale(bytes: &[u8], long_edge: u32) -> Result<Downscaled, DownscaleError> {
    downscale_inner(bytes, long_edge, None, MAX_ALLOC_BYTES)
}

/// Like [`downscale`], and the result is brought under `max_bytes` when that is possible.
pub fn downscale_with_cap(bytes: &[u8], long_edge: u32, max_bytes: Option<u64>) -> Result<Downscaled, DownscaleError> {
    downscale_inner(bytes, long_edge, max_bytes, MAX_ALLOC_BYTES)
}

/// Downscale for one provider: the byte cap is its per-image limit (with the conservative fallback).
pub fn downscale_for(bytes: &[u8], long_edge: u32, caps: &ProviderCaps) -> Result<Downscaled, DownscaleError> {
    downscale_inner(bytes, long_edge, caps.limit_one_image_bytes(), MAX_ALLOC_BYTES)
}

fn downscale_inner(bytes: &[u8], long_edge: u32, max_bytes: Option<u64>, max_alloc: u64) -> Result<Downscaled, DownscaleError> {
    if long_edge == 0 {
        return Err(DownscaleError::BadTarget);
    }
    let sniffed = sniff(bytes).map_err(DownscaleError::Sniff)?;
    let fmt = image_format(sniffed.format).ok_or(DownscaleError::NotDownscalable(sniffed.format))?;

    // 1. header only: dimensions, then the pixel cap, BEFORE any decode
    let (w, h) = header_dimensions(bytes, fmt)?;
    if w == 0 || h == 0 {
        return Err(DownscaleError::BadHeader);
    }
    if w > MAX_SIDE || h > MAX_SIDE || (w as u64) * (h as u64) > MAX_DECODE_PIXELS {
        return Err(DownscaleError::TooManyPixels { width: w, height: h });
    }
    // the decoded RGBA buffer must fit the allocation budget
    if (w as u64) * (h as u64) * 4 > max_alloc {
        return Err(DownscaleError::TooManyPixels { width: w, height: h });
    }

    // 2. nothing to do: small enough, upright, within the byte cap
    let orientation = read_orientation(bytes, fmt);
    let needs_resize = w.max(h) > long_edge;
    let upright = orientation == Orientation::NoTransforms;
    let over_cap = max_bytes.is_some_and(|m| bytes.len() as u64 > m);
    let original = || Downscaled {
        bytes: bytes.to_vec(),
        mime: sniffed.mime(),
        width: w,
        height: h,
        original_width: w,
        original_height: h,
        resized: false,
    };
    if !needs_resize && upright && !over_cap {
        return Ok(original());
    }

    // 3. decode with limits, apply orientation, normalise to 8 bit, resize
    let mut decoder = ImageReader::with_format(Cursor::new(bytes), fmt).into_decoder().map_err(|_| DownscaleError::Decode)?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(max_alloc);
    decoder.set_limits(limits).map_err(|_| DownscaleError::Decode)?;
    let mut img = DynamicImage::from_decoder(decoder).map_err(|_| DownscaleError::Decode)?;
    img.apply_orientation(orientation);
    let c = img.color();
    if c.bytes_per_pixel() > c.channel_count() {
        img = if c.has_alpha() { DynamicImage::ImageRgba8(img.to_rgba8()) } else { DynamicImage::ImageRgb8(img.to_rgb8()) };
    }
    if needs_resize {
        // fit inside a long_edge x long_edge box: the long edge becomes long_edge, ratio kept
        img = img.resize(long_edge, long_edge, image::imageops::FilterType::Lanczos3);
    }
    let (nw, nh) = (img.width(), img.height());

    // 4. encode, then fit the byte cap
    let (mut out, mut mime) = match sniffed.format {
        Format::Jpeg => (encode_jpeg(&img, JPEG_QUALITY)?, "image/jpeg"),
        _ => (encode_png(&img)?, "image/png"),
    };
    if let Some(cap) = max_bytes {
        if out.len() as u64 > cap && !alpha_critical(&img) {
            for q in JPEG_LADDER {
                let cand = encode_jpeg(&img, q)?;
                let fits = cand.len() as u64 <= cap;
                if cand.len() < out.len() || fits {
                    out = cand;
                    mime = "image/jpeg";
                }
                if fits {
                    break;
                }
            }
        }
    }

    // 5. a re-encode must not make an already acceptable picture bigger
    if !needs_resize && upright && out.len() >= bytes.len() {
        return Ok(original());
    }
    Ok(Downscaled { bytes: out, mime, width: nw, height: nh, original_width: w, original_height: h, resized: needs_resize || !upright || mime != sniffed.mime() })
}

/// True when the picture has real transparency (a pixel with alpha below [`ALPHA_OPAQUE_MIN`]).
fn alpha_critical(img: &DynamicImage) -> bool {
    match img {
        DynamicImage::ImageRgba8(b) => b.pixels().any(|p| p.0[3] < ALPHA_OPAQUE_MIN),
        DynamicImage::ImageLumaA8(b) => b.pixels().any(|p| p.0[1] < ALPHA_OPAQUE_MIN),
        _ => img.color().has_alpha(),
    }
}

fn encode_png(img: &DynamicImage) -> Result<Vec<u8>, DownscaleError> {
    let mut out = Cursor::new(Vec::new());
    img.write_to(&mut out, ImageFormat::Png).map_err(|_| DownscaleError::Encode)?;
    Ok(out.into_inner())
}

/// JPEG has no alpha: flatten onto white first.
fn encode_jpeg(img: &DynamicImage, quality: u8) -> Result<Vec<u8>, DownscaleError> {
    let rgb = if img.color().has_alpha() {
        let rgba = img.to_rgba8();
        let mut out = image::RgbImage::new(rgba.width(), rgba.height());
        for (x, y, p) in rgba.enumerate_pixels() {
            let a = p.0[3] as u32;
            let f = |c: u8| ((c as u32 * a + 255 * (255 - a)) / 255) as u8;
            out.put_pixel(x, y, image::Rgb([f(p.0[0]), f(p.0[1]), f(p.0[2])]));
        }
        DynamicImage::ImageRgb8(out)
    } else {
        DynamicImage::ImageRgb8(img.to_rgb8())
    };
    let mut out = Vec::new();
    let enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality);
    rgb.write_with_encoder(enc).map_err(|_| DownscaleError::Encode)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgb, RgbImage, Rgba, RgbaImage};

    fn png_of(w: u32, h: u32) -> Vec<u8> {
        let img = RgbImage::from_fn(w, h, |x, y| Rgb([(x % 251) as u8, (y % 241) as u8, 7]));
        encode_png(&DynamicImage::ImageRgb8(img)).unwrap()
    }
    fn jpeg_of(w: u32, h: u32) -> Vec<u8> {
        let img = RgbImage::from_fn(w, h, |x, y| Rgb([(x % 251) as u8, (y % 241) as u8, 7]));
        encode_jpeg(&DynamicImage::ImageRgb8(img), 85).unwrap()
    }
    fn dims(bytes: &[u8]) -> (u32, u32) {
        let i = image::load_from_memory(bytes).unwrap();
        (i.width(), i.height())
    }

    #[test]
    fn landscape_png_long_edge_and_ratio() {
        let src = png_of(4000, 1000);
        let d = downscale(&src, 1920).unwrap();
        assert!(d.resized);
        assert_eq!((d.width, d.height), (1920, 480));
        assert_eq!((d.original_width, d.original_height), (4000, 1000));
        assert_eq!(d.mime, "image/png");
        assert_eq!(dims(&d.bytes), (1920, 480));
        // aspect ratio kept (exact here: 4:1)
        assert_eq!(d.width, d.height * 4);
    }

    #[test]
    fn portrait_jpeg_stays_jpeg() {
        let src = jpeg_of(900, 3000);
        let d = downscale(&src, 1500).unwrap();
        assert_eq!(d.mime, "image/jpeg");
        assert_eq!(d.height, 1500);
        assert_eq!(d.width, 450);
        assert_eq!(dims(&d.bytes), (450, 1500));
        assert_eq!(sniff(&d.bytes).unwrap().format, Format::Jpeg);
    }

    #[test]
    fn ratio_within_one_pixel_for_odd_sizes() {
        let src = png_of(3001, 1777);
        let d = downscale(&src, 1000).unwrap();
        assert_eq!(d.width.max(d.height), 1000);
        let ideal = 1777.0 * 1000.0 / 3001.0;
        assert!((d.height as f64 - ideal).abs() <= 1.0, "{} vs {ideal}", d.height);
    }

    #[test]
    fn never_upscales_and_small_input_is_unchanged() {
        let src = png_of(640, 480);
        let d = downscale(&src, 1920).unwrap();
        assert!(!d.resized);
        assert_eq!((d.width, d.height), (640, 480));
        assert_eq!(d.bytes, src, "no re-encode when already small");
        // exactly at the edge: unchanged too
        let src = png_of(1920, 10);
        assert!(!downscale(&src, 1920).unwrap().resized);
        // one over: resized
        let src = png_of(1921, 10);
        let d = downscale(&src, 1920).unwrap();
        assert!(d.resized);
        assert_eq!(d.width, 1920);
    }

    #[test]
    fn default_edge_is_1920() {
        let src = png_of(2400, 600);
        let d = downscale_default(&src).unwrap();
        assert_eq!(d.width, 1920);
    }

    #[test]
    fn webp_becomes_png() {
        // image-webp encodes lossless webp: build one, then downscale it.
        let img = RgbaImage::from_fn(2500, 100, |x, _| Rgba([(x % 255) as u8, 3, 4, 255]));
        let mut buf = Cursor::new(Vec::new());
        DynamicImage::ImageRgba8(img).write_to(&mut buf, ImageFormat::WebP).unwrap();
        let src = buf.into_inner();
        assert_eq!(sniff(&src).unwrap().format, Format::Webp);
        let d = downscale(&src, 1000).unwrap();
        assert_eq!(d.mime, "image/png");
        assert_eq!((d.width, d.height), (1000, 40));
    }

    #[test]
    fn png_alpha_kept_in_png() {
        let img = RgbaImage::from_fn(3000, 3000, |_, _| Rgba([1, 2, 3, 0]));
        let src = encode_png(&DynamicImage::ImageRgba8(img)).unwrap();
        let d = downscale(&src, 1000).unwrap();
        let out = image::load_from_memory(&d.bytes).unwrap();
        assert!(out.color().has_alpha());
    }

    #[test]
    fn refuses_bad_input_typed() {
        assert_eq!(downscale(b"", 100).unwrap_err(), DownscaleError::Sniff(SniffError::Empty));
        assert_eq!(downscale(b"MZ\0\0", 100).unwrap_err(), DownscaleError::Sniff(SniffError::Unrecognized));
        assert_eq!(downscale(b"%PDF-1.4", 100).unwrap_err(), DownscaleError::NotDownscalable(Format::Pdf));
        assert_eq!(downscale(b"GIF89a....", 100).unwrap_err(), DownscaleError::NotDownscalable(Format::Gif));
        assert_eq!(downscale(&png_of(10, 10), 0).unwrap_err(), DownscaleError::BadTarget);
        // truncated PNG: header ok but data cut, or header cut: an error, never a panic
        let src = png_of(3000, 3000);
        for cut in [8usize, 20, 33, 100, src.len() / 2] {
            let r = downscale(&src[..cut.min(src.len())], 1000);
            assert!(r.is_err(), "cut {cut} must fail");
        }
        for e in [DownscaleError::BadHeader, DownscaleError::Decode, DownscaleError::Encode, DownscaleError::BadTarget] {
            assert!(!e.message().he.is_empty());
        }
    }

    // ---- decompression bombs

    fn crc32(data: &[u8]) -> u32 {
        let mut c = 0xFFFF_FFFFu32;
        for b in data {
            c ^= *b as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
            }
        }
        !c
    }

    /// PNG signature + valid IHDR claiming `w` x `h`, a stub IDAT, then IEND. No real image data.
    fn bomb_png(w: u32, h: u32, valid_crc: bool) -> Vec<u8> {
        let mut v = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(b"IHDR");
        ihdr.extend_from_slice(&w.to_be_bytes());
        ihdr.extend_from_slice(&h.to_be_bytes());
        ihdr.extend_from_slice(&[8, 2, 0, 0, 0]); // 8-bit RGB
        v.extend_from_slice(&13u32.to_be_bytes());
        v.extend_from_slice(&ihdr);
        let crc = if valid_crc { crc32(&ihdr) } else { 0 };
        v.extend_from_slice(&crc.to_be_bytes());
        // one tiny IDAT chunk (header readers stop at the first IDAT), then IEND
        let idat = [b'I', b'D', b'A', b'T', 0x78];
        v.extend_from_slice(&1u32.to_be_bytes());
        v.extend_from_slice(&idat);
        v.extend_from_slice(&crc32(&idat).to_be_bytes());
        v.extend_from_slice(&0u32.to_be_bytes());
        v.extend_from_slice(b"IEND");
        v.extend_from_slice(&crc32(b"IEND").to_be_bytes());
        v
    }

    #[test]
    fn png_bomb_60000x60000_refused_before_decode() {
        let r = downscale(&bomb_png(60000, 60000, true), 1920).unwrap_err();
        assert_eq!(r, DownscaleError::TooManyPixels { width: 60000, height: 60000 });
        assert_eq!(r.message().key, "attach.image_too_many_pixels");
    }

    #[test]
    fn png_bomb_bad_crc_still_refused() {
        let r = downscale(&bomb_png(60000, 60000, false), 1920).unwrap_err();
        assert!(matches!(r, DownscaleError::TooManyPixels { .. } | DownscaleError::BadHeader), "{r:?}");
    }

    #[test]
    fn png_pixel_cap_boundary() {
        // 50,000,000 pixels exactly passes the cap (then fails decode: no data), +1 row is refused up front.
        let at = downscale(&bomb_png(10_000, 5_000, true), 1920).unwrap_err();
        assert!(!matches!(at, DownscaleError::TooManyPixels { .. }), "exactly at the cap is not refused by the cap: {at:?}");
        let over = downscale(&bomb_png(10_000, 5_001, true), 1920).unwrap_err();
        assert!(matches!(over, DownscaleError::TooManyPixels { .. }));
        // a long thin strip over the side cap
        let thin = downscale(&bomb_png(40_000, 1, true), 1920).unwrap_err();
        assert!(matches!(thin, DownscaleError::TooManyPixels { .. }));
    }

    #[test]
    fn jpeg_bomb_refused() {
        // SOI, SOF0 (precision 8, 65535 x 65535, 1 component), no scan data
        let mut v = vec![0xFF, 0xD8, 0xFF, 0xC0, 0x00, 0x0B, 8];
        v.extend_from_slice(&65535u16.to_be_bytes());
        v.extend_from_slice(&65535u16.to_be_bytes());
        v.extend_from_slice(&[1, 1, 0x11, 0]);
        let r = downscale(&v, 1920).unwrap_err();
        assert!(matches!(r, DownscaleError::TooManyPixels { .. } | DownscaleError::BadHeader), "{r:?}");
    }

    #[test]
    fn webp_bomb_refused() {
        // RIFF WEBP VP8X canvas (width-1, height-1 as 24-bit) = 16,000,000 x 16,000,000
        let mut v = b"RIFF\x16\0\0\0WEBPVP8X\x0a\0\0\0".to_vec();
        v.push(0); // flags
        v.extend_from_slice(&[0, 0, 0]);
        let wm1 = 15_999_999u32.to_le_bytes();
        v.extend_from_slice(&wm1[..3]);
        v.extend_from_slice(&wm1[..3]);
        let r = downscale(&v, 1920).unwrap_err();
        assert!(matches!(r, DownscaleError::TooManyPixels { .. } | DownscaleError::BadHeader), "{r:?}");
    }

    #[test]
    fn hostile_random_images_never_panic() {
        let mut x = 0xABCD_1234u32;
        let mut next = || {
            x = x.wrapping_mul(1664525).wrapping_add(1013904223);
            (x >> 24) as u8
        };
        let heads: [&[u8]; 3] = [&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A], &[0xFF, 0xD8, 0xFF], b"RIFF\0\0\0\0WEBP"];
        for r in 0..300 {
            let mut v = heads[r % 3].to_vec();
            for _ in 0..(next() as usize * 3) {
                v.push(next());
            }
            let _ = downscale(&v, 1920);
        }
    }

    // ---- findings: bytes never grow past the cap, orientation, alloc limit

    fn noise_rgb(w: u32, h: u32) -> RgbImage {
        let mut x = 0x9E37_79B9u32;
        RgbImage::from_fn(w, h, |_, _| {
            x = x.wrapping_mul(1664525).wrapping_add(1013904223);
            Rgb([(x >> 24) as u8, (x >> 16) as u8, (x >> 8) as u8])
        })
    }

    #[test]
    fn low_quality_jpeg_is_not_made_bigger_than_its_cap() {
        // smooth picture, saved at quality 25: small file; re-encoding at q85 would be much bigger
        let img = RgbImage::from_fn(2400, 1600, |x, y| Rgb([(x / 10) as u8, (y / 7) as u8, ((x + y) / 20) as u8]));
        let mut src = Vec::new();
        let enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut src, 25);
        DynamicImage::ImageRgb8(img).write_with_encoder(enc).unwrap();
        let q85_size = downscale(&src, 1920).unwrap().bytes.len();
        let cap = src.len() as u64;
        assert!(q85_size as u64 > cap, "repro needs the plain re-encode to exceed the input: {q85_size} vs {cap}");
        let d = downscale_with_cap(&src, 1920, Some(cap)).unwrap();
        assert_eq!(d.width, 1920);
        assert!(d.bytes.len() as u64 <= cap, "out {} > cap {cap} (q85 gave {q85_size}, input {})", d.bytes.len(), src.len());
        assert_eq!(d.mime, "image/jpeg");
    }

    #[test]
    fn already_small_picture_is_never_replaced_by_a_bigger_one() {
        // within the edge but over the cap: the re-encode is tried; if it is not smaller the original stays
        let src = jpeg_of(800, 600);
        let d = downscale_with_cap(&src, 1920, Some(1)).unwrap();
        assert!(d.bytes.len() <= src.len());
        assert_eq!((d.width, d.height), (800, 600));
    }

    #[test]
    fn webp_to_png_blowup_falls_back_to_jpeg_under_the_cap() {
        let src = {
            let mut buf = Cursor::new(Vec::new());
            DynamicImage::ImageRgb8(noise_rgb(2400, 1200)).write_to(&mut buf, ImageFormat::WebP).unwrap();
            buf.into_inner()
        };
        let png_size = downscale(&src, 1920).unwrap().bytes.len();
        let cap = 1_800_000u64;
        assert!(png_size as u64 > cap, "repro needs a PNG over the cap, got {png_size}");
        let d = downscale_with_cap(&src, 1920, Some(cap)).unwrap();
        assert_eq!(d.mime, "image/jpeg");
        assert!(d.bytes.len() as u64 <= cap, "{} > {cap}", d.bytes.len());
        assert_eq!(d.width, 1920);
    }

    #[test]
    fn transparent_png_stays_png_even_over_the_cap() {
        let img = RgbaImage::from_fn(2400, 1200, |x, y| Rgba([(x % 255) as u8, (y % 255) as u8, 9, if x < 5 { 0 } else { 255 }]));
        let src = encode_png(&DynamicImage::ImageRgba8(img)).unwrap();
        let d = downscale_with_cap(&src, 1920, Some(1000)).unwrap();
        assert_eq!(d.mime, "image/png", "real transparency must not be flattened");
    }

    #[test]
    fn opaque_rgba_png_over_cap_becomes_jpeg() {
        let mut x = 7u32;
        let img = RgbaImage::from_fn(2400, 1200, |_, _| {
            x = x.wrapping_mul(1664525).wrapping_add(1013904223);
            Rgba([(x >> 24) as u8, (x >> 16) as u8, (x >> 8) as u8, 255])
        });
        let src = encode_png(&DynamicImage::ImageRgba8(img)).unwrap();
        let d = downscale_with_cap(&src, 1920, Some(1_500_000)).unwrap();
        assert_eq!(d.mime, "image/jpeg");
        assert!(d.bytes.len() <= 1_500_000);
    }

    #[test]
    fn sixteen_bit_png_is_normalised_to_eight_bit() {
        let img = image::ImageBuffer::<Rgb<u16>, Vec<u16>>::from_fn(3000, 1000, |x, y| Rgb([(x * 20) as u16, (y * 60) as u16, 40000]));
        let dynimg = DynamicImage::ImageRgb16(img);
        let src = encode_png(&dynimg).unwrap();
        let d = downscale(&src, 1500).unwrap();
        let out = image::load_from_memory(&d.bytes).unwrap();
        assert_eq!(out.color(), image::ColorType::Rgb8, "16-bit must be stored as 8-bit");
        assert_eq!((out.width(), out.height()), (1500, 500));
        assert!(d.bytes.len() < src.len(), "{} vs {}", d.bytes.len(), src.len());
    }

    /// Insert an EXIF APP1 segment with the given orientation right after SOI.
    fn with_exif_orientation(jpeg: &[u8], orientation: u16) -> Vec<u8> {
        let mut tiff = b"MM\0*\0\0\0\x08".to_vec();
        tiff.extend_from_slice(&1u16.to_be_bytes()); // one entry
        tiff.extend_from_slice(&0x0112u16.to_be_bytes());
        tiff.extend_from_slice(&3u16.to_be_bytes()); // SHORT
        tiff.extend_from_slice(&1u32.to_be_bytes());
        tiff.extend_from_slice(&orientation.to_be_bytes());
        tiff.extend_from_slice(&[0, 0]);
        tiff.extend_from_slice(&0u32.to_be_bytes()); // no next IFD
        let mut seg = vec![0xFF, 0xE1];
        let len = (2 + 6 + tiff.len()) as u16;
        seg.extend_from_slice(&len.to_be_bytes());
        seg.extend_from_slice(b"Exif\0\0");
        seg.extend_from_slice(&tiff);
        let mut out = jpeg[..2].to_vec();
        out.extend_from_slice(&seg);
        out.extend_from_slice(&jpeg[2..]);
        out
    }

    #[test]
    fn exif_orientation_6_is_applied_before_resize() {
        // landscape 3000x1000 stored sideways: orientation 6 means "rotate 90 cw" -> portrait
        let src = with_exif_orientation(&jpeg_of(3000, 1000), 6);
        let d = downscale(&src, 1920).unwrap();
        assert!(d.height > d.width, "must be portrait after rotation: {}x{}", d.width, d.height);
        assert_eq!((d.width, d.height), (640, 1920));
        assert_eq!(dims(&d.bytes), (640, 1920));
    }

    #[test]
    fn exif_orientation_on_a_small_picture_is_still_applied() {
        let src = with_exif_orientation(&jpeg_of(600, 200), 6);
        let d = downscale(&src, 1920).unwrap();
        assert_eq!((d.width, d.height), (200, 600));
        // orientation 1 (normal) leaves a small picture untouched
        let upright = with_exif_orientation(&jpeg_of(600, 200), 1);
        let d = downscale(&upright, 1920).unwrap();
        assert!(!d.resized);
        assert_eq!(d.bytes, upright);
    }

    #[test]
    fn tight_alloc_limit_refuses_before_and_during_decode() {
        let src = png_of(3000, 3000);
        // budget below width*height*4: refused up front
        let r = downscale_inner(&src, 1000, None, 1024).unwrap_err();
        assert!(matches!(r, DownscaleError::TooManyPixels { .. }), "{r:?}");
        // budget exactly the RGBA size passes the up-front check
        let exact = 3000u64 * 3000 * 4;
        assert!(downscale_inner(&src, 1000, None, exact).is_ok() || matches!(downscale_inner(&src, 1000, None, exact), Err(DownscaleError::Decode)));
        // and a normal budget works
        assert!(downscale_inner(&src, 1000, None, MAX_ALLOC_BYTES).is_ok());
        // one byte under the RGBA size is refused
        assert!(matches!(downscale_inner(&src, 1000, None, exact - 1).unwrap_err(), DownscaleError::TooManyPixels { .. }));
    }

    #[test]
    fn downscale_for_uses_the_provider_image_cap() {
        let t = crate::caps::CapsTable::builtin().unwrap();
        let caps = t.get(contracts::ProviderId::OpenRouter); // null limits: fallback 7.5 MB
        let src = png_of(2400, 1200);
        let d = downscale_for(&src, 1920, caps).unwrap();
        assert!(d.bytes.len() as u64 <= caps.limit_one_image_bytes().unwrap());
    }
}
