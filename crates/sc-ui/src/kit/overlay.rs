//! Canvas overlay primitives: the same look in every view. Each takes the one style of
//! `view_style::OverlayStyle` (highlight, selection, alert, text, canvas and the series colours)
//! and a colour only from that style. All coordinates are screen points. Overlays are not
//! animated: they appear at once with their selection.
//!
//! There is no wire, via or note primitive: they draw the geometry of a net (its wire segments,
//! vias and annotations), which comes with net geometry (#1235).

use egui::{Color32, FontId, Painter, Pos2, Rect, Shape, Stroke, StrokeKind, Vec2};

use crate::view_style::OverlayStyle;

pub mod heat;

/// The gap between the end of a fly-line and the pin it points at.
pub const FLY_STOP: f32 = 5.0;
/// The length of the arrow head of a fly-line.
const ARROW: f32 = 6.5;
/// The spacing of the direction chevrons along a path.
pub const CHEVRON_EVERY: f32 = 46.0;
/// The half size of a chevron.
const CHEVRON: f32 = 3.6;
/// The smallest side of a marker box: a smaller violation is still seen.
pub const MARKER_MIN: f32 = 10.0;
/// At most this many chevrons per path.
const MAX_CHEVRONS: usize = 4096;

/// The direction of a pin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PinKind {
    /// Filled diamond.
    Driver,
    /// Hollow square.
    Load,
}

/// The shapes of a clock tree node.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NodeKind {
    Buffer,
    Inverter,
    /// A clock gate (outline).
    Gate,
    Source,
}

/// A chevron: where it is and the direction it points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Chevron {
    pub at: Pos2,
    /// The unit direction of the path there.
    pub dir: Vec2,
}

/// The end of a fly-line from `a` to `b`, `stop` points short of `b`; `a` itself when the line
/// is shorter than that or has no length.
#[must_use]
pub fn fly_end(a: Pos2, b: Pos2, stop: f32) -> Pos2 {
    let d = b - a;
    let len = d.length();
    if len.is_nan() || stop.is_nan() || len <= stop || !len.is_finite() {
        return a;
    }
    a + d * (1.0 - stop / len)
}

/// The three corners of an arrow head with its tip at `tip`, pointing along `dir` (a unit
/// vector).
#[must_use]
pub fn arrow_head(tip: Pos2, dir: Vec2) -> [Pos2; 3] {
    let n = Vec2::new(-dir.y, dir.x);
    let back = tip - dir * ARROW;
    [tip, back + n * (ARROW * 0.5), back - n * (ARROW * 0.5)]
}

/// The chevrons along a polyline: the first `every / 2` from the start, then one every `every`
/// along the whole line, carried over its corners. Nothing for a spacing that is not a positive
/// number; at most 4096.
#[must_use]
pub fn chevrons(points: &[Pos2], every: f32) -> Vec<Chevron> {
    let mut out = Vec::new();
    if every.is_nan() || every <= 0.0 || !every.is_finite() {
        return out;
    }
    let mut next = every * 0.5;
    for w in points.windows(2) {
        let d = w[1] - w[0];
        let len = d.length();
        if len.is_nan() || len <= 1.0 || !len.is_finite() {
            continue;
        }
        let dir = d / len;
        while next < len {
            if out.len() >= MAX_CHEVRONS {
                return out;
            }
            out.push(Chevron {
                at: w[0] + dir * next,
                dir,
            });
            next += every;
        }
        next -= len;
    }
    out
}

/// The three points of a chevron `>` pointing along its direction.
#[must_use]
pub fn chevron_points(c: Chevron) -> [Pos2; 3] {
    let (u, n) = (c.dir, Vec2::new(-c.dir.y, c.dir.x));
    [
        c.at - u * CHEVRON + n * CHEVRON,
        c.at,
        c.at - u * CHEVRON - n * CHEVRON,
    ]
}

/// A marker box grown about its centre to at least [`MARKER_MIN`] on each side.
#[must_use]
pub fn marker_rect(r: Rect) -> Rect {
    Rect::from_center_size(
        r.center(),
        Vec2::new(r.width().max(MARKER_MIN), r.height().max(MARKER_MIN)),
    )
}

