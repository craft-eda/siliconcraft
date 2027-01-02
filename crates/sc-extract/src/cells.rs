//! The metal of the placed cells, as the wires of the nets see it.
//!
//! A pin shape on a routing layer is metal of the net of the pin. A pin without a net is that of the supply net that
//! the caller names for it, as the rails of a cell without logic, else ground. An obstruction is metal without a net, which is ground, unless its spacing is 0: others may
//! touch such a shape, so it stands for no metal but keeps the router out
//! (`LibraryExtra::router_only`). Those are left out and counted.
//!
//! The shapes of a cell are joined to strips once per cell of the library, like the metal of a net,
//! and stay in the frame of the cell with an index for each layer. The design has one box per
//! placed cell and the net of each of its pins, so a macro with many shapes costs the same however
//! often it is placed. A question goes to the cells whose box it meets, turned into their frame.

use std::collections::BTreeMap;

use craft_api::diag::Diagnostic;
use craft_core::geom::{Orient, Point, Rect, place_rect};
use craft_core::id::{InstId, LibCellId, NetId};
use craft_db::library::Master;
use craft_db::{Design, LibSet, MasterRef, PlaceStatus};
use craft_kernel::try_map;
use rstar::{AABB, RTree, RTreeObject};

use crate::cap::side_of;
use crate::strips::{Strip, join_shapes};
use crate::{SupplyOf, Tech};

/// The net of metal that has none: its capacitance is to ground.
pub(crate) const GROUND: NetId = NetId::new(u32::MAX);
/// The mask of a shape that gives none on a layer with several: one of the first two.
pub(crate) const EITHER: u8 = u8::MAX;

/// The metal of a cell of the library in its own frame. The net of a strip is the number of its
/// pin, or [`GROUND`] for an obstruction.
struct Cell {
    size: Point,
    /// The box of its shapes, which can reach past its size.
    hull: Rect,
    /// By layer number.
    trees: BTreeMap<usize, RTree<Strip>>,
    /// The number of its shapes for the router only, by layer number.
    left_out: BTreeMap<usize, u64>,
}

/// A placed cell.
#[derive(Clone, Copy)]
struct Placed {
    rect: Rect,
    /// Its place in [`Cells::insts`].
    at: u32,
}

impl RTreeObject for Placed {
    type Envelope = AABB<[i64; 2]>;

    fn envelope(&self) -> Self::Envelope {
        let p = |p: Point| [i64::from(p.x), i64::from(p.y)];
        AABB::from_corners(p(self.rect.lo), p(self.rect.hi))
    }
}

struct Inst {
    cell: LibCellId,
    at: Point,
    orient: Orient,
    /// The place of the net of its first pin in [`Cells::nets`].
    nets: u32,
}

/// The metal of all placed cells.
pub(crate) struct Cells {
    /// Of the cells of the library that are placed.
    metal: BTreeMap<LibCellId, Cell>,
    insts: Vec<Inst>,
    /// The net of each pin of each cell, in the order of the pins of the library cell.
    nets: Vec<NetId>,
    tree: RTree<Placed>,
    /// Whether any cell has metal on a layer, by layer number.
    on: Vec<bool>,
    /// The placed shapes that are for the router only, by layer number.
    pub left_out: BTreeMap<usize, u64>,
}

/// The orientation that takes a shape back.
fn back(o: Orient) -> Orient {
    match o {
        Orient::E => Orient::W,
        Orient::W => Orient::E,
        // Half a turn and the mirrored ones undo themselves.
        other => other,
    }
}

/// Whether x and y change places.
fn turns(o: Orient) -> bool {
    matches!(o, Orient::E | Orient::W | Orient::FE | Orient::FW)
}

/// The size of a placed cell.
fn placed_size(size: Point, o: Orient) -> Point {
    if turns(o) {
        Point {
            x: size.y,
            y: size.x,
        }
    } else {
        size
    }
}

/// A strip of a cell as it is placed.
fn place(s: &Strip, size: Point, o: Orient, at: Point) -> Option<Strip> {
    let rect = place_rect(s.rect, size, o, at)?;
    let horiz = s.horiz != turns(o);
    // The low end of the strip is at its high end when the cell is turned or mirrored that way.
    let low_end = {
        let mut r = s.rect;
        if s.horiz {
            r.hi.x = r.lo.x;
        } else {
            r.hi.y = r.lo.y;
        }
        place_rect(r, size, o, at)?
    };
    let kept = side_of(horiz, low_end).0.0 == side_of(horiz, rect).0.0;
    let [low, high] = s.stops;
    Some(Strip {
        rect,
        horiz,
        stops: if kept { [low, high] } else { [high, low] },
        longer: [Some(0); 2],
        ..*s
    })
}

