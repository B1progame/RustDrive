//! Design system: tokens and a small set of drawn components.
//!
//! Direction: matte ink surfaces, hairline borders, one blue accent taken from the logo.
//! Gradient only on the primary action and on progress (hierarchy), glow only on the
//! single element that is currently working.

use crate::icons::{self, Icon};
use eframe::egui::{
    self, epaint::Mesh, pos2, vec2, Align2, Color32, CornerRadius, FontFamily, FontId, Painter, Pos2, Rect, Response,
    RichText, Sense, Shape, Stroke, StrokeKind, Ui, Vec2,
};
use std::f32::consts::PI;

// ---- tokens -------------------------------------------------------------
pub const BG0: Color32 = Color32::from_rgb(8, 10, 15);
pub const SURF: Color32 = Color32::from_rgb(14, 17, 25);
pub const SURF2: Color32 = Color32::from_rgb(20, 24, 34);
pub const LINE: Color32 = Color32::from_rgba_premultiplied(24, 24, 24, 24);
pub const TEXT: Color32 = Color32::from_rgb(233, 237, 246);
pub const DIM: Color32 = Color32::from_rgb(140, 150, 170);
pub const MUTED: Color32 = Color32::from_rgb(98, 108, 128);

pub const ACCENT: Color32 = Color32::from_rgb(84, 140, 255);
pub const CYAN: Color32 = Color32::from_rgb(52, 196, 235);
pub const VIOLET: Color32 = Color32::from_rgb(150, 128, 255);
pub const GREEN: Color32 = Color32::from_rgb(46, 204, 148);
pub const AMBER: Color32 = Color32::from_rgb(245, 176, 66);
pub const RED: Color32 = Color32::from_rgb(244, 96, 96);

// radii: controls 10, cards 14, chips full
pub const R_CTRL: f32 = 10.0;
pub const R_CARD: f32 = 14.0;

pub fn lerp_c(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgba_premultiplied(l(a.r(), b.r()), l(a.g(), b.g()), l(a.b(), b.b()), l(a.a(), b.a()))
}

/// Two-stop accent ramp (cyan -> blue), used for progress only.
pub fn accent(t: f32) -> Color32 {
    lerp_c(CYAN, ACCENT, t)
}

pub fn alpha(c: Color32, a: f32) -> Color32 {
    c.gamma_multiply(a.clamp(0.0, 1.0))
}

pub fn ease_out(t: f32) -> f32 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3)
}

pub fn text(s: impl Into<String>, size: f32, color: Color32) -> RichText {
    RichText::new(s.into()).size(size).color(color)
}
pub fn bold(s: impl Into<String>, size: f32, color: Color32) -> RichText {
    RichText::new(s.into()).font(FontId::new(size, FontFamily::Name("semibold".into()))).color(color)
}
pub fn bold_font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("semibold".into()))
}

pub fn rr(r: f32) -> CornerRadius {
    CornerRadius::same(r.round().clamp(0.0, 255.0) as u8)
}

// ---- primitives ---------------------------------------------------------

/// Soft radial glow. Used sparingly (active ring, drop target).
pub fn glow(p: &Painter, c: Pos2, r: f32, col: Color32) {
    let mut m = Mesh::default();
    m.colored_vertex(c, col);
    let n = 40;
    for i in 0..=n {
        let a = i as f32 / n as f32 * 2.0 * PI;
        m.colored_vertex(c + vec2(a.cos(), a.sin()) * r, Color32::TRANSPARENT);
    }
    for i in 0..n {
        m.add_triangle(0, 1 + i as u32, 2 + i as u32);
    }
    p.add(Shape::mesh(m));
}

