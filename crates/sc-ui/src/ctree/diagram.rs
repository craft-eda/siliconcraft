//! The clock tree timing diagram: time runs down, nodes sit at their arrival, sinks are ticks at
//! their own arrival, and the skew band spans the earliest to the latest sink. The histogram of
//! the sink arrivals shares the time axis at the right.
//!
//! The geometry (`Frame`: time and slot to pixels, fit, hit test) is pure and tested; `show`
//! paints it and takes the clicks. Colours come from the chrome tokens and the arrival scale of
//! `view_style`; the diagram holds no colour literal.

#![allow(
    clippy::many_single_char_names,
    clippy::similar_names,
    reason = "the geometry and the paint pass use the short names of the picture: f the frame, l the layout, n a node, a and b the two ends of a span"
)]

use egui::{Align2, Color32, FontId, Pos2, Rect, Sense, Shape, Stroke, Ui, Vec2};

use crate::kit::overlay::Overlay;
use crate::kit::{axis, tokens};
use crate::view_style::{OverlayStyle, arrival_color};

use super::layout::{self, LNode, Layout};
use super::wire::{Cut, CutNode, Edge, Hist, Side};
use super::{Camera, ClockTree, Mode};

/// The top margin of the axis, in points.
pub const TOP: f32 = 26.0;
/// The room left under the axis end, in points.
pub const BOTTOM: f32 = 62.0;
/// The room for the time labels at the left.
pub const LEFT: f32 = 44.0;
/// The width of the histogram strip.
pub const STRIP: f32 = 118.0;
/// How near the pointer must be to a glyph to pick it, in points.
pub const PICK: f32 = 11.0;
/// The width a collapsed slot needs for its second line of text (the buffers), in points.
pub const SECOND_LINE_PX: f32 = 62.0;
/// The opacity of the nodes outside the selected subtree.
pub const DIMMED: f32 = 0.2;
/// The opacity of a collapsed subtree's glyph and edge.
pub const COLLAPSED: f32 = 0.32;

/// The mapping of the diagram to the screen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    /// The area of the diagram.
    pub rect: Rect,
    /// The camera.
    pub lens: Camera,
}

impl Frame {
    /// The left end of the slots.
    #[must_use]
    pub fn x0(&self) -> f32 {
        self.rect.left() + LEFT
    }

    /// The right end of the slots (the left of the histogram strip).
    #[must_use]
    pub fn x1(&self) -> f32 {
        (self.rect.right() - STRIP - 12.0).max(self.x0() + 10.0)
    }

    /// The y of time `t` in ps.
    #[must_use]
    pub fn y(&self, t_ps: f64) -> f32 {
        #[allow(clippy::cast_possible_truncation, reason = "a screen position")]
        let ns = (t_ps / 1000.0) as f32;
        self.rect.top() + self.lens.y_off + ns * self.lens.y_scale
    }

    /// The time in ps at screen y.
    #[cfg(test)]
    #[must_use]
    #[cfg(test)]
    pub(crate) fn t_at(&self, y: f32) -> f64 {
        f64::from((y - self.rect.top() - self.lens.y_off) / self.lens.y_scale) * 1000.0
    }

    /// The x of a position in slots.
    #[must_use]
    pub fn x(&self, slot: f32) -> f32 {
        self.x0() + self.lens.x_off + slot * self.lens.x_scale
    }

    /// The camera that shows all of `l`: the time axis from its top to the bottom margin, the
    /// slots across the room between the labels and the strip.
    #[must_use]
    pub fn fit(rect: Rect, l: &Layout) -> Camera {
        let probe = Frame {
            rect,
            lens: Camera::default(),
        };
        #[allow(clippy::cast_possible_truncation, reason = "a screen size")]
        let ns = (l.t_end / 1000.0).max(1e-6) as f32;
        let h = (rect.height() - TOP - BOTTOM).max(40.0);
        let w = (probe.x1() - probe.x0() - 20.0).max(40.0);
        Camera {
            y_scale: h / ns,
            y_off: TOP,
            // Every slot is in the view after a fit: a slot too narrow for its labels gives them up
            // (a count alone, then none), and the tooltip has them.
            x_scale: (w / l.width.max(1.0)).max(1.0),
            x_off: 10.0,
            fit: false,
        }
    }

    /// The camera after a zoom by `factor` about the screen point `at`: the point under the
    /// pointer stays under it.
    #[must_use]
    pub fn zoomed(&self, factor: f32, at: Pos2) -> Camera {
        let f = factor.clamp(0.25, 4.0);
        let mut c = self.lens;
        let t_ns = (at.y - self.rect.top() - c.y_off) / c.y_scale;
        c.y_scale = (c.y_scale * f).clamp(10.0, 200_000.0);
        c.y_off = at.y - self.rect.top() - t_ns * c.y_scale;
        let slot = (at.x - self.x0() - c.x_off) / c.x_scale;
        c.x_scale = (c.x_scale * f).clamp(2.0, 4000.0);
        c.x_off = at.x - self.x0() - slot * c.x_scale;
        c.fit = false;
        c
    }

    /// The camera after a drag by `d` points.
    #[must_use]
    pub fn panned(&self, d: Vec2) -> Camera {
        let mut c = self.lens;
        c.x_off += d.x;
        c.y_off += d.y;
        c.fit = false;
        c
    }
}

/// What a click or a hover found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hit {
    /// A node.
    Node(u32),
    /// The slot of a node: a collapsed subtree or the sinks of a driver.
    Slot(u32),
}

/// The glyph positions of a node for the sides drawn: at the arrival of each side.
fn glyphs(f: &Frame, n: &LNode, mode: Mode) -> Vec<Pos2> {
    mode.sides()
        .iter()
        .filter_map(|s| n.at(*s))
        .map(|t| Pos2::new(f.x(n.x), f.y(t)))
        .collect()
}

/// The node or slot at `p`: the nearest glyph within [`PICK`] points; a slot when `p` is in the
/// box of a collapsed subtree or among the ticks of a driver.
#[must_use]
pub fn hit_test(f: &Frame, l: &Layout, mode: Mode, edge: Edge, p: Pos2) -> Option<Hit> {
    let mut best: Option<(f32, Hit)> = None;
    for n in &l.nodes {
        for g in glyphs(f, n, mode) {
            let d = g.distance(p);
            if d <= PICK && best.is_none_or(|b| d < b.0) {
                best = Some((d, Hit::Node(n.node)));
            }
        }
    }
    if best.is_some() {
        return best.map(|b| b.1);
    }
    for s in &l.slots {
        // The sinks of an open node are ticks only; the box of its subtree is not a target.
        if l.node(s.node).is_some_and(|n| n.state == "open") {
            continue;
        }
        let (a, b) = (f.x(s.x0), f.x(s.x1));
        let side = *mode.sides().last().unwrap_or(&Side::Late);
        let (lo, hi) = range_of(&s.agg, side, edge).unwrap_or((0.0, 0.0));
        let parent = l.node(s.node).and_then(|n| n.at(side)).unwrap_or(0.0);
        let rect = Rect::from_min_max(
            Pos2::new(a, f.y(parent.min(lo))),
            Pos2::new(b, f.y(hi) + 3.0),
        );
        if rect.contains(p) {
            return Some(Hit::Slot(s.node));
        }
    }
    None
}

/// The smallest and largest sink arrival of a subtree for `side` and `edge`.
#[must_use]
pub fn range_of(a: &super::wire::Agg, side: Side, edge: Edge) -> Option<(f64, f64)> {
    Some((a.min.get(side, edge)?, a.max.get(side, edge)?))
}

/// The position of the slot ticks of a driver: `k` ticks spread over 72% of the slot.
#[must_use]
pub fn tick_x(f: &Frame, x0: f32, x1: f32, i: usize, k: usize) -> f32 {
    let (a, b) = (f.x(x0), f.x(x1));
    let w = b - a;
    if k <= 1 {
        return f32::midpoint(a, b);
    }
    #[allow(clippy::cast_precision_loss, reason = "a tick index is small")]
    let u = i as f32 / (k - 1) as f32;
    a + w * 0.14 + u * w * 0.72
}

/// The path of a bus edge from a parent at `p` down to a child at `c`: down, across at a bus 9
/// points under the parent, down to the child.
#[must_use]
pub fn bus(p: Pos2, c: Pos2) -> [Pos2; 4] {
    let y = p.y + 9.0;
    [
        Pos2::new(p.x, p.y + 5.0),
        Pos2::new(p.x, y),
        Pos2::new(c.x, y),
        Pos2::new(c.x, c.y - 6.0),
    ]
}

/// What the diagram reports.
#[derive(Debug, Default)]
pub struct Output {
    /// A node (or a collapsed slot) was clicked: it opens or closes.
    pub toggle: Option<u32>,
    /// The user clicked: `picked` is the node under the click, none for an empty place.
    pub clicked: bool,
    /// The node under the click.
    pub picked: Option<u32>,
}

fn text(painter: &egui::Painter, at: Pos2, align: Align2, s: &str, size: f32, color: Color32) {
    painter.text(at, align, s, FontId::proportional(size), color);
}

/// `1 sink`, `2 sinks`: a count with its noun in the singular for one.
#[must_use]
pub fn plural(n: u64, noun: &str) -> String {
    if n == 1 {
        format!("1 {noun}")
    } else {
        format!("{} {noun}s", axis::group(n))
    }
}

/// A boxed label beside the glyph at `c`: right and above first, then right and below, then the
/// same on the left, so a label at the edge of the diagram still finds its place; none when
/// there is none.
fn boxed_label(
    ov: &Overlay<'_>,
    painter: &egui::Painter,
    placer: &mut Placer,
    c: Pos2,
    text: &str,
    color: Color32,
    gap: f32,
) {
    let w = painter
        .layout_no_wrap(text.to_owned(), crate::kit::mono(10.0), color)
        .size()
        .x
        + 8.0;
    for (dx, dy) in [
        (gap, -8.0),
        (gap, 8.0),
        (-gap.max(18.0) - w, -8.0),
        (-gap.max(18.0) - w, 8.0),
    ] {
        let at = c + Vec2::new(dx, dy);
        let r = Rect::from_min_size(at, Vec2::new(w, 14.0));
        if placer.free(r) {
            let _ = ov.label(at, text, Some(color));
            placer.take(r);
            return;
        }
    }
}

/// The lines of a slot: the sinks above the buffers, placed together.
struct Block {
    /// The middle of the slot.
    x: f32,
    /// The y of the last line when the block is above the bar, in points.
    above: f32,
    /// The y of the first line when the block is below the bar.
    below: f32,
    /// The lines, the first one on top, with their colours.
    lines: Vec<(String, Color32)>,
    /// The dashed box of the slot.
    own: Rect,
    /// The count of sinks alone, for a slot too narrow for its words.
    compact: String,
}

