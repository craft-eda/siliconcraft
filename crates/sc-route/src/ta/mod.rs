//! Track assignment: each wire of the guides gets a track, strip by strip, as in `TritonRoute`
//! (A. B. Kahng, L. Wang, B. Xu, IEEE TCAD 2021, doi 10.1109/TCAD.2020.3003234); the rules and
//! the constants are those of the pinned reference (`openroad-drt-ta`).
//!
//! - `iroute`: the guides of the nets and the iroutes of a strip (one wire of a guide with its
//!   span, vias, the side the net continues on and the pin it serves).
//! - `cost`: the intervals per track that are dear for a wire or via, from the fixed shapes
//!   and from the iroutes placed.
//! - `assign`: the cost of an iroute on a track, the scan for the best track and the order.
//!
//! **Schedule.** Iteration 0 assigns every iroute (clock nets first, when the input flags them); iteration 1 assigns again
//! the iroutes that overlap another. Each iteration takes the layers of the direction of the
//! lowest layer first, then the others. A direction is cut into strips of 50 `GCell`s across the
//! wires (rows for horizontal layers, columns for vertical ones), and the strips go in batches
//! of 8. A strip reads the tracks that the other direction and the strips of earlier batches
//! hold, and what the strips of its own batch held when the batch began; it writes after the
//! batch.
//!
//! **Parallel.** The strips of a batch run in parallel (`try_map`); the iroutes of one strip
//! are one serial chain, in the order of the queue, which is the result. The layers of a
//! direction are not split: the cost of a via of one layer reaches the layers two apart (the
//! pad of a via from layer 3 on layer 4 blocks the vias between layers 4 and 5, which lie on the
//! tracks of layer 5). The serial chain is 4 phases (two iterations, two directions) times the
//! batches of a direction, and inside a batch the longest strip. The result is the same at any
//! thread count: a strip reads the state as the batch began and the outputs land in order.
//! Memory: at most 8 strips at once, each the intervals of its fixed shapes and iroutes (the
//! report gives the largest batch).
//!
//! **Crates.** No Rust crate does track assignment; the cost store is sorted intervals per track.
//!
//! The output is one wire per iroute (`TaResult::wires`); row 0 of the repair starts from it
//! (`detailed/initdr.rs`).

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    clippy::many_single_char_names,
    clippy::similar_names,
    clippy::cast_precision_loss,
    clippy::manual_midpoint,
    clippy::comparison_chain,
    clippy::too_many_lines,
    reason = "indexes and DBU coordinates of a strip, below 2^31; the reference's integer and float arithmetic, copied as it is"
)]
#![allow(
    clippy::expect_used,
    reason = "a layer of the direction has a store for the whole run of the strip"
)]

mod assign;
mod cost;
mod iroute;
#[cfg(test)]
mod tests;

use craft_api::diag::Diagnostic;
use craft_api::live::Live;
use craft_kernel::{Job, try_map};
use sc_drc::Store;
use sc_drc::rules::{Axis, CutRule, FacingEdge, SpacingPair};

use self::assign::Worker;
use self::cost::{Bx, Fixed, Kind};
use self::iroute::Guides;
use crate::codes::NO_TRACK_IN_GCELL;
use crate::detailed::graph::{Beside, Kit, TableGaps, line_end, table_gaps};
use crate::detailed::prep::{NetGuide, guide_of};
use crate::detailed::{DetailedInput, DetailedOptions, choose_vias, kit_of};

/// Closed ranges of forbidden distances.
type Ranges = Vec<(i32, i32)>;

/// No track.
pub(crate) const NONE: i32 = i32::MIN;
/// `GCell`s per strip.
const STRIP: usize = 50;
/// Strips per batch.
const BATCH: usize = 8;

/// One wire on a track.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TaWire {
    /// The net, an index into the nets of the input.
    pub net: u32,
    /// The layer of the range.
    pub layer: u8,
    /// The track: the coordinate across the wire.
    pub track: i32,
    /// The first coordinate along the wire.
    pub lo: i32,
    /// The last coordinate along the wire.
    pub hi: i32,
}

