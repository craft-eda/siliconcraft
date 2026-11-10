//! A bar chart of counts per bin, as the slack histogram needs it: bars on a linear or a log
//! axis, a zero line, grid lines, a hit test per bin and the outline of the selected and the
//! hovered bin. The geometry is pure; `show` paints it with the tokens of the chrome and the
//! overlay style.

use egui::{Align2, Pos2, Rect, Sense, Stroke, Ui};

use super::axis::{nice_step, ns_short, tick_positions};
use super::{mono, tokens};
use crate::view_style::{OverlayStyle, alert_color};

/// The scale of the count axis.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Scale {
    #[default]
    Linear,
    /// `log10(1 + count)`: an empty bin is on the axis and a bin of one endpoint is visible.
    Log,
}

/// What the chart draws.
pub struct Chart<'a> {
    pub counts: &'a [u64],
    /// The lower edge of the first bin and the width of a bin, in ps.
    pub first: f64,
    pub width: f64,
    pub scale: Scale,
    pub selected: Option<usize>,
    /// The text beside the zero line.
    pub zero_label: &'a str,
    /// The bins that end at or below the line at 0 are failing; drawn in the alert colour.
    pub x_title: &'a str,
    pub y_title: &'a str,
}

/// What the chart reports.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Out {
    pub hovered: Option<usize>,
    pub clicked: Option<usize>,
}

const LEFT: f32 = 56.0;
const RIGHT: f32 = 12.0;
const TOP: f32 = 14.0;
const BOTTOM: f32 = 34.0;

/// The plot area inside `rect`.
#[must_use]
pub fn plot_rect(rect: Rect) -> Rect {
    Rect::from_min_max(
        Pos2::new(rect.left() + LEFT, rect.top() + TOP),
        Pos2::new(
            (rect.right() - RIGHT).max(rect.left() + LEFT),
            (rect.bottom() - BOTTOM).max(rect.top() + TOP),
        ),
    )
}

/// The bin under `x` on bars drawn from `left` to `right`, or none.
#[must_use]
pub fn bin_at(x: f32, left: f32, right: f32, bins: usize) -> Option<usize> {
    if bins == 0 || x < left || x >= right || right <= left {
        return None;
    }
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a bin number from a screen position"
    )]
    let i = ((x - left) / (right - left) * bins as f32) as usize;
    Some(i.min(bins - 1))
}

/// The height of a count as a share of the axis, 0 to 1.
#[must_use]
pub fn height_fraction(count: f64, top: f64, scale: Scale) -> f32 {
    if top <= 0.0 || count <= 0.0 || count.is_nan() {
        return 0.0;
    }
    let f = match scale {
        Scale::Linear => count / top,
        Scale::Log => (1.0 + count).log10() / (1.0 + top).log10(),
    };
    #[allow(clippy::cast_possible_truncation, reason = "a share of a height")]
    {
        f.clamp(0.0, 1.0) as f32
    }
}

/// The top of the count axis for the largest count: the next grid line (a multiple of the step
/// on a linear axis, the next power of ten on a log axis), and the grid lines.
#[must_use]
pub fn count_axis(max: u64, scale: Scale) -> (f64, Vec<f64>) {
    #[allow(clippy::cast_precision_loss, reason = "a count for an axis")]
    let max = max.max(1) as f64;
    match scale {
        Scale::Linear => {
            let step = nice_step(max, 4);
            let top = (max / step).ceil() * step;
            (top, tick_positions(top, step))
        }
        Scale::Log => {
            let mut ticks = vec![0.0];
            let mut v = 1.0;
            while v < max * 10.0 && ticks.len() < 24 {
                ticks.push(v);
                v *= 10.0;
            }
            // The top is the first power of ten above the largest count; the grid lines are
            // the powers below it.
            let top = ticks.last().copied().unwrap_or(1.0).max(1.0);
            (top, ticks)
        }
    }
}

/// The rectangle of the bar of bin `i`: a point gap on each side, from the base up.
#[must_use]
pub fn bar_rect(plot: Rect, i: usize, bins: usize, fraction: f32) -> Rect {
    #[allow(clippy::cast_precision_loss, reason = "a bin number")]
    let (w, x) = {
        let w = plot.width() / bins.max(1) as f32;
        (w, plot.left() + i as f32 * w)
    };
    let top = plot.bottom() - fraction.clamp(0.0, 1.0) * plot.height();
    Rect::from_min_max(
        Pos2::new(x + 1.0, top),
        Pos2::new((x + w - 1.0).max(x + 1.0), plot.bottom()),
    )
}

