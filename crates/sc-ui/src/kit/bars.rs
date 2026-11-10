//! The bar list: one row per item with a short label, a bar in the colour of the item and the
//! value in the data font (Properties: routed length by layer). A row that is off keeps its
//! place, dimmed.

use egui::{Align2, Color32, Pos2, Rect, Sense, Ui, Vec2};

use super::{mono, tokens};

/// The height of a row.
pub const BAR_ROW: f32 = 16.0;
/// The width of the label column.
pub const LABEL_WIDTH: f32 = 44.0;
/// The width of the value column.
pub const VALUE_WIDTH: f32 = 62.0;
/// The height of the bar.
const BAR_HEIGHT: f32 = 6.0;
/// The gap between the columns.
const GAP: f32 = 8.0;

/// One row of a bar list.
#[derive(Clone, Debug, PartialEq)]
pub struct BarRow {
    pub label: String,
    /// The value as text.
    pub value: String,
    /// The bar as a share of the track, 0 to 1.
    pub fraction: f32,
    /// The colour of the bar (a token of `view_style`, for a layer its colour).
    pub color: Color32,
    /// The row is dimmed.
    pub off: bool,
}

/// The share of `value` in `max`, clamped to 0 to 1; 0 when `max` is not positive.
#[must_use]
pub fn bar_fraction(value: i64, max: i64) -> f32 {
    if max <= 0 || value <= 0 {
        return 0.0;
    }
    #[allow(clippy::cast_precision_loss, reason = "a share of a bar")]
    let f = value as f64 / max as f64;
    #[allow(clippy::cast_possible_truncation, reason = "a share of a bar")]
    {
        f.clamp(0.0, 1.0) as f32
    }
}

/// The track and the filled part of a bar in a row of `row`: the track starts after the label
/// column and ends before the value column.
#[must_use]
pub fn bar_rects(row: Rect, fraction: f32) -> (Rect, Rect) {
    let x0 = row.left() + LABEL_WIDTH + GAP;
    let x1 = (row.right() - VALUE_WIDTH - GAP).max(x0);
    let y = row.center().y;
    let track = Rect::from_min_max(
        Pos2::new(x0, y - BAR_HEIGHT / 2.0),
        Pos2::new(x1, y + BAR_HEIGHT / 2.0),
    );
    let mut fill = track;
    fill.set_width((track.width() * fraction.clamp(0.0, 1.0)).max(0.0));
    (track, fill)
}

/// The bar of a profile cell in a cell of `cell`: from `a` to `b` as shares of the cell width
/// less a margin of 4 points on each side, 5 points high, at least 2 points wide.
#[must_use]
pub fn profile_rect(cell: Rect, a: f32, b: f32) -> Rect {
    let (l, w) = (cell.left() + 4.0, (cell.width() - 8.0).max(1.0));
    let (a, b) = (a.clamp(0.0, 1.0), b.clamp(0.0, 1.0));
    Rect::from_min_max(
        Pos2::new(l + a * w, cell.center().y - 2.5),
        Pos2::new((l + b * w).max(l + a * w + 2.0), cell.center().y + 2.5),
    )
}

/// Paints a profile bar in the cell being filled (a table cell): `a` to `b` are shares of the
/// cell width.
pub fn profile_bar(ui: &Ui, a: f32, b: f32, color: Color32) {
    ui.painter()
        .rect_filled(profile_rect(ui.max_rect(), a, b), 1.0, color);
}

/// Shows the rows one below the other; returns the rectangles of the rows.
pub fn bar_list(ui: &mut Ui, rows: &[BarRow]) -> Vec<Rect> {
    let t = tokens(ui.ctx());
    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        let (rect, _) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), BAR_ROW), Sense::hover());
        let ink = if r.off { t.text_dim } else { t.text };
        let (track, fill) = bar_rects(rect, r.fraction);
        let p = ui.painter();
        p.text(
            Pos2::new(rect.left(), rect.center().y),
            Align2::LEFT_CENTER,
            &r.label,
            mono(11.0),
            ink,
        );
        p.rect_filled(track, 1.0, t.divider);
        let color = if r.off {
            r.color.gamma_multiply(0.45)
        } else {
            r.color
        };
        p.rect_filled(fill, 1.0, color);
        p.text(
            Pos2::new(rect.right(), rect.center().y),
            Align2::RIGHT_CENTER,
            &r.value,
            mono(11.0),
            ink,
        );
        out.push(rect);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_fraction_scales_and_clamps() {
        assert!((bar_fraction(50, 200) - 0.25).abs() < 1e-6);
        assert!((bar_fraction(500, 200) - 1.0).abs() < 1e-6);
        assert!(bar_fraction(-3, 200).abs() < 1e-6);
        assert!(bar_fraction(3, 0).abs() < 1e-6);
    }

    #[test]
    fn the_fill_is_the_fraction_of_the_track_between_the_columns() {
        let row = Rect::from_min_size(Pos2::new(10.0, 0.0), Vec2::new(200.0, BAR_ROW));
        let (track, fill) = bar_rects(row, 0.5);
        assert!((track.left() - (10.0 + LABEL_WIDTH + GAP)).abs() < 1e-4);
        assert!((track.right() - (210.0 - VALUE_WIDTH - GAP)).abs() < 1e-4);
        assert!((fill.width() - track.width() / 2.0).abs() < 1e-4);
        assert!((track.height() - BAR_HEIGHT).abs() < 1e-4);
        // A row too narrow for both columns has an empty track, not a negative one.
        let narrow = Rect::from_min_size(Pos2::ZERO, Vec2::new(60.0, BAR_ROW));
        assert!(bar_rects(narrow, 1.0).0.width().abs() < 1e-4);
    }

    #[test]
    fn rows_stack_at_the_row_height() {
        let ctx = egui::Context::default();
        let mut rects = Vec::new();
        let rows: Vec<BarRow> = (0..3)
            .map(|i| BarRow {
                label: format!("met{i}"),
                value: "1.0".into(),
                fraction: 0.5,
                color: Color32::WHITE,
                off: i == 2,
            })
            .collect();
        let out = ctx.run_ui(egui::RawInput::default(), |ui| {
            rects = bar_list(ui, &rows);
        });
        out.drop_without_applying_deltas();
        assert_eq!(rects.len(), 3);
        assert!((rects[1].top() - rects[0].bottom()).abs() < 4.1);
        assert!((rects[0].height() - BAR_ROW).abs() < 1e-4);
    }
}

#[cfg(test)]
mod profile_tests {
    use super::*;

    #[test]
    fn a_profile_bar_is_a_share_of_the_cell_between_margins() {
        let cell = Rect::from_min_size(Pos2::new(100.0, 0.0), Vec2::new(108.0, 18.0));
        let r = profile_rect(cell, 0.4, 0.5);
        assert_eq!((r.min.x, r.max.x), (104.0 + 40.0, 104.0 + 50.0));
        assert_eq!((r.min.y, r.max.y), (6.5, 11.5));
        // A bar of no length keeps 2 points; shares outside 0 to 1 are cut.
        assert_eq!(profile_rect(cell, 0.5, 0.5).width(), 2.0);
        let all = profile_rect(cell, -1.0, 5.0);
        assert_eq!((all.min.x, all.max.x), (104.0, 204.0));
    }
}