/// The counts of a run.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TaReport {
    /// The iroutes (one per guide of a layer in the range).
    pub iroutes: u64,
    /// The iroutes placed in iteration 0 and in iteration 1.
    pub assigned: [u64; 2],
    /// The overlap cost after iteration 0 and after iteration 1.
    pub cost: [u64; 2],
    /// Iroutes with no track in their `GCell`.
    pub no_track: u64,
    /// The strips run (empty strips included), over both iterations.
    pub units: u64,
    /// The batches.
    pub batches: u64,
    /// The most bytes the stores of one batch held, an estimate.
    pub peak_bytes: u64,
    /// The notes of the run.
    pub notes: Vec<Diagnostic>,
}

/// The result of a run.
#[derive(Clone, Debug, Default)]
pub struct TaResult {
    /// One wire per iroute that has a track, by guide.
    pub wires: Vec<TaWire>,
    /// The counts.
    pub report: TaReport,
}

/// The tracks of the guides.
#[derive(Debug)]
pub(crate) struct State {
    pub track: Vec<i32>,
    pub span: Vec<(i32, i32)>,
    /// Guides that found no track in their `GCell`.
    pub dropped: Vec<bool>,
}

/// A strip of one direction.
#[derive(Debug)]
pub(crate) struct Strip {
    pub horizontal: bool,
    pub route: Bx,
    pub ext: Bx,
    /// The layers of the direction, lowest first.
    pub layers: Vec<usize>,
}

/// The tables a strip reads.
pub(crate) struct Shared<'a> {
    pub kit: &'a Kit<'a>,
    pub input: &'a DetailedInput,
    pub ng: &'a [NetGuide],
    pub guides: Guides,
    /// Per net of the input: a clock net. Empty: none is.
    pub clock: &'a [bool],
    pub horizontal: Vec<bool>,
    pub unidirectional: Vec<bool>,
    pub pitch: Vec<i32>,
    pub die: Bx,
    pub cell_w: i32,
    pub cell_h: i32,
    pub fixed: Fixed,
    /// The cut spacing rules between cuts of two nets, per cut (between layers `p` and `p + 1`).
    pub cut_rules: Vec<Vec<CutRule>>,
    /// The cuts of the via of each pair, about its origin.
    pub cut_boxes: Vec<Vec<craft_core::geom::Rect>>,
    /// The forbidden lengths between two vias: `[layer][down][dir_x]`.
    forb: Vec<[[Ranges; 2]; 2]>,
    /// The least width of an end of line, and the spacing in front of it, per layer.
    dr_eol: Vec<(i32, i32)>,
}