/// The x of the line at 0 ps when it lies inside the bins.
#[must_use]
pub fn zero_x(plot: Rect, first: f64, width: f64, bins: usize) -> Option<f32> {
    #[allow(clippy::cast_precision_loss, reason = "a bin count")]
    let hi = first + bins as f64 * width;
    if first < 0.0 && hi > 0.0 {
        #[allow(clippy::cast_possible_truncation, reason = "a screen position")]
        Some(plot.left() + (-first / (hi - first)) as f32 * plot.width())
    } else {
        None
    }
}

#[allow(
    clippy::many_single_char_names,
    clippy::too_many_lines,
    clippy::cast_precision_loss,
    reason = "one painter pass over the bins, the axes and the labels"
)]
/// Paints the chart over the free area and reports the hovered and the clicked bin.
pub fn show(ui: &mut Ui, c: &Chart<'_>, style: &OverlayStyle) -> Out {
    let tok = tokens(ui.ctx());
    let alert = alert_color(ui.ctx());
    let (rect, resp) = ui.allocate_exact_size(ui.available_size(), Sense::click());
    let plot = plot_rect(rect);
    let p = ui.painter_at(rect);
    let n = c.counts.len();
    let max = c.counts.iter().copied().max().unwrap_or(0);
    let (top, ticks) = count_axis(max, c.scale);
    for v in &ticks {
        let y = plot.bottom() - height_fraction(*v, top, c.scale) * plot.height();
        p.hline(plot.x_range(), y, Stroke::new(1.0, tok.divider));
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "a count label"
        )]
        let label = super::axis::group(*v as u64);
        p.text(
            Pos2::new(plot.left() - 8.0, y),
            Align2::RIGHT_CENTER,
            label,
            mono(10.0),
            tok.text_dim,
        );
    }
    let hover = resp
        .hover_pos()
        .and_then(|q| bin_at(q.x, plot.left(), plot.right(), n));
    #[allow(clippy::cast_precision_loss, reason = "counts and bins for display")]
    for (i, count) in c.counts.iter().enumerate() {
        let lo = c.first + i as f64 * c.width;
        let failing = lo + c.width <= 0.0;
        let sel = c.selected == Some(i);
        let r = bar_rect(plot, i, n, height_fraction(*count as f64, top, c.scale));
        let (fill, alpha) = if failing {
            (alert, if sel { 1.0 } else { 0.55 })
        } else {
            (tok.text_dim, 0.45)
        };
        p.rect_filled(r, 0.0, fill.gamma_multiply(alpha));
        if sel || hover == Some(i) {
            p.rect_stroke(
                r,
                0.0,
                Stroke::new(1.5, style.selection),
                egui::StrokeKind::Outside,
            );
        }
        if failing && *count > 0 {
            p.text(
                Pos2::new(r.center().x, r.top() - 4.0),
                Align2::CENTER_BOTTOM,
                count.to_string(),
                mono(10.0),
                alert,
            );
        }
    }
    let (lo, hi) = (c.first, c.first + n as f64 * c.width);
    let step = nice_step((hi - lo) / 1000.0, 10) * 1000.0;
    let mut v = (lo / step).ceil() * step;
    while v <= hi + 1e-9 {
        #[allow(clippy::cast_possible_truncation, reason = "a screen position")]
        let x = plot.left() + ((v - lo) / (hi - lo)) as f32 * plot.width();
        p.vline(
            x,
            plot.bottom()..=plot.bottom() + 4.0,
            Stroke::new(1.0, tok.text_dim),
        );
        p.text(
            Pos2::new(x, plot.bottom() + 14.0),
            Align2::CENTER_CENTER,
            ns_short(v),
            mono(10.0),
            tok.text_dim,
        );
        v += step;
    }
    if let Some(zx) = zero_x(plot, c.first, c.width, n) {
        p.vline(
            zx,
            plot.top()..=plot.bottom() + 4.0,
            Stroke::new(1.0, tok.text),
        );
        p.text(
            Pos2::new(zx + 5.0, plot.top() + 8.0),
            Align2::LEFT_CENTER,
            c.zero_label,
            mono(10.0),
            tok.text,
        );
    }
    p.text(
        Pos2::new(plot.right(), plot.bottom() + 28.0),
        Align2::RIGHT_CENTER,
        c.x_title,
        mono(10.0),
        tok.text_dim,
    );
    p.text(
        Pos2::new(plot.left(), plot.bottom() + 28.0),
        Align2::LEFT_CENTER,
        c.y_title,
        mono(10.0),
        tok.text_dim,
    );
    let clicked = if resp.clicked() {
        resp.interact_pointer_pos()
            .and_then(|q| bin_at(q.x, plot.left(), plot.right(), n))
    } else {
        None
    };
    Out {
        hovered: hover,
        clicked,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::cast_possible_truncation, reason = "test arithmetic")]
    use super::*;

    #[test]
    fn the_bin_under_the_pointer() {
        assert_eq!(bin_at(10.0, 10.0, 110.0, 10), Some(0));
        assert_eq!(bin_at(19.9, 10.0, 110.0, 10), Some(0));
        assert_eq!(bin_at(20.0, 10.0, 110.0, 10), Some(1));
        assert_eq!(bin_at(109.9, 10.0, 110.0, 10), Some(9));
        assert_eq!(bin_at(110.0, 10.0, 110.0, 10), None);
        assert_eq!(bin_at(5.0, 10.0, 110.0, 10), None);
        assert_eq!(bin_at(50.0, 10.0, 110.0, 0), None);
    }

    #[test]
    fn a_log_axis_shows_a_single_endpoint_next_to_thousands() {
        // 1 of 17 000: 0.0002 of the height on a linear axis, a fifth on a log axis.
        let lin = height_fraction(1.0, 17_000.0, Scale::Linear);
        let log = height_fraction(1.0, 17_000.0, Scale::Log);
        assert!(lin < 0.001, "{lin}");
        assert!((log - (2.0_f64.log10() / 17_001.0_f64.log10()) as f32).abs() < 1e-6);
        assert!(log > 0.07, "{log}");
        assert_eq!(height_fraction(0.0, 10.0, Scale::Log), 0.0);
        assert_eq!(height_fraction(10.0, 10.0, Scale::Log), 1.0);
        assert_eq!(height_fraction(10.0, 10.0, Scale::Linear), 1.0);
        assert_eq!(height_fraction(5.0, 0.0, Scale::Linear), 0.0);
        // Monotonic.
        let mut last = 0.0;
        for c in [1.0, 2.0, 10.0, 100.0, 1000.0] {
            let h = height_fraction(c, 1000.0, Scale::Log);
            assert!(h > last);
            last = h;
        }
    }

    #[test]
    fn the_count_axis_ends_on_a_grid_line() {
        let (top, ticks) = count_axis(1600, Scale::Linear);
        assert_eq!(top, 2000.0);
        assert_eq!(ticks, vec![0.0, 500.0, 1000.0, 1500.0, 2000.0]);
        let (top, ticks) = count_axis(17_205, Scale::Log);
        assert_eq!(top, 100_000.0);
        assert_eq!(
            ticks,
            vec![0.0, 1.0, 10.0, 100.0, 1000.0, 10_000.0, 100_000.0]
        );
        let (top, ticks) = count_axis(0, Scale::Linear);
        assert!(top >= 1.0 && ticks[0] == 0.0);
    }

    #[test]
    fn bars_sit_on_the_base_one_slot_each() {
        let plot = Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(100.0, 50.0));
        let r = bar_rect(plot, 1, 10, 0.5);
        assert_eq!((r.min.x, r.max.x), (11.0, 19.0));
        assert_eq!((r.min.y, r.max.y), (25.0, 50.0));
        assert_eq!(bar_rect(plot, 0, 10, 0.0).height(), 0.0);
        assert_eq!(bar_rect(plot, 0, 10, 3.0).min.y, 0.0);
    }

    #[test]
    fn the_zero_line_is_where_the_bins_cross_zero() {
        let plot = Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(80.0, 50.0));
        // Bins from -1500 ps, 250 ps wide, 8 of them: zero is after 6 of 8.
        assert_eq!(zero_x(plot, -1500.0, 250.0, 8), Some(60.0));
        assert_eq!(zero_x(plot, 0.0, 100.0, 8), None);
        assert_eq!(zero_x(plot, -800.0, 100.0, 8), None);
    }
}
