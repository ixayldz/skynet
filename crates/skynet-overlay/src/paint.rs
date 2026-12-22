//! Anti-aliased drawing of a [`Scene`] with `tiny-skia` into premultiplied pixels.
//! Everything here is pure, so tests check pixels directly.

use std::f32::consts::TAU;
use std::time::Instant;

use skynet_core::ir::{Point, Rect};
use skynet_core::traits::{CompanionState, ToastKind};
use tiny_skia::{Color, FillRule, LineCap, Paint, PathBuilder, Pixmap, Stroke, Transform};

use crate::layout::toast_rect;
use crate::scene::{Confirm, DONE_TTL, FADE, InkShape, SHAKE, Scene};
use crate::text::TextFont;

/// Overlay colors (RGB).
const ACCENT: (u8, u8, u8) = (255, 92, 51);
const ICE: (u8, u8, u8) = (98, 214, 255);
const AMBER: (u8, u8, u8) = (255, 176, 32);
const WARM: (u8, u8, u8) = (255, 226, 190);
const RED: (u8, u8, u8) = (255, 48, 84);
const GREEN: (u8, u8, u8) = (110, 231, 176);
const DARK: (u8, u8, u8) = (11, 15, 19);
const WHITE: (u8, u8, u8) = (255, 255, 255);

/// Base sizes at 96 DPI.
const ORB: f32 = 9.0;
const FONT_PX: f32 = 15.0;
const BORDER: f32 = 3.0;
const PAD: f32 = 5.0;

fn color(rgb: (u8, u8, u8), alpha: f32) -> Color {
    Color::from_rgba8(rgb.0, rgb.1, rgb.2, alpha_byte(alpha))
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn alpha_byte(alpha: f32) -> u8 {
    (alpha.clamp(0.0, 1.0) * 255.0).round() as u8
}

fn paint_of(rgb: (u8, u8, u8), alpha: f32) -> Paint<'static> {
    let mut paint = Paint::default();
    paint.set_color(color(rgb, alpha));
    paint.anti_alias = true;
    paint
}

#[allow(clippy::cast_precision_loss)]
const fn f(value: i32) -> f32 {
    value as f32
}

/// Fade factor 1 → 0 over the last [`FADE`] before `until`.
fn fade(now: Instant, until: Instant) -> f32 {
    let left = until.saturating_duration_since(now).as_secs_f32();
    (left / FADE.as_secs_f32()).clamp(0.0, 1.0)
}

/// Rectangle grown by `by` on every side.
const fn grow(rect: Rect, by: i32) -> Rect {
    Rect::new(rect.x - by, rect.y - by, rect.w + 2 * by, rect.h + 2 * by)
}

fn union(a: Rect, b: Rect) -> Rect {
    let x = a.x.min(b.x);
    let y = a.y.min(b.y);
    let right = (a.x + a.w).max(b.x + b.w);
    let bottom = (a.y + a.h).max(b.y + b.h);
    Rect::new(x, y, right - x, bottom - y)
}

/// Overlap of two rectangles, if any.
#[must_use]
pub fn intersect(a: Rect, b: Rect) -> Option<Rect> {
    let x = a.x.max(b.x);
    let y = a.y.max(b.y);
    let right = (a.x + a.w).min(b.x + b.w);
    let bottom = (a.y + a.h).min(b.y + b.h);
    (right > x && bottom > y).then(|| Rect::new(x, y, right - x, bottom - y))
}

#[allow(clippy::cast_possible_truncation)]
fn px(scene: &Scene, base: f32) -> i32 {
    (base * scene.scale).round() as i32
}

fn label_size(font: Option<&TextFont>, text: &str, scale: f32) -> (i32, i32) {
    let px_size = FONT_PX * scale;
    let (w, h) = font.map_or((0, 0), |font| font.measure(text, px_size));
    let pad = PAD * scale;
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_possible_wrap,
        clippy::cast_precision_loss
    )]
    (
        (w as f32 + 2.0 * pad).round() as i32,
        (h as f32 + pad).round() as i32,
    )
}

