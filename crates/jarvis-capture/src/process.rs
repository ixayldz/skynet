//! CPU frame pipeline: BGRA downscale, masking, change detection and JPEG encoding.
//!
//! Pure apart from allocating buffers: [`fit_max_edge`], [`apply_mask_bgra`] and the
//! encoded output can be tested without a screen or a GPU.

use std::borrow::Cow;
use std::time::Instant;

use bytes::Bytes;
use fast_image_resize::images::{Image, ImageRef};
use fast_image_resize::{FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer};
use jarvis_core::ir::Rect;
use jarvis_core::obs::FrameGeometry;

use crate::encode::encode_jpeg;
use crate::error::CaptureError;
use crate::thumbnail::{ChangeTracker, DEFAULT_CHANGE_THRESHOLD, Thumbnail};

/// Maximum edge of captured frames in pixels by default (`perception.image_max_edge`).
pub const DEFAULT_MAX_EDGE: u32 = 1280;
/// JPEG quality by default (`perception.jpeg_quality`).
pub const DEFAULT_JPEG_QUALITY: u8 = 75;

/// Physical screen rectangles that may appear in the frame (Private mode masking).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FrameMask {
    /// Allowed rectangles in physical screen pixels; everything outside becomes black.
    pub allowed: Vec<Rect>,
}

impl FrameMask {
    /// Creates a mask that keeps only the given physical screen rectangles.
    #[must_use]
    pub fn new(allowed: impl IntoIterator<Item = Rect>) -> Self {
        Self {
            allowed: allowed.into_iter().collect(),
        }
    }
}

/// Options for one capture session.
#[derive(Debug, Clone, PartialEq)]
pub struct CaptureOptions {
    /// Longest edge of the encoded frame; larger frames are downscaled (`0` disables).
    pub max_edge: u32,
    /// JPEG quality, 1–100.
    pub jpeg_quality: u8,
    /// Mean-absolute-difference threshold for change detection (0..=255 scale).
    pub change_threshold: f32,
    /// Private-mode mask; `None` disables masking.
    pub mask: Option<FrameMask>,
}

impl Default for CaptureOptions {
    fn default() -> Self {
        Self {
            max_edge: DEFAULT_MAX_EDGE,
            jpeg_quality: DEFAULT_JPEG_QUALITY,
            change_threshold: DEFAULT_CHANGE_THRESHOLD,
            mask: None,
        }
    }
}

/// Computes the size of a frame downscaled so its longest edge is at most `max_edge`.
///
/// Never upscales. `max_edge == 0` disables downscaling.
#[must_use]
pub fn fit_max_edge(width: u32, height: u32, max_edge: u32) -> (u32, u32) {
    if width == 0 || height == 0 || max_edge == 0 {
        return (width, height);
    }
    let longest = width.max(height);
    if longest <= max_edge {
        return (width, height);
    }
    let scale = f64::from(max_edge) / f64::from(longest);
    let new_width = ((f64::from(width) * scale).round() as u32).clamp(1, max_edge);
    let new_height = ((f64::from(height) * scale).round() as u32).clamp(1, max_edge);
    (new_width, new_height)
}

/// Fills every pixel outside the allowed physical rectangles with opaque black.
///
/// `geometry` maps frame pixels to physical screen coordinates (`origin_*` and
/// `scale_*`); `allowed` are physical screen rectangles in which pixels are kept.
pub fn apply_mask_bgra(bgra: &mut [u8], geometry: &FrameGeometry, allowed: &[Rect]) {
    let (width, height) = (geometry.width, geometry.height);
    if allowed.is_empty() {
        bgra.fill(0);
        return;
    }
    for y in 0..height {
        let py = geometry.origin_y as f32 + (y as f32 + 0.5) * geometry.scale_y;
        for x in 0..width {
            let px = geometry.origin_x as f32 + (x as f32 + 0.5) * geometry.scale_x;
            let inside = allowed.iter().any(|r| {
                px >= r.x as f32
                    && px < (r.x + r.w) as f32
                    && py >= r.y as f32
                    && py < (r.y + r.h) as f32
            });
            if !inside {
                let i = ((y * width + x) * 4) as usize;
                bgra[i..i + 4].fill(0);
            }
        }
    }
}