#[cfg(test)]
thread_local! {
    /// Why each attempt to place a label failed, for the message of a test that misses one.
    static DROPS: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// A text waiting for its place: where it belongs, and a box that becomes an obstacle once the
/// texts of its slot are placed.
struct Pending {
    at: Pos2,
    align: Align2,
    s: String,
    size: f32,
    color: Color32,
    /// The box of the slot the text is in: an obstacle for the others, not for this text.
    own: Option<Rect>,
    /// Where the text goes when its place is taken: under the bar of its slot.
    alt: Option<Pos2>,
}

/// Places labels so that none meets another or an obstacle (the boxes, glyphs and bands that are
/// drawn already): a label is drawn where its anchor puts it, or not at all. It is never moved
/// to somewhere else, because a label away from the thing it names is worse than none, and the
/// tooltip has what a dropped label said. A label that leaves the area (the diagram, not the
/// strip of the histogram) is dropped too, not squeezed against the edge.
struct Placer {
    taken: Vec<Rect>,
    area: Rect,
}

impl Placer {
    fn new(area: Rect) -> Placer {
        Placer {
            taken: Vec::new(),
            area,
        }
    }

    /// Marks a box that is drawn already: an obstacle for every label placed after it.
    fn take(&mut self, r: Rect) {
        self.taken.push(r);
    }

    fn free(&self, r: Rect) -> bool {
        self.free_except(r, None)
    }

    /// Whether `r` is inside the area and meets nothing taken but `own`.
    fn free_except(&self, r: Rect, own: Option<Rect>) -> bool {
        let free = self.area.contains_rect(r)
            && !self
                .taken
                .iter()
                .any(|t| Some(*t) != own && t.shrink(0.5).intersects(r));
        #[cfg(test)]
        if !free {
            let why = if self.area.contains_rect(r) {
                let t = self
                    .taken
                    .iter()
                    .find(|t| Some(**t) != own && t.shrink(0.5).intersects(r));
                format!("meets {t:?}")
            } else {
                format!("leaves the area {:?}", self.area)
            };
            DROPS.with(|d| d.borrow_mut().push(format!("{r:?} {why}")));
        }
        free
    }

    /// The lowest edge of what is taken: a label with a leader goes under all of it.
    fn floor(&self) -> f32 {
        self.taken
            .iter()
            .map(Rect::bottom)
            .fold(self.area.top(), f32::max)
    }

    /// Draws the lines of a block together or not at all: each line is `step` points under the
    /// one before, the first at `y`; every box must be free (inside `own` when `contain`), and
    /// the boxes of the block must not meet.
    #[allow(
        clippy::too_many_arguments,
        reason = "a block with its place, look and box"
    )]
    fn block(
        &mut self,
        painter: &egui::Painter,
        x: f32,
        y: f32,
        lines: &[(String, Color32)],
        own: Option<Rect>,
        contain: bool,
    ) -> bool {
        let galleys: Vec<_> = lines
            .iter()
            .map(|(s, c)| painter.layout_no_wrap(s.clone(), FontId::proportional(10.0), *c))
            .collect();
        let rects: Vec<Rect> = galleys
            .iter()
            .zip([0.0_f32, 1.0, 2.0, 3.0])
            .map(|(g, i)| Align2::CENTER_CENTER.anchor_size(Pos2::new(x, y + 14.0 * i), g.size()))
            .collect();
        let fits = rects.iter().all(|r| {
            self.free_except(*r, own)
                && (!contain || own.is_none_or(|b| b.expand(1.0).contains_rect(*r)))
        });
        if !fits {
            return false;
        }
        for ((g, c), r) in galleys.into_iter().zip(lines).zip(&rects) {
            painter.galley(r.min, g, c.1);
            self.taken.push(*r);
        }
        true
    }

    /// Draws `s` at `at` (aligned by `align`) when its box is free (inside `own`, which is no
    /// obstacle for it, when `contain`); false when it was dropped.
    #[allow(
        clippy::too_many_arguments,
        reason = "a text with its place, look and box"
    )]
    fn text_in(
        &mut self,
        painter: &egui::Painter,
        at: Pos2,
        align: Align2,
        s: &str,
        size: f32,
        color: Color32,
        own: Option<Rect>,
        contain: bool,
    ) -> bool {
        let galley = painter.layout_no_wrap(s.to_owned(), FontId::proportional(size), color);
        let r = align.anchor_size(at, galley.size());
        if !self.free_except(r, own)
            || (contain && own.is_some_and(|b| !b.expand(1.0).contains_rect(r)))
        {
            return false;
        }
        painter.galley(r.min, galley, color);
        self.taken.push(r);
        true
    }

    /// Draws `s` where it belongs whatever is there (the texts of the bands, fixed to the edges of
    /// their band) and keeps its box from the labels placed after it.
    fn fixed(
        &mut self,
        painter: &egui::Painter,
        at: Pos2,
        align: Align2,
        s: &str,
        size: f32,
        color: Color32,
    ) {
        let galley = painter.layout_no_wrap(s.to_owned(), FontId::proportional(size), color);
        let r = align.anchor_size(at, galley.size());
        painter.galley(r.min, galley, color);
        self.taken.push(r);
    }
}

fn dashed(painter: &egui::Painter, pts: &[Pos2], stroke: Stroke) {
    painter.extend(Shape::dashed_line(pts, stroke, 3.0, 2.0));
}

/// The scale of the arrival colours: 0 to the latest sink arrival of the tree (at least 1 ps).
fn scale_max(cut: &Cut, edge: Edge) -> f64 {
    cut.nodes
        .first()
        .and_then(|r| r.agg.max.get(Side::Late, edge))
        .unwrap_or(1.0)
        .max(1.0)
}

