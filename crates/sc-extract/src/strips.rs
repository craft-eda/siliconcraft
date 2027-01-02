//! The metal of the nets as straight strips that do not lie on each other.
//!
//! The database has a segment for every piece of a route, with its extensions, and vias with their
//! pads. An I/O pin has a shape of its own. For a wire model the metal of a net counts once: the segments, patches, pads and I/O pins of a
//! layer that touch are joined and cut again into strips. They are the metal of a net itself and
//! what the other nets see ([`Strips`]). The resistance keeps the wires of the graph.
//!
//! - **Direction.** In a joined piece of metal the direction with more length of wire goes first.
//!   A patch less than twice as long as wide is a pad. A pad goes with the wire it lies on most; one on no wire goes with the longer side of its
//!   piece of metal, for a square with the direction of the layer, or with the first direction when
//!   there are wires.
//! - **Along a direction** the shapes that touch are cut wherever one begins or ends. Between two
//!   cuts, shapes beside each other are one strip as wide as all of them, and strips of the same
//!   place, width and mask in a row are one. So a pad inside a wire changes nothing, one that
//!   reaches past the end of a wire of its width makes it longer, a wider one is a wide stretch,
//!   and the extensions of two segments that meet count once.
//! - **Across.** At a corner or a branch, the stretch of the second direction where a strip of the
//!   first covers at least half of its width belongs to the first. A smaller overlap stays in
//!   both, so that no sliver is left that no wire can have. What the first does not cover of the
//!   stretch, such as the edge of a pad beside a bend, has no strip in its own net, and the other nets
//!   see it ([`Strips::trees`]).
//! - **Ends.** [`Strip::stops`] says where the metal of the net really ends: no other strip goes on
//!   from that end of the strip, and none leaves its side within half of its width from there. So a
//!   cut, a branch and a corner are no ends, also when a path reaches a little past its corner, and
//!   a wire with a pad has one end, at the far side of the pad.
//!
//! The nets are joined in parallel, one task per net and layer, the largest first; the supply net
//! of a layer is one task. The work is that of the touching pairs, and for each group of shapes in
//! one direction the shapes at each cut, which for a wire is the few that lie on it. Memory is
//! two copies of the strips, by net and by place, 24 bytes each, and the slivers.

use std::cmp::Reverse;
use std::collections::BTreeMap;

use craft_api::diag::Diagnostic;
use craft_core::dsu::Dsu;
use craft_core::geom::{Dbu, Point, Rect, manhattan};
use craft_core::id::{IoPinId, LayerId, NetId, ViaId};
use craft_db::{Design, PlaceStatus, SegForm, ViaRef};
use craft_kernel::{try_map, try_map_costed};
use rstar::{AABB, RTree, RTreeObject};
use sc_drc::antenna::union::{pairs_between, pairs_within};
use sc_drc::extract::seg_rect_at;

use crate::cap::{mask_no, side_of, window};
use crate::cells::{Cells, EITHER};
use crate::model::{Ahead, BAD_VALUE, WireEnd, WireModel};
use crate::network::{Graph, Piece, ViaMetal, Wire, wire_of};
use crate::{Tech, port_rect};

/// The ends of metal whose place in silicon the model does not know, by layer index and reason.
pub(crate) type NoLength = std::collections::BTreeMap<(usize, &'static str), u64>;

/// A straight strip of metal of a net.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Strip {
    pub rect: Rect,
    pub net: NetId,
    /// The mask, 0 for none.
    pub mask: u8,
    /// Along x.
    pub horiz: bool,
    /// Whether the metal of the net ends at the low and at the high end of the strip.
    pub stops: [bool; 2],
    /// How much longer than drawn the metal is at each end, where it ends there. `None` where the model has no number, and
    /// the metal ends as it is drawn.
    pub longer: [Option<Dbu>; 2],
}

impl Strip {
    /// How far the metal acts past each end as it is drawn.
    pub(crate) fn past(&self) -> [i64; 2] {
        self.longer.map(|um| i64::from(um.unwrap_or(0)))
    }
}

impl RTreeObject for Strip {
    type Envelope = AABB<[i64; 2]>;

    fn envelope(&self) -> Self::Envelope {
        let p = |p: Point| [i64::from(p.x), i64::from(p.y)];
        AABB::from_corners(p(self.rect.lo), p(self.rect.hi))
    }
}

impl Strip {
    /// The strip as a wire whose centre line reaches to the ends of the metal.
    fn wire(&self, layer: LayerId) -> Wire {
        let (s, c) = side_of(self.horiz, self.rect);
        let width = c.1 - c.0;
        Wire {
            layer,
            horiz: self.horiz,
            fixed: c.0 + width / 2,
            lo: s.0,
            hi: s.1,
            width,
            mask: self.mask,
            rect: self.rect,
        }
    }
}

