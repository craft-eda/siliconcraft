//! What is around the cut of a via on one of its two metals: how much of it stands on pins of the net, how wide these are
//! and how far they go on, and the metal of other nets beside the wires there and ahead of an end.
//!
//! How far metal goes is along the straight lines through the middle of the cut, over all rectangles that go on from each
//! other, so an arm that bends away does not count. Metal beside counts when it is beside the cut: one that ends before it
//! does not. Metal ahead counts straight ahead of the cut, over the width of the cut. Other metal of the net is none: it
//! takes no charge. It shields, which is not counted.
//!
//! The work of a cut is a few searches on each metal, and sorting what they find.

use craft_core::geom::Rect;
use craft_core::id::NetId;

use crate::around::rect_of;
use crate::cap::{side_of, window};
use crate::cells::Cells;
use crate::strips::{Strip, Strips};

/// What is around a cut on one metal, in database units.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Site {
    /// Across the way that the wires run, to both sides: from the edge of the metal of the net there to the nearest metal of
    /// others.
    pub gaps: [Option<i64>; 2],
    /// Along that way, to both sides: from the end of the metal of the net, straight ahead of the cut, to the next metal of
    /// others in front of the cut. None where the metal goes on.
    pub ahead: [Option<i64>; 2],
    /// The part of the cut that pins of the net cover.
    pub on_pin: f64,
    /// The part that they cover of a frame around the cut, half of the cut wide on each side.
    pub frame: f64,
    /// How wide these pins are across the way that the wires run, through the middle of the cut.
    pub width: i64,
    /// How far these pins go past the cut, to both sides along the way that the wires run.
    pub past: [i64; 2],
}

/// Metal that goes on past the cut by more than this many cuts has no end there.
const GOES_ON: i64 = 2;

/// The part of `cut` that the rectangles cover together.
fn cover(rects: &[Rect], cut: Rect) -> f64 {
    let mut at: Vec<_> = rects.iter().flat_map(|r| [r.lo.x, r.hi.x]).collect();
    at.extend([cut.lo.x, cut.hi.x]);
    at.retain(|x| (cut.lo.x..=cut.hi.x).contains(x));
    at.sort_unstable();
    at.dedup();
    let long = |a, b| i64::from(b) - i64::from(a);
    let area = |x: &[_]| {
        let here = rects.iter().filter(|r| r.lo.x <= x[0] && x[1] <= r.hi.x);
        let mut parts: Vec<_> = here.map(|r| (r.lo.y, r.hi.y)).collect();
        parts.sort_unstable();
        let (mut sum, mut from) = (0, cut.lo.y);
        for (a, b) in parts {
            sum += long(a.max(from), b.min(cut.hi.y)).max(0);
            from = from.max(b);
        }
        sum * long(x[0], x[1])
    };
    let all = long(cut.lo.x, cut.hi.x) * long(cut.lo.y, cut.hi.y);
    let sum: i64 = at.windows(2).map(area).sum();
    #[allow(
        clippy::cast_precision_loss,
        reason = "the area of a cut is far below 2^53"
    )]
    let part = sum as f64 / all.max(1) as f64;
    part
}

fn area(r: Rect) -> f64 {
    f64::from(r.hi.x - r.lo.x) * f64::from(r.hi.y - r.lo.y)
}

/// The box of what `rects` have of `cut`; the cut when that is nothing.
fn common(rects: &[Rect], cut: Rect) -> Rect {
    let inside = rects.iter().map(|r| {
        let mut r = *r;
        r.lo.x = r.lo.x.max(cut.lo.x);
        r.lo.y = r.lo.y.max(cut.lo.y);
        r.hi.x = r.hi.x.min(cut.hi.x);
        r.hi.y = r.hi.y.min(cut.hi.y);
        r
    });
    let inside = inside.filter(|r| r.lo.x < r.hi.x && r.lo.y < r.hi.y);
    inside.reduce(|a, b| a.union(&b)).unwrap_or(cut)
}

/// The cut with half of its size more on each side, rounded down to whole units.
fn framed(cut: Rect) -> Rect {
    let (x, y) = ((cut.hi.x - cut.lo.x) / 2, (cut.hi.y - cut.lo.y) / 2);
    let mut r = cut;
    r.lo.x -= x;
    r.lo.y -= y;
    r.hi.x += x;
    r.hi.y += y;
    r
}

/// How far from `from` on `parts` go on without a gap.
fn run(mut parts: Vec<(i64, i64)>, from: i64) -> i64 {
    parts.sort_unstable();
    let on = |to: i64, p: (i64, i64)| if p.0 <= to { to.max(p.1) } else { to };
    parts.into_iter().fold(from, on)
}

