//! Change detection: 64x36 grayscale thumbnails and mean absolute difference.
//!
//! `docs/05-WINDOWS-PLATFORM.md` §1: keep a 64×36 grayscale thumbnail of each frame;
//! `changed = mean_abs_diff > threshold` (default 2.0/255).

/// Thumbnail width in pixels.
pub const THUMB_WIDTH: usize = 64;
/// Thumbnail height in pixels.
pub const THUMB_HEIGHT: usize = 36;
/// Number of samples in a thumbnail.
pub const THUMB_LEN: usize = THUMB_WIDTH * THUMB_HEIGHT;
/// Default mean-absolute-difference threshold on the 0..=255 scale.
pub const DEFAULT_CHANGE_THRESHOLD: f32 = 2.0;

/// Number of samples taken along each axis of a thumbnail cell.
const SAMPLES_PER_CELL: usize = 8;

/// A 64×36 grayscale thumbnail of a frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Thumbnail {
    pixels: [u8; THUMB_LEN],
}

impl Thumbnail {
    /// Builds a thumbnail from a tightly packed RGB8 image.
    ///
    /// Each thumbnail sample is the average of a fixed 8×8 sample grid inside its source
    /// cell converted to luma (`(77 R + 150 G + 29 B) >> 8`). Returns `None` when the image
    /// is empty or the buffer is shorter than `width * height * 3` bytes.
    #[must_use]
    pub fn from_rgb(rgb: &[u8], width: u32, height: u32) -> Option<Self> {
        Self::from_pixels(rgb, width, height, 3, 0, 1, 2)
    }

    /// Builds a thumbnail from a tightly packed BGRA8 image (the alpha channel is
    /// ignored). Same luma formula as [`Thumbnail::from_rgb`].
    #[must_use]
    pub fn from_bgra(bgra: &[u8], width: u32, height: u32) -> Option<Self> {
        Self::from_pixels(bgra, width, height, 4, 2, 1, 0)
    }

    /// Averages a fixed sample grid in every cell using the given channel offsets.
    fn from_pixels(
        data: &[u8],
        width: u32,
        height: u32,
        channels: usize,
        red: usize,
        green: usize,
        blue: usize,
    ) -> Option<Self> {
        let width = width as usize;
        let height = height as usize;
        let needed = width.checked_mul(height)?.checked_mul(channels)?;
        if width == 0 || height == 0 || data.len() < needed {
            return None;
        }
        let mut pixels = [0u8; THUMB_LEN];
        let count = (SAMPLES_PER_CELL * SAMPLES_PER_CELL) as u64;
        for (ty, row) in pixels.chunks_exact_mut(THUMB_WIDTH).enumerate() {
            let y0 = ty * height / THUMB_HEIGHT;
            let y1 = (((ty + 1) * height / THUMB_HEIGHT).max(y0 + 1)).min(height);
            for (tx, out) in row.iter_mut().enumerate() {
                let x0 = tx * width / THUMB_WIDTH;
                let x1 = (((tx + 1) * width / THUMB_WIDTH).max(x0 + 1)).min(width);
                let mut sum_r: u64 = 0;
                let mut sum_g: u64 = 0;
                let mut sum_b: u64 = 0;
                for sy in 0..SAMPLES_PER_CELL {
                    let y = y0 + sy * (y1 - y0) / SAMPLES_PER_CELL;
                    let row_start = y * width * channels;
                    for sx in 0..SAMPLES_PER_CELL {
                        let x = x0 + sx * (x1 - x0) / SAMPLES_PER_CELL;
                        let i = row_start + x * channels;
                        sum_r += u64::from(data[i + red]);
                        sum_g += u64::from(data[i + green]);
                        sum_b += u64::from(data[i + blue]);
                    }
                }
                let r = sum_r / count;
                let g = sum_g / count;
                let b = sum_b / count;
                *out = ((77 * r + 150 * g + 29 * b) >> 8) as u8;
            }
        }
        Some(Self { pixels })
    }

