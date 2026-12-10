//! Small drawings of gesture shapes.

use gtk::prelude::*;
use gtk::{DrawingArea, cairo};
use restroke::stroke::Stroke;

/// A drawing of `points` (normalised, roughly within [0, 1]) in `size` px.
pub fn thumbnail(points: Vec<(f64, f64)>, size: i32) -> DrawingArea {
    let area = DrawingArea::new();
    area.set_content_width(size);
    area.set_content_height(size);
    area.add_css_class("thumb");
    area.set_draw_func(move |area, cr, w, h| draw(area, cr, w, h, &points));
    area
}

pub fn stroke_points(s: &Stroke) -> Vec<(f64, f64)> {
    s.points().collect()
}

fn draw(area: &DrawingArea, cr: &cairo::Context, w: i32, h: i32, pts: &[(f64, f64)]) {
    if pts.len() < 2 {
        return;
    }
    let color = area.color();
    let (w, h) = (w as f64, h as f64);
    let margin = 0.15 * w.min(h);
    let side = w.min(h) - 2.0 * margin;
    // Strokes are centred around 0.5 with the larger extent = 1.
    let map = |(x, y): (f64, f64)| ((x - 0.5) * side + w / 2.0, (y - 0.5) * side + h / 2.0);

    cr.set_source_rgba(
        color.red() as f64,
        color.green() as f64,
        color.blue() as f64,
        0.85,
    );
    cr.set_line_width((w.min(h) / 18.0).max(1.5));
    cr.set_line_cap(cairo::LineCap::Round);
    cr.set_line_join(cairo::LineJoin::Round);
    let (x0, y0) = map(pts[0]);
    cr.move_to(x0, y0);
    for &p in &pts[1..] {
        let (x, y) = map(p);
        cr.line_to(x, y);
    }
    let _ = cr.stroke();

    // A dot where the stroke starts, so the direction is visible.
    cr.set_source_rgba(0.24, 0.68, 0.91, 1.0);
    cr.arc(x0, y0, (w.min(h) / 11.0).max(2.5), 0.0, std::f64::consts::TAU);
    let _ = cr.fill();
}
