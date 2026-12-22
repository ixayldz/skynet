//! The panel's own window frame: title row, page tabs and resizing edges.

use super::{Panel, Tab, signal::Phase, theme, translate};
use eframe::egui::{
    self, Align, CursorIcon, Layout, Rect, Response, RichText, Role, Sense, Stroke, Ui,
    ViewportCommand as Window, WidgetInfo, pos2, vec2,
};

const TITLE: f32 = 44.;
const EDGE: f32 = 6.;

#[derive(Clone, Copy)]
enum Glyph {
    Minimize,
    Maximize,
    Hide,
}

/// A drawn window button with a name for screen readers.
fn glyph(ui: &mut Ui, kind: Glyph, name: &str) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(38., 28.), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, name));
    let lit = response.hovered() || response.has_focus();
    if lit {
        ui.painter().rect_filled(rect, 3., theme::RAISED);
    }
    let stroke = Stroke::new(1.3, if lit { theme::TEXT } else { theme::DIM });
    let c = rect.center();
    let p = ui.painter();
    match kind {
        Glyph::Minimize => {
            p.line_segment([c + vec2(-5., 3.), c + vec2(5., 3.)], stroke);
        }
        Glyph::Maximize => {
            let square = Rect::from_center_size(c, vec2(9., 9.));
            p.rect_stroke(square, 0., stroke, egui::StrokeKind::Middle);
        }
        Glyph::Hide => {
            p.line_segment([c + vec2(-4.5, -4.5), c + vec2(4.5, 4.5)], stroke);
            p.line_segment([c + vec2(4.5, -4.5), c + vec2(-4.5, 4.5)], stroke);
        }
    }
    response.on_hover_text(name)
}

impl Panel {
    pub(super) fn title_ui(&mut self, ui: &mut Ui) {
        let t = translate(self.tr);
        let (bar, drag) =
            ui.allocate_exact_size(vec2(ui.available_width(), TITLE), Sense::click_and_drag());
        let maximized = ui.input(|i| i.viewport().maximized.unwrap_or(false));
        if drag.double_clicked() {
            ui.ctx().send_viewport_cmd(Window::Maximized(!maximized));
        } else if drag.drag_started_by(egui::PointerButton::Primary) {
            ui.ctx().send_viewport_cmd(Window::StartDrag);
        }
        let mut row = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(bar.shrink2(vec2(20., 0.)))
                .layout(Layout::left_to_right(Align::Center)),
        );
        row.add(
            egui::Label::new(
                RichText::new("SKYNET")
                    .size(16.)
                    .extra_letter_spacing(5.)
                    .color(theme::TEXT),
            )
            .selectable(false),
        );
        let phase = self.phase();
        let (dot, _) = row.allocate_exact_size(vec2(8., 8.), Sense::hover());
        row.painter()
            .circle_filled(dot.center(), 3., theme::tint(phase));
        row.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 2.;
            if glyph(ui, Glyph::Hide, t("Hide to tray", "Tepsiye gizle")).clicked() {
                ui.ctx().send_viewport_cmd(Window::Visible(false));
            }
            if glyph(ui, Glyph::Maximize, t("Maximize", "Büyüt")).clicked() {
                ui.ctx().send_viewport_cmd(Window::Maximized(!maximized));
            }
            if glyph(ui, Glyph::Minimize, t("Minimize", "Küçült")).clicked() {
                ui.ctx().send_viewport_cmd(Window::Minimized(true));
            }
            ui.add_space(6.);
            let other = egui::Button::new(RichText::new(t("TR", "EN")).size(13.).color(theme::DIM))
                .frame(false);
            if ui
                .add(other)
                .on_hover_text(t("Türkçeye geç", "Switch to English"))
                .clicked()
            {
                self.tr = !self.tr;
                self.tray.set_language(self.tr);
            }
        });
    }

    pub(super) fn tabs_ui(&mut self, ui: &mut Ui) {
        let t = translate(self.tr);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 22.;
            for (tab, label) in [
                (Tab::Task, t("Task", "Görev")),
                (Tab::Routines, t("Routines", "Rutinler")),
                (Tab::Schedule, t("Schedule", "Zamanlama")),
                (Tab::History, t("History", "Geçmiş")),
                (Tab::Settings, t("Settings", "Ayarlar")),
            ] {
                let on = self.tab == tab;
                let ink = if on { theme::TEXT } else { theme::DIM };
                let response =
                    ui.add(egui::Button::new(RichText::new(label).color(ink)).frame(false));
                response.widget_info(|| WidgetInfo::selected(Role::Tab, true, on, label));
                if on || response.hovered() || response.has_focus() {
                    let r = response.rect;
                    let ink = if on { theme::EMBER } else { theme::LINE };
                    ui.painter().line_segment(
                        [
                            pos2(r.left(), r.bottom() + 2.),
                            pos2(r.right(), r.bottom() + 2.),
                        ],
                        Stroke::new(2., ink),
                    );
                }
                if response.clicked() {
                    self.select(tab);
                }
            }
        });
    }

    /// The state to show: the running job's, or how the last one ended.
    pub(super) fn phase(&self) -> Phase {
        if self.job.is_some() {
            super::signal::get()
        } else {
            self.ended
        }
    }
}

/// A window without a system frame has no resizing edges of its own.
pub(super) fn resize_edges(ctx: &egui::Context) {
    use egui::ResizeDirection as D;
    let (area, at, pressed, fixed) = ctx.input(|i| {
        let v = i.viewport();
        (
            i.content_rect(),
            i.pointer.hover_pos(),
            i.pointer.primary_pressed(),
            v.maximized.unwrap_or(false) || v.fullscreen.unwrap_or(false),
        )
    });
    let Some(at) = at.filter(|_| !fixed) else {
        return;
    };
    let (w, e) = (at.x < area.left() + EDGE, at.x > area.right() - EDGE);
    let (n, s) = (at.y < area.top() + EDGE, at.y > area.bottom() - EDGE);
    let (direction, cursor) = match (n, s, w, e) {
        (true, _, true, _) => (D::NorthWest, CursorIcon::ResizeNorthWest),
        (true, _, _, true) => (D::NorthEast, CursorIcon::ResizeNorthEast),
        (_, true, true, _) => (D::SouthWest, CursorIcon::ResizeSouthWest),
        (_, true, _, true) => (D::SouthEast, CursorIcon::ResizeSouthEast),
        (true, ..) => (D::North, CursorIcon::ResizeNorth),
        (_, true, ..) => (D::South, CursorIcon::ResizeSouth),
        (_, _, true, _) => (D::West, CursorIcon::ResizeWest),
        (_, _, _, true) => (D::East, CursorIcon::ResizeEast),
        _ => return,
    };
    ctx.set_cursor_icon(cursor);
    if pressed {
        ctx.send_viewport_cmd(Window::BeginResize(direction));
    }
}