/// The corner of a tree edge: from `a` along x to `b.x`, then along y to `b`.
#[must_use]
pub fn elbow(a: Pos2, b: Pos2) -> [Pos2; 3] {
    [a, Pos2::new(b.x, a.y), b]
}

/// The drawing context of the overlay primitives.
pub struct Overlay<'a> {
    painter: &'a Painter,
    style: OverlayStyle,
}

impl<'a> Overlay<'a> {
    #[must_use]
    pub fn new(painter: &'a Painter, style: OverlayStyle) -> Self {
        Self { painter, style }
    }

    /// The colour of net number `i` (the palette repeats).
    #[must_use]
    pub fn net_color(&self, i: usize) -> Color32 {
        self.style.series.nets[i % self.style.series.nets.len()]
    }

    /// A rectangle in the highlight colour: the cells of a net or a path.
    pub fn highlight(&self, r: Rect, color: Option<Color32>) {
        self.painter.rect_stroke(
            r.shrink2(Vec2::new(0.4, 0.5)),
            0.0,
            Stroke::new(1.4, color.unwrap_or(self.style.highlight)),
            StrokeKind::Inside,
        );
    }

    /// The picked object: a white (dark theme) or black frame, `pad` points outside `r`.
    pub fn selection(&self, r: Rect, pad: f32) {
        self.painter.rect_stroke(
            r.expand(pad),
            0.0,
            Stroke::new(1.8, self.style.selection),
            StrokeKind::Inside,
        );
    }

    /// A fly-line from a driver to a load, ending [`FLY_STOP`] points short of the load with an
    /// arrow head.
    pub fn fly_line(&self, a: Pos2, b: Pos2, color: Option<Color32>) {
        let color = color.unwrap_or(self.style.highlight);
        let end = fly_end(a, b, FLY_STOP);
        self.painter.line_segment([a, end], Stroke::new(1.2, color));
        let d = end - a;
        if d.length() > 0.5 {
            self.painter.add(Shape::convex_polygon(
                arrow_head(end, d.normalized()).to_vec(),
                color,
                Stroke::NONE,
            ));
        }
    }

    /// A pin: the driver is a filled diamond, a load a hollow square, both with a halo of the
    /// canvas colour.
    pub fn pin(&self, p: Pos2, kind: PinKind, color: Option<Color32>) {
        let color = color.unwrap_or(self.style.highlight);
        match kind {
            PinKind::Driver => {
                let r = 4.5 * std::f32::consts::SQRT_2;
                self.painter.add(Shape::convex_polygon(
                    vec![
                        p + Vec2::new(0.0, -r),
                        p + Vec2::new(r, 0.0),
                        p + Vec2::new(0.0, r),
                        p + Vec2::new(-r, 0.0),
                    ],
                    color,
                    Stroke::new(1.2, self.style.back),
                ));
            }
            PinKind::Load => {
                self.painter.rect(
                    Rect::from_center_size(p, Vec2::splat(7.0)),
                    0.0,
                    self.style.back,
                    Stroke::new(1.5, color),
                    StrokeKind::Inside,
                );
            }
        }
    }

    /// A path with a chevron every `every` points, pointing from the first point to the last:
    /// a halo of the canvas colour under a line in the selection colour.
    pub fn path(&self, points: &[Pos2], every: f32) {
        if points.len() < 2 {
            return;
        }
        let halo = self.style.back.gamma_multiply(0.8);
        self.painter
            .add(Shape::line(points.to_vec(), Stroke::new(4.0, halo)));
        self.painter.add(Shape::line(
            points.to_vec(),
            Stroke::new(1.6, self.style.selection),
        ));
        for c in chevrons(points, every) {
            self.painter.add(Shape::line(
                chevron_points(c).to_vec(),
                Stroke::new(1.4, self.style.selection),
            ));
        }
    }

