//! Look of the panel: near-black surfaces, one ember signal colour and the fonts Windows
//! already has (nothing is shipped or downloaded).

use super::signal::Phase;
use eframe::egui::{
    self, Color32, Context, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Frame,
    Margin, Response, RichText, Stroke, TextStyle, Ui,
};
use std::{path::PathBuf, sync::Arc};

pub(super) const VOID: Color32 = Color32::from_rgb(5, 7, 9);
pub(super) const SURFACE: Color32 = Color32::from_rgb(11, 15, 19);
pub(super) const RAISED: Color32 = Color32::from_rgb(20, 27, 33);
pub(super) const LINE: Color32 = Color32::from_rgb(33, 43, 51);
/// Outline of controls; at least 3:1 against every surface.
const EDGE: Color32 = Color32::from_rgb(92, 110, 121);
pub(super) const TEXT: Color32 = Color32::from_rgb(222, 231, 235);
pub(super) const DIM: Color32 = Color32::from_rgb(134, 150, 160);
pub(super) const EMBER: Color32 = Color32::from_rgb(255, 92, 51);

/// The colour of a state. The state is always written next to it as well.
pub(super) const fn tint(phase: Phase) -> Color32 {
    match phase {
        Phase::Idle => Color32::from_rgb(150, 176, 190),
        Phase::Listening => Color32::from_rgb(98, 214, 255),
        Phase::Thinking => Color32::from_rgb(255, 226, 190),
        Phase::Working => EMBER,
        Phase::Waiting | Phase::Paused => Color32::from_rgb(255, 176, 32),
        Phase::Done => Color32::from_rgb(110, 231, 176),
        Phase::Error => Color32::from_rgb(255, 48, 84),
    }
}

fn font_file(name: &str) -> Option<Arc<FontData>> {
    let dir = std::env::var_os("WINDIR").map_or_else(|| PathBuf::from(r"C:\Windows"), Into::into);
    let bytes = std::fs::read(dir.join("Fonts").join(name)).ok()?;
    Some(Arc::new(FontData::from_owned(bytes)))
}

/// Puts the first installed font of `files` before the built-in ones of `family`.
fn prefer(fonts: &mut FontDefinitions, family: FontFamily, files: &[&str]) {
    if let Some((name, data)) = files
        .iter()
        .find_map(|name| font_file(name).map(|data| (*name, data)))
    {
        fonts.font_data.insert(name.to_owned(), data);
        fonts
            .families
            .entry(family)
            .or_default()
            .insert(0, name.to_owned());
    }
}

pub(super) fn install(ctx: &Context) {
    let mut fonts = FontDefinitions::default();
    prefer(
        &mut fonts,
        FontFamily::Proportional,
        &["bahnschrift.ttf", "segoeui.ttf"],
    );
    prefer(
        &mut fonts,
        FontFamily::Monospace,
        &["CascadiaMono.ttf", "consola.ttf"],
    );
    ctx.set_fonts(fonts);
    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(|style| {
        style.text_styles = [
            (TextStyle::Heading, FontId::proportional(21.)),
            (TextStyle::Body, FontId::proportional(15.)),
            (TextStyle::Button, FontId::proportional(15.)),
            (TextStyle::Small, FontId::proportional(13.)),
            (TextStyle::Monospace, FontId::monospace(12.5)),
        ]
        .into();
        let s = &mut style.spacing;
        s.item_spacing = egui::vec2(8., 9.);
        s.button_padding = egui::vec2(14., 7.);
        s.interact_size.y = 32.;
        let v = &mut style.visuals;
        v.panel_fill = VOID;
        v.window_fill = SURFACE;
        v.extreme_bg_color = Color32::from_rgb(8, 11, 14);
        v.faint_bg_color = SURFACE;
        v.window_stroke = Stroke::new(1., LINE);
        v.selection.bg_fill = Color32::from_rgb(92, 36, 22);
        v.selection.stroke = Stroke::new(1., Color32::from_rgb(255, 214, 200));
        v.text_cursor.stroke = Stroke::new(2., EMBER);
        v.hyperlink_color = EMBER;
        v.weak_text_color = Some(DIM);
        let radius = CornerRadius::same(3);
        for (w, fill, edge, text) in [
            (&mut v.widgets.noninteractive, SURFACE, LINE, TEXT),
            (&mut v.widgets.inactive, RAISED, EDGE, TEXT),
            (
                &mut v.widgets.hovered,
                Color32::from_rgb(30, 39, 46),
                Color32::from_rgb(140, 160, 171),
                Color32::WHITE,
            ),
            (
                &mut v.widgets.active,
                Color32::from_rgb(62, 28, 20),
                EMBER,
                Color32::WHITE,
            ),
            (&mut v.widgets.open, RAISED, LINE, TEXT),
        ] {
            w.bg_fill = fill;
            w.weak_bg_fill = fill;
            w.bg_stroke = Stroke::new(1., edge);
            w.fg_stroke = Stroke::new(1., text);
            w.corner_radius = radius;
            w.expansion = 0.;
        }
    });
}