fn rounded_points(rect: Rect, r: f32) -> Vec<Pos2> {
    let r = r.min(rect.height() / 2.0).min(rect.width() / 2.0).max(0.0);
    let mut pts = Vec::new();
    let corners = [
        (pos2(rect.right() - r, rect.top() + r), -PI / 2.0),
        (pos2(rect.right() - r, rect.bottom() - r), 0.0),
        (pos2(rect.left() + r, rect.bottom() - r), PI / 2.0),
        (pos2(rect.left() + r, rect.top() + r), PI),
    ];
    let seg = if r < 1.0 { 1 } else { 7 };
    for (c, start) in corners {
        for i in 0..=seg {
            let a = start + i as f32 / seg as f32 * (PI / 2.0);
            pts.push(c + vec2(a.cos(), a.sin()) * r);
        }
    }
    pts
}

pub fn rounded_gradient(p: &Painter, rect: Rect, radius: f32, left: Color32, right: Color32) {
    if rect.width() < 1.0 || rect.height() < 1.0 {
        return;
    }
    let pts = rounded_points(rect, radius);
    let mut m = Mesh::default();
    m.colored_vertex(rect.center(), lerp_c(left, right, 0.5));
    for q in &pts {
        m.colored_vertex(*q, lerp_c(left, right, (q.x - rect.left()) / rect.width()));
    }
    let n = pts.len() as u32;
    for i in 0..n {
        m.add_triangle(0, 1 + i, 1 + (i + 1) % n);
    }
    p.add(Shape::mesh(m));
}

pub fn rounded_vgradient(p: &Painter, rect: Rect, radius: f32, top: Color32, bottom: Color32) {
    let pts = rounded_points(rect, radius);
    let mut m = Mesh::default();
    m.colored_vertex(rect.center(), lerp_c(top, bottom, 0.5));
    for q in &pts {
        m.colored_vertex(*q, lerp_c(top, bottom, (q.y - rect.top()) / rect.height()));
    }
    let n = pts.len() as u32;
    for i in 0..n {
        m.add_triangle(0, 1 + i, 1 + (i + 1) % n);
    }
    p.add(Shape::mesh(m));
}

// ---- components ---------------------------------------------------------

pub struct Btn {
    pub clicked: bool,
    pub response: Response,
}

/// Primary = solid accent. Otherwise a quiet outlined control.
pub fn button(ui: &mut Ui, ic: Option<Icon>, label: &str, size: Vec2, primary: bool, enabled: bool) -> Btn {
    let (rect, resp) = ui.allocate_exact_size(size, if enabled { Sense::click() } else { Sense::hover() });
    let id = resp.id;
    let hov = ui.ctx().animate_bool_with_time(id.with("h"), resp.hovered() && enabled, 0.14);
    let press = ui.ctx().animate_bool_with_time(id.with("p"), resp.is_pointer_button_down_on() && enabled, 0.06);
    let p = ui.painter();
    let r = rect.shrink(press * 1.0);
    let dim = if enabled { 1.0 } else { 0.38 };
    let fcol;
    if primary {
        let top = lerp_c(lerp_c(ACCENT, Color32::WHITE, 0.14), Color32::WHITE, hov * 0.10);
        let bot = lerp_c(ACCENT, Color32::WHITE, hov * 0.06);
        rounded_vgradient(p, r, R_CTRL, alpha(top, dim), alpha(bot, dim));
        p.rect_stroke(r, rr(R_CTRL), Stroke::new(1.0, Color32::from_white_alpha((34.0 * dim) as u8)), StrokeKind::Inside);
        fcol = alpha(Color32::WHITE, dim);
    } else {
        p.rect_filled(r, rr(R_CTRL), Color32::from_white_alpha(((8.0 + 8.0 * hov) * dim) as u8));
        p.rect_stroke(r, rr(R_CTRL), Stroke::new(1.0, Color32::from_white_alpha(((22.0 + 16.0 * hov) * dim) as u8)), StrokeKind::Inside);
        fcol = alpha(lerp_c(DIM, TEXT, 0.55 + 0.45 * hov), dim.max(0.5));
    }
    let tw = p.layout_no_wrap(label.to_string(), bold_font(13.5), fcol).size().x;
    let isz = 15.0;
    let total = tw + if ic.is_some() { isz + 8.0 } else { 0.0 };
    let mut x = r.center().x - total / 2.0;
    if let Some(i) = ic {
        icons::draw(p, i, pos2(x + isz / 2.0, r.center().y), isz, fcol);
        x += isz + 8.0;
    }
    p.text(pos2(x, r.center().y), Align2::LEFT_CENTER, label, bold_font(13.5), fcol);
    if enabled && resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    Btn { clicked: enabled && resp.clicked(), response: resp }
}

