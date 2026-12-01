//! Vector icon set, drawn with the egui painter (no font glyphs, no emoji).

use eframe::egui::{pos2, vec2, Color32, Painter, Pos2, Rect, Sense, Shape, Stroke, Ui};
use std::f32::consts::PI;

use crate::fx::rr;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Folder,
    File,
    Usb,
    Bolt,
    Gauge,
    Shield,
    Layers,
    Cube,
    Chart,
    Check,
    Cross,
    Play,
    Pause,
    Refresh,
    Gear,
    Info,
    Upload,
    Download,
    Clock,
    Cpu,
    Drive,
    Warn,
    Dot,
    Arrow,
    Sliders,
    Sparkle,
    External,
    Pulse,
    Ram,
}

pub fn draw(p: &Painter, ic: Icon, c: Pos2, s: f32, col: Color32) {
    let u = s / 2.0;
    let w = (s * 0.085).max(1.4);
    let st = Stroke::new(w, col);
    let pt = |x: f32, y: f32| c + vec2(x, y) * u;
    let poly = |v: &[(f32, f32)], close: bool| {
        let pts: Vec<Pos2> = v.iter().map(|&(x, y)| pt(x, y)).collect();
        if close {
            p.add(Shape::closed_line(pts, st));
        } else {
            p.add(Shape::line(pts, st));
        }
    };
    let line = |a: (f32, f32), b: (f32, f32)| {
        p.line_segment([pt(a.0, a.1), pt(b.0, b.1)], st);
    };
    let arc = |cx: f32, cy: f32, r: f32, a0: f32, a1: f32| {
        let n = 28;
        let pts: Vec<Pos2> = (0..=n)
            .map(|i| {
                let a = a0 + (a1 - a0) * i as f32 / n as f32;
                pt(cx + a.cos() * r, cy + a.sin() * r)
            })
            .collect();
        p.add(Shape::line(pts, st));
    };
    match ic {
        Icon::Folder => poly(&[(-0.95, -0.6), (-0.35, -0.6), (-0.1, -0.3), (0.95, -0.3), (0.95, 0.7), (-0.95, 0.7)], true),
        Icon::File => {
            poly(&[(-0.6, -0.95), (0.15, -0.95), (0.7, -0.4), (0.7, 0.95), (-0.6, 0.95)], true);
            poly(&[(0.15, -0.95), (0.15, -0.4), (0.7, -0.4)], false);
            line((-0.3, 0.15), (0.4, 0.15));
            line((-0.3, 0.55), (0.4, 0.55));
        }
        Icon::Usb => {
            p.rect_stroke(Rect::from_min_max(pt(-0.5, -0.1), pt(0.5, 0.95)), rr(u * 0.2), st, eframe::egui::StrokeKind::Middle);
            p.rect_stroke(Rect::from_min_max(pt(-0.3, -0.95), pt(0.3, -0.1)), rr(u * 0.08), st, eframe::egui::StrokeKind::Middle);
            p.circle_filled(pt(-0.1, -0.55), w * 0.55, col);
            p.circle_filled(pt(0.1, -0.55), w * 0.55, col);
            line((0.0, 0.2), (0.0, 0.7));
        }
        Icon::Bolt => poly(&[(0.2, -1.0), (-0.65, 0.2), (-0.05, 0.2), (-0.2, 1.0), (0.65, -0.2), (0.05, -0.2)], true),
        Icon::Gauge => {
            arc(0.0, 0.25, 0.9, PI * 0.85, PI * 2.15);
            line((0.0, 0.25), (0.5, -0.35));
            p.circle_filled(pt(0.0, 0.25), w * 0.9, col);
        }
        Icon::Shield => {
            poly(&[(0.0, -1.0), (0.85, -0.65), (0.85, 0.1), (0.0, 1.0), (-0.85, 0.1), (-0.85, -0.65)], true);
            poly(&[(-0.35, 0.05), (-0.05, 0.38), (0.4, -0.25)], false);
        }
        Icon::Layers => {
            poly(&[(0.0, -0.95), (0.95, -0.45), (0.0, 0.05), (-0.95, -0.45)], true);
            poly(&[(-0.95, 0.0), (0.0, 0.5), (0.95, 0.0)], false);
            poly(&[(-0.95, 0.45), (0.0, 0.95), (0.95, 0.45)], false);
        }
        Icon::Cube => {
            poly(&[(0.0, -1.0), (0.87, -0.5), (0.87, 0.5), (0.0, 1.0), (-0.87, 0.5), (-0.87, -0.5)], true);
            line((0.0, 0.0), (0.0, 1.0));
            line((0.0, 0.0), (0.87, -0.5));
            line((0.0, 0.0), (-0.87, -0.5));
        }
        Icon::Chart => {
            poly(&[(-0.9, -0.9), (-0.9, 0.9), (0.95, 0.9)], false);
            poly(&[(-0.6, 0.45), (-0.15, -0.1), (0.2, 0.2), (0.8, -0.6)], false);
        }
        Icon::Check => {
            let s2 = Stroke::new(w * 1.4, col);
            p.add(Shape::line(vec![pt(-0.75, 0.05), pt(-0.2, 0.62), pt(0.8, -0.55)], s2));
        }
        Icon::Cross => {
            line((-0.65, -0.65), (0.65, 0.65));
            line((-0.65, 0.65), (0.65, -0.65));
        }
        Icon::Play => {
            p.add(Shape::convex_polygon(vec![pt(-0.5, -0.8), pt(0.85, 0.0), pt(-0.5, 0.8)], col, Stroke::NONE));
        }
        Icon::Pause => {
            p.rect_filled(Rect::from_min_max(pt(-0.6, -0.75), pt(-0.15, 0.75)), rr(1.0), col);
            p.rect_filled(Rect::from_min_max(pt(0.15, -0.75), pt(0.6, 0.75)), rr(1.0), col);
        }
        Icon::Refresh => {
            arc(0.0, 0.0, 0.75, -PI * 0.15, PI * 1.35);
            poly(&[(0.55, -0.85), (0.8, -0.35), (0.25, -0.3)], false);
        }
        Icon::Gear => {
            p.circle_stroke(c, u * 0.5, st);
            for i in 0..8 {
                let a = i as f32 * PI / 4.0;
                let d = vec2(a.cos(), a.sin());
                p.line_segment([c + d * u * 0.72, c + d * u * 0.98], Stroke::new(w * 1.5, col));
            }
            p.circle_stroke(c, u * 0.78, Stroke::new(w * 0.9, col));
        }
        Icon::Info => {
            p.circle_stroke(c, u * 0.95, st);
            p.circle_filled(pt(0.0, -0.4), w * 0.7, col);
            line((0.0, -0.05), (0.0, 0.55));
        }
        Icon::Upload => {
            line((0.0, 0.45), (0.0, -0.9));
            poly(&[(-0.5, -0.4), (0.0, -0.9), (0.5, -0.4)], false);
            poly(&[(-0.85, 0.2), (-0.85, 0.9), (0.85, 0.9), (0.85, 0.2)], false);
        }
        Icon::Download => {
            line((0.0, -0.9), (0.0, 0.45));
            poly(&[(-0.5, 0.0), (0.0, 0.5), (0.5, 0.0)], false);
            poly(&[(-0.85, 0.2), (-0.85, 0.9), (0.85, 0.9), (0.85, 0.2)], false);
        }
        Icon::Clock => {
            p.circle_stroke(c, u * 0.95, st);
            poly(&[(0.0, -0.55), (0.0, 0.0), (0.4, 0.25)], false);
        }
        Icon::Cpu => {
            p.rect_stroke(Rect::from_min_max(pt(-0.55, -0.55), pt(0.55, 0.55)), rr(u * 0.12), st, eframe::egui::StrokeKind::Middle);
            for k in [-0.3f32, 0.3] {
                line((k, -0.55), (k, -0.95));
                line((k, 0.55), (k, 0.95));
                line((-0.55, k), (-0.95, k));
                line((0.55, k), (0.95, k));
            }
        }
        Icon::Drive => {
            p.rect_stroke(Rect::from_min_max(pt(-0.95, -0.55), pt(0.95, 0.55)), rr(u * 0.22), st, eframe::egui::StrokeKind::Middle);
            p.circle_filled(pt(0.6, 0.0), w * 0.75, col);
            line((-0.6, 0.0), (0.1, 0.0));
        }
        Icon::Warn => {
            poly(&[(0.0, -0.9), (0.95, 0.8), (-0.95, 0.8)], true);
            line((0.0, -0.3), (0.0, 0.25));
            p.circle_filled(pt(0.0, 0.55), w * 0.6, col);
        }
        Icon::Dot => {
            p.circle_filled(c, u * 0.3, col);
        }
        Icon::Arrow => {
            line((-0.8, 0.0), (0.8, 0.0));
            poly(&[(0.2, -0.6), (0.8, 0.0), (0.2, 0.6)], false);
        }
        Icon::Sliders => {
            for (y, k) in [(-0.6f32, -0.3f32), (0.0, 0.4), (0.6, -0.1)] {
                line((-0.9, y), (0.9, y));
                p.circle_filled(pt(k, y), w * 1.4, col);
            }
        }
        Icon::Sparkle => {
            poly(&[(0.0, -1.0), (0.22, -0.22), (1.0, 0.0), (0.22, 0.22), (0.0, 1.0), (-0.22, 0.22), (-1.0, 0.0), (-0.22, -0.22)], true);
        }
        Icon::Pulse => {
            poly(&[(-1.0, 0.1), (-0.5, 0.1), (-0.25, -0.8), (0.1, 0.8), (0.35, -0.2), (0.5, 0.1), (1.0, 0.1)], false);
        }
        Icon::Ram => {
            p.rect_stroke(Rect::from_min_max(pt(-0.95, -0.55), pt(0.95, 0.35)), rr(u * 0.1), st, eframe::egui::StrokeKind::Middle);
            for k in [-0.55f32, -0.18, 0.18, 0.55] {
                line((k, 0.35), (k, 0.8));
            }
            line((-0.6, -0.15), (0.6, -0.15));
        }
        Icon::External => {
            poly(&[(0.2, -0.85), (0.85, -0.85), (0.85, -0.2)], false);
            line((0.85, -0.85), (0.0, 0.0));
            poly(&[(-0.2, -0.65), (-0.85, -0.65), (-0.85, 0.85), (0.65, 0.85), (0.65, 0.2)], false);
        }
    }
}

/// Allocate a square and draw an icon inline in the current layout.
pub fn icon(ui: &mut Ui, ic: Icon, size: f32, col: Color32) {
    let (r, _) = ui.allocate_exact_size(vec2(size + 2.0, size + 2.0), Sense::hover());
    draw(ui.painter(), ic, r.center(), size, col);
}

pub fn pos(x: f32, y: f32) -> Pos2 {
    pos2(x, y)
}
