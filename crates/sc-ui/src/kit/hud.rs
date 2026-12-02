//! Elements drawn over the canvas that tell how to read it.

use egui::{Align2, Color32, FontId, Painter, Pos2, Rect, Vec2};

use crate::view_style::arrival_color;

/// The room between the canvas edge and the HUD, in points.
pub const MARGIN: f32 = 12.0;
/// The room between two items of the HUD, in points.
pub const GAP: f32 = 8.0;

/// The layout of the HUD at the lower left of the canvas: the legends and the scale bar take
/// their place one after the other from the left, each at its full width, and an item that does
/// not fit the width of the canvas starts a new row above the last. The layers ask for their
/// place in the order they draw, so no item has a fixed offset and none covers another.
pub struct Flow {
    area: Rect,
    x: f32,
    bottom: f32,
    row: f32,
    placed: Vec<Rect>,
}

impl Flow {
    /// An empty HUD over the canvas `area`.
    #[must_use]
    pub fn new(area: Rect) -> Self {
        Self {
            area,
            x: area.left() + MARGIN,
            bottom: area.bottom() - MARGIN,
            row: 0.0,
            placed: Vec::new(),
        }
    }

    /// The place of the next item of `size`. It moves past the items already placed that it would
    /// cover (a legend at the right edge placed before it): to their right, or to a new row above.
    pub fn place(&mut self, size: Vec2) -> Rect {
        loop {
            let first = self.x <= self.area.left() + MARGIN;
            if !first && self.x + size.x > self.area.right() - MARGIN {
                self.new_row(None);
            }
            let r = Rect::from_min_size(Pos2::new(self.x, self.bottom - size.y), size);
            let hit = self
                .placed
                .iter()
                .find(|p| p.intersects(r.expand(GAP / 2.0)))
                .copied();
            match hit {
                Some(hit) if r.top() > self.area.top() => {
                    self.x = hit.right() + GAP;
                    if self.x + size.x > self.area.right() - MARGIN {
                        self.new_row(Some(hit));
                    }
                }
                _ => {
                    // Free, or no room left above: it goes here.
                    self.x += size.x + GAP;
                    self.row = self.row.max(size.y);
                    self.placed.push(r);
                    return r;
                }
            }
        }
    }

    /// Starts a row above the current one (and above `past`, the item that left no room).
    fn new_row(&mut self, past: Option<Rect>) {
        let mut bottom = self.bottom - self.row - GAP;
        if let Some(p) = past {
            bottom = bottom.min(p.top() - GAP);
        }
        // A row always moves up, so the search ends.
        self.bottom = bottom.min(self.bottom - 1.0);
        self.x = self.area.left() + MARGIN;
        self.row = 0.0;
    }

    /// The place of the next item of `size` at the right edge: at the bottom, or at the top when
    /// `top`. It moves along the edge past the items already placed that it would cover.
    pub fn place_right(&mut self, size: Vec2, top: bool) -> Rect {
        let x = self.area.right() - MARGIN - size.x;
        let mut y = if top {
            self.area.top() + MARGIN
        } else {
            self.area.bottom() - MARGIN - size.y
        };
        loop {
            let r = Rect::from_min_size(Pos2::new(x, y), size);
            let Some(hit) = self
                .placed
                .iter()
                .find(|p| p.intersects(r.expand(GAP / 2.0)))
            else {
                self.placed.push(r);
                return r;
            };
            y = if top {
                hit.bottom() + GAP
            } else {
                hit.top() - GAP - size.y
            };
            if y < self.area.top() || y + size.y > self.area.bottom() {
                // No room along the edge: it goes where the flow would put it.
                return self.place(size);
            }
        }
    }

    /// The places given so far, in order.
    #[must_use]
    pub fn placed(&self) -> &[Rect] {
        &self.placed
    }
}