/// The strips of all nets by layer number, also on a layer without a metal number: its wire is counted as
/// wire without capacitance.
pub(crate) struct Strips {
    /// By net.
    lists: Vec<Vec<Strip>>,
    /// By place.
    pub trees: Vec<Option<RTree<Strip>>>,
}

/// A shape of a net on one layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Metal {
    rect: Rect,
    mask: u8,
    /// For a wire, whether it is along x, and its length; `None` for a pad or square patch.
    run: Option<(bool, i64)>,
}

/// A shape or strip in the frame of its direction: along, across, mask.
#[derive(Clone, Copy)]
struct Bar {
    s: (Dbu, Dbu),
    c: (Dbu, Dbu),
    mask: u8,
}

fn index(i: u32) -> usize {
    i as usize
}

fn id(i: usize) -> u32 {
    u32::try_from(i).unwrap_or(u32::MAX)
}

fn length((a, b): (Dbu, Dbu)) -> i64 {
    i64::from(b) - i64::from(a)
}

/// The length that two ranges have in common, negative for the distance between them.
fn common(a: (Dbu, Dbu), b: (Dbu, Dbu)) -> i64 {
    length((a.0.max(b.0), a.1.min(b.1)))
}

fn overlap(a: Rect, b: Rect) -> i64 {
    let x = common((a.lo.x, a.hi.x), (b.lo.x, b.hi.x)).max(0);
    let y = common((a.lo.y, a.hi.y), (b.lo.y, b.hi.y)).max(0);
    x * y
}

/// The vias of one task of [`pads`].
const VIAS: u32 = 4096;

impl Strips {
    /// The strips of the segments, via pads and I/O pins of `d`.
    pub(crate) fn new(d: &Design, tech: &Tech, vias: &ViaMetal) -> Result<Self, Diagnostic> {
        let mut shapes = pads(d, tech, vias)?;
        ports(d, tech, &mut shapes);
        let by_layer = d.segs_by_layer();
        let mut rows: Vec<Option<usize>> = vec![None; tech.layers.len()];
        for (row, layer) in by_layer.layers.iter().enumerate() {
            if let Some(r) = rows.get_mut(layer.index()) {
                *r = Some(row);
            }
        }
        let slots: Vec<usize> = (0..tech.layers.len()).collect();
        let wires = try_map(&slots, |_, &slot| {
            let segs = rows[slot].map_or(&[][..], |r| by_layer.segs.row(r));
            let mut out: Vec<(NetId, Metal)> = Vec::with_capacity(segs.len() + shapes[slot].len());
            for &s in segs {
                let Some(rect) = seg_rect_at(d, s.raw()) else {
                    continue;
                };
                if rect.lo.x < rect.hi.x && rect.lo.y < rect.hi.y {
                    let wire = wire_of(d, s).ok().flatten().filter(|w| w.lo < w.hi);
                    // The metal of a short patch is a pad: it has no direction of its own.
                    let is_patch = *d.segs.form.get(s.raw()) == SegForm::Rect;
                    let wire = wire.filter(|w| {
                        let (along, across) = side_of(w.horiz, rect);
                        !is_patch || length(along) >= 2 * length(across)
                    });
                    out.push((
                        *d.segs.net.get(s.raw()),
                        Metal {
                            rect,
                            mask: mask_no(*d.segs.mask.get(s.raw())),
                            run: wire.map(|w| (w.horiz, length((w.lo, w.hi)))),
                        },
                    ));
                }
            }
            out.extend(&shapes[slot]);
            out.sort_unstable();
            Ok(out)
        })?;
        shapes.clear();
        // One task per net and layer, in the order of the lists.
        let mut tasks: Vec<(usize, &[(NetId, Metal)])> = Vec::new();
        for (slot, all) in wires.iter().enumerate() {
            tasks.extend(all.chunk_by(|a, b| a.0 == b.0).map(|c| (slot, c)));
        }
        let made = try_map_costed(
            &tasks,
            |t| t.1.len() as u64,
            |_, &(slot, metal)| {
                let layer = &tech.layers[slot];
                let along = (layer.along_x.unwrap_or(true), layer.width);
                Ok(join(metal[0].0, along, metal.iter().map(|m| m.1).collect()))
            },
        )?;
        let mut lists: Vec<Vec<Strip>> = vec![Vec::new(); tech.layers.len()];
        let mut seen: Vec<Vec<Strip>> = vec![Vec::new(); tech.layers.len()];
        for ((slot, _), (strips, slivers)) in tasks.iter().zip(made) {
            seen[*slot].extend(strips.iter().copied().chain(slivers));
            lists[*slot].extend(strips);
        }
        let trees = try_map(&seen, |_, l| {
            Ok((!l.is_empty()).then(|| RTree::bulk_load(l.clone())))
        })?;
        Ok(Self { lists, trees })
    }

