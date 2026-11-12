//! Elements drawn over the canvas that tell how to read it.

use egui::{Align2, Color32, FontId, Painter, Pos2, Rect, Vec2};

use crate::view_style::arrival_color;

/// The legend of a sequential scale: `name`, the value at the start, the ramp over the three
/// `stops`, the value at the end and `unit`, at `at` (the left of its middle line), on a plate
/// of `back`.
#[must_use]
#[allow(
    clippy::too_many_arguments,
    clippy::cast_precision_loss,
    clippy::similar_names,
    reason = "a legend is its texts, its scale and its inks; the ramp steps are small counts"
)]
pub fn scale_legend(
    painter: &Painter,
    at: Pos2,
    name: &str,
    lo: &str,
    hi: &str,
    unit: &str,
    stops: &[Color32; 3],
    ink: Color32,
    dim: Color32,
    back: Color32,
) -> Rect {
    let small = FontId::proportional(11.0);
    let mono = crate::kit::mono(11.0);
    let ramp_w = 80.0;
    let wid = |s: &str, f: &FontId| {
        painter
            .layout_no_wrap(s.to_owned(), f.clone(), ink)
            .size()
            .x
    };
    let total = wid(name, &small)
        + 6.0
        + wid(lo, &mono)
        + 6.0
        + ramp_w
        + 6.0
        + wid(hi, &mono)
        + 4.0
        + wid(unit, &small);
    let plate = Rect::from_min_size(
        Pos2::new(at.x - 6.0, at.y - 11.0),
        Vec2::new(total + 12.0, 22.0),
    );
    painter.rect_filled(plate, 4.0, back.gamma_multiply(0.8));
    let mut x = at.x;
    let text = |s: &str, f: &FontId, c: Color32, x: &mut f32| {
        painter.text(Pos2::new(*x, at.y), Align2::LEFT_CENTER, s, f.clone(), c);
        *x += wid(s, f);
    };
    text(name, &small, dim, &mut x);
    x += 6.0;
    text(lo, &mono, ink, &mut x);
    x += 6.0;
    let steps = 20;
    for i in 0..steps {
        let a = x + ramp_w * i as f32 / steps as f32;
        let b = x + ramp_w * (i + 1) as f32 / steps as f32;
        painter.rect_filled(
            Rect::from_min_max(Pos2::new(a, at.y - 4.0), Pos2::new(b, at.y + 4.0)),
            0.0,
            arrival_color(stops, (i as f32 + 0.5) / steps as f32),
        );
    }
    x += ramp_w + 6.0;
    text(hi, &mono, ink, &mut x);
    x += 4.0;
    text(unit, &small, dim, &mut x);
    plate
}