fn wide((a, b): (craft_core::geom::Dbu, craft_core::geom::Dbu)) -> (i64, i64) {
    (i64::from(a), i64::from(b))
}

/// One side of a cut: along x or y, and up or down it.
#[derive(Clone, Copy)]
struct To {
    horiz: bool,
    high: bool,
}

impl To {
    /// What is beside `band` of the cut, from the far side of the cut to `far` past it.
    fn beside(self, cut: Rect, band: (i64, i64), far: i64) -> Rect {
        let (a, b) = wide(side_of(self.horiz, cut).0);
        let along = if self.high {
            (a, b + far)
        } else {
            (a - far, b)
        };
        rect_of(window(self.horiz, along, band))
    }

    /// The extent of `r` away from this side of the cut, when it is in `band`.
    fn seen(self, cut: Rect, band: (i64, i64), r: Rect) -> Option<(i64, i64)> {
        let (a0, a1) = wide(side_of(self.horiz, cut).0);
        let (along, across) = side_of(self.horiz, r);
        let ((r0, r1), (s0, s1)) = (wide(along), wide(across));
        let from = if self.high {
            (r0 - a1, r1 - a1)
        } else {
            (a0 - r1, a0 - r0)
        };
        (s0 < band.1 && s1 > band.0).then_some(from)
    }
}

/// The metal of one layer around a cut of a net.
struct Around<'a> {
    cut: Rect,
    net: NetId,
    slot: usize,
    strips: &'a Strips,
    cells: &'a Cells,
}

impl Around<'_> {
    /// Calls `f` for the metal that touches `q`, and whether it is a pin or an obstruction.
    fn each(&self, q: Rect, f: &mut dyn FnMut(&Strip, bool)) {
        let at = window(true, wide((q.lo.x, q.hi.x)), wide((q.lo.y, q.hi.y)));
        for tree in self.strips.trees.get(self.slot).into_iter().flatten() {
            for s in tree.locate_in_envelope_intersecting(at) {
                f(s, false);
            }
        }
        self.cells.each(self.slot, q, &mut |s| f(&s, true));
    }

    /// The extent of the cut across a side.
    fn across(&self, to: To) -> (i64, i64) {
        wide(side_of(to.horiz, self.cut).1)
    }

    /// How far the metal of the net goes past the cut on a side, from the middle of `core` on, which is the cut or a part of
    /// it: of its pins alone or of all. Below 0 when it ends in the cut. What goes further than `enough` is not followed to
    /// its end.
    fn goes(&self, to: To, core: Rect, pins: bool, enough: i64) -> i64 {
        let (along, across) = side_of(to.horiz, core);
        let ((a, b), (c0, c1)) = (wide(along), wide(across));
        // The middle line, and what touches it.
        let band = ((c0 + c1 - 1).div_euclid(2), (c0 + c1).div_euclid(2) + 1);
        let (low, high) = wide(side_of(to.horiz, self.cut).0);
        let middle = i64::midpoint(a, b);
        let middle = if to.high { middle - high } else { low - middle };
        let mut far = 1;
        loop {
            let mut own = Vec::new();
            self.each(to.beside(self.cut, band, far), &mut |s, pin| {
                if s.net == self.net && (pin || !pins) {
                    own.extend(to.seen(self.cut, band, s.rect));
                }
            });
            let found = run(own, middle);
            if found < far || found > enough {
                return found;
            }
            far = found + 1;
        }
    }

    /// The distance from `end` past the cut to the nearest metal of others that begins there or after it in `band`, up to
    /// `far`.
    fn ahead(&self, to: To, band: (i64, i64), end: i64, far: i64) -> Option<i64> {
        let mut near: Option<i64> = None;
        self.each(to.beside(self.cut, band, end + far), &mut |s, _| {
            let from = to.seen(self.cut, band, s.rect).map(|r| r.0);
            if let Some(from) = from.filter(|from| *from >= end && s.net != self.net) {
                near = Some(near.map_or(from, |n| n.min(from)));
            }
        });
        near.map(|from| from - end).filter(|gap| *gap <= far)
    }

    /// The distance from `edge` past the cut to the nearest metal of others in `band`, up to `far`.
    fn nearest(&self, to: To, band: (i64, i64), edge: i64, far: i64) -> Option<i64> {
        let mut near: Option<i64> = None;
        self.each(to.beside(self.cut, band, edge + far), &mut |s, _| {
            if let Some((from, _)) = to
                .seen(self.cut, band, s.rect)
                .filter(|_| s.net != self.net)
            {
                let gap = (from - edge).max(0);
                near = Some(near.map_or(gap, |n| n.min(gap)));
            }
        });
        near.filter(|gap| *gap <= far)
    }
}

