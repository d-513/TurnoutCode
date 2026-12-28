//! Set-of-Mark screenshot annotation (`browser_screenshot { annotate: true }`).
//!
//! Draws high-contrast bounding boxes and `[eN]` tags directly onto the captured image in Rust
//! (never mutating the page DOM, never leaking into the user's live screencast, and working
//! across cross-origin iframes).

use image::{Rgb, RgbImage};

/// Maximum number of interactive elements annotated on one screenshot.
pub const MAX_MARKS: usize = 120;

/// One interactive element to annotate.
#[derive(Clone, Debug)]
pub struct Mark {
    pub r: u32,
    /// Snapshot description of the element (for the legend).
    pub label: String,
    /// Bounding box in document CSS pixels: `[x, y, width, height]`.
    pub rect: [f64; 4],
}

/// High-contrast, distinct colors for bounding boxes and pills.
const PALETTE: [Rgb<u8>; 8] = [
    Rgb([220, 38, 38]),  // crimson
    Rgb([37, 99, 235]),  // royal blue
    Rgb([5, 150, 105]),  // emerald
    Rgb([217, 119, 6]),  // amber
    Rgb([124, 58, 237]), // violet
    Rgb([8, 145, 178]),  // cyan
    Rgb([219, 39, 119]), // magenta
    Rgb([79, 70, 229]),  // indigo
];

const WHITE: Rgb<u8> = Rgb([255, 255, 255]);
const DARK: Rgb<u8> = Rgb([15, 23, 42]);

/// Draw bounding boxes and `eN` pills for `marks` falling inside `clip` (`[x, y, width, height]`
/// in document CSS pixels) onto the decoded screenshot, returning the annotated JPEG and the
/// subset of marks that were actually drawn.
pub fn draw(
    screenshot_bytes: &[u8],
    clip: [f64; 4],
    marks: &[Mark],
) -> anyhow::Result<(Vec<u8>, Vec<Mark>)> {
    let mut img = image::load_from_memory(screenshot_bytes)?.to_rgb8();
    let drawn = draw_on(&mut img, clip, marks);
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 85).encode(
        img.as_raw(),
        img.width(),
        img.height(),
        image::ExtendedColorType::Rgb8,
    )?;
    Ok((out, drawn))
}

/// Draw onto an existing `RgbImage` and return the marks that landed inside it.
pub fn draw_on(img: &mut RgbImage, clip: [f64; 4], marks: &[Mark]) -> Vec<Mark> {
    let (iw, ih) = (img.width() as i32, img.height() as i32);
    if iw <= 0 || ih <= 0 || clip[2] <= 0.0 || clip[3] <= 0.0 {
        return Vec::new();
    }
    let sx = f64::from(iw) / clip[2];
    let sy = f64::from(ih) / clip[3];

    // Collect clipped boxes first, then draw boxes first and pills second so tags stay legible.
    let mut items: Vec<(Mark, [i32; 4], Rgb<u8>)> = Vec::new();
    for m in marks {
        if items.len() >= MAX_MARKS {
            break;
        }
        let [rx, ry, rw, rh] = m.rect;
        if rw <= 0.0 || rh <= 0.0 {
            continue;
        }
        let x0 = ((rx - clip[0]) * sx).round() as i32;
        let y0 = ((ry - clip[1]) * sy).round() as i32;
        let x1 = ((rx + rw - clip[0]) * sx).round() as i32;
        let y1 = ((ry + rh - clip[1]) * sy).round() as i32;
        let cx0 = x0.clamp(0, iw - 1);
        let cy0 = y0.clamp(0, ih - 1);
        let cx1 = x1.clamp(0, iw - 1);
        let cy1 = y1.clamp(0, ih - 1);
        if cx1 - cx0 < 4 || cy1 - cy0 < 4 {
            continue;
        }
        let color = PALETTE[items.len() % PALETTE.len()];
        items.push((m.clone(), [cx0, cy0, cx1, cy1], color));
    }

    for (_, rect, color) in &items {
        stroke_rect(img, *rect, 2, *color);
    }

    let scale = if iw >= 600 { 2 } else { 1 };
    let mut pills: Vec<[i32; 4]> = Vec::new();
    for (m, [x0, y0, x1, y1], color) in &items {
        let tag = format!("e{}", m.r);
        let (pw, ph) = pill_size(&tag, scale);
        // Prefer sitting just above top-left; fall back to inside top-left, clamped to image.
        let pref_y = if *y0 >= ph { *y0 - ph } else { *y0 };
        let base_x = (*x0).clamp(0, (iw - pw).max(0));
        let base_y = pref_y.clamp(0, (ih - ph).max(0));
        let pill = place_pill(base_x, base_y, pw, ph, *x1, *y1, iw, ih, &pills);
        pills.push(pill);
        draw_pill(img, pill, &tag, scale, *color);
    }

    items.into_iter().map(|(m, _, _)| m).collect()
}