/// Progress bar. The shimmer only runs while work is happening.
pub fn progress_bar(ui: &mut Ui, width: f32, h: f32, frac: f32, active: bool, t: f64) {
    let (rect, _) = ui.allocate_exact_size(vec2(width, h), Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, rr(h / 2.0), Color32::from_white_alpha(14));
    let fw = (rect.width() * frac).max(if frac > 0.0 { h } else { 0.0 });
    if fw > 0.0 {
        let fr = Rect::from_min_size(rect.min, vec2(fw, h));
        rounded_gradient(p, fr, h / 2.0, CYAN, lerp_c(CYAN, ACCENT, (frac * 1.4).min(1.0)));
        if active {
            let pc = p.with_clip_rect(fr);
            let x = fr.left() + ((t as f32 * 0.5).rem_euclid(1.0) * (fr.width() + 120.0)) - 60.0;
            let mut m = Mesh::default();
            let w = Color32::from_white_alpha(46);
            m.colored_vertex(pos2(x - 30.0, fr.bottom()), Color32::TRANSPARENT);
            m.colored_vertex(pos2(x, fr.bottom()), w);
            m.colored_vertex(pos2(x + 30.0, fr.bottom()), Color32::TRANSPARENT);
            m.colored_vertex(pos2(x + 30.0 + h, fr.top()), Color32::TRANSPARENT);
            m.colored_vertex(pos2(x + h, fr.top()), w);
            m.colored_vertex(pos2(x - 30.0 + h, fr.top()), Color32::TRANSPARENT);
            m.add_triangle(0, 1, 4);
            m.add_triangle(0, 4, 5);
            m.add_triangle(1, 2, 3);
            m.add_triangle(1, 3, 4);
            pc.add(Shape::mesh(m));
        }
    }
}

/// Progress ring with rounded ends. The only element that glows, and only while active.
pub fn ring(p: &Painter, c: Pos2, radius: f32, thick: f32, frac: f32, active: bool, _t: f64) {
    p.circle_stroke(c, radius, Stroke::new(thick, Color32::from_white_alpha(13)));
    if frac <= 0.001 {
        return;
    }
    if active {
        glow(p, c, radius * 1.35, alpha(ACCENT, 0.10));
    }
    let start = -PI / 2.0;
    let dir = |a: f32| vec2(a.cos(), a.sin());
    let sweep = frac.min(1.0) * 2.0 * PI;
    let n = ((160.0 * frac).ceil() as usize).max(24);
    let mut m = Mesh::default();
    for i in 0..=n {
        let k = i as f32 / n as f32;
        let a = start + sweep * k;
        let col = accent(k * frac.min(1.0));
        m.colored_vertex(c + dir(a) * (radius - thick / 2.0), col);
        m.colored_vertex(c + dir(a) * (radius + thick / 2.0), col);
    }
    for i in 0..n as u32 {
        let b = i * 2;
        m.add_triangle(b, b + 1, b + 2);
        m.add_triangle(b + 1, b + 3, b + 2);
    }
    p.add(Shape::mesh(m));
    // round caps, so a small percentage reads as a clean rounded arc instead of a stub
    p.circle_filled(c + dir(start) * radius, thick / 2.0, accent(0.0));
    p.circle_filled(c + dir(start + sweep) * radius, thick / 2.0, accent(frac.min(1.0)));
}