/// Screen rectangles of everything in the passive layer (all but the confirm pill).
#[must_use]
pub fn content_bounds(scene: &Scene, font: Option<&TextFont>) -> Vec<Rect> {
    let mut out = Vec::new();
    let margin = px(scene, 6.0);
    if let Some((rect, label, _)) = &scene.target {
        let inset = px(scene, PAD + BORDER);
        let mut area = grow(*rect, inset + margin);
        if let Some(label) = label {
            let (w, h) = label_size(font, label, scene.scale);
            area = union(area, Rect::new(rect.x - inset, rect.y - inset - h, w, h));
        }
        out.push(area);
    }
    for (shape, _) in &scene.inks {
        out.push(match shape {
            InkShape::Point { at, label } => {
                let mut area = Rect::new(
                    at.x - px(scene, 40.0),
                    at.y - px(scene, 40.0),
                    px(scene, 46.0),
                    px(scene, 46.0),
                );
                if let Some(label) = label {
                    let (w, h) = label_size(font, label, scene.scale);
                    area = union(
                        area,
                        Rect::new(at.x + px(scene, 8.0), at.y - h - px(scene, 8.0), w, h),
                    );
                }
                grow(area, margin)
            }
            InkShape::Circle { center, radius } => {
                #[allow(clippy::cast_possible_wrap)]
                let r = *radius as i32 + margin;
                Rect::new(center.x - r, center.y - r, 2 * r, 2 * r)
            }
            InkShape::Arrow { from, to } => grow(
                Rect::new(
                    from.x.min(to.x),
                    from.y.min(to.y),
                    (from.x - to.x).abs(),
                    (from.y - to.y).abs(),
                ),
                px(scene, 16.0) + margin,
            ),
            InkShape::Highlight { rect } => grow(*rect, px(scene, PAD + BORDER) + margin),
        });
    }
    if let Some((text, _, _)) = &scene.toast {
        out.push(toast_box(scene, font, text));
    }
    if let Some(companion) = &scene.companion {
        let reach = px(scene, ORB * 3.5) + margin;
        #[allow(clippy::cast_possible_truncation)]
        let (x, y) = (companion.pos.0 as i32, companion.pos.1 as i32);
        let mut area = Rect::new(x - reach, y - reach, 2 * reach, 2 * reach);
        for point in &companion.trail {
            #[allow(clippy::cast_possible_truncation)]
            let (tx, ty) = (point.0 as i32, point.1 as i32);
            area = union(
                area,
                Rect::new(tx - reach, ty - reach, 2 * reach, 2 * reach),
            );
        }
        out.push(area);
    }
    if scene.mic && scene.companion.is_none() {
        let r = px(scene, 12.0);
        let spot = mic_spot(scene);
        out.push(Rect::new(spot.x - r, spot.y - r, 2 * r, 2 * r));
    }
    out
}

fn toast_box(scene: &Scene, font: Option<&TextFont>, text: &str) -> Rect {
    let (w, h) = label_size(font, text, scene.scale);
    toast_rect((w + px(scene, 24.0), h + px(scene, 14.0)), scene.work_area)
}

fn mic_spot(scene: &Scene) -> Point {
    match &scene.companion {
        #[allow(clippy::cast_possible_truncation)]
        Some(companion) => Point::new(
            companion.pos.0 as i32 + px(scene, ORB + 4.0),
            companion.pos.1 as i32 - px(scene, ORB + 4.0),
        ),
        None => Point::new(
            scene.pointer.x + px(scene, 16.0),
            scene.pointer.y - px(scene, 8.0),
        ),
    }
}

/// Paints the passive layer for the screen rectangle `area`.
#[must_use]
pub fn paint(scene: &Scene, area: Rect, font: Option<&TextFont>, now: Instant) -> Option<Pixmap> {
    #[allow(clippy::cast_sign_loss)]
    let mut pixmap = Pixmap::new(area.w.max(1) as u32, area.h.max(1) as u32)?;
    let shift = Transform::from_translate(-f(area.x), -f(area.y));
    let s = scene.scale;
    if let Some((rect, label, until)) = &scene.target {
        let alpha = fade(now, *until);
        let inset = (PAD + BORDER / 2.0) * s;
        reticle(&mut pixmap, shift, *rect, inset, s, alpha);
        if let (Some(label), Some(font)) = (label, font) {
            let (w, h) = label_size(Some(font), label, s);
            #[allow(clippy::cast_possible_truncation)]
            let at = Point::new(
                rect.x - (inset + BORDER * s / 2.0) as i32,
                rect.y - (inset + BORDER * s / 2.0) as i32 - h,
            );
            text_box(
                &mut pixmap,
                shift,
                font,
                label,
                Rect::new(at.x, at.y, w, h),
                ACCENT,
                alpha,
                s,
            );
        }
    }
    for (shape, until) in &scene.inks {
        draw_ink(&mut pixmap, shift, scene, shape, font, fade(now, *until));
    }
    if let Some((text, kind, until)) = &scene.toast {
        let rect = toast_box(scene, font, text);
        let edge = match kind {
            ToastKind::Info => ICE,
            ToastKind::Success => GREEN,
            ToastKind::Warning => AMBER,
            ToastKind::Error => RED,
        };
        let alpha = fade(now, *until);
        plate(&mut pixmap, shift, rect, edge, s, alpha);
        if let Some(font) = font {
            center_text(&mut pixmap, shift, font, text, rect, WHITE, alpha, s);
        }
    }
    if let Some(companion) = &scene.companion {
        draw_companion(&mut pixmap, shift, scene, companion, now);
    }
    if scene.mic {
        let spot = mic_spot(scene);
        circle(
            &mut pixmap,
            shift,
            (f(spot.x), f(spot.y)),
            5.0 * s,
            RED,
            1.0,
        );
    }
    Some(pixmap)
}

