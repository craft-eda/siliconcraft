//! The resistance and capacitance of the wires of a net from a [`WireModel`](crate::WireModel).
//!
//! **Metal.** The capacitance is that of the metal of the net, each spot once: `strips.rs` joins the
//! wires that touch and the pads of the vias and cuts them into strips, which are the wires below.
//! The strips of all nets are neighbours and crossing metal. The resistance is that of the
//! wires of the graph; where the end of one lies on another wire of the net it goes to the node
//! only, so that a joint counts once. The cut of a via has none of its own.
//!
//! **Beside.** A wire is cut where the nearest wire on its left or right side changes: its net,
//! gap, width or mask. A wire beside counts from any net; one of the same net only when it runs
//! in the direction of the wire and does not touch it. A neighbour of the same net has its place in the question (it
//! shields what is behind it), and the coupling to it is dropped: both ends are the same net.
//!
//! **Neighbours past their ends.** A strip of
//! another net along the wire acts past the end of its metal as far as the model says for its gap, the metal around
//! the end, and what faces it; the nearest
//! strip counts, as drawn or past its end, and two in line that would act on the same place meet in
//! the middle. A strip that ends before the wire begins can be nearly in line with it, closer than any two wires. A strip that runs across, towards the wire, and crossing wires act as drawn. The
//! resistance takes the neighbours as drawn.
//!
//! **Cells.** The pins and obstructions of placed cells are metal beside, across and past the ends
//! of a wire (`cells.rs`), but not for its resistance. Those of other nets couple to them, and metal
//! without a net is ground. A shape without a mask on a layer with several is taken on the other mask than the wire,
//! and counted.
//!
//! **Too close.** Metal closer to a wire than the least gap of the layer is taken at that gap, drawn or past its end,
//! wire or cell, because a model has no answer for less. Both are counted.
//!
//! **Across.** The metal of the two adjacent layers is no cut point. Each piece is asked for with all of it, of
//! all nets, as the rectangles that it is, as far as the model says that it has a say: also before and past the
//! piece, and beside the wire. So a pad at the end of a wire sees what is under the wire behind it. The model says
//! what goes to each rectangle, and its net gets that. A long stretch is cut into pieces of at most four cells
//! of the longer of 1 um and four pitches of the adjacent metals, so that a question has few rectangles; the
//! pieces add up to the stretch.
//!
//! **Ends and metal in front.** At an end of the metal of the net the model is asked what the end does at the
//! piece there: a charge to each side and to each rectangle, which can be below 0, and how much longer the
//! metal is than drawn. It goes to the node of the end. Where that leaves a net below 0 over the whole wire
//! it gets nothing and ground gives the difference; a ground below 0 takes it from the other nets. So the total of the
//! net stays what the model says. `EXT0123` counts both.
//!
//! **Own metal.** The metal of the net itself is part of each question, and what goes to it is no capacitance:
//! wire and metal have one voltage.
//!
//! **Own pins.** What lies inside a pin of the net on the same layer is the metal of the pin: its
//! capacitance is that of the cell, which the library gives, so neither its length nor an end there counts
//! ([`bare`]). Of a strip that a pin covers in part the faces count by the free part of the width, and a side
//! counts whole where its edge is free and not at all where a pin has the edge. The pins of the net are around its wires like its own metal: they shield, and the coupling
//! to them goes.
//!
//! **Second and third metal.** The model gets all shapes two metals below and above a piece, and says what part of a
//! solid plate each one is; the coupling goes to its nets by these parts. Of the wires three metals away it gets the
//! mean, where it matters what is there. Pins and obstructions count there as well. Where the model does not
//! know, or two of the three metals in a row have the same direction, it is a plate and ground.
//!
//! **Cuts.** The walls of the cuts of a via have the capacitance that the model gives for it, half at each
//! of its two nodes. It goes to the metal around it in the parts that the wires and pads at the node have theirs, because
//! the model gives one number for all of it.
//!
//! **Nodes.** The capacitance of a stretch goes half to each end node of the resistor it lies in, by
//! the overlap with it. That of a pad past its wire goes with the end of the wire, that of a pad
//! without one to the node of its via.
//!
//! The work of a wire with `h` shapes around it and `c` cells is `O((h + c) log (h + c))` and the
//! overlaps of shapes and cells (`ranges.rs`). What is in front of an end is compared with each other; that is the metal
//! of a few pitches.

use std::collections::BTreeMap;

use craft_core::geom::{Dbu, Point, Rect};
use craft_core::id::NetId;
use craft_kernel::try_map;
use rstar::{AABB, Envelope as _, RTreeObject as _};
use sc_drc::antenna::union::pairs_within;

use crate::cap::{Sweep, side_of, window};
use crate::cells::{Cells, EITHER, GROUND};
use crate::coupled::{Coupling, LEAST};
use crate::cut_site::around_cut;
use crate::model::{
    Around, AtCut, BAD_VALUE, Beyond, CutCap, LayerCap, Line, MASKS, Mean, ModelRun, Near,
    Neighbour, NeighbourEnd, Scratch, Shape, Tip, WireCap, WireEnd, usable,
};
use crate::network::{CutUse, Graph, Piece, Wire};
use crate::ranges::{Covering, Nearest, Under};
use crate::strips::{Own, Strip, Strips, ahead, other_mask, own};
use crate::{Issue, IssueKind, LayerEnd, Tech};

/// The shortest cell of the longest piece in um.
const CELL_UM: f64 = 1.0;
/// The pitches of an adjacent metal that a cell holds at least.
const CELL_PITCHES: i64 = 4;
/// The cells of the longest piece.
const PIECE_CELLS: i64 = 4;

const HIGH_MASK: &str = "a mask number above 3";
const NO_METAL: &str = "the layer has no metal number";

/// The length of the strips of a net on one layer and the parts of its strips and wires without an
/// answer, in database units.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Cover {
    pub length: i64,
    pub no_cap: i64,
    pub no_res: i64,
    /// Beside a strip past its end that is taken at the least gap because it lies closer.
    pub least_gap: i64,
    /// Beside metal that is taken at the least gap because it lies closer.
    pub close: i64,
    /// With a shape of a cell around it whose mask is not known.
    pub either: i64,
    /// With metal below and above of a size that the model does not have.
    pub nearest: [i64; 2],
}

impl Cover {
    pub(crate) fn add(&mut self, other: &Self) {
        self.length += other.length;
        self.no_cap += other.no_cap;
        self.no_res += other.no_res;
        self.least_gap += other.least_gap;
        self.close += other.close;
        self.either += other.either;
        for (sum, more) in self.nearest.iter_mut().zip(other.nearest) {
            *sum += more;
        }
    }
}

/// What the model gives for one net, beside the resistances it writes into the graph.
pub(crate) struct NetCaps {
    pub gnd: Vec<f64>,
    pub couplings: Vec<Coupling>,
    /// By layer index.
    pub cover: BTreeMap<usize, Cover>,
    /// What the ends of its wires brought below 0.
    pub below: Below,
    /// Whether the length of one of its ends is not known, so that the charge on it is missing.
    pub end_without_length: bool,
}

/// The nearest wire on one side of a wire.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Beside {
    gap: i64,
    net: NetId,
    /// Across the wire, with what its metal goes on into there (see [`Joined`]).
    width: i64,
    mask: u8,
    /// Past its end, and taken at the least gap of the layer because it lies closer.
    raised: bool,
    /// Taken at the least gap of the layer because it lies closer.
    close: bool,
}

/// A stretch of a wire with the same neighbours.
struct Span {
    t0: Dbu,
    t1: Dbu,
    left: Option<Beside>,
    right: Option<Beside>,
}

fn across_of(wire: &Wire) -> (i64, i64) {
    let half_lo = wire.width / 2;
    (
        i64::from(wire.fixed) - i64::from(half_lo),
        i64::from(wire.fixed) + i64::from(wire.width - half_lo),
    )
}

/// A strip on one side of a wire: its extent along the wire as drawn, and as far as it acts.
struct Hit {
    beside: Beside,
    drawn: (i64, i64),
    acts: (i64, i64),
    /// Whether it acts past its low and its high end.
    ends: [bool; 2],
    /// Its extent across the wire.
    across: (i64, i64),
}

/// The end of a neighbour for a question: which one it is, its extent across the wire, where it ends and on which side, and
/// what is nearest there on both sides of the wire as drawn.
struct EndOf {
    right: bool,
    across: (i64, i64),
    at: i64,
    high: bool,
    beside: [Option<Beside>; 2],
}

/// Lets two strips in line that both act on the space between them meet in its middle, so that
/// neither acts beside the other.
fn meet(hits: &mut [Hit]) {
    hits.sort_unstable_by_key(|h| (h.beside.gap, h.drawn, h.beside));
    for i in 1..hits.len() {
        let (a, b) = (&hits[i - 1], &hits[i]);
        if a.beside.gap == b.beside.gap && a.drawn.1 <= b.drawn.0 && a.acts.1 > b.acts.0 {
            let middle = i64::midpoint(a.drawn.1, b.drawn.0);
            hits[i - 1].acts.1 = a.acts.1.min(middle);
            hits[i].acts.0 = hits[i].acts.0.max(middle);
        }
    }
}

/// The neighbours of one side and the sweep over them along `lo..hi`, whose key is the place in the
/// list: the nearest first. The places where one begins or ends go to `at`.
fn side_sweep(
    mut hits: Vec<Hit>,
    least_gap: i64,
    (lo, hi): (Dbu, Dbu),
    at: &mut Vec<Dbu>,
) -> (Vec<Beside>, Sweep<usize>) {
    meet(&mut hits);
    // No wire has an answer for a gap below the least one.
    let mut parts: Vec<(Beside, (i64, i64))> = Vec::with_capacity(hits.len());
    for h in hits {
        let close = h.beside.gap < least_gap;
        let gap = h.beside.gap.max(least_gap);
        if close {
            let drawn = Beside {
                gap,
                close,
                ..h.beside
            };
            let past = Beside {
                gap,
                raised: true,
                ..h.beside
            };
            let (low, high) = ((h.acts.0, h.drawn.0), (h.drawn.1, h.acts.1));
            parts.extend([(drawn, h.drawn), (past, low), (past, high)]);
        } else {
            parts.push((h.beside, h.acts));
        }
    }
    parts.sort_unstable();
    let end = |v: i64| Dbu::try_from(v.clamp(i64::from(lo), i64::from(hi))).unwrap_or(lo);
    let mut items = Vec::with_capacity(parts.len());
    for (i, (_, along)) in parts.iter().enumerate() {
        let (a, b) = (end(along.0), end(along.1));
        if a < b {
            items.push((a, b, i));
            at.extend([a, b]);
        }
    }
    (parts.into_iter().map(|p| p.0).collect(), Sweep::new(items))
}

/// How wide the metal on one side of a wire is at each place: the shapes of a net that touch each other there, a wire and
/// the pin or the sliver beside it, are one piece of metal. Shapes further from the wire than neighbours count are not
/// looked at.
struct Joined {
    /// The gap to the wire, the far edge and the net of each shape, the nearest first.
    shapes: Vec<(i64, i64, NetId)>,
    drawn: Vec<(i64, i64)>,
}

impl Joined {
    /// The places where a shape begins or ends go to `at`.
    fn new(hits: &[Hit], (lo, hi): (Dbu, Dbu), at: &mut Vec<Dbu>) -> Self {
        let shape = |h: &Hit| {
            let b = h.beside;
            ((b.gap, b.gap + b.width, b.net), h.drawn)
        };
        let mut all: Vec<_> = hits.iter().map(shape).collect();
        all.sort_unstable();
        for v in all.iter().flat_map(|(_, drawn)| [drawn.0, drawn.1]) {
            at.extend(Dbu::try_from(v).ok().filter(|v| (lo..=hi).contains(v)));
        }
        let (shapes, drawn) = all.into_iter().unzip();
        Self { shapes, drawn }
    }

