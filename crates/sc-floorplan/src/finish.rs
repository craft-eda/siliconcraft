//! The plan of `floorplan.finish_io`: corners, fillers, bond pads, the ring nets and the
//! terminals of the pad ports, from the pads as they are.
//!
//! The finish first forgets what it made before (the corners, fillers and bond pads that the
//! record lists, and the pins of the pad ports), then builds from the pads and the rules. Nothing
//! is assumed: the cells come from `io_cells` or the library roles, the sides on which a corner
//! abuts from its LEF subclass or the edges that carry its pins, the supply pin of a role from the
//! Liberty pad data or the only LEF pin of its use.
//!
//! Work: the checks and the layout are per guide and run in parallel (the fill of a guide is the
//! only part that grows with the die side: one cell per filler). The runs of the ring and the rest
//! are serial and grow with the number of pads and corners, which is edit-sized beside the design.
//! The output is the same at any thread count: guides are laid out in guide order, cells by
//! position. Memory is bounded by the number of cells made.

use std::collections::{BTreeMap, BTreeSet};

use rayon::prelude::*;
use sc_api::diag::Diagnostic;
use sc_core::geom::{Orient, Point, Rect, centre2, place_rect, sideways};
use sc_core::id::{InstId, IoPinId, LayerId, LibCellId, ModuleId, PortId};
use sc_core::names::NameLookup as _;
use sc_db::library::io::IoRole;
use sc_db::library::{Library, Master};
use sc_db::{Design, LibSet};
use sc_pins::io::GUIDES;
use sc_pins::{IoRules, MadeKind, MadePad, RingPin, RingRun};

use crate::codes;
use crate::pads::{
    Box4, PadPort, Side, along_depth, box_of, cell_side, guide_len, orient_for, place_of, size_of,
    to_i32, um,
};
use crate::ring::{Kind, PREFIXES, Ring, collect, complete, outer_ok, overlap, pos_len};

/// What `floorplan.finish_io` is asked to do.
#[derive(Debug, Clone, Copy)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "the four switches of the command"
)]
pub struct Options {
    /// Fill each guide that has pads, from corner to corner.
    pub fill: bool,
    /// Make a corner where two guides with pads meet.
    pub corners: bool,
    /// Make a bond pad on each pad.
    pub bond_pads: bool,
    /// Store the ring nets: the rails of each run and the net each is on.
    pub connect: bool,
}

/// A cell the finish makes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewCell {
    /// The instance name.
    pub name: String,
    /// The cell.
    pub cell: LibCellId,
    /// What it is.
    pub kind: MadeKind,
    /// The lower-left corner of the placed cell.
    pub at: Point,
    /// The orientation.
    pub orient: Orient,
}

/// The terminal of a pad port.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Terminal {
    /// The port.
    pub port: PortId,
    /// Its name.
    pub name: String,
    /// The cell of the pad that carries it.
    pub pad_cell: String,
    /// The layer of the shape.
    pub layer: LayerId,
    /// The location of the terminal.
    pub at: Point,
    /// The shape relative to the location.
    pub shape: Rect,
}

/// What the finish does.
#[derive(Debug, Default, PartialEq)]
pub struct FinishPlan {
    /// The instances an earlier finish made, which are deleted.
    pub deletes: Vec<InstId>,
    /// The pins of the pad ports (die-edge pins and earlier terminals), which are deleted.
    pub remove_pins: Vec<IoPinId>,
    /// The cells to make and place, corners first, then fillers by guide and position, then bond
    /// pads by pad.
    pub cells: Vec<NewCell>,
    /// The terminals, in port order.
    pub terminals: Vec<Terminal>,
    /// The ring nets of each run, sorted by name; empty without `connect`.
    pub ring: Vec<RingRun>,
    /// The made list after the finish.
    pub made: Vec<MadePad>,
    /// The notes.
    pub notes: Vec<Diagnostic>,
    /// The guides with pads, in guide order.
    pub guides: Vec<&'static str>,
    /// The number of runs of the ring after the finish.
    pub runs: usize,
}

/// Corner `i` joins guide `GUIDES[i]` (at its end) and guide `GUIDES[(i + 1) % 4]` (at its
/// start): the lower-right, upper-right, upper-left and lower-left corner of the die.
const CORNER_NAMES: [&str; 4] = ["bottom_right", "right_top", "top_left", "left_bottom"];

/// The sides of a drawn corner cell on which it abuts its neighbours, after the corner of the
/// die it is placed at: lower-right abuts west and north, and so on.
fn needed(corner: usize) -> [Side; 2] {
    match corner {
        0 => [Side::West, Side::North],
        1 => [Side::West, Side::South],
        2 => [Side::East, Side::South],
        _ => [Side::East, Side::North],
    }
}

/// Where a side goes under one of the four orientations that keep the size of the cell.
fn turned(side: Side, o: Orient) -> Side {
    let flip_x = |s| match s {
        Side::East => Side::West,
        Side::West => Side::East,
        s => s,
    };
    let flip_y = |s| match s {
        Side::North => Side::South,
        Side::South => Side::North,
        s => s,
    };
    match o {
        Orient::S => flip_y(flip_x(side)),
        Orient::FN => flip_x(side),
        Orient::FS => flip_y(side),
        _ => side,
    }
}

