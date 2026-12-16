//! Set-of-Marks drawing on captured frames (`docs/01-PRD.md` FR-14, `docs/03-ACTION-IR.md` §5).
//!
//! Decodes the captured JPEG, draws a box and an `eN` label for every visible element and
//! re-encodes the frame. Pure CPU work, testable without a screen.

use bytes::Bytes;
use image::ImageFormat;
use jarvis_core::obs::{Frame, FrameMark};
use jpeg_encoder::{ColorType, Encoder};

use crate::error::CaptureError;

/// Box and label background colour (RGB).
const MARK_RGB: [u8; 3] = [255, 0, 0];
/// Label text colour (RGB).
const LABEL_TEXT_RGB: [u8; 3] = [255, 255, 255];
/// Box outline thickness in pixels.
const OUTLINE: i32 = 2;
/// Scale factor applied to the built-in 5×7 bitmap glyphs.
const GLYPH_SCALE: i32 = 2;
const GLYPH_WIDTH: i32 = 5;
const GLYPH_HEIGHT: i32 = 7;
const GLYPH_ADVANCE: i32 = (GLYPH_WIDTH + 1) * GLYPH_SCALE;
const LABEL_PAD: i32 = 2;

/// Bitmaps for `e` and the digits (`0..=9`), 5 bits wide, MSB first.
const GLYPH_E: [u8; 7] = [
    0b00000, 0b00000, 0b01110, 0b10001, 0b11111, 0b10000, 0b01110,
];
const DIGITS: [[u8; 7]; 10] = [
    [
        0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110,
    ],
    [
        0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110,
    ],
    [
        0b01110, 0b10001, 0b00001, 0b00010, 0b00100, 0b01000, 0b11111,
    ],
    [
        0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110,
    ],
    [
        0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010,
    ],
    [
        0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110,
    ],
    [
        0b00110, 0b01000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110,
    ],
    [
        0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000,
    ],
    [
        0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110,
    ],
    [
        0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100,
    ],
];

/// Draws numbered boxes for `marks` on `frame` and returns the re-encoded frame.
///
/// Returns the frame unchanged when there are no marks. The frame's id, geometry and
/// `dirty` flag are preserved; only `jpeg` is replaced on success.
///
/// # Errors
/// Returns [`CaptureError::InvalidFrame`] when the JPEG cannot be decoded or does not
/// match the frame's dimensions, and [`CaptureError::Processing`] when encoding fails.
pub fn draw_marks(frame: &Frame, marks: &[FrameMark], quality: u8) -> Result<Frame, CaptureError> {
    if marks.is_empty() {
        return Ok(frame.clone());
    }
    let decoded =
        image::load_from_memory_with_format(&frame.jpeg, ImageFormat::Jpeg).map_err(|err| {
            CaptureError::InvalidFrame(format!("could not decode the frame for marks: {err}"))
        })?;
    let mut rgb = decoded.to_rgb8();
    let (width, height) = (rgb.width(), rgb.height());
    if width != frame.width || height != frame.height {
        return Err(CaptureError::InvalidFrame(format!(
            "frame JPEG is {width}x{height}, expected {}x{}",
            frame.width, frame.height
        )));
    }
    // Draw larger boxes first so nested child boxes and their labels stay on top.
    let mut ordered: Vec<&FrameMark> = marks.iter().collect();
    ordered.sort_by_key(|mark| {
        (
            std::cmp::Reverse(i64::from(mark.rect.w.max(0)) * i64::from(mark.rect.h.max(0))),
            mark.el.get(),
        )
    });
    let image_width = i32::try_from(width).unwrap_or(i32::MAX);
    let image_height = i32::try_from(height).unwrap_or(i32::MAX);
    for mark in ordered {
        draw_mark(rgb.as_mut(), image_width, image_height, mark);
    }
    encode_marked(frame, &rgb, quality)
}