    /// `nearest` with the width of all that its metal goes on into over a stretch, of which `here` are the shapes. Past its
    /// end there is none of it, and it keeps its own width.
    fn widen(&self, nearest: Beside, least_gap: i64, here: impl Iterator<Item = usize>) -> Beside {
        let mut all: Option<(i64, i64)> = None;
        for (gap, edge, net) in here.map(|i| self.shapes[i]) {
            let goes_on = match all {
                Some((_, far)) => gap <= far,
                None => gap.max(least_gap) <= nearest.gap,
            };
            if !goes_on {
                break;
            }
            if net == nearest.net {
                let (from, far) = all.unwrap_or((gap, edge));
                all = Some((from, far.max(edge)));
            }
        }
        let width = all.map_or(nearest.width, |(from, to)| to - from);
        Beside { width, ..nearest }
    }
}

/// An end of a strip beside a wire: where it is, its side and its place in the list of that side, and whether it is the
/// high one.
type EndAt = (i64, usize, usize, bool);

/// The ends of the strips on both sides of a wire `lo..hi` that can matter, by place. One that ends past the end of the wire
/// on the same side of it does not: the wire is not there. Nor does one behind a nearer strip that is there as drawn for
/// twice the furthest reach on both sides of the end: no answer for either of them changes what is nearest.
fn ends_beside(sides: &[Vec<Hit>; 2], (lo, hi): (i64, i64), end: LayerEnd) -> Vec<EndAt> {
    let gap = |h: &Hit| h.beside.gap.max(end.least_gap);
    let mut out = Vec::new();
    for (side, list) in sides.iter().enumerate() {
        let mut order: Vec<usize> = (0..list.len()).collect();
        order.sort_unstable_by_key(|i| (gap(&list[*i]), *i));
        // Those that are nearer than the ones that are looked at.
        let mut nearer = Covering::new(list.iter().map(|h| h.drawn.0));
        for as_near in order.chunk_by(|a, b| gap(&list[*a]) == gap(&list[*b])) {
            for i in as_near.iter().copied() {
                let hit = &list[i];
                for (high, at) in [(false, hit.drawn.0), (true, hit.drawn.1)] {
                    let past = if high { at >= hi } else { at <= lo };
                    if past || !hit.ends[usize::from(high)] {
                        continue;
                    }
                    let from = (at - 2 * end.reach).max(lo - end.reach);
                    let to = (at + 2 * end.reach).min(hi + end.reach);
                    if !nearer.has((from, to)) {
                        out.push((at, side, i, high));
                    }
                }
            }
            for i in as_near {
                nearer.add(list[*i].drawn);
            }
        }
    }
    out.sort_unstable();
    out
}

/// Lets the strips on both sides of a wire `lo..hi` act past their ends, each as far as `acts` says.
fn reach_past(
    sides: &mut [Vec<Hit>; 2],
    wire: (i64, i64),
    end: LayerEnd,
    acts: &mut dyn FnMut(&EndOf) -> i64,
) {
    let ends = ends_beside(sides, wire, end);
    if ends.is_empty() {
        return;
    }
    let drawn = |list: &Vec<Hit>| list.iter().map(|h| (h.drawn, h.beside)).collect();
    let mut nearest = sides.each_ref().map(|list| Nearest::new(drawn(list)));
    for (at, side, i, high) in ends {
        let hit = &sides[side][i];
        let mut beside = nearest.each_mut().map(|n| n.at(at));
        beside[side] = Some(hit.beside);
        let past = acts(&EndOf {
            right: side == 1,
            across: hit.across,
            at,
            high,
            beside,
        });
        let acts = &mut sides[side][i].acts;
        if high {
            acts.1 += past;
        } else {
            acts.0 -= past;
        }
    }
}

/// The box of a question, in the range of coordinates.
pub(crate) fn rect_of(q: AABB<[i64; 2]>) -> Rect {
    let p = |p: [i64; 2]| {
        let [x, y] = p.map(|v| {
            let v = v.clamp(i64::from(Dbu::MIN), i64::from(Dbu::MAX));
            Dbu::try_from(v).unwrap_or(0)
        });
        Point { x, y }
    };
    Rect {
        lo: p(q.lower()),
        hi: p(q.upper()),
    }
}

/// The stretches of `wire` with the same nearest wire on each side, in order. `end` says how the
/// strips of other nets act past the ends of their metal along the wire, and `acts` how far one of them does. Where the
/// width of a neighbour counts, a stretch ends where that changes too.
fn spans(
    wire: &Wire,
    net: NetId,
    tech: &Tech,
    (strips, cells): (&Strips, Option<&Cells>),
    (end, stops): (LayerEnd, [bool; 2]),
    acts: &mut dyn FnMut(&EndOf) -> i64,
) -> Vec<Span> {
    let horiz = wire.horiz;
    let (lo, hi) = wire.reach();
    let across = across_of(wire);
    let slot = wire.layer.index();
    let reach = tech.layers[slot].window;
    let mut sides: [Vec<Hit>; 2] = Default::default();
    let q = window(
        horiz,
        (i64::from(lo) - end.reach, i64::from(hi) + end.reach),
        (across.0 - reach, across.1 + reach),
    );
    let mut add = |s: &Strip, of_cell: bool| {
        // A strip of the net that runs across is a bend, and a pin of it has no direction that counts.
        if s.net == net && !of_cell && s.horiz != horiz {
            return;
        }
        let ((s0, s1), (c0, c1)) = side_of(horiz, s.rect);
        let (c0, c1) = (i64::from(c0), i64::from(c1));
        let (list, gap) = if c1 <= across.0 {
            (&mut sides[0], across.0 - c1)
        } else if c0 >= across.1 {
            (&mut sides[1], c0 - across.1)
        } else {
            return;
        };
        // Metal of the net itself that touches the wire is joined with it.
        if gap > reach || (gap == 0 && s.net == net) {
            return;
        }
        // Its metal ends where the process puts the end.
        let drawn = (i64::from(s0) - s.past()[0], i64::from(s1) + s.past()[1]);
        // What lies past an end of the wire is metal in front of it and not beside it.
        let (low, high) = (i64::from(lo), i64::from(hi));
        if end.front && (stops[0] && drawn.1 <= low || stops[1] && drawn.0 >= high) {
            return;
        }
        let goes = end.reach > 0 || end.unknown.is_some();
        let goes = goes && s.net != net && s.horiz == horiz;
        list.push(Hit {
            beside: Beside {
                gap,
                net: s.net,
                width: c1 - c0,
                mask: s.mask,
                raised: false,
                close: false,
            },
            drawn,
            acts: drawn,
            ends: s.stops.map(|stop| stop && goes),
            across: (c0, c1),
        });
    };
    for s in strips.trees.get(slot).into_iter().flatten() {
        s.locate_in_envelope_intersecting(q)
            .for_each(|s| add(s, false));
    }
    if let Some(cells) = cells {
        cells.each(slot, rect_of(q), &mut |s| add(&s, true));
    }
    reach_past(&mut sides, (i64::from(lo), i64::from(hi)), end, acts);
    let mut at = vec![lo, hi];
    // Where no answer depends on a width, a cut for it would only give an end another last piece.
    let joined = sides.each_ref().map(|hits| {
        let hits = if end.widths { hits.as_slice() } else { &[] };
        Joined::new(hits, (lo, hi), &mut at)
    });
    let mut here = joined.each_ref().map(|j| Under::new(&j.drawn));
    let [left, right] = sides;
    let (lefts, mut left) = side_sweep(left, end.least_gap, (lo, hi), &mut at);
    let (rights, mut right) = side_sweep(right, end.least_gap, (lo, hi), &mut at);
    at.sort_unstable();
    at.dedup();
    let mut out: Vec<Span> = Vec::new();
    for w in at.windows(2) {
        let stretch = (i64::from(w[0]), i64::from(w[1]));
        let nearest = [
            left.at(w[0]).map(|i| lefts[i]),
            right.at(w[0]).map(|i| rights[i]),
        ];
        let [l, r] = [0, 1].map(|k| {
            let shapes = here[k].over(stretch);
            nearest[k].map(|b| joined[k].widen(b, end.least_gap, shapes))
        });
        match out.last_mut() {
            Some(s) if s.left == l && s.right == r => s.t1 = w[1],
            _ => out.push(Span {
                t0: w[0],
                t1: w[1],
                left: l,
                right: r,
            }),
        }
    }
    out
}

/// The layers of the next metals below and above; none for a wire on a layer without a metal number.
fn nexts(tech: &Tech, metal: Option<u8>) -> [Option<usize>; 2] {
    let here = metal.and_then(|m| tech.metals.iter().position(|x| x.0 == m));
    let slot = |i: Option<usize>| i.and_then(|i| tech.metals.get(i)).map(|m| m.1);
    [
        slot(here.and_then(|i| i.checked_sub(1))),
        slot(here.map(|i| i + 1)),
    ]
}

/// Cuts the stretches of a wire into pieces of at most `most`, those of one stretch of the same length.
fn pieces(spans: &[Span], most: i64) -> impl Iterator<Item = (Dbu, Dbu, &Span)> {
    spans.iter().flat_map(move |s| {
        let len = length(s.t0, s.t1);
        let n = (len + most - 1) / most;
        let at = move |k: i64| Dbu::try_from(i64::from(s.t0) + len * k / n).unwrap_or(s.t1);
        (0..n).map(move |k| (at(k), at(k + 1), s))
    })
}

/// The longest piece of a wire of `metal`.
fn longest(tech: &Tech, metal: Option<u8>) -> i64 {
    #[allow(clippy::cast_possible_truncation, reason = "a whole number of units")]
    let least = (CELL_UM * tech.dbu) as i64;
    let next = nexts(tech, metal).into_iter().flatten();
    let pitches = next.map(|s| CELL_PITCHES * tech.layers[s].pitch);
    PIECE_CELLS * pitches.fold(least, i64::max)
}

/// The layers of the metals two below and two above `metal`, `None` where there is none or where two
/// of the three metals in a row have the same direction.
fn seconds(tech: &Tech, metal: Option<u8>) -> [Option<usize>; 2] {
    let here = metal.and_then(|m| tech.metals.iter().position(|x| x.0 == m));
    [false, true].map(|up| {
        let at = |k: usize| {
            let i = if up { here? + k } else { here?.checked_sub(k)? };
            tech.metals.get(i).map(|m| m.1)
        };
        let [own, first, second] = [at(0)?, at(1)?, at(2)?];
        let along = |i: usize| tech.layers[i].along_x;
        (along(own) != along(first) && along(first) != along(second)).then_some(second)
    })
}

/// The metal of another layer around a piece of a wire.
#[derive(Default)]
struct Shapes {
    rects: Vec<Shape>,
    masks: Vec<u8>,
    /// The net of each.
    nets: Vec<NetId>,
}

impl Shapes {
    fn clear(&mut self) {
        self.rects.clear();
        self.masks.clear();
        self.nets.clear();
    }

    /// Takes the shapes of a window that a search around a piece of it would find, in their order, with their
    /// place along the wire from the start of the piece: `from` and `length` are that of the piece in the window.
    fn take(&mut self, of: &Self, [from, length]: [f64; 2], [across, more]: [f64; 2]) {
        self.clear();
        for (i, s) in of.rects.iter().enumerate() {
            let there = s.across[0] <= across
                && s.across[1] >= -across
                && s.along[0] <= from + length + more
                && s.along[1] >= from - more;
            if there {
                self.rects.push(Shape {
                    across: s.across,
                    along: s.along.map(|v| v - from),
                });
                self.masks.push(of.masks[i]);
                self.nets.push(of.nets[i]);
            }
        }
    }

