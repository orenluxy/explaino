//! Pixel pipeline for the Windows capturer, pure and tested on Linux.
//!
//! ORDER (fixed, PLAN 4 item 4 + T7 follow-up): the raw BGRA buffer goes through
//! 1. black-out of blocked windows (`masks`),
//! 2. conversion to RGBA,
//! 3. redaction rectangles (`redact`, for example password fields) at FULL resolution,
//! 4. downscale and PNG encode.
//!
//! Redaction after the downscale would leave a blurred but partly legible trace, and a redactor
//! that runs after the PNG exists cannot reach the pixels at all (`engine::Redactor` sees PNGs).

use capture::geometry::{self, CaptureError, Limits, RawImage};
use capture::redact::{redact_rgba, ImageMode};
use contracts::Rect;
use zeroize::Zeroize;

/// `raw` is top-down BGRA as grabbed. `origin` is where `raw` sits on the virtual screen.
/// `masks` are in virtual-screen pixels. `redact` are in virtual-screen pixels too.
/// Returns the PNG and how many `redact` rectangles touched the image.
pub fn prepare_image(
    mut raw: RawImage,
    origin: (i32, i32),
    masks: &[Rect],
    redact: &[Rect],
    limits: &Limits,
) -> Result<(Vec<u8>, usize), CaptureError> {
    let result = (|| {
        geometry::mask_rects(&mut raw, origin, masks);
        geometry::bgra_to_rgba_opaque(&mut raw.data);
        let here = Rect { x: origin.0, y: origin.1, width: raw.width, height: raw.height };
        let local: Vec<Rect> = redact.iter().map(|r| geometry::relative_to(r, &here)).collect();
        let touched = redact_rgba(&mut raw.data, raw.width, raw.height, &local, ImageMode::Fill([0, 0, 0]))
            .map_err(|_| CaptureError::Encode("bad image buffer".into()))?;
        let png = geometry::encode_capped(&raw, limits)?;
        Ok((png, touched))
    })();
    // The raw pixels are the whole screenshot: wipe them on every path, not just drop them.
    raw.data.zeroize();
    result
}

/// Read the pixel size from a PNG header (IHDR). `None` for anything else.
pub fn png_size(bytes: &[u8]) -> Option<(u32, u32)> {
    const SIG: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    if bytes.len() < 24 || bytes[..8] != SIG || &bytes[12..16] != b"IHDR" {
        return None;
    }
    let w = u32::from_be_bytes(bytes[16..20].try_into().ok()?);
    let h = u32::from_be_bytes(bytes[20..24].try_into().ok()?);
    Some((w, h))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode(png_bytes: &[u8]) -> (u32, u32, Vec<u8>) {
        let dec = png::Decoder::new(std::io::Cursor::new(png_bytes));
        let mut r = dec.read_info().unwrap();
        let mut buf = vec![0; r.output_buffer_size().unwrap()];
        let info = r.next_frame(&mut buf).unwrap();
        buf.truncate(info.buffer_size());
        (info.width, info.height, buf)
    }

    fn px(buf: &[u8], w: u32, x: u32, y: u32) -> [u8; 3] {
        let i = ((y * w + x) * 4) as usize;
        [buf[i], buf[i + 1], buf[i + 2]]
    }

    fn white(w: u32, h: u32) -> RawImage {
        RawImage { width: w, height: h, data: vec![255; (w * h * 4) as usize] }
    }

    #[test]
    fn redaction_rects_become_black_and_the_rest_is_untouched() {
        let raw = white(100, 40);
        // virtual-screen rect; the image sits at (10, 20)
        let (png_bytes, touched) =
            prepare_image(raw, (10, 20), &[], &[Rect { x: 30, y: 30, width: 20, height: 10 }], &Limits::default()).unwrap();
        assert_eq!(touched, 1);
        let (w, _, buf) = decode(&png_bytes);
        assert_eq!(px(&buf, w, 25, 15), [0, 0, 0], "inside the rectangle (local 20..40, 10..20)");
        assert_eq!(px(&buf, w, 5, 5), [255, 255, 255]);
        assert_eq!(px(&buf, w, 60, 15), [255, 255, 255]);
    }

    #[test]
    fn blocked_windows_are_blacked_out() {
        let raw = white(50, 50);
        let (png_bytes, _) = prepare_image(raw, (0, 0), &[Rect { x: 0, y: 0, width: 10, height: 10 }], &[], &Limits::default()).unwrap();
        let (w, _, buf) = decode(&png_bytes);
        assert_eq!(px(&buf, w, 5, 5), [0, 0, 0]);
        assert_eq!(px(&buf, w, 20, 20), [255, 255, 255]);
    }

    #[test]
    fn redaction_runs_on_full_resolution_before_the_downscale() {
        // 3000 wide > 1920: the output is scaled. The rectangle is given in FULL-resolution
        // coordinates and must land at the scaled position. If redaction ran after the
        // downscale, x = 2400..2700 would be outside the 1920 px image and nothing would be black.
        let raw = white(3000, 100);
        let (png_bytes, touched) =
            prepare_image(raw, (0, 0), &[], &[Rect { x: 2400, y: 0, width: 300, height: 100 }], &Limits::default()).unwrap();
        assert_eq!(touched, 1);
        let (w, h, buf) = decode(&png_bytes);
        assert_eq!(w, 1920, "the image was downscaled");
        assert_eq!(px(&buf, w, 1600, h / 2), [0, 0, 0], "2400..2700 scales to about 1536..1728");
        assert_eq!(px(&buf, w, 100, h / 2), [255, 255, 255]);
    }

    #[test]
    fn png_size_reads_the_header_and_refuses_junk() {
        let (png_bytes, _) = prepare_image(white(7, 3), (0, 0), &[], &[], &Limits::default()).unwrap();
        assert_eq!(png_size(&png_bytes), Some((7, 3)));
        assert_eq!(png_size(b"not a png at all, just text bytes"), None);
        assert_eq!(png_size(&[]), None);
    }
}
