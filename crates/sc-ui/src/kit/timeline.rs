//! The launch and capture timeline on one time axis: the launch latency and one bar per cell and
//! per net, the clock period, the capture latency and the bar from the required to the arrival
//! time. `geometry` is pure; `show` paints it with the series colours of the overlay style.

use egui::{Align2, Color32, Pos2, Rect, Sense, Stroke, Ui, Vec2};

use super::axis::{axis_x, ns, ns_short};
use super::{mono, tokens};
use crate::view_style::{OverlayStyle, alert_color};

/// The height of the part.
pub const HEIGHT: f32 = 76.0;
/// The space left of the axis for the row names, and right of it.
const LEFT: f32 = 58.0;
const RIGHT: f32 = 10.0;
/// The top of the launch bars and of the capture bars, and their height.
const LAUNCH_Y: f32 = 7.0;
const CAPTURE_Y: f32 = 29.0;
const BAR_H: f32 = 14.0;

/// What a launch bar is; the colour is the series of the same index in the overlay tokens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SegKind {
    /// The clock network latency.
    Latency,
    /// The delay of a cell.
    Cell,
    /// The delay of a net.
    Wire,
}

/// A bar on the time axis, in ps from the launch edge.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Seg {
    pub t0: f64,
    pub t1: f64,
    pub kind: SegKind,
    /// What the bar belongs to (the index of a point), for the caller.
    pub point: Option<usize>,
    /// The selected point is in this bar.
    pub sel: bool,
}

/// The timeline of a path.
#[derive(Clone, Debug, PartialEq)]
pub struct Timeline {
    /// The end of the axis in ps.
    pub tmax: f64,
    /// The launch bars in time order.
    pub launch: Vec<Seg>,
    /// The clock period: from the launch edge to the capture edge.
    pub period: Option<(f64, f64)>,
    /// The capture latency after the capture edge.
    pub capture_latency: Option<(f64, f64)>,
    /// The bar between the required and the arrival time.
    pub result: (f64, f64),
    pub required: f64,
    pub arrival: f64,
    pub slack: f64,
    /// The tick positions in ps.
    pub ticks: Vec<f64>,
}

/// Where the parts of a timeline lie in a rectangle.
#[derive(Clone, Debug, PartialEq)]
pub struct Geometry {
    pub left: f32,
    pub right: f32,
    pub launch: Vec<(Rect, Seg)>,
    pub period: Option<Rect>,
    pub capture_latency: Option<Rect>,
    pub result: Rect,
    /// The x of the required time.
    pub required_x: f32,
    /// The x and the time of each tick.
    pub ticks: Vec<(f32, f64)>,
}

/// Lays `tl` out in `rect`. A bar is at least 0.8 points wide so a short delay stays visible.
#[must_use]
pub fn geometry(tl: &Timeline, rect: Rect) -> Geometry {
    let (left, right) = (
        rect.left() + LEFT,
        (rect.right() - RIGHT).max(rect.left() + LEFT),
    );
    let x = |t: f64| axis_x(t, tl.tmax, left, right);
    let bar = |a: f64, b: f64, y: f32| {
        Rect::from_min_max(
            Pos2::new(x(a), rect.top() + y),
            Pos2::new(x(b).max(x(a) + 0.8), rect.top() + y + BAR_H),
        )
    };
    Geometry {
        left,
        right,
        launch: tl
            .launch
            .iter()
            .map(|s| (bar(s.t0, s.t1, LAUNCH_Y), *s))
            .collect(),
        period: tl.period.map(|(a, b)| bar(a, b, CAPTURE_Y)),
        capture_latency: tl.capture_latency.map(|(a, b)| bar(a, b, CAPTURE_Y)),
        result: bar(tl.result.0, tl.result.1, CAPTURE_Y),
        required_x: x(tl.required),
        ticks: tl.ticks.iter().map(|t| (x(*t), *t)).collect(),
    }
}

