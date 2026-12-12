use capture::redact::{redact_rgba, ImageError, ImageMode};
use contracts::Rect;

const W: u32 = 64;
const H: u32 = 48;

/// Noisy gradient: no two neighbours equal, so any averaging changes pixels.
fn image() -> Vec<u8> {
    let mut v = Vec::new();
    for y in 0..H {
        for x in 0..W {
            v.extend_from_slice(&[(x * 3 + y * 7) as u8 ^ 0x5a, (x * 11) as u8, (y * 13 + x) as u8, 255 - (x as u8 % 5)]);
        }
    }
    v
}

fn inside(r: &Rect, x: u32, y: u32) -> bool {
    (x as i64) >= r.x as i64 && (x as i64) < r.x as i64 + r.width as i64
        && (y as i64) >= r.y as i64 && (y as i64) < r.y as i64 + r.height as i64
}

fn check(mode: ImageMode, rects: &[Rect]) {
    let orig = image();
    let mut img = orig.clone();
    redact_rgba(&mut img, W, H, rects, mode).unwrap();
    let (mut changed_in, mut total_in) = (0, 0);
    for y in 0..H {
        for x in 0..W {
            let i = ((y * W + x) * 4) as usize;
            let in_any = rects.iter().any(|r| inside(r, x, y));
            if in_any {
                total_in += 1;
                if img[i..i + 4] != orig[i..i + 4] { changed_in += 1; }
            } else {
                assert_eq!(img[i..i + 4], orig[i..i + 4], "pixel outside rects changed at {x},{y}");
            }
        }
    }
    assert!(changed_in * 10 >= total_in * 9, "only {changed_in}/{total_in} pixels changed inside");
}

#[test]
fn fill_changes_inside_only() {
    check(ImageMode::Fill([0, 0, 0]), &[Rect { x: 10, y: 8, width: 30, height: 12 }]);
}

#[test]
fn pixelate_changes_inside_only() {
    check(ImageMode::Pixelate, &[Rect { x: 10, y: 8, width: 30, height: 12 }, Rect { x: 50, y: 30, width: 10, height: 10 }]);
}

#[test]
fn fill_is_exact_and_opaque() {
    let mut img = image();
    redact_rgba(&mut img, W, H, &[Rect { x: 0, y: 0, width: 2, height: 2 }], ImageMode::Fill([1, 2, 3])).unwrap();
    assert_eq!(&img[0..4], &[1, 2, 3, 255]);
}

#[test]
fn rects_are_clipped_and_negative_origin_is_ok() {
    let orig = image();
    let mut img = orig.clone();
    let n = redact_rgba(&mut img, W, H, &[
        Rect { x: -20, y: -20, width: 30, height: 30 },
        Rect { x: 60, y: 40, width: 500, height: 500 },
        Rect { x: 1000, y: 1000, width: 5, height: 5 },
        Rect { x: 5, y: 5, width: 0, height: 9 },
    ], ImageMode::Fill([9, 9, 9])).unwrap();
    assert_eq!(n, 2);
    assert_eq!(&img[0..4], &[9, 9, 9, 255]);
    let mid = ((24 * W + 32) * 4) as usize;
    assert_eq!(img[mid..mid + 4], orig[mid..mid + 4]);
}

#[test]
fn bad_buffer_is_an_error_not_a_panic() {
    let mut img = vec![0u8; 10];
    assert_eq!(
        redact_rgba(&mut img, W, H, &[], ImageMode::Pixelate),
        Err(ImageError::BadBuffer { expected: (W * H * 4) as usize, actual: 10 })
    );
}

#[test]
fn pixelate_destroys_detail_inside_one_block() {
    let mut img = image();
    redact_rgba(&mut img, W, H, &[Rect { x: 0, y: 0, width: 16, height: 8 }], ImageMode::Pixelate).unwrap();
    // block is >= 8 px: all pixels of the first 8x8 block are equal
    let first = img[0..4].to_vec();
    for y in 0..8u32 { for x in 0..8u32 {
        let i = ((y * W + x) * 4) as usize;
        assert_eq!(img[i..i + 4], first[..]);
    } }
}