    /// A marker: a box of at least [`MARKER_MIN`] points with a cross and a faint fill, in the
    /// colour of its rule (alert by default). Returns the box drawn.
    #[must_use]
    pub fn marker(&self, r: Rect, color: Option<Color32>) -> Rect {
        let color = color.unwrap_or(self.style.alert);
        let m = marker_rect(r);
        self.painter.rect(
            m,
            0.0,
            color.gamma_multiply(0.14),
            Stroke::new(1.4, color),
            StrokeKind::Inside,
        );
        for l in super::controls::cross_lines(m) {
            self.painter.line_segment(l, Stroke::new(1.4, color));
        }
        m
    }

    /// Boxed data text with a border in the colour of its object; returns its width.
    #[must_use]
    pub fn label(&self, at: Pos2, text: &str, color: Option<Color32>) -> f32 {
        let color = color.unwrap_or(self.style.highlight);
        let g = self
            .painter
            .layout_no_wrap(text.to_owned(), super::mono(10.0), self.style.text);
        let w = g.size().x + 8.0;
        let r = Rect::from_min_size(at, Vec2::new(w, 14.0));
        self.painter.rect(
            r,
            2.0,
            self.style.back.gamma_multiply(0.85),
            Stroke::new(0.8, color),
            StrokeKind::Inside,
        );
        self.painter.galley(
            Pos2::new(at.x + 4.0, r.center().y - g.size().y / 2.0),
            g,
            self.style.text,
        );
        w
    }

    /// A count badge: a pill in `color` with bold text in the canvas colour; returns its width.
    #[must_use]
    pub fn badge(&self, at: Pos2, text: &str, color: Option<Color32>) -> f32 {
        let color = color.unwrap_or(self.style.highlight);
        let g = self.painter.layout_no_wrap(
            text.to_owned(),
            FontId::new(10.0, sc_craft_adapter::theme::semibold(10.0).family),
            self.style.back,
        );
        let w = g.size().x + 12.0;
        let r = Rect::from_min_size(at, Vec2::new(w, 14.0));
        self.painter.rect_filled(r, 7.0, color);
        self.painter.galley(
            Pos2::new(at.x + 6.0, r.center().y - g.size().y / 2.0),
            g,
            self.style.back,
        );
        w
    }

    /// Covers `r` with the canvas colour at `strength` (0 to 1): the rest of the layout fades
    /// while a net or a path is shown.
    pub fn dim(&self, r: Rect, strength: f32) {
        self.painter
            .rect_filled(r, 0.0, self.style.back.gamma_multiply(strength));
    }

    /// A dashed bounding box.
    pub fn bbox(&self, r: Rect, color: Option<Color32>) {
        let color = color.unwrap_or(self.style.highlight).gamma_multiply(0.8);
        let pts = [
            r.left_top(),
            r.right_top(),
            r.right_bottom(),
            r.left_bottom(),
            r.left_top(),
        ];
        self.painter
            .extend(Shape::dashed_line(&pts, Stroke::new(1.0, color), 6.0, 4.0));
    }

    /// A node of the clock tree: a buffer (triangle), an inverter (triangle and bubble), a clock
    /// gate (latch shape, outline) or the source (box), filled in `color`.
    pub fn tree_node(&self, kind: NodeKind, c: Pos2, color: Color32) {
        self.tree_node_styled(kind, c, color, false, 1.0);
    }