fn overlaps(a: [i32; 4], b: [i32; 4]) -> bool {
    a[0] < b[2] && a[2] > b[0] && a[1] < b[3] && a[3] > b[1]
}

#[allow(clippy::too_many_arguments)]
fn place_pill(
    bx: i32,
    by: i32,
    pw: i32,
    ph: i32,
    box_x1: i32,
    box_y1: i32,
    iw: i32,
    ih: i32,
    placed: &[[i32; 4]],
) -> [i32; 4] {
    let clamp = |x: i32, y: i32| {
        let x = x.clamp(0, (iw - pw).max(0));
        let y = y.clamp(0, (ih - ph).max(0));
        [x, y, x + pw, y + ph]
    };
    let candidates = [
        clamp(bx, by),
        clamp(box_x1 - pw, by),
        clamp(bx, by + ph + 1),
        clamp(bx + pw + 2, by),
        clamp(bx, box_y1 - ph),
    ];
    for c in candidates {
        if !placed.iter().any(|p| overlaps(c, *p)) {
            return c;
        }
    }
    candidates[0]
}

fn put(img: &mut RgbImage, x: i32, y: i32, color: Rgb<u8>) {
    if x >= 0 && y >= 0 && (x as u32) < img.width() && (y as u32) < img.height() {
        img.put_pixel(x as u32, y as u32, color);
    }
}

fn fill_rect(img: &mut RgbImage, [x0, y0, x1, y1]: [i32; 4], color: Rgb<u8>) {
    let x0 = x0.max(0);
    let y0 = y0.max(0);
    let x1 = x1.min(img.width() as i32);
    let y1 = y1.min(img.height() as i32);
    for y in y0..y1 {
        for x in x0..x1 {
            img.put_pixel(x as u32, y as u32, color);
        }
    }
}

fn stroke_rect(img: &mut RgbImage, [x0, y0, x1, y1]: [i32; 4], thickness: i32, color: Rgb<u8>) {
    for t in 0..thickness {
        let (lx, ty, rx, by) = (x0 + t, y0 + t, x1 - t, y1 - t);
        if lx > rx || ty > by {
            break;
        }
        for x in lx..=rx {
            put(img, x, ty, color);
            put(img, x, by, color);
        }
        for y in ty..=by {
            put(img, lx, y, color);
            put(img, rx, y, color);
        }
    }
}

/// 5×7 pixel bitmap font for `e` and `0`–`9` (7 rows, MSB in bit 4).
fn glyph(c: char) -> [u8; 7] {
    match c {
        'e' => [
            0b00000, //
            0b00000, //
            0b01110, //  ###
            0b10001, // #   #
            0b11111, // #####
            0b10000, // #
            0b01111, //  ####
        ],
        '0' => [
            0b01110, //  ###
            0b10001, // #   #
            0b10011, // #  ##
            0b10101, // # # #
            0b11001, // ##  #
            0b10001, // #   #
            0b01110, //  ###
        ],
        '1' => [
            0b00100, //   #
            0b01100, //  ##
            0b00100, //   #
            0b00100, //   #
            0b00100, //   #
            0b00100, //   #
            0b01110, //  ###
        ],
        '2' => [
            0b01110, //  ###
            0b10001, // #   #
            0b00001, //     #
            0b00110, //   ##
            0b01000, //  #
            0b10000, // #
            0b11111, // #####
        ],
        '3' => [
            0b01110, //  ###
            0b10001, // #   #
            0b00001, //     #
            0b00110, //   ##
            0b00001, //     #
            0b10001, // #   #
            0b01110, //  ###
        ],
        '4' => [
            0b00010, //    #
            0b00110, //   ##
            0b01010, //  # #
            0b10010, // #  #
            0b11111, // #####
            0b00010, //    #
            0b00010, //    #
        ],
        '5' => [
            0b11111, // #####
            0b10000, // #
            0b11110, // ####
            0b00001, //     #
            0b00001, //     #
            0b10001, // #   #
            0b01110, //  ###
        ],
        '6' => [
            0b01110, //  ###
            0b10000, // #
            0b11110, // ####
            0b10001, // #   #
            0b10001, // #   #
            0b10001, // #   #
            0b01110, //  ###
        ],
        '7' => [
            0b11111, // #####
            0b00001, //     #
            0b00010, //    #
            0b00100, //   #
            0b01000, //  #
            0b01000, //  #
            0b01000, //  #
        ],
        '8' => [
            0b01110, //  ###
            0b10001, // #   #
            0b10001, // #   #
            0b01110, //  ###
            0b10001, // #   #
            0b10001, // #   #
            0b01110, //  ###
        ],
        '9' => [
            0b01110, //  ###
            0b10001, // #   #
            0b10001, // #   #
            0b01111, //  ####
            0b00001, //     #
            0b00010, //    #
            0b01100, //  ##
        ],
        _ => [0; 7],
    }
}