fn draw_mark(buf: &mut [u8], width: i32, height: i32, mark: &FrameMark) {
    let x0 = mark.rect.x.max(0);
    let y0 = mark.rect.y.max(0);
    let x1 = mark.rect.x.saturating_add(mark.rect.w).min(width);
    let y1 = mark.rect.y.saturating_add(mark.rect.h).min(height);
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let box_right = x1;
    let box_bottom = y1;
    // Outline inside the box bounds.
    fill_rect(
        buf,
        width,
        height,
        x0,
        y0,
        box_right.min(x0 + OUTLINE),
        box_bottom,
        MARK_RGB,
    );
    fill_rect(
        buf,
        width,
        height,
        (box_right - OUTLINE).max(x0),
        y0,
        box_right,
        box_bottom,
        MARK_RGB,
    );
    fill_rect(
        buf,
        width,
        height,
        x0,
        y0,
        box_right,
        box_bottom.min(y0 + OUTLINE),
        MARK_RGB,
    );
    fill_rect(
        buf,
        width,
        height,
        x0,
        (box_bottom - OUTLINE).max(y0),
        box_right,
        box_bottom,
        MARK_RGB,
    );

    let label = format!("e{}", mark.el.get());
    let chars = i32::try_from(label.chars().count()).unwrap_or(i32::MAX);
    let label_width = chars * GLYPH_ADVANCE - GLYPH_SCALE + 2 * LABEL_PAD;
    let label_height = GLYPH_HEIGHT * GLYPH_SCALE + 2 * LABEL_PAD;
    let mut left = x0;
    if left + label_width > width {
        left = (width - label_width).max(0);
    }
    let mut top = if y0 >= label_height {
        y0 - label_height
    } else {
        y0
    };
    if top + label_height > height {
        top = (height - label_height).max(0);
    }
    fill_rect(
        buf,
        width,
        height,
        left,
        top,
        left + label_width,
        top + label_height,
        MARK_RGB,
    );
    let mut cursor_x = left + LABEL_PAD;
    for ch in label.chars() {
        if let Some(glyph) = glyph(ch) {
            for (row, bits) in glyph.iter().enumerate() {
                for col in 0..GLYPH_WIDTH {
                    if bits & (1 << (GLYPH_WIDTH - 1 - col)) != 0 {
                        let gx = cursor_x + col * GLYPH_SCALE;
                        let gy = top + LABEL_PAD + i32::try_from(row).unwrap_or(0) * GLYPH_SCALE;
                        fill_rect(
                            buf,
                            width,
                            height,
                            gx,
                            gy,
                            gx + GLYPH_SCALE,
                            gy + GLYPH_SCALE,
                            LABEL_TEXT_RGB,
                        );
                    }
                }
            }
        }
        cursor_x += GLYPH_ADVANCE;
    }
}

fn glyph(ch: char) -> Option<&'static [u8; 7]> {
    if ch == 'e' {
        return Some(&GLYPH_E);
    }
    ch.to_digit(10).and_then(|digit| DIGITS.get(digit as usize))
}

#[allow(clippy::too_many_arguments)]
fn fill_rect(
    buf: &mut [u8],
    width: i32,
    height: i32,
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
    color: [u8; 3],
) {
    let x0 = x0.clamp(0, width);
    let y0 = y0.clamp(0, height);
    let x1 = x1.clamp(0, width);
    let y1 = y1.clamp(0, height);
    for y in y0..y1 {
        for x in x0..x1 {
            let offset = ((y * width + x) * 3) as usize;
            if let Some(pixel) = buf.get_mut(offset..offset + 3) {
                pixel.copy_from_slice(&color);
            }
        }
    }
}

fn encode_marked(frame: &Frame, rgb: &image::RgbImage, quality: u8) -> Result<Frame, CaptureError> {
    let width = u16::try_from(rgb.width())
        .map_err(|_| CaptureError::InvalidFrame("frame is wider than JPEG allows".to_owned()))?;
    let height = u16::try_from(rgb.height())
        .map_err(|_| CaptureError::InvalidFrame("frame is taller than JPEG allows".to_owned()))?;
    let mut jpeg = Vec::with_capacity(frame.jpeg.len());
    Encoder::new(&mut jpeg, quality.clamp(1, 100))
        .encode(rgb.as_raw(), width, height, ColorType::Rgb)
        .map_err(|err| CaptureError::Processing(err.to_string()))?;
    let mut marked = frame.clone();
    marked.jpeg = Bytes::from(jpeg);
    Ok(marked)
}

#[cfg(test)]
mod tests {
    use super::*;
    use jarvis_core::ir::{ElRef, Rect};
    use std::time::Instant;

    fn el(n: u32) -> ElRef {
        ElRef::new(n).expect("element ref")
    }

    fn frame(width: u32, height: u32) -> Frame {
        let mut rgb = Vec::with_capacity((width * height * 3) as usize);
        for _ in 0..width * height {
            rgb.extend_from_slice(&[240, 240, 240]);
        }
        let mut jpeg = Vec::new();
        Encoder::new(&mut jpeg, 95)
            .encode(
                &rgb,
                u16::try_from(width).unwrap(),
                u16::try_from(height).unwrap(),
                ColorType::Rgb,
            )
            .expect("encode source");
        Frame {
            id: 42,
            captured_at: Instant::now(),
            width,
            height,
            scale_x: 1.0,
            scale_y: 1.0,
            origin_x: 0,
            origin_y: 0,
            jpeg: Bytes::from(jpeg),
            dirty: true,
        }
    }