    /// [`Overlay::tree_node`] as an outline (`outline`: no fill, the colour on the line, as a gate
    /// always is) and at `opacity` (0 to 1): the early glyph of the Both view and the dimmed rest
    /// of the tree.
    pub fn tree_node_styled(
        &self,
        kind: NodeKind,
        c: Pos2,
        color: Color32,
        outline: bool,
        opacity: f32,
    ) {
        let outline = outline || kind == NodeKind::Gate;
        let color = color.gamma_multiply(opacity);
        let back = self.style.back.gamma_multiply(opacity);
        let fill = if outline { back } else { color };
        let stroke = Stroke::new(1.3, if outline { color } else { back });
        let tri = |bottom: f32| {
            vec![
                c + Vec2::new(-6.0, -6.0),
                c + Vec2::new(6.0, -6.0),
                c + Vec2::new(0.0, bottom),
            ]
        };
        match kind {
            NodeKind::Buffer => {
                self.painter
                    .add(Shape::convex_polygon(tri(4.0), fill, stroke));
            }
            NodeKind::Inverter => {
                self.painter
                    .add(Shape::convex_polygon(tri(3.0), fill, stroke));
                self.painter
                    .circle(c + Vec2::new(0.0, 5.0), 2.0, fill, stroke);
            }
            NodeKind::Gate => {
                let mut pts = vec![
                    c + Vec2::new(-6.0, -6.0),
                    c + Vec2::new(6.0, -6.0),
                    c + Vec2::new(6.0, -2.0),
                ];
                pts.extend(super::chip::arc_points(
                    c + Vec2::new(0.0, -2.0),
                    6.0,
                    0.0,
                    std::f32::consts::PI,
                    10,
                ));
                self.painter.add(Shape::convex_polygon(pts, fill, stroke));
                self.painter.line_segment(
                    [c + Vec2::new(-9.0, -2.0), c + Vec2::new(-6.0, -2.0)],
                    Stroke::new(1.3, color),
                );
            }
            NodeKind::Source => {
                self.painter.rect(
                    Rect::from_center_size(c, Vec2::new(12.0, 10.0)),
                    2.0,
                    fill,
                    stroke,
                    StrokeKind::Inside,
                );
            }
        }
    }