/// Speedometer arc with needle. value in 0..=max.
pub fn speedo(p: &Painter, c: Pos2, r: f32, value: f32, max: f32, _t: f64) {
    let a0 = PI * 0.75;
    let span = PI * 1.5;
    let thick = r * 0.13;
    let pt = |a: f32, rad: f32| c + vec2(a.cos(), a.sin()) * rad;
    let pts: Vec<Pos2> = (0..=60).map(|i| pt(a0 + span * i as f32 / 60.0, r)).collect();
    p.add(Shape::line(pts, Stroke::new(thick, Color32::from_white_alpha(13))));
    let f = (value / max).clamp(0.0, 1.0);
    if f > 0.0 {
        let n = ((60.0 * f) as usize).max(2);
        let mut m = Mesh::default();
        for i in 0..=n {
            let k = i as f32 / n as f32;
            let a = a0 + span * f * k;
            let col = accent(k * f);
            m.colored_vertex(pt(a, r - thick / 2.0), col);
            m.colored_vertex(pt(a, r + thick / 2.0), col);
        }
        for i in 0..n as u32 {
            let b = i * 2;
            m.add_triangle(b, b + 1, b + 2);
            m.add_triangle(b + 1, b + 3, b + 2);
        }
        p.add(Shape::mesh(m));
    }
    for i in 0..=10 {
        let a = a0 + span * i as f32 / 10.0;
        let big = i % 5 == 0;
        p.line_segment(
            [pt(a, r - thick * 1.3), pt(a, r - thick * (if big { 2.3 } else { 1.9 }))],
            Stroke::new(if big { 1.6 } else { 1.0 }, Color32::from_white_alpha(if big { 80 } else { 36 })),
        );
    }
    let na = a0 + span * f;
    p.line_segment([c, pt(na, r - thick * 1.5)], Stroke::new(2.5, TEXT));
    p.circle_filled(c, r * 0.06, TEXT);
    p.circle_filled(c, r * 0.03, BG0);
}

pub struct Series<'a> {
    pub data: &'a [f32],
    pub color: Color32,
}

fn nice_ceil(v: f32) -> f32 {
    if v <= 0.0 {
        return 100.0;
    }
    let mag = 10f32.powf(v.log10().floor());
    for m in [1.0, 2.0, 2.5, 5.0, 10.0] {
        if v <= m * mag {
            return m * mag;
        }
    }
    10.0 * mag
}

/// Area/line chart with hairline grid. `min_top` keeps the scale from jittering on small values.
pub fn chart(ui: &mut Ui, size: Vec2, series: &[Series], min_top: f32, t: f64, live: bool) {
    let _ = t;
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let p = ui.painter();
    let left = 40.0;
    let plot = Rect::from_min_max(pos2(rect.left() + left, rect.top() + 6.0), pos2(rect.right() - 4.0, rect.bottom() - 6.0));
    let peak = series.iter().flat_map(|s| s.data.iter()).cloned().fold(0.0f32, f32::max).max(min_top);
    let top = nice_ceil(peak * 1.08);
    for i in 0..=4 {
        let f = i as f32 / 4.0;
        let y = plot.bottom() - plot.height() * f;
        p.line_segment([pos2(plot.left(), y), pos2(plot.right(), y)], Stroke::new(1.0, Color32::from_white_alpha(if i == 0 { 26 } else { 11 })));
        p.text(pos2(rect.left() + left - 8.0, y), Align2::RIGHT_CENTER, format!("{:.0}", top * f), FontId::proportional(10.0), MUTED);
    }
    let maxn = series.iter().map(|s| s.data.len()).max().unwrap_or(0);
    if maxn < 2 {
        p.text(plot.center(), Align2::CENTER_CENTER, "Waiting for data", FontId::proportional(12.0), MUTED);
        return;
    }
    let visible = maxn.max(60);
    for s in series {
        let n = s.data.len();
        if n < 2 {
            continue;
        }
        let xs = |i: usize| plot.right() - plot.width() * (n - 1 - i) as f32 / (visible - 1) as f32;
        let ys = |v: f32| plot.bottom() - plot.height() * (v / top).clamp(0.0, 1.0);
        let mut sm = Vec::with_capacity(n);
        let mut acc = s.data[0];
        for &v in s.data {
            acc += (v - acc) * 0.5;
            sm.push(acc);
        }
        let pts: Vec<Pos2> = sm.iter().enumerate().map(|(i, &v)| pos2(xs(i), ys(v))).collect();
        let mut m = Mesh::default();
        for q in &pts {
            m.colored_vertex(*q, alpha(s.color, 0.22));
            m.colored_vertex(pos2(q.x, plot.bottom()), Color32::TRANSPARENT);
        }
        for i in 0..(pts.len() as u32 - 1) {
            let b = i * 2;
            m.add_triangle(b, b + 1, b + 2);
            m.add_triangle(b + 1, b + 3, b + 2);
        }
        p.add(Shape::mesh(m));
        p.add(Shape::line(pts.clone(), Stroke::new(1.8, s.color)));
        if live {
            let last = *pts.last().unwrap();
            p.circle_filled(last, 4.5, alpha(s.color, 0.25));
            p.circle_filled(last, 2.5, Color32::WHITE);
        }
    }
}

