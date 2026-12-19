//! Pure geometry for the overlay windows, in physical screen pixels.

use skynet_core::ir::Rect;

/// Distance from the bottom of the work area to the toast.
const TOAST_MARGIN: i32 = 48;
/// Longest toast text shown, in characters.
const TOAST_MAX_CHARS: usize = 120;

/// Centers a toast of `size` (width, height) near the bottom of `work_area`.
#[must_use]
pub fn toast_rect(size: (i32, i32), work_area: Rect) -> Rect {
    let (w, h) = (size.0.min(work_area.w), size.1);
    Rect::new(
        work_area.x + (work_area.w - w) / 2,
        work_area.y + work_area.h - TOAST_MARGIN - h,
        w,
        h,
    )
}

/// One-line toast text: control characters become spaces, long text is cut with `…`.
#[must_use]
pub fn toast_text(text: &str) -> String {
    let clean: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let clean = clean.trim();
    if clean.chars().count() <= TOAST_MAX_CHARS {
        return clean.to_owned();
    }
    let mut cut: String = clean.chars().take(TOAST_MAX_CHARS - 1).collect();
    cut.push('…');
    cut
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toast_is_centered_above_the_bottom_of_the_work_area() {
        let rect = toast_rect((200, 40), Rect::new(0, 0, 1920, 1040));
        assert_eq!(rect, Rect::new(860, 952, 200, 40));
        let narrow = toast_rect((3000, 40), Rect::new(-1280, 0, 1280, 1000));
        assert_eq!(narrow.x, -1280);
        assert_eq!(narrow.w, 1280);
    }

    #[test]
    fn toast_text_is_one_trimmed_line_and_capped() {
        assert_eq!(toast_text("  Stopped\n"), "Stopped");
        assert_eq!(toast_text("a\tb"), "a b");
        let long = "x".repeat(300);
        let shown = toast_text(&long);
        assert_eq!(shown.chars().count(), 120);
        assert!(shown.ends_with('…'));
    }
}