/// Windows' "show animations" switch (Settings > Accessibility > Visual effects).
pub(super) fn motion_allowed() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{
        SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
    };
    let mut on = windows::core::BOOL(1);
    // SAFETY: the pointer refers to a live BOOL, which is what this query writes.
    let read = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some(std::ptr::from_mut(&mut on).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    read.is_err() || on.as_bool()
}

/// A bordered surface with an edge in `accent`.
pub(super) fn card(accent: Color32) -> Frame {
    Frame::new()
        .fill(SURFACE)
        .stroke(Stroke::new(1., accent.gamma_multiply(0.55)))
        .corner_radius(4)
        .inner_margin(Margin::same(16))
}

/// The one action a view asks for.
pub(super) fn primary(ui: &mut Ui, enabled: bool, label: &str) -> Response {
    let fill = if enabled { EMBER } else { RAISED };
    let ink = if enabled { VOID } else { DIM };
    ui.add_enabled(
        enabled,
        egui::Button::new(RichText::new(label).color(ink))
            .fill(fill)
            .stroke(Stroke::NONE),
    )
}

/// The Skynet mark as RGBA: a broken ring around a bright core.
pub(super) fn icon(size: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity((size * size * 4) as usize);
    let half = size as f32 / 2.;
    for y in 0..size {
        for x in 0..size {
            let (dx, dy) = (
                (x as f32 + 0.5 - half) / half,
                (y as f32 + 0.5 - half) / half,
            );
            let r = dx.hypot(dy);
            let soft = |edge: f32| (edge * half + 0.5).clamp(0., 1.);
            let gap = dx.abs() < 0.17 && dy < 0.;
            let ring = if gap {
                0.
            } else {
                soft(0.95 - r) * soft(r - 0.72)
            };
            let core = soft(0.36 - r);
            out.extend([EMBER.r(), EMBER.g(), EMBER.b()]);
            out.push((ring.max(core) * 255.) as u8);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn luminance(c: Color32) -> f32 {
        let f = |v: u8| {
            let v = f32::from(v) / 255.;
            if v <= 0.040_45 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * f(c.r()) + 0.7152 * f(c.g()) + 0.0722 * f(c.b())
    }

    fn contrast(a: Color32, b: Color32) -> f32 {
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn text_is_readable_on_every_surface() {
        for surface in [VOID, SURFACE, RAISED] {
            assert!(contrast(TEXT, surface) >= 7., "text on {surface:?}");
            assert!(contrast(DIM, surface) >= 4.5, "dim text on {surface:?}");
            assert!(contrast(EDGE, surface) >= 3., "outline on {surface:?}");
        }
        assert!(contrast(VOID, EMBER) >= 4.5, "primary button");
        for phase in [
            Phase::Idle,
            Phase::Listening,
            Phase::Thinking,
            Phase::Working,
            Phase::Waiting,
            Phase::Done,
            Phase::Error,
        ] {
            assert!(contrast(tint(phase), VOID) >= 4.5, "{phase:?}");
        }
    }

    #[test]
    fn the_icon_has_a_core_and_clear_corners() {
        let icon = icon(32);
        assert_eq!(icon.len(), 32 * 32 * 4);
        assert_eq!(icon[3], 0, "corner");
        assert_eq!(icon[(16 * 32 + 16) * 4 + 3], 255, "core");
    }
}