/// Tiny trend line for KPI cards.
pub fn sparkline(ui: &mut Ui, size: Vec2, data: &[f32], max: f32, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let p = ui.painter();
    if data.len() < 2 {
        p.line_segment([rect.left_bottom(), rect.right_bottom()], Stroke::new(1.0, Color32::from_white_alpha(18)));
        return;
    }
    let n = data.len();
    let visible = n.max(60);
    let top = max.max(data.iter().cloned().fold(0.0, f32::max)).max(1e-3);
    let xs = |i: usize| rect.right() - rect.width() * (n - 1 - i) as f32 / (visible - 1) as f32;
    let pts: Vec<Pos2> = data.iter().enumerate().map(|(i, &v)| pos2(xs(i), rect.bottom() - 2.0 - (rect.height() - 4.0) * (v / top).clamp(0.0, 1.0))).collect();
    let mut m = Mesh::default();
    for q in &pts {
        m.colored_vertex(*q, alpha(color, 0.20));
        m.colored_vertex(pos2(q.x, rect.bottom()), Color32::TRANSPARENT);
    }
    for i in 0..(pts.len() as u32 - 1) {
        let b = i * 2;
        m.add_triangle(b, b + 1, b + 2);
        m.add_triangle(b + 1, b + 3, b + 2);
    }
    p.add(Shape::mesh(m));
    p.add(Shape::line(pts, Stroke::new(1.5, color)));
}

/// Matte card: solid surface, hairline border, no shadow. `active` only tints the border.
pub fn card<R>(ui: &mut Ui, active: f32, add: impl FnOnce(&mut Ui) -> R) -> R {
    egui::Frame::new()
        .fill(SURF)
        .stroke(Stroke::new(1.0, lerp_c(Color32::from_white_alpha(18), alpha(ACCENT, 0.55), active)))
        .corner_radius(rr(R_CARD))
        .inner_margin(egui::Margin::same(20))
        .show(ui, add)
        .inner
}

/// Status chip. Always marks a real state.
pub fn pill(p: &Painter, rect: Rect, label: &str, col: Color32, size: f32) {
    p.rect_filled(rect, rr(rect.height() / 2.0), alpha(col, 0.13));
    p.text(rect.center(), Align2::CENTER_CENTER, label, bold_font(size), col);
}

pub fn pill_size(ui: &Ui, label: &str, size: f32) -> Vec2 {
    let w = ui.fonts_mut(|f| f.layout_no_wrap(label.to_string(), bold_font(size), Color32::WHITE).size().x);
    vec2(w + 18.0, size + 9.0)
}

pub fn draw_pill(ui: &mut Ui, label: &str, col: Color32) {
    let s = pill_size(ui, label, 11.0);
    let (r, _) = ui.allocate_exact_size(s, Sense::hover());
    pill(ui.painter(), r, label, col, 11.0);
}