    /// Gives each end the length by which the metal is longer than drawn, where `model` has a rule for it. The
    /// metal in front of an end counts as drawn.
    pub(crate) fn lengthen(
        &mut self,
        model: &dyn WireModel,
        cells: &Cells,
        tech: &Tech,
    ) -> Result<NoLength, Diagnostic> {
        let mut unknown = NoLength::new();
        for (slot, layer) in tech.layers.iter().enumerate() {
            let Some(metal) = layer.metal.filter(|m| model.moves_ends(*m)) else {
                continue;
            };
            let made = |_: usize, s: &Strip| {
                let mut out = (*s, [None; 2]);
                let (along, across) = side_of(s.horiz, s.rect);
                for (k, longer) in out.0.longer.iter_mut().enumerate() {
                    if !s.stops[k] {
                        continue;
                    }
                    let end = WireEnd {
                        width_um: tech.um(length(across)),
                        mask: s.mask,
                        run_um: tech.um(length(along)),
                        ahead: ahead((self, cells), s, slot, k == 1, tech),
                    };
                    let um = model.longer(metal, &end).map_err(|e| e.reason);
                    let um = um.and_then(|um| um.is_finite().then_some(um).ok_or(BAD_VALUE));
                    #[allow(clippy::cast_possible_truncation, reason = "a part of a width")]
                    let units = |um: f64| (um * tech.dbu).round() as Dbu;
                    out.1[k] = um.err();
                    *longer = um.ok().map(units);
                }
                Ok(out)
            };
            let list: Vec<(Strip, [Option<&str>; 2])> = try_map(&self.lists[slot], made)?;
            for why in list.iter().flat_map(|s| s.1).flatten() {
                *unknown.entry((slot, why)).or_insert(0) += 1;
            }
            let list = list.into_iter().map(|s| s.0).collect();
            let tree = match &self.trees[slot] {
                Some(tree) => {
                    let all: Vec<Strip> = tree.iter().copied().collect();
                    let all = try_map(&all, |k, s| made(k, s).map(|s| s.0))?;
                    Some(RTree::bulk_load(all))
                }
                None => None,
            };
            self.lists[slot] = list;
            self.trees[slot] = tree;
        }
        Ok(unknown)
    }

    /// The strips of a net on the layer `slot`, those of one line in a row.
    fn of(&self, slot: usize, net: NetId) -> &[Strip] {
        let list = self.lists.get(slot).map_or(&[][..], Vec::as_slice);
        let from = list.partition_point(|s| s.net < net);
        let to = from + list[from..].partition_point(|s| s.net == net);
        &list[from..to]
    }
}

/// The nearest metal in front of an end of a strip on the layer `slot`, as far away as a neighbour can be.
pub(crate) fn ahead(
    (strips, cells): (&Strips, &Cells),
    s: &Strip,
    slot: usize,
    high: bool,
    tech: &Tech,
) -> Option<Ahead> {
    let far = tech.layers[slot].window;
    let pair = |(a, b): (Dbu, Dbu)| (i64::from(a), i64::from(b));
    let (along, across) = side_of(s.horiz, s.rect);
    let (along, own) = (pair(along), pair(across));
    let tip = if high { along.1 } else { along.0 };
    let range = if high {
        (tip, tip + far)
    } else {
        (tip - far, tip)
    };
    let mut nearest: Option<(i64, i64, u8)> = None;
    let mut add = |rect: Rect, mask: u8| {
        let (along, across) = side_of(s.horiz, rect);
        let (along, across) = (pair(along), pair(across));
        let gap = if high { along.0 - tip } else { tip - along.1 };
        if across.0 < own.1 && own.0 < across.1 && gap > 0 {
            let found = (gap, across.1 - across.0, mask);
            nearest = Some(nearest.map_or(found, |n| n.min(found)));
        }
    };
    let q = window(s.horiz, range, own);
    for tree in strips.trees.get(slot).into_iter().flatten() {
        let near = tree.locate_in_envelope_intersecting(q);
        near.for_each(|s| add(s.rect, s.mask));
    }
    cells.each(slot, crate::around::rect_of(q), &mut |s| {
        add(s.rect, s.mask);
    });
    nearest.map(|(gap, width, mask)| Ahead {
        gap_um: tech.um(gap),
        width_um: tech.um(width),
        // Metal without a mask in front of a wire is taken on the other one, as beside it.
        mask: if mask == EITHER {
            other_mask(s.mask)
        } else {
            mask
        },
    })
}