impl Cell {
    fn new(m: &Master, router_only: &[u32], tech: &Tech) -> Self {
        let known = |slot: usize| tech.layers.get(slot).is_some_and(|l| l.metal.is_some());
        let mut shapes: BTreeMap<(usize, NetId), Vec<(Rect, u8)>> = BTreeMap::new();
        let mut left_out: BTreeMap<usize, u64> = BTreeMap::new();
        let mut add = |s: &craft_db::library::Shape, owner: NetId| {
            let slot = s.layer.index();
            if known(slot) && s.rect.lo.x < s.rect.hi.x && s.rect.lo.y < s.rect.hi.y {
                let mask = match s.mask {
                    None if tech.layers[slot].masks > 1 => EITHER,
                    m => m.map_or(0, |m| u8::try_from(m).unwrap_or(EITHER - 1)),
                };
                shapes
                    .entry((slot, owner))
                    .or_default()
                    .push((s.rect, mask));
            }
        };
        for (i, p) in (0..).zip(&m.pins) {
            p.shapes.iter().for_each(|s| add(s, NetId::new(i)));
        }
        for (i, s) in (0..).zip(&m.obstructions) {
            if router_only.binary_search(&i).is_ok() {
                if known(s.layer.index()) {
                    *left_out.entry(s.layer.index()).or_insert(0) += 1;
                }
            } else {
                add(s, GROUND);
            }
        }
        let mut strips: BTreeMap<usize, Vec<Strip>> = BTreeMap::new();
        for ((slot, owner), list) in shapes {
            let of = strips.entry(slot).or_default();
            of.extend(join_shapes(owner, &list));
        }
        let hull = strips.values().flatten().map(|s| s.rect);
        Self {
            size: m.size,
            hull: hull.reduce(|a, b| a.union(&b)).unwrap_or(Rect {
                lo: m.size,
                hi: m.size,
            }),
            trees: strips
                .into_iter()
                .map(|(slot, list)| (slot, RTree::bulk_load(list)))
                .collect(),
            left_out,
        }
    }
}

impl Cells {
    /// The metal of the placed cells of `d` on the layers with a metal number.
    pub(crate) fn new(
        d: &Design,
        libs: &LibSet,
        tech: &Tech,
        supply: &SupplyOf,
    ) -> Result<Self, Diagnostic> {
        let t = &d.insts;
        let placed = |r: u32| -> Option<LibCellId> {
            if !*t.alive.get(r) || *t.status.get(r) == PlaceStatus::Unplaced {
                return None;
            }
            match *t.master.get(r) {
                MasterRef::LibCell(c) if c.raw() < libs.cell_count() => Some(c),
                _ => None,
            }
        };
        let mut used: Vec<LibCellId> = (0..t.len()).filter_map(placed).collect();
        used.sort_unstable();
        used.dedup();
        let made = try_map(&used, |_, &c| {
            Ok(Cell::new(libs.master(c), libs.router_only(c), tech))
        })?;
        let metal: BTreeMap<LibCellId, Cell> = used.into_iter().zip(made).collect();
        let mut on = vec![false; tech.layers.len()];
        for slot in metal.values().flat_map(|c| c.trees.keys()) {
            on[*slot] = true;
        }
        let pins = d.inst_pins();
        let rows: Vec<u32> = (0..t.len()).collect();
        // The pins are found by name: a few per cell, or many for a few macros.
        let nets_of = try_map(&rows, |_, &r| {
            let Some(c) = placed(r).filter(|c| !metal[c].trees.is_empty()) else {
                return Ok(Vec::new());
            };
            let master = &libs.master(c).pins;
            let mut nets: Vec<Option<NetId>> = vec![None; master.len()];
            for &p in pins.row(InstId::new(r).index()) {
                let name = d.names.get(d.pins.port.get(p.raw()).raw());
                // The pins of a library cell are sorted by name.
                if let Ok(i) = master.binary_search_by(|m| m.name.as_str().cmp(name)) {
                    nets[i] = *d.pins.net.get(p.raw());
                }
            }
            let or_supply = nets
                .into_iter()
                .zip(master)
                .map(|(net, m)| net.or_else(|| supply(&m.name)).unwrap_or(GROUND));
            Ok(or_supply.collect())
        })?;
        let (mut insts, mut nets, mut boxes) = (Vec::new(), Vec::new(), Vec::new());
        let mut left_out: BTreeMap<usize, u64> = BTreeMap::new();
        for (r, of) in (0..).zip(nets_of) {
            let Some(id) = placed(r) else { continue };
            let cell = &metal[&id];
            for (slot, n) in &cell.left_out {
                *left_out.entry(*slot).or_insert(0) += n;
            }
            let (Ok(at), Ok(first)) = (u32::try_from(insts.len()), u32::try_from(nets.len()))
            else {
                break;
            };
            if cell.trees.is_empty() {
                continue;
            }
            let orient = *t.orient.get(r);
            let origin = Point {
                x: *t.x.get(r),
                y: *t.y.get(r),
            };
            let Some(rect) = place_rect(cell.hull, cell.size, orient, origin) else {
                continue;
            };
            insts.push(Inst {
                cell: id,
                at: origin,
                orient,
                nets: first,
            });
            nets.extend(of);
            boxes.push(Placed { rect, at });
        }
        Ok(Self {
            metal,
            insts,
            nets,
            tree: RTree::bulk_load(boxes),
            on,
            left_out,
        })
    }

