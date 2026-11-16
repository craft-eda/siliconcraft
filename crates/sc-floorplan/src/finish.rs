//! The plan of `floorplan.finish_io`: corners, fillers, bond pads, the supply connection and the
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
use sc_core::id::{InstId, IoPinId, LayerId, LibCellId, ModuleId, NetId, PinId, PortId};
use sc_core::names::NameLookup as _;
use sc_db::library::io::IoRole;
use sc_db::library::{Library, Master, PinUse};
use sc_db::{Design, LibSet};
use sc_pins::io::{GUIDES, SupplyRole};
use sc_pins::{IoRules, MadeKind, MadePad};

use crate::codes;
use crate::pads::{
    Box4, PadPort, Side, along_depth, box_of, guide_len, orient_for, place_of, size_of, to_i32, um,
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
    /// Connect the supply pins of the ring.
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

/// A net a connection goes to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetRef {
    /// A net the design has.
    Existing(NetId),
    /// A net the plan makes, by its index in [`FinishPlan::new_nets`].
    New(usize),
}

/// The instance of a connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    /// An instance of the design.
    Inst(InstId),
    /// A cell of the plan, by its index in [`FinishPlan::cells`].
    Cell(usize),
}

/// A pin to connect to a net.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Connect {
    /// The instance.
    pub target: Target,
    /// The pin of the cell.
    pub pin: String,
    /// The pin the instance has already (not connected).
    pub existing: Option<PinId>,
    /// The net.
    pub net: NetRef,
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
    /// The nets to make, by name.
    pub new_nets: Vec<String>,
    /// The connections, in a fixed order.
    pub connects: Vec<Connect>,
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
fn abut_sides(m: &Master) -> Result<[Side; 2], String> {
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

/// The extent of a corner of `size` along `guide`.
fn extent(guide: &str, size: (i64, i64)) -> i64 {
    if guide == "bottom" || guide == "top" {
        size.0
    } else {
        size.1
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

/// The supply pin of `role`: the cell's Liberty pad supplies of its polarity, else its LEF pins
/// of that use. Exactly one, or why not.
fn role_pin(lib: &Library, master: usize, role: SupplyRole) -> Result<String, String> {
    let pol = role.polarity();
    let cell = lib.io_cells().into_iter().find(|c| c.master == master);
    let m = &lib.masters[master];
    let cands: Vec<String> = match &cell {
        Some(c) if !c.supplies.is_empty() => c
            .supplies
            .iter()
            .filter(|s| s.polarity == pol)
            .map(|s| s.pin.clone())
            .collect(),
        _ => {
            let use_ = match pol {
                sc_db::library::io::Polarity::Power => PinUse::Power,
                sc_db::library::io::Polarity::Ground => PinUse::Ground,
            };
            m.pins
                .iter()
                .filter(|p| p.use_ == use_)
                .map(|p| p.name.clone())
                .collect()
        }
    };
    match &cands[..] {
        [one] => Ok(one.clone()),
        [] => Err(format!("{} has no pin for it", m.name)),
        many => Err(format!(
            "{} has {} candidates, {}, and no Liberty pad marker says which",
            m.name,
            many.len(),
            many.join(", ")
        )),
    }
}

/// The pin name of each supply role that has a row: pin name to role.
///
/// # Errors
/// `FLP0107` when a role's pin is not decided or two roles have one pin.
pub fn role_pins(
    io: &IoRules,
    libs: &[&Library],
) -> Result<BTreeMap<String, SupplyRole>, Diagnostic> {
    let mut out: BTreeMap<String, SupplyRole> = BTreeMap::new();
    let mut done: BTreeSet<usize> = BTreeSet::new();
    for s in &io.supplies {
        if !done.insert(s.role as usize) {
            continue;
        }
        let (lib, master) = sc_pins::io::resolve_supply_cell(io, libs, s.role, &s.name)?;
        let pin = role_pin(libs[lib], master, s.role).map_err(|why| {
            Diagnostic::new(
                codes::IO_PIN_UNDECIDED,
                format!("the supply pin of {} is not decided: {why}", s.role.key()),
            )
        })?;
        if let Some(other) = out.insert(pin.clone(), s.role) {
            return Err(Diagnostic::new(
                codes::IO_PIN_UNDECIDED,
                format!(
                    "the supply roles {} and {} both feed the pin {pin}; a pin is on one net",
                    other.key(),
                    s.role.key()
                ),
            ));
        }
    }
    Ok(out)
}

/// The nets of the top module with the given names, in one parallel pass.
pub(crate) fn find_nets(
    d: &Design,
    top: ModuleId,
    wanted: &BTreeSet<&str>,
) -> BTreeMap<String, NetId> {
    let hits: Vec<(String, NetId)> = (0..d.nets.len())
        .into_par_iter()
        .filter(|&i| *d.nets.alive.get(i) && *d.nets.parent.get(i) == top)
        .filter_map(|i| {
            let n = d.name(*d.nets.name.get(i));
            wanted.contains(n).then(|| (n.to_owned(), NetId::new(i)))
        })
        .collect();
    hits.into_iter().collect()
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

/// The fill of one lane.
fn fill_lane(lane: &Lane<'_>, widths: &[i64]) -> Filled {
    // The fillers by width, widest first.
    let mut order: Vec<usize> = (0..widths.len()).collect();
    order.sort_by_key(|&i| std::cmp::Reverse(widths[i]));
    let mut out = Vec::new();
    let mut at = lane.from;
    let mut stops: Vec<(i64, i64)> = lane.cells.iter().map(|c| (c.0, c.0 + c.1)).collect();
    stops.push((lane.to, lane.to));
    for (start, end) in stops {
        let mut gap = start - at;
        let mut pos = at;
        for &i in &order {
            let w = widths[i];
            while gap >= w {
                out.push((pos, i));
                pos += w;
                gap -= w;
            }
        }
        if gap > 0 {
            return Err((pos, gap));
        }
        at = end;
    }
    Ok(out)
}

/// Plans the finish of the ring.
///
/// # Errors
/// `FLP0080`, `FLP0081`, `FLP0090`, `FLP0092`, `FLP0098` to `FLP0108`, `FLP0118`, `PIN0009`,
/// `PIN0050`, `PIN0051`, `PIN0052`, `PIN0055` and the errors of the supply cells and the grid
/// of `sc_pins::io`.
#[allow(
    clippy::too_many_lines,
    reason = "the steps in order: forget, check, corners, fill, bond pads, terminals, connect"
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
    let have: BTreeSet<&'static str> = ring.pads.iter().filter_map(|c| c.guide).collect();

    // Corners.
    let mut corner_cells: Vec<(usize, NewCell, Box4)> = Vec::new();
    if opts.corners {
        let wanted: Vec<usize> = (0..4)
            .filter(|&i| have.contains(GUIDES[i]) && have.contains(GUIDES[(i + 1) % 4]))
            .collect();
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
    let corner_size = corner_cells
        .first()
        .map(|(_, c, _)| size_of(libs.master(c.cell)));

    // The lanes: the guides that have pads, with the interval between their corners.
    let mut lanes: Vec<Lane<'_>> = Vec::new();
    for (gi, &guide) in GUIDES.iter().enumerate() {
        if !have.contains(guide) {
            continue;
        }
        let len = guide_len(guide, die);
        let has_corner = |c: usize| corner_cells.iter().any(|x| x.0 == c);
        let ext = |c: usize| match (has_corner(c), corner_size) {
            (true, Some(s)) => extent(guide, s),
            _ => 0,
        };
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
            from: ext((gi + 3) % 4),
            to: len - ext(gi),
        });
        plan.guides.push(guide);
    }

    // Fill.
    let mut fills: Vec<(&'static str, i64, usize)> = Vec::new();
    let mut filler_cells: Vec<(LibCellId, (i64, i64))> = Vec::new();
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
        let results: Vec<Filled> = lanes
            .par_iter()
            .map(|lane| {
                let widths: Vec<i64> = filler_cells
                    .iter()
                    .map(|(_, size)| {
                        let (o, sw) = orient_for(Side::North, lane.guide);
                        let _ = o;
                        along_depth(lane.guide, *size, sw).0
                    })
                    .collect();
                fill_lane(lane, &widths)
            })
            .collect();
        for (lane, r) in lanes.iter().zip(results) {
            match r {
                Ok(v) => fills.extend(v.into_iter().map(|(p, i)| (lane.guide, p, i))),
                Err((pos, len)) => {
                    let narrow = filler_cells
                        .iter()
                        .map(|(_, s)| {
                            let (_, sw) = orient_for(Side::North, lane.guide);
                            along_depth(lane.guide, *s, sw).0
                        })
                        .min()
                        .unwrap_or(0);
                    return Err(Diagnostic::new(
                        codes::IO_GAP_UNFILLED,
                        format!(
                            "the gap on guide {} at {} along the guide is {} long and does not fill: the narrowest filler is {}",
                            lane.guide,
                            um(units, pos),
                            um(units, len),
                            um(units, narrow)
                        ),
                    ));
                }
            }
        }
    }

    // Make the cells: corners, fillers.
    for (_, c, _) in &corner_cells {
        plan.cells.push(c.clone());
    }
    for &(guide, pos, i) in &fills {
        let (id, size) = filler_cells[i];
        let (orient, sw) = orient_for(Side::North, guide);
        let (along, depth) = along_depth(guide, size, sw);
        let (x, y) = place_of(guide, die, io.offset, pos, (along, depth));
        plan.cells.push(NewCell {
            name: format!("io_fill_{guide}_{pos}"),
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
    let mut bond_of: BTreeMap<String, (usize, String)> = BTreeMap::new();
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
                return Err(no_shape(&format!(
                    "the bond pad cell {} has {} pins with shapes, not one",
                    bm.name,
                    pins.len()
                )));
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
                name: name.clone(),
                cell: id,
                kind: MadeKind::BondPad,
                at: bat,
                orient: c.orient,
            });
            bond_of.insert(name, (plan.cells.len() - 1, bpin.to_owned()));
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

    // The nets of the bond pads' pins: the net of the outer pin of the pad.
    let mut connects: Vec<Connect> = Vec::new();
    for c in ring.pads.iter().filter(|c| c.kind == Kind::Signal) {
        let name = format!(
            "io_bond_{}",
            d.name(*d.insts.name.get(by_port[c.name.as_str()].inst.raw()))
        );
        if let Some((idx, pin)) = bond_of.get(&name) {
            let pp = by_port[c.name.as_str()];
            let net = d.pins_of(pp.inst).into_iter().find_map(|p| {
                (d.name(*d.pins.port.get(p.raw())) == pp.outer)
                    .then(|| *d.pins.net.get(p.raw()))
                    .flatten()
            });
            if let Some(n) = net {
                connects.push(Connect {
                    target: Target::Cell(*idx),
                    pin: pin.clone(),
                    existing: None,
                    net: NetRef::Existing(n),
                });
            }
        }
    }

    // The supply connection.
    if opts.connect {
        supply_connections(d, libs, top, io, &lib_refs, &ring, &mut plan, &mut connects)?;
    }
    plan.connects = connects;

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

    // The runs after the finish: every cell that is there now.
    let mut boxes: Vec<Box4> = ring.pads.iter().map(|c| c.b).collect();
    boxes.extend(corner_cells.iter().map(|c| c.2));
    for &(guide, pos, i) in &fills {
        let (_, size) = filler_cells[i];
        let (_, sw) = orient_for(Side::North, guide);
        boxes.push(box_of(
            guide,
            die,
            io.offset,
            pos,
            along_depth(guide, size, sw),
        ));
    }
    let labels = crate::ring::runs(&boxes);
    plan.runs = labels.iter().enumerate().filter(|(i, l)| *i == **l).count();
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

#[allow(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "the pieces of one step, in order: roles, nets, then each cell"
)]
fn supply_connections(
    d: &Design,
    libs: &LibSet,
    top: ModuleId,
    io: &IoRules,
    lib_refs: &[&Library],
    ring: &Ring,
    plan: &mut FinishPlan,
    connects: &mut Vec<Connect>,
) -> Result<(), Diagnostic> {
    let pins = role_pins(io, lib_refs)?;
    if pins.is_empty() {
        return Ok(());
    }
    let mut net_names: BTreeMap<SupplyRole, &str> = BTreeMap::new();
    for role in pins.values() {
        let Some(n) = io.net(*role) else {
            return Err(Diagnostic::new(
                sc_pins::codes::IO_NO_SUPPLY_NET,
                format!(
                    "the supply role {} has a pad and io_supply_nets gives it no net",
                    role.key()
                ),
            ));
        };
        net_names.insert(*role, n);
    }
    let wanted: BTreeSet<&str> = net_names.values().copied().collect();
    let found = find_nets(d, top, &wanted);
    let mut net_of: BTreeMap<SupplyRole, NetRef> = BTreeMap::new();
    for (role, name) in &net_names {
        let r = if let Some(&n) = found.get(*name) {
            NetRef::Existing(n)
        } else {
            let idx = plan
                .new_nets
                .iter()
                .position(|x| x == name)
                .unwrap_or_else(|| {
                    plan.new_nets.push((*name).to_owned());
                    plan.notes.push(Diagnostic::new(
                        codes::IO_NET_MADE,
                        format!("the supply net {name} is not a net of the top module and is made"),
                    ));
                    plan.new_nets.len() - 1
                });
            NetRef::New(idx)
        };
        net_of.insert(*role, r);
    }
    // The existing cells: pads. The new cells: corners and fillers.
    let mut work: Vec<(Target, LibCellId, String)> = ring
        .pads
        .iter()
        .map(|c| {
            (
                Target::Inst(c.inst),
                c.cell,
                d.name(*d.insts.name.get(c.inst.raw())).to_owned(),
            )
        })
        .collect();
    work.extend(
        plan.cells
            .iter()
            .enumerate()
            .filter(|(_, c)| matches!(c.kind, MadeKind::Corner | MadeKind::Filler))
            .map(|(i, c)| (Target::Cell(i), c.cell, c.name.clone())),
    );
    for (target, cell, name) in work {
        let m = libs.master(cell);
        for mp in &m.pins {
            let Some(role) = pins.get(&mp.name) else {
                continue;
            };
            let net = net_of[role];
            let mut existing = None;
            if let Target::Inst(inst) = target {
                for p in d.pins_of(inst) {
                    if d.name(*d.pins.port.get(p.raw())) == mp.name {
                        match (*d.pins.net.get(p.raw()), net) {
                            (Some(n), NetRef::Existing(want)) if n == want => {
                                existing = Some((p, true));
                            }
                            (Some(n), _) => {
                                return Err(Diagnostic::new(
                                    codes::IO_PIN_OTHER_NET,
                                    format!(
                                        "the pin {} of {name} is on the net {}, not on {}, the net of {}; the finish does not replace a connection",
                                        mp.name,
                                        d.name(*d.nets.name.get(n.raw())),
                                        net_names[role],
                                        role.key()
                                    ),
                                ));
                            }
                            (None, _) => existing = Some((p, false)),
                        }
                        break;
                    }
                }
            }
            if existing.is_some_and(|e| e.1) {
                continue;
            }
            connects.push(Connect {
                target,
                pin: mp.name.clone(),
                existing: existing.map(|e| e.0),
                net,
            });
        }
    }
    Ok(())
}