/// What is around `cut` on the layer `slot` with wires along x or not, for the metal of `net`, with other metal up to `far`
/// away.
pub(crate) fn around_cut(
    cut: Rect,
    (net, slot, along_x): (NetId, usize, bool),
    (strips, cells): (&Strips, &Cells),
    far: i64,
) -> Site {
    let of = Around {
        cut,
        net,
        slot,
        strips,
        cells,
    };
    let sides = |horiz: bool| [false, true].map(|high| To { horiz, high });
    let (along, across) = (sides(along_x), sides(!along_x));
    let edges = across.map(|to| of.goes(to, cut, false, i64::MAX).max(0));
    let gaps = [0, 1].map(|k| of.nearest(across[k], of.across(across[k]), edges[k], far));
    let band = of.across(along[0]);
    let size = |horiz: bool| {
        let (a, b) = wide(side_of(horiz, cut).0);
        b - a
    };
    let most = GOES_ON * size(true).min(size(false));
    let ahead = along.map(|to| {
        // Below 0 when the metal stops inside the cut.
        let end = of.goes(to, cut, false, most);
        let ends = end <= most;
        ends.then(|| of.ahead(to, band, end, far)).flatten()
    });
    let around = framed(cut);
    let mut pins = Vec::new();
    cells.each(slot, around, &mut |s| {
        if s.net == net {
            pins.push(s.rect);
        }
    });
    let on_pin = cover(&pins, cut);
    // The frame is the rest of the larger rectangle, in cuts.
    let all = area(around) / area(cut);
    let frame = (cover(&pins, around) * all - on_pin) / (all - 1.0);
    let (mut past, mut width) = ([0; 2], 0);
    if on_pin > 0.0 {
        let enough = far.max(most);
        // What is on the pins: it need not have the middle of the cut.
        let core = common(&pins, cut);
        past = along.map(|to| of.goes(to, core, true, enough).max(0));
        let [a, b] = across.map(|to| of.goes(to, core, true, i64::MAX));
        width = a + size(!along_x) + b;
    }
    Site {
        gaps,
        ahead,
        on_pin,
        frame,
        width,
        past,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft_core::geom::Point;

    fn rect(x: [i32; 2], y: [i32; 2]) -> Rect {
        Rect {
            lo: Point { x: x[0], y: y[0] },
            hi: Point { x: x[1], y: y[1] },
        }
    }

    /// Breaks when pins that lie on each other count twice, when what lies beside the cut counts, or when a part of it that no
    /// pin covers is not missing.
    #[test]
    fn rectangles_cover_a_part_of_a_cut_together() {
        let cut = rect([0, 10], [0, 10]);
        let left = rect([-5, 6], [-5, 15]);
        let part = |rects: &[Rect], want: f64| {
            let found = cover(rects, cut);
            assert!((found - want).abs() < 1e-12, "{found} {want}");
        };
        part(&[], 0.0);
        part(&[rect([10, 20], [0, 10]), rect([0, 10], [-9, 0])], 0.0);
        part(&[left], 0.6);
        part(&[left, left, rect([4, 20], [0, 10])], 1.0);
        part(&[left, rect([7, 20], [0, 10])], 0.9);
        // Two on the right, one above the other, with a gap of 1 between them.
        let low = rect([4, 20], [-3, 5]);
        part(&[left, low, rect([5, 20], [6, 12])], 0.96);
    }

    /// Breaks when the frame is not as wide as half of the cut in each direction.
    #[test]
    fn a_frame_is_around_the_cut() {
        let cut = rect([0, 10], [0, 20]);
        assert_eq!(framed(cut), rect([-5, 15], [-10, 30]));
        assert!((area(framed(cut)) / area(cut) - 4.0).abs() < 1e-12);
    }

    /// Breaks when a pin that has only a side of the cut is taken through the middle of the cut, where it is not.
    #[test]
    fn a_part_of_a_cut_has_its_own_middle() {
        let cut = rect([0, 10], [0, 10]);
        let pins = [rect([7, 20], [-5, 15]), rect([10, 30], [0, 10])];
        assert_eq!(common(&pins, cut), rect([7, 10], [0, 10]));
        assert_eq!(common(&[], cut), cut);
    }

    /// Breaks when metal behind a gap counts as going on, or metal that begins inside other metal does not.
    #[test]
    fn metal_goes_on_up_to_the_first_gap() {
        assert_eq!(run(vec![], 0), 0);
        assert_eq!(run(vec![(-10, 5), (30, 40), (5, 20), (2, 8)], 0), 20);
        assert_eq!(run(vec![(1, 9)], 0), 0);
        assert_eq!(run(vec![(-10, -2)], 0), 0);
        // It ends in the cut, past its middle.
        assert_eq!(run(vec![(-10, -2)], -5), -2);
    }
}
