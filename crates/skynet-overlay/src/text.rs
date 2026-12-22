//! Text rasterization with `fontdue` from an installed Windows font (nothing is shipped
//! or downloaded).

use std::path::PathBuf;

/// Fonts tried in order (Bahnschrift like the panel, Segoe UI Semibold, Segoe UI, Arial).
const FONT_FILES: [&str; 4] = ["bahnschrift.ttf", "seguisb.ttf", "segoeui.ttf", "arial.ttf"];

/// A loaded font.
pub struct TextFont {
    font: fontdue::Font,
}

/// A rasterized string: 8-bit coverage, `width × height`, baseline at `ascent`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextMask {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Coverage 0..255, row-major.
    pub coverage: Vec<u8>,
}

impl TextFont {
    /// Loads the first available system font.
    #[must_use]
    pub fn system() -> Option<Self> {
        let dir = std::env::var_os("WINDIR")
            .map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from)
            .join("Fonts");
        FONT_FILES
            .iter()
            .find_map(|name| std::fs::read(dir.join(name)).ok())
            .and_then(|bytes| Self::from_bytes(&bytes))
    }

    /// Parses a TrueType/OpenType font.
    #[must_use]
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        fontdue::Font::from_bytes(bytes, fontdue::FontSettings::default())
            .ok()
            .map(|font| Self { font })
    }

    /// Width and height of `text` at `px` pixels.
    #[must_use]
    pub fn measure(&self, text: &str, px: f32) -> (u32, u32) {
        let (width, ascent, descent) = self.metrics(text, px);
        (width, to_px(ascent + descent))
    }

    #[allow(clippy::cast_precision_loss)]
    fn metrics(&self, text: &str, px: f32) -> (u32, f32, f32) {
        let line = self.font.horizontal_line_metrics(px);
        let (ascent, descent) = line.map_or((px * 0.8, px * 0.25), |l| (l.ascent, -l.descent));
        let width: f32 = text
            .chars()
            .map(|c| self.font.metrics(c, px).advance_width)
            .sum();
        (to_px(width), ascent, descent)
    }

    /// Rasterizes one line of `text` at `px` pixels.
    #[must_use]
    pub fn render(&self, text: &str, px: f32) -> TextMask {
        let (width, ascent, descent) = self.metrics(text, px);
        let height = to_px(ascent + descent).max(1);
        let width = width.max(1);
        let mut coverage = vec![0u8; (width * height) as usize];
        let mut pen = 0.0f32;
        for c in text.chars() {
            let (metrics, bitmap) = self.font.rasterize(c, px);
            #[allow(clippy::cast_possible_truncation)]
            let left = pen.round() as i32 + metrics.xmin;
            #[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
            let top = ascent.round() as i32 - metrics.height as i32 - metrics.ymin;
            for y in 0..metrics.height {
                for x in 0..metrics.width {
                    #[allow(clippy::cast_possible_wrap, clippy::cast_possible_truncation)]
                    let (px_x, px_y) = (left + x as i32, top + y as i32);
                    #[allow(clippy::cast_sign_loss, clippy::cast_possible_wrap)]
                    if px_x >= 0 && px_y >= 0 && (px_x as u32) < width && (px_y as u32) < height {
                        let index = px_y as usize * width as usize + px_x as usize;
                        coverage[index] = coverage[index].max(bitmap[y * metrics.width + x]);
                    }
                }
            }
            pen += metrics.advance_width;
        }
        TextMask {
            width,
            height,
            coverage,
        }
    }
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn to_px(value: f32) -> u32 {
    value.ceil().max(0.0) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_font_renders_visible_text() {
        let Some(font) = TextFont::system() else {
            eprintln!("no system font; skipped");
            return;
        };
        let (w, h) = font.measure("Press Send", 16.0);
        assert!(w > 50 && h >= 16, "{w}×{h}");
        let mask = font.render("Press Send", 16.0);
        assert_eq!((mask.width, mask.height), (w, h));
        assert!(mask.coverage.iter().filter(|&&c| c > 128).count() > 50);
        assert_eq!(font.measure("", 16.0).0, 0);
    }
}