/// The legend of a sequential scale: `name`, the value at the start, the ramp over the three
/// `stops`, the value at the end and `unit`, on a plate of `back` at its place in `flow`.
#[must_use]
#[allow(
    clippy::too_many_arguments,
    clippy::cast_precision_loss,
    clippy::similar_names,
    reason = "a legend is its texts, its scale and its inks; the ramp steps are small counts"
)]
pub fn scale_legend(
    painter: &Painter,
    flow: &mut Flow,
    name: &str,
    lo: &str,
    hi: &str,
    unit: &str,
    stops: &[Color32; 3],
    ink: Color32,
    dim: Color32,
    back: Color32,
    mid: Option<(&str, &[Color32; 3])>,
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
        + mid.map_or(0.0, |(m, _)| wid(m, &mono) + 6.0 + ramp_w + 6.0)
        + wid(hi, &mono)
        + 4.0
        + wid(unit, &small);
    let plate = flow.place(Vec2::new(total + 12.0, 22.0));
    let at = Pos2::new(plate.left() + 6.0, plate.center().y);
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
    if let Some((label, second)) = mid {
        // A second ramp after the labelled midpoint: a scale that turns there.
        text(label, &mono, ink, &mut x);
        x += 6.0;
        for i in 0..steps {
            let a = x + ramp_w * i as f32 / steps as f32;
            let b = x + ramp_w * (i + 1) as f32 / steps as f32;
            painter.rect_filled(
                Rect::from_min_max(Pos2::new(a, at.y - 4.0), Pos2::new(b, at.y + 4.0)),
                0.0,
                arrival_color(second, (i as f32 + 0.5) / steps as f32),
            );
        }
        x += ramp_w + 6.0;
    }
    text(hi, &mono, ink, &mut x);
    x += 4.0;
    text(unit, &small, dim, &mut x);
    plate
}

/// A plate of the HUD over the canvas at `at` (its top left), on the canvas colour `back` as the
/// legends are, holding `add`; the response of the plate (the pointer on it holds a card open).
pub fn plate<R>(
    ctx: &egui::Context,
    name: &'static str,
    at: Pos2,
    back: Color32,
    add: impl FnOnce(&mut egui::Ui) -> R,
) -> egui::InnerResponse<R> {
    #[expect(deprecated, reason = "Area identity must remain stable between frames")]
    let id = egui::Id::new(name);
    let tok = crate::kit::tokens(ctx);
    egui::Area::new(id)
        .fixed_pos(at)
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            egui::Frame::NONE
                .fill(back.gamma_multiply(0.92))
                .stroke(egui::Stroke::new(1.0, tok.divider))
                .corner_radius(4.0)
                .inner_margin(egui::Margin::symmetric(8, 4))
                .show(ui, add)
                .inner
        })
}

/// The length of a scale bar: the largest of 1, 2 and 5 times a power of ten (in µm) that is at
/// most `max_um`; at least 0.001 µm.
#[must_use]
pub fn nice_um(max_um: f64) -> f64 {
    if !max_um.is_finite() || max_um <= 0.001 {
        return 0.001;
    }
    let p = 10f64.powf(max_um.log10().floor());
    [5.0, 2.0, 1.0]
        .into_iter()
        .map(|m| m * p)
        .find(|v| *v <= max_um)
        .unwrap_or(p)
}

/// The text of a length in µm for a scale bar: `200 µm`, `5 µm`, `0.5 µm`.
#[must_use]
pub fn um_text(v: f64) -> String {
    let t = format!("{v:.3}");
    let t = t.trim_end_matches('0').trim_end_matches('.');
    format!("{t} µm")
}

/// The scale bar of the canvas: a bar of a round length in µm of at most `max_px` points, with
/// its end ticks and its length, on a plate of `back` at its place in `flow`. `points_per_um` is
/// the scale of the canvas.
#[must_use]
#[allow(clippy::cast_possible_truncation, reason = "points on screen")]
pub fn scale_bar(
    painter: &Painter,
    flow: &mut Flow,
    points_per_um: f64,
    max_px: f32,
    ink: Color32,
    back: Color32,
) -> Rect {
    let um = nice_um(f64::from(max_px) / points_per_um.max(1e-12));
    let len = (um * points_per_um) as f32;
    let text = um_text(um);
    let mono = crate::kit::mono(11.0);
    let tw = painter
        .layout_no_wrap(text.clone(), mono.clone(), ink)
        .size()
        .x;
    let plate = flow.place(Vec2::new(len + 8.0 + tw + 16.0, 22.0));
    let at = Pos2::new(plate.left() + 8.0, plate.center().y);
    painter.rect_filled(plate, 4.0, back.gamma_multiply(0.8));
    let stroke = egui::Stroke::new(1.0, ink);
    let (x0, x1) = (at.x, at.x + len);
    painter.line_segment([Pos2::new(x0, at.y), Pos2::new(x1, at.y)], stroke);
    for x in [x0, x1] {
        painter.line_segment([Pos2::new(x, at.y - 3.0), Pos2::new(x, at.y + 3.0)], stroke);
    }
    painter.text(
        Pos2::new(x1 + 8.0, at.y),
        Align2::LEFT_CENTER,
        text,
        mono,
        ink,
    );
    plate
}

#[cfg(test)]
mod tests {
    use super::*;