/// The two sides on which a drawn corner cell abuts: from its LEF corner subclass (a corner at
/// the lower left abuts east and north), else the sides whose edges carry pin shapes.
#[allow(
    clippy::many_single_char_names,
    reason = "the cell size and the side bits"
)]
pub(crate) fn abut_sides(m: &Master) -> Result<[Side; 2], String> {
    use sc_db::library::io::ClassSub::{
        EndcapBottomLeft, EndcapBottomRight, EndcapTopLeft, EndcapTopRight,
    };
    match m.io.as_ref().and_then(|i| i.sub) {
        Some(EndcapBottomLeft) => return Ok([Side::East, Side::North]),
        Some(EndcapBottomRight) => return Ok([Side::West, Side::North]),
        Some(EndcapTopLeft) => return Ok([Side::East, Side::South]),
        Some(EndcapTopRight) => return Ok([Side::West, Side::South]),
        _ => {}
    }
    // The two sides whose edges carry the most pin shapes: a ring pin runs along the edge on
    // which the corner abuts its neighbour, and a few shapes of the turn reach the others.
    let (w, h) = (m.size.x, m.size.y);
    let mut count = [0_u32; 4];
    for s in m.pins.iter().flat_map(|p| &p.shapes) {
        let r = s.rect;
        for (k, touches) in [r.lo.x == 0, r.hi.x == w, r.lo.y == 0, r.hi.y == h]
            .into_iter()
            .enumerate()
        {
            count[k] += u32::from(touches);
        }
    }
    let name = ["west", "east", "south", "north"];
    let as_side = |k: usize| [Side::West, Side::East, Side::South, Side::North][k];
    let mut order: Vec<usize> = (0..4).collect();
    order.sort_by_key(|&k| (std::cmp::Reverse(count[k]), k));
    let (a, b, c) = (order[0], order[1], order[2]);
    if (a < 2) != (b < 2) && count[b] > count[c] {
        Ok([as_side(a), as_side(b)])
    } else {
        Err(format!(
            "it has no corner subclass and the pin shapes on its edges ({}) do not single out two adjacent sides",
            (0..4)
                .map(|k| format!("{} {}", name[k], count[k]))
                .collect::<Vec<_>>()
                .join(", ")
        ))
    }
}

/// The orientation (one of the four that keep the size) that turns the abutting sides of the
/// drawn cell to the sides of corner `corner`.
fn corner_orient(sides: [Side; 2], corner: usize) -> Orient {
    let want = needed(corner);
    [Orient::N, Orient::S, Orient::FN, Orient::FS]
        .into_iter()
        .find(|&o| {
            let t = [turned(sides[0], o), turned(sides[1], o)];
            (t[0] == want[0] && t[1] == want[1]) || (t[0] == want[1] && t[1] == want[0])
        })
        .unwrap_or(Orient::N)
}

/// The box of a corner cell of size `size` (as drawn, not turned) at corner `corner`.
pub(crate) fn corner_box(die: Rect, offset: i64, corner: usize, size: (i64, i64)) -> Box4 {
    let (lo_x, lo_y) = (i64::from(die.lo.x) + offset, i64::from(die.lo.y) + offset);
    let (hi_x, hi_y) = (i64::from(die.hi.x) - offset, i64::from(die.hi.y) - offset);
    let (w, h) = size;
    match corner {
        0 => (hi_x - w, lo_y, hi_x, lo_y + h),
        1 => (hi_x - w, hi_y - h, hi_x, hi_y),
        2 => (lo_x, hi_y - h, lo_x + w, hi_y),
        _ => (lo_x, lo_y, lo_x + w, lo_y + h),
    }
}

fn cell_id(libs: &LibSet, lib: usize, master: usize) -> LibCellId {
    let base: usize = libs.libs[..lib]
        .iter()
        .map(|l| l.library.masters.len())
        .sum();
    LibCellId::new(u32::try_from(base + master).unwrap_or(u32::MAX))
}

fn names_of(v: &[(usize, usize)], libs: &[&Library]) -> String {
    v.iter()
        .map(|&(l, m)| libs[l].masters[m].name.clone())
        .collect::<Vec<_>>()
        .join(", ")
}

/// The largest shape of pin `pin` of master `m` placed at `at` with `orient`, with its layer.
fn pin_shape(m: &Master, pin: &str, at: Point, orient: Orient) -> Option<(LayerId, Rect)> {
    let p = m.pins.iter().find(|p| p.name == pin)?;
    let mut best: Option<(i64, LayerId, Rect)> = None;
    for s in &p.shapes {
        let r = place_rect(s.rect, m.size, orient, at)?;
        let area = r.area();
        if best.as_ref().is_none_or(|b| area > b.0) {
            best = Some((area, s.layer, r));
        }
    }
    best.map(|b| (b.1, b.2))
}