    fn decode(frame: &Frame) -> image::RgbImage {
        image::load_from_memory_with_format(&frame.jpeg, ImageFormat::Jpeg)
            .expect("marked JPEG")
            .to_rgb8()
    }

    fn is_red(pixel: &[u8; 3]) -> bool {
        pixel[0] > 180 && pixel[1] < 110 && pixel[2] < 110
    }

    #[test]
    fn draws_box_and_label_for_each_mark_and_keeps_geometry() {
        let source = frame(120, 80);
        let marks = [FrameMark {
            el: el(7),
            rect: Rect::new(20, 30, 40, 20),
        }];
        let marked = draw_marks(&source, &marks, 95).expect("draw");
        assert_eq!(marked.id, 42);
        assert_eq!((marked.width, marked.height), (120, 80));
        assert_eq!((marked.origin_x, marked.origin_y), (0, 0));
        assert!(marked.dirty);
        assert_ne!(marked.jpeg, source.jpeg);

        let image = decode(&marked);
        let at = |x: u32, y: u32| image.get_pixel(x, y).0;
        // Left border of the box is red, the middle of the box is untouched.
        assert!(is_red(&at(20, 40)), "{:?}", at(20, 40));
        assert!(is_red(&at(59, 40)), "{:?}", at(59, 40));
        assert!(!is_red(&at(40, 40)), "{:?}", at(40, 40));
        // Label sits above the box (y 12..30); its background and white glyph pixels show.
        assert!(is_red(&at(21, 13)), "{:?}", at(21, 13));
        let white_text = (12..30).any(|y| {
            (20..60).any(|x| {
                let p = at(x, y);
                p[0] > 200 && p[1] > 200 && p[2] > 200
            })
        });
        assert!(white_text, "the eN label should have white glyphs");
    }

    #[test]
    fn nested_marks_are_drawn_largest_first_so_child_labels_stay_visible() {
        let source = frame(120, 80);
        let marks = [
            FrameMark {
                el: el(9),
                rect: Rect::new(10, 20, 100, 50),
            },
            FrameMark {
                el: el(10),
                rect: Rect::new(10, 20, 30, 20),
            },
        ];
        let marked = draw_marks(&source, &marks, 95).expect("draw");
        let image = decode(&marked);
        // The child label is drawn on top of the parent's interior; white glyph pixels exist
        // near the child's label area and the child border is red.
        assert!(is_red(&image.get_pixel(10, 30).0));
        let mut white = 0;
        for y in 2..20 {
            for x in 10..40 {
                let p = image.get_pixel(x, y).0;
                if p[0] > 200 && p[1] > 200 && p[2] > 200 {
                    white += 1;
                }
            }
        }
        assert!(white > 5, "child label glyphs should be visible");
    }

    #[test]
    fn empty_marks_leave_the_frame_bytes_untouched() {
        let source = frame(32, 24);
        let marked = draw_marks(&source, &[], 75).expect("no-op");
        assert_eq!(marked.jpeg, source.jpeg);
        assert_eq!(marked.id, source.id);
    }

    #[test]
    fn clipped_and_offscreen_marks_do_not_fail() {
        let source = frame(64, 48);
        let marks = [
            FrameMark {
                el: el(1),
                rect: Rect::new(-10, -10, 30, 30),
            },
            FrameMark {
                el: el(2),
                rect: Rect::new(200, 200, 20, 20),
            },
        ];
        let marked = draw_marks(&source, &marks, 90).expect("clipped marks");
        let image = decode(&marked);
        assert!(is_red(&image.get_pixel(0, 10).0));
    }

    #[test]
    fn invalid_jpeg_or_mismatched_dimensions_are_reported() {
        let mut bad = frame(16, 16);
        bad.jpeg = Bytes::from_static(b"not a jpeg");
        let marks = [FrameMark {
            el: el(1),
            rect: Rect::new(0, 0, 8, 8),
        }];
        assert!(matches!(
            draw_marks(&bad, &marks, 90),
            Err(CaptureError::InvalidFrame(_))
        ));
        let wrong_size = frame(16, 16);
        let mut tall = wrong_size.clone();
        tall.height = 20;
        assert!(matches!(
            draw_marks(&tall, &marks, 90),
            Err(CaptureError::InvalidFrame(_))
        ));
    }
}