/// The mask of a shape that has none, close to metal of the mask `own`: two so close are on different masks.
pub(crate) fn other_mask(own: u8) -> u8 {
    match own {
        0 => 0,
        1 => 2,
        _ => 1,
    }
}

/// The pads of all vias, by layer number.
fn pads(d: &Design, tech: &Tech, vias: &ViaMetal) -> Result<Vec<Vec<(NetId, Metal)>>, Diagnostic> {
    let layers_of = |via| match via {
        ViaRef::Lib(i) => {
            let v = d.libs.as_ref()?.vias().get(i as usize)?;
            Some([v.bottom, v.top])
        }
        ViaRef::Design(id) => (id.raw() < d.via_defs.len()).then(|| {
            let t = &d.via_defs;
            [*t.bottom.get(id.raw()), *t.top.get(id.raw())]
        }),
    };
    let starts: Vec<u32> = (0..d.vias.len()).step_by(VIAS as usize).collect();
    let found = try_map(&starts, |_, &start| {
        let mut out: Vec<(usize, NetId, Metal)> = Vec::new();
        for i in start..start.saturating_add(VIAS).min(d.vias.len()) {
            if !*d.vias.alive.get(i) {
                continue;
            }
            let via = d.vias.row(ViaId::new(i));
            let Some(layers) = layers_of(via.via) else {
                continue;
            };
            for (up, rect, mask) in vias.of(&via) {
                let slot = layers[usize::from(up)].index();
                if slot < tech.layers.len() && rect.lo.x < rect.hi.x && rect.lo.y < rect.hi.y {
                    let run = None;
                    out.push((slot, via.net, Metal { rect, mask, run }));
                }
            }
        }
        Ok(out)
    })?;
    let mut by_layer = vec![Vec::new(); tech.layers.len()];
    for (slot, net, m) in found.into_iter().flatten() {
        by_layer[slot].push((net, m));
    }
    Ok(by_layer)
}

/// Adds the shapes of the placed I/O pins. They are pads: the wire of the net goes on in one.
fn ports(d: &Design, tech: &Tech, shapes: &mut [Vec<(NetId, Metal)>]) {
    let t = &d.io_pins;
    for i in 0..t.len() {
        if !*t.alive.get(i) || *t.status.get(i) == PlaceStatus::Unplaced {
            continue;
        }
        let slot = t.layer_of(IoPinId::new(i)).map(LayerId::index);
        let slot = slot.filter(|&s| s < tech.layers.len());
        if let Some(slot) = slot
            && let Some(net) = d.ports.net_of(*t.port.get(i))
            && let Some(rect) = port_rect(d, i)
            && rect.lo.x < rect.hi.x
            && rect.lo.y < rect.hi.y
        {
            let (mask, run) = (0, None);
            shapes[slot].push((net, Metal { rect, mask, run }));
        }
    }
}

/// The strips of the shapes of a net on one layer, and the slivers that no strip has. A square without a
/// wire is along x with `along_x`.
fn join(
    net: NetId,
    (along_x, least): (bool, Dbu),
    mut metal: Vec<Metal>,
) -> (Vec<Strip>, Vec<Strip>) {
    let strip = |horiz: bool, b: Bar| Strip {
        rect: rect_of(horiz, b),
        net,
        mask: b.mask,
        horiz,
        stops: [true; 2],
        longer: [Some(0); 2],
    };
    let rects: Vec<Rect> = metal.iter().map(|m| m.rect).collect();
    let mut pairs: Vec<(usize, usize)> = Vec::new();
    pairs_within(&rects, |a, b| pairs.push((a.min(b), a.max(b))));
    pairs.sort_unstable();
    // The wire that each pad lies on most: the area and the wire, the first of equal ones.
    let mut on: Vec<Option<(i64, usize)>> = vec![None; metal.len()];
    for &(a, b) in &pairs {
        for (pad, wire) in [(a, b), (b, a)] {
            if metal[pad].run.is_none() && metal[wire].run.is_some() {
                let area = overlap(rects[pad], rects[wire]);
                if on[pad].is_none_or(|o| area > o.0) {
                    on[pad] = Some((area, wire));
                }
            }
        }
    }
    let mut whole: Dsu = Dsu::new(metal.len());
    for &(a, b) in &pairs {
        whole.union(id(a), id(b));
    }
    let first = first_direction(&metal, (along_x, least), &mut whole);
    let roots: Vec<usize> = (0..metal.len()).map(|i| index(whole.find(id(i)))).collect();
    let horiz: Vec<bool> = (0..metal.len())
        .map(|i| {
            let own = metal[i].run.or_else(|| on[i].and_then(|o| metal[o.1].run));
            own.map_or(first[roots[i]], |r| r.0)
        })
        .collect();
    for i in 0..metal.len() {
        if metal[i].mask == 0
            && let Some((_, wire)) = on[i]
        {
            metal[i].mask = metal[wire].mask;
        }
    }
    let mut same: Dsu = Dsu::new(metal.len());
    for &(a, b) in pairs.iter().filter(|&&(a, b)| horiz[a] == horiz[b]) {
        same.union(id(a), id(b));
    }
    let mut groups: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for i in 0..metal.len() {
        groups.entry(index(same.find(id(i)))).or_default().push(i);
    }
    // The strips of the first direction of their piece of metal, and the others.
    let (mut lead, mut rest): (Vec<Strip>, Vec<Strip>) = (Vec::new(), Vec::new());
    for shapes in groups.into_values() {
        let along = horiz[shapes[0]];
        let list = if along == first[roots[shapes[0]]] {
            &mut lead
        } else {
            &mut rest
        };
        list.extend(slabs(&metal, &shapes, along).map(|b| strip(along, b)));
    }
    let (rest, slivers) = without(&lead, &rest);
    lead.extend(rest);
    let mut all = lead;
    all.sort_unstable_by_key(|s| {
        let (along, across) = side_of(s.horiz, s.rect);
        (s.horiz, across, along, s.mask)
    });
    find_stops(&mut all);
    (all, slivers)
}