#[allow(clippy::too_many_arguments)]
fn rounded_rect(
    pixmap: &mut Pixmap,
    shift: Transform,
    rect: Rect,
    inset: f32,
    radius: f32,
    width: f32,
    rgb: (u8, u8, u8),
    alpha: f32,
) {
    let r = tiny_skia::Rect::from_xywh(
        f(rect.x) - inset,
        f(rect.y) - inset,
        f(rect.w) + 2.0 * inset,
        f(rect.h) + 2.0 * inset,
    );
    if let Some(path) = r.and_then(|r| round_rect_path(r, radius)) {
        let stroke = Stroke {
            width,
            ..Stroke::default()
        };
        pixmap.stroke_path(&path, &paint_of(rgb, alpha), &stroke, shift, None);
    }
}

#[allow(clippy::many_single_char_names)] // l/t/r/b/k are the usual path names
fn round_rect_path(r: tiny_skia::Rect, radius: f32) -> Option<tiny_skia::Path> {
    let radius = radius.min(r.width() / 2.0).min(r.height() / 2.0);
    let (l, t, rr, b) = (r.left(), r.top(), r.right(), r.bottom());
    let k = radius * 0.552_284_8;
    let mut pb = PathBuilder::new();
    pb.move_to(l + radius, t);
    pb.line_to(rr - radius, t);
    pb.cubic_to(rr - radius + k, t, rr, t + radius - k, rr, t + radius);
    pb.line_to(rr, b - radius);
    pb.cubic_to(rr, b - radius + k, rr - radius + k, b, rr - radius, b);
    pb.line_to(l + radius, b);
    pb.cubic_to(l + radius - k, b, l, b - radius + k, l, b - radius);
    pb.line_to(l, t + radius);
    pb.cubic_to(l, t + radius - k, l + radius - k, t, l + radius, t);
    pb.close();
    pb.finish()
}

fn fill_round(
    pixmap: &mut Pixmap,
    shift: Transform,
    rect: Rect,
    radius: f32,
    rgb: (u8, u8, u8),
    alpha: f32,
) {
    if let Some(path) = tiny_skia::Rect::from_xywh(f(rect.x), f(rect.y), f(rect.w), f(rect.h))
        .and_then(|r| round_rect_path(r, radius))
    {
        pixmap.fill_path(&path, &paint_of(rgb, alpha), FillRule::Winding, shift, None);
    }
}

#[allow(clippy::too_many_arguments)]
fn text_box(
    pixmap: &mut Pixmap,
    shift: Transform,
    font: &TextFont,
    text: &str,
    rect: Rect,
    edge: (u8, u8, u8),
    alpha: f32,
    scale: f32,
) {
    plate(pixmap, shift, rect, edge, scale, alpha);
    center_text(pixmap, shift, font, text, rect, WHITE, alpha, scale);
}

/// A near-black plate with a thin edge in the colour of its meaning.
fn plate(
    pixmap: &mut Pixmap,
    shift: Transform,
    rect: Rect,
    edge: (u8, u8, u8),
    scale: f32,
    alpha: f32,
) {
    fill_round(pixmap, shift, rect, 4.0 * scale, DARK, alpha * 0.94);
    let width = 1.5 * scale;
    rounded_rect(
        pixmap,
        shift,
        rect,
        -width / 2.0,
        4.0 * scale,
        width,
        edge,
        alpha,
    );
}

#[allow(clippy::too_many_arguments)]
fn center_text(
    pixmap: &mut Pixmap,
    shift: Transform,
    font: &TextFont,
    text: &str,
    rect: Rect,
    ink: (u8, u8, u8),
    alpha: f32,
    scale: f32,
) {
    let mask = font.render(text, FONT_PX * scale);
    #[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
    let (x, y) = (
        rect.x + (rect.w - mask.width as i32) / 2,
        rect.y + (rect.h - mask.height as i32) / 2,
    );
    #[allow(clippy::cast_possible_truncation)]
    blit_text(
        pixmap,
        &mask,
        x + shift.tx as i32,
        y + shift.ty as i32,
        ink,
        alpha,
    );
}

/// Source-over blend of white (or `rgb`) text coverage at `(x, y)` in pixmap pixels.
fn blit_text(
    pixmap: &mut Pixmap,
    mask: &crate::text::TextMask,
    x: i32,
    y: i32,
    rgb: (u8, u8, u8),
    alpha: f32,
) {
    #[allow(clippy::cast_possible_wrap)]
    let (pw, ph) = (pixmap.width() as i32, pixmap.height() as i32);
    let data = pixmap.data_mut();
    for my in 0..mask.height {
        for mx in 0..mask.width {
            #[allow(clippy::cast_possible_wrap)]
            let (dx, dy) = (x + mx as i32, y + my as i32);
            if dx < 0 || dy < 0 || dx >= pw || dy >= ph {
                continue;
            }
            let cov = f32::from(mask.coverage[(my * mask.width + mx) as usize]) / 255.0 * alpha;
            if cov <= 0.0 {
                continue;
            }
            #[allow(clippy::cast_sign_loss)]
            let i = (dy * pw + dx) as usize * 4;
            let src = [
                f32::from(rgb.0) * cov,
                f32::from(rgb.1) * cov,
                f32::from(rgb.2) * cov,
                255.0 * cov,
            ];
            for c in 0..4 {
                let dst = f32::from(data[i + c]);
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                {
                    data[i + c] = (src[c] + dst * (1.0 - cov)).round().clamp(0.0, 255.0) as u8;
                }
            }
        }
    }
}

