//! Pure coordinate mapping between frame pixels, physical screen pixels and
//! the normalized `0..=65535` absolute mouse space (`docs/05-WINDOWS-PLATFORM.md` §3).

use skynet_core::ir::Point;
use skynet_core::obs::FrameGeometry;
use windows::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
};

/// The bounding box of all monitors in physical screen pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VirtualScreen {
    /// Left edge (can be negative when a monitor is left of the primary one).
    pub x: i32,
    /// Top edge (can be negative).
    pub y: i32,
    /// Total width in physical pixels.
    pub width: i32,
    /// Total height in physical pixels.
    pub height: i32,
}

impl VirtualScreen {
    /// Reads the current virtual-screen metrics from Windows.
    ///
    /// Returns `None` when Windows reports no usable screen area.
    #[must_use]
    pub fn current() -> Option<Self> {
        // SAFETY: GetSystemMetrics only reads system metrics and takes an integer index.
        let (x, y, width, height) = unsafe {
            (
                GetSystemMetrics(SM_XVIRTUALSCREEN),
                GetSystemMetrics(SM_YVIRTUALSCREEN),
                GetSystemMetrics(SM_CXVIRTUALSCREEN),
                GetSystemMetrics(SM_CYVIRTUALSCREEN),
            )
        };
        (width > 1 && height > 1).then_some(Self {
            x,
            y,
            width,
            height,
        })
    }

    /// Maps a physical screen point to the normalized absolute mouse range.
    ///
    /// `nx = ((sx - vx) * 65535) / (vw - 1)`, clamped to `0..=65535`.
    #[must_use]
    pub fn to_absolute(&self, x: i32, y: i32) -> (i32, i32) {
        (
            normalize(x, self.x, self.width),
            normalize(y, self.y, self.height),
        )
    }
}

fn normalize(position: i32, origin: i32, extent: i32) -> i32 {
    if extent <= 1 {
        return 0;
    }
    let relative = i64::from(position) - i64::from(origin);
    let span = i64::from(extent) - 1;
    let scaled = (relative * 65_535) / span;
    i32::try_from(scaled.clamp(0, 65_535)).unwrap_or(0)
}

/// Maps a frame-pixel point to a physical screen point using the frame geometry.
///
/// `sx = origin_x + x * scale_x`, rounded to the nearest physical pixel.
#[must_use]
pub fn frame_to_screen(point: Point, geometry: &FrameGeometry) -> Point {
    Point::new(
        round_to_i32(
            f64::from(geometry.origin_x) + f64::from(point.x) * f64::from(geometry.scale_x),
        ),
        round_to_i32(
            f64::from(geometry.origin_y) + f64::from(point.y) * f64::from(geometry.scale_y),
        ),
    )
}

fn round_to_i32(value: f64) -> i32 {
    if value.is_nan() {
        return 0;
    }
    // Saturating cast: values outside the i32 range are clamped by Rust.
    value.round() as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen(x: i32, y: i32, width: i32, height: i32) -> VirtualScreen {
        VirtualScreen {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn maps_primary_screen_corners() {
        let primary = screen(0, 0, 1920, 1080);
        assert_eq!(primary.to_absolute(0, 0), (0, 0));
        assert_eq!(primary.to_absolute(1919, 1079), (65_535, 65_535));
        assert_eq!(primary.to_absolute(960, 540), (32_784, 32_797));
    }

    #[test]
    fn maps_negative_origins_of_multi_monitor_setups() {
        let desktop = screen(-1920, -200, 3840, 1280);
        assert_eq!(desktop.to_absolute(-1920, -200), (0, 0));
        assert_eq!(desktop.to_absolute(1919, 1079), (65_535, 65_535));
        assert_eq!(desktop.to_absolute(-960, 440), (16_388, 32_793));
    }

    #[test]
    fn clamps_points_outside_the_virtual_screen() {
        let desktop = screen(-1920, -200, 3840, 1280);
        assert_eq!(desktop.to_absolute(-5000, -5000), (0, 0));
        assert_eq!(desktop.to_absolute(5000, 5000), (65_535, 65_535));
    }

    #[test]
    fn degenerate_screens_map_to_origin() {
        assert_eq!(screen(0, 0, 0, 0).to_absolute(10, 10), (0, 0));
        assert_eq!(screen(0, 0, 1, 1).to_absolute(10, 10), (0, 0));
    }

    #[test]
    fn maps_frame_pixels_to_screen_with_scale_and_negative_origin() {
        let geometry = FrameGeometry {
            origin_x: -1920,
            origin_y: -100,
            scale_x: 1.5,
            scale_y: 1.5,
            width: 1280,
            height: 720,
        };
        assert_eq!(
            frame_to_screen(Point::new(100, 200), &geometry),
            Point::new(-1770, 200)
        );
    }

    #[test]
    fn frame_mapping_rounds_to_nearest_pixel() {
        let geometry = FrameGeometry {
            origin_x: 0,
            origin_y: 0,
            scale_x: 0.5,
            scale_y: 0.5,
            width: 1920,
            height: 1080,
        };
        assert_eq!(
            frame_to_screen(Point::new(3, 5), &geometry),
            Point::new(2, 3)
        );
        assert_eq!(
            frame_to_screen(Point::new(1, 1), &geometry),
            Point::new(1, 1)
        );
    }

    #[test]
    fn zero_scale_keeps_the_frame_origin() {
        let geometry = FrameGeometry {
            origin_x: 40,
            origin_y: -30,
            ..FrameGeometry::default()
        };
        assert_eq!(
            frame_to_screen(Point::new(100, 100), &geometry),
            Point::new(40, -30)
        );
    }
}