    /// Calls `f` for each strip on the layer `slot` that touches `q`, with its net.
    pub(crate) fn each(&self, slot: usize, q: Rect, f: &mut dyn FnMut(Strip)) {
        if !self.on.get(slot).is_some_and(|on| *on) {
            return;
        }
        let corner = |p: Point| [i64::from(p.x), i64::from(p.y)];
        for placed in self
            .tree
            .locate_in_envelope_intersecting(AABB::from_corners(corner(q.lo), corner(q.hi)))
        {
            let inst = &self.insts[placed.at as usize];
            let cell = &self.metal[&inst.cell];
            let Some(tree) = cell.trees.get(&slot) else {
                continue;
            };
            let (at, o) = (inst.at, inst.orient);
            // The part of the question at the shapes of the cell, in its frame.
            let part = Rect {
                lo: Point {
                    x: q.lo.x.max(placed.rect.lo.x).saturating_sub(at.x),
                    y: q.lo.y.max(placed.rect.lo.y).saturating_sub(at.y),
                },
                hi: Point {
                    x: q.hi.x.min(placed.rect.hi.x).saturating_sub(at.x),
                    y: q.hi.y.min(placed.rect.hi.y).saturating_sub(at.y),
                },
            };
            let zero = Point { x: 0, y: 0 };
            let Some(part) = place_rect(part, placed_size(cell.size, o), back(o), zero) else {
                continue;
            };
            let window = AABB::from_corners(corner(part.lo), corner(part.hi));
            for s in tree.locate_in_envelope_intersecting(window) {
                let Some(mut strip) = place(s, cell.size, o, at) else {
                    continue;
                };
                strip.net = if s.net == GROUND {
                    GROUND
                } else {
                    self.nets[inst.nets as usize + s.net.index()]
                };
                f(strip);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Breaks when a question is turned the wrong way, or the ends or the direction of a strip do not
    /// follow the cell.
    #[test]
    fn a_strip_turns_with_its_cell_and_back() {
        let size = Point { x: 100, y: 60 };
        let rect = |a, b, c, d| Rect {
            lo: Point { x: a, y: b },
            hi: Point { x: c, y: d },
        };
        let s = Strip {
            rect: rect(10, 20, 50, 30),
            net: NetId::new(3),
            mask: 2,
            horiz: true,
            stops: [true, false],
            longer: [Some(0); 2],
        };
        let at = Point { x: 1000, y: 2000 };
        // The low end along the strip is an end of metal where the cell keeps its direction.
        for (o, want, stops) in [
            (Orient::N, rect(1010, 2020, 1050, 2030), [true, false]),
            (Orient::S, rect(1050, 2030, 1090, 2040), [false, true]),
            (Orient::FN, rect(1050, 2020, 1090, 2030), [false, true]),
            (Orient::FS, rect(1010, 2030, 1050, 2040), [true, false]),
            (Orient::W, rect(1030, 2010, 1040, 2050), [true, false]),
            (Orient::E, rect(1020, 2050, 1030, 2090), [false, true]),
            (Orient::FW, rect(1020, 2010, 1030, 2050), [true, false]),
            (Orient::FE, rect(1030, 2050, 1040, 2090), [false, true]),
        ] {
            let p = place(&s, size, o, at).unwrap();
            assert_eq!((p.rect, p.stops), (want, stops), "{o:?}");
            assert_eq!(p.horiz, !turns(o), "{o:?}");
            let home = Rect {
                lo: Point {
                    x: p.rect.lo.x - at.x,
                    y: p.rect.lo.y - at.y,
                },
                hi: Point {
                    x: p.rect.hi.x - at.x,
                    y: p.rect.hi.y - at.y,
                },
            };
            let zero = Point { x: 0, y: 0 };
            let home = place_rect(home, placed_size(size, o), back(o), zero);
            assert_eq!(home, Some(s.rect), "{o:?}");
        }
    }
}