/// Paints the diagram of `ct` into `ui` and takes the clicks, drags and scrolls.
#[allow(
    clippy::too_many_lines,
    reason = "one paint pass in the order of the layers of the picture"
)]
pub fn show(ui: &mut Ui, ct: &mut ClockTree, style: &OverlayStyle) -> Output {
    let tok = tokens(ui.ctx());
    let size = ui.available_size_before_wrap().max(Vec2::new(200.0, 160.0));
    let (resp, painter) = ui.allocate_painter(size, Sense::click_and_drag());
    let rect = resp.rect;
    let mut out = Output::default();
    let (Some(cut), mode, edge) = (ct.cut.as_ref(), ct.mode, ct.edge) else {
        text(
            &painter,
            rect.center(),
            Align2::CENTER_CENTER,
            "No clock tree yet",
            12.0,
            tok.text_dim,
        );
        return out;
    };
    let l = layout::layout(cut, edge);
    // The fit follows the area and the cut until the user moves the camera, so the axis spans
    // the whole height, also after the panel was resized.
    #[allow(
        clippy::cast_possible_truncation,
        reason = "a key of screen sizes and ps"
    )]
    let key = [rect.width(), rect.height(), l.width, l.t_end as f32];
    #[allow(
        clippy::float_cmp,
        reason = "the same inputs give the same key, bit for bit"
    )]
    let moved = ct.fit_key != key;
    if ct.camera.fit || (ct.auto_fit && moved) {
        ct.camera = Frame::fit(rect, &l);
        ct.auto_fit = true;
        ct.fit_key = key;
    }
    let mut f = Frame {
        rect,
        lens: ct.camera,
    };
    // Zoom and pan.
    if resp.hovered() {
        let (scroll, zoom) = ui.input(|i| (i.smooth_scroll_delta.y, i.zoom_delta()));
        let factor = zoom * (scroll * 0.0025).exp();
        if (factor - 1.0).abs() > 1e-4
            && let Some(p) = resp.hover_pos()
        {
            ct.camera = f.zoomed(factor, p);
            ct.auto_fit = false;
            f.lens = ct.camera;
        }
    }
    if resp.dragged() {
        ct.camera = f.panned(resp.drag_delta());
        ct.auto_fit = false;
        f.lens = ct.camera;
    }
    let painter = painter.with_clip_rect(rect);
    let stops = style.series.arrival;
    let smax = scale_max(cut, edge);
    #[allow(clippy::cast_possible_truncation, reason = "a ratio for a colour")]
    let col = |t: f64| arrival_color(&stops, (t / smax) as f32);
    let late_c = stops[2];
    let (x0, x1) = (f.x0(), f.x1());
    // The time axis.
    let step = l.t_step;
    for t in axis::tick_positions(l.t_end, step) {
        let y = f.y(t);
        painter.line_segment(
            [Pos2::new(x0 - 6.0, y), Pos2::new(rect.right() - 12.0, y)],
            Stroke::new(1.0, tok.divider),
        );
        text(
            &painter,
            Pos2::new(x0 - 10.0, y),
            Align2::RIGHT_CENTER,
            &axis::ns_short(t),
            10.0,
            tok.text_dim,
        );
    }
    text(
        &painter,
        Pos2::new(x0 - 10.0, rect.top() + 14.0),
        Align2::RIGHT_CENTER,
        "ns",
        10.0,
        tok.text_dim,
    );
    // The diagram stops at its own right edge: the histogram strip is a region of its own, and
    // what pans past the edge is hidden there, not drawn over the bars.
    let strip_painter = painter.clone();
    let painter = painter.with_clip_rect(Rect::from_min_max(
        rect.min,
        Pos2::new(x1 + 6.0, rect.bottom()),
    ));
    let ov = Overlay::new(&painter, *style);
    let mut placer = Placer::new(Rect::from_min_max(
        Pos2::new(x0, rect.top() + 4.0),
        Pos2::new(x1, rect.bottom() - 4.0),
    ));
    // Bands.
    let root = cut.nodes.first();
    let hist = ct.detail.as_ref().and_then(|d| d.histogram.as_ref());
    // The skew is the timer's (the histogram of the report); until it arrives, or where it has no
    // value, no number is drawn: the GUI makes none up from the range of the aggregate.
    let skew_of = |side: Side| -> Option<f64> {
        hist.and_then(|h| match side {
            Side::Early => h.skew.early.get(edge),
            Side::Late => h.skew.late.get(edge),
        })
    };
    let target = ct
        .detail
        .as_ref()
        .and_then(|d| d.target_skew_ps)
        .filter(|t| *t > 0.0);
    if let Some(r) = root {
        if mode == Mode::Both {
            if let Some((lo, hi)) = range_of(&r.agg, Side::Early, edge) {
                let b = Rect::from_min_max(Pos2::new(x0, f.y(lo)), Pos2::new(x1, f.y(hi)));
                painter.rect_filled(b, 0.0, tok.text.gamma_multiply(0.04));
                dashed(
                    &painter,
                    &[
                        b.left_top(),
                        b.right_top(),
                        b.right_bottom(),
                        b.left_bottom(),
                        b.left_top(),
                    ],
                    Stroke::new(0.8, tok.text_dim),
                );
                if let Some(sk) = skew_of(Side::Early) {
                    placer.fixed(
                        &painter,
                        Pos2::new(x1 - 4.0, f.y(lo) - 4.0),
                        Align2::RIGHT_BOTTOM,
                        &format!("early skew {}", axis::ns(sk)),
                        10.0,
                        tok.text_dim,
                    );
                }
            }
            if let Some((lo, hi)) = range_of(&r.agg, Side::Late, edge) {
                let b = Rect::from_min_max(Pos2::new(x0, f.y(lo)), Pos2::new(x1, f.y(hi)));
                painter.rect_filled(b, 0.0, late_c.gamma_multiply(0.08));
                if let Some(sk) = skew_of(Side::Late) {
                    placer.fixed(
                        &painter,
                        Pos2::new(x1 - 4.0, f.y(hi) + 12.0),
                        Align2::RIGHT_CENTER,
                        &format!("late skew {}", axis::ns(sk)),
                        10.0,
                        late_c,
                    );
                }
            }
        } else {
            let side = mode.sides()[0];
            if let Some((lo, hi)) = range_of(&r.agg, side, edge) {
                let b = Rect::from_min_max(Pos2::new(x0, f.y(lo)), Pos2::new(x1, f.y(hi)));
                painter.rect_filled(b, 0.0, late_c.gamma_multiply(0.08));
                for y in [f.y(lo), f.y(hi)] {
                    painter.line_segment(
                        [Pos2::new(x0, y), Pos2::new(x1, y)],
                        Stroke::new(0.8, late_c.gamma_multiply(0.5)),
                    );
                }
                if let Some(t) = target {
                    let tb = Rect::from_min_max(
                        Pos2::new(x1 - 12.0, f.y(lo)),
                        Pos2::new(x1 - 7.0, f.y(lo + t)),
                    );
                    painter.rect_filled(tb, 0.0, tok.text.gamma_multiply(0.55));
                    placer.fixed(
                        &painter,
                        Pos2::new(x1 - 16.0, f.y(lo + t) + 11.0),
                        Align2::RIGHT_CENTER,
                        &format!("target {}", axis::ns(t)),
                        10.0,
                        tok.text,
                    );
                }
                if let Some(sk) = skew_of(side) {
                    placer.fixed(
                        &painter,
                        Pos2::new(x0 + 4.0, f.y(hi) + 13.0),
                        Align2::LEFT_CENTER,
                        &format!("skew {} ns", axis::ns(sk)),
                        10.5,
                        late_c,
                    );
                }
            }
        }
    }
    // The selected subtree.
    let inside: std::collections::HashSet<u32> = ct
        .sel
        .map(|s| layout::subtree(cut, s).into_iter().collect())
        .unwrap_or_default();
    let vis = |n: u32| -> f32 {
        if mode == Mode::Both || ct.sel.is_none() || inside.contains(&n) {
            1.0
        } else {
            DIMMED
        }
    };
    let key_side = if mode == Mode::Early {
        Side::Early
    } else {
        Side::Late
    };
    // Edges.
    for n in &l.nodes {
        let Some(pn) = n.parent.and_then(|p| l.node(p)) else {
            continue;
        };
        let (Some(tp), Some(tc)) = (pn.at(key_side), n.at(key_side)) else {
            continue;
        };
        let collapsed = n.state == "collapsed";
        let op = if collapsed && mode != Mode::Both {
            COLLAPSED
        } else {
            vis(n.node)
        };
        let on = mode != Mode::Both && ct.sel.is_some() && inside.contains(&n.node);
        let pts = bus(Pos2::new(f.x(pn.x), f.y(tp)), Pos2::new(f.x(n.x), f.y(tc)));
        painter.add(Shape::line(
            pts.to_vec(),
            Stroke::new(if on { 2.0 } else { 1.2 }, col(tc).gamma_multiply(op)),
        ));
    }
    // Texts that give way to the labels placed first.
    let mut pending: Vec<Pending> = Vec::new();
    let mut blocks: Vec<Block> = Vec::new();
    // The dashed box of each collapsed slot, by node.
    let mut slot_boxes: Vec<(u32, Rect)> = Vec::new();
    // Nodes.
    for n in &l.nodes {
        let collapsed = n.state == "collapsed";
        let op = if collapsed && mode != Mode::Both {
            COLLAPSED
        } else {
            vis(n.node)
        };
        if mode == Mode::Both {
            if let Some(t) = n.early {
                ov.tree_node_styled(n.kind, Pos2::new(f.x(n.x), f.y(t)), col(t), true, 1.0);
            }
            if let Some(t) = n.late {
                ov.tree_node_styled(n.kind, Pos2::new(f.x(n.x), f.y(t)), col(t), false, 1.0);
            }
        } else if let Some(t) = n.at(key_side) {
            ov.tree_node_styled(n.kind, Pos2::new(f.x(n.x), f.y(t)), col(t), false, op);
        }
        // Where the tree of the port hands over to the tree below a gate, the gate says so.
        if n.kind == crate::kit::overlay::NodeKind::Gate
            && let Some(t) = n.at(key_side).or(n.late)
        {
            pending.push(Pending {
                at: Pos2::new(f.x(n.x) + 10.0, f.y(t)),
                align: Align2::LEFT_CENTER,
                s: "clock gate".to_owned(),
                size: 9.5,
                color: tok.text_dim,
                own: None,
                alt: None,
            });
        }
        // The glyph and its chevron are obstacles for the labels.
        if let Some(t) = n.at(key_side).or(n.late) {
            let c = Pos2::new(f.x(n.x), f.y(t));
            placer.take(Rect::from_min_max(
                c - Vec2::new(16.0, 9.0),
                c + Vec2::new(9.0, 9.0),
            ));
        }
        // A chevron on a node that has nodes below it: pointing down while it is open. A click on
        // the glyph (or the chevron) opens or closes it.
        if n.state == "open"
            && let Some(t) = n.at(key_side).or(n.late)
        {
            let pts =
                crate::kit::controls::disclosure_points(Pos2::new(f.x(n.x) - 11.0, f.y(t)), true);
            painter.add(Shape::convex_polygon(
                pts.to_vec(),
                tok.icon.gamma_multiply(0.8 * op),
                Stroke::NONE,
            ));
        }
    }
    // Slots: a collapsed subtree as a summary box and bar, the sinks of a driver as ticks.
    for s in &l.slots {
        let Some(n) = l.node(s.node) else { continue };
        let op = if mode == Mode::Both { 1.0 } else { vis(s.node) };
        if s.collapsed {
            let side = key_side;
            let Some((mn, mx)) = range_of(&s.agg, side, edge) else {
                continue;
            };
            let ny = n.at(side).map_or(f.y(mn) - 20.0, |t| f.y(t));
            let (a, b) = (f.x(s.x0) + 6.0, f.x(s.x1) - 6.0);
            let r = Rect::from_min_max(
                Pos2::new(a, ny + 12.0),
                Pos2::new(b, f.y(mx).max(ny + 14.0)),
            );
            dashed(
                &painter,
                &[
                    r.left_top(),
                    r.right_top(),
                    r.right_bottom(),
                    r.left_bottom(),
                    r.left_top(),
                ],
                Stroke::new(1.0, tok.input_border),
            );
            let mid = f32::midpoint(a, b);
            let wide = b - a + 12.0;
            // A click anywhere in the box opens it: the chevron says so.
            let pts = crate::kit::controls::disclosure_points(Pos2::new(a + 8.0, ny + 20.0), false);
            painter.add(Shape::convex_polygon(
                pts.to_vec(),
                tok.icon.gamma_multiply(0.8 * op),
                Stroke::NONE,
            ));
            let bar =
                Rect::from_min_max(Pos2::new(mid - 5.0, f.y(mn)), Pos2::new(mid + 5.0, f.y(mx)));
            painter.rect_filled(bar, 1.0, col(f64::midpoint(mn, mx)).gamma_multiply(0.8));
            let cx = f.x(n.x);
            // The text goes above the bar, the bar below it inside the box; the bar is an
            // obstacle for every label, the slot's own included.
            let text_y = f.y(mn) - 12.0;
            placer.take(bar.expand(1.0));
            slot_boxes.push((s.node, r));
            // The lines of a slot as wide as its labels need; a narrower slot keeps the first
            // line and the tooltip has the rest. A slot outside the view has none: its labels are
            // not squeezed against the edge.
            let first_of_slot = pending.len();
            if cx >= x0 && cx <= x1 {
                // The sinks and the buffers of a slot are one block: both above the bar, both
                // below it, or only the first line, in that order, never split around the bar.
                let mut lines = vec![(plural(s.agg.sinks, "sink"), tok.text)];
                if wide >= SECOND_LINE_PX {
                    let reps = s.agg.buffers + s.agg.inverters;
                    lines.push((plural(reps, "buffer"), tok.text_dim));
                }
                blocks.push(Block {
                    x: cx,
                    above: text_y,
                    below: f.y(mx) + 14.0,
                    lines,
                    own: r,
                    compact: axis::group(s.agg.sinks),
                });
                if wide >= SECOND_LINE_PX {
                    pending.push(Pending {
                        at: Pos2::new(mid + 9.0, f32::midpoint(f.y(mn), f.y(mx))),
                        align: Align2::LEFT_CENTER,
                        s: axis::ns(mx - mn),
                        size: 9.5,
                        color: tok.text,
                        own: None,
                        alt: None,
                    });
                }
                // The box is an obstacle for the labels placed first; the texts of the slot are in it.
                placer.take(r);
                for p in &mut pending[first_of_slot..] {
                    p.own = Some(r);
                }
            }
        } else if let Some(tk) = &s.ticks {
            // One stub for the driver: the late side in Both, as the design draws it.
            for (side, c_op) in mode.sides().iter().map(|s| (*s, 1.0_f32)) {
                let vals = tk.get(side, edge);
                let (Some(&first), Some(t0)) = (vals.first(), n.at(side)) else {
                    continue;
                };
                // A driver's sinks hang under it; an open node's own sinks are in a slot of
                // their own to the right of its children, reached by a bus.
                let sx = if n.state == "open" {
                    f32::midpoint(f.x(s.x0), f.x(s.x1))
                } else {
                    f.x(n.x)
                };
                let top = Pos2::new(f.x(n.x), f.y(t0) + 6.0);
                let stub = Stroke::new(1.0, col(t0 + 100.0).gamma_multiply(0.5 * op * c_op));
                if mode == Mode::Both && side == Side::Early {
                    // The stub of the driver is drawn once.
                } else if (sx - top.x).abs() > 0.5 {
                    dashed(
                        &painter,
                        &[
                            top,
                            Pos2::new(top.x, top.y + 3.0),
                            Pos2::new(sx, top.y + 3.0),
                            Pos2::new(sx, f.y(first) - 3.0),
                        ],
                        stub,
                    );
                } else {
                    dashed(&painter, &[top, Pos2::new(sx, f.y(first) - 3.0)], stub);
                }
                if let (Some(&lo), Some(&hi)) = (vals.first(), vals.last()) {
                    placer.take(Rect::from_min_max(
                        Pos2::new(f.x(s.x0), f.y(lo) - 4.0),
                        Pos2::new(f.x(s.x1), f.y(hi) + 4.0),
                    ));
                }
                for (i, v) in vals.iter().enumerate() {
                    let x = tick_x(&f, s.x0, s.x1, i, vals.len());
                    let y = f.y(*v);
                    let c = if mode == Mode::Both {
                        if side == Side::Late {
                            late_c
                        } else {
                            tok.text_dim
                        }
                    } else {
                        col(*v)
                    };
                    painter.line_segment(
                        [Pos2::new(x, y - 3.0), Pos2::new(x, y + 3.0)],
                        Stroke::new(1.1, c.gamma_multiply(op)),
                    );
                }
            }
        }
    }
    // The selected node: outline and label; the root: its name.
    if mode != Mode::Both
        && let Some(sel) = ct.selected()
        && let Some(n) = l.node(sel.node)
        && let Some(t) = n.at(key_side)
    {
        let c = Pos2::new(f.x(n.x), f.y(t));
        ov.selection(Rect::from_center_size(c, Vec2::splat(20.0)), 0.0);
        let name = short_name(sel);
        boxed_label(
            &ov,
            &painter,
            &mut placer,
            c,
            &format!("{name}  {}", axis::ns(t)),
            style.selection,
            13.0,
        );
    }
    if mode != Mode::Both
        && let Some(r) = root.filter(|r| ct.sel != Some(r.node))
        // The root is named at its one buffer, as the design has it, else at itself.
        && let Some(n) = {
            let kids: Vec<&LNode> = l.nodes.iter().filter(|n| n.parent == Some(r.node)).collect();
            if kids.len() == 1 { kids.first().copied() } else { l.node(r.node) }
        }
        && let Some(t) = n.at(key_side)
    {
        let c = Pos2::new(f.x(n.x), f.y(t));
        boxed_label(
            &ov,
            &painter,
            &mut placer,
            c,
            &format!("{} root  {}", short_name(r), axis::ns(t)),
            tok.text_dim,
            12.0,
        );
    }
    // The earliest and the latest sink come first, then the texts of the slots, which give way.
    if mode != Mode::Both
        && let Some(h) = hist
    {
        worst_labels(
            &painter,
            &mut placer,
            &slot_boxes,
            &f,
            &l,
            h,
            key_side,
            edge,
            &tok,
        );
    }
    for b in &blocks {
        let n = b.lines.len();
        let compact = [(b.compact.clone(), b.lines[0].1)];
        let up = |k: usize| b.above - if k > 1 { 14.0 } else { 0.0 };
        // Both above the bar (the last line next to it), both below, then the first line alone.
        let _ = placer.block(&painter, b.x, up(n), &b.lines, Some(b.own), true)
            || placer.block(&painter, b.x, b.below, &b.lines, None, false)
            || placer.block(&painter, b.x, b.above, &b.lines[..1], Some(b.own), true)
            || placer.block(&painter, b.x, b.below, &b.lines[..1], None, false)
            || placer.block(&painter, b.x, b.above, &compact, Some(b.own), true)
            || placer.block(&painter, b.x, b.below, &compact, None, false);
    }
    for p in pending {
        let placed = placer.text_in(&painter, p.at, p.align, &p.s, p.size, p.color, p.own, true);
        if !placed && let Some(alt) = p.alt {
            let _ = placer.text_in(&painter, alt, p.align, &p.s, p.size, p.color, None, false);
        }
    }
    histogram(&strip_painter, &f, ct, hist, late_c, &tok);
    // Hover and clicks.
    let hit = resp
        .hover_pos()
        .and_then(|p| hit_test(&f, &l, mode, edge, p));
    let now = ui.input(|i| i.time);
    let hovered = match hit {
        Some(Hit::Node(n)) => Some(n),
        _ => None,
    };
    // A dashed box marks the glyph under the pointer.
    if let Some(Hit::Node(h)) = hit
        && let Some(n) = l.node(h)
    {
        for t in mode.sides().iter().filter_map(|s| n.at(*s)) {
            let c = Pos2::new(f.x(n.x), f.y(t));
            let r = Rect::from_center_size(c, Vec2::splat(18.0));
            dashed(
                &painter,
                &[
                    r.left_top(),
                    r.right_top(),
                    r.right_bottom(),
                    r.left_bottom(),
                    r.left_top(),
                ],
                Stroke::new(1.0, tok.text_dim),
            );
        }
    }
    if let Some(h) = hit {
        let id = match h {
            Hit::Node(n) | Hit::Slot(n) => n,
        };
        if let Some(n) = cut.nodes.iter().find(|n| n.node == id) {
            let rows = tooltip_rows(n, ct, key_side, edge);
            let refs: Vec<(&str, &str)> =
                rows.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
            let _ = crate::kit::controls::tooltip(resp.clone(), &refs);
        }
    }
    if resp.clicked() {
        out.clicked = true;
        out.picked = match hit {
            Some(Hit::Node(n) | Hit::Slot(n)) => Some(n),
            None => None,
        };
        // A node with nodes below it opens or closes on the click, one that has sinks only or
        // nothing does not.
        out.toggle = out.picked.filter(|&n| can_toggle(cut, n));
    }
    ct.set_hover(hovered, now);
    out
}