    /// Raw grayscale samples in row-major order.
    #[must_use]
    pub const fn pixels(&self) -> &[u8; THUMB_LEN] {
        &self.pixels
    }

    /// Mean absolute per-sample difference on the 0..=255 scale.
    #[must_use]
    pub fn mean_abs_diff(&self, other: &Self) -> f32 {
        let mut sum: u64 = 0;
        for (a, b) in self.pixels.iter().zip(other.pixels.iter()) {
            sum += u64::from(a.abs_diff(*b));
        }
        (sum as f64 / THUMB_LEN as f64) as f32
    }

    /// Whether this thumbnail differs from `previous` by more than `threshold`.
    #[must_use]
    pub fn is_changed(&self, previous: &Self, threshold: f32) -> bool {
        self.mean_abs_diff(previous) > threshold
    }
}

/// Keeps the previous thumbnail and reports whether each new frame changed.
#[derive(Debug, Clone)]
pub struct ChangeTracker {
    previous: Option<Thumbnail>,
    threshold: f32,
}

impl ChangeTracker {
    /// Creates a tracker; the first frame is always reported as changed.
    #[must_use]
    pub const fn new(threshold: f32) -> Self {
        Self {
            previous: None,
            threshold,
        }
    }

    /// Records `thumbnail` and returns whether the frame counts as changed.
    pub fn update(&mut self, thumbnail: Thumbnail) -> bool {
        let changed = match &self.previous {
            None => true,
            Some(previous) => thumbnail.is_changed(previous, self.threshold),
        };
        self.previous = Some(thumbnail);
        changed
    }