    /// The mean of the wires within `reach` of a stretch of `length`, and the area of each net there. They
    /// run across the stretch, and a pad on them makes them wider.
    fn mean(&self, reach: f64, length: f64) -> (Mean, BTreeMap<NetId, f64>) {
        let inside = |s: [f64; 2], lo: f64, hi: f64| (s[1].min(hi) - s[0].max(lo)).max(0.0);
        let (mut area, mut run) = (0.0, 0.0);
        let mut nets = BTreeMap::new();
        for (s, net) in self.rects.iter().zip(&self.nets) {
            let across = inside(s.across, -reach, reach);
            let here = across * inside(s.along, -reach, length + reach);
            if here > 0.0 {
                area += here;
                run += across;
                *nets.entry(*net).or_insert(0.0) += here;
            }
        }
        let whole = 2.0 * reach * (length + 2.0 * reach);
        let mean = if run > 0.0 {
            Mean {
                width_um: area / run,
                space_um: ((whole - area) / run).max(0.0),
            }
        } else {
            Mean::default()
        };
        (mean, nets)
    }
}

/// Where to look for metal around the stretch `t0..t1` of `wire`: on the layer `slot`, within `across` um of the middle
/// of the wire and `more` um past the ends of the stretch.
fn box_around(
    wire: &Wire,
    (t0, t1): (Dbu, Dbu),
    tech: &Tech,
    [across, more]: [f64; 2],
) -> AABB<[i64; 2]> {
    let (out, more) = (units(tech, across), units(tech, more));
    let fixed = i64::from(wire.fixed);
    window(
        wire.horiz,
        (i64::from(t0) - more, i64::from(t1) + more),
        (fixed - out, fixed + out),
    )
}

/// The stretch `t0..t1` of a wire with `more` um on both sides, and as far as an end at its low or high side looks: `back`
/// um along the wire from it and `past` um beyond it.
fn with_ends(
    (t0, t1): (Dbu, Dbu),
    (ends, [back, past]): ([bool; 2], [f64; 2]),
    more: f64,
    tech: &Tech,
) -> (Dbu, Dbu) {
    let units = |um: f64| Dbu::try_from(units(tech, um)).unwrap_or(0);
    let more = units(more);
    let (mut low, mut high) = (t0.saturating_sub(more), t1.saturating_add(more));
    if ends[0] {
        low = low.min(t0.saturating_sub(units(past)));
        high = high.max(t0.saturating_add(units(back)));
    }
    if ends[1] {
        low = low.min(t1.saturating_sub(units(back)));
        high = high.max(t1.saturating_add(units(past)));
    }
    (low, high)
}

/// A length in database units, rounded up.
fn units(tech: &Tech, um: f64) -> i64 {
    #[allow(clippy::cast_possible_truncation, reason = "far below 2^53")]
    let v = (um * tech.dbu).ceil().min(1e9) as i64;
    v
}

/// The metal on the layer `slot` that touches `q`. The strips of the nets come first: where two shapes lie on each other,
/// the first one counts.
fn metal_in(q: AABB<[i64; 2]>, (strips, cells): (&Strips, &Cells), slot: usize) -> Vec<Strip> {
    let mut found = Vec::new();
    for tree in strips.trees.get(slot).into_iter().flatten() {
        found.extend(tree.locate_in_envelope_intersecting(q));
    }
    cells.each(slot, rect_of(q), &mut |s| found.push(s));
    found
}

/// Metal as the questions for a wire have it: across from its middle, and along it from `begin`.
fn places(wire: &Wire, begin: Dbu, tech: &Tech, metal: &[Strip]) -> Shapes {
    let fixed = i64::from(wire.fixed);
    let middle = tech.um(2 * fixed - 2 * i64::from(wire.width / 2) + i64::from(wire.width)) / 2.0;
    let begin = tech.um(i64::from(begin));
    let from = |(a, b): (Dbu, Dbu), zero: f64| [a, b].map(|v| tech.um(i64::from(v)) - zero);
    let shape = |s: &Strip| {
        let (along, across) = side_of(wire.horiz, s.rect);
        Shape {
            across: from(across, middle),
            along: from(along, begin),
        }
    };
    Shapes {
        rects: metal.iter().map(shape).collect(),
        masks: metal.iter().map(|s| s.mask).collect(),
        nets: metal.iter().map(|s| s.net).collect(),
    }
}

/// The pieces of a wire that `t0..t1` overlaps, with the overlap; the end pieces reach to the
/// ends of the metal, so that the parts add up to the whole.
fn parts(pieces: &[Piece], t0: Dbu, t1: Dbu) -> impl Iterator<Item = (&Piece, i64)> {
    let last = pieces.len() - 1;
    let from = pieces.partition_point(|p| p.c1 <= t0).min(last);
    pieces[from..].iter().enumerate().map_while(move |(k, p)| {
        let k = from + k;
        let s0 = if k == 0 { t0 } else { p.c0.max(t0) };
        let s1 = if k == last { t1 } else { p.c1.min(t1) };
        (s0 < s1).then(|| (p, i64::from(s1) - i64::from(s0)))
    })
}

/// The metal on one side of a piece.
#[derive(Default)]
struct Side {
    /// Two metals away, and whether it is known: else it is a plate.
    second: Shapes,
    is_metal: bool,
    /// Why it is a plate although there is metal.
    plate: Option<&'static str>,
    /// The wires three metals away with the area of each net, where they matter; else a plate.
    third: Option<(Mean, BTreeMap<NetId, f64>)>,
}

/// How far a question looks on one side.
#[derive(Clone, Copy, Debug)]
struct Look {
    /// On the next layer, across and along in um.
    next: [f64; 2],
    /// There along the line of the wire only; 0 along without an end.
    line: [f64; 2],
    second: Beyond,
}

/// The metal around a window on one side.
#[derive(Default)]
struct Found {
    /// On the next layer, with the net of each rectangle.
    next: Vec<Near>,
    nets: Vec<NetId>,
    /// Two metals away.
    second: Option<Shapes>,
}

/// The metal of the next layers around a stretch of a strip, taken for the ends of its neighbours.
struct Taken {
    along: (Dbu, Dbu),
    /// How far it was looked for.
    looks: [Look; 2],
    found: [Found; 2],
}

impl Taken {
    /// Whether it has all metal around the whole stretch `along` that pieces with these looks need.
    fn has(&self, along: (Dbu, Dbu), looks: &[[Look; 2]]) -> bool {
        let within = |a: [f64; 2], b: [f64; 2]| a[0] <= b[0] && a[1] <= b[1];
        let one = |(l, t): (&Look, &Look)| {
            within(l.next, t.next) && (l.line[1] <= 0.0 || within(l.line, t.line))
        };
        self.along == along && looks.iter().all(|l| l.iter().zip(&self.looks).all(one))
    }
}

/// What a model is told of the metal around a piece, whose place in its window and length is `at`.
fn asked<'a>(found: &'a [Found; 2], sides: &'a [Side; 2], at: [f64; 2]) -> Around<'a> {
    let sides = sides.each_ref();
    Around {
        length_um: at[1],
        from_um: at[0],
        next: found.each_ref().map(|f| f.next.as_slice()),
        second: sides.map(|s| s.is_metal.then_some(s.second.rects.as_slice())),
        third: sides.map(|s| s.third.as_ref().map(|t| t.0)),
    }
}

/// A capacitance by net, that to ground with [`GROUND`]. The net itself is not in it.
struct Shared {
    all: Vec<(NetId, f64)>,
    /// What of it goes to the neighbour on the left and on the right.
    beside: [(NetId, f64); 2],
    /// See [`WireCap::nearest`].
    nearest: [bool; 2],
}

/// Gives `all` to nets by their weights, and to ground without any.
fn spread<'a>(
    all: f64,
    weights: impl Iterator<Item = (NetId, &'a f64)> + Clone,
    out: &mut Vec<(NetId, f64)>,
) {
    let sum: f64 = weights.clone().map(|w| w.1).sum();
    if sum > 0.0 {
        out.extend(weights.map(|(net, w)| (net, all * (w / sum))));
    } else {
        out.push((GROUND, all));
    }
}