fn circle(
    pixmap: &mut Pixmap,
    shift: Transform,
    center: (f32, f32),
    radius: f32,
    rgb: (u8, u8, u8),
    alpha: f32,
) {
    if let Some(path) = PathBuilder::from_circle(center.0, center.1, radius.max(0.5)) {
        pixmap.fill_path(&path, &paint_of(rgb, alpha), FillRule::Winding, shift, None);
    }
}

fn ring(
    pixmap: &mut Pixmap,
    shift: Transform,
    center: (f32, f32),
    radius: f32,
    width: f32,
    rgb: (u8, u8, u8),
    alpha: f32,
) {
    if let Some(path) = PathBuilder::from_circle(center.0, center.1, radius.max(0.5)) {
        let stroke = Stroke {
            width,
            ..Stroke::default()
        };
        pixmap.stroke_path(&path, &paint_of(rgb, alpha), &stroke, shift, None);
    }
}

fn line(
    pixmap: &mut Pixmap,
    shift: Transform,
    points: &[(f32, f32)],
    width: f32,
    rgb: (u8, u8, u8),
    alpha: f32,
) {
    let mut pb = PathBuilder::new();
    let Some((first, rest)) = points.split_first() else {
        return;
    };
    pb.move_to(first.0, first.1);
    for point in rest {
        pb.line_to(point.0, point.1);
    }
    if let Some(path) = pb.finish() {
        let stroke = Stroke {
            width,
            line_cap: LineCap::Round,
            ..Stroke::default()
        };
        pixmap.stroke_path(&path, &paint_of(rgb, alpha), &stroke, shift, None);
    }
}

fn draw_ink(
    pixmap: &mut Pixmap,
    shift: Transform,
    scene: &Scene,
    shape: &InkShape,
    font: Option<&TextFont>,
    alpha: f32,
) {
    let s = scene.scale;
    match shape {
        InkShape::Point { at, label } => {
            let tip = (f(at.x), f(at.y));
            let tail = (tip.0 - 34.0 * s, tip.1 - 34.0 * s);
            arrow(pixmap, shift, tail, tip, s, alpha);
            if let (Some(label), Some(font)) = (label, font) {
                let (w, h) = label_size(Some(font), label, s);
                #[allow(clippy::cast_possible_truncation)]
                let rect = Rect::new(at.x + (8.0 * s) as i32, at.y - h - (8.0 * s) as i32, w, h);
                text_box(pixmap, shift, font, label, rect, ACCENT, alpha, s);
            }
        }
        InkShape::Circle { center, radius } => {
            #[allow(clippy::cast_precision_loss)]
            ring(
                pixmap,
                shift,
                (f(center.x), f(center.y)),
                *radius as f32,
                BORDER * s,
                ACCENT,
                alpha,
            );
        }
        InkShape::Arrow { from, to } => {
            arrow(
                pixmap,
                shift,
                (f(from.x), f(from.y)),
                (f(to.x), f(to.y)),
                s,
                alpha,
            );
        }
        InkShape::Highlight { rect } => {
            rounded_rect(
                pixmap,
                shift,
                *rect,
                (PAD + BORDER / 2.0) * s,
                8.0 * s,
                BORDER * s,
                AMBER,
                alpha,
            );
        }
    }
}

fn arrow(
    pixmap: &mut Pixmap,
    shift: Transform,
    from: (f32, f32),
    to: (f32, f32),
    s: f32,
    alpha: f32,
) {
    line(pixmap, shift, &[from, to], BORDER * s, ACCENT, alpha);
    let angle = (to.1 - from.1).atan2(to.0 - from.0);
    let head = 12.0 * s;
    let left = (
        to.0 - head * (angle - 0.45).cos(),
        to.1 - head * (angle - 0.45).sin(),
    );
    let right = (
        to.0 - head * (angle + 0.45).cos(),
        to.1 - head * (angle + 0.45).sin(),
    );
    line(pixmap, shift, &[left, to, right], BORDER * s, ACCENT, alpha);
}

