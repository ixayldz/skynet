//! Pure geometry for the overlay windows, in physical screen pixels.

use jarvis_core::ir::Rect;

/// Gap between the target's bounds and the highlight border.
const PAD: i32 = 4;
/// Distance from the bottom of the work area to the toast.
const TOAST_MARGIN: i32 = 48;
/// Longest toast text shown, in characters.
const TOAST_MAX_CHARS: usize = 120;

/// Where the highlight window goes and what it draws, relative to the window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TargetLayout {
    /// Window rectangle on screen.
    pub window: Rect,
    /// Border rectangle inside the window.
    pub border: Rect,
    /// Label strip inside the window, if there is a label.
    pub label: Option<Rect>,
}

/// Lays out the highlight around `target`, with a `thickness`-pixel border and an optional
/// label strip `label_size` (width, height) above the border.
#[must_use]
pub fn target_layout(target: Rect, thickness: i32, label_size: Option<(i32, i32)>) -> TargetLayout {
    let inset = PAD + thickness;
    let border_w = target.w.max(1) + 2 * inset;
    let border_h = target.h.max(1) + 2 * inset;
    let (label_w, label_h) = label_size.unwrap_or((0, 0));
    let width = border_w.max(label_w);
    let window = Rect::new(
        target.x - inset,
        target.y - inset - label_h,
        width,
        border_h + label_h,
    );
    TargetLayout {
        window,
        border: Rect::new(0, label_h, border_w, border_h),
        label: label_size.map(|(w, h)| Rect::new(0, 0, w, h)),
    }
}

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
    fn highlight_surrounds_the_target_with_padding() {
        let layout = target_layout(Rect::new(100, 200, 80, 30), 3, None);
        assert_eq!(layout.window, Rect::new(93, 193, 94, 44));
        assert_eq!(layout.border, Rect::new(0, 0, 94, 44));
        assert_eq!(layout.label, None);
    }

    #[test]
    fn label_strip_sits_above_the_border_and_can_be_wider() {
        let layout = target_layout(Rect::new(100, 200, 20, 20), 3, Some((120, 22)));
        assert_eq!(layout.window, Rect::new(93, 171, 120, 56));
        assert_eq!(layout.border, Rect::new(0, 22, 34, 34));
        assert_eq!(layout.label, Some(Rect::new(0, 0, 120, 22)));
    }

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