/// The pieces without an answer: one issue per kind, layer and reason, with the length and the
/// first question.
#[derive(Default)]
struct Gaps(BTreeMap<(IssueKind, usize, &'static str), (String, i64)>);

impl Gaps {
    fn add(&mut self, kind: IssueKind, slot: usize, why: &'static str, len: i64, q: &Line) {
        let e = self.0.entry((kind, slot, why)).or_insert_with(|| {
            let side = |n: Option<Neighbour>| {
                n.map_or("no neighbour".to_owned(), |n| {
                    format!("a gap of {} um", n.gap_um)
                })
            };
            (
                format!(
                    "a width of {} um, {} on the left and {} on the right",
                    q.width_um,
                    side(q.left),
                    side(q.right)
                ),
                0,
            )
        });
        e.1 += len;
    }
}

/// The coupling capacitance of a net while it is summed, by node and other net.
type Couplings = BTreeMap<(u32, NetId), f64>;

/// What the wires of a net read, and what is summed over them.
struct Net<'a> {
    run: &'a ModelRun<'a>,
    id: NetId,
    tech: &'a Tech,
    strips: &'a Strips,
    cells: &'a Cells,
    /// The capacitance of the strips so far in the order of the work: the node, the other net or
    /// [`GROUND`], and the value in fF.
    log: Vec<(u32, NetId, f64)>,
    cover: BTreeMap<usize, Cover>,
    gaps: Gaps,
    /// The number of wire ends that the model has no number for, by layer and reason.
    no_ends: BTreeMap<(usize, &'static str), i64>,
    /// The ends whose length has no number, though it had one when all strips were asked for.
    no_length: BTreeMap<(usize, &'static str), i64>,
    /// The same for the ends of neighbours that act as drawn.
    no_past: BTreeMap<(usize, &'static str), i64>,
    /// Whether the length of an end is not known.
    end_without_length: bool,
    /// What the model has of the next layers for the strip that is asked for.
    taken: Option<Taken>,
    /// The ends that were asked for without the metal ahead of them.
    no_front: BTreeMap<(usize, &'static str), i64>,
    /// What this task asks with.
    scratch: Scratch,
}

/// How far to look for metal that faces the end of a neighbour, over the furthest reach past an end. Metal this far away
/// changes a reach by 0.4 %.
const FACES: i64 = 40;

/// The strips of a net that are one task, and the tasks whose results are held at a time.
const STRIPS: usize = 64;
const TASKS: usize = 256;

/// The capacitance of one net, and the resistance of its wires, which is added to the resistors
/// of `graph`.
pub(crate) fn net_caps(
    run: &ModelRun<'_>,
    graph: &mut Graph,
    net: NetId,
    tech: &Tech,
    (strips, cells): (&Strips, &Cells),
    issues: &mut Vec<Issue>,
) -> NetCaps {
    let mut n = Net {
        run,
        id: net,
        tech,
        strips,
        cells,
        log: Vec::new(),
        cover: BTreeMap::new(),
        gaps: Gaps::default(),
        no_ends: BTreeMap::new(),
        no_length: BTreeMap::new(),
        no_past: BTreeMap::new(),
        end_without_length: false,
        taken: None,
        no_front: BTreeMap::new(),
        scratch: Scratch::default(),
    };
    let mut gnd = vec![0.0; graph.nodes.len()];
    let mut couple = Couplings::new();
    for (i, range) in currents(graph) {
        let wire = &graph.wires[i];
        let as_drawn = LayerEnd {
            widths: tech.layers[wire.layer.index()].end.widths,
            ..LayerEnd::default()
        };
        // The shapes of cells can lie on the wire and change no etch of it.
        let spans = spans(
            wire,
            net,
            tech,
            (strips, None),
            (as_drawn, [false; 2]),
            &mut |_| 0,
        );
        n.wire_res(
            wire,
            range,
            &graph.pieces[i],
            &spans,
            &mut graph.res,
            issues,
        );
    }
    // A supply net can have most of the strips of a design, so the strips of one net are several
    // tasks. Their values are added in the order of the strips: the sums have the same bits as
    // those of one task.
    let list = own(graph, net, strips);
    let chunks: Vec<&[Own]> = list.chunks(STRIPS).collect();
    for group in chunks.chunks(TASKS) {
        let made = try_map(group, |_, chunk| Ok(n.of_strips(chunk)));
        for part in made.into_iter().flatten() {
            n.add(part, &mut gnd, &mut couple);
        }
    }
    for (kind, ends) in [
        (IssueKind::ModelNoEnd, n.no_ends),
        (IssueKind::ModelNoLength, n.no_length),
        (IssueKind::ModelNoPast, n.no_past),
        (IssueKind::ModelNoFront, n.no_front),
    ] {
        for ((slot, why), count) in ends {
            let what = format!("{}: {why}", tech.layers[slot].name);
            issues.push(Issue::new(kind, what).with_length(count));
        }
    }
    for ((kind, slot, why), (first, len)) in n.gaps.0 {
        issues.push(
            Issue::new(kind, format!("{}: {why}", tech.layers[slot].name))
                .with_detail(first)
                .with_length(len),
        );
    }
    let below = settle(&mut gnd, &mut couple);
    let walls = cut_walls(run, &graph.cuts, (net, tech), (strips, cells), issues);
    share_cuts(&walls, &mut gnd, &mut couple);
    let mut couplings = Vec::with_capacity(couple.len());
    for ((node, net), ff) in couple {
        if ff < LEAST {
            gnd[node as usize] += ff;
        } else {
            couplings.push(Coupling { node, net, ff });
        }
    }
    NetCaps {
        gnd,
        couplings,
        cover: n.cover,
        below,
        end_without_length: n.end_without_length,
    }
}

/// The wires with pieces, by index, and the part of each that counts for its resistance: from one
/// end of the metal to the other, but only from the first or to the last node where the metal past
/// it lies on another wire of the net. So the metal of a joint counts once.
fn currents(graph: &Graph) -> Vec<(usize, (Dbu, Dbu))> {
    let mut out: Vec<(usize, (Dbu, Dbu))> = graph
        .wires
        .iter()
        .enumerate()
        .filter(|(i, _)| !graph.pieces[*i].is_empty())
        .map(|(i, w)| (i, w.reach()))
        .collect();
    out.sort_by_key(|o| (graph.wires[o.0].layer, o.0));
    for list in out.chunk_by_mut(|a, b| graph.wires[a.0].layer == graph.wires[b.0].layer) {
        let rects: Vec<Rect> = list.iter().map(|o| graph.wires[o.0].rect).collect();
        pairs_within(&rects, |a, b| {
            for (own, other) in [(a, b), (b, a)] {
                let wire = &graph.wires[list[own].0];
                let (along, across) = side_of(wire.horiz, rects[own]);
                let (o, c) = side_of(wire.horiz, rects[other]);
                if c.0 >= across.1 || c.1 <= across.0 {
                    continue;
                }
                let range = &mut list[own].1;
                if o.0 < wire.lo && o.1 > along.0 {
                    range.0 = wire.lo;
                }
                if o.1 > wire.hi && o.0 < along.1 {
                    range.1 = wire.hi;
                }
            }
        });
    }
    out
}

/// The question about the stretch `s` of `wire`.
fn line(tech: &Tech, wire: &Wire, metal: Option<u8>, s: &Span) -> Line {
    let side = |b: Option<Beside>| {
        b.map(|b| Neighbour {
            gap_um: tech.um(b.gap),
            width_um: tech.um(b.width),
            mask: if b.mask == EITHER {
                other_mask(wire.mask)
            } else {
                b.mask
            },
        })
    };
    Line {
        metal: metal.unwrap_or(0),
        width_um: tech.um(i64::from(wire.width)),
        mask: wire.mask,
        left: side(s.left),
        right: side(s.right),
    }
}

/// Why the model cannot be asked about `q`, if it cannot.
fn cannot_ask(q: &Line) -> Result<(), &'static str> {
    let masks = [
        Some(q.mask),
        q.left.map(|n| n.mask),
        q.right.map(|n| n.mask),
    ];
    if q.metal == 0 {
        Err(NO_METAL)
    } else if masks.into_iter().flatten().any(|m| usize::from(m) >= MASKS) {
        Err(HIGH_MASK)
    } else {
        Ok(())
    }
}

fn length(t0: Dbu, t1: Dbu) -> i64 {
    i64::from(t1) - i64::from(t0)
}

impl Net<'_> {
    /// The capacitance of some strips, as a net of its own.
    fn of_strips(&self, list: &[Own]) -> Self {
        let mut n = Self {
            log: Vec::new(),
            cover: BTreeMap::new(),
            gaps: Gaps::default(),
            no_ends: BTreeMap::new(),
            no_length: BTreeMap::new(),
            no_past: BTreeMap::new(),
            end_without_length: false,
            taken: None,
            no_front: BTreeMap::new(),
            scratch: self.run.scratch(),
            run: self.run,
            id: self.id,
            tech: self.tech,
            strips: self.strips,
            cells: self.cells,
        };
        for strip in list {
            let bare = bare(&strip.wire, self.id, self.cells);
            let end = self.tech.layers[strip.wire.layer.index()].end;
            let spans = spans(
                &strip.wire,
                self.id,
                self.tech,
                (self.strips, Some(self.cells)),
                (end, strip.strip.stops),
                &mut |of| n.acts_past(strip, end, of),
            );
            n.wire_cap(strip, &spans, &bare);
            n.taken = None;
        }
        self.run.give_back(std::mem::take(&mut n.scratch));
        n
    }

    /// How far a neighbour of `wire` acts past its end, in database units: not at all where the model has no answer, which
    /// is counted.
    fn acts_past(&mut self, strip: &Own, end: LayerEnd, of: &EndOf) -> i64 {
        let (tech, wire) = (self.tech, &strip.wire);
        let slot = wire.layer.index();
        let Some(metal) = tech.layers[slot].metal else {
            return 0;
        };
        if let Some(why) = end.unknown {
            *self.no_past.entry((slot, why)).or_insert(0) += 1;
            return 0;
        }
        // A gap below the least one has no answer.
        let beside = of.beside.map(|b| {
            b.map(|b| Beside {
                gap: b.gap.max(end.least_gap),
                ..b
            })
        });
        let [left, right] = beside;
        let (t0, t1) = wire.reach();
        let q = line(
            tech,
            wire,
            Some(metal),
            &Span {
                t0,
                t1,
                left,
                right,
            },
        );
        if let Err(why) = cannot_ask(&q) {
            *self.no_past.entry((slot, why)).or_insert(0) += 1;
            return 0;
        }
        let ahead = self.faces(wire, of, FACES * end.reach);
        self.take(strip, metal, of.at);
        let Some(taken) = &self.taken else {
            return 0;
        };
        let from = |t: Dbu| tech.um(i64::from(t) - of.at);
        let asked = NeighbourEnd {
            right: of.right,
            next: taken.found.each_ref().map(|f| f.next.as_slice()),
            from_um: -from(taken.along.0),
            wire_um: [t0, t1].map(from),
            ahead_um: ahead.map(|d| tech.um(d)),
        };
        let answer = self.run.model.past_end(&q, &asked, &mut self.scratch);
        let why = match answer {
            Ok(um) if um.is_finite() => {
                #[allow(clippy::cast_possible_truncation, reason = "far below 2^53")]
                let past = (um * tech.dbu).round() as i64;
                return past.clamp(-end.reach, end.reach);
            }
            Ok(_) => BAD_VALUE,
            Err(e) => e.reason,
        };
        *self.no_past.entry((slot, why)).or_insert(0) += 1;
        0
    }

    /// Takes the metal of the next layers for a neighbour's end at `at`, unless it is there: around the whole strip when that
    /// is no longer than a window, so that its pieces need no other, or else around the part of it that has the end. It is
    /// looked for as far as the strip without neighbours does, which shield it.
    fn take(&mut self, strip: &Own, metal: u8, at: i64) {
        let wire = &strip.wire;
        let (lo, hi) = wire.reach();
        let most = longest(self.tech, Some(metal));
        let along = if length(lo, hi) <= most {
            (lo, hi)
        } else {
            // The metal within 2 c0 of the end counts, a tenth of what an end reaches.
            let far = self
                .run
                .model
                .tip_reach(metal)
                .into_iter()
                .fold(0.0, f64::max);
            let more = units(self.tech, 0.1 * far);
            let last = (length(lo, hi) - 1) / most;
            let part = (at - i64::from(lo)).div_euclid(most).clamp(0, last);
            let begin = i64::from(lo) + part * most;
            let to = |v: i64| Dbu::try_from(v.clamp(i64::from(lo), i64::from(hi))).unwrap_or(lo);
            (to(begin - more), to(begin + most + more))
        };
        if self.taken.as_ref().is_some_and(|t| t.along == along) {
            return;
        }
        let (left, right) = (None, None);
        let (t0, t1) = along;
        let whole = Span {
            t0,
            t1,
            left,
            right,
        };
        let q = line(self.tech, wire, Some(metal), &whole);
        let stops = strip.strip.stops;
        let ends = [t0 == lo && stops[0], t1 == hi && stops[1]];
        let looks = self.looks(&q, ends.contains(&true));
        let found = self.window(wire, (along, ends), metal, &[looks]);
        let next = found.each_ref().map(|f| f.next.as_slice());
        self.run.model.window(metal, next, &mut self.scratch);
        self.taken = Some(Taken {
            along,
            looks,
            found,
        });
    }

    /// How far it is from the end of a neighbour to the next metal in line with it, within `far`.
    fn faces(&self, wire: &Wire, of: &EndOf, far: i64) -> Option<i64> {
        let along = if of.high {
            (of.at, of.at + far)
        } else {
            (of.at - far, of.at)
        };
        let q = window(wire.horiz, along, of.across);
        let found = metal_in(q, (self.strips, self.cells), wire.layer.index());
        let away = |s: &Strip| {
            let (along, across) = side_of(wire.horiz, s.rect);
            if i64::from(across.0) >= of.across.1 || i64::from(across.1) <= of.across.0 {
                return None;
            }
            // An end is where the process puts it.
            let longer = |k: usize| {
                let along = s.horiz == wire.horiz;
                if along { s.past()[k] } else { 0 }
            };
            let (from, to) = if of.high {
                let (a, b) = (i64::from(along.0) - longer(0), i64::from(along.1));
                (a - of.at, b - of.at)
            } else {
                let (a, b) = (i64::from(along.1) + longer(1), i64::from(along.0));
                (of.at - a, of.at - b)
            };
            // What lies at the end and behind it is the neighbour itself.
            (from >= 0 && to > 0).then_some(from)
        };
        found.iter().filter_map(away).min()
    }

    /// Adds what the next strips have: the values to `gnd` and `couple`, and the counts.
    fn add(&mut self, other: Self, gnd: &mut [f64], couple: &mut Couplings) {
        for (node, net, ff) in other.log {
            if net == GROUND {
                gnd[node as usize] += ff;
            } else {
                *couple.entry((node, net)).or_insert(0.0) += ff;
            }
        }
        for (slot, c) in other.cover {
            self.cover.entry(slot).or_default().add(&c);
        }
        // The text of a gap is that of the first one.
        for (key, (first, len)) in other.gaps.0 {
            self.gaps.0.entry(key).or_insert_with(|| (first, 0)).1 += len;
        }
        self.end_without_length |= other.end_without_length;
        let of = [
            (&mut self.no_ends, other.no_ends),
            (&mut self.no_length, other.no_length),
            (&mut self.no_past, other.no_past),
            (&mut self.no_front, other.no_front),
        ];
        for (all, more) in of {
            for (key, n) in more {
                *all.entry(key).or_insert(0) += n;
            }
        }
    }

    /// Adds the resistance of the part `range` of a wire to the resistors of its pieces.
    fn wire_res(
        &mut self,
        wire: &Wire,
        range: (Dbu, Dbu),
        pieces: &[Piece],
        spans: &[Span],
        res: &mut [(u32, u32, f64)],
        issues: &mut Vec<Issue>,
    ) {
        let slot = wire.layer.index();
        for s in spans {
            let (t0, t1) = (s.t0.max(range.0), s.t1.min(range.1));
            if t0 >= t1 {
                continue;
            }
            let q = line(self.tech, wire, self.tech.layers[slot].metal, s);
            let answer =
                cannot_ask(&q).and_then(|()| match self.run.model.wire_res(&q, self.run.temp_c) {
                    Ok(r) if usable(r) => Ok(r),
                    Ok(_) => Err(BAD_VALUE),
                    Err(e) => Err(e.reason),
                });
            let r = answer.unwrap_or_else(|why| {
                let len = length(t0, t1);
                self.cover.entry(slot).or_default().no_res += len;
                self.gaps.add(IssueKind::ModelNoRes, slot, why, len, &q);
                library_res(self.tech, wire, issues)
            });
            for (p, len) in parts(pieces, t0, t1) {
                res[p.res as usize].2 += self.tech.um(len) * r;
            }
        }
    }

    /// How far the questions about some pieces of a wire look on each side: on the next layer, along the line of the
    /// wire there at an end of it, and two metals away.
    fn looks(&mut self, q: &Line, tip: bool) -> [Look; 2] {
        let model = self.run.model;
        let next = model.next_reach(q, &mut self.scratch);
        let far = if tip {
            model.tip_reach(q.metal)
        } else {
            [0.0; 2]
        };
        let second = model.second(q, &mut self.scratch);
        [0, 1].map(|k| Look {
            next: next[k],
            line: [0.5 * q.width_um, far[k]],
            second: second[k],
        })
    }

    /// The metal of the next layers around the window `along` of a wire, as far as any of its pieces looks.
    /// `ends` tells whether the metal ends at the low and at the high side of the window.
    fn window(
        &self,
        wire: &Wire,
        (along, ends): ((Dbu, Dbu), [bool; 2]),
        metal: u8,
        looks: &[[Look; 2]],
    ) -> [Found; 2] {
        let (tech, of) = (self.tech, (self.strips, self.cells));
        let next = nexts(tech, Some(metal));
        let most = |get: &dyn Fn(&Look) -> [f64; 2], k: usize| {
            let all = looks.iter().map(|l| get(&l[k]));
            all.fold([0.0_f64; 2], |a, b| [a[0].max(b[0]), a[1].max(b[1])])
        };
        let rows = self.run.model.end_rows(metal);
        [0, 1].map(|k| {
            let mut found = Found::default();
            if let Some(slot) = next[k] {
                let reach = most(&|l| l.next, k);
                let line = most(&|l| l.line, k);
                let stretch = with_ends(along, (ends, rows[k]), reach[1], tech);
                let near = box_around(wire, stretch, tech, [reach[0], 0.0]);
                let mut metal = metal_in(near, of, slot);
                if line[1] > reach[1] {
                    let more = metal_in(box_around(wire, along, tech, line), of, slot);
                    let others = more.into_iter().filter(|s| !s.envelope().intersects(&near));
                    metal.extend(others);
                }
                let of = places(wire, along.0, tech, &metal);
                let near = of.rects.into_iter().zip(of.masks);
                found.next = near.map(|(shape, mask)| Near { shape, mask }).collect();
                found.nets = of.nets;
            }
            found
        })
    }

    /// The metal two layers below and above a window of a wire, as far as any of its pieces looks.
    fn second(
        &self,
        wire: &Wire,
        along: (Dbu, Dbu),
        metal: u8,
        looks: &[[Look; 2]],
    ) -> [Option<Shapes>; 2] {
        let (tech, of) = (self.tech, (self.strips, self.cells));
        let second = seconds(tech, Some(metal));
        [0, 1].map(|k| {
            let slot = second[k]?;
            let reach = looks.iter().map(|l| match l[k].second {
                Beyond::Metal {
                    across_um,
                    along_um,
                } => [across_um, along_um],
                Beyond::Nothing | Beyond::Plate(_) => [0.0; 2],
            });
            let reach = reach.fold([0.0_f64; 2], |a, b| [a[0].max(b[0]), a[1].max(b[1])]);
            (reach[0] > 0.0).then(|| {
                let metal = metal_in(box_around(wire, along, tech, reach), of, slot);
                places(wire, along.0, tech, &metal)
            })
        })
    }

    /// The metal below and above the piece `along` of a wire, out of that of its window from `begin` on.
    fn around(
        &mut self,
        wire: &Wire,
        (begin, along): (Dbu, (Dbu, Dbu)),
        (q, looks): (&Line, &[Look; 2]),
        found: &[Found; 2],
        sides: &mut [Side; 2],
    ) {
        let (tech, of) = (self.tech, (self.strips, self.cells));
        let length_um = tech.um(length(along.0, along.1));
        let at = [tech.um(length(begin, along.0)), length_um];
        for ((side, look), found) in sides.iter_mut().zip(looks).zip(found) {
            side.plate = None;
            side.third = None;
            side.is_metal = false;
            match (look.second, &found.second) {
                (
                    Beyond::Metal {
                        across_um,
                        along_um,
                    },
                    Some(metal),
                ) => {
                    side.second.take(metal, at, [across_um, along_um]);
                    side.is_metal = true;
                }
                (Beyond::Plate(why), _) => side.plate = Some(why),
                _ => {}
            }
        }
        let far = self.run.model.third(q.metal, &asked(found, sides, at));
        let at = tech.metals.iter().position(|m| m.0 == q.metal);
        let on = [at.and_then(|i| i.checked_sub(3)), at.map(|i| i + 3)];
        for ((side, far), on) in sides.iter_mut().zip(far).zip(on) {
            if let (Some(reach), Some(on)) = (far, on.and_then(|i| tech.metals.get(i))) {
                let q = box_around(wire, along, tech, [reach; 2]);
                let shapes = places(wire, along.0, tech, &metal_in(q, of, on.1));
                side.third = Some(shapes.mean(reach, length_um));
            }
        }
    }

    /// The answer of the model by net, in fF per um, or why there is none.
    fn capacitance(
        &mut self,
        q: &Line,
        s: &Span,
        (found, sides): (&[Found; 2], &[Side; 2]),
        at: [f64; 2],
    ) -> Result<Shared, &'static str> {
        let model = self.run.model;
        self.scratch.forget();
        let answer = model.capacitance(q, &asked(found, sides, at), &mut self.scratch);
        let c = answer.map_err(|e| e.reason)?;
        let next = self.scratch.next.iter().flatten();
        if !c.usable() || !next.copied().all(usable) {
            return Err(BAD_VALUE);
        }
        Ok(self.shared(&c, s, (found, sides)))
    }

    /// An answer of the model, whose capacitance to each rectangle is in the scratch, by net.
    fn shared(&self, c: &WireCap, s: &Span, (found, sides): (&[Found; 2], &[Side; 2])) -> Shared {
        let mut out = vec![(GROUND, c.below.ground + c.above.ground)];
        // A value for a neighbour that is not there is ground.
        let beside =
            [(s.left, c.left), (s.right, c.right)].map(|(b, v)| (b.map_or(GROUND, |b| b.net), v));
        out.extend(beside);
        let given = self.scratch.next.iter().zip(&self.scratch.parts);
        let sides = found.iter().zip(sides);
        for ((cap, (found, side)), (next, parts)) in
            [&c.below, &c.above].into_iter().zip(sides).zip(given)
        {
            let LayerCap {
                crossing,
                behind,
                third,
                ..
            } = *cap;
            let here = found.nets.iter().copied().zip(next.iter().copied());
            out.extend(here.filter(|(_, v)| *v != 0.0));
            if next.len() != found.nets.len() || next.is_empty() {
                // The model does not say to which metal it goes.
                out.push((GROUND, crossing));
            }
            let shapes = side.second.nets.iter().filter(|_| side.is_metal);
            spread(behind, shapes.copied().zip(parts), &mut out);
            let wires = side.third.iter().flat_map(|t| &t.1);
            spread(third, wires.map(|(net, area)| (*net, area)), &mut out);
        }
        out.retain(|(net, v)| *net != self.id && *v != 0.0);
        // Stable, so the sums are in the order of the shapes.
        out.sort_by_key(|(net, _)| *net);
        out.dedup_by(|b, a| {
            let same = a.0 == b.0;
            if same {
                a.1 += b.1;
            }
            same
        });
        Shared {
            nearest: c.nearest,
            all: out,
            beside: beside.map(|(net, v)| (net, if net == self.id { 0.0 } else { v })),
        }
    }

    /// Counts `len` of a wire by what is odd about its neighbours; `either` tells whether metal without a
    /// mask crosses it.
    fn count(&mut self, slot: usize, s: &Span, len: i64, either: bool) {
        let beside = || [s.left, s.right].into_iter().flatten();
        let cover = self.cover.entry(slot).or_default();
        if beside().any(|b| b.raised) {
            cover.least_gap += len;
        }
        if beside().any(|b| b.close) {
            cover.close += len;
        }
        if either || beside().any(|b| b.mask == EITHER) {
            cover.either += len;
        }
    }

    /// Counts `len` of a wire where metal two metals away is a plate.
    fn plates(&mut self, sides: &[Side; 2], slot: usize, len: i64, q: &Line) {
        let kinds = [IssueKind::ModelPlateBelow, IssueKind::ModelPlateAbove];
        for (side, kind) in sides.iter().zip(kinds) {
            if let Some(why) = side.plate {
                self.gaps.add(kind, slot, why, len, q);
            }
        }
    }

    /// Adds the capacitance of a strip to its nodes and to the couplings of the net, piece by piece. The
    /// ends of `strip.wire` are those of the metal (see `strips.rs`).
    fn wire_cap(&mut self, strip: &Own, spans: &[Span], outside: &Outside) {
        let wire = &strip.wire;
        let slot = wire.layer.index();
        let metal = self.tech.layers[slot].metal;
        let (lo, hi) = wire.reach();
        self.cover.entry(slot).or_default().length += length(lo, hi);
        if metal.is_none() {
            for s in spans {
                let (len, q) = (length(s.t0, s.t1), line(self.tech, wire, metal, s));
                self.cover.entry(slot).or_default().no_cap += len;
                self.gaps
                    .add(IssueKind::ModelNoCap, slot, NO_METAL, len, &q);
            }
            return;
        }
        let most = longest(self.tech, metal);
        let all: Vec<(Dbu, Dbu, &Span)> = pieces(spans, most).collect();
        let mut sides: [Side; 2] = Default::default();
        let mut next = 0;
        while next < all.len() {
            // A window is some pieces in a row; their metal is looked up once.
            let first = next;
            let begin = all[first].0;
            while next < all.len() && (next == first || length(begin, all[next].1) <= most) {
                next += 1;
            }
            self.pieces(strip, outside, &all[first..next], &mut sides);
        }
    }

    /// Adds the pieces of one window of a strip.
    fn pieces(
        &mut self,
        strip: &Own,
        outside: &Outside,
        window: &[(Dbu, Dbu, &Span)],
        sides: &mut [Side; 2],
    ) {
        let wire = &strip.wire;
        let slot = wire.layer.index();
        let metal = self.tech.layers[slot].metal;
        let (lo, hi) = wire.reach();
        let lines: Vec<Line> = window
            .iter()
            .map(|(_, _, s)| line(self.tech, wire, metal, s))
            .collect();
        let mut looks = Vec::with_capacity(lines.len());
        for (q, (t0, t1, _)) in lines.iter().zip(window) {
            let ends = [*t0 == lo, *t1 == hi].into_iter().zip(strip.strip.stops);
            let tip = ends.into_iter().any(|(at, stop)| at && stop);
            looks.push(self.looks(q, tip));
        }
        let (begin, end) = (window[0].0, window[window.len() - 1].1);
        let stops = strip.strip.stops;
        let ends = [begin == lo && stops[0], end == hi && stops[1]];
        let along = ((begin, end), ends);
        let number = metal.unwrap_or(0);
        let model = self.run.model;
        let taken = self.taken.take().filter(|t| t.has((begin, end), &looks));
        let mut found = if let Some(taken) = taken {
            taken.found
        } else {
            let found = self.window(wire, along, number, &looks);
            let next = found.each_ref().map(|f| f.next.as_slice());
            model.window(number, next, &mut self.scratch);
            found
        };
        let second = self.second(wire, (begin, end), number, &looks);
        for (found, second) in found.iter_mut().zip(second) {
            found.second = second;
        }
        for ((&(t0, t1, s), q), looks) in window.iter().zip(&lines).zip(&looks) {
            let len = length(t0, t1);
            let mut either = false;
            let answer = cannot_ask(q).and_then(|()| {
                self.around(wire, (begin, (t0, t1)), (q, looks), &found, sides);
                let at = [self.tech.um(length(begin, t0)), self.tech.um(len)];
                let over = over_it(&found, q.width_um, at);
                either = over.contains(&EITHER);
                if over
                    .iter()
                    .any(|m| *m != EITHER && usize::from(*m) >= MASKS)
                {
                    return Err(HIGH_MASK);
                }
                self.capacitance(q, s, (&found, sides), at)
            });
            self.count(slot, s, len, either);
            let per_um = match answer {
                Ok(found) => found,
                Err(why) => {
                    self.cover.entry(slot).or_default().no_cap += len;
                    self.gaps.add(IssueKind::ModelNoCap, slot, why, len, q);
                    continue;
                }
            };
            let nearest = &mut self.cover.entry(slot).or_default().nearest;
            for (sum, _) in nearest.iter_mut().zip(per_um.nearest).filter(|n| n.1) {
                *sum += len;
            }
            self.plates(sides, slot, len, q);
            for &(b0, b1, free) in outside.over(t0, t1) {
                for (nodes, len) in strip.over(t0.max(b0), t1.min(b1)) {
                    self.give(nodes, (self.tech.um(len), free), &per_um);
                }
            }
            for (k, at) in [t0 == lo, t1 == hi].into_iter().enumerate() {
                if let Some(node) = strip.ends()[k]
                    && at
                    && strip.strip.stops[k]
                    && outside.ends[k].width > 0.0
                {
                    let high = k == 1;
                    let (front, nets) = self.front(wire, high, t0);
                    let tip = Tip {
                        at_end: high,
                        front: &front,
                        run_um: self.tech.um(length(lo, hi)),
                        ahead: ahead(
                            (self.strips, self.cells),
                            &strip.strip,
                            slot,
                            high,
                            self.tech,
                        ),
                    };
                    let free = outside.ends[k];
                    self.tip((node, free), (q, &tip), (s, &found, sides), &nets);
                    // An end without a number was counted with those of all strips.
                    if strip.strip.longer[k].is_some() {
                        self.longer((node, free), q, &tip, &per_um);
                    } else {
                        self.end_without_length = true;
                    }
                }
            }
        }
    }

    /// The metal of its own layer past an end of a wire, along it from `begin`, with the net of each rectangle.
    fn front(&self, wire: &Wire, high: bool, begin: Dbu) -> (Vec<Near>, Vec<NetId>) {
        let slot = wire.layer.index();
        let metal = self.tech.layers[slot].metal.unwrap_or(0);
        let reach = self.run.model.front_reach(metal);
        let mut out = (Vec::new(), Vec::new());
        if reach.iter().any(|r| *r <= 0.0) {
            return out;
        }
        #[allow(clippy::cast_possible_truncation, reason = "far below 2^53")]
        let [out_to, far] = reach.map(|um| (um * self.tech.dbu).ceil().min(1e9) as i64);
        let (lo, hi) = wire.reach();
        let tip = i64::from(if high { hi } else { lo });
        let range = if high {
            (tip, tip + far)
        } else {
            (tip - far, tip)
        };
        let own = across_of(wire);
        let middle = self.tech.um(own.0 + own.1) / 2.0;
        let begin = self.tech.um(i64::from(begin));
        let q = window(wire.horiz, range, (own.0 - out_to, own.1 + out_to));
        let mut list: Vec<InFront> = Vec::new();
        let mut add = |s: &Strip| {
            let (along, across) = side_of(wire.horiz, s.rect);
            let mut along = [i64::from(along.0), i64::from(along.1)];
            let past = if high {
                along[0] >= tip
            } else {
                along[1] <= tip
            };
            // Only an end that runs towards the wire moves along it.
            let more = s.past()[usize::from(!high)];
            let drawn = along;
            if past && s.horiz == wire.horiz {
                along[usize::from(!high)] += if high { -more } else { more };
            }
            // Seen from the tip, whatever the direction.
            let from_tip = |[a, b]: [i64; 2]| {
                if high {
                    [a - tip, b - tip]
                } else {
                    [tip - b, tip - a]
                }
            };
            list.push(InFront {
                away: from_tip(drawn),
                across: [i64::from(across.0), i64::from(across.1)],
                net: s.net,
                along,
                mask: s.mask,
                past,
            });
        };
        for tree in self.strips.trees.get(slot).into_iter().flatten() {
            tree.locate_in_envelope_intersecting(q).for_each(&mut add);
        }
        self.cells.each(slot, rect_of(q), &mut |s| add(&s));
        let least = self.tech.layers[slot].end.least_gap;
        for (m, across) in not_going_on(list, least) {
            out.0.push(Near {
                shape: Shape {
                    across: across.map(|v| self.tech.um(v) - middle),
                    along: m.along.map(|v| self.tech.um(v) - begin),
                },
                mask: m.mask,
            });
            out.1.push(m.net);
        }
        out
    }

    /// Counts an end of a wire that the model has no number for.
    fn count_ends(&mut self, slot: usize, why: &'static str) {
        *self.no_ends.entry((slot, why)).or_insert(0) += 1;
    }

    /// Adds what is free of the capacitance of an end to its node. The piece there is the last one that the model was
    /// asked for.
    fn tip(
        &mut self,
        (node, free): (u32, Free),
        (q, tip): (&Line, &Tip<'_>),
        (s, found, sides): (&Span, &[Found; 2], &[Side; 2]),
        front: &[NetId],
    ) {
        self.scratch.next.iter_mut().for_each(Vec::clear);
        self.scratch.front.clear();
        self.scratch.no_front = None;
        let answer = self.run.model.tip(q, tip, &mut self.scratch);
        let answer = answer.map_err(|e| e.reason).and_then(|t| {
            let next = self.scratch.next.iter().flatten();
            let next = next.chain(&self.scratch.front);
            let finite = t.finite() && next.copied().all(f64::is_finite);
            if finite { Ok(t) } else { Err(BAD_VALUE) }
        });
        match answer {
            Ok(t) => {
                let slot = self.tech.metals.iter().find(|m| m.0 == q.metal);
                if let (Some(why), Some(&(_, slot))) = (self.scratch.no_front, slot) {
                    *self.no_front.entry((slot, why.reason)).or_insert(0) += 1;
                }
                let mut to = self.shared(&t, s, (found, sides));
                let charges = self.scratch.front.iter().copied();
                let front = front.iter().copied().zip(charges);
                to.all.extend(front.filter(|(net, _)| *net != self.id));
                self.give([node; 2], (1.0, free), &to);
            }
            Err(why) => {
                let slot = self.tech.metals.iter().find(|m| m.0 == q.metal);
                if let Some(&(_, slot)) = slot {
                    self.count_ends(slot, why);
                }
            }
        }
    }

    /// Adds the capacitance of the length by which the metal is longer than drawn at an end, with what is around
    /// the piece there.
    fn longer(&mut self, (node, free): (u32, Free), q: &Line, tip: &Tip<'_>, per_um: &Shared) {
        let model = self.run.model;
        if !model.moves_ends(q.metal) {
            return;
        }
        let end = WireEnd {
            width_um: q.width_um,
            mask: q.mask,
            run_um: tip.run_um,
            ahead: tip.ahead,
        };
        match model.longer(q.metal, &end) {
            Ok(um) if um.is_finite() => self.give([node; 2], (um, free), per_um),
            other => {
                let slot = self.tech.metals.iter().find(|m| m.0 == q.metal);
                let why = other.map_or_else(|e| e.reason, |_| BAD_VALUE);
                if let Some(&(_, slot)) = slot {
                    *self.no_length.entry((slot, why)).or_insert(0) += 1;
                }
            }
        }
    }

    /// Adds `times` what is free of a capacitance, half to each of two nodes.
    fn give(&mut self, nodes: [u32; 2], (times, free): (f64, Free), to: &Shared) {
        for node in nodes {
            let all = to.all.iter();
            let half = all.map(|&(net, v)| (node, net, 0.5 * (free.width * times) * v));
            self.log.extend(half);
            // A side is in there by the width.
            let sides = to.beside.iter().zip(free.sides);
            let more = sides.filter(|(b, _)| b.1 != 0.0 && free.width < 1.0);
            let more =
                more.map(|(&(net, v), side)| (node, net, 0.5 * ((side - free.width) * times) * v));
            self.log.extend(more);
        }
    }
}

/// The masks of the metal on the next layers that is over or under a piece.
fn over_it(found: &[Found; 2], width: f64, [from, length]: [f64; 2]) -> Vec<u8> {
    let meets = |s: [f64; 2], lo: f64, hi: f64| s[0] < hi && s[1] > lo;
    let near = found.iter().flat_map(|f| &f.next);
    let over = near.filter(|n| {
        meets(n.shape.across, -0.5 * width, 0.5 * width)
            && meets(n.shape.along, from, from + length)
    });
    over.map(|n| n.mask).collect()
}

/// Metal of the layer of a wire at one of its ends or past it.
#[derive(Clone, Copy, Debug)]
struct InFront {
    /// Its two sides along the wire, seen from the end and away from it.
    away: [i64; 2],
    across: [i64; 2],
    net: NetId,
    /// Along the wire, where its ends are in silicon.
    along: [i64; 2],
    mask: u8,
    /// Whether all of it is past the end.
    past: bool,
}

/// What of the metal past an end is ahead of it, by its extent across the wire. Metal beside the wire that goes on
/// past the end is none: it is the neighbour still, also where another shape of its net continues it, as the
/// rail of the next cell. What sticks out of its line by less than `least` is a part of it.
fn not_going_on(mut list: Vec<InFront>, least: i64) -> Vec<(InFront, [i64; 2])> {
    list.sort_by_key(|m| (m.past, m.away, m.across, m.net, m.mask));
    // The lines that go on, and how far.
    let mut lines: Vec<(NetId, [i64; 2], i64)> = Vec::new();
    let mut out = Vec::new();
    for m in list {
        if !m.past {
            lines.push((m.net, m.across, m.away[1]));
            continue;
        }
        let mut rest = vec![m.across];
        for k in 0..lines.len() {
            let (net, line, to) = lines[k];
            let common = [line[0].max(m.across[0]), line[1].min(m.across[1])];
            if net != m.net || to < m.away[0] || common[0] >= common[1] {
                continue;
            }
            lines.push((net, common, m.away[1]));
            let cut = |r: [i64; 2]| [[r[0], r[1].min(common[0])], [r[0].max(common[1]), r[1]]];
            rest = rest.into_iter().flat_map(cut).collect();
            rest.retain(|r| r[0] < r[1]);
        }
        let goes_on = rest != [m.across];
        rest.retain(|r| !goes_on || r[1] - r[0] >= least);
        out.extend(rest.into_iter().map(|r| (m, r)));
    }
    out
}

/// What is around the cut of a via of `net` on the metal below and above.
fn at_cut(
    run: &ModelRun<'_>,
    of: &CutUse,
    (net, tech): (NetId, &Tech),
    metal: (&Strips, &Cells),
) -> Result<[AtCut; 2], &'static str> {
    let mut out = [AtCut::default(); 2];
    let Some(rect) = of.rect else {
        // The model is asked without a size, and says why it has no answer.
        return Ok(out);
    };
    let reach = run.model.cut_reach(&of.cut);
    for ((out, layer), reach) in out.iter_mut().zip(of.layers).zip(reach) {
        let slot = layer.index();
        let along_x = tech.layers[slot].along_x;
        let along_x = along_x.ok_or("a layer of the via has no direction")?;
        let site = around_cut(rect, (net, slot, along_x), metal, units(tech, reach));
        *out = AtCut {
            gaps_um: site.gaps.map(|gap| gap.map(|gap| tech.um(gap))),
            ahead_um: site.ahead.map(|gap| gap.map(|gap| tech.um(gap))),
            on_pin: site.on_pin,
            pin_frame: site.frame,
            pin_width_um: tech.um(site.width),
            past_um: site.past.map(|past| tech.um(past)),
        };
    }
    Ok(out)
}

/// The capacitance of the cuts of the vias of a net from the model, half for each of the two nodes: 0 for a model that says
/// nothing about cuts, and with an issue where it has no answer.
fn cut_walls(
    run: &ModelRun<'_>,
    cuts: &[CutUse],
    of: (NetId, &Tech),
    metal: (&Strips, &Cells),
    issues: &mut Vec<Issue>,
) -> Vec<(u32, f64)> {
    let mut out = Vec::with_capacity(2 * cuts.len());
    for c in cuts {
        let answer = at_cut(run, c, of, metal)
            .and_then(|around| run.model.cut_cap(&c.cut, &around).map_err(|e| e.reason));
        let why = match answer {
            Ok(None) => continue,
            Ok(Some(CutCap { ff, other_pin })) if usable(ff) => {
                out.extend(c.nodes.map(|n| (n, ff / 2.0)));
                if other_pin {
                    let what = format!("via {}", c.via);
                    issues.push(Issue::new(IssueKind::ModelOtherPin, what).with_length(1));
                }
                continue;
            }
            Ok(Some(_)) => BAD_VALUE,
            Err(why) => why,
        };
        let what = format!("via {}: {why}", c.via);
        issues.push(Issue::new(IssueKind::ModelNoCut, what).with_length(1));
    }
    out
}

/// Gives the capacitance of the cuts of vias to what the wires and pads at the node of each have theirs to, in the
/// same parts. A node with nothing else gives it to ground.
fn share_cuts(cuts: &[(u32, f64)], gnd: &mut [f64], couple: &mut Couplings) {
    let mut by_node: BTreeMap<u32, f64> = BTreeMap::new();
    for &(node, ff) in cuts {
        *by_node.entry(node).or_insert(0.0) += ff;
    }
    for (node, ff) in by_node {
        let all = (node, NetId::new(0))..=(node, NetId::new(u32::MAX));
        let ground = &mut gnd[node as usize];
        let sum = *ground + couple.range(all.clone()).map(|c| c.1).sum::<f64>();
        if sum > 0.0 {
            let more = 1.0 + ff / sum;
            *ground *= more;
            couple.range_mut(all).for_each(|(_, v)| *v *= more);
        } else {
            *ground += ff;
        }
    }
}

/// What is below 0 after all pieces and ends of a net are added.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Below {
    /// The number of other nets.
    pub nets: usize,
    /// Their sum, and the lowest of them, in fF.
    pub sum: f64,
    pub worst: f64,
    /// The sum to ground when it is below 0 then, in fF. The couplings of the net give it.
    pub ground: f64,
    /// The total of the net when it is below 0, in fF. Nothing is left to give it, and the net has no capacitance.
    pub total: f64,
}

/// Gives a sum to the nodes that have a part of it above 0. One node can be below 0 alone, where the end of a wire is
/// a node of its own. `sums` are those of all parts and of the ones above 0.
fn part_of(v: f64, [sum, above]: [f64; 2]) -> f64 {
    if sum > 0.0 {
        v.max(0.0) * (sum / above)
    } else {
        0.0
    }
}

/// Takes the capacitance to nets that an end brought below 0: the net gets nothing at all and ground the
/// difference. Where the sum to ground is then below 0 itself it is 0, and the couplings give what is missing, each by
/// its size. So the total stays, unless it is below 0.
fn settle(gnd: &mut [f64], couple: &mut Couplings) -> Below {
    let mut out = Below::default();
    if couple.values().all(|v| *v >= 0.0) && gnd.iter().all(|v| *v >= 0.0) {
        return out;
    }
    let add = |sum: &mut [f64; 2], v: f64| {
        sum[0] += v;
        sum[1] += v.max(0.0);
    };
    let mut sums: BTreeMap<NetId, [f64; 2]> = BTreeMap::new();
    for (&(_, net), &v) in &*couple {
        add(sums.entry(net).or_default(), v);
    }
    for sum in sums.values().map(|s| s[0]).filter(|s| *s < -LEAST) {
        out.nets += 1;
        out.sum += sum;
        out.worst = out.worst.min(sum);
    }
    for (&(node, net), v) in couple.iter_mut() {
        let sum = sums[&net];
        if sum[0] < 0.0 {
            gnd[node as usize] += *v;
        }
        *v = part_of(*v, sum);
    }
    let mut ground = [0.0; 2];
    for v in gnd.iter() {
        add(&mut ground, *v);
    }
    if ground[0] < -LEAST {
        out.ground = ground[0];
    }
    for v in gnd.iter_mut() {
        *v = part_of(*v, ground);
    }
    if ground[0] < 0.0 {
        let all: f64 = couple.values().sum();
        let total = all + ground[0];
        if total < -LEAST {
            out.total = total;
        }
        for v in couple.values_mut() {
            *v = part_of(*v, [total, all]);
        }
    }
    out
}

/// What of a stretch of a strip, or of an end, is not in a pin of its net.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Free {
    /// The part of the width.
    width: f64,
    /// The part of the edge on each side: all or nothing along a stretch.
    sides: [f64; 2],
}