/// Raw frame copied from the capture texture, tightly packed BGRA.
///
/// `width`/`height` are the dimensions of `bgra`; `source_width`/`source_height` are the
/// dimensions of the captured screen region. They differ when the capture thread already
/// downscaled the frame on the GPU; frame geometry is derived from the source size.
#[derive(Debug)]
pub(crate) struct RawFrame {
    pub width: u32,
    pub height: u32,
    pub source_width: u32,
    pub source_height: u32,
    pub bgra: Vec<u8>,
    pub origin_x: i32,
    pub origin_y: i32,
}

/// Result of processing one raw frame into a JPEG frame.
#[derive(Debug)]
pub(crate) struct ProcessedFrame {
    pub jpeg: Bytes,
    pub width: u32,
    pub height: u32,
    pub scale_x: f32,
    pub scale_y: f32,
    pub dirty: bool,
    /// Masking, thumbnail and CPU-fallback downscale time.
    pub prepare_ms: f64,
    /// JPEG encoding time.
    pub encode_ms: f64,
    /// Total time spent in this function.
    pub total_ms: f64,
}

fn downscale_bgra(
    bgra: &[u8],
    width: u32,
    height: u32,
    new_width: u32,
    new_height: u32,
) -> Result<Vec<u8>, CaptureError> {
    let src = ImageRef::new(width, height, bgra, PixelType::U8x4)
        .map_err(|err| CaptureError::Processing(err.to_string()))?;
    let mut dst = Image::new(new_width, new_height, PixelType::U8x4);
    let options = ResizeOptions {
        algorithm: ResizeAlg::Convolution(FilterType::Box),
        mul_div_alpha: false,
        ..ResizeOptions::default()
    };
    Resizer::new()
        .resize(&src, &mut dst, &options)
        .map_err(|err| CaptureError::Processing(err.to_string()))?;
    Ok(dst.into_vec())
}