/// The strips of shapes that are no wires and their slivers, each with its mask.
pub(crate) fn join_shapes(net: NetId, shapes: &[(Rect, u8)]) -> Vec<Strip> {
    let metal = shapes.iter().map(|&(rect, mask)| {
        let run = None;
        Metal { rect, mask, run }
    });
    let (mut strips, slivers) = join(net, (true, 0), metal.collect());
    strips.extend(slivers);
    strips
}

/// The direction that goes first in each joined piece of metal, by its root: true for along x. Without a wire it is that
/// of the longer side of the piece, `along_x` for a square. A piece whose shorter side is below `least`, the width of a
/// wire, is a wire that is shorter than wide.
fn first_direction(metal: &[Metal], (along_x, least): (bool, Dbu), whole: &mut Dsu) -> Vec<bool> {
    // The length of wire along x less that along y, whether there is a wire, and the box.
    let mut sums: Vec<(i64, bool, Rect)> = metal.iter().map(|m| (0, false, m.rect)).collect();
    for (i, m) in metal.iter().enumerate() {
        let sum = &mut sums[index(whole.find(id(i)))];
        sum.2 = sum.2.union(&m.rect);
        if let Some((horiz, len)) = m.run {
            sum.0 += if horiz { len } else { -len };
            sum.1 = true;
        }
    }
    sums.into_iter()
        .map(|(balance, wired, r)| {
            if wired {
                balance >= 0
            } else {
                let (x, y) = (length((r.lo.x, r.hi.x)), length((r.lo.y, r.hi.y)));
                let least = i64::from(least);
                let long = x > y || x == y && along_x;
                // Across its shorter side it would be narrower than any wire.
                long != (x.min(y) < least && least <= x.max(y))
            }
        })
        .collect()
}

/// The strips along one direction of shapes that touch.
fn slabs(metal: &[Metal], shapes: &[usize], horiz: bool) -> impl Iterator<Item = Bar> + use<> {
    let bars: Vec<Bar> = shapes
        .iter()
        .map(|&i| {
            let (s, c) = side_of(horiz, metal[i].rect);
            let mask = metal[i].mask;
            Bar { s, c, mask }
        })
        .collect();
    let mut at: Vec<Dbu> = bars.iter().flat_map(|b| [b.s.0, b.s.1]).collect();
    at.sort_unstable();
    at.dedup();
    let mut starts: Vec<usize> = (0..bars.len()).collect();
    starts.sort_by_key(|&i| (bars[i].s.0, bars[i].c, i));
    let mut starts = starts.into_iter().peekable();
    // The mask of a wire goes before that of a pad, then that of the widest, then the lowest.
    let key = |i: usize| {
        let wired = metal[shapes[i]].run.is_some();
        (wired, length(bars[i].c), Reverse(bars[i].mask))
    };
    let mut active: Vec<usize> = Vec::new();
    let mut out: Vec<Bar> = Vec::new();
    // The strips of `out` that end at the last cut.
    let mut open: Vec<usize> = Vec::new();
    for t in at.windows(2) {
        active.retain(|&i| bars[i].s.1 > t[0]);
        while let Some(i) = starts.next_if(|&i| bars[i].s.0 <= t[0]) {
            active.push(i);
        }
        active.sort_unstable_by_key(|&i| (bars[i].c, i));
        // The shapes side by side, as one.
        let mut wide: Vec<((Dbu, Dbu), usize)> = Vec::new();
        for &i in &active {
            match wide.last_mut() {
                Some(w) if bars[i].c.0 <= w.0.1 => {
                    w.0.1 = w.0.1.max(bars[i].c.1);
                    if key(i) > key(w.1) {
                        w.1 = i;
                    }
                }
                _ => wide.push((bars[i].c, i)),
            }
        }
        let mut next = Vec::with_capacity(wide.len());
        for (c, i) in wide {
            let mask = bars[i].mask;
            let same = |&&k: &&usize| (out[k].c, out[k].mask) == (c, mask);
            if let Some(&k) = open.iter().find(same) {
                out[k].s.1 = t[1];
                next.push(k);
            } else {
                next.push(out.len());
                let s = (t[0], t[1]);
                out.push(Bar { s, c, mask });
            }
        }
        open = next;
    }
    out.into_iter()
}