/// The stretches of a strip from one end to the other, and its two ends. What a pin of the net goes on from at an
/// end is not free there.
struct Outside {
    stretches: Vec<(Dbu, Dbu, Free)>,
    ends: [Free; 2],
}

impl Outside {
    /// The stretches with free metal that have a part of `t0..t1`.
    fn over(&self, t0: Dbu, t1: Dbu) -> impl Iterator<Item = &(Dbu, Dbu, Free)> {
        // They follow each other.
        let from = self.stretches.partition_point(|b| b.1 <= t0);
        let here = self.stretches[from..].iter().take_while(move |b| b.0 < t1);
        here.filter(|b| b.2.width > 0.0)
    }
}

/// The stretches of a wire with the part of its metal that belongs to the net and not to the cell: what
/// lies inside a pin of the net on the same layer is the metal of the pin, whose capacitance the library
/// has. From one end of the wire to the other.
///
/// The charge to a side leaves from the edge there, however much of the width a pin covers. What an end adds to it is for
/// the most part of its face, so a free edge has the free part of the width of it where the pins stop there as well. Where a
/// pin goes on past the end, the edge is the side of a step and has next to nothing.
fn bare(wire: &Wire, net: NetId, cells: &Cells) -> Outside {
    let (lo, hi) = wire.reach();
    let across = across_of(wire);
    let q = window(wire.horiz, (i64::from(lo), i64::from(hi)), across);
    let mut pins: Vec<((Dbu, Dbu), (i64, i64))> = Vec::new();
    cells.each(wire.layer.index(), rect_of(q), &mut |s| {
        let (along, c) = side_of(wire.horiz, s.rect);
        let c = (i64::from(c.0).max(across.0), i64::from(c.1).min(across.1));
        // A pin that only touches an end is a stretch without a length.
        if s.net == net && along.0 <= hi && along.1 >= lo && c.0 < c.1 {
            pins.push(((along.0, along.1), c));
        }
    });
    pins.sort_unstable_by_key(|p| p.1);
    let mut at: Vec<Dbu> = pins
        .iter()
        .flat_map(|p| [p.0.0.max(lo), p.0.1.min(hi)])
        .collect();
    at.extend([lo, hi]);
    at.sort_unstable();
    at.dedup();
    let along: Vec<(i64, i64)> = pins
        .iter()
        .map(|p| (i64::from(p.0.0), i64::from(p.0.1)))
        .collect();
    // `under` are the pins there, by their place across.
    let free = |under: &mut dyn Iterator<Item = usize>| {
        let (mut covered, mut from) = (0, across.0);
        let mut free = [true; 2];
        for (_, c) in under.map(|i| pins[i]) {
            covered += (c.1 - c.0.max(from)).max(0);
            from = from.max(c.1);
            free = [free[0] && c.0 > across.0, free[1] && c.1 < across.1];
        }
        #[allow(clippy::cast_precision_loss, reason = "a width is far below 2^53")]
        let width = 1.0 - covered as f64 / (across.1 - across.0).max(1) as f64;
        let sides = free.map(|free| if free { 1.0 } else { 0.0 });
        Free { width, sides }
    };
    let end = |at: Dbu, low: bool| {
        let there = |i: &usize| (along[*i].0..=along[*i].1).contains(&i64::from(at));
        let mut free = free(&mut (0..along.len()).filter(there));
        let goes_on = pins.iter().any(|(p, _)| {
            if low {
                p.0 < at && p.1 >= at
            } else {
                p.1 > at && p.0 <= at
            }
        });
        let part = if goes_on { 0.0 } else { free.width };
        free.sides = free.sides.map(|side| side * part);
        free
    };
    let mut under = Under::new(&along);
    let of = |t: &[Dbu]| {
        let here = (i64::from(t[0]), i64::from(t[1]));
        (t[0], t[1], free(&mut under.over(here)))
    };
    Outside {
        stretches: at.windows(2).map(of).collect(),
        ends: [end(lo, true), end(hi, false)],
    }
}