/// Paints the timeline in a row of the full width.
pub fn show(ui: &mut Ui, tl: &Timeline, style: &OverlayStyle) {
    let tok = tokens(ui.ctx());
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), HEIGHT), Sense::hover());
    let g = geometry(tl, rect);
    let p = ui.painter_at(rect);
    let font = egui::FontId::proportional(11.5);
    for (label, y) in [("Launch", 14.0), ("Capture", 36.0)] {
        p.text(
            Pos2::new(rect.left() + 10.0, rect.top() + y),
            Align2::LEFT_CENTER,
            label,
            font.clone(),
            tok.text,
        );
    }
    let colors = style.series.timing;
    for (i, (r, s)) in g.launch.iter().enumerate() {
        let color = match s.kind {
            SegKind::Latency => colors[0],
            SegKind::Cell if i % 2 == 0 => colors[1],
            SegKind::Cell => colors[1].gamma_multiply(0.75),
            SegKind::Wire => colors[2],
        };
        p.rect_filled(*r, 0.0, color);
        if s.sel {
            p.rect_stroke(
                r.expand(1.5),
                0.0,
                Stroke::new(1.5, style.selection),
                egui::StrokeKind::Outside,
            );
        }
    }
    if let Some(r) = g.period {
        p.rect_filled(r, 0.0, colors[0].gamma_multiply(0.55));
        p.text(
            r.left_center() + Vec2::new(6.0, 0.0),
            Align2::LEFT_CENTER,
            format!("Clock period {}", ns(tl.period.map_or(0.0, |(a, b)| b - a))),
            mono(10.5),
            tok.text,
        );
    }
    if let Some(r) = g.capture_latency {
        p.rect_filled(r, 0.0, colors[0]);
    }
    let failing = tl.slack < 0.0;
    let alert: Color32 = alert_color(ui.ctx());
    p.rect_filled(g.result, 0.0, if failing { alert } else { tok.text_dim });
    p.vline(
        g.required_x,
        rect.top() + 25.0..=rect.top() + 47.0,
        Stroke::new(1.5, tok.text),
    );
    for (x, t) in &g.ticks {
        p.vline(
            *x,
            rect.top() + 45.0..=rect.top() + 48.0,
            Stroke::new(1.0, tok.text_dim),
        );
        p.text(
            Pos2::new(*x, rect.top() + 57.0),
            Align2::CENTER_CENTER,
            ns_short(*t),
            mono(9.5),
            tok.text_dim,
        );
    }
    p.text(
        Pos2::new(g.right, rect.top() + 70.0),
        Align2::RIGHT_CENTER,
        format!(
            "required {} · arrival {} · slack {}",
            ns(tl.required),
            ns(tl.arrival),
            ns(tl.slack)
        ),
        mono(10.5),
        if failing { alert } else { tok.text },
    );
    ui.painter()
        .hline(rect.x_range(), rect.bottom(), Stroke::new(1.0, tok.divider));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Timeline {
        Timeline {
            tmax: 1000.0,
            launch: vec![
                Seg {
                    t0: 0.0,
                    t1: 100.0,
                    kind: SegKind::Latency,
                    point: None,
                    sel: false,
                },
                Seg {
                    t0: 100.0,
                    t1: 300.0,
                    kind: SegKind::Cell,
                    point: Some(0),
                    sel: true,
                },
                Seg {
                    t0: 300.0,
                    t1: 300.0,
                    kind: SegKind::Wire,
                    point: Some(1),
                    sel: false,
                },
            ],
            period: Some((0.0, 800.0)),
            capture_latency: Some((800.0, 850.0)),
            result: (600.0, 900.0),
            required: 900.0,
            arrival: 600.0,
            slack: 300.0,
            ticks: vec![0.0, 500.0, 1000.0],
        }
    }

    #[test]
    fn bars_lie_on_one_axis_between_the_margins() {
        let rect = Rect::from_min_size(Pos2::new(10.0, 20.0), Vec2::new(568.0, HEIGHT));
        let g = geometry(&sample(), rect);
        assert_eq!((g.left, g.right), (68.0, 568.0));
        // The axis is 500 points for 1000 ps: half a point a ps.
        assert_eq!(g.launch[0].0.min.x, 68.0);
        assert_eq!(g.launch[0].0.max.x, 118.0);
        assert_eq!(g.launch[1].0.min.x, 118.0);
        assert_eq!(g.launch[1].0.max.x, 218.0);
        // Launch bars on the top row, capture bars on the second, both 14 points high.
        assert_eq!((g.launch[0].0.min.y, g.launch[0].0.height()), (27.0, 14.0));
        assert_eq!(g.period.unwrap().min.y, 49.0);
        assert_eq!(g.period.unwrap().max.x, 468.0);
        assert_eq!(g.capture_latency.unwrap().min.x, 468.0);
        // The result bar spans arrival to required.
        assert_eq!((g.result.min.x, g.result.max.x), (368.0, 518.0));
        assert_eq!(g.required_x, 518.0);
        // A bar of no length keeps 0.8 points.
        assert!((g.launch[2].0.width() - 0.8).abs() < 1e-5);
        // Ticks at their times.
        assert_eq!(g.ticks, vec![(68.0, 0.0), (318.0, 500.0), (568.0, 1000.0)]);
        // Only the selected bar carries the flag.
        assert_eq!(g.launch.iter().filter(|(_, s)| s.sel).count(), 1);
    }

    #[test]
    fn a_narrow_row_does_not_turn_the_axis_around() {
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(30.0, HEIGHT));
        let g = geometry(&sample(), rect);
        assert!(g.right >= g.left);
        assert!(g.launch.iter().all(|(r, _)| r.width() >= 0.0));
    }
}