impl<'a> Shared<'a> {
    fn new(
        kit: &'a Kit<'a>,
        input: &'a DetailedInput,
        ng: &'a [NetGuide],
        store: &Store,
        clock: &'a [bool],
    ) -> Result<Shared<'a>, Diagnostic> {
        let horizontal: Vec<bool> = kit.layers.iter().map(|l| l.horizontal).collect();
        let tech = kit.tech;
        let n = kit.layers.len();
        let unidirectional: Vec<bool> = kit
            .layers
            .iter()
            .map(|l| {
                tech.layers
                    .get(usize::from(l.lib))
                    .is_some_and(|t| t.rect_only)
            })
            .collect();
        let pitch: Vec<i32> = kit
            .layers
            .iter()
            .map(|l| {
                l.tracks
                    .windows(2)
                    .map(|w| w[1] - w[0])
                    .min()
                    .unwrap_or(1)
                    .max(1)
            })
            .collect();
        let die = Bx {
            x0: kit.xs[0],
            y0: kit.ys[0],
            x1: kit.xs[kit.xs.len() - 1],
            y1: kit.ys[kit.ys.len() - 1],
        };
        let cell_w = if kit.xs.len() > 1 {
            kit.xs[1] - kit.xs[0]
        } else {
            1
        };
        let cell_h = if kit.ys.len() > 1 {
            kit.ys[1] - kit.ys[0]
        } else {
            1
        };
        let lib_of: Vec<u16> = kit.layers.iter().map(|l| l.lib).collect();
        let mut ids: Vec<(u32, u32)> = input
            .nets
            .iter()
            .enumerate()
            .map(|(k, net)| (net.id, k as u32))
            .collect();
        ids.sort_unstable();
        let net_of = |id: u32| -> u32 {
            ids.binary_search_by_key(&id, |x| x.0)
                .map_or(cost::NO_NET, |k| ids[k].1)
        };
        let fixed = Fixed::build(&horizontal, &lib_of, store.shapes(), &net_of);
        let guides = Guides::new(
            &horizontal,
            (
                (kit.xs.len() - 1).min(usize::from(u16::MAX)) as u16,
                (kit.ys.len() - 1).min(usize::from(u16::MAX)) as u16,
            ),
            ng,
        )?;
        let cut_rules: Vec<Vec<CutRule>> = kit
            .pairs
            .iter()
            .map(|p| {
                tech.layers
                    .get(usize::from(p.cut_lib))
                    .map_or_else(Vec::new, |t| {
                        t.cut.iter().copied().filter(|r| !r.same_net).collect()
                    })
            })
            .collect();
        let cut_boxes: Vec<Vec<craft_core::geom::Rect>> = kit
            .pairs
            .iter()
            .map(|p| {
                input.vias[p.via as usize]
                    .pieces
                    .iter()
                    .filter(|q| q.layer == p.cut_lib)
                    .map(|q| q.rect)
                    .collect()
            })
            .collect();
        let dr_eol: Vec<(i32, i32)> = (0..n).map(|l| dr_eol_of(kit, l)).collect();
        let mut sh = Shared {
            kit,
            input,
            ng,
            guides,
            clock,
            horizontal,
            unidirectional,
            pitch,
            die,
            cell_w,
            cell_h,
            fixed,
            cut_rules,
            cut_boxes,
            forb: Vec::new(),
            dr_eol,
        };
        sh.forb = (0..n)
            .map(|l| {
                let f = |down: bool, x: bool| sh.forbidden_ranges(l, down, x);
                [
                    [f(false, false), f(false, true)],
                    [f(true, false), f(true, true)],
                ]
            })
            .collect();
        Ok(sh)
    }

    /// The spacing between metal of two widths with a parallel run on layer `l`.
    pub fn spacing(&self, l: usize, w1: i32, w2: i32, prl: i32) -> i32 {
        let lib = usize::from(self.kit.layers[l].lib);
        self.kit
            .tech
            .classic_spacing(lib, i64::from(w1), i64::from(w2), i64::from(prl), true) as i32
    }

    /// What the `LEF58_SPACINGTABLE` tables of layer `l` ask for across and along its tracks
    /// between a shape `b` in the frame of the layer, of length `length` along the
    /// tracks when known, and another of width `width` with the extent `other_across` across
    /// them; `None` when the layer has no table.
    pub fn table_gaps(
        &self,
        l: usize,
        b: Bx,
        length: Option<i32>,
        width: i32,
        other_across: i32,
    ) -> Option<TableGaps<'a>> {
        let h = self.horizontal[l];
        let (low, high) = b.across(h);
        let (left, right) = b.along(h);
        // Each side of `b` is read as a whole edge; the side of the other shape is not known.
        let pair = Beside {
            // Track assignment reads no masks.
            mask: [None, None],
            edge: [
                [line_end(i64::from(right - left)), FacingEdge::Unknown],
                [
                    line_end(i64::from(high - low)),
                    line_end(i64::from(other_across)),
                ],
            ],
            width: [i64::from(b.min_dxdy()), i64::from(width)],
            across: [Some(i64::from(high - low)), Some(i64::from(other_across))],
            along: [length.map(i64::from), None],
            run: [
                Some(i64::from(right - left)),
                Some(i64::from((high - low).min(other_across))),
            ],
        };
        table_gaps(self.kit.tech, usize::from(self.kit.layers[l].lib), h, &pair)
    }

    fn has_min_spacing(&self, l: usize) -> bool {
        let lib = usize::from(self.kit.layers[l].lib);
        self.kit
            .tech
            .layers
            .get(lib)
            .is_some_and(|t| t.plain.is_some() || t.prl.is_some())
    }

    /// The distance a fixed shape blocks wires of layer `l` from (the reference's
    /// `initFixedObjs_calcBloatDist`): the spacing to a wire of default width, and half a width,
    /// with what the tables of the layer add per direction.
    pub fn bloat_of(&self, l: usize, kind: Kind, b: Bx, h: bool) -> (i32, Option<TableGaps<'a>>) {
        let width = self.kit.layers[l].width;
        let obj_width = if kind == Kind::Block {
            width
        } else {
            b.min_dxdy()
        };
        let prl = if h { b.dx() } else { b.dy() };
        let mut bloat = width;
        if self.has_min_spacing(l) {
            bloat = self.spacing(l, obj_width, width, prl);
        }
        let length = if h { b.dx() } else { b.dy() };
        let table = self.table_gaps(l, b, Some(length), width, width);
        (bloat + width / 2, table)
    }

    /// [`Shared::bloat_of`] for a supply shape and a via pad `pad` of layer `l`.
    pub fn obs_via_bloat(&self, l: usize, pad: Bx, b: Bx) -> (i32, Option<TableGaps<'a>>) {
        let via_w = pad.min_dxdy();
        let mut bloat = self.spacing(l, b.min_dxdy(), via_w, via_w);
        let h = self.horizontal[l];
        let (length, pad_across) = if h {
            (b.dx(), pad.dy())
        } else {
            (b.dy(), pad.dx())
        };
        let table = self.table_gaps(l, b, Some(length), via_w, pad_across);
        let (eol_w, eol_s) = self.dr_eol[l];
        if via_w < eol_w {
            bloat = bloat.max(eol_s);
        }
        (bloat + via_w / 2, table)
    }

    /// True when a via at a point on the track `t` of layer `l` would leave the die on both
    /// sides (a one-direction layer only).
    pub fn out_of_die(&self, l: usize, t: i32, h: bool) -> bool {
        let n = self.kit.layers.len();
        if !self.unidirectional[l] || l == 0 || l + 1 >= n {
            return false;
        }
        let c = (
            (self.die.x0 + self.die.x1) / 2,
            (self.die.y0 + self.die.y1) / 2,
        );
        let at = if h { (c.0, t) } else { (t, c.1) };
        let test = |p: usize| {
            let pair = self.kit.pairs[p];
            let (a, b) = (Bx::from_rect(pair.bottom), Bx::from_rect(pair.top));
            let m = Bx {
                x0: a.x0.min(b.x0),
                y0: a.y0.min(b.y0),
                x1: a.x1.max(b.x1),
                y1: a.y1.max(b.y1),
            };
            self.die.holds(m.moved(at.0, at.1))
        };
        !test(l) && !test(l - 1)
    }

    /// The lines (rows or columns) of layer `l` whose centre lies in `ext` across the wires;
    /// empty when the first is above the second.
    pub fn line_range(&self, l: usize, ext: Bx) -> (u16, u16) {
        let h = self.horizontal[l];
        let bounds = if h { self.kit.ys } else { self.kit.xs };
        let (a0, a1) = ext.across(h);
        let cells = bounds.len() - 1;
        let first = (0..cells)
            .collect::<Vec<_>>()
            .partition_point(|&c| iroute::centre(bounds, c as u16) < a0);
        let end = (0..cells)
            .collect::<Vec<_>>()
            .partition_point(|&c| iroute::centre(bounds, c as u16) <= a1);
        if end == 0 || first >= end {
            return (1, 0);
        }
        (first as u16, (end - 1) as u16)
    }

    /// True when `len` is a forbidden distance between two vias on layer `l` (both below or both
    /// above), measured along (`dir_x`) or across the x axis.
    pub fn forbidden(&self, l: usize, down: bool, dir_x: bool, len: i32) -> bool {
        self.forb[l][usize::from(down)][usize::from(dir_x)]
            .iter()
            .any(|&(a, b)| a <= len && len <= b)
    }

    /// The forbidden distances between two vias of the same pair on layer `l`, from the spacing
    /// of the pads on both layers and the spacing of the cuts (the reference's
    /// `prep_via2viaForbiddenLen`: the spacing and cut spacing terms; the terms for minimum cut,
    /// width-dependent vias, `LEF58` cut spacing and minimum step are not carried).
    fn forbidden_ranges(&self, l: usize, down: bool, dir_x: bool) -> Vec<(i32, i32)> {
        let kit = self.kit;
        let n = kit.layers.len();
        let p = if down {
            if l == 0 {
                return Vec::new();
            }
            l - 1
        } else {
            if l + 1 >= n {
                return Vec::new();
            }
            l
        };
        let pair = kit.pairs[p];
        let (here, other, other_layer) = if down {
            (pair.top, pair.bottom, l - 1)
        } else {
            (pair.bottom, pair.top, l + 1)
        };
        let here = Bx::from_rect(here);
        let other = Bx::from_rect(other);
        let mut out = Vec::new();
        let dw = kit.layers[l].width;
        let con = |layer: usize, w: i32, prl: i32| -> Option<i32> {
            let lib = usize::from(kit.layers[layer].lib);
            let t = kit.tech.layers.get(lib)?;
            let classic = if let Some(tab) = &t.prl {
                Some(tab.find(i64::from(w), i64::from(prl)))
            } else {
                t.plain
            };
            // The vias join wires, so neither span lengths nor the run length are known.
            let axis = if dir_x { Axis::X } else { Axis::Y };
            let q = SpacingPair::unknown(axis, i64::from(w), i64::from(w));
            let table = kit
                .tech
                .table_spacing(lib, &q)
                .map(|r| r.largest() as i32)
                .filter(|&s| s > 0);
            classic.max(table)
        };
        let fat = if dir_x {
            here.dy() > dw
        } else {
            here.dx() > dw
        };
        let min_non = if dir_x { here.dx() } else { here.dy() };
        if fat {
            let prl = if dir_x { here.dy() } else { here.dx() };
            if let Some(s) = con(l, here.min_dxdy(), prl) {
                out.push((min_non, s + min_non));
            }
        }
        let min_non = if dir_x { other.dx() } else { other.dy() };
        let prl = if dir_x { other.dy() } else { other.dx() };
        if let Some(s) = con(other_layer, other.min_dxdy(), prl) {
            out.push((min_non, s + min_non));
        }
        let cut = Bx::from_rect(pair.cut);
        let rules: Vec<CutRule> = kit
            .tech
            .layers
            .get(usize::from(pair.cut_lib))
            .map_or_else(Vec::new, |t| t.cut.clone());
        let same: Vec<&CutRule> = rules.iter().filter(|r| r.same_net).collect();
        let pick: Vec<&CutRule> = if same.is_empty() {
            rules.iter().filter(|r| !r.same_net).collect()
        } else {
            same
        };
        for r in pick {
            let mut req = r.min;
            if !r.center_to_center {
                req += if dir_x { cut.dx() } else { cut.dy() };
            }
            out.push((0, req));
        }
        out
    }
}