/// Corner brackets around the element about to be used, with a hairline between them.
#[allow(clippy::many_single_char_names)] // l/t/r/b are the edges
fn reticle(pixmap: &mut Pixmap, shift: Transform, rect: Rect, inset: f32, s: f32, alpha: f32) {
    let (l, t) = (f(rect.x) - inset, f(rect.y) - inset);
    let (r, b) = (f(rect.x + rect.w) + inset, f(rect.y + rect.h) + inset);
    line(
        pixmap,
        shift,
        &[(l, t), (r, t), (r, b), (l, b), (l, t)],
        2.5 * s,
        ACCENT,
        alpha * 0.9,
    );
    let arm = (14.0 * s).min((r - l) / 3.0).min((b - t) / 2.0);
    for (x, y, dx, dy) in [
        (l, t, arm, arm),
        (r, t, -arm, arm),
        (r, b, -arm, -arm),
        (l, b, arm, -arm),
    ] {
        line(
            pixmap,
            shift,
            &[(x + dx, y), (x, y), (x, y + dy)],
            BORDER * s,
            ACCENT,
            alpha,
        );
    }
}

/// Part of a circle from `start`, `sweep` radians long.
#[allow(clippy::too_many_arguments)]
fn arc(
    pixmap: &mut Pixmap,
    shift: Transform,
    center: (f32, f32),
    radius: f32,
    (start, sweep): (f32, f32),
    width: f32,
    rgb: (u8, u8, u8),
    alpha: f32,
) {
    let points: Vec<(f32, f32)> = (0..=16u8)
        .map(|i| {
            let a = start + sweep * f32::from(i) / 16.0;
            (center.0 + radius * a.cos(), center.1 + radius * a.sin())
        })
        .collect();
    line(pixmap, shift, &points, width, rgb, alpha);
}

/// The small core that travels over the desktop: a bright centre in a broken ring.
fn small_core(
    pixmap: &mut Pixmap,
    shift: Transform,
    center: (f32, f32),
    r: f32,
    turn: f32,
    rgb: (u8, u8, u8),
    alpha: f32,
) {
    // The dark disc keeps it readable on white windows.
    circle(pixmap, shift, center, r * 2.0, DARK, alpha * 0.82);
    circle(pixmap, shift, center, r * 1.25, rgb, alpha * 0.22);
    circle(pixmap, shift, center, r * 0.72, rgb, alpha);
    circle(pixmap, shift, center, r * 0.3, WHITE, alpha);
    for k in 0..3u8 {
        let start = turn + f32::from(k) * TAU / 3.0;
        arc(
            pixmap,
            shift,
            center,
            r * 1.65,
            (start, TAU / 3.0 - 0.55),
            r * 0.2,
            rgb,
            alpha,
        );
    }
}

fn draw_companion(
    pixmap: &mut Pixmap,
    shift: Transform,
    scene: &Scene,
    companion: &crate::scene::Companion,
    now: Instant,
) {
    let s = scene.scale;
    let age = now.saturating_duration_since(companion.since).as_secs_f32();
    let mut center = companion.pos;
    let r = ORB * s;
    for (index, point) in companion.trail.iter().enumerate() {
        #[allow(clippy::cast_precision_loss)]
        let weight = (index + 1) as f32 / (companion.trail.len() + 1) as f32;
        circle(
            pixmap,
            shift,
            *point,
            r * (0.4 + 0.4 * weight),
            ACCENT,
            0.35 * weight,
        );
    }
    match companion.state {
        CompanionState::Idle => small_core(pixmap, shift, center, r * 0.8, 0.0, ICE, 0.4),
        CompanionState::Listening => {
            for k in 0..2u8 {
                let phase = (age * 1.4 + f32::from(k) * 0.5).fract();
                ring(
                    pixmap,
                    shift,
                    center,
                    r * (1.8 + 1.4 * phase),
                    2.0 * s,
                    ICE,
                    0.8 * (1.0 - phase),
                );
            }
            small_core(pixmap, shift, center, r, age, ICE, 1.0);
        }
        CompanionState::Thinking => {
            small_core(pixmap, shift, center, r, age * TAU * 0.6, WARM, 1.0);
        }
        CompanionState::Working => {
            small_core(pixmap, shift, center, r, age * TAU * 0.9, ACCENT, 1.0);
        }
        CompanionState::Paused => small_core(pixmap, shift, center, r, 0.0, AMBER, 1.0),
        CompanionState::Error => {
            let shake = SHAKE.as_secs_f32();
            if age < shake {
                center.0 += 4.0 * s * (age * 50.0).sin() * (1.0 - age / shake);
            }
            small_core(pixmap, shift, center, r, 0.4, RED, 1.0);
        }
        CompanionState::Done => {
            let left = DONE_TTL.as_secs_f32() - age;
            let alpha = (left / FADE.as_secs_f32()).clamp(0.0, 1.0);
            circle(pixmap, shift, center, r * 1.9, DARK, alpha * 0.9);
            ring(pixmap, shift, center, r * 1.65, 1.8 * s, GREEN, alpha);
            let k = r * 0.55;
            line(
                pixmap,
                shift,
                &[
                    (center.0 - k, center.1),
                    (center.0 - k * 0.2, center.1 + k * 0.7),
                    (center.0 + k, center.1 - k * 0.6),
                ],
                2.4 * s,
                GREEN,
                alpha,
            );
        }
    }
}