    /// All parts of the HUD on a narrow canvas: the hierarchy legend at the right edge first, then
    /// the clock tree legend, the scale bar and the rule check legend from the left. None covers
    /// another and all are inside the canvas.
    #[test]
    fn no_item_of_the_flow_covers_the_legend_at_the_right_edge() {
        for (w, h) in [(700.0_f32, 450.0_f32), (560.0, 400.0), (1100.0, 450.0)] {
            let area = Rect::from_min_size(Pos2::ZERO, Vec2::new(w, h));
            let mut flow = Flow::new(area);
            let _ = flow.place_right(Vec2::new(210.0, 150.0), false);
            for size in [
                Vec2::new(330.0, 22.0),
                Vec2::new(160.0, 26.0),
                Vec2::new(280.0, 40.0),
                Vec2::new(200.0, 22.0),
            ] {
                let _ = flow.place(size);
            }
            let placed = flow.placed();
            assert_eq!(placed.len(), 5);
            for (i, a) in placed.iter().enumerate() {
                assert!(area.contains_rect(*a), "{a:?} is outside {area:?}");
                for b in &placed[i + 1..] {
                    assert!(!a.intersects(*b), "{a:?} and {b:?} overlap at {w} x {h}");
                }
            }
        }
    }

    #[test]
    fn a_right_item_sits_at_the_edge_and_never_covers_an_item_of_the_flow() {
        let area = Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0));
        let mut flow = Flow::new(area);
        let left = flow.place(Vec2::new(300.0, 200.0));
        let bottom = flow.place_right(Vec2::new(300.0, 100.0), false);
        assert!((bottom.right() - (area.right() - MARGIN)).abs() < 1e-3);
        assert!((bottom.bottom() - (area.bottom() - MARGIN)).abs() < 1e-3);
        assert!(!bottom.intersects(left));
        let top = flow.place_right(Vec2::new(300.0, 100.0), true);
        assert!((top.top() - (area.top() + MARGIN)).abs() < 1e-3);
        // A narrow canvas where the flow's item reaches the right edge: the right item moves up
        // past it instead of covering it.
        let narrow = Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 600.0));
        let mut flow = Flow::new(narrow);
        let wide = flow.place(Vec2::new(300.0, 120.0));
        let r = flow.place_right(Vec2::new(300.0, 100.0), false);
        assert!(!r.intersects(wide), "{r:?} covers {wide:?}");
    }

    #[test]
    fn a_scale_bar_is_a_round_length_that_fits() {
        assert!((nice_um(70.0) - 50.0).abs() < 1e-9);
        assert!((nice_um(250.0) - 200.0).abs() < 1e-9);
        assert!((nice_um(9.9) - 5.0).abs() < 1e-9);
        assert!((nice_um(1.0) - 1.0).abs() < 1e-9);
        assert!((nice_um(0.3) - 0.2).abs() < 1e-9);
        assert!((nice_um(0.0) - 0.001).abs() < 1e-12);
        assert_eq!(um_text(200.0), "200 µm");
        assert_eq!(um_text(0.5), "0.5 µm");
        assert_eq!(um_text(5.0), "5 µm");
    }

    #[test]
    fn the_hud_flows_from_the_lower_left_and_stacks_a_row_that_does_not_fit() {
        let area = Rect::from_min_size(Pos2::ZERO, Vec2::new(500.0, 300.0));
        let mut flow = Flow::new(area);
        let first = flow.place(Vec2::new(200.0, 22.0));
        let second = flow.place(Vec2::new(200.0, 22.0));
        // The third does not fit the row: it starts a row above, at the left.
        let third = flow.place(Vec2::new(200.0, 22.0));
        assert_eq!(first.min, Pos2::new(MARGIN, 300.0 - MARGIN - 22.0));
        assert_eq!(second.min.x, first.max.x + GAP);
        assert_eq!(second.min.y, first.min.y);
        assert_eq!(third.min, Pos2::new(MARGIN, first.min.y - GAP - 22.0));
        // An item wider than the canvas still gets its full width, alone in its row.
        let wide = flow.place(Vec2::new(900.0, 22.0));
        assert!((wide.width() - 900.0).abs() < 1e-3);
        assert!(wide.max.y <= third.min.y - GAP + 1e-3);
        assert_eq!(flow.placed(), &[first, second, third, wide]);
        for (i, one) in flow.placed().iter().enumerate() {
            for other in &flow.placed()[i + 1..] {
                assert!(!one.intersects(*other), "{one:?} and {other:?} overlap");
            }
        }
    }
}