/// The width below which an edge of a wire is an end of line on layer `l`, and the largest
/// spacing in front of such an end (the reference's `prep_eolForbiddenLen`; the extension tables
/// are not read).
fn dr_eol_of(kit: &Kit<'_>, l: usize) -> (i32, i32) {
    let lib = usize::from(kit.layers[l].lib);
    let width = kit.layers[l].width;
    let t = kit.tech;
    let mut eol = i32::MAX;
    for e in t.eol(lib).iter().chain(t.lef58_eol(lib)) {
        eol = eol.min(e.width);
    }
    for k in t.eol_keepout(lib) {
        eol = eol.min(k.eol_width);
    }
    let eol_width = if eol == i32::MAX {
        width
    } else {
        (eol - 1).max(width)
    };
    let mut space = 0;
    for e in t.eol(lib).iter().chain(t.lef58_eol(lib)) {
        if eol_width < e.width {
            space = space.max(e.space);
            if let Some(x) = e.end_to_end {
                space = space.max(x.space);
            }
        }
    }
    for k in t.eol_keepout(lib) {
        if eol_width < k.eol_width {
            space = space.max(k.forward);
        }
    }
    (eol_width, space)
}

/// The strips of a direction.
fn strips_of(sh: &Shared<'_>, horizontal: bool) -> Vec<Strip> {
    let kit = sh.kit;
    let layers: Vec<usize> = (0..kit.layers.len())
        .filter(|&l| sh.horizontal[l] == horizontal)
        .collect();
    if layers.is_empty() {
        return Vec::new();
    }
    let (bounds, other) = if horizontal {
        (kit.ys, kit.xs)
    } else {
        (kit.xs, kit.ys)
    };
    let cells = bounds.len() - 1;
    let spacing = if bounds.len() > 1 {
        bounds[1] - bounds[0]
    } else {
        1
    };
    let mut out = Vec::new();
    let mut s = 0usize;
    while s < cells {
        let e = (s + STRIP - 1).min(cells - 1);
        let along = (other[0], other[other.len() - 1]);
        let across = (bounds[s], bounds[e + 1]);
        let route = Bx::of(horizontal, along, across);
        out.push(Strip {
            horizontal,
            route,
            ext: route.bloat(spacing / 2),
            layers: layers.clone(),
        });
        s += STRIP;
    }
    out
}