/// Runs one raw frame through the CPU pipeline.
///
/// Returns `Ok(None)` when the frame is unchanged compared with the previous thumbnail and
/// `force_encode` is false (the caller can skip encoding unchanged frames).
pub(crate) fn process_frame(
    raw: &RawFrame,
    options: &CaptureOptions,
    tracker: &mut ChangeTracker,
    force_encode: bool,
) -> Result<Option<ProcessedFrame>, CaptureError> {
    let started = Instant::now();
    let width = raw.width;
    let height = raw.height;
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| CaptureError::InvalidFrame("frame dimensions overflow".to_owned()))?;
    if width == 0 || height == 0 || raw.source_width == 0 || raw.source_height == 0 {
        return Err(CaptureError::InvalidFrame(
            "frame dimensions must be non-zero".to_owned(),
        ));
    }
    if raw.bgra.len() < expected {
        return Err(CaptureError::InvalidFrame(format!(
            "expected {width}x{height} BGRA pixels ({} bytes), got {} bytes",
            expected,
            raw.bgra.len()
        )));
    }

    // A frame already downscaled on the GPU is at or below `max_edge`, so this is a no-op
    // for it; the CPU fallback path downscales the full-size buffer here. Without a mask
    // the already-sized buffer is borrowed instead of copied.
    let (new_width, new_height) = fit_max_edge(width, height, options.max_edge);
    let (mut pixels, out_width, out_height): (Cow<'_, [u8]>, u32, u32) =
        if (new_width, new_height) == (width, height) {
            (Cow::Borrowed(raw.bgra.as_slice()), width, height)
        } else {
            (
                Cow::Owned(downscale_bgra(
                    &raw.bgra, width, height, new_width, new_height,
                )?),
                new_width,
                new_height,
            )
        };
    let scale_x = raw.source_width as f32 / out_width as f32;
    let scale_y = raw.source_height as f32 / out_height as f32;
    if let Some(mask) = &options.mask {
        let geometry = FrameGeometry {
            origin_x: raw.origin_x,
            origin_y: raw.origin_y,
            scale_x,
            scale_y,
            width: out_width,
            height: out_height,
        };
        apply_mask_bgra(pixels.to_mut(), &geometry, &mask.allowed);
    }
    let thumbnail = Thumbnail::from_bgra(&pixels, out_width, out_height)
        .ok_or_else(|| CaptureError::InvalidFrame("could not build a thumbnail".to_owned()))?;
    let dirty = tracker.update(thumbnail);
    let prepare_ms = started.elapsed().as_secs_f64() * 1000.0;
    if !dirty && !force_encode {
        return Ok(None);
    }
    let encode_started = Instant::now();
    let jpeg = encode_jpeg(&pixels, out_width, out_height, options.jpeg_quality)?;
    let encode_ms = encode_started.elapsed().as_secs_f64() * 1000.0;
    let total_ms = started.elapsed().as_secs_f64() * 1000.0;
    Ok(Some(ProcessedFrame {
        jpeg: Bytes::from(jpeg),
        width: out_width,
        height: out_height,
        scale_x,
        scale_y,
        dirty,
        prepare_ms,
        encode_ms,
        total_ms,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::thumbnail::DEFAULT_CHANGE_THRESHOLD;
    use image::ImageFormat;

    fn solid_bgra(width: u32, height: u32, b: u8, g: u8, r: u8) -> Vec<u8> {
        let mut out = Vec::with_capacity((width * height * 4) as usize);
        for _ in 0..width * height {
            out.extend_from_slice(&[b, g, r, 255]);
        }
        out
    }

    fn raw(width: u32, height: u32, b: u8, g: u8, r: u8) -> RawFrame {
        RawFrame {
            width,
            height,
            source_width: width,
            source_height: height,
            bgra: solid_bgra(width, height, b, g, r),
            origin_x: 0,
            origin_y: 0,
        }
    }

    fn decode(jpeg: &[u8]) -> image::RgbImage {
        image::load_from_memory_with_format(jpeg, ImageFormat::Jpeg)
            .expect("captured JPEG should decode")
            .to_rgb8()
    }

    #[test]
    fn fit_max_edge_downscales_only_when_needed() {
        assert_eq!(fit_max_edge(1920, 1080, 1280), (1280, 720));
        assert_eq!(fit_max_edge(1080, 1920, 1280), (720, 1280));
        assert_eq!(fit_max_edge(800, 600, 1280), (800, 600));
        assert_eq!(fit_max_edge(1280, 720, 1280), (1280, 720));
        assert_eq!(fit_max_edge(1920, 1080, 0), (1920, 1080));
        assert_eq!(fit_max_edge(0, 1080, 1280), (0, 1080));
        let (w, h) = fit_max_edge(1366, 768, 1280);
        assert_eq!(w, 1280);
        assert!((719..=720).contains(&h));
        let (w, h) = fit_max_edge(2560, 1440, 1280);
        assert_eq!((w, h), (1280, 720));
    }

    #[test]
    fn downscale_preserves_bgra_channel_order() {
        // 64x36 solid blue BGRA (B=255) downscaled 2x.
        let scaled = downscale_bgra(&solid_bgra(64, 36, 255, 0, 0), 64, 36, 32, 18).unwrap();
        assert_eq!(scaled.len(), 32 * 18 * 4);
        for px in scaled.chunks_exact(4) {
            assert_eq!(px, [255, 0, 0, 255]);
        }
    }

    #[test]
    fn process_frame_downscales_and_encodes_jpeg() {
        let mut tracker = ChangeTracker::new(DEFAULT_CHANGE_THRESHOLD);
        let options = CaptureOptions {
            max_edge: 32,
            jpeg_quality: 90,
            ..CaptureOptions::default()
        };
        // 64x36 solid red in BGRA (B=0, G=0, R=255).
        let processed = process_frame(&raw(64, 36, 0, 0, 255), &options, &mut tracker, false)
            .unwrap()
            .expect("first frame is changed");
        assert_eq!((processed.width, processed.height), (32, 18));
        assert_eq!((processed.scale_x, processed.scale_y), (2.0, 2.0));
        assert!(processed.dirty);

        let decoded = decode(&processed.jpeg);
        assert_eq!((decoded.width(), decoded.height()), (32, 18));
        let [r, g, b] = decoded.get_pixel(16, 9).0;
        assert!(
            r > 240 && g < 15 && b < 15,
            "decoded pixel was ({r}, {g}, {b})"
        );
    }

    #[test]
    fn process_frame_encodes_blue_as_blue() {
        let mut tracker = ChangeTracker::new(DEFAULT_CHANGE_THRESHOLD);
        let options = CaptureOptions {
            max_edge: 0,
            jpeg_quality: 95,
            ..CaptureOptions::default()
        };
        let processed = process_frame(&raw(16, 16, 255, 0, 0), &options, &mut tracker, true)
            .unwrap()
            .expect("forced encode");
        let [r, g, b] = decode(&processed.jpeg).get_pixel(8, 8).0;
        assert!(
            b > 240 && g < 15 && r < 15,
            "decoded pixel was ({r}, {g}, {b})"
        );
    }

    #[test]
    fn unchanged_frame_is_skipped_unless_forced() {
        let mut tracker = ChangeTracker::new(DEFAULT_CHANGE_THRESHOLD);
        let options = CaptureOptions::default();
        let frame = raw(64, 36, 10, 20, 30);
        let first = process_frame(&frame, &options, &mut tracker, false)
            .unwrap()
            .expect("first frame");
        assert!(first.dirty);
        // Same pixels again: no encode without a request.
        assert!(
            process_frame(&frame, &options, &mut tracker, false)
                .unwrap()
                .is_none()
        );
        // Forced encode still reports dirty = false.
        let forced = process_frame(&frame, &options, &mut tracker, true)
            .unwrap()
            .expect("forced encode");
        assert!(!forced.dirty);
        assert!(!forced.jpeg.is_empty());
        // A visibly different frame is changed again.
        let changed = process_frame(&raw(64, 36, 250, 250, 250), &options, &mut tracker, false)
            .unwrap()
            .expect("changed frame");
        assert!(changed.dirty);
    }

    #[test]
    fn process_frame_rejects_bad_buffers() {
        let mut tracker = ChangeTracker::new(DEFAULT_CHANGE_THRESHOLD);
        let options = CaptureOptions::default();
        let short = RawFrame {
            width: 4,
            height: 4,
            source_width: 4,
            source_height: 4,
            bgra: vec![0; 10],
            origin_x: 0,
            origin_y: 0,
        };
        assert!(matches!(
            process_frame(&short, &options, &mut tracker, false),
            Err(CaptureError::InvalidFrame(_))
        ));
        let empty = RawFrame {
            width: 0,
            height: 4,
            source_width: 0,
            source_height: 4,
            bgra: Vec::new(),
            origin_x: 0,
            origin_y: 0,
        };
        assert!(matches!(
            process_frame(&empty, &options, &mut tracker, false),
            Err(CaptureError::InvalidFrame(_))
        ));
        let mut missing_source = raw(4, 4, 0, 0, 0);
        missing_source.source_width = 0;
        assert!(matches!(
            process_frame(&missing_source, &options, &mut tracker, false),
            Err(CaptureError::InvalidFrame(_))
        ));
    }

    #[test]
    fn pre_scaled_gpu_frame_keeps_source_geometry_and_is_not_downscaled_again() {
        let mut tracker = ChangeTracker::new(DEFAULT_CHANGE_THRESHOLD);
        let options = CaptureOptions {
            max_edge: 32,
            jpeg_quality: 90,
            ..CaptureOptions::default()
        };
        // A GPU-downscaled 64x36 frame arrives as a 32x18 buffer that already satisfies
        // `max_edge`; the frame geometry must still map frame pixels to the 64x36 source.
        let mut pre_scaled = raw(32, 18, 0, 0, 255);
        pre_scaled.source_width = 64;
        pre_scaled.source_height = 36;
        pre_scaled.origin_x = 100;
        pre_scaled.origin_y = 50;
        let processed = process_frame(&pre_scaled, &options, &mut tracker, false)
            .unwrap()
            .expect("first frame is changed");
        assert_eq!((processed.width, processed.height), (32, 18));
        assert_eq!((processed.scale_x, processed.scale_y), (2.0, 2.0));
        let decoded = decode(&processed.jpeg);
        assert_eq!((decoded.width(), decoded.height()), (32, 18));
        let [r, g, b] = decoded.get_pixel(16, 9).0;
        assert!(
            r > 240 && g < 15 && b < 15,
            "decoded pixel was ({r}, {g}, {b})"
        );
    }

    #[test]
    fn mask_keeps_allowed_rect_and_blacks_the_rest() {
        // 8x4 frame at physical origin (100, 50), 1:1 scale.
        let mut bgra = vec![200u8; 8 * 4 * 4];
        let geometry = FrameGeometry {
            origin_x: 100,
            origin_y: 50,
            scale_x: 1.0,
            scale_y: 1.0,
            width: 8,
            height: 4,
        };
        let allowed = [Rect::new(100, 50, 2, 2)];
        apply_mask_bgra(&mut bgra, &geometry, &allowed);
        let px = |x: usize, y: usize| {
            let i = (y * 8 + x) * 4;
            [bgra[i], bgra[i + 1], bgra[i + 2], bgra[i + 3]]
        };
        assert_eq!(px(0, 0), [200, 200, 200, 200]);
        assert_eq!(px(1, 1), [200, 200, 200, 200]);
        assert_eq!(px(2, 0), [0, 0, 0, 0]);
        assert_eq!(px(0, 2), [0, 0, 0, 0]);
        assert_eq!(px(7, 3), [0, 0, 0, 0]);
    }

    #[test]
    fn empty_mask_blacks_everything() {
        let mut bgra = vec![255u8; 3 * 2 * 4];
        let geometry = FrameGeometry {
            origin_x: 0,
            origin_y: 0,
            scale_x: 1.0,
            scale_y: 1.0,
            width: 3,
            height: 2,
        };
        apply_mask_bgra(&mut bgra, &geometry, &[]);
        assert!(bgra.iter().all(|&v| v == 0));
    }

    #[test]
    fn masked_frame_encodes_black_outside_allowed_rect() {
        let mut tracker = ChangeTracker::new(DEFAULT_CHANGE_THRESHOLD);
        let options = CaptureOptions {
            max_edge: 0,
            jpeg_quality: 95,
            mask: Some(FrameMask::new([Rect::new(0, 0, 8, 36)])),
            ..CaptureOptions::default()
        };
        // 64x36 white frame at origin (0,0); only the left 8 px survive.
        let processed = process_frame(&raw(64, 36, 255, 255, 255), &options, &mut tracker, false)
            .unwrap()
            .expect("first frame");
        let decoded = decode(&processed.jpeg);
        let left = decoded.get_pixel(2, 18).0;
        let right = decoded.get_pixel(40, 18).0;
        assert!(left.iter().all(|&v| v > 230), "{left:?}");
        assert!(right.iter().all(|&v| v < 20), "{right:?}");
    }
}
