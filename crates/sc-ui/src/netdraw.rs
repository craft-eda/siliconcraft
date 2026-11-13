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

pub(crate) fn at(rect: Rect, c: &Connected, p: [i32; 2]) -> Pos2 {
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
    if !c.links.show_net {
        return;
    }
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
        let strength = if c.proj.tech_on.contains(&sh.layer) {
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

/// The most labels of connected ends drawn in one frame.
const MAX_LABELS: usize = 40;
/// The longest label text in characters; a longer name keeps its tail.
const LABEL_CHARS: usize = 24;
/// The width of a character of a label (the data font at 10 points) and the padding.
const CHAR_W: f32 = 6.0;
const PAD_W: f32 = 8.0;
/// The height of a label.
const LABEL_H: f32 = 14.0;

/// The last `max` characters of `name`, with an ellipsis in front when it was cut.
#[must_use]
pub fn short_name(name: &str, max: usize) -> String {
    let n = name.chars().count();
    if n <= max {
        return name.to_owned();
    }
    let tail: String = name.chars().skip(n - (max - 1)).collect();
    format!("\u{2026}{tail}")
}

/// The labels of `cands` (a place and a text, in order of priority) that are drawn: each must
/// lie inside `bounds` and clear every label drawn before it, and at most `limit` are kept.
/// Returns their indices in order.
#[must_use]
pub fn place_labels(cands: &[(Pos2, String)], bounds: Rect, limit: usize) -> Vec<usize> {
    let mut placed: Vec<Rect> = Vec::new();
    let mut out = Vec::new();
    for (i, (at, text)) in cands.iter().enumerate() {
        if out.len() >= limit {
            break;
        }
        #[allow(
            clippy::cast_precision_loss,
            reason = "a label has a few dozen characters"
        )]
        let w = text.chars().count() as f32 * CHAR_W + PAD_W;
        let r = Rect::from_min_size(*at, egui::vec2(w, LABEL_H));
        if !bounds.contains_rect(r) || placed.iter().any(|p| p.expand(1.0).intersects(r)) {
            continue;
        }
        placed.push(r);
        out.push(i);
    }
    out
}

/// Draws the labels that [`place_labels`] keeps; each in its own colour.
fn labels(ov: &Overlay, rect: Rect, cands: &[(Pos2, String, Option<egui::Color32>)]) {
    let plain: Vec<(Pos2, String)> = cands.iter().map(|(p, t, _)| (*p, t.clone())).collect();
    for i in place_labels(&plain, rect, MAX_LABELS) {
        let _ = ov.label(cands[i].0, &cands[i].1, cands[i].2);
    }
}

/// Over the cell outlines: pins, fly-lines, connected ends and the badges.
pub fn over(painter: &Painter, rect: Rect, c: &Connected, style: OverlayStyle) {
    let ov = Overlay::new(painter, style);
    let mut names: Vec<(Pos2, String, Option<egui::Color32>)> = Vec::new();
    if c.links.show_net
        && let Some(n) = &c.links.net
        && let Some(p) = &n.pins
    {
        // The driver first, so its label wins a collision.
        let mut order: Vec<&crate::netview::Pin> = p.pins.iter().collect();
        order.sort_by_key(|pin| pin.dir != Dir::Driver);
        for pin in order {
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
            if pin.dir == Dir::Driver {
                names.push((
                    pos + egui::vec2(4.0, -20.0),
                    short_name(&pin.owner_name, LABEL_CHARS),
                    None,
                ));
            }
        }
    }
    let mut badge_at = rect.left_bottom() + egui::vec2(10.0, -24.0);
    for text in [c.links.cut_text(), c.links.failure_text()]
        .into_iter()
        .flatten()
    {
        let w = ov.badge(badge_at, text, Some(style.alert));
        badge_at.x += w + 6.0;
    }
    if let Some(star) = c.links.star(c.proj.fly) {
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
    if let Some(plan) = c.links.instance_plan(c.proj.fly) {
        for l in &plan.lines {
            let color = ov.net_color(net_slot(l.net));
            ov.fly_line(at(rect, c, l.from), at(rect, c, l.to), Some(color));
        }
        for (net, pt, dir) in &plan.own {
            let color = ov.net_color(net_slot(*net));
            let kind = if *dir == Dir::Driver {
                PinKind::Driver
            } else {
                PinKind::Load
            };
            ov.pin(at(rect, c, *pt), kind, Some(color));
        }
        for e in &plan.ends {
            let color = ov.net_color(net_slot(e.net));
            let pos = at(rect, c, e.at);
            if !rect.expand(8.0).contains(pos) {
                continue;
            }
            // Outlined: a box round the pin of the end, in the colour of its net.
            ov.highlight(
                Rect::from_center_size(pos, egui::vec2(12.0, 12.0)),
                Some(color),
            );
            names.push((
                pos + egui::vec2(4.0, -20.0),
                short_name(&e.owner, LABEL_CHARS),
                Some(color),
            ));
        }
    }
    labels(&ov, rect, &names);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bounds() -> Rect {
        Rect::from_min_size(Pos2::ZERO, egui::vec2(400.0, 300.0))
    }

    #[test]
    fn a_long_name_keeps_its_tail() {
        assert_eq!(short_name("U388", 24), "U388");
        let s = short_name("i_cva6/ex_stage_i/i_lsu/i_load_unit/ldbuf_q_reg[1]", 24);
        assert!(
            s.starts_with('\u{2026}') && s.ends_with("ldbuf_q_reg[1]"),
            "{s}"
        );
        assert_eq!(s.chars().count(), 24);
    }

    #[test]
    fn labels_that_collide_or_leave_the_view_are_dropped() {
        let c = |x: f32, y: f32, t: &str| (Pos2::new(x, y), t.to_owned());
        let cands = [
            c(10.0, 100.0, "U1"),
            // Overlaps the first: dropped, the first has priority.
            c(14.0, 104.0, "U2"),
            // Clear of it.
            c(10.0, 130.0, "U3"),
            // Partly outside the view.
            c(390.0, 100.0, "U4"),
            c(-5.0, 100.0, "U5"),
        ];
        assert_eq!(place_labels(&cands, bounds(), 10), vec![0, 2]);
    }

    #[test]
    fn at_most_the_limit_of_labels_is_kept() {
        let cands: Vec<(Pos2, String)> = (0..20_u8)
            .map(|i| (Pos2::new(10.0, 10.0 + 16.0 * f32::from(i)), format!("U{i}")))
            .collect();
        assert_eq!(place_labels(&cands, bounds(), 5), vec![0, 1, 2, 3, 4]);
        assert_eq!(place_labels(&cands, bounds(), 100).len(), 18);
    }
}