fn rect_of(horiz: bool, b: Bar) -> Rect {
    let ((s0, s1), (c0, c1)) = (b.s, b.c);
    let p = |s, c| {
        if horiz {
            Point { x: s, y: c }
        } else {
            Point { x: c, y: s }
        }
    };
    Rect {
        lo: p(s0, c0),
        hi: p(s1, c1),
    }
}

/// Where a strip lies under one that runs across: along it, and how far the other one reaches across it.
type Hole = ((Dbu, Dbu), (Dbu, Dbu));

/// The strips `rest` without the stretches where a strip of `lead`, which runs across, covers at
/// least half of the width, and what no such strip covers there.
fn without(lead: &[Strip], rest: &[Strip]) -> (Vec<Strip>, Vec<Strip>) {
    let rects = |list: &[Strip]| -> Vec<Rect> { list.iter().map(|r| r.rect).collect() };
    let mut holes: Vec<Vec<Hole>> = vec![Vec::new(); rest.len()];
    pairs_between(&rects(rest), &rects(lead), |i, k| {
        let own = rest[i];
        let (s, c) = side_of(own.horiz, own.rect);
        let (over, across) = side_of(own.horiz, lead[k].rect);
        let hole = (over.0.max(s.0), over.1.min(s.1));
        let covered = 2 * common(across, c) >= length(c);
        if lead[k].horiz != own.horiz && covered && hole.0 < hole.1 {
            holes[i].push((hole, across));
        }
    });
    let (mut out, mut slivers) = (Vec::with_capacity(rest.len()), Vec::new());
    for (r, mut holes) in rest.iter().zip(holes) {
        holes.sort_unstable();
        let (s, c) = side_of(r.horiz, r.rect);
        let piece = |s: (Dbu, Dbu), c: (Dbu, Dbu)| {
            let mask = r.mask;
            Strip {
                rect: rect_of(r.horiz, Bar { s, c, mask }),
                ..*r
            }
        };
        let mut from = s.0;
        for a in holes.iter().map(|h| h.0).chain([(s.1, s.1)]) {
            if from < a.0 {
                out.push(piece((from, a.0), c));
            }
            from = from.max(a.1);
        }
        let mut cuts: Vec<Dbu> = holes.iter().flat_map(|h| [h.0.0, h.0.1]).collect();
        cuts.sort_unstable();
        cuts.dedup();
        for t in cuts.windows(2) {
            let here = holes.iter().filter(|h| h.0.0 <= t[0] && t[1] <= h.0.1);
            let mut over: Vec<(Dbu, Dbu)> = here.map(|h| h.1).collect();
            if over.is_empty() {
                continue;
            }
            over.sort_unstable();
            let mut low = c.0;
            for o in over.into_iter().chain([(c.1, c.1)]) {
                if low < o.0.min(c.1) {
                    let stops = [false; 2];
                    let sliver = piece((t[0], t[1]), (low, o.0.min(c.1)));
                    slivers.push(Strip { stops, ..sliver });
                }
                low = low.max(o.1);
            }
        }
    }
    (out, slivers)
}