    /// A tree edge: an elbow in the colour of its arrival; `on` draws the selected one heavier.
    #[cfg(test)]
    pub(crate) fn tree_edge(&self, a: Pos2, b: Pos2, color: Color32, on: bool) {
        self.painter.add(Shape::line(
            elbow(a, b).to_vec(),
            Stroke::new(if on { 2.0 } else { 1.2 }, color),
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(x: f32, y: f32) -> Pos2 {
        Pos2::new(x, y)
    }

    #[test]
    fn chevrons_start_half_a_step_in_and_repeat_every_step() {
        let c = chevrons(&[p(0.0, 0.0), p(200.0, 0.0)], 46.0);
        let xs: Vec<f32> = c.iter().map(|c| c.at.x).collect();
        assert_eq!(xs, [23.0, 69.0, 115.0, 161.0]);
        assert!(c.iter().all(|c| c.dir == Vec2::new(1.0, 0.0)));
    }

    #[test]
    fn the_spacing_is_carried_over_a_corner() {
        // 50 along x, then down: marks at 23 and 69 along the whole line; 69 is 19 into the
        // second segment.
        let c = chevrons(&[p(0.0, 0.0), p(50.0, 0.0), p(50.0, 100.0)], 46.0);
        assert_eq!(c.len(), 3);
        assert_eq!(c[0].at, p(23.0, 0.0));
        assert!((c[1].at - p(50.0, 19.0)).length() < 1e-4, "{:?}", c[1]);
        assert_eq!(c[1].dir, Vec2::new(0.0, 1.0));
        assert!((c[2].at - p(50.0, 65.0)).length() < 1e-4);
        // The distance between neighbours along the path is the spacing.
        let along = (50.0 - c[0].at.x) + (c[1].at.y - 0.0);
        assert!((along - 46.0).abs() < 1e-4);
    }

    #[test]
    fn degenerate_paths_and_spacings_give_no_chevrons_and_never_loop() {
        assert_eq!(chevrons(&[], 46.0).len(), 0);
        assert_eq!(chevrons(&[p(0.0, 0.0)], 46.0).len(), 0);
        assert_eq!(chevrons(&[p(0.0, 0.0), p(0.2, 0.0)], 46.0).len(), 0);
        for every in [0.0, -3.0, f32::NAN, f32::INFINITY] {
            assert!(
                chevrons(&[p(0.0, 0.0), p(500.0, 0.0)], every).is_empty(),
                "{every}"
            );
        }
        // A tiny spacing is capped.
        assert_eq!(
            chevrons(&[p(0.0, 0.0), p(1.0e6, 0.0)], 0.01).len(),
            MAX_CHEVRONS
        );
    }

    #[test]
    fn a_chevron_points_along_the_path() {
        let c = Chevron {
            at: p(10.0, 10.0),
            dir: Vec2::new(1.0, 0.0),
        };
        let [a, tip, b] = chevron_points(c);
        assert_eq!(tip, p(10.0, 10.0));
        assert!(a.x < tip.x && b.x < tip.x, "the arms trail behind the tip");
        assert!(
            (a.y - 10.0 - (10.0 - b.y)).abs() < 1e-5,
            "symmetric about the path"
        );
    }

    #[test]
    fn a_fly_line_stops_short_of_its_load() {
        let e = fly_end(p(0.0, 0.0), p(30.0, 40.0), 5.0);
        assert!((e - p(27.0, 36.0)).length() < 1e-4);
        assert_eq!(fly_end(p(0.0, 0.0), p(3.0, 0.0), 5.0), p(0.0, 0.0));
        assert_eq!(fly_end(p(1.0, 1.0), p(1.0, 1.0), 5.0), p(1.0, 1.0));
        assert_eq!(fly_end(p(0.0, 0.0), p(f32::NAN, 0.0), 5.0), p(0.0, 0.0));
        let [tip, l, r] = arrow_head(p(10.0, 0.0), Vec2::new(1.0, 0.0));
        assert_eq!(tip, p(10.0, 0.0));
        assert!(l.x < 10.0 && r.x < 10.0 && (l.y + r.y).abs() < 1e-5);
    }

    #[test]
    fn a_marker_is_never_smaller_than_ten_points_and_keeps_its_centre() {
        let m = marker_rect(Rect::from_min_size(p(100.0, 50.0), Vec2::new(2.0, 4.0)));
        assert_eq!(m.size(), Vec2::splat(MARKER_MIN));
        assert_eq!(m.center(), p(101.0, 52.0));
        let big = Rect::from_min_size(p(0.0, 0.0), Vec2::new(24.0, 16.0));
        assert_eq!(marker_rect(big), big);
        let wide = marker_rect(Rect::from_min_size(p(0.0, 0.0), Vec2::new(30.0, 2.0)));
        assert_eq!(wide.size(), Vec2::new(30.0, MARKER_MIN));
    }

    #[test]
    fn a_tree_edge_goes_along_x_then_along_y() {
        assert_eq!(
            elbow(p(935.0, 50.0), p(950.0, 170.0)),
            [p(935.0, 50.0), p(950.0, 50.0), p(950.0, 170.0)]
        );
    }

    #[test]
    fn every_primitive_draws_something_with_the_style_of_the_context() {
        let ctx = egui::Context::default();
        let style = crate::view_style::overlay_style(&ctx);
        let out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 300.0))),
                ..Default::default()
            },
            |ui| {
                let o = Overlay::new(ui.painter(), style);
                let r = Rect::from_min_size(p(10.0, 10.0), Vec2::new(40.0, 16.0));
                o.highlight(r, None);
                o.selection(r, 2.0);
                o.fly_line(p(0.0, 0.0), p(100.0, 50.0), Some(o.net_color(7)));
                o.pin(p(5.0, 5.0), PinKind::Driver, None);
                o.pin(p(50.0, 5.0), PinKind::Load, None);
                o.path(
                    &[p(0.0, 100.0), p(100.0, 100.0), p(100.0, 200.0)],
                    CHEVRON_EVERY,
                );
                assert_eq!(
                    o.marker(Rect::from_min_size(p(0.0, 0.0), Vec2::splat(2.0)), None)
                        .size(),
                    Vec2::splat(10.0)
                );
                assert!(o.label(p(0.0, 0.0), "U2213 · X", None) > 40.0);
                assert!(o.badge(p(0.0, 20.0), "+412 more", None) > 40.0);
                o.bbox(r, None);
                for k in [
                    NodeKind::Buffer,
                    NodeKind::Inverter,
                    NodeKind::Gate,
                    NodeKind::Source,
                ] {
                    o.tree_node(k, p(200.0, 100.0), o.net_color(1));
                }
                o.tree_edge(p(210.0, 100.0), p(250.0, 160.0), o.net_color(2), true);
            },
        );
        let count: usize = out.shapes.iter().map(|s| shape_count(&s.shape)).sum();
        assert!(count > 25, "{count}");
        out.drop_without_applying_deltas();
    }

    fn shape_count(s: &Shape) -> usize {
        match s {
            Shape::Vec(v) => v.iter().map(shape_count).sum(),
            _ => 1,
        }
    }
}
