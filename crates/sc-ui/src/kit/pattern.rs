//! The pattern swatch: the fill the canvas draws for a layer, in miniature. The mock-up kit
//! (`SC.psw`) is the spec: a forward hatch for horizontal metals and a backward hatch for vertical
//! ones, heavier lines higher in the stack, an outline with an X for a cut, dots for a macro,
//! a box for an instance, a line for a row, solid for pins, crossed hatches for an obstruction and
//! an "A" for labels.

use egui::{Color32, CornerRadius, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2};

use super::tokens;

/// What a swatch shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pattern {
    /// Forward hatch: a horizontal metal.
    HatchForward,
    /// Backward hatch: a vertical metal.
    HatchBackward,
    /// Outline with an X: a cut layer.
    Cut,
    /// Dots: a macro.
    Dots,
    /// Dense dots: the fill option.
    Dense,
    /// Solid: a pin.
    Solid,
    /// A box with a faint fill: an instance.
    Cell,
    /// A line: a row.
    Row,
    /// Both hatches: an obstruction.
    Cross,
    /// The letter A: labels.
    Text,
}

/// The line spacing and width of a hatch by tier (0 fine, 1 normal, 2 heavy).
#[must_use]
pub fn hatch(tier: u8) -> (f32, f32) {
    [(3.0, 0.8), (4.0, 1.0), (5.0, 1.5)][usize::from(tier.min(2))]
}

/// The side of the swatch of a layer row, of a cut row and of a kind row.
pub const SIDE: f32 = 12.0;
pub const SIDE_CUT: f32 = 9.0;
pub const SIDE_KIND: f32 = 10.0;

/// The diagonal lines of a hatch over a `side` box at its top left `at`, as segments: forward goes
/// from the bottom left to the top right.
#[must_use]
pub fn hatch_lines(at: Pos2, side: f32, step: f32, forward: bool) -> Vec<[Pos2; 2]> {
    let mut out = Vec::new();
    let mut k = -side;
    while k < 2.0 * side {
        let (a, b) = if forward {
            (Pos2::new(k, side), Pos2::new(k + side, 0.0))
        } else {
            (Pos2::new(k, 0.0), Pos2::new(k + side, side))
        };
        out.push([at + a.to_vec2(), at + b.to_vec2()]);
        k += step;
    }
    out
}

/// Draws the swatch of `pattern` in `color` into `rect` (a square). `tier` is the weight of the
/// hatch lines.
pub fn paint(ui: &Ui, rect: Rect, pattern: Pattern, color: Color32, tier: u8) {
    let side = rect.width();
    let p = ui.painter().with_clip_rect(rect);
    let tok = tokens(ui.ctx());
    let outline = |p: &egui::Painter| {
        p.rect_stroke(
            rect.shrink(0.5),
            CornerRadius::ZERO,
            Stroke::new(1.0, color),
            StrokeKind::Inside,
        );
    };
    let back = |p: &egui::Painter, a: f32| {
        p.rect_filled(rect, CornerRadius::ZERO, color.gamma_multiply(a));
    };
    let dots = |p: &egui::Painter, step: f32, r: f32| {
        let mut y = step / 2.0;
        while y < side {
            let mut x = step / 2.0;
            while x < side {
                p.circle_filled(rect.min + Vec2::new(x, y), r, color);
                x += step;
            }
            y += step;
        }
    };
    match pattern {
        Pattern::HatchForward | Pattern::HatchBackward => {
            let (step, w) = hatch(tier);
            back(&p, 0.16);
            for l in hatch_lines(rect.min, side, step, pattern == Pattern::HatchForward) {
                p.line_segment(l, Stroke::new(w, color));
            }
            outline(&p);
        }
        Pattern::Dots => {
            back(&p, 0.1);
            dots(&p, 3.0, 0.7);
            outline(&p);
        }
        Pattern::Dense => {
            back(&p, 0.22);
            dots(&p, 2.0, 0.55);
            outline(&p);
        }
        Pattern::Cut => {
            p.rect_filled(rect, CornerRadius::ZERO, tok.panel);
            outline(&p);
            for l in super::controls::cross_lines(rect.shrink(0.5)) {
                p.line_segment(l, Stroke::new(1.0, color));
            }
        }
        Pattern::Solid => {
            p.rect_filled(rect, CornerRadius::ZERO, color);
        }
        Pattern::Cell => {
            back(&p, 0.16);
            outline(&p);
        }
        Pattern::Row => {
            p.line_segment(
                [rect.left_center(), rect.right_center()],
                Stroke::new(1.5, color),
            );
        }
        Pattern::Cross => {
            back(&p, 0.1);
            for forward in [true, false] {
                for l in hatch_lines(rect.min, side, 4.0, forward) {
                    p.line_segment(l, Stroke::new(0.8, color));
                }
            }
            outline(&p);
        }
        Pattern::Text => {
            // Weight 600 in the mock-up: the letter is drawn twice, half a point apart.
            for dx in [-0.25, 0.25] {
                p.text(
                    Pos2::new(rect.center().x + dx, rect.bottom() - 1.0),
                    egui::Align2::CENTER_BOTTOM,
                    "A",
                    egui::FontId::proportional(side - 1.0),
                    color,
                );
            }
        }
    }
}

/// Allocates a `side` square and draws the swatch in it.
pub fn swatch(ui: &mut Ui, side: f32, pattern: Pattern, color: Color32, tier: u8) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(side), Sense::hover());
    if ui.is_rect_visible(rect) {
        paint(ui, rect, pattern, color, tier);
    }
}