/// The orientation of a filler of cell `m` on `guide`, and whether it turns the cell sideways.
///
/// The side of the drawn cell that faces the die edge is its bond side, told as for a supply pad
/// (`cell_side`: the marked pad pins, else `io_cells bond_side`, else the shapes of all its
/// pins). A cell whose side cannot be told is placed as drawn with the north side out only when
/// its pin shapes are the same under both orientations (symmetric rails); otherwise the side is
/// needed.
fn filler_orient(io: &IoRules, m: &Master, guide: &str) -> Result<(Orient, bool), Diagnostic> {
    if let (Some(side), _) = cell_side(io, m) {
        return Ok(orient_for(side, guide));
    }
    let (north, south) = (
        orient_for(Side::North, guide),
        orient_for(Side::South, guide),
    );
    let placed = |o: Orient| {
        let mut v: Vec<(String, LayerId, Option<Rect>)> = m
            .pins
            .iter()
            .flat_map(|p| {
                p.shapes.iter().map(|s| {
                    (
                        p.name.clone(),
                        s.layer,
                        place_rect(s.rect, m.size, o, Point { x: 0, y: 0 }),
                    )
                })
            })
            .collect();
        v.sort_by_key(|(n, l, r)| (n.clone(), *l, r.map(|r| (r.lo.x, r.lo.y, r.hi.x, r.hi.y))));
        v
    };
    if placed(north.0) == placed(south.0) {
        return Ok(north);
    }
    Err(Diagnostic::new(
        codes::IO_FILLER_SIDE,
        format!(
            "the side of the filler {} that faces the die edge cannot be told: the shapes of its pins do not lie on one side and its rails are not the same when it is turned; name the side of the drawn cell that holds the bond pad in io_cells bond_side",
            m.name
        ),
    ))
}

/// A guide that has pads: its cells sorted by position, with the interval left for fill.
struct Lane<'a> {
    guide: &'static str,
    /// (position, length, name, box) of each pad, sorted by position.
    cells: Vec<(i64, i64, &'a str, Box4)>,
    from: i64,
    to: i64,
}

/// The fill of a lane: `(position, filler index)` pairs in position order, or the position and
/// length of the gap that does not close.
type Filled = Result<Vec<(i64, usize)>, (i64, i64)>;

fn gcd(a: i64, b: i64) -> i64 {
    if b == 0 { a } else { gcd(b, a % b) }
}

/// The fill of one lane: every gap closed exactly with the fewest fillers, the widest first.
///
/// The fewest cells of each length up to the longest gap come from one table over steps of the
/// greatest common divisor of the widths (`best[k]` is the fewest fillers for `k` steps), so a
/// gap that the fillers can close is found even where taking the widest first would leave a
/// remainder. A gap that no combination closes is the error. The table has one entry for each
/// step of the longest gap: memory is bounded by the lane length over that divisor.
fn fill_lane(lane: &Lane<'_>, widths: &[i64]) -> Filled {
    let mut gaps: Vec<(i64, i64)> = Vec::new();
    let mut at = lane.from;
    let mut stops: Vec<(i64, i64)> = lane.cells.iter().map(|c| (c.0, c.0 + c.1)).collect();
    stops.push((lane.to, lane.to));
    for (start, end) in stops {
        if start > at {
            gaps.push((at, start - at));
        }
        at = at.max(end);
    }
    if gaps.is_empty() {
        return Ok(Vec::new());
    }
    let g0 = widths.iter().copied().filter(|w| *w > 0).fold(0, gcd);
    if g0 == 0 {
        return Err(gaps[0]);
    }
    if let Some(&bad) = gaps.iter().find(|g| g.1 % g0 != 0) {
        return Err(bad);
    }
    // Widest first.
    let mut order: Vec<usize> = (0..widths.len()).filter(|&i| widths[i] > 0).collect();
    order.sort_by_key(|&i| (std::cmp::Reverse(widths[i]), i));
    let step = |i: usize| usize::try_from(widths[i] / g0).unwrap_or(usize::MAX);
    let longest = gaps.iter().map(|g| g.1).max().unwrap_or(0);
    let n = usize::try_from(longest / g0).unwrap_or(0);
    let mut best: Vec<u32> = vec![u32::MAX; n + 1];
    best[0] = 0;
    for k in 1..=n {
        for &i in &order {
            let w = step(i);
            if w <= k && best[k - w] != u32::MAX {
                best[k] = best[k].min(best[k - w] + 1);
            }
        }
    }
    let mut out = Vec::new();
    for (start, len) in gaps {
        let mut k = usize::try_from(len / g0).unwrap_or(0);
        if best[k] == u32::MAX {
            return Err((start, len));
        }
        let mut pos = start;
        while k > 0 {
            let Some(&i) = order.iter().find(|&&i| {
                step(i) <= k && best[k - step(i)] != u32::MAX && best[k - step(i)] + 1 == best[k]
            }) else {
                return Err((start, len));
            };
            out.push((pos, i));
            pos += widths[i];
            k -= step(i);
        }
    }
    Ok(out)
}

/// The rails of a cell master: pin names with the chip net `io_ring_nets` gives them.
type Rails<'a> = Vec<(&'a str, Option<&'a str>)>;

/// A cell of the ring after the finish: its name, cell, box and whether it is a corner.
type Item = (String, LibCellId, Box4, bool);