/// Finds the ends of the strips of a net on one layer that are ends of its metal.
fn find_stops(strips: &mut [Strip]) {
    let rects: Vec<Rect> = strips.iter().map(|s| s.rect).collect();
    pairs_within(&rects, |i, k| {
        for (own, other) in [(i, k), (k, i)] {
            let horiz = strips[own].horiz;
            let (s, c) = side_of(horiz, rects[own]);
            let (o, across) = side_of(horiz, rects[other]);
            let beside = common(across, c);
            // Half of the width: a path reaches this far past the middle of its corner.
            let corner = Dbu::try_from(length(c) / 2).unwrap_or(0);
            let mut near = [
                (s.0, s.0.saturating_add(corner)),
                (s.1.saturating_sub(corner), s.1),
            ];
            // What reaches a little past a strip that runs across is a strip of its own, and can be
            // shorter than that. A strip that goes on in the same direction is no corner.
            if strips[other].horiz == horiz {
                near = near.map(|n| (n.0.max(s.0), n.1.min(s.1)));
            }
            for (end, at) in [s.0, s.1].into_iter().enumerate() {
                let goes_on = beside > 0 && o.0 <= at && at <= o.1;
                let turns = beside >= 0 && common(o, near[end]) > 0;
                if goes_on || turns {
                    strips[own].stops[end] = false;
                }
            }
        }
    });
}

/// A strip of a net with the nodes that its capacitance goes to.
pub(crate) struct Own {
    pub wire: Wire,
    pub strip: Strip,
    /// The stretches in order, without a gap from one end of the wire to the other.
    pub shares: Vec<Share>,
}

impl Own {
    /// The nodes of the stretches that `t0..t1` overlaps, with the overlap.
    pub(crate) fn over(&self, t0: Dbu, t1: Dbu) -> impl Iterator<Item = ([u32; 2], i64)> {
        let from = self.shares.partition_point(|s| s.t1 <= t0);
        self.shares[from..]
            .iter()
            .map(move |s| (s.nodes, length((s.t0.max(t0), s.t1.min(t1)))))
            .take_while(|s| s.1 > 0)
    }

    /// The nodes at the low and at the high end.
    pub(crate) fn ends(&self) -> [Option<u32>; 2] {
        [
            self.shares.first().map(|s| s.nodes[0]),
            self.shares.last().map(|s| s.nodes[1]),
        ]
    }
}

/// A stretch of a strip whose capacitance goes half to each of two nodes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Share {
    pub t0: Dbu,
    pub t1: Dbu,
    pub nodes: [u32; 2],
}

/// The shapes of a net on one layer that have nodes.
#[derive(Default)]
struct Carriers {
    /// The wires with pieces, by index.
    wires: Vec<usize>,
    /// The pads and square patches with their nodes.
    points: Vec<(Rect, u32)>,
}

/// The strips of the net of `graph` with their nodes, by layer.
pub(crate) fn own(graph: &Graph, net: NetId, strips: &Strips) -> Vec<Own> {
    let mut layers: BTreeMap<LayerId, Carriers> = BTreeMap::new();
    for (i, w) in graph.wires.iter().enumerate().filter(|(_, w)| w.width > 0) {
        let of = layers.entry(w.layer).or_default();
        if !graph.pieces[i].is_empty() {
            of.wires.push(i);
        } else if let Some(&n) = graph.points.get(&i) {
            of.points.push((w.rect, n));
        }
    }
    for p in &graph.pads {
        let of = layers.entry(p.layer).or_default();
        of.points.push((p.rect, p.node));
    }
    let mut out = Vec::new();
    for (layer, Carriers { wires, points }) in layers {
        let list = strips.of(layer.index(), net);
        let rects: Vec<Rect> = list.iter().map(|s| s.rect).collect();
        let mut of: Vec<(Vec<usize>, Vec<u32>)> = vec![Default::default(); list.len()];
        let along: Vec<Rect> = wires.iter().map(|&w| graph.wires[w].rect).collect();
        pairs_between(&rects, &along, |s, w| {
            if graph.wires[wires[w]].horiz == list[s].horiz && overlap(rects[s], along[w]) > 0 {
                of[s].0.push(wires[w]);
            }
        });
        let pads: Vec<Rect> = points.iter().map(|p| p.0).collect();
        pairs_between(&rects, &pads, |s, p| {
            if overlap(rects[s], pads[p]) > 0 {
                of[s].1.push(points[p].1);
            }
        });
        for (s, (wires, nodes)) in list.iter().zip(of) {
            out.push(Own {
                wire: s.wire(layer),
                strip: *s,
                shares: shares(graph, layer, s, &wires, &nodes),
            });
        }
    }
    out
}