    /// The thumbnail of the previous frame, if any.
    #[must_use]
    pub const fn previous(&self) -> Option<&Thumbnail> {
        self.previous.as_ref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn constant_rgb(width: u32, height: u32, r: u8, g: u8, b: u8) -> Vec<u8> {
        let mut out = Vec::with_capacity((width * height * 3) as usize);
        for _ in 0..width * height {
            out.extend_from_slice(&[r, g, b]);
        }
        out
    }

    #[test]
    fn constant_image_gives_constant_thumbnail() {
        let white = Thumbnail::from_rgb(&constant_rgb(128, 72, 255, 255, 255), 128, 72).unwrap();
        assert!(white.pixels().iter().all(|&p| p == 255));
        let black = Thumbnail::from_rgb(&constant_rgb(128, 72, 0, 0, 0), 128, 72).unwrap();
        assert!(black.pixels().iter().all(|&p| p == 0));
        let red = Thumbnail::from_rgb(&constant_rgb(80, 40, 255, 0, 0), 80, 40).unwrap();
        assert!(red.pixels().iter().all(|&p| p == ((77 * 255) >> 8) as u8));
    }

    #[test]
    fn luma_uses_documented_weights() {
        // 128x36: every thumbnail cell averages two pixels, one red and one blue ->
        // average (127, 0, 127).
        let mut rgb = vec![0u8; 128 * 36 * 3];
        for (i, px) in rgb.chunks_exact_mut(3).enumerate() {
            let (r, g, b) = if i % 2 == 0 { (255, 0, 0) } else { (0, 0, 255) };
            px.copy_from_slice(&[r, g, b]);
        }
        let thumb = Thumbnail::from_rgb(&rgb, 128, 36).unwrap();
        let expected = ((77 * 127 + 29 * 127) >> 8) as u8;
        assert!(thumb.pixels().iter().all(|&p| p == expected));
    }

    #[test]
    fn bgra_thumbnail_reads_channels_in_bgra_order() {
        // Pure blue in BGRA is [255, 0, 0, 255]; its luma is (29 * 255) >> 8.
        let mut bgra = vec![0u8; 64 * 36 * 4];
        for px in bgra.chunks_exact_mut(4) {
            px.copy_from_slice(&[255, 0, 0, 255]);
        }
        let thumb = Thumbnail::from_bgra(&bgra, 64, 36).unwrap();
        let expected = ((29 * 255) >> 8) as u8;
        assert!(thumb.pixels().iter().all(|&p| p == expected));

        let rgb = constant_rgb(64, 36, 0, 0, 255);
        assert_eq!(
            Thumbnail::from_bgra(&bgra, 64, 36),
            Thumbnail::from_rgb(&rgb, 64, 36)
        );
    }

    #[test]
    fn mean_abs_diff_and_threshold_boundary() {
        let black = Thumbnail::from_rgb(&constant_rgb(64, 36, 0, 0, 0), 64, 36).unwrap();
        let gray2 = Thumbnail::from_rgb(&constant_rgb(64, 36, 2, 2, 2), 64, 36).unwrap();
        let gray3 = Thumbnail::from_rgb(&constant_rgb(64, 36, 3, 3, 3), 64, 36).unwrap();
        let white = Thumbnail::from_rgb(&constant_rgb(64, 36, 255, 255, 255), 64, 36).unwrap();

        assert_eq!(black.mean_abs_diff(&black), 0.0);
        assert!((black.mean_abs_diff(&white) - 255.0).abs() < 0.001);
        // Luma of (2,2,2) is 2; exactly at the threshold is NOT changed.
        assert!((black.mean_abs_diff(&gray2) - 2.0).abs() < 0.001);
        assert!(!gray2.is_changed(&black, DEFAULT_CHANGE_THRESHOLD));
        assert!(gray3.is_changed(&black, DEFAULT_CHANGE_THRESHOLD));
        assert!(black.is_changed(&white, DEFAULT_CHANGE_THRESHOLD));
    }

    #[test]
    fn localized_small_change_is_below_threshold() {
        let mut left = constant_rgb(1920, 1080, 20, 20, 20);
        let mut right = left.clone();
        // Change a 10x10 block to white: it only affects at most four thumbnail cells.
        for y in 500..510 {
            for x in 500..510 {
                let i = (y * 1920 + x) * 3;
                right[i..i + 3].copy_from_slice(&[255, 255, 255]);
            }
        }
        let a = Thumbnail::from_rgb(&left, 1920, 1080).unwrap();
        let b = Thumbnail::from_rgb(&right, 1920, 1080).unwrap();
        let diff = a.mean_abs_diff(&b);
        assert!(diff > 0.0 && diff < DEFAULT_CHANGE_THRESHOLD, "{diff}");

        // Flipping the whole frame to white clearly crosses the threshold.
        left.fill(255);
        let c = Thumbnail::from_rgb(&left, 1920, 1080).unwrap();
        assert!(c.is_changed(&a, DEFAULT_CHANGE_THRESHOLD));
    }

    #[test]
    fn thumbnails_of_images_smaller_than_grid_are_well_defined() {
        let tiny = Thumbnail::from_rgb(&constant_rgb(7, 3, 90, 90, 90), 7, 3).unwrap();
        assert!(tiny.pixels().iter().all(|&p| p == 90));
    }

    #[test]
    fn rejects_empty_or_truncated_buffers() {
        assert_eq!(Thumbnail::from_rgb(&[], 0, 0), None);
        assert_eq!(Thumbnail::from_rgb(&[1, 2, 3], 2, 2), None);
        assert!(Thumbnail::from_rgb(&constant_rgb(2, 2, 1, 2, 3), 2, 2).is_some());
    }

    #[test]
    fn change_tracker_first_frame_is_changed_then_compares_previous() {
        let black = || Thumbnail::from_rgb(&constant_rgb(64, 36, 0, 0, 0), 64, 36).unwrap();
        let white = || Thumbnail::from_rgb(&constant_rgb(64, 36, 255, 255, 255), 64, 36).unwrap();
        let mut tracker = ChangeTracker::new(DEFAULT_CHANGE_THRESHOLD);
        assert!(tracker.previous().is_none());
        assert!(tracker.update(black()));
        assert!(!tracker.update(black()));
        assert!(tracker.update(white()));
        assert!(!tracker.update(white()));
        assert!(tracker.previous().is_some());
    }
}