/// Whether node `n` of the cut opens or closes on a click: it has nodes below it, open or not.
/// A driver (its children are sinks) and a leaf do not.
#[must_use]
pub fn can_toggle(cut: &Cut, n: u32) -> bool {
    cut.nodes
        .iter()
        .any(|c| c.node == n && (c.state == "open" || c.state == "collapsed"))
}

/// The name of a node: its instance (the pin without its last part) or its pin.
#[must_use]
pub fn short_name(n: &CutNode) -> String {
    n.instance()
        .map(|i| i.rsplit('/').next().unwrap_or(i).to_owned())
        .or_else(|| n.pin.clone())
        .unwrap_or_else(|| format!("node {}", n.node))
}

/// The rows of the tooltip of a node or slot.
#[must_use]
pub fn tooltip_rows(n: &CutNode, ct: &ClockTree, side: Side, edge: Edge) -> Vec<(String, String)> {
    let mut rows = Vec::new();
    let kind = match n.role.as_str() {
        "gate" => "Clock gate",
        "inverter" => "Clock inverter",
        "root" => "Clock root",
        _ => "Clock buffer",
    };
    rows.push((kind.to_owned(), n.cell.clone().unwrap_or_default()));
    if let Some(i) = n.instance() {
        rows.push((String::new(), trim_path(i, 2)));
    } else if let Some(p) = &n.pin {
        rows.push((String::new(), p.clone()));
    }
    if let Some(out) = &n.out_pin {
        let at = n
            .out_arrival
            .as_ref()
            .and_then(|a| a.get(side, edge))
            .map_or_else(String::new, |t| format!(" · {} ns", axis::ns(t)));
        rows.push(("Output".to_owned(), format!("{}{at}", trim_path(out, 2))));
    }
    if n.role == "gate"
        && let Some(Some(e)) = ct.enables.get(&n.node)
        && let Some(net) = &e.net
    {
        rows.push(("Enable".to_owned(), trim_path(net, 2)));
    }
    if let Some(t) = n.arrival.as_ref().and_then(|a| a.get(side, edge)) {
        rows.push((
            "Arrival".to_owned(),
            format!("{} ns · {} sinks", axis::ns(t), axis::group(n.agg.sinks)),
        ));
    }
    if n.state == "collapsed" {
        rows.push((
            "Subtree".to_owned(),
            format!(
                "{} sinks · {} buffers · {} gates",
                axis::group(n.agg.sinks),
                axis::group(n.agg.buffers + n.agg.inverters),
                axis::group(n.agg.gates)
            ),
        ));
        if let Some((lo, hi)) = range_of(&n.agg, side, edge) {
            rows.push((
                "Spread".to_owned(),
                format!("{} \u{2013} {} ns", axis::ns(lo), axis::ns(hi)),
            ));
        }
    }
    if n.state == "open" || n.state == "collapsed" {
        rows.push((
            String::new(),
            if n.state == "open" {
                "click to close"
            } else {
                "click to open"
            }
            .to_owned(),
        ));
    }
    if n.state == "driver" {
        rows.push((String::new(), "ticks are quantiles of the sinks".to_owned()));
    }
    rows
}

#[allow(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "the painter, the placer, the frame, the layout, the histogram, the side and the edge; the places of two labels in order"
)]
fn worst_labels(
    painter: &egui::Painter,
    placer: &mut Placer,
    boxes: &[(u32, Rect)],
    f: &Frame,
    l: &Layout,
    h: &Hist,
    side: Side,
    edge: Edge,
    tok: &sc_craft_adapter::theme::Tokens,
) {
    let (first, last) = h.ends(side, edge);
    let at = |value: f64, is_max: bool| -> Option<(f32, Option<Rect>)> {
        l.slots.iter().find_map(|s| {
            let (lo, hi) = range_of(&s.agg, side, edge)?;
            #[allow(clippy::cast_possible_truncation, reason = "the aggregates are f32")]
            #[allow(
                clippy::float_cmp,
                reason = "both are the same f32 value from the aggregates, not computed"
            )]
            let hit = ((if is_max { hi } else { lo }) as f32) == (value as f32);
            hit.then(|| {
                (
                    f.x(f32::midpoint(s.x0, s.x1)),
                    boxes.iter().find(|b| b.0 == s.node).map(|b| b.1),
                )
            })
        })
    };
    let mid = f32::midpoint(f.x0(), f.x1());
    // The earliest and the latest sink come first. Each tries the places near its tick (above or
    // below it, up to two lines away, at either side). Where the tree is too dense for any of
    // them, the label goes under everything that is drawn, joined to its tick by a thin dashed
    // line, so it still reads as the label of that tick. The box of the slot the sink is in is
    // no obstacle for it. The pin is cut to its tail to fit, or left out.
    let put = |placer: &mut Placer,
               spots: &[(Pos2, Align2, f32)],
               label: &str,
               pin: &str,
               own: Option<Rect>,
               tick: Pos2| {
        for &(at, al, step) in spots {
            if placer.text_in(painter, at, al, label, 10.0, tok.text, own, false) {
                for form in pin_candidates(pin) {
                    let p = Pos2::new(at.x, at.y + step);
                    if placer.text_in(painter, p, al, &form, 9.5, tok.text_dim, own, false) {
                        break;
                    }
                }
                return;
            }
        }
        // Under everything, with a leader to the tick.
        let floor = placer.floor() + 6.0;
        for (dx, al) in [
            (0.0, Align2::CENTER_TOP),
            (-6.0, Align2::RIGHT_TOP),
            (6.0, Align2::LEFT_TOP),
        ] {
            let at = Pos2::new(tick.x + dx, floor);
            if placer.text_in(painter, at, al, label, 10.0, tok.text, None, false) {
                for form in pin_candidates(pin) {
                    let p = Pos2::new(at.x, at.y + 13.0);
                    if placer.text_in(painter, p, al, &form, 9.5, tok.text_dim, None, false) {
                        break;
                    }
                }
                painter.extend(Shape::dashed_line(
                    &[
                        Pos2::new(tick.x, tick.y + 4.0),
                        Pos2::new(tick.x, floor - 1.0),
                    ],
                    Stroke::new(0.8, tok.text_dim),
                    3.0,
                    2.0,
                ));
                return;
            }
        }
    };
    if let Some(w) = first
        && let Some((x, own)) = at(w.arrival, false)
    {
        let y = f.y(w.arrival);
        let (near, far) = if x > mid {
            (-30.0, 30.0)
        } else {
            (30.0, -30.0)
        };
        let mut spots: Vec<(Pos2, Align2, f32)> = Vec::new();
        for lines in [0.0, 1.0] {
            for dx in [near, far] {
                let (up, down) = if dx < 0.0 {
                    (Align2::RIGHT_BOTTOM, Align2::RIGHT_TOP)
                } else {
                    (Align2::LEFT_BOTTOM, Align2::LEFT_TOP)
                };
                // Above the tick (the pin above the label), then below it (the pin below).
                spots.push((Pos2::new(x + dx, y - 8.0 - lines * 26.0), up, -13.0));
                spots.push((Pos2::new(x + dx, y + 8.0 + lines * 26.0), down, 13.0));
            }
        }
        put(
            placer,
            &spots,
            &format!("earliest {}", axis::ns(w.arrival)),
            &w.pin,
            own,
            Pos2::new(x, y),
        );
    }
    if let Some(w) = last
        && let Some((x, own)) = at(w.arrival, true)
    {
        let y = f.y(w.arrival);
        let mut spots: Vec<(Pos2, Align2, f32)> = Vec::new();
        for lines in [0.0, 1.0] {
            // Under the tick, above it; then to the sides.
            spots.push((
                Pos2::new(x, y + 16.0 + lines * 26.0),
                Align2::CENTER_CENTER,
                13.0,
            ));
            spots.push((
                Pos2::new(x, y - 16.0 - lines * 26.0),
                Align2::CENTER_CENTER,
                -13.0,
            ));
            spots.push((
                Pos2::new(x - 34.0, y + 8.0 + lines * 26.0),
                Align2::RIGHT_TOP,
                13.0,
            ));
            spots.push((
                Pos2::new(x + 34.0, y + 8.0 + lines * 26.0),
                Align2::LEFT_TOP,
                13.0,
            ));
        }
        put(
            placer,
            &spots,
            &format!("latest {}", axis::ns(w.arrival)),
            &w.pin,
            own,
            Pos2::new(x, y),
        );
    }
}