/// The runs of the cells `items` with their ring nets, and the note that names the rails no
/// `io_ring_nets` entry names.
///
/// A run is a maximal chain of abutting cells. A rail of a cell is a pin that abuts
/// ([`crate::ring::rails`]). A rail name is one net along a chain of cells that carry it and cells
/// with no pins at all (an abstract slice drawn as obstructions only, whose rails are not in the
/// abstract: continuity through it is assumed); a cell that has pins but not the rail cuts the
/// chain, so one rail name can have several segments in a run and two cells that do not abut are
/// never joined. A listed rail is on the chip net of its `io_ring_nets` entry; any other is on the
/// ring net `<first cell>.<pin>_RING` of its segment (the lowest, then leftmost carrier), the net
/// the reference pad tool makes for the pins it joins by abutment. The work is serial and grows
/// with the cells of the ring, their pins and the rails of a run (a few thousand cells on a
/// chip); the rails of each cell master are found once.
#[allow(
    clippy::too_many_lines,
    reason = "the runs, then the rails of each, then the chains of a rail"
)]
fn ring_runs(io: &IoRules, libs: &LibSet, items: &[Item]) -> (Vec<RingRun>, Option<Diagnostic>) {
    // The cells in the order of their boxes (lowest, then leftmost, then by name): the order of
    // the cells of a run does not depend on the order the caller found them in.
    let mut sorted: Vec<Item> = items.to_vec();
    sorted.sort_by(|a, b| (a.2.1, a.2.0, &a.0).cmp(&(b.2.1, b.2.0, &b.0)));
    let items = &sorted[..];
    let boxes: Vec<Box4> = items.iter().map(|c| c.2).collect();
    let labels = crate::ring::runs(&boxes);
    let mut by_run: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for (i, l) in labels.iter().enumerate() {
        by_run.entry(*l).or_default().push(i);
    }
    let mut adjacent: Vec<Vec<usize>> = vec![Vec::new(); items.len()];
    for (i, j, _, _) in crate::ring::pairs(&boxes) {
        adjacent[i].push(j);
        adjacent[j].push(i);
    }
    let mut cache: BTreeMap<(LibCellId, bool), Rails<'_>> = BTreeMap::new();
    for (_, cell, _, corner) in items {
        cache
            .entry((*cell, *corner))
            .or_insert_with(|| crate::ring::rails(io, libs.master(*cell), *corner));
    }
    let key = |i: usize| (items[i].2.1, items[i].2.0, items[i].0.as_str());
    let mut unlisted: BTreeSet<String> = BTreeSet::new();
    let mut out: Vec<RingRun> = Vec::new();
    for members in by_run.values() {
        let first = members
            .iter()
            .copied()
            .min_by_key(|&i| key(i))
            .unwrap_or(members[0]);
        let mut names: BTreeMap<&str, Option<&str>> = BTreeMap::new();
        for &i in members {
            for (pin, net) in &cache[&(items[i].1, items[i].3)] {
                names.entry(pin).or_insert(*net);
            }
        }
        let mut segments: Vec<RingPin> = Vec::new();
        for (pin, listed) in names {
            let has_rail = |i: usize| {
                cache[&(items[i].1, items[i].3)]
                    .iter()
                    .any(|(p, _)| *p == pin)
            };
            let pinless = |i: usize| libs.master(items[i].1).pins.is_empty();
            let mut seen: BTreeSet<usize> = BTreeSet::new();
            for &start in members.iter().filter(|&&i| has_rail(i)) {
                if seen.contains(&start) {
                    continue;
                }
                // The chain through carriers and pinless cells.
                let mut chain: Vec<usize> = vec![start];
                seen.insert(start);
                let mut at = 0;
                while at < chain.len() {
                    for &n in &adjacent[chain[at]] {
                        if (has_rail(n) || pinless(n)) && seen.insert(n) {
                            chain.push(n);
                        }
                    }
                    at += 1;
                }
                let mut carriers: Vec<usize> = chain.into_iter().filter(|&i| has_rail(i)).collect();
                carriers.sort_unstable();
                let head = carriers
                    .iter()
                    .copied()
                    .min_by_key(|&i| key(i))
                    .unwrap_or(start);
                let net = listed.map_or_else(
                    || {
                        unlisted.insert(pin.to_owned());
                        format!("{}.{pin}_RING", items[head].0)
                    },
                    str::to_owned,
                );
                segments.push(RingPin {
                    pin: pin.to_owned(),
                    net,
                    cells: carriers.iter().map(|&i| items[i].0.clone()).collect(),
                });
            }
        }
        if segments.is_empty() {
            continue;
        }
        segments.sort_by(|a, b| (&a.pin, &a.cells[0]).cmp(&(&b.pin, &b.cells[0])));
        out.push(RingRun {
            name: items[first].0.clone(),
            cells: members.iter().map(|&i| items[i].0.clone()).collect(),
            pins: segments,
        });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    let note = (!unlisted.is_empty()).then(|| {
        Diagnostic::new(
            codes::IO_RING_NET_DEFAULT,
            format!(
                "{} ring rails are in no io_ring_nets entry and are on the ring net <first cell>.<pin>_RING of their segment: {}",
                unlisted.len(),
                unlisted.iter().cloned().collect::<Vec<_>>().join(", ")
            ),
        )
    });
    (out, note)
}

/// The ring nets of the cells as they are now: the placed pads and the corners and fillers an
/// earlier finish made, from the rules in the record. The stored ring is compared with this.
///
/// # Errors
/// The errors of [`collect`] and `FLP0098` and `FLP0122` for pads that are not placed or made.
pub fn current_runs(d: &Design, libs: &LibSet, top: ModuleId) -> Result<Vec<RingRun>, Diagnostic> {
    let record = sc_pins::record_of(d);
    let Some((io, made)) = record.and_then(|r| r.io.as_ref().map(|io| (io, &r.made[..]))) else {
        return Ok(Vec::new());
    };
    let ring = collect(d, libs, top, io, made, &[])?;
    complete(&ring)?;
    Ok(runs_of_ring(d, libs, io, &ring))
}

/// The ring nets of an already collected, complete ring ([`current_runs`] without the checks).
#[must_use]
pub fn runs_of_ring(d: &Design, libs: &LibSet, io: &IoRules, ring: &Ring) -> Vec<RingRun> {
    let items: Vec<Item> = ring
        .pads
        .iter()
        .chain(&ring.made)
        .map(|c| {
            (
                d.name(*d.insts.name.get(c.inst.raw())).to_owned(),
                c.cell,
                c.b,
                c.kind == Kind::Corner,
            )
        })
        .collect();
    ring_runs(io, libs, &items).0
}

/// Plans the finish of the ring.
///
/// # Errors
/// `FLP0080`, `FLP0081`, `FLP0090`, `FLP0092`, `FLP0098` to `FLP0106`, `FLP0118`, `FLP0122`,
/// `FLP0126`, `FLP0127`, `PIN0009`, `PIN0050`, `PIN0051`, `PIN0052`, `PIN0055`, `PIN0067` and the
/// errors of the supply cells and the grid of `sc_pins::io`.
#[allow(
    clippy::too_many_lines,
    reason = "the steps in order: forget, check, corners, fill, bond pads, terminals, ring nets"
)]
#[allow(
    clippy::many_single_char_names,
    reason = "box corners and loop indexes"
)]
pub fn plan(
    d: &Design,
    libs: &LibSet,
    top: ModuleId,
    opts: &Options,
) -> Result<FinishPlan, Diagnostic> {
    let record = sc_pins::record_of(d);
    let io = record.and_then(|r| r.io.as_ref()).ok_or_else(|| {
        Diagnostic::new(
            codes::NO_IO_RULES,
            "the design has no I/O rules; read a pin rule file with I/O tables (floorplan.pin_rules) first",
        )
    })?;
    let die = d.die.ok_or_else(|| {
        Diagnostic::new(
            codes::PADS_NO_DIE,
            "the ring sits on the die edge, and the design has no die; run floorplan.init or read a DEF with a die first",
        )
    })?;
    let made_in: &[MadePad] = record.map_or(&[], |r| &r.made[..]);
    let units = i64::from(libs.dbu_per_micron());
    let lib_refs: Vec<&Library> = libs.libs.iter().map(|l| &*l.library).collect();
    let ring = collect(d, libs, top, io, made_in, &PREFIXES)?;
    complete(&ring)?;
    let mut plan = FinishPlan::default();
    // Forget what the finish made before.
    plan.deletes.clone_from(&ring.old);
    for p in &ring.pad_list {
        plan.remove_pins.extend(d.io_pins_of(p.port));
    }

    // Every pad is on its guide, and no two cells overlap.
    check_pads(&ring, io, die, units)?;
    // One test of whether a guide has pads, for the corners here and for the grid of `guide_ends`.
    let ruled = sc_pins::io::ruled_guides(io);
    let have = |g: &str| {
        GUIDES
            .iter()
            .position(|x| *x == g)
            .is_some_and(|i| ruled[i])
    };

    // Corners.
    let mut corner_cells: Vec<(usize, NewCell, Box4)> = Vec::new();
    if opts.corners {
        let wanted: Vec<usize> = (0..4).filter(|&i| ruled[i] && ruled[(i + 1) % 4]).collect();
        if !wanted.is_empty() {
            let cells = sc_pins::io::role_cells(io, &lib_refs, IoRole::Corner)?;
            let &[(lib, master)] = &cells[..] else {
                return Err(Diagnostic::new(
                    codes::IO_NO_CORNER,
                    if cells.is_empty() {
                        "two guides with pads meet and no corner cell is named in io_cells or decided by the library; name it in io_cells corner, or set corners = false".to_owned()
                    } else {
                        format!(
                            "two guides with pads meet and the library decides several corner cells ({}); name one in io_cells corner",
                            names_of(&cells, &lib_refs)
                        )
                    },
                ));
            };
            let m = &lib_refs[lib].masters[master];
            let sides = abut_sides(m).map_err(|why| {
                Diagnostic::new(
                    codes::IO_CORNER_SIDES,
                    format!(
                        "the sides on which the corner cell {} abuts cannot be told: {why}",
                        m.name
                    ),
                )
            })?;
            let id = cell_id(libs, lib, master);
            let size = size_of(m);
            for i in wanted {
                let b = corner_box(die, io.offset, i, size);
                let orient = corner_orient(sides, i);
                if let Some(p) = ring.pads.iter().find(|p| overlap(p.b, b)) {
                    return Err(Diagnostic::new(
                        codes::PAD_IN_CORNER,
                        format!(
                            "pad {} (guide {}) overlaps the {} corner square from ({}, {}) to ({}, {}) that the corner cell {} reserves",
                            p.name,
                            p.guide.unwrap_or("?"),
                            CORNER_NAMES[i],
                            um(units, b.0),
                            um(units, b.1),
                            um(units, b.2),
                            um(units, b.3),
                            m.name
                        ),
                    ));
                }
                let at = Point {
                    x: to_i32(b.0),
                    y: to_i32(b.1),
                };
                corner_cells.push((
                    i,
                    NewCell {
                        name: format!("io_corner_{}", CORNER_NAMES[i]),
                        cell: id,
                        kind: MadeKind::Corner,
                        at,
                        orient,
                    },
                    b,
                ));
            }
        }
    }
    // The lanes: the guides that have pads, with the interval between their corners.
    let mut lanes: Vec<Lane<'_>> = Vec::new();
    for &guide in &GUIDES {
        if !have(guide) {
            continue;
        }
        let len = guide_len(guide, die);
        // The lane starts and ends at the corners of the grid, whether or not the corners are
        // made: `corners = false` leaves the squares empty and the fill out of them.
        let (from, end) = sc_pins::io::guide_ends(io, &lib_refs, guide)?;
        let mut cells: Vec<(i64, i64, &str, Box4)> = ring
            .pads
            .iter()
            .filter(|c| c.guide == Some(guide))
            .map(|c| {
                let (p, l) = pos_len(guide, die, c.b);
                (p, l, c.name.as_str(), c.b)
            })
            .collect();
        cells.sort_by_key(|c| (c.0, c.2));
        lanes.push(Lane {
            guide,
            cells,
            from,
            to: len - end,
        });
        plan.guides.push(guide);
    }

    // Fill.
    let mut fills: Vec<(&'static str, i64, usize)> = Vec::new();
    let mut filler_cells: Vec<(LibCellId, (i64, i64))> = Vec::new();
    let mut fill_orient: BTreeMap<(usize, &'static str), (Orient, bool)> = BTreeMap::new();
    if opts.fill && !lanes.is_empty() {
        let found = sc_pins::io::role_cells(io, &lib_refs, IoRole::Filler)?;
        if found.is_empty() {
            return Err(Diagnostic::new(
                codes::IO_NO_FILLER,
                "the guides have pads and no filler is named in io_cells or decided by the library; name them in io_cells fillers, or set fill = false",
            ));
        }
        for &(lib, master) in &found {
            filler_cells.push((
                cell_id(libs, lib, master),
                size_of(&lib_refs[lib].masters[master]),
            ));
        }
        for (k, (id, _)) in filler_cells.iter().enumerate() {
            for lane in &lanes {
                fill_orient.insert(
                    (k, lane.guide),
                    filler_orient(io, libs.master(*id), lane.guide)?,
                );
            }
        }
        let results: Vec<Filled> = lanes
            .par_iter()
            .map(|lane| {
                let widths: Vec<i64> = filler_cells
                    .iter()
                    .enumerate()
                    .map(|(k, (_, size))| {
                        along_depth(lane.guide, *size, fill_orient[&(k, lane.guide)].1).0
                    })
                    .collect();
                fill_lane(lane, &widths)
            })
            .collect();
        for (lane, r) in lanes.iter().zip(results) {
            match r {
                Ok(v) => fills.extend(v.into_iter().map(|(p, i)| (lane.guide, p, i))),
                Err((pos, len)) => {
                    let widths: Vec<String> = filler_cells
                        .iter()
                        .enumerate()
                        .map(|(k, (id, size))| {
                            format!(
                                "{} {}",
                                libs.master(*id).name,
                                um(
                                    units,
                                    along_depth(lane.guide, *size, fill_orient[&(k, lane.guide)].1)
                                        .0
                                )
                            )
                        })
                        .collect();
                    return Err(Diagnostic::new(
                        codes::IO_GAP_UNFILLED,
                        format!(
                            "the gap on guide {} at {} along the guide is {} long and no combination of the fillers fills it exactly ({})",
                            lane.guide,
                            um(units, pos),
                            um(units, len),
                            widths.join(", ")
                        ),
                    ));
                }
            }
        }
    }

    // Make the cells: corners, fillers. `items` are the cells of the ring after the finish.
    let mut items: Vec<Item> = ring
        .pads
        .iter()
        .map(|c| {
            (
                d.name(*d.insts.name.get(c.inst.raw())).to_owned(),
                c.cell,
                c.b,
                false,
            )
        })
        .collect();
    for (_, c, b) in &corner_cells {
        plan.cells.push(c.clone());
        items.push((c.name.clone(), c.cell, *b, true));
    }
    for &(guide, pos, i) in &fills {
        let (id, size) = filler_cells[i];
        let (orient, sw) = fill_orient[&(i, guide)];
        let (along, depth) = along_depth(guide, size, sw);
        let (x, y) = place_of(guide, die, io.offset, pos, (along, depth));
        let name = format!("io_fill_{guide}_{pos}");
        items.push((
            name.clone(),
            id,
            box_of(guide, die, io.offset, pos, (along, depth)),
            false,
        ));
        plan.cells.push(NewCell {
            name,
            cell: id,
            kind: MadeKind::Filler,
            at: Point {
                x: to_i32(x),
                y: to_i32(y),
            },
            orient,
        });
    }

    // Bond pads and terminals.
    let by_port: BTreeMap<&str, &PadPort> =
        ring.pad_list.iter().map(|p| (p.name.as_str(), p)).collect();
    let bond = if opts.bond_pads {
        let found = sc_pins::io::role_cells(io, &lib_refs, IoRole::BondPad)?;
        if let [(lib, master)] = found[..] {
            Some((cell_id(libs, lib, master), lib, master))
        } else {
            plan.notes.push(Diagnostic::new(
                codes::IO_NO_BOND_CELL,
                "bond_pads is true and io_cells bond_pad names no bond pad cell; no bond pad is made",
            ));
            None
        }
    } else {
        None
    };
    for c in ring.pads.iter().filter(|c| c.kind == Kind::Signal) {
        let pp = by_port[c.name.as_str()];
        let pad_name = d.name(*d.insts.name.get(pp.inst.raw())).to_owned();
        let m = libs.master(c.cell);
        let at = Point {
            x: to_i32(c.b.0),
            y: to_i32(c.b.1),
        };
        let no_shape = |what: &str| {
            Diagnostic::new(
                codes::IO_NO_PIN_SHAPE,
                format!("{what}, so the pad port {} has no terminal shape", pp.name),
            )
        };
        let (pad_layer, pad_rect) = pin_shape(m, &pp.outer, at, c.orient).ok_or_else(|| {
            no_shape(&format!(
                "the pad pin {} of cell {} has no shape",
                pp.outer, m.name
            ))
        })?;
        let (layer, rect, cell_name) = if let Some((id, lib, master)) = bond {
            let bm = &lib_refs[lib].masters[master];
            let pins: Vec<&str> = bm
                .pins
                .iter()
                .filter(|p| !p.shapes.is_empty())
                .map(|p| p.name.as_str())
                .collect();
            let [bpin] = pins[..] else {
                return Err(Diagnostic::new(
                    codes::IO_BOND_PINS,
                    format!(
                        "the bond pad cell {} has {} pins with shapes, not one, so the pad port {} has no terminal on it",
                        bm.name,
                        pins.len(),
                        pp.name
                    ),
                ));
            };
            let c2 = centre2([pad_rect].into_iter()).unwrap_or([0, 0]);
            let (bw, bh) = if sideways(c.orient) {
                (i64::from(bm.size.y), i64::from(bm.size.x))
            } else {
                (i64::from(bm.size.x), i64::from(bm.size.y))
            };
            let (x, y) = (
                (i64::from(c2[0]) - bw).div_euclid(2),
                (i64::from(c2[1]) - bh).div_euclid(2),
            );
            let bat = Point {
                x: to_i32(x),
                y: to_i32(y),
            };
            let name = format!("io_bond_{pad_name}");
            let (bl, br) = pin_shape(bm, bpin, bat, c.orient)
                .ok_or_else(|| no_shape(&format!("the bond pad cell {} has no shape", bm.name)))?;
            plan.cells.push(NewCell {
                name,
                cell: id,
                kind: MadeKind::BondPad,
                at: bat,
                orient: c.orient,
            });
            (bl, br, m.name.clone())
        } else {
            (pad_layer, pad_rect, m.name.clone())
        };
        let at_t = Point {
            x: to_i32((i64::from(rect.lo.x) + i64::from(rect.hi.x)).div_euclid(2)),
            y: to_i32((i64::from(rect.lo.y) + i64::from(rect.hi.y)).div_euclid(2)),
        };
        plan.terminals.push(Terminal {
            port: pp.port,
            name: pp.name.clone(),
            pad_cell: cell_name,
            layer,
            at: at_t,
            shape: Rect::new(
                Point {
                    x: rect.lo.x - at_t.x,
                    y: rect.lo.y - at_t.y,
                },
                Point {
                    x: rect.hi.x - at_t.x,
                    y: rect.hi.y - at_t.y,
                },
            ),
        });
    }
    plan.terminals.sort_by_key(|t| t.port);

    // The ring nets of each run: a rule of the record, nothing in the netlist.
    let (runs, note) = ring_runs(io, libs, &items);
    plan.runs = {
        let boxes: Vec<Box4> = items.iter().map(|c| c.2).collect();
        let labels = crate::ring::runs(&boxes);
        labels.iter().enumerate().filter(|(i, l)| *i == **l).count()
    };
    if opts.connect {
        plan.ring = runs;
        plan.notes.extend(note);
    }

    // The made list: the supply pads stay, the rest is ours again.
    let mut made: Vec<MadePad> = made_in
        .iter()
        .filter(|m| m.kind == MadeKind::SupplyPad)
        .cloned()
        .collect();
    for c in &plan.cells {
        made.push(MadePad {
            name: c.name.clone(),
            cell: libs.master(c.cell).name.clone(),
            kind: c.kind,
        });
    }
    for t in &plan.terminals {
        made.push(MadePad {
            name: t.name.clone(),
            cell: t.pad_cell.clone(),
            kind: MadeKind::Terminal,
        });
    }
    made.sort_by(|a, b| (a.kind, &a.name).cmp(&(b.kind, &b.name)));
    plan.made = made;
    Ok(plan)
}

/// Every pad lies on its guide strip inside the guide, and no two cells of the ring overlap.
fn check_pads(ring: &Ring, io: &IoRules, die: Rect, units: i64) -> Result<(), Diagnostic> {
    for c in &ring.pads {
        let guide = c.guide.unwrap_or("bottom");
        let (pos, len) = pos_len(guide, die, c.b);
        let gl = guide_len(guide, die);
        let why = if !outer_ok(guide, die, io.offset, c.b) {
            Some("its outer edge is not at the offset inside the die edge")
        } else if pos < 0 || pos + len > gl {
            Some("it is not inside the guide")
        } else {
            None
        };
        if let Some(why) = why {
            return Err(Diagnostic::new(
                codes::IO_OFF_GUIDE,
                format!(
                    "pad {} is not on its guide {guide}: {why} (box from ({}, {}) to ({}, {}))",
                    c.name,
                    um(units, c.b.0),
                    um(units, c.b.1),
                    um(units, c.b.2),
                    um(units, c.b.3)
                ),
            ));
        }
    }
    // Overlap: sort by x, compare the cells that can overlap in x.
    let mut order: Vec<usize> = (0..ring.pads.len()).collect();
    order.sort_by_key(|&i| (ring.pads[i].b.0, i));
    for (k, &i) in order.iter().enumerate() {
        for &j in &order[k + 1..] {
            if ring.pads[j].b.0 >= ring.pads[i].b.2 {
                break;
            }
            if overlap(ring.pads[i].b, ring.pads[j].b) {
                let (a, b) = (&ring.pads[i], &ring.pads[j]);
                return Err(Diagnostic::new(
                    codes::IO_OVERLAP,
                    format!(
                        "pad {} (guide {}) overlaps pad {} (guide {})",
                        a.name,
                        a.guide.unwrap_or("?"),
                        b.name,
                        b.guide.unwrap_or("?")
                    ),
                ));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lane(from: i64, to: i64, cells: &[(i64, i64)]) -> Lane<'static> {
        Lane {
            guide: "bottom",
            cells: cells
                .iter()
                .map(|&(p, l)| (p, l, "x", (p, 0, p + l, 60)))
                .collect(),
            from,
            to,
        }
    }

    #[test]
    fn fill_finds_an_exact_fill_where_the_widest_first_would_leave_a_remainder() {
        // 40 = 13 * 3 + 1 leaves 1 with the widest first; 12 * 3 + 2 * 2 is exact.
        let got = fill_lane(&lane(0, 40, &[]), &[3, 2]).unwrap();
        assert_eq!(got.len(), 14, "the fewest fillers");
        assert_eq!(got[0], (0, 0));
        assert_eq!(got[11], (33, 0));
        assert_eq!(got[12], (36, 1), "then the narrow ones");
        assert_eq!(got[13], (38, 1));
    }

    #[test]
    fn fill_takes_the_widest_first_where_that_is_exact() {
        // 20, 20, 5, 1 = 46, in this order and at these positions.
        let got = fill_lane(&lane(0, 46, &[]), &[1, 20, 5]).unwrap();
        assert_eq!(got, [(0, 1), (20, 1), (40, 2), (45, 0)]);
        // Gaps between pads are filled one at a time.
        let got = fill_lane(&lane(0, 50, &[(10, 30)]), &[20, 5]).unwrap();
        assert_eq!(got, [(0, 1), (5, 1), (40, 1), (45, 1)]);
    }

    #[test]
    fn a_gap_no_combination_closes_is_the_error_with_its_position_and_length() {
        // 3 um with fillers of 20 and 5.
        assert_eq!(fill_lane(&lane(0, 3, &[]), &[20, 5]), Err((0, 3)));
        // Not a multiple of the common divisor (2): 5 um with 4 and 6.
        assert_eq!(fill_lane(&lane(0, 5, &[]), &[4, 6]), Err((0, 5)));
        // A multiple of it that the widths do not add up to: 2 um with 4 and 6, after a pad.
        assert_eq!(fill_lane(&lane(0, 12, &[(0, 10)]), &[4, 6]), Err((10, 2)));
        // 10 um is 6 + 4, the wide one first.
        assert_eq!(
            fill_lane(&lane(0, 10, &[]), &[4, 6]),
            Ok(vec![(0, 1), (6, 0)])
        );
    }
}