/// Layout of the confirmation pill window: window on screen, buttons in window pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PillLayout {
    /// Window rectangle on screen.
    pub window: Rect,
    /// "Cancel" button inside the window.
    pub cancel: Rect,
    /// "Now" button inside the window.
    pub now: Rect,
}

fn pill_text(confirm: &Confirm, now: Instant) -> String {
    let left = confirm
        .deadline
        .saturating_duration_since(now)
        .as_secs_f32()
        .ceil();
    // No answer means no: say so, instead of counting down to the action.
    if confirm.turkish {
        format!("{}  {left:.0} sn sonra iptal", confirm.text)
    } else {
        format!("{}  Cancels in {left:.0} s", confirm.text)
    }
}

/// Texts of the Cancel and Now buttons.
fn pill_buttons(confirm: &Confirm) -> (&'static str, &'static str) {
    if confirm.turkish {
        ("İptal", "Onayla")
    } else {
        ("Cancel", "Now")
    }
}

/// Places the pill under the target (above it when there is no room), inside `monitor`.
#[must_use]
pub fn pill_layout(
    confirm: &Confirm,
    font: Option<&TextFont>,
    scale: f32,
    now: Instant,
    monitor: Rect,
) -> PillLayout {
    let text = pill_text(confirm, now);
    let (tw, th) = label_size(font, &text, scale);
    let (cancel_text, now_text) = pill_buttons(confirm);
    let (cw, _) = label_size(font, cancel_text, scale);
    let (nw, _) = label_size(font, now_text, scale);
    #[allow(clippy::cast_possible_truncation)]
    let gap = (8.0 * scale) as i32;
    let h = th + 2 * gap;
    let w = tw + cw + nw + 4 * gap;
    let below = confirm.rect.y + confirm.rect.h + gap;
    let y = if below + h <= monitor.y + monitor.h {
        below
    } else {
        confirm.rect.y - gap - h
    };
    let x = (confirm.rect.x + confirm.rect.w / 2 - w / 2)
        .clamp(monitor.x, (monitor.x + monitor.w - w).max(monitor.x));
    let cancel = Rect::new(tw + 2 * gap, gap, cw, th);
    let now_btn = Rect::new(cancel.x + cw + gap, gap, nw, th);
    PillLayout {
        window: Rect::new(x, y.max(monitor.y), w, h),
        cancel,
        now: now_btn,
    }
}

/// Paints the pill for `layout` (window pixels).
#[must_use]
pub fn paint_pill(
    confirm: &Confirm,
    layout: &PillLayout,
    font: Option<&TextFont>,
    scale: f32,
    now: Instant,
) -> Option<Pixmap> {
    #[allow(clippy::cast_sign_loss)]
    let mut pixmap = Pixmap::new(layout.window.w.max(1) as u32, layout.window.h.max(1) as u32)?;
    let id = Transform::identity();
    plate(
        &mut pixmap,
        id,
        Rect::new(0, 0, layout.window.w, layout.window.h),
        AMBER,
        scale,
        1.0,
    );
    if let Some(font) = font {
        let (cancel_text, now_text) = pill_buttons(confirm);
        let mask = font.render(&pill_text(confirm, now), FONT_PX * scale);
        #[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
        let y = (layout.window.h - mask.height as i32) / 2;
        #[allow(clippy::cast_possible_truncation)]
        blit_text(
            &mut pixmap,
            &mask,
            (8.0 * scale) as i32 + (PAD * scale) as i32,
            y,
            WHITE,
            1.0,
        );
        text_box(
            &mut pixmap,
            id,
            font,
            cancel_text,
            layout.cancel,
            WHITE,
            1.0,
            scale,
        );
        fill_round(&mut pixmap, id, layout.now, 4.0 * scale, ACCENT, 1.0);
        center_text(
            &mut pixmap,
            id,
            font,
            now_text,
            layout.now,
            DARK,
            1.0,
            scale,
        );
    }
    Some(pixmap)
}

/// Which pill button is at window pixel `(x, y)`.
#[must_use]
pub fn pill_hit(layout: &PillLayout, x: i32, y: i32) -> Option<crate::ConfirmChoice> {
    let inside = |r: Rect| x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h;
    if inside(layout.cancel) {
        Some(crate::ConfirmChoice::Cancel)
    } else if inside(layout.now) {
        Some(crate::ConfirmChoice::Now)
    } else {
        None
    }
}