/// A pin name from the longest to the shortest form that is worth drawing: the last three parts
/// of its path, the last two, the last one. The tooltip has the whole.
fn pin_candidates(pin: &str) -> Vec<String> {
    let mut v = vec![trim_pin(pin)];
    for keep in [2, 1] {
        let c = trim_path(pin, keep);
        if v.last() != Some(&c) {
            v.push(c);
        }
    }
    v
}

/// A path cut to its last `keep` parts with an ellipsis in front.
#[must_use]
pub fn trim_path(p: &str, keep: usize) -> String {
    let parts: Vec<&str> = p.split('/').collect();
    if parts.len() <= keep {
        p.to_owned()
    } else {
        format!("…/{}", parts[parts.len() - keep..].join("/"))
    }
}

/// A pin name cut to its last three path parts with an ellipsis in front.
#[must_use]
pub fn trim_pin(p: &str) -> String {
    let parts: Vec<&str> = p.split('/').collect();
    if parts.len() <= 3 {
        p.to_owned()
    } else {
        format!("…/{}", parts[parts.len() - 3..].join("/"))
    }
}

/// The bin width of the histogram in ps.
#[must_use]
pub fn bin_width(h: &Hist) -> f64 {
    let n = h.early_rise.len().max(1);
    #[allow(clippy::cast_precision_loss, reason = "a bin count is small")]
    let n = n as f64;
    (h.hi - h.lo) / n
}