/// The nodes of the stretches of a strip: those of the pieces of the wires it is made of, the end
/// pieces reaching to its ends; for metal without a wire along it the nearest node of its pads.
fn shares(graph: &Graph, layer: LayerId, s: &Strip, wires: &[usize], nodes: &[u32]) -> Vec<Share> {
    let ((s0, s1), _) = side_of(s.horiz, s.rect);
    let mut pieces: Vec<(Piece, usize)> = Vec::new();
    for &w in wires {
        let all = &graph.pieces[w];
        let from = all.partition_point(|p| p.c1 <= s0).min(all.len() - 1);
        let here = all[from..].iter().enumerate();
        let here = here.take_while(|(k, p)| *k == 0 || p.c0 < s1);
        pieces.extend(here.map(|(_, p)| (*p, w)));
    }
    let mut out: Vec<Share> = Vec::new();
    let mut from = s0;
    if pieces.is_empty() {
        let at = |n: u32| {
            let at = graph.nodes[index(n)].at;
            (if s.horiz { at.x } else { at.y }, n)
        };
        let mut points: Vec<(Dbu, u32)> = nodes.iter().map(|&n| at(n)).collect();
        if points.is_empty() {
            // A shape that the graph could not use: the nearest node of the layer.
            let near = (0..graph.nodes.len())
                .filter(|&n| graph.nodes[n].layer == Some(layer))
                .min_by_key(|&n| manhattan(graph.nodes[n].at, s.rect.lo));
            points.push(at(near.map_or(0, id)));
        }
        points.sort_unstable();
        points.dedup();
        for (k, &(at, n)) in points.iter().enumerate() {
            let half = points
                .get(k + 1)
                .map_or(s1, |next| at + (next.0 - at) / 2)
                .clamp(from, s1);
            if from < half {
                out.push(Share {
                    t0: from,
                    t1: half,
                    nodes: [n, n],
                });
                from = half;
            }
        }
        return out;
    }
    pieces.sort_unstable_by_key(|(p, w)| (p.c0, *w, p.c1));
    for (p, _) in &pieces {
        let to = p.c1.min(s1);
        if from < to {
            out.push(Share {
                t0: from,
                t1: to,
                nodes: [p.a, p.b],
            });
            from = to;
        }
    }
    if let Some(last) = out.last_mut() {
        last.t1 = s1;
    } else if let Some((p, _)) = pieces.last() {
        // The strip is past the ends of its wires.
        out.push(Share {
            t0: s0,
            t1: s1,
            nodes: [p.a, p.b],
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Breaks when the metal that a strip leaves at a bend is lost or counts twice.
    #[test]
    fn what_a_bend_leaves_is_a_sliver() {
        let strip = |horiz: bool, x: (Dbu, Dbu), y: (Dbu, Dbu)| Strip {
            rect: rect_of(
                true,
                Bar {
                    s: x,
                    c: y,
                    mask: 1,
                },
            ),
            net: NetId::new(3),
            mask: 1,
            horiz,
            stops: [true; 2],
            longer: [Some(0); 2],
        };
        // The wire along x ends 70 before the far side of the one along y.
        let lead = [strip(true, (0, 530), (-70, 70))];
        let rest = [strip(false, (400, 600), (-300, 300))];
        let (kept, slivers) = without(&lead, &rest);
        let boxes = |list: &[Strip]| -> Vec<Rect> { list.iter().map(|s| s.rect).collect() };
        let at = |x, y| strip(false, x, y).rect;
        assert_eq!(
            boxes(&kept),
            [at((400, 600), (-300, -70)), at((400, 600), (70, 300))]
        );
        assert_eq!(boxes(&slivers), [at((530, 600), (-70, 70))]);
        assert_eq!((slivers[0].mask, slivers[0].stops), (1, [false; 2]));
        // A second wire on top covers a part of the rest.
        let lead = [lead[0], strip(true, (300, 560), (0, 70))];
        let (_, slivers) = without(&lead, &rest);
        assert_eq!(
            boxes(&slivers),
            [at((530, 600), (-70, 0)), at((560, 600), (0, 70))]
        );
    }

    /// Breaks when a pad alone is a wire that is narrower than any, or when its longer side does not give its direction
    /// although both would do.
    #[test]
    fn a_pad_alone_is_no_narrower_than_a_wire() {
        let of = |x: Dbu, y: Dbu, along_x: bool| {
            let hi = Point { x, y };
            let lo = Point { x: 0, y: 0 };
            let (rect, mask, run) = (Rect { lo, hi }, 0, None);
            let pad = Metal { rect, mask, run };
            let (strips, slivers) = join(NetId::new(3), (along_x, 30), vec![pad]);
            assert_eq!((strips.len(), slivers.len()), (1, 0));
            strips[0].horiz
        };
        // 30 wide and 20 long.
        assert!(!of(30, 20, false));
        assert!(of(20, 30, true));
        assert!(of(40, 30, false));
        assert!(!of(30, 30, false));
        // Nothing helps here.
        assert!(of(25, 20, false));
    }
}