/// Premultiplied RGBA → premultiplied BGRA (what `UpdateLayeredWindow` wants).
#[must_use]
pub fn to_bgra(pixmap: &Pixmap) -> Vec<u8> {
    let mut out = pixmap.data().to_vec();
    for px in out.chunks_exact_mut(4) {
        px.swap(0, 2);
    }
    out
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use skynet_core::ir::Target;
    use skynet_core::traits::{Ink, OverlayCmd};

    use super::*;

    fn alpha_at(pixmap: &Pixmap, area: Rect, x: i32, y: i32) -> u8 {
        #[allow(clippy::cast_sign_loss)]
        pixmap
            .pixel((x - area.x) as u32, (y - area.y) as u32)
            .map_or(0, tiny_skia::PremultipliedColorU8::alpha)
    }

    #[test]
    fn target_border_is_drawn_and_the_inside_stays_clear() {
        let now = Instant::now();
        let mut scene = Scene::new(1.0);
        scene.apply(
            OverlayCmd::Target {
                rect: Rect::new(100, 100, 80, 30),
                label: None,
            },
            now,
        );
        let area = content_bounds(&scene, None)[0];
        let pixmap = paint(&scene, area, None, now).unwrap();
        // Border runs PAD + BORDER/2 = 6.5 px outside the element.
        assert!(alpha_at(&pixmap, area, 140, 100 - 6) > 128, "top border");
        assert_eq!(
            alpha_at(&pixmap, area, 140, 115),
            0,
            "element itself is not covered"
        );
    }

    #[test]
    fn ink_arrow_and_toast_are_visible() {
        let now = Instant::now();
        let mut scene = Scene::new(1.0);
        scene.work_area = Rect::new(0, 0, 800, 600);
        scene.apply(
            OverlayCmd::Ink(Ink::Arrow {
                from: Point::new(10, 300),
                to: Point::new(200, 300),
            }),
            now,
        );
        scene.apply(
            OverlayCmd::Toast {
                text: "Stopped".to_owned(),
                kind: ToastKind::Warning,
            },
            now,
        );
        let screen = Rect::new(0, 0, 800, 600);
        let pixmap = paint(&scene, screen, None, now).unwrap();
        assert!(alpha_at(&pixmap, screen, 100, 300) > 128, "arrow shaft");
        let toast = content_bounds(&scene, None)[1];
        assert!(
            alpha_at(
                &pixmap,
                screen,
                toast.x + toast.w / 2,
                toast.y + toast.h / 2
            ) > 200
        );
        assert!(toast.y + toast.h <= 600 - 40, "toast sits above the bottom");
        let _ = Target::At(Point::new(0, 0));
    }

    #[test]
    fn toast_fades_in_its_last_moments() {
        let now = Instant::now();
        let mut scene = Scene::new(1.0);
        scene.work_area = Rect::new(0, 0, 800, 600);
        scene.apply(
            OverlayCmd::Toast {
                text: "x".to_owned(),
                kind: ToastKind::Info,
            },
            now,
        );
        let bounds = content_bounds(&scene, None)[0];
        let center = (bounds.x + bounds.w / 2, bounds.y + bounds.h / 2);
        let screen = Rect::new(0, 0, 800, 600);
        let early = paint(&scene, screen, None, now).unwrap();
        let late = paint(&scene, screen, None, now + Duration::from_millis(2_400)).unwrap();
        assert!(
            alpha_at(&late, screen, center.0, center.1)
                < alpha_at(&early, screen, center.0, center.1)
        );
    }

    #[test]
    fn companion_and_mic_dot_render() {
        let now = Instant::now();
        let mut scene = Scene::new(1.0);
        scene.apply(
            OverlayCmd::Companion {
                at: Point::new(300, 300),
                state: skynet_core::traits::CompanionState::Working,
            },
            now,
        );
        scene.apply(OverlayCmd::MicIndicator { on: true }, now);
        let screen = Rect::new(0, 0, 600, 600);
        let pixmap = paint(&scene, screen, None, now).unwrap();
        assert!(alpha_at(&pixmap, screen, 300, 300) > 200, "orb");
        let mic = mic_spot(&scene);
        let p = pixmap
            .pixel(u32::try_from(mic.x).unwrap(), u32::try_from(mic.y).unwrap())
            .unwrap();
        assert!(p.red() > 150 && p.alpha() > 200, "red dot {p:?}");
    }

    #[test]
    fn pill_stays_on_screen_and_buttons_hit() {
        let now = Instant::now();
        let confirm = Confirm {
            rect: Rect::new(1800, 1000, 100, 40),
            text: "Press Send?".to_owned(),
            deadline: now + Duration::from_secs(10),
            turkish: false,
        };
        let font = crate::text::TextFont::system();
        let monitor = Rect::new(0, 0, 1920, 1080);
        let layout = pill_layout(&confirm, font.as_ref(), 1.0, now, monitor);
        assert!(layout.window.x + layout.window.w <= 1920);
        assert!(
            layout.window.y + layout.window.h <= 1000,
            "placed above the target near the bottom"
        );
        let c = layout.cancel;
        assert_eq!(
            pill_hit(&layout, c.x + 1, c.y + 1),
            Some(crate::ConfirmChoice::Cancel)
        );
        let n = layout.now;
        assert_eq!(
            pill_hit(&layout, n.x + 1, n.y + 1),
            Some(crate::ConfirmChoice::Now)
        );
        assert_eq!(pill_hit(&layout, 0, 0), None);
        let pixmap = paint_pill(&confirm, &layout, font.as_ref(), 1.0, now).unwrap();
        assert_eq!(pixmap.width(), u32::try_from(layout.window.w).unwrap());
        assert_eq!(
            pill_text(&confirm, now + Duration::from_millis(2_500)),
            "Press Send?  Cancels in 8 s"
        );
    }

    #[test]
    fn the_turkish_pill_is_turkish_and_its_buttons_do_not_touch() {
        let now = Instant::now();
        let confirm = Confirm {
            rect: Rect::new(800, 500, 100, 40),
            text: "Gönder: basılsın mı?".to_owned(),
            deadline: now + Duration::from_secs(10),
            turkish: true,
        };
        assert_eq!(
            pill_text(&confirm, now),
            "Gönder: basılsın mı?  10 sn sonra iptal"
        );
        let font = crate::text::TextFont::system();
        let layout = pill_layout(
            &confirm,
            font.as_ref(),
            1.5,
            now,
            Rect::new(0, 0, 1920, 1080),
        );
        assert!(layout.cancel.x + layout.cancel.w < layout.now.x);
        assert!(layout.now.x + layout.now.w < layout.window.w);
        let painted = paint_pill(&confirm, &layout, font.as_ref(), 1.5, now).unwrap();
        if let Ok(path) = std::env::var("SKYNET_TEST_PILL") {
            let mut raw = painted.width().to_le_bytes().to_vec();
            raw.extend(painted.height().to_le_bytes());
            raw.extend(painted.data());
            std::fs::write(path, raw).unwrap();
        }
    }

    #[test]
    fn bgra_swaps_red_and_blue() {
        let mut pixmap = Pixmap::new(1, 1).unwrap();
        pixmap.fill(Color::from_rgba8(255, 0, 0, 255));
        assert_eq!(to_bgra(&pixmap), [0, 0, 255, 255]);
        assert!(intersect(Rect::new(0, 0, 10, 10), Rect::new(20, 20, 5, 5)).is_none());
        assert_eq!(
            intersect(Rect::new(0, 0, 10, 10), Rect::new(5, 5, 10, 10)),
            Some(Rect::new(5, 5, 5, 5))
        );
    }

    /// `SKYNET_TEST_OVERLAY=<file>` writes the picture (width, height, RGBA) to look at it.
    #[test]
    fn every_state_is_readable_on_a_white_window() {
        use skynet_core::traits::CompanionState as S;
        let start = Instant::now();
        let now = start + Duration::from_millis(500);
        let screen = Rect::new(0, 0, 760, 330);
        let mut sheet = Pixmap::new(760, 330).unwrap();
        sheet.fill(Color::WHITE);
        let half = tiny_skia::Rect::from_xywh(0.0, 165.0, 760.0, 165.0).unwrap();
        let mut grey = Paint::default();
        grey.set_color_rgba8(38, 44, 50, 255);
        sheet.fill_rect(half, &grey, Transform::identity(), None);
        let font = crate::text::TextFont::system();
        let states = [
            S::Idle,
            S::Listening,
            S::Thinking,
            S::Working,
            S::Paused,
            S::Error,
            S::Done,
        ];
        let mut lay = |scene: &Scene| {
            let layer = paint(scene, screen, font.as_ref(), now).unwrap();
            let all = tiny_skia::PixmapPaint::default();
            sheet.draw_pixmap(0, 0, layer.as_ref(), &all, Transform::identity(), None);
        };
        for (row, y) in [60, 225].into_iter().enumerate() {
            for (at, state) in (60..).step_by(70).zip(states) {
                let mut scene = Scene::new(1.6);
                scene.work_area = screen;
                scene.pointer = Point::new(at, y);
                scene.apply(
                    OverlayCmd::Companion {
                        at: Point::new(at, y),
                        state,
                    },
                    start,
                );
                if let Some(companion) = &mut scene.companion {
                    companion.pos = (f(at), f(y));
                }
                lay(&scene);
            }
            let mut scene = Scene::new(1.3);
            scene.work_area = Rect::new(0, 0, 760, if row == 0 { 175 } else { 340 });
            let rect = Rect::new(590, y - 10, 120, 32);
            scene.apply(
                OverlayCmd::Target {
                    rect,
                    label: Some("Gönder".to_owned()),
                },
                now,
            );
            let text = "Notun sonuna yazıldı".to_owned();
            scene.apply(
                OverlayCmd::Toast {
                    text,
                    kind: ToastKind::Success,
                },
                now,
            );
            lay(&scene);
        }
        let dark = sheet.pixel(60 + 70 * 3, 60 + 25).unwrap();
        assert!(
            dark.red() < 90,
            "the dark disc separates the core from white: {dark:?}"
        );
        if let Ok(path) = std::env::var("SKYNET_TEST_OVERLAY") {
            let mut raw = sheet.width().to_le_bytes().to_vec();
            raw.extend(sheet.height().to_le_bytes());
            raw.extend(sheet.data());
            std::fs::write(path, raw).unwrap();
        }
    }
}