/// Assigns the tracks of the guides of `input` (the routing guides of its nets) around the fixed
/// shapes of `store`. `clock` marks the clock nets by net index (empty: none).
///
/// # Errors
/// As [`crate::detailed::route`] for a technology without the via or the layers it needs;
/// `KRN0003` when `job` is cancelled.
pub fn assign_tracks(
    input: &DetailedInput,
    store: &Store,
    options: &DetailedOptions,
    clock: &[bool],
    job: &Job,
    live: &Live,
) -> Result<TaResult, Diagnostic> {
    let pairs = choose_vias(input, store.tech())?;
    let kit = kit_of(input, pairs, store.tech(), options, &mut Vec::new())?;
    let ids: Vec<usize> = (0..input.nets.len()).collect();
    let parts = try_map(&ids.chunks(1 << 10).collect::<Vec<_>>(), |_, c| {
        Ok(c.iter()
            .map(|&k| guide_of(&kit, &input.nets[k]))
            .collect::<Vec<_>>())
    })?;
    let ng: Vec<NetGuide> = parts.into_iter().flatten().collect();
    run(&kit, input, &ng, store, clock, job, live)
}

/// [`assign_tracks`] on a kit and guides that exist already.
///
/// # Errors
/// `KRN0003` when `job` is cancelled.
pub(crate) fn run(
    kit: &Kit<'_>,
    input: &DetailedInput,
    ng: &[NetGuide],
    store: &Store,
    clock: &[bool],
    job: &Job,
    live: &Live,
) -> Result<TaResult, Diagnostic> {
    let _phase = live.phase("track_assignment");
    if kit.layers.len() < 2 {
        // A pass needs a layer of each direction to turn on; with one there is nothing to place.
        return Ok(TaResult::default());
    }
    let sh = Shared::new(kit, input, ng, store, clock)?;
    let g = sh.guides.all.len();
    let mut st = State {
        track: vec![NONE; g],
        span: vec![(0, 0); g],
        dropped: vec![false; g],
    };
    let mut rep = TaReport::default();
    let first_h = kit.layers.first().is_some_and(|l| l.horizontal);
    let mut first_no_track: Option<u32> = None;
    for iter in 0..2u8 {
        for dir in [first_h, !first_h] {
            let strips = strips_of(&sh, dir);
            for batch in strips.chunks(BATCH) {
                job.check()?;
                let outs = try_map(batch, |_, s| {
                    job.check()?;
                    Ok(Worker::new(&sh, &st, s, iter).run())
                })?;
                rep.batches += 1;
                rep.units += batch.len() as u64;
                let mut bytes = 0u64;
                for o in outs {
                    for &(guide, track, b, e) in &o.placed {
                        st.track[guide as usize] = track;
                        st.span[guide as usize] = (b, e);
                    }
                    for &guide in &o.no_track {
                        st.dropped[guide as usize] = true;
                        st.track[guide as usize] = NONE;
                        first_no_track = Some(first_no_track.map_or(guide, |f| f.min(guide)));
                    }
                    rep.assigned[usize::from(iter)] += o.num_assigned;
                    rep.cost[usize::from(iter)] += o.tot_cost.max(0) as u64;
                    if iter == 0 {
                        rep.iroutes += o.iroutes;
                    }
                    bytes += o.bytes as u64;
                }
                rep.peak_bytes = rep.peak_bytes.max(bytes);
            }
        }
    }
    rep.no_track = st.dropped.iter().filter(|&&d| d).count() as u64;
    if let Some(k) = first_no_track {
        let gd = sh.guides.all[k as usize];
        let (c, _) = sh.ends(&gd);
        rep.notes.push(Diagnostic::new(
            NO_TRACK_IN_GCELL,
            format!(
                "{} wires of the guides have no track in their GCell and stay unplaced; the first is of net {} on layer {} at GCell ({}, {})",
                rep.no_track,
                input.nets[gd.net as usize].id,
                kit.layers[usize::from(gd.layer)].lib,
                c.0,
                c.1
            ),
        ));
    }
    let wires = (0..g)
        .filter(|&k| st.track[k] != NONE)
        .map(|k| {
            let gd = sh.guides.all[k];
            TaWire {
                net: gd.net,
                layer: gd.layer,
                track: st.track[k],
                lo: st.span[k].0,
                hi: st.span[k].1,
            }
        })
        .collect();
    Ok(TaResult { wires, report: rep })
}
