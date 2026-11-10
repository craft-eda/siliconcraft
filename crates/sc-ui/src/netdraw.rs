//! Draws the connectivity of the selection on the canvas from [`crate::netview`]: the dim, the
//! wiring of a net on every layer, its pins, fly-lines and badges. Colours come from the overlay
//! style only; the parts are those of the kit.

#![allow(
    clippy::cast_possible_truncation,
    reason = "screen points and DBU between f32 and f64 are far below the precision limits"
)]

use egui::{Painter, Pos2, Rect, Stroke, StrokeKind};

use crate::canvas::{rect_of, screen_point};
use crate::kit::overlay::{Overlay, PinKind};
use crate::model::Connected;
use crate::netview::{Dir, net_slot};
use crate::view_style::OverlayStyle;

/// How much of the canvas colour covers the tiles while a net is shown.
const DIM: f32 = 0.55;
/// The strength of a wire on a layer that is switched off.
const OFF_LAYER: f32 = 0.45;

/// The view as DBU `[x0, y0, x1, y1]` from two opposite corners in world coordinates.
#[must_use]
pub fn view_box(a: [f64; 2], b: [f64; 2]) -> [i32; 4] {
    let g = |v: f64| v.clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32;
    [
        g(a[0].min(b[0]).floor()),
        g(a[1].min(b[1]).floor()),
        g(a[0].max(b[0]).ceil()),
        g(a[1].max(b[1]).ceil()),
    ]
}

fn at(rect: Rect, c: &Connected, p: [i32; 2]) -> Pos2 {
    let s = screen_point(rect, &c.cam, [f64::from(p[0]), f64::from(p[1])]);
    Pos2::new(
        s[0].clamp(-1.0e7, 1.0e7) as f32,
        s[1].clamp(-1.0e7, 1.0e7) as f32,
    )
}

/// Under the cell outlines: the dim and the wiring of the selected net.
pub fn under(painter: &Painter, rect: Rect, c: &Connected, style: &OverlayStyle) {
    let Some(n) = &c.links.net else {
        return;
    };
    painter.rect_filled(rect, 0.0, style.back.gamma_multiply(DIM));
    let Some(s) = &n.shapes else {
        return;
    };
    for sh in &s.items {
        let Some(mut r) = rect_of(rect, &c.cam, sh.rect) else {
            continue;
        };
        if r.width() < 1.5 {
            r = Rect::from_center_size(r.center(), egui::vec2(1.5, r.height()));
        }
        if r.height() < 1.5 {
            r = Rect::from_center_size(r.center(), egui::vec2(r.width(), 1.5));
        }
        let strength = if c.tech_on.contains(&sh.layer) {
            1.0
        } else {
            OFF_LAYER
        };
        if sh.wire {
            painter.rect_filled(r, 0.0, style.highlight.gamma_multiply(strength));
        } else {
            painter.rect_stroke(
                r,
                0.0,
                Stroke::new(1.2, style.selection.gamma_multiply(strength)),
                StrokeKind::Inside,
            );
        }
    }
}

/// Over the cell outlines: pins, fly-lines and the badges.
pub fn over(painter: &Painter, rect: Rect, c: &Connected, style: OverlayStyle) {
    let ov = Overlay::new(painter, style);
    if let Some(n) = &c.links.net
        && let Some(p) = &n.pins
    {
        for pin in &p.pins {
            let Some(pt) = pin.point else {
                continue;
            };
            let pos = at(rect, c, pt);
            if !rect.expand(8.0).contains(pos) {
                continue;
            }
            let kind = if pin.dir == Dir::Driver {
                PinKind::Driver
            } else {
                PinKind::Load
            };
            ov.pin(pos, kind, None);
        }
    }
    let mut badge_at = rect.left_bottom() + egui::vec2(10.0, -24.0);
    if let Some(text) = c.links.cut_text() {
        let w = ov.badge(badge_at, text, Some(style.alert));
        badge_at.x += w + 6.0;
    }
    if let Some(star) = c.links.star() {
        let from = at(rect, c, star.from);
        for t in &star.to {
            ov.fly_line(from, at(rect, c, *t), None);
        }
        ov.pin(from, PinKind::Driver, None);
        if star.more > 0 {
            if let Some(b) = star.bbox {
                let a = at(rect, c, [b[0], b[1]]);
                let z = at(rect, c, [b[2], b[3]]);
                let r = Rect::from_two_pos(a, z).expand(6.0);
                ov.bbox(r, None);
                let _ = ov.badge(
                    Pos2::new(r.left(), r.top() - 18.0),
                    &format!("+{} more", star.more),
                    None,
                );
            } else {
                let _ = ov.badge(badge_at, &format!("+{} more", star.more), None);
            }
        }
    }
    if let Some(plan) = c.links.instance_plan() {
        for l in &plan.lines {
            let color = ov.net_color(net_slot(l.net));
            ov.fly_line(at(rect, c, l.from), at(rect, c, l.to), Some(color));
        }
    }
}