fn histogram(
    painter: &egui::Painter,
    f: &Frame,
    ct: &ClockTree,
    hist: Option<&Hist>,
    late_c: Color32,
    tok: &sc_craft_adapter::theme::Tokens,
) {
    let (hx0, hx1) = (f.rect.right() - STRIP, f.rect.right() - 12.0);
    painter.line_segment(
        [
            Pos2::new(hx0, f.rect.top() + TOP),
            Pos2::new(hx0, f.rect.bottom() - BOTTOM + 20.0),
        ],
        Stroke::new(1.0, tok.divider),
    );
    text(
        painter,
        Pos2::new(hx0 + 4.0, f.rect.top() + 14.0),
        Align2::LEFT_CENTER,
        "sinks",
        10.0,
        tok.text_dim,
    );
    let Some(h) = hist else {
        if let Some(r) = ct.detail.as_ref().and_then(|d| d.reason.as_ref()) {
            text(
                painter,
                Pos2::new(hx0 + 4.0, f.rect.top() + TOP + 12.0),
                Align2::LEFT_CENTER,
                &format!("no histogram: {}", r.code),
                9.5,
                tok.text_dim,
            );
        }
        return;
    };
    let n = h.early_rise.len();
    if n == 0 {
        return;
    }
    let bw = bin_width(h);
    let draw = |counts: &[u64], color: Color32| {
        let mx = counts.iter().copied().max().unwrap_or(0).max(1);
        for (i, &c) in counts.iter().enumerate() {
            if c == 0 {
                continue;
            }
            #[allow(clippy::cast_precision_loss, reason = "a bin index is small")]
            let (a, b) = (h.lo + i as f64 * bw, h.lo + (i + 1) as f64 * bw);
            let (y0, y1) = (f.y(a), f.y(b));
            #[allow(clippy::cast_precision_loss, reason = "a count for a width")]
            let w = (c as f32 / mx as f32) * (hx1 - hx0);
            painter.rect_filled(
                Rect::from_min_max(
                    Pos2::new(hx0, y0 + 0.3),
                    Pos2::new(hx0 + w, (y1 - 0.3).max(y0 + 0.6)),
                ),
                0.0,
                color,
            );
        }
    };
    if ct.mode == Mode::Both {
        draw(
            h.counts(Side::Early, ct.edge),
            tok.text_dim.gamma_multiply(0.6),
        );
        draw(h.counts(Side::Late, ct.edge), late_c.gamma_multiply(0.7));
    } else {
        let side = ct.mode.sides()[0];
        draw(h.counts(side, ct.edge), late_c.gamma_multiply(0.75));
    }
    text(
        painter,
        Pos2::new(hx1, f.rect.bottom() - BOTTOM + 34.0),
        Align2::RIGHT_CENTER,
        &format!("per {bw:.1} ps"),
        9.5,
        tok.text_dim,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ctree::layout::layout;
    use serde_json::json;

    fn frame() -> Frame {
        Frame {
            rect: Rect::from_min_size(Pos2::new(100.0, 50.0), Vec2::new(900.0, 500.0)),
            lens: Camera::default(),
        }
    }

    fn cut() -> Cut {
        let n = |n: u32, parent: Option<u32>, role: &str, state: &str, late: f64| {
            json!({"node": n, "parent": parent, "role": role, "level": 0, "pin": format!("u/{role}{n}/CLK"), "instance": format!("u/{role}{n}"),
                   "cell": "sky130_fd_sc_hd__clkbuf_4", "state": state, "children": 0,
                   "arrival": {"early_rise": late - 20.0, "late_rise": late, "early_fall": late - 15.0, "late_fall": late + 5.0},
                   "agg": {"sinks": 8, "buffers": 1, "inverters": 0, "gates": 0,
                           "min": {"early_rise": late + 30.0, "late_rise": late + 50.0, "early_fall": late + 35.0, "late_fall": late + 55.0},
                           "max": {"early_rise": late + 80.0, "late_rise": late + 100.0, "early_fall": late + 85.0, "late_fall": late + 105.0}, "bbox": [0, 0, 1, 1]},
                   "ticks": null})
        };
        serde_json::from_value(json!({"total": 4, "nodes": [
            n(0, None, "root", "open", 0.0), n(1, Some(0), "buffer", "open", 100.0),
            n(2, Some(1), "buffer", "driver", 300.0), n(3, Some(1), "gate", "collapsed", 320.0)]}))
        .unwrap()
    }

    #[test]
    fn time_and_slot_map_to_pixels_and_back() {
        let f = frame();
        let y = f.y(500.0);
        assert!((f.t_at(y) - 500.0).abs() < 1e-3);
        assert!(f.y(1000.0) - f.y(0.0) - f.lens.y_scale < 1e-3);
        assert!(f.x(1.0) - f.x(0.0) - f.lens.x_scale < 1e-3);
        assert!(f.x0() < f.x1());
    }

    #[test]
    fn fit_puts_the_axis_end_above_the_bottom_margin_and_the_last_slot_inside() {
        let l = layout(&cut(), Edge::Rise);
        let f = Frame {
            rect: frame().rect,
            lens: Frame::fit(frame().rect, &l),
        };
        assert!(f.y(l.t_end) <= f.rect.bottom() - BOTTOM + 0.5);
        assert!(f.y(0.0) >= f.rect.top() + TOP - 0.5);
        assert!(f.x(l.width) <= f.x1() + 0.5);
        assert!(!f.lens.fit);
    }

    #[test]
    fn zoom_keeps_the_point_under_the_pointer_and_pan_moves_the_offsets() {
        let f = frame();
        let at = Pos2::new(400.0, 300.0);
        let t = f.t_at(at.y);
        let z = Frame {
            lens: f.zoomed(2.0, at),
            ..f
        };
        assert!((z.t_at(at.y) - t).abs() < 1e-3);
        assert!((z.lens.y_scale - 2.0 * f.lens.y_scale).abs() < 1e-3);
        let slot = (at.x - f.x0() - f.lens.x_off) / f.lens.x_scale;
        assert!(((at.x - z.x0() - z.lens.x_off) / z.lens.x_scale - slot).abs() < 1e-3);
        let p = f.panned(Vec2::new(5.0, -7.0));
        assert_eq!(
            (p.x_off - f.lens.x_off, p.y_off - f.lens.y_off),
            (5.0, -7.0)
        );
        // A huge wheel step is clamped.
        assert!(f.zoomed(1e6, at).y_scale <= f.lens.y_scale * 4.0 + 1e-3);
    }

    #[test]
    fn a_click_finds_the_nearest_glyph_or_the_slot_box_and_misses_empty_space() {
        let c = cut();
        let l = layout(&c, Edge::Rise);
        let f = Frame {
            rect: frame().rect,
            lens: Frame::fit(frame().rect, &l),
        };
        let n1 = l.node(1).unwrap();
        let g = Pos2::new(f.x(n1.x), f.y(n1.late.unwrap()));
        assert_eq!(
            hit_test(&f, &l, Mode::Late, Edge::Rise, g + Vec2::new(3.0, 2.0)),
            Some(Hit::Node(1))
        );
        assert_eq!(
            hit_test(&f, &l, Mode::Late, Edge::Rise, g + Vec2::new(40.0, 0.0)),
            None
        );
        // The collapsed subtree: inside its box.
        let s = l.slot(3).unwrap();
        let (lo, hi) = range_of(&s.agg, Side::Late, Edge::Rise).unwrap();
        let p = Pos2::new(
            f32::midpoint(f.x(s.x0), f.x(s.x1)) + 4.0,
            f32::midpoint(f.y(lo), f.y(hi)),
        );
        assert_eq!(
            hit_test(&f, &l, Mode::Late, Edge::Rise, p),
            Some(Hit::Slot(3))
        );
        // Both: the early glyph is a target too.
        let ge = Pos2::new(f.x(n1.x), f.y(n1.early.unwrap()));
        assert_eq!(
            hit_test(&f, &l, Mode::Both, Edge::Rise, ge),
            Some(Hit::Node(1))
        );
        assert_eq!(hit_test(&f, &l, Mode::Late, Edge::Rise, ge), None);
    }

    #[test]
    fn ticks_spread_over_most_of_the_slot_and_a_single_tick_sits_in_the_middle() {
        let f = frame();
        let (a, b) = (f.x(2.0), f.x(3.0));
        let xs: Vec<f32> = (0..14).map(|i| tick_x(&f, 2.0, 3.0, i, 14)).collect();
        assert!(xs.windows(2).all(|w| w[0] < w[1]));
        assert!(xs[0] > a && xs[13] < b);
        assert!((xs[0] - a - 0.14 * (b - a)).abs() < 1e-3);
        assert!((tick_x(&f, 2.0, 3.0, 0, 1) - f32::midpoint(a, b)).abs() < 1e-4);
    }

    #[test]
    fn a_bus_edge_runs_down_across_and_down() {
        let b = bus(Pos2::new(100.0, 50.0), Pos2::new(160.0, 120.0));
        assert_eq!(b[0], Pos2::new(100.0, 55.0));
        assert_eq!(b[1], Pos2::new(100.0, 59.0));
        assert_eq!(b[2], Pos2::new(160.0, 59.0));
        assert_eq!(b[3], Pos2::new(160.0, 114.0));
    }

    #[test]
    fn names_and_pins_are_short() {
        let c = cut();
        assert_eq!(short_name(&c.nodes[1]), "buffer1");
        assert_eq!(trim_pin("a/b/c/d/e/CLK"), "…/d/e/CLK");
        assert_eq!(trim_pin("a/CLK"), "a/CLK");
    }

    fn model(mode: Mode, edge: Edge, selected: Option<u32>) -> ClockTree {
        let mut ct = ClockTree::new("c");
        ct.cut = Some(cut());
        ct.mode = mode;
        ct.edge = edge;
        ct.sel = selected;
        ct.detail = Some(
            serde_json::from_value(json!({
                "tree": 0, "root": "clk", "clocks": ["clk"], "levels": 2, "sinks": 8, "gates": 1,
                "buffers": 2, "inverters": 0, "target_skew_ps": 150.0,
                "histogram": {"sinks": 8, "lo": 100.0, "hi": 400.0,
                    "early_rise": [1, 3, 0, 4], "early_fall": [], "late_rise": [0, 2, 5, 1], "late_fall": [],
                    "worst": {"early_rise": {"node": 5, "pin": "a/b/c/d/CLK", "arrival": 130.0},
                              "early_fall": null, "late_rise": {"node": 6, "pin": "e/f/g/CLK", "arrival": 420.0},
                              "late_first_rise": {"node": 7, "pin": "h/CLK", "arrival": 370.0},
                              "early_last_rise": {"node": 8, "pin": "i/CLK", "arrival": 380.0}},
                    "skew": {"rise": 290.0, "fall": null, "early": {"rise": 250.0}, "late": {"rise": 70.0}}}
            }))
            .unwrap(),
        );
        ct
    }

    fn run_once(ct: &mut ClockTree) -> (Output, usize) {
        let ctx = egui::Context::default();
        let style = crate::view_style::overlay_style(&ctx);
        let mut out = Output::default();
        let mut full = ctx.run_ui(egui::RawInput::default(), |ui| {
            out = show(ui, ct, &style);
        });
        full.textures_delta.clear();
        (out, full.shapes.len())
    }

    /// Every mode and edge paints without a panic, with the selection and without it, and a
    /// diagram with no cut says so.
    #[test]
    fn the_diagram_paints_every_mode_and_edge() {
        let mut counts = Vec::new();
        for mode in [Mode::Early, Mode::Late, Mode::Both] {
            for edge in [Edge::Rise, Edge::Fall] {
                for sel in [None, Some(1), Some(3)] {
                    let mut ct = model(mode, edge, sel);
                    let (out, shapes) = run_once(&mut ct);
                    assert!(!out.clicked && out.picked.is_none() && out.toggle.is_none());
                    assert!(shapes > 10, "{mode:?} {edge:?} {sel:?}: {shapes}");
                    assert!(!ct.camera.fit, "the first draw fits");
                    counts.push((mode, edge, sel, shapes));
                }
            }
        }
        // Both draws more than one side: two glyphs and two bands.
        let n = |m: Mode| {
            counts
                .iter()
                .find(|c| c.0 == m && c.1 == Edge::Rise && c.2.is_none())
                .unwrap()
                .3
        };
        assert!(n(Mode::Both) > n(Mode::Late), "{counts:?}");
        let mut empty = ClockTree::new("c");
        let (_, shapes) = run_once(&mut empty);
        assert!(shapes >= 1);
    }

    #[test]
    fn only_a_node_with_nodes_below_it_opens_or_closes_on_a_click() {
        let c = cut();
        for n in &c.nodes {
            assert_eq!(
                can_toggle(&c, n.node),
                n.state == "open" || n.state == "collapsed",
                "{} {}",
                n.node,
                n.state
            );
        }
        assert!(c.nodes.iter().any(|n| can_toggle(&c, n.node)));
        assert!(c.nodes.iter().any(|n| !can_toggle(&c, n.node)));
        assert!(!can_toggle(&c, 9999));
    }

    #[test]
    fn a_label_is_placed_where_it_belongs_or_dropped_never_moved() {
        let ctx = egui::Context::default();
        let area = Rect::from_min_size(Pos2::new(0.0, 0.0), Vec2::new(300.0, 200.0));
        let mut full = ctx.run_ui(egui::RawInput::default(), |ui| {
            let painter = ui.painter().clone();
            let tok = tokens(ui.ctx());
            let mut p = Placer::new(area);
            let at = Pos2::new(150.0, 100.0);
            let put = |p: &mut Placer, at: Pos2, s: &str| {
                p.text_in(
                    &painter,
                    at,
                    Align2::CENTER_CENTER,
                    s,
                    10.0,
                    tok.text,
                    None,
                    false,
                )
            };
            assert!(put(&mut p, at, "first"));
            // The same place is taken: the second is dropped, and so is one that touches it.
            assert!(!put(&mut p, at, "second"));
            assert!(!put(&mut p, at + Vec2::new(4.0, 3.0), "third"));
            // An obstacle drawn before keeps a label off it.
            p.take(Rect::from_min_size(
                Pos2::new(20.0, 20.0),
                Vec2::new(60.0, 30.0),
            ));
            assert!(!put(&mut p, Pos2::new(50.0, 35.0), "over a box"));
            assert!(put(&mut p, Pos2::new(50.0, 70.0), "beside the box"));
            // Outside the area is dropped, not pulled in to the edge.
            assert!(!put(&mut p, Pos2::new(295.0, 100.0), "at the right edge"));
            assert!(!put(&mut p, Pos2::new(2.0, 100.0), "at the left edge"));
            assert!(!put(&mut p, Pos2::new(150.0, 198.0), "at the bottom"));
            // A long pin name gives way to its tail (the forms the labels use), or to nothing.
            let forms = pin_candidates("a/very/long/path/of/a/flop/name[26]/CLK");
            assert!(forms.len() >= 3, "{forms:?}");
            let at = Pos2::new(250.0, 160.0);
            let draw = |p: &mut Placer| {
                forms.iter().any(|f| {
                    p.text_in(
                        &painter,
                        at,
                        Align2::CENTER_CENTER,
                        f,
                        10.0,
                        tok.text,
                        None,
                        false,
                    )
                })
            };
            assert!(draw(&mut p));
            assert!(!draw(&mut p), "the place is taken now");
            for (i, a) in p.taken.iter().enumerate() {
                for b in &p.taken[i + 1..] {
                    assert!(
                        a.shrink(0.5).intersects(b.shrink(0.5)) == (*a == *b)
                            || !a.shrink(0.5).intersects(b.shrink(0.5)),
                        "{a:?} {b:?}"
                    );
                }
            }
        });
        full.textures_delta.clear();
    }

    #[test]
    fn no_target_is_no_band_and_a_narrow_slot_keeps_one_line() {
        let has = |t: &[String], s: &str| t.iter().any(|x| x == s);
        // A target of zero is none set: no band and no label.
        let mut ct = model(Mode::Late, Edge::Rise, None);
        ct.detail.as_mut().unwrap().target_skew_ps = Some(0.0);
        assert!(!texts(&mut ct).iter().any(|x| x.starts_with("target")));
        let mut ct = model(Mode::Late, Edge::Rise, None);
        ct.detail.as_mut().unwrap().target_skew_ps = None;
        assert!(!texts(&mut ct).iter().any(|x| x.starts_with("target")));
        // The slots keep their widths for their labels when the diagram fits, and give up the
        // labels (the tooltip has them) when the view is made narrow.
        let wide = texts(&mut model(Mode::Late, Edge::Rise, None));
        assert!(has(&wide, "8 sinks") && has(&wide, "1 buffer"), "{wide:?}");
        let mut ct = model(Mode::Late, Edge::Rise, None);
        ct.camera = Camera {
            y_scale: 400.0,
            y_off: 26.0,
            x_scale: 8.0,
            x_off: 10.0,
            fit: false,
        };
        ct.auto_fit = false;
        let narrow = texts(&mut ct);
        // A text wider than its slot is dropped (the tooltip has it), never run over the next.
        assert!(
            !has(&narrow, "8 sinks") && !has(&narrow, "1 buffer"),
            "{narrow:?}"
        );
    }

    #[test]
    fn the_axis_spans_the_whole_height_also_after_a_resize_until_the_user_moves_it() {
        let ctx = egui::Context::default();
        let style = crate::view_style::overlay_style(&ctx);
        let mut ct = model(Mode::Late, Edge::Rise, None);
        let height = |ct: &mut ClockTree, h: f32| {
            let mut full = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, h))),
                    ..egui::RawInput::default()
                },
                |ui| {
                    let _ = show(ui, ct, &style);
                },
            );
            full.textures_delta.clear();
            let l = layout(ct.cut.as_ref().unwrap(), Edge::Rise);
            // The end of the axis, as pixels from the top of the area.
            #[allow(clippy::cast_possible_truncation, reason = "ps to ns for a test")]
            let end = (l.t_end / 1000.0) as f32;
            ct.camera.y_off + end * ct.camera.y_scale
        };
        let small = height(&mut ct, 300.0);
        let big = height(&mut ct, 700.0);
        assert!(
            big > small + 300.0,
            "{small} {big}: the axis follows the area"
        );
        // After the user zoomed, a resize leaves the camera alone.
        ct.auto_fit = false;
        let kept = ct.camera;
        let _ = height(&mut ct, 500.0);
        assert_eq!(ct.camera, kept);
    }

    #[test]
    fn a_boxed_label_at_the_right_edge_goes_to_the_left_of_its_glyph() {
        let ctx = egui::Context::default();
        let style = crate::view_style::overlay_style(&ctx);
        let area = Rect::from_min_size(Pos2::ZERO, Vec2::new(300.0, 200.0));
        let mut full = ctx.run_ui(egui::RawInput::default(), |ui| {
            let painter = ui.painter().clone();
            let ov = Overlay::new(&painter, style);
            let tok = tokens(ui.ctx());
            // At the right edge there is no room on the right: the label is on the left.
            let mut p = Placer::new(area);
            let c = Pos2::new(290.0, 100.0);
            boxed_label(
                &ov,
                &painter,
                &mut p,
                c,
                "clk_i root  0.000",
                tok.text_dim,
                12.0,
            );
            let r = *p.taken.last().expect("placed");
            assert!(r.right() < c.x && area.contains_rect(r), "{r:?}");
            // In the middle it is on the right.
            let mut p = Placer::new(area);
            let c = Pos2::new(100.0, 100.0);
            boxed_label(
                &ov,
                &painter,
                &mut p,
                c,
                "clk_i root  0.000",
                tok.text_dim,
                12.0,
            );
            assert!(p.taken.last().unwrap().left() > c.x);
            // With no room anywhere it is left out.
            let mut p = Placer::new(Rect::from_min_size(Pos2::ZERO, Vec2::new(40.0, 40.0)));
            boxed_label(
                &ov,
                &painter,
                &mut p,
                Pos2::new(20.0, 20.0),
                "clk_i root  0.000",
                tok.text_dim,
                12.0,
            );
            assert_eq!(p.taken.len(), 0);
        });
        full.textures_delta.clear();
    }

    // The files of `testdata/` are replies of `cts.report` of a served view (`siliconcraft serve <checkpoint>
    // --run <dir> --set timing.clocks=propagated`, release build of this branch), the network of
    // the clock (`tree` = the root tree, `network: true`), made on 2026-11-12 from the checkpoints
    // `ibex-cts-main.sckpt` (1 969 sinks, 328 buffers, one gate) and `cva6-cts-main.sckpt`
    // (24 942 sinks, 4 181 buffers, no gate) of the flow after clock tree synthesis:
    // `*-network-cut.json` is the request `{"cut": {"budget": 200, "ticks": 14}}` and
    // `*-network-detail.json` the request `{"histogram_bins": 30}`.

    /// A real cut and its detail on a diagram of `w` by `h` points: the texts with their boxes,
    /// the model (its camera is the fit that was drawn).
    fn render_real(
        cut: &str,
        detail: &str,
        w: f32,
        h: f32,
        focus: &str,
    ) -> (Vec<(String, Rect)>, ClockTree) {
        fn walk(s: &egui::Shape, out: &mut Vec<(String, Rect)>) {
            match s {
                egui::Shape::Text(t) => out.push((
                    t.galley.job.text.clone(),
                    t.galley.rect.translate(t.pos.to_vec2()),
                )),
                egui::Shape::Vec(v) => v.iter().for_each(|x| walk(x, out)),
                _ => {}
            }
        }
        let cut: super::super::wire::Report = serde_json::from_str(cut).unwrap();
        let detail: super::super::wire::Report = serde_json::from_str(detail).unwrap();
        let mut ct = ClockTree::new("c");
        ct.cut = cut.cut;
        ct.detail = detail.trees.into_iter().next();
        ct.mode = Mode::Late;
        ct.edge = Edge::Rise;
        let ctx = egui::Context::default();
        let style = crate::view_style::overlay_style(&ctx);
        let draw = |ct: &mut ClockTree| {
            let mut full = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(w, h))),
                    ..egui::RawInput::default()
                },
                |ui| {
                    let _ = show(ui, ct, &style);
                },
            );
            full.textures_delta.clear();
            let mut texts = Vec::new();
            for c in &full.shapes {
                walk(&c.shape, &mut texts);
            }
            texts
        };
        // The first draw is the fit. The diagram is wider than the panel, and what is in view
        // depends on how the user panned (and what was opened): so the second draw is panned
        // to put the source in the middle of the view, where the labels are asked for.
        let _ = draw(&mut ct);
        let l = layout(ct.cut.as_ref().unwrap(), Edge::Rise);
        let f = Frame {
            rect: Rect::from_min_size(Pos2::ZERO, Vec2::new(w, h)),
            lens: ct.camera,
        };
        // The slot of the earliest or of the latest sink, or the source.
        let hist = ct.detail.as_ref().unwrap().histogram.as_ref().unwrap();
        let (first, last) = hist.ends(Side::Late, Edge::Rise);
        let slot_x = |value: f64, is_max: bool| {
            l.slots.iter().find_map(|s| {
                let (lo, hi) = range_of(&s.agg, Side::Late, Edge::Rise)?;
                #[allow(
                    clippy::cast_possible_truncation,
                    clippy::float_cmp,
                    reason = "the same f32 value of the aggregates, not computed"
                )]
                let hit = ((if is_max { hi } else { lo }) as f32) == (value as f32);
                hit.then(|| f.x(f32::midpoint(s.x0, s.x1)))
            })
        };
        let target_x = match focus {
            "earliest" => slot_x(first.unwrap().arrival, false).unwrap(),
            "latest" => slot_x(last.unwrap().arrival, true).unwrap(),
            "gate" => f.x(l
                .nodes
                .iter()
                .find(|n| n.kind == crate::kit::overlay::NodeKind::Gate)
                .unwrap()
                .x),
            _ => f.x(l.nodes[0].x),
        };
        ct.camera.x_off += f32::midpoint(f.x0(), f.x1()) - target_x;
        ct.auto_fit = false;
        ct.camera.fit = false;
        let texts = draw(&mut ct);
        (texts, ct)
    }

    /// The real cuts of the Ibex and the CVA6 clock networks at the sizes of the owner's panel:
    /// the root is named, the earliest and the latest sink are named next to their ticks, the
    /// gate of Ibex says so, no text crosses the bar of a slot, and the two lines of a slot are
    /// together, the sinks above the buffers.
    #[test]
    #[allow(clippy::too_many_lines, reason = "two designs at several sizes")]
    fn the_real_networks_have_their_main_labels_at_the_sizes_of_the_panel() {
        let real = [
            (
                "ibex",
                include_str!("testdata/ibex-network-cut.json"),
                include_str!("testdata/ibex-network-detail.json"),
            ),
            (
                "cva6",
                include_str!("testdata/cva6-network-cut.json"),
                include_str!("testdata/cva6-network-detail.json"),
            ),
        ];
        for (name, cut, detail) in real {
            for (w, h) in [(1500.0, 490.0), (1100.0, 450.0), (900.0, 450.0)] {
                for focus in ["root", "earliest", "latest", "gate"] {
                    if focus == "gate" && name != "ibex" {
                        continue;
                    }
                    let (texts, ct) = render_real(cut, detail, w, h, focus);
                    let names: Vec<&str> = texts.iter().map(|t| t.0.as_str()).collect();
                    let at = format!("{name} at {w} x {h} on the {focus}: {names:?}");
                    let want = match focus {
                        "root" => " root ",
                        other => other,
                    };
                    assert!(
                        names.iter().any(|n| n.contains(want)),
                        "{want} is missing: {at}"
                    );
                    // Within a short distance of the tick.
                    let f = Frame {
                        rect: Rect::from_min_size(Pos2::ZERO, Vec2::new(w, h)),
                        lens: ct.camera,
                    };
                    let hist = ct.detail.as_ref().unwrap().histogram.as_ref().unwrap();
                    let (first, last) = hist.ends(Side::Late, Edge::Rise);
                    for (word, worst) in [("earliest", first), ("latest", last)] {
                        if word != focus {
                            continue;
                        }
                        let tick = f.y(worst.unwrap().arrival);
                        let t = texts.iter().find(|t| t.0.starts_with(word)).unwrap();
                        // Next to the tick, or under the tree on a leader line from the tick
                        // (then it is under the tick's column: the focus is the middle of the view).
                        let under_its_tick =
                            (t.1.center().x - f32::midpoint(f.x0(), f.x1())).abs() < 60.0;
                        assert!(
                            (t.1.center().y - tick).abs() < 60.0 || under_its_tick,
                            "{word} {:?} is far from its tick at {tick}: {at}",
                            t.1
                        );
                    }
                    // The bars, and the lines of a slot together.
                    let l = layout(ct.cut.as_ref().unwrap(), Edge::Rise);
                    for s in l.slots.iter().filter(|s| s.collapsed) {
                        let Some((mn, mx)) = range_of(&s.agg, Side::Late, Edge::Rise) else {
                            continue;
                        };
                        let mid = f32::midpoint(f.x(s.x0) + 6.0, f.x(s.x1) - 6.0);
                        let bar = Rect::from_min_max(
                            Pos2::new(mid - 5.0, f.y(mn)),
                            Pos2::new(mid + 5.0, f.y(mx)),
                        );
                        if mid < f.x0() || mid > f.x1() {
                            continue;
                        }
                        for (tn, r) in &texts {
                            assert!(
                                !r.shrink(1.0).intersects(bar),
                                "{tn} {r:?} crosses the bar {bar:?}: {at}"
                            );
                        }
                        // The sinks line is above the buffers line of its slot, never the reverse.
                        let n = ct
                            .cut
                            .as_ref()
                            .unwrap()
                            .nodes
                            .iter()
                            .find(|c| c.node == s.node)
                            .unwrap();
                        let sinks = plural(n.agg.sinks, "sink");
                        let bufs = plural(n.agg.buffers + n.agg.inverters, "buffer");
                        let near = |label: &str| {
                            texts
                                .iter()
                                .filter(|t| t.0 == label && (t.1.center().x - mid).abs() < 4.0)
                                .map(|t| t.1.center().y)
                                .next()
                        };
                        if let (Some(a), Some(b)) = (near(&sinks), near(&bufs)) {
                            assert!(a < b, "{sinks} ({a}) is not above {bufs} ({b}): {at}");
                        }
                    }
                }
            }
        }
    }

    /// The default view, which is what the owner sees first: after a fit on the real cuts of the
    /// two designs at the sizes of the panel, every node and every slot is inside the region, and
    /// the root, the earliest and the latest sink (and the gate of Ibex) are named. A label that
    /// is missing says which obstacle took its place.
    #[test]
    #[allow(clippy::too_many_lines, reason = "two designs at several sizes")]
    fn the_default_fit_has_everything_inside_and_the_main_labels() {
        fn walk(s: &egui::Shape, out: &mut Vec<String>) {
            match s {
                egui::Shape::Text(t) => out.push(t.galley.job.text.clone()),
                egui::Shape::Vec(v) => v.iter().for_each(|x| walk(x, out)),
                _ => {}
            }
        }
        let real = [
            (
                "ibex",
                include_str!("testdata/ibex-network-cut.json"),
                include_str!("testdata/ibex-network-detail.json"),
            ),
            (
                "cva6",
                include_str!("testdata/cva6-network-cut.json"),
                include_str!("testdata/cva6-network-detail.json"),
            ),
        ];
        for (name, cut, detail) in real {
            for (w, h) in [(1500.0, 490.0), (1100.0, 450.0), (900.0, 450.0)] {
                let cut: super::super::wire::Report = serde_json::from_str(cut).unwrap();
                let detail: super::super::wire::Report = serde_json::from_str(detail).unwrap();
                let mut ct = ClockTree::new("c");
                ct.cut = cut.cut;
                ct.detail = detail.trees.into_iter().next();
                ct.mode = Mode::Late;
                ct.edge = Edge::Rise;
                let ctx = egui::Context::default();
                let style = crate::view_style::overlay_style(&ctx);
                DROPS.with(|d| d.borrow_mut().clear());
                let mut full = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(w, h))),
                        ..egui::RawInput::default()
                    },
                    |ui| {
                        let _ = show(ui, &mut ct, &style);
                    },
                );
                full.textures_delta.clear();
                let mut names = Vec::new();
                for c in &full.shapes {
                    walk(&c.shape, &mut names);
                }
                let drops: Vec<String> = DROPS.with(|d| d.borrow().clone());
                let f = Frame {
                    rect: Rect::from_min_size(Pos2::ZERO, Vec2::new(w, h)),
                    lens: ct.camera,
                };
                let l = layout(ct.cut.as_ref().unwrap(), Edge::Rise);
                for n in &l.nodes {
                    let x = f.x(n.x);
                    assert!(
                        x >= f.x0() && x <= f.x1(),
                        "{name} {w}: the node {} at {x} is outside {}..{}",
                        n.node,
                        f.x0(),
                        f.x1()
                    );
                }
                for s in &l.slots {
                    assert!(
                        f.x(s.x0) >= f.x0() - 1.0 && f.x(s.x1) <= f.x1() + 1.0,
                        "{name} {w}: the slot of {} is outside the region",
                        s.node
                    );
                }
                let mut want = vec![" root ", "earliest", "latest"];
                if name == "ibex" {
                    want.push("clock gate");
                }
                for word in want {
                    assert!(
                        names.iter().any(|n| n.contains(word)),
                        "{name} at {w} x {h}: {word} is missing in the default view; the places that were tried: {drops:#?}"
                    );
                }
            }
        }
    }

    #[test]
    fn no_skew_is_drawn_before_the_timer_gave_it() {
        let mut ct = model(Mode::Late, Edge::Rise, None);
        assert!(texts(&mut ct).iter().any(|t| t.starts_with("skew ")));
        // Without the detail of the tree there is no histogram: the range of the aggregate is
        // not a skew, so no skew label is made from it.
        ct.detail.as_mut().unwrap().histogram = None;
        let t = texts(&mut ct);
        assert!(!t.iter().any(|x| x.contains("skew")), "{t:?}");
    }

    #[test]
    fn a_count_says_one_in_the_singular() {
        assert_eq!(plural(1, "sink"), "1 sink");
        assert_eq!(plural(0, "sink"), "0 sinks");
        assert_eq!(
            plural(12_345, "buffer"),
            format!("{} buffers", axis::group(12_345))
        );
    }

    #[test]
    fn a_clock_gate_is_drawn_with_the_gate_glyph() {
        let c = cut();
        let l = layout(&c, Edge::Rise);
        for n in &c.nodes {
            let want = match n.role.as_str() {
                "gate" => crate::kit::overlay::NodeKind::Gate,
                _ => l.node(n.node).unwrap().kind,
            };
            assert_eq!(l.node(n.node).unwrap().kind, want);
        }
        assert_eq!(
            super::super::layout::kind_of("gate"),
            crate::kit::overlay::NodeKind::Gate
        );
    }

    /// Many slots side by side: every text of the diagram stays out of the histogram strip, and
    /// no two texts meet.
    #[test]
    #[allow(clippy::too_many_lines, reason = "one scene, many checks")]
    fn a_dense_diagram_keeps_its_labels_apart_and_inside_its_region() {
        fn walk(s: &egui::Shape, out: &mut Vec<Rect>) {
            match s {
                egui::Shape::Text(t) => {
                    let r = t.galley.rect.translate(t.pos.to_vec2());
                    out.push(r);
                }
                egui::Shape::Vec(v) => v.iter().for_each(|x| walk(x, out)),
                _ => {}
            }
        }
        let node = |n: u32, parent: Option<u32>, state: &str, late: f64| {
            json!({"node": n, "tree": 0, "local": n, "parent": parent, "role": "buffer", "level": 1,
                   "pin": format!("u/b{n}/CLK"), "instance": format!("u/b{n}"), "cell": "c", "state": state, "children": 3,
                   "arrival": {"early_rise": late - 20.0, "late_rise": late, "early_fall": late - 15.0, "late_fall": late + 5.0},
                   "agg": {"sinks": 1000 + u64::from(n), "buffers": 30, "inverters": 0, "gates": 0,
                           "min": {"early_rise": late + 30.0, "late_rise": late + 50.0, "early_fall": late + 35.0, "late_fall": late + 55.0},
                           "max": {"early_rise": late + 80.0, "late_rise": late + 90.0, "early_fall": late + 85.0, "late_fall": late + 95.0}},
                   "ticks": null})
        };
        let mut nodes = vec![node(0, None, "open", 0.0)];
        for i in 1..=40 {
            nodes.push(node(
                i,
                Some(0),
                "collapsed",
                100.0 + f64::from(i % 3) * 5.0,
            ));
        }
        let mut ct = model(Mode::Late, Edge::Rise, None);
        ct.cut = Some(
            serde_json::from_value::<super::super::wire::Report>(
                json!({"cut": {"total": 41, "nodes": nodes}}),
            )
            .unwrap()
            .cut
            .unwrap(),
        );
        // A narrow view, so the slots reach past the strip unless they are clipped and placed.
        ct.camera = Camera {
            y_scale: 400.0,
            y_off: 26.0,
            x_scale: 23.0,
            x_off: 10.0,
            fit: false,
        };
        ct.auto_fit = false;
        let ctx = egui::Context::default();
        let style = crate::view_style::overlay_style(&ctx);
        let mut full = ctx.run_ui(egui::RawInput::default(), |ui| {
            let _ = show(ui, &mut ct, &style);
        });
        full.textures_delta.clear();
        let mut rects = Vec::new();
        for c in &full.shapes {
            walk(&c.shape, &mut rects);
        }
        // The region of the diagram: from the labels of the axis to the strip.
        let screen = egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0));
        let f = Frame {
            rect: screen,
            lens: ct.camera,
        };
        // Nothing straddles the left edge of the diagram: a slot scrolled out of view has no label
        // squeezed against it (the axis labels end left of it).
        for r in &rects {
            assert!(
                r.left() >= f.x0() - 1.0 || r.right() <= f.x0() - 8.0,
                "{r:?} straddles the left edge {}",
                f.x0()
            );
        }
        // A text meets a box of a slot only inside its own: the boxes are obstacles for the others.
        let layout = layout(ct.cut.as_ref().unwrap(), Edge::Rise);
        let boxes: Vec<Rect> = layout
            .slots
            .iter()
            .filter(|s| s.collapsed)
            .filter_map(|s| {
                let n = layout.node(s.node)?;
                let (mn, mx) = range_of(&s.agg, Side::Late, Edge::Rise)?;
                let ny = n.at(Side::Late).map_or(f.y(mn) - 20.0, |t| f.y(t));
                Some(Rect::from_min_max(
                    Pos2::new(f.x(s.x0) + 6.0, ny + 12.0),
                    Pos2::new(f.x(s.x1) - 6.0, f.y(mx).max(ny + 14.0)),
                ))
            })
            .collect();
        assert!(boxes.len() > 10);
        for r in rects
            .iter()
            .filter(|r| r.left() >= f.x0() && r.right() <= f.x1())
        {
            for b in &boxes {
                assert!(
                    !r.shrink(2.0).intersects(*b) || b.expand(1.0).contains_rect(*r),
                    "{r:?} runs across the box {b:?}"
                );
            }
        }
        let inside: Vec<Rect> = rects
            .iter()
            .copied()
            .filter(|r| r.left() >= f.x0() && r.left() < f.x1())
            .collect();
        assert!(inside.len() > 10, "{}", inside.len());
        for (i, a) in inside.iter().enumerate() {
            assert!(
                a.right() <= f.x1() + 8.0,
                "{a:?} reaches the strip at {}",
                f.x1()
            );
            for b in &inside[i + 1..] {
                // The texts of the bands are fixed to the edges and may touch a label; the
                // labels of the slots and the sinks never meet.
                assert!(
                    !a.shrink(0.5).intersects(b.shrink(0.5)),
                    "{a:?} meets {b:?}"
                );
            }
        }
    }

    fn texts(ct: &mut ClockTree) -> Vec<String> {
        fn walk(s: &egui::Shape, out: &mut Vec<String>) {
            match s {
                egui::Shape::Text(t) => out.push(t.galley.job.text.clone()),
                egui::Shape::Vec(v) => v.iter().for_each(|x| walk(x, out)),
                _ => {}
            }
        }
        let ctx = egui::Context::default();
        let style = crate::view_style::overlay_style(&ctx);
        let mut full = ctx.run_ui(egui::RawInput::default(), |ui| {
            let _ = show(ui, ct, &style);
        });
        full.textures_delta.clear();
        let mut out = Vec::new();
        for c in &full.shapes {
            walk(&c.shape, &mut out);
        }
        out
    }

    /// The labels of the design are on the picture: the skew and target bands, the earliest and
    /// latest sinks, the counts of a collapsed subtree, and in Both the two skews.
    #[test]
    fn the_diagram_has_the_labels_of_the_design() {
        let has = |t: &[String], s: &str| t.iter().any(|x| x == s);
        let late = texts(&mut model(Mode::Late, Edge::Rise, None));
        for s in [
            "target 0.150",
            "skew 0.070 ns",
            "earliest 0.370",
            "latest 0.420",
            "8 sinks",
            "1 buffer",
            "ns",
            "sinks",
        ] {
            assert!(has(&late, s), "{s}: {late:?}");
        }
        assert!(
            late.iter()
                .any(|x| x.starts_with("per ") && x.ends_with(" ps")),
            "{late:?}"
        );
        assert!(!late.iter().any(|x| x.starts_with("early skew")));
        let both = texts(&mut model(Mode::Both, Edge::Rise, None));
        assert!(
            has(&both, "early skew 0.250") && has(&both, "late skew 0.070"),
            "{both:?}"
        );
        assert!(!both.iter().any(|x| x.starts_with("target")));
    }
}