fn pill_size(tag: &str, scale: i32) -> (i32, i32) {
    let n = tag.len() as i32;
    let pad_x = 3 * scale;
    let pad_y = 2 * scale;
    let char_w = 5 * scale;
    let gap = scale;
    let text_w = n * char_w + (n - 1).max(0) * gap;
    (text_w + 2 * pad_x, 7 * scale + 2 * pad_y)
}

fn draw_pill(img: &mut RgbImage, pill: [i32; 4], tag: &str, scale: i32, color: Rgb<u8>) {
    fill_rect(img, pill, color);
    stroke_rect(img, [pill[0], pill[1], pill[2] - 1, pill[3] - 1], 1, DARK);
    let pad_x = 3 * scale;
    let pad_y = 2 * scale;
    let stride = 6 * scale;
    let mut cx = pill[0] + pad_x;
    let cy = pill[1] + pad_y;
    for ch in tag.chars() {
        let rows = glyph(ch);
        for (ry, row) in rows.iter().enumerate() {
            for rx in 0..5 {
                if (row >> (4 - rx)) & 1 == 1 {
                    let px = cx + rx * scale;
                    let py = cy + ry as i32 * scale;
                    fill_rect(img, [px, py, px + scale, py + scale], WHITE);
                }
            }
        }
        cx += stride;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn draws_visible_marks_and_skips_offscreen_or_tiny() {
        let mut img = RgbImage::from_pixel(400, 300, Rgb([240, 240, 240]));
        let marks = vec![
            Mark {
                r: 1,
                label: "button \"Save\" [e1]".into(),
                rect: [20.0, 40.0, 100.0, 32.0],
            },
            Mark {
                r: 2,
                label: "button \"Offscreen\" [e2]".into(),
                rect: [20.0, 500.0, 100.0, 32.0],
            },
            Mark {
                r: 3,
                label: "button \"Tiny\" [e3]".into(),
                rect: [10.0, 10.0, 1.0, 1.0],
            },
            Mark {
                r: 12,
                label: "textbox \"Email\" [e12]".into(),
                rect: [20.0, 100.0, 180.0, 28.0],
            },
        ];
        let drawn = draw_on(&mut img, [0.0, 0.0, 400.0, 300.0], &marks);
        let refs: Vec<u32> = drawn.iter().map(|m| m.r).collect();
        assert_eq!(refs, vec![1, 12]);
        // The first mark's border was painted in crimson.
        assert_eq!(*img.get_pixel(20, 40), PALETTE[0]);
        // The second drawn mark's border was painted in royal blue.
        assert_eq!(*img.get_pixel(20, 100), PALETTE[1]);
    }

    #[test]
    fn encodes_annotated_jpeg_from_png_input() {
        let img = RgbImage::from_pixel(640, 400, Rgb([255, 255, 255]));
        let mut png = std::io::Cursor::new(Vec::new());
        img.write_to(&mut png, image::ImageFormat::Png).unwrap();
        let marks = vec![Mark {
            r: 5,
            label: "link \"Docs\" [e5]".into(),
            rect: [50.0, 50.0, 80.0, 24.0],
        }];
        let (jpeg, drawn) = draw(&png.into_inner(), [0.0, 0.0, 640.0, 400.0], &marks).unwrap();
        assert!(jpeg.starts_with(&[0xff, 0xd8]));
        assert_eq!(drawn.len(), 1);
        assert_eq!(drawn[0].r, 5);
    }
}