/// The resistance per um of the library for a wire without an answer of the model, scaled by the
/// default width over the width; 0 with an issue when the library has none.
fn library_res(tech: &Tech, wire: &Wire, issues: &mut Vec<Issue>) -> f64 {
    let layer = &tech.layers[wire.layer.index()];
    let Some(r) = layer.r_per_um else {
        issues.push(Issue::new(IssueKind::NoLayerR, layer.name.clone()));
        return 0.0;
    };
    if wire.width > 0 && layer.width > 0 {
        r * f64::from(layer.width) / f64::from(wire.width)
    } else {
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A wire with `n` neighbours on each side, in rows at some gaps, every end of which can matter.
    fn with_neighbours(n: i64) -> ([Vec<Hit>; 2], (i64, i64)) {
        let hit = |k: i64| Hit {
            beside: Beside {
                gap: 140 + 40 * (k * 7 % 11),
                net: NetId::new(u32::try_from(k).unwrap()),
                width: 140,
                mask: 0,
                raised: false,
                close: false,
            },
            drawn: (k * 300, k * 300 + 200 + k * 13 % 90),
            acts: (k * 300, k * 300 + 200 + k * 13 % 90),
            ends: [true; 2],
            across: (0, 140),
        };
        let side = |_| (0..n).map(hit).collect();
        ([0, 1].map(side), (100, n * 300))
    }

    /// Breaks when the work for the ends of the neighbours grows with the square of their number: 4 times as many may take
    /// 4 times the steps and a little more for the logarithm, and not 16 times.
    #[test]
    fn the_ends_of_neighbours_take_n_log_n_steps() {
        let end = LayerEnd {
            reach: 100,
            least_gap: 140,
            ..LayerEnd::default()
        };
        let steps = |n: i64| {
            let (mut sides, wire) = with_neighbours(n);
            let mut ends = 0;
            let steps = crate::ranges::steps::of(|| {
                reach_past(&mut sides, wire, end, &mut |_| {
                    ends += 1;
                    0
                });
            });
            assert!(
                ends > 2 * n && steps > 2 * n.unsigned_abs(),
                "{ends} {steps}"
            );
            steps
        };
        let (few, many) = (steps(1_000), steps(4_000));
        assert!(many < 6 * few, "{few} {many}");
    }

    /// Breaks when an end that matters is left out, one that does not is asked about, or another neighbour is the nearest at
    /// it than when all of them are looked at for each end.
    #[test]
    fn the_ends_of_neighbours_are_those_that_matter() {
        let end = LayerEnd {
            reach: 90,
            least_gap: 220,
            ..LayerEnd::default()
        };
        let (mut sides, wire) = with_neighbours(60);
        // Long ones that hide others, two of them as near as some that they do not hide.
        for (side, from, to, gap) in [
            (0, 900, 6_000, 180),
            (1, 5_000, 9_000, 220),
            (1, 0, 4_000, 260),
        ] {
            let hit = &mut sides[side][usize::try_from(from / 300).unwrap()];
            (hit.drawn, hit.acts, hit.beside.gap) = ((from, to), (from, to), gap);
        }
        let gap = |h: &Hit| h.beside.gap.max(end.least_gap);
        let mut want = Vec::new();
        for (side, list) in sides.iter().enumerate() {
            for (i, hit) in list.iter().enumerate() {
                for (high, at) in [(false, hit.drawn.0), (true, hit.drawn.1)] {
                    let from = (at - 2 * end.reach).max(wire.0 - end.reach);
                    let to = (at + 2 * end.reach).min(wire.1 + end.reach);
                    let hides = |h: &Hit| gap(h) < gap(hit) && h.drawn.0 <= from && h.drawn.1 >= to;
                    let past = if high { at >= wire.1 } else { at <= wire.0 };
                    if !past && !list.iter().any(hides) {
                        want.push((at, side, i, high));
                    }
                }
            }
        }
        want.sort_unstable();
        assert!(want.len() > 20 && want.len() < 200, "{}", want.len());
        assert_eq!(ends_beside(&sides, wire, end), want);
        let drawn: Vec<Vec<_>> = sides
            .iter()
            .map(|list| list.iter().map(|h| (h.drawn, h.beside)).collect())
            .collect();
        let mut next = want.iter();
        reach_past(&mut sides, wire, end, &mut |of| {
            let (at, side, i, _) = *next.next().unwrap();
            assert_eq!(of.at, at);
            for k in [0, 1] {
                let there = drawn[k].iter().filter(|(r, _)| r.0 <= at && at <= r.1);
                let nearest = there.map(|x| x.1).min();
                let own = (k == side).then(|| drawn[k][i].1);
                assert_eq!(of.beside[k], own.or(nearest), "{at} {k}");
            }
            7
        });
        assert!(next.next().is_none());
    }

    /// Breaks when shapes of a net that touch are not one piece of metal, when one behind a gap, of another net or past its
    /// end counts, or when a shape inside another one makes the metal narrower.
    #[test]
    fn metal_that_touches_is_one_neighbour() {
        let hit = |net: u32, (gap, far): (i64, i64), drawn: (i64, i64)| Hit {
            beside: Beside {
                gap,
                net: NetId::new(net),
                width: far - gap,
                mask: 0,
                raised: false,
                close: false,
            },
            drawn,
            acts: drawn,
            ends: [false; 2],
            across: (gap, far),
        };
        let hits = [
            hit(1, (100, 200), (0, 1_000)),
            // Inside it, then one that touches it and one that touches that.
            hit(1, (120, 150), (0, 1_000)),
            hit(1, (200, 260), (300, 700)),
            hit(1, (250, 400), (500, 900)),
            // Of another net, and behind a gap.
            hit(2, (200, 900), (0, 1_000)),
            hit(1, (401, 950), (0, 1_000)),
        ];
        let mut at = vec![0, 1_200];
        let joined = Joined::new(&hits, (0, 1_200), &mut at);
        at.sort_unstable();
        at.dedup();
        assert_eq!(at, [0, 300, 500, 700, 900, 1_000, 1_200]);
        let mut here = Under::new(&joined.drawn);
        let of = |w: &[Dbu]| {
            let shapes = here.over((i64::from(w[0]), i64::from(w[1])));
            joined.widen(hits[0].beside, 0, shapes).width
        };
        let widths: Vec<i64> = at.windows(2).map(of).collect();
        assert_eq!(widths, [100, 160, 300, 100, 100, 100]);
        // One that lies closer than any two wires is there where it is drawn.
        here = Under::new(&joined.drawn);
        let gap = 110;
        let nearest = Beside {
            gap,
            ..hits[0].beside
        };
        let found = joined.widen(nearest, gap, here.over((500, 700)));
        assert_eq!((found.width, found.gap), (300, gap));
    }

    /// Breaks when the cuts of a via go to ground alone, to another node, or are lost where nothing else is.
    #[test]
    fn cuts_have_the_parts_of_their_node() {
        let (a, b) = (NetId::new(1), NetId::new(u32::MAX - 1));
        let mut gnd = [1.0, 0.5, 0.0];
        let mut couple = Couplings::from([((0, a), 2.0), ((0, b), 1.0), ((1, a), 4.0)]);
        share_cuts(&[(0, 0.1), (2, 0.3), (0, 0.3)], &mut gnd, &mut couple);
        let close = |a: f64, b: f64| assert!((a - b).abs() < 1e-12, "{a} {b}");
        close(gnd[0], 1.1);
        close(couple[&(0, a)], 2.2);
        close(couple[&(0, b)], 1.1);
        close(couple[&(1, a)], 4.0);
        close(gnd[1], 0.5);
        close(gnd[2], 0.3);
    }

    /// Breaks when a node alone is judged and not the net, when the total of the wire changes, or when what is
    /// below 0 is not told.
    #[test]
    fn what_is_below_0_over_the_whole_net_goes() {
        let (a, b) = (NetId::new(1), NetId::new(2));
        let mut gnd = [1.0, -0.25];
        let mut couple =
            Couplings::from([((0, a), 0.5), ((1, a), -0.1), ((0, b), 0.1), ((1, b), -0.3)]);
        let close = |a: f64, b: f64| assert!((a - b).abs() < 1e-12, "{a} {b}");
        let below = settle(&mut gnd, &mut couple);
        assert_eq!(below.nets, 1);
        close(below.sum, -0.2);
        close(below.worst, -0.2);
        let all: Vec<f64> = couple.values().copied().collect();
        // In order of node and net.
        for (got, want) in all.iter().zip([0.4, 0.0, 0.0, 0.0]) {
            close(*got, want);
        }
        // Ground takes 0.2 and is above 0 at its first node only.
        close(gnd[0], 0.55);
        close(gnd[1], 0.0);
        let mut same = couple.clone();
        assert_eq!(settle(&mut gnd, &mut same), Below::default());
        assert_eq!(same, couple);
    }

    /// Breaks when a sum to ground below 0 is not told apart from one to a net, lifts the total, or is not taken from
    /// the couplings by their size.
    #[test]
    fn a_ground_below_0_is_taken_from_the_couplings() {
        let a = NetId::new(1);
        let mut gnd = [0.25, -0.5];
        let (b, c) = (NetId::new(2), NetId::new(3));
        let list = [
            ((0, a), 1.0),
            ((1, b), -0.125),
            ((1, a), 1.0),
            ((1, c), 1.0),
        ];
        let mut couple = Couplings::from(list);
        let total = |g: &[f64], c: &Couplings| g.iter().sum::<f64>() + c.values().sum::<f64>();
        let before = total(&gnd, &couple);
        let below = settle(&mut gnd, &mut couple);
        // The second net gives its 0.125 to ground, which is then at -0.375: an eighth of the 3 that are left.
        let close = |a: f64, b: f64| assert!((a - b).abs() < 1e-12, "{a} {b}");
        assert_eq!(below.nets, 1);
        close(below.sum, -0.125);
        close(below.worst, -0.125);
        close(below.ground, -0.375);
        close(gnd[0].abs() + gnd[1].abs(), 0.0);
        for at in [(0, a), (1, a), (1, c)] {
            close(couple[&at], 0.875);
        }
        close(couple[&(1, b)], 0.0);
        close(total(&gnd, &couple), before);
        close(below.total, 0.0);
    }

    /// Breaks when a net whose total is below 0 keeps a part of it, or nothing says so.
    #[test]
    fn a_total_below_0_is_told() {
        let a = NetId::new(1);
        let mut gnd = [-0.5];
        let mut couple = Couplings::from([((0, a), 0.125)]);
        let below = settle(&mut gnd, &mut couple);
        let none = |v: f64| assert!(v.abs() < 1e-12, "{v}");
        none(gnd[0]);
        none(couple[&(0, a)]);
        none(below.ground + 0.5);
        none(below.total + 0.375);
    }

    /// Breaks when a neighbour that goes on in another shape counts as metal ahead, or one that turns in front of the
    /// end, another net or metal that begins past a gap does not.
    #[test]
    fn what_goes_on_past_an_end_is_not_ahead_of_it() {
        let m = |net: u32, away: [i64; 2], across: [i64; 2]| InFront {
            away,
            across,
            net: NetId::new(net),
            along: away,
            mask: 0,
            past: away[0] >= 0,
        };
        let list = vec![
            // A rail from before the end, and two shapes that continue it, the second only through the first.
            m(1, [-500, 100], [300, 400]),
            m(1, [100, 600], [300, 400]),
            m(1, [550, 900], [290, 410]),
            // The same line after a gap.
            m(1, [1_000, 1_200], [300, 400]),
            // It turns in front of the end.
            m(1, [700, 800], [-200, 400]),
            // Another net there.
            m(2, [100, 200], [-50, 50]),
        ];
        let found = not_going_on(list, 100);
        let found: Vec<_> = found
            .iter()
            .map(|(m, r)| (m.net.raw(), m.away, *r))
            .collect();
        let wanted = [
            (2, [100, 200], [-50, 50]),
            (1, [700, 800], [-200, 300]),
            (1, [1_000, 1_200], [300, 400]),
        ];
        assert_eq!(found, wanted);
    }

    /// Breaks when an end does not look back along its wire and past it, when a side without one does, or when the two
    /// distances add up instead of the larger one.
    #[test]
    fn an_end_looks_back_and_past_it() {
        let tech = Tech {
            dbu: 1_000.0,
            ..Tech::default()
        };
        let of = |ends| with_ends((0, 1_000), (ends, [4.0, 0.5]), 2.0, &tech);
        assert_eq!(of([false; 2]), (-2_000, 3_000));
        assert_eq!(of([true, false]), (-2_000, 4_000));
        assert_eq!(of([false, true]), (-3_000, 3_000));
        let far = with_ends((0, 1_000), ([true; 2], [0.1, 9.0]), 2.0, &tech);
        assert_eq!(far, (-9_000, 10_000));
    }
}
