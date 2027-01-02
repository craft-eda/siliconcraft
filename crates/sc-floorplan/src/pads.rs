//! The pad ring: which top ports have a pad (`pad_ports`) and where the pads go (`plan`), for
//! `floorplan.place_pads`.
//!
//! A pad port is a top port whose net reaches the outer pin of a signal pad instance of the top
//! module (`pad_ports`: the mapping alone, which `floorplan.place_pins` uses too; the shape of a
//! pad is looked at by `plan` only). The outer pin of a pad cell is its only non-supply pin that Liberty marks `is_pad`;
//! a cell with no marked pin has it when it has exactly one non-supply pin; anything else is an
//! error, never a guess. The scan is one parallel pass over the instance table and one over the
//! port table; the rest costs time in the number of pads.
//!
//! [`plan`] lays the pads of each guide out in integer DBU. A guide is a full die side at the
//! I/O offset; positions run along it from its start (the lower-left corner of the bottom guide,
//! then counter-clockwise: right, top, left guides start at their lower-right, upper-right and
//! upper-left corners) and name the near end of the pad. The side of the drawn cell that holds
//! the bond pad is where the shapes of its pad pin lie (the pin Liberty marks `is_pad`, else the
//! outer pin); the orientation turns that side to the die edge, by a rotation on the bottom and
//! right guides and by a mirror along the guide on the top and left guides, as the reference does
//! (LEF/DEF 5.8 orientations: for a cell drawn with the bond pad on the north side, `S` on the
//! bottom guide, `E` on the right, `FN` on top, `FE` on the left). The grid of positions of a
//! guide starts at the inner edge of its start corner (`sc_pins::io::guide_ends`).
//!
//! The supply pads are instances the step makes; the record lists their names (`made`), so a
//! second run moves them and a row that is gone loses its pad. One rectangle check covers the
//! pads placed now and the pads that stay (the guides share the die corners, so a pad of one
//! guide can overlap a pad of the next).
//!
//! A supply pad that follows a pad (`after`) is part of that pad's cluster and goes at the next
//! grid position after the end of the pad before it; the spacing of a group spreads clusters. The
//! guides are independent and laid out in parallel; each is small (its pad count), so the work
//! per guide is serial and ordered by the rules.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt::Write as _;

use craft_api::diag::Diagnostic;
use craft_core::geom::{Orient, Point, Rect, sideways};
use craft_core::id::{InstId, LibCellId, ModuleId, PortId};
use craft_core::names::NameLookup as _;
use craft_db::library::io::{IoRole, Role};
use craft_db::library::{Library, Master, PinUse};
use craft_db::{Design, LibSet, MasterRef, PlaceStatus};
use rayon::prelude::*;
use sc_pins::io::{GUIDES, IoSupply, Spacing, SupplyPlace, SupplyRole};
use sc_pins::{IoRules, MadeKind, MadePad};

use crate::codes;

/// A top port with the signal pad that its net reaches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PadPort {
    /// The port.
    pub port: PortId,
    /// The name of the port, as the rules name it.
    pub name: String,
    /// The pad instance.
    pub inst: InstId,
    /// The cell of the pad instance.
    pub cell: LibCellId,
    /// The name of the outer pin of the cell: the pin of the net of the port.
    pub outer: String,
}

/// A side of a drawn cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    /// The top of the cell in orientation `N`.
    North,
    /// The bottom.
    South,
    /// The right.
    East,
    /// The left.
    West,
}

/// The drawn size and the bond side of a pad cell, with its name.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Geom {
    cell: String,
    size: (i64, i64),
    side: Side,
}

/// A supply pad cell of a role.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SupplyCell {
    id: LibCellId,
    geom: Geom,
}

/// A signal pad of a port: its instance and its geometry.
struct Resolved {
    inst: InstId,
    geom: Geom,
}

/// A box in DBU: `(x0, y0, x1, y1)`.
pub(crate) type Box4 = (i64, i64, i64, i64);

/// The side of the drawn cell where the shapes of the pins `pins` lie: the side of the cell
/// centre that the middle of their box is furthest from, in units of the half cell. `None` for
/// no shape or a tie.
pub(crate) fn bond_side(m: &Master, pins: &[&str]) -> Option<Side> {
    let mut lo = (i64::MAX, i64::MAX);
    let mut hi = (i64::MIN, i64::MIN);
    for s in m
        .pins
        .iter()
        .filter(|p| pins.contains(&p.name.as_str()))
        .flat_map(|p| &p.shapes)
    {
        lo = (
            lo.0.min(i64::from(s.rect.lo.x)),
            lo.1.min(i64::from(s.rect.lo.y)),
        );
        hi = (
            hi.0.max(i64::from(s.rect.hi.x)),
            hi.1.max(i64::from(s.rect.hi.y)),
        );
    }
    if lo.0 > hi.0 {
        return None;
    }
    let (w, h) = (i64::from(m.size.x), i64::from(m.size.y));
    let (dx2, dy2) = (lo.0 + hi.0 - w, lo.1 + hi.1 - h);
    let (ax, ay) = (dx2.abs() * h, dy2.abs() * w);
    match ax.cmp(&ay) {
        std::cmp::Ordering::Greater => Some(if dx2 > 0 { Side::East } else { Side::West }),
        std::cmp::Ordering::Less => Some(if dy2 > 0 { Side::North } else { Side::South }),
        std::cmp::Ordering::Equal => None,
    }
}

/// The names of the pins that make the bond pad of a master: those Liberty marks `is_pad`,
/// supply pins included.
pub(crate) fn marked_pins(m: &Master) -> Vec<&str> {
    m.pins
        .iter()
        .filter(|p| p.pad.as_ref().is_some_and(|d| d.is_pad))
        .map(|p| p.name.as_str())
        .collect()
}

/// The side of the drawn cell `m` that holds its bond pad, with the number of pins the shapes
/// came from: the shapes of the pins Liberty marks as the pad; for a cell with no marker the side
/// `io_cells bond_side` names, else the shapes of all its pins. `None` when no side is clear.
pub(crate) fn cell_side(io: &IoRules, m: &Master) -> (Option<Side>, usize) {
    // A cell the file makes a signal pad has its outer pin named by the file.
    let marked: Vec<&str> = match io.pad_cell(&m.name) {
        Some(p) => vec![p.pad_pin.as_str()],
        None => marked_pins(m),
    };
    let named = io.cells.bond_side.as_deref().and_then(|s| match s {
        "north" => Some(Side::North),
        "south" => Some(Side::South),
        "east" => Some(Side::East),
        "west" => Some(Side::West),
        _ => None,
    });
    if marked.is_empty() && named.is_some() {
        return (named, 0);
    }
    let pins: Vec<&str> = if marked.is_empty() {
        m.pins.iter().map(|p| p.name.as_str()).collect()
    } else {
        marked
    };
    (bond_side(m, &pins), pins.len())
}

/// The drawn size of a master in DBU.
pub(crate) fn size_of(m: &Master) -> (i64, i64) {
    (i64::from(m.size.x), i64::from(m.size.y))
}

/// Where an orientation takes a vector (LEF/DEF 5.8: `W` is a turn by 90 degrees, `E` by 270,
/// `FN` mirrors about the y axis, `FS` about the x axis, `FW` and `FE` mirror and turn).
fn turn(o: Orient, v: (i64, i64)) -> (i64, i64) {
    let (x, y) = v;
    match o {
        Orient::N => (x, y),
        Orient::S => (-x, -y),
        Orient::W => (-y, x),
        Orient::E => (y, -x),
        Orient::FN => (-x, y),
        Orient::FS => (x, -y),
        Orient::FW => (y, x),
        Orient::FE => (-y, -x),
    }
}

/// The orientation that puts the bond side `side` of a drawn cell on the die edge of `guide`,
/// and whether it swaps the width and the height of the cell.
///
/// Two of the eight orientations do that: one turns the cell, one also mirrors it along the
/// guide. The bottom and right guides take the turn, the top and left guides the mirror, as the
/// reference gives the pads of its sky130 test: `S`, `E`, `FN` and `FE` for cells drawn with the
/// bond pad on the north side (see the design page of the pin rules). The pad pin of such a cell
/// is not in the middle
/// (the `PAD` shape of `sky130_fd_io__top_gpiov2` is 2.885 um right of the middle), so the mirror
/// moves the pin by twice that.
pub(crate) fn orient_for(side: Side, guide: &str) -> (Orient, bool) {
    let drawn = match side {
        Side::East => (1, 0),
        Side::North => (0, 1),
        Side::West => (-1, 0),
        Side::South => (0, -1),
    };
    let (out, mirrored) = match guide {
        "bottom" => ((0, -1), false),
        "right" => ((1, 0), false),
        "top" => ((0, 1), true),
        _ => ((-1, 0), true),
    };
    let o = [
        Orient::N,
        Orient::S,
        Orient::W,
        Orient::E,
        Orient::FN,
        Orient::FS,
        Orient::FW,
        Orient::FE,
    ]
    .into_iter()
    .find(|&o| {
        turn(o, drawn) == out
            && matches!(o, Orient::FN | Orient::FS | Orient::FW | Orient::FE) == mirrored
    })
    .unwrap_or(Orient::N);
    (o, sideways(o))
}

/// The length along `guide` and the depth into the die of a cell of the drawn size `size` that
/// the orientation `sideways` turns.
pub(crate) fn along_depth(guide: &str, size: (i64, i64), sideways: bool) -> (i64, i64) {
    let (bw, bh) = if sideways { (size.1, size.0) } else { size };
    if guide == "bottom" || guide == "top" {
        (bw, bh)
    } else {
        (bh, bw)
    }
}

/// The signal pad masters of the libraries by cell ID, with the outer pin of each or why it has
/// none. A cell that an `io_pad_cell` entry of the stored rules names is a signal pad with the
/// outer pin of the entry, whatever the library says.
pub(crate) fn signal_pad_masters(
    libs: &LibSet,
    io: Option<&IoRules>,
) -> HashMap<u32, Result<String, String>> {
    let mut out = HashMap::new();
    let mut base = 0_u32;
    for l in &libs.libs {
        let lib: &Library = &l.library;
        for c in lib.io_cells() {
            if c.role == Role::Decided(IoRole::SignalPad) {
                let m = &lib.masters[c.master];
                let supply = |u: PinUse| matches!(u, PinUse::Power | PinUse::Ground);
                let marked: Vec<&str> = m
                    .pins
                    .iter()
                    .filter(|p| !supply(p.use_) && p.pad.as_ref().is_some_and(|d| d.is_pad))
                    .map(|p| p.name.as_str())
                    .collect();
                let signal: Vec<&str> = m
                    .pins
                    .iter()
                    .filter(|p| !supply(p.use_))
                    .map(|p| p.name.as_str())
                    .collect();
                let pick = match (&marked[..], &signal[..]) {
                    ([one], _) | ([], [one]) => Ok((*one).to_owned()),
                    ([], []) => Err("it has no signal pin".to_owned()),
                    ([], many) => Err(format!(
                        "no pin is marked as the pad in Liberty and it has {} signal pins",
                        many.len()
                    )),
                    (many, _) => Err(format!(
                        "{} pins are marked as the pad in Liberty: {}",
                        many.len(),
                        many.join(", ")
                    )),
                };
                out.insert(base + u32::try_from(c.master).unwrap_or(u32::MAX), pick);
            }
        }
        if let Some(io) = io {
            for (i, m) in lib.masters.iter().enumerate() {
                if let Some(p) = io.pad_cell(&m.name) {
                    out.insert(
                        base + u32::try_from(i).unwrap_or(u32::MAX),
                        Ok(p.pad_pin.clone()),
                    );
                }
            }
        }
        base += u32::try_from(l.library.masters.len()).unwrap_or(u32::MAX);
    }
    out
}

/// The signal pad instances of the top module (instances of a cell the libraries decide as a
/// signal pad), in instance order. The scan is one parallel pass over the instance table.
pub(crate) fn signal_pad_insts(
    d: &Design,
    libs: &LibSet,
    top: ModuleId,
) -> Vec<(InstId, LibCellId)> {
    let record = sc_pins::record_of(d);
    let masters = signal_pad_masters(libs, record.and_then(|r| r.io.as_ref()));
    if masters.is_empty() {
        return Vec::new();
    }
    (0..d.insts.len())
        .into_par_iter()
        .filter_map(|i| {
            if !*d.insts.alive.get(i) || *d.insts.parent.get(i) != top {
                return None;
            }
            match *d.insts.master.get(i) {
                MasterRef::LibCell(c) if masters.contains_key(&c.raw()) => {
                    Some((InstId::new(i), c))
                }
                _ => None,
            }
        })
        .collect()
}

/// The names of the live top ports, in port row order, as the rule file names them.
#[must_use]
pub fn top_port_names(d: &Design, top: ModuleId) -> Vec<(PortId, String)> {
    d.module_ports(top)
        .into_iter()
        .map(|p| (PortId::new(p), d.port_names(p).0))
        .collect()
}

/// The pad ports of the top module, in port row order. This is the mapping from the netlist
/// only: it says nothing about the shape of a pad, so `floorplan.place_pins` can use it.
///
/// # Errors
/// `FLP0082` for a signal pad instance whose cell has no outer pin that can be named; `FLP0083`
/// for a pad whose outer pin net has two ports, or a port whose net reaches two pads.
pub fn pad_ports(d: &Design, libs: &LibSet, top: ModuleId) -> Result<Vec<PadPort>, Diagnostic> {
    let record = sc_pins::record_of(d);
    let masters = signal_pad_masters(libs, record.and_then(|r| r.io.as_ref()));
    if masters.is_empty() {
        return Ok(Vec::new());
    }
    // The signal pad instances of the top module, in instance order.
    let pads: Vec<(InstId, LibCellId)> = (0..d.insts.len())
        .into_par_iter()
        .filter_map(|i| {
            if !*d.insts.alive.get(i) || *d.insts.parent.get(i) != top {
                return None;
            }
            match *d.insts.master.get(i) {
                MasterRef::LibCell(c) if masters.contains_key(&c.raw()) => {
                    Some((InstId::new(i), c))
                }
                _ => None,
            }
        })
        .collect();
    if pads.is_empty() {
        return Ok(Vec::new());
    }
    // The top ports by net.
    let by_net: HashMap<u32, Vec<(PortId, String)>> = {
        let mut m: HashMap<u32, Vec<(PortId, String)>> = HashMap::new();
        for (p, name) in top_port_names(d, top) {
            if let Some(n) = d.ports.net_of(p) {
                m.entry(n.raw()).or_default().push((p, name));
            }
        }
        m
    };
    let found: Vec<Result<Option<PadPort>, Diagnostic>> = pads
        .par_iter()
        .map(|&(inst, cell)| {
            let inst_name = d.inst_name(inst);
            let outer = match &masters[&cell.raw()] {
                Ok(v) => v.clone(),
                Err(why) => {
                    return Err(Diagnostic::new(
                        codes::PAD_NO_OUTER_PIN,
                        format!(
                            "pad instance {inst_name} is a {}, which has no outer pin that can be named: {why}",
                            libs.master(cell).name
                        ),
                    ));
                }
            };
            let net = d.pins_of(inst).into_iter().find_map(|p| {
                (d.name(*d.pins.port.get(p.raw())) == outer)
                    .then(|| *d.pins.net.get(p.raw()))
                    .flatten()
            });
            let Some(net) = net else {
                return Ok(None);
            };
            match by_net.get(&net.raw()).map(Vec::as_slice) {
                None | Some([]) => Ok(None),
                Some([(port, name)]) => Ok(Some(PadPort {
                    port: *port,
                    name: name.clone(),
                    inst,
                    cell,
                    outer,
                })),
                Some(many) => Err(Diagnostic::new(
                    codes::PAD_AMBIGUOUS,
                    format!(
                        "the outer pin {outer} of pad instance {inst_name} is on a net with {} top ports ({}); a pad has one port",
                        many.len(),
                        many.iter().map(|m| m.1.as_str()).collect::<Vec<_>>().join(", ")
                    ),
                )),
            }
        })
        .collect();
    let mut out: Vec<PadPort> = Vec::new();
    for f in found {
        if let Some(p) = f? {
            out.push(p);
        }
    }
    out.sort_by_key(|p| (p.port, p.inst));
    for w in out.windows(2) {
        if w[0].port == w[1].port {
            return Err(Diagnostic::new(
                codes::PAD_AMBIGUOUS,
                format!(
                    "port {} reaches the outer pins of two pads, {} and {}; a pad port has one pad",
                    w[0].name,
                    d.inst_name(w[0].inst.raw()),
                    d.inst_name(w[1].inst.raw())
                ),
            ));
        }
    }
    Ok(out)
}

/// The drawn size and the bond side of the pad of `p`, from the shapes of its outer pin.
fn pad_geometry(d: &Design, libs: &LibSet, p: &PadPort) -> Result<Geom, Diagnostic> {
    let m = libs.master(p.cell);
    let side = bond_side(m, &[p.outer.as_str()]).ok_or_else(|| {
        Diagnostic::new(
            codes::PAD_NO_SIDE,
            format!(
                "pad instance {} is a {}, which has no bond pad side that can be told: the shapes of its pad pin {} do not lie on one side of the cell",
                d.inst_name(p.inst),
                m.name,
                p.outer
            ),
        )
    })?;
    Ok(Geom {
        cell: m.name.clone(),
        size: size_of(m),
        side,
    })
}

/// A signal pad to move.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PadMove {
    /// The pad instance.
    pub inst: InstId,
    /// The port name.
    pub name: String,
    /// The guide.
    pub guide: &'static str,
    /// The position along the guide in DBU.
    pub pos: i64,
    /// The lower-left corner of the placed pad.
    pub at: Point,
    /// The orientation.
    pub orient: Orient,
}

/// A supply pad to place: made now, or the instance an earlier run made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PadCreate {
    /// The instance name.
    pub name: String,
    /// The instance a run made before, which moves instead of being made again.
    pub inst: Option<InstId>,
    /// The role.
    pub role: SupplyRole,
    /// The cell.
    pub cell: LibCellId,
    /// The guide.
    pub guide: &'static str,
    /// The position along the guide in DBU.
    pub pos: i64,
    /// The lower-left corner of the placed pad.
    pub at: Point,
    /// The orientation.
    pub orient: Orient,
}

/// What [`plan`] decides.
#[derive(Debug, Default, PartialEq)]
pub struct PadsPlan {
    /// The signal pads to move and fix, guide by guide.
    pub moves: Vec<PadMove>,
    /// The supply pads to place and fix, guide by guide: made now, or moved when a run made
    /// them before.
    pub creates: Vec<PadCreate>,
    /// The pads a run made before whose rows are gone, or whose cell is not the cell of the row
    /// any more: they are deleted.
    pub deletes: Vec<InstId>,
    /// The instances the I/O steps made after this plan, sorted by name: the new `made` of the
    /// record.
    pub made: Vec<MadePad>,
    /// The findings of the guides that cannot hold their pads, in guide order, then the
    /// overlaps between guides. A guide with a finding has no move and no create.
    pub findings: Vec<Diagnostic>,
    /// The guides that were laid out, in guide order.
    pub guides: Vec<&'static str>,
    /// The guides that have a finding and keep their pads.
    pub skipped: Vec<&'static str>,
}

/// One pad of a guide: a name and a length along the guide.
struct Piece {
    name: String,
    /// The supply role, `None` for a signal pad.
    role: Option<SupplyRole>,
    /// The signal pad instance, for a signal pad.
    inst: Option<InstId>,
    cell: Option<LibCellId>,
    /// The length along the guide and the depth into the die, as the pad is turned.
    size: (i64, i64),
    /// The orientation.
    orient: Orient,
}

/// A cluster: a pad and the supply pads that follow it, with the start of each pad relative to
/// the start of the cluster.
struct Cluster {
    parts: Vec<(usize, i64)>,
    len: i64,
}

fn ceil_to(v: i64, grid: i64) -> i64 {
    v.div_euclid(grid) * grid + if v.rem_euclid(grid) == 0 { 0 } else { grid }
}

fn floor_to(v: i64, grid: i64) -> i64 {
    v.div_euclid(grid) * grid
}

/// The next position of the grid that starts at `anchor` at or after `v`.
fn ceil_from(v: i64, grid: i64, anchor: i64) -> i64 {
    ceil_to(v - anchor, grid) + anchor
}

/// The last position of the grid that starts at `anchor` at or before `v`.
fn floor_from(v: i64, grid: i64, anchor: i64) -> i64 {
    floor_to(v - anchor, grid) + anchor
}

pub(crate) fn um(units: i64, v: i64) -> String {
    #[allow(clippy::cast_precision_loss, reason = "a message")]
    let x = v as f64 / units as f64;
    format!("{x} um")
}

/// The lower-left corner of a pad on a guide, from its length along the guide and its depth.
pub(crate) fn place_of(
    guide: &str,
    die: Rect,
    offset: i64,
    pos: i64,
    size: (i64, i64),
) -> (i64, i64) {
    let (w, depth) = size;
    let (lo_x, lo_y) = (i64::from(die.lo.x), i64::from(die.lo.y));
    let (hi_x, hi_y) = (i64::from(die.hi.x), i64::from(die.hi.y));
    match guide {
        "bottom" => (lo_x + pos, lo_y + offset),
        "right" => (hi_x - offset - depth, lo_y + pos),
        "top" => (hi_x - pos - w, hi_y - offset - depth),
        _ => (lo_x + offset, hi_y - pos - w),
    }
}

/// The box of a pad on a guide.
pub(crate) fn box_of(guide: &str, die: Rect, offset: i64, pos: i64, size: (i64, i64)) -> Box4 {
    let (x, y) = place_of(guide, die, offset, pos, size);
    let (w, h) = if guide == "bottom" || guide == "top" {
        size
    } else {
        (size.1, size.0)
    };
    (x, y, x + w, y + h)
}

/// The length of a guide in DBU.
pub(crate) fn guide_len(guide: &str, die: Rect) -> i64 {
    if guide == "bottom" || guide == "top" {
        i64::from(die.hi.x) - i64::from(die.lo.x)
    } else {
        i64::from(die.hi.y) - i64::from(die.lo.y)
    }
}

/// A coordinate that is inside the die, so it fits `i32`.
pub(crate) fn to_i32(v: i64) -> i32 {
    i32::try_from(v).unwrap_or(if v < 0 { i32::MIN } else { i32::MAX })
}

/// The inputs of the layout of one guide.
struct GuideIn<'a> {
    io: &'a IoRules,
    guide: &'static str,
    die: Rect,
    grid: i64,
    /// The extent of the corner at the start of the guide and at its end (0 for none): the grid
    /// starts at `lo` and the pads of a group stay between `lo` and `len - hi`.
    lo: i64,
    hi: i64,
    units: i64,
    /// The pads of the pad ports of the selected guides.
    pads: &'a BTreeMap<&'a str, Resolved>,
    /// The supply rows of the selected guides with their cells.
    supplies: &'a [(&'a IoSupply, SupplyCell)],
}

type Laid = (Vec<(Piece, i64)>, Vec<Diagnostic>);

/// Checks that a pad of `along` along the guide is a whole number of grid steps.
fn check_length(g: &GuideIn<'_>, geom: &Geom, along: i64) -> Result<(), Diagnostic> {
    if along % g.grid == 0 {
        return Ok(());
    }
    Err(Diagnostic::new(
        codes::PAD_LENGTH_OFF_GRID,
        format!(
            "pad cell {} is {} long along guide {} as it is turned, which is not a whole number of steps of the position grid of {}; fill could not close the gaps; give slot_um as a divisor of its length",
            geom.cell,
            um(g.units, along),
            g.guide,
            um(g.units, g.grid)
        ),
    ))
}

/// The inconsistency of stored rules that the checks at read time rule out.
fn inconsistent(what: &str) -> Diagnostic {
    Diagnostic::new(
        codes::PAD_RULES_INCONSISTENT,
        format!(
            "the stored I/O rules are not consistent: {what}; set them again (floorplan.pin_rules)"
        ),
    )
}

/// Lays the pads of one guide out: the pieces with their positions, and the findings.
///
/// # Errors
/// `FLP0084` for an unordered group, `FLP0095` for a pad whose length is off the grid and
/// `FLP0096` for rules that contradict themselves.
#[allow(
    clippy::too_many_lines,
    reason = "one pass per rule kind, then the checks"
)]
fn lay_out(g: &GuideIn<'_>) -> Result<Laid, Diagnostic> {
    let io = g.io;
    let len = guide_len(g.guide, g.die);
    let mut pieces: Vec<Piece> = Vec::new();
    let mut index: HashMap<&str, usize> = HashMap::new();
    // A pad port of a rule has a pad: `plan` checked it (FLP0080) before the layout.
    let signal = |name: &str| -> Result<Option<Piece>, Diagnostic> {
        let Some(p) = g.pads.get(name) else {
            return Ok(None);
        };
        let (orient, sideways) = orient_for(p.geom.side, g.guide);
        let size = along_depth(g.guide, p.geom.size, sideways);
        check_length(g, &p.geom, size.0)?;
        Ok(Some(Piece {
            name: name.to_owned(),
            role: None,
            inst: Some(p.inst),
            cell: None,
            size,
            orient,
        }))
    };
    // Every pad of the guide, signal pads first in rule order, then the supply pads.
    for grp in io.groups.iter().filter(|x| x.guide == g.guide) {
        for p in &grp.ports {
            if let Some(piece) = signal(p)? {
                index.insert(p.as_str(), pieces.len());
                pieces.push(piece);
            }
        }
    }
    for pad in io.pads.iter().filter(|x| x.guide == g.guide) {
        if let Some(piece) = signal(&pad.port)? {
            index.insert(pad.port.as_str(), pieces.len());
            pieces.push(piece);
        }
    }
    let mut followers: HashMap<&str, usize> = HashMap::new();
    // The piece of each supply row of the guide, with its rule.
    let mut supplies: Vec<(usize, &IoSupply)> = Vec::new();
    for (s, cell) in g.supplies.iter().filter(|(s, _)| s.guide == g.guide) {
        let (orient, sideways) = orient_for(cell.geom.side, g.guide);
        let size = along_depth(g.guide, cell.geom.size, sideways);
        check_length(g, &cell.geom, size.0)?;
        index.insert(s.name.as_str(), pieces.len());
        if let SupplyPlace::After(x) = &s.place {
            followers.insert(x.as_str(), pieces.len());
        }
        supplies.push((pieces.len(), s));
        pieces.push(Piece {
            name: s.name.clone(),
            role: Some(s.role),
            inst: None,
            cell: Some(cell.id),
            size,
            orient,
        });
    }
    // The cluster of the pad `root`: the pad and the supply pads that follow it.
    let cluster = |root: usize, used: &mut HashSet<usize>| -> Result<Cluster, Diagnostic> {
        let mut parts = vec![(root, 0_i64)];
        used.insert(root);
        let mut end = pieces[root].size.0;
        let mut at = root;
        while let Some(&next) = followers.get(pieces[at].name.as_str()) {
            if !used.insert(next) {
                return Err(inconsistent(&format!(
                    "the `after` chain of supply pad {} leads back to a pad it already follows",
                    pieces[next].name
                )));
            }
            let start = ceil_to(end, g.grid);
            parts.push((next, start));
            end = start + pieces[next].size.0;
            at = next;
        }
        Ok(Cluster { parts, len: end })
    };
    let mut used: HashSet<usize> = HashSet::new();
    let mut findings: Vec<Diagnostic> = Vec::new();
    // (piece, start), in order of the rules.
    let mut laid: Vec<(usize, i64)> = Vec::new();

    // Absolute pads and supplies first.
    for pad in io.pads.iter().filter(|x| x.guide == g.guide) {
        if let Some(&r) = index.get(pad.port.as_str()) {
            let c = cluster(r, &mut used)?;
            for (i, rel) in c.parts {
                laid.push((i, pad.at + rel));
            }
        }
    }
    for &(si, s) in &supplies {
        if let SupplyPlace::At(at) = s.place {
            let c = cluster(si, &mut used)?;
            for (i, rel) in c.parts {
                laid.push((i, at + rel));
            }
        }
    }
    // The groups, each in its order.
    for grp in io.groups.iter().filter(|x| x.guide == g.guide) {
        if !grp.ordered {
            return Err(Diagnostic::new(
                codes::PAD_UNORDERED,
                format!(
                    "io_group {} on guide {} is not ordered; the pads need an order, and no automatic order is built; set ordered = true",
                    grp.name, g.guide
                ),
            ));
        }
        let mut clusters = Vec::new();
        for p in &grp.ports {
            if let Some(&r) = index.get(p.as_str()) {
                clusters.push(cluster(r, &mut used)?);
            }
        }
        let from = grp.from.unwrap_or(g.lo);
        let to = grp.to.unwrap_or(len - g.hi);
        let total: i64 = clusters.iter().map(|c| c.len).sum();
        let n = i64::try_from(clusters.len()).unwrap_or(i64::MAX);
        let mut starts: Vec<i64> = Vec::new();
        let mut prev_end = from;
        for (k, c) in clusters.iter().enumerate() {
            let k = i64::try_from(k).unwrap_or(0);
            let want = match grp.spacing {
                Spacing::Even => {
                    let free = (to - from - total).max(0);
                    let before: i64 = clusters[..usize::try_from(k).unwrap_or(0)]
                        .iter()
                        .map(|c| c.len)
                        .sum();
                    let share = i128::from(free) * i128::from(k + 1) / i128::from(n + 1);
                    floor_from(
                        from + i64::try_from(share).unwrap_or(0) + before,
                        g.grid,
                        g.lo,
                    )
                }
                Spacing::Packed => from,
                Spacing::Pitch(p) => from + k * p,
            };
            let floor = if k == 0 {
                from
            } else {
                ceil_from(prev_end, g.grid, g.lo)
            };
            let at = match grp.spacing {
                Spacing::Pitch(_) => want,
                _ => want.max(floor),
            };
            starts.push(at);
            prev_end = at + c.len;
        }
        let needed = match grp.spacing {
            Spacing::Pitch(p) => match clusters.last() {
                Some(last) => (n - 1) * p + last.len,
                None => 0,
            },
            _ => total,
        };
        if prev_end > to || (matches!(grp.spacing, Spacing::Even) && to - from < total) {
            findings.push(Diagnostic::new(
                codes::PAD_NO_FIT,
                format!(
                    "the pads of io_group {} do not fit guide {}: they need {} and the interval has {} ({} to {})",
                    grp.name,
                    g.guide,
                    um(g.units, needed.max(prev_end - from)),
                    um(g.units, to - from),
                    um(g.units, from),
                    um(g.units, to)
                ),
            ));
            continue;
        }
        for (c, at) in clusters.into_iter().zip(starts) {
            for (i, rel) in c.parts {
                laid.push((i, at + rel));
            }
        }
    }
    if let Some(&(si, _)) = supplies.iter().find(|(s, _)| !used.contains(s)) {
        return Err(inconsistent(&format!(
            "supply pad {} follows a pad that no pad rule of guide {} places",
            pieces[si].name, g.guide
        )));
    }

    // Checks: on the guide, no overlap.
    let outside: Vec<String> = laid
        .iter()
        .filter(|&&(i, s)| s < 0 || s + pieces[i].size.0 > len)
        .map(|&(i, s)| {
            format!(
                "{} at {} to {}",
                pieces[i].name,
                um(g.units, s),
                um(g.units, s + pieces[i].size.0)
            )
        })
        .collect();
    if let Some(first) = outside.first() {
        findings.push(Diagnostic::new(
            codes::PAD_OUTSIDE_GUIDE,
            format!(
                "{} pads are not inside guide {} (0 to {}): {first}{}",
                outside.len(),
                g.guide,
                um(g.units, len),
                if outside.len() > 1 { " and more" } else { "" }
            ),
        ));
    }
    let mut order: Vec<usize> = (0..laid.len()).collect();
    order.sort_by_key(|&k| (laid[k].1, k));
    let mut overlaps = 0_usize;
    let mut first: Option<String> = None;
    let mut reach: Option<(usize, i64)> = None;
    for &k in &order {
        let (i, s) = laid[k];
        if let Some((pk, pe)) = reach
            && s < pe
        {
            overlaps += 1;
            if first.is_none() {
                first = Some(format!(
                    "{} (from {}) and {} (from {}, {} wide)",
                    pieces[laid[pk].0].name,
                    um(g.units, laid[pk].1),
                    pieces[i].name,
                    um(g.units, s),
                    um(g.units, pieces[i].size.0)
                ));
            }
        }
        let e = s + pieces[i].size.0;
        if reach.is_none_or(|(_, pe)| e > pe) {
            reach = Some((k, e));
        }
    }
    if let Some(f) = first {
        findings.push(Diagnostic::new(
            codes::PAD_OVERLAP,
            format!("{overlaps} overlapping pads on guide {}: {f}", g.guide),
        ));
    }
    // Every pad inside the die: the offset and the depth of the pads can leave it.
    let die = (
        i64::from(g.die.lo.x),
        i64::from(g.die.lo.y),
        i64::from(g.die.hi.x),
        i64::from(g.die.hi.y),
    );
    let out_of_die: Vec<&str> = laid
        .iter()
        .filter(|&&(i, s)| {
            let b = box_of(g.guide, g.die, io.offset, s, pieces[i].size);
            b.0 < die.0 || b.1 < die.1 || b.2 > die.2 || b.3 > die.3
        })
        .map(|&(i, _)| pieces[i].name.as_str())
        .collect();
    if let Some(first) = out_of_die.first() {
        findings.push(Diagnostic::new(
            codes::PAD_OFFSET_OUT_OF_DIE,
            format!(
                "{} pads of guide {} are not inside the die [{}, {}, {}, {}] DBU at offset {}: {first}{}",
                out_of_die.len(),
                g.guide,
                die.0,
                die.1,
                die.2,
                die.3,
                um(g.units, io.offset),
                if out_of_die.len() > 1 { " and more" } else { "" }
            ),
        ));
    }
    // Hand the pieces back in layout order.
    let mut out: Vec<(Piece, i64)> = Vec::new();
    let mut slots: Vec<Option<Piece>> = pieces.into_iter().map(Some).collect();
    laid.sort_by_key(|&(i, s)| (s, i));
    for (i, s) in laid {
        if let Some(p) = slots[i].take() {
            out.push((p, s));
        }
    }
    Ok((out, findings))
}

/// A pad of the overlap sweep.
struct Item {
    b: Box4,
    guide: &'static str,
    /// Placed by this plan; a kept pad keeps the place it has.
    new: bool,
    name: String,
}

/// The first pair of items that overlap, at least one of them new, by a sweep over x: the
/// items that cross the sweep line are scanned for each item that enters. The cost is the item
/// count times the most items that share an x range (the pads of one side), plus the sort.
fn first_overlap(items: &[Item]) -> Option<(usize, usize)> {
    // (x, 0 = leaves / 1 = enters, item): at one x, a pad that ends there leaves first.
    let mut events: Vec<(i64, u8, usize)> = Vec::with_capacity(items.len() * 2);
    for (i, it) in items.iter().enumerate() {
        if it.b.0 < it.b.2 && it.b.1 < it.b.3 {
            events.push((it.b.0, 1, i));
            events.push((it.b.2, 0, i));
        }
    }
    events.sort_unstable();
    let mut active: Vec<usize> = Vec::new();
    for (_, enters, i) in events {
        if enters == 0 {
            if let Some(p) = active.iter().position(|&a| a == i) {
                active.swap_remove(p);
            }
            continue;
        }
        let b = items[i].b;
        for &j in &active {
            let o = items[j].b;
            if o.1 < b.3 && b.1 < o.3 && (items[i].new || items[j].new) {
                return Some((j.min(i), j.max(i)));
            }
        }
        active.push(i);
    }
    None
}

/// Whether the instance `inst` is the one a step made: it has the recorded cell.
pub(crate) fn owns(d: &Design, libs: &LibSet, inst: InstId, cell: &str) -> bool {
    matches!(
        *d.insts.master.get(inst.raw()),
        MasterRef::LibCell(c) if libs.master(c).name == cell
    )
}

/// The names of the instances of the top module that the I/O steps made: listed in the record
/// and with the recorded cell. An instance of a listed name with another cell is not ours. The
/// scan is parallel and returns at most as many names as the record lists.
#[must_use]
pub fn made_names(d: &Design, libs: &LibSet, top: ModuleId, made: &[MadePad]) -> BTreeSet<String> {
    if made.is_empty() {
        return BTreeSet::new();
    }
    let cells: HashMap<&str, &str> = made
        .iter()
        .filter(|m| m.kind == MadeKind::SupplyPad)
        .map(|m| (m.name.as_str(), m.cell.as_str()))
        .collect();
    (0..d.insts.len())
        .into_par_iter()
        .filter(|&i| *d.insts.alive.get(i) && *d.insts.parent.get(i) == top)
        .filter_map(|i| {
            let n = d.inst_name(i);
            cells
                .get(&*n)
                .is_some_and(|c| owns(d, libs, InstId::new(i), c))
                .then(|| n.into_owned())
        })
        .collect()
}

/// What a made instance that exists does for its row.
#[derive(Clone, Copy)]
enum Reuse {
    /// The instance is the pad of the row and moves.
    Keep(InstId),
    /// The instance has another cell than the row now: it is deleted and made again.
    Replace(InstId),
}

/// Plans the pad ring of the design from its stored I/O rules.
///
/// `guides` limits the plan to those guides; `None` takes every guide that has a rule. An
/// instance that the record lists as made by the I/O steps is the pad of the supply row of its
/// name: it moves, and it is deleted when its row is gone.
///
/// # Errors
/// `FLP0080` to `FLP0084`, `FLP0090` to `FLP0093`, `FLP0095`, `FLP0096`, `PIN0009`, `PIN0050`,
/// `PIN0051`, `PIN0052`, `PIN0054`, `PIN0063` and the grid errors of
/// `sc_pins::io::position_grid`. A guide that cannot hold its pads (`FLP0079`, `FLP0085` to
/// `FLP0087`) or a pad that overlaps a pad of another guide (`FLP0094`) is a finding, so the
/// caller can fail or report.
#[allow(
    clippy::many_single_char_names,
    reason = "the design `d`, box corners and loop indexes"
)]
#[allow(
    clippy::too_many_lines,
    reason = "the checks in order, then the layout"
)]
pub fn plan(
    d: &Design,
    libs: &LibSet,
    top: ModuleId,
    guides: Option<&[String]>,
) -> Result<PadsPlan, Diagnostic> {
    let record = sc_pins::record_of(d);
    let io = record.and_then(|r| r.io.as_ref()).ok_or_else(|| {
        Diagnostic::new(
            codes::NO_IO_RULES,
            "the design has no I/O rules; read a pin rule file with I/O tables (floorplan.pin_rules) first",
        )
    })?;
    // Only the supply pads are this step's: the cells of `floorplan.finish_io` are its own.
    let made: BTreeMap<&str, &str> = record
        .map(|r| {
            r.made
                .iter()
                .filter(|m| m.kind == MadeKind::SupplyPad)
                .map(|m| (m.name.as_str(), m.cell.as_str()))
                .collect()
        })
        .unwrap_or_default();
    let die = d.die.ok_or_else(|| {
        Diagnostic::new(
            codes::PADS_NO_DIE,
            "the pads sit on the die edge, and the design has no die; run floorplan.init or read a DEF with a die first",
        )
    })?;
    let ruled = |guide: &str| {
        io.groups.iter().any(|g| g.guide == guide)
            || io.pads.iter().any(|p| p.guide == guide)
            || io.supplies.iter().any(|s| s.guide == guide)
    };
    let selected: Vec<&'static str> = match guides {
        None => GUIDES.iter().copied().filter(|g| ruled(g)).collect(),
        Some(want) => {
            for w in want {
                if !GUIDES.contains(&w.as_str()) || !ruled(w) {
                    return Err(Diagnostic::new(
                        codes::PAD_BAD_GUIDES,
                        format!(
                            "guides names {w}, which is {}; the guides with rules are {}",
                            if GUIDES.contains(&w.as_str()) {
                                "a guide without I/O rules"
                            } else {
                                "not a guide"
                            },
                            GUIDES
                                .iter()
                                .filter(|g| ruled(g))
                                .copied()
                                .collect::<Vec<_>>()
                                .join(", ")
                        ),
                    ));
                }
            }
            GUIDES
                .iter()
                .copied()
                .filter(|g| want.iter().any(|w| w == g))
                .collect()
        }
    };
    let units = i64::from(libs.dbu_per_micron());

    // The stored rules against the current netlist: a port that is gone is PIN0009.
    let ports = top_port_names(d, top);
    let live: HashSet<&str> = ports.iter().map(|p| p.1.as_str()).collect();
    let port_rules: Vec<(&str, &str)> = io
        .groups
        .iter()
        .flat_map(|g| g.ports.iter().map(|p| (p.as_str(), g.guide.as_str())))
        .chain(io.pads.iter().map(|p| (p.port.as_str(), p.guide.as_str())))
        .collect();
    for (p, _) in &port_rules {
        if !live.contains(p) {
            return Err(Diagnostic::new(
                sc_pins::codes::UNKNOWN_PORT,
                format!(
                    "the stored I/O rules name the port {p}, which the top module no longer has; set the rules again (floorplan.pin_rules)"
                ),
            ));
        }
    }
    let pad_list = pad_ports(d, libs, top)?;
    let by_name: BTreeMap<&str, &PadPort> = pad_list.iter().map(|p| (p.name.as_str(), p)).collect();
    // A pad port without a rule, on any guide.
    let with_rule: BTreeSet<&str> = port_rules.iter().map(|r| r.0).collect();
    let unruled: Vec<&str> = pad_list
        .iter()
        .map(|p| p.name.as_str())
        .filter(|n| !with_rule.contains(n))
        .collect();
    if !unruled.is_empty() {
        return Err(Diagnostic::new(
            codes::PAD_NO_RULE,
            format!(
                "{} pad ports have no I/O rule: {}{}; no automatic pad order is built, so give each an io_group or io_pad",
                unruled.len(),
                unruled
                    .iter()
                    .take(10)
                    .copied()
                    .collect::<Vec<_>>()
                    .join(", "),
                if unruled.len() > 10 { " and more" } else { "" }
            ),
        ));
    }
    // A rule without a pad, on a selected guide, and the geometry of the pads that are placed.
    let mut pads: BTreeMap<&str, Resolved> = BTreeMap::new();
    for (p, guide) in &port_rules {
        if !selected.contains(guide) {
            continue;
        }
        let Some(pp) = by_name.get(p) else {
            return Err(Diagnostic::new(
                codes::PAD_NO_PAD,
                format!(
                    "the I/O rule of port {p} (guide {guide}) has no pad: the net of the port reaches no outer pin of a signal pad instance of the top module (a pad must be an instance of the top module itself; flatten the design first with design.flatten when it sits in a submodule)"
                ),
            ));
        };
        pads.insert(
            p,
            Resolved {
                inst: pp.inst,
                geom: pad_geometry(d, libs, pp)?,
            },
        );
    }

    // The instances of the top module that have the name of a supply row or are listed as made.
    let watch: HashSet<&str> = io
        .supplies
        .iter()
        .map(|s| s.name.as_str())
        .chain(made.keys().copied())
        .collect();
    let exist: BTreeMap<std::borrow::Cow<'_, str>, InstId> = if watch.is_empty() {
        BTreeMap::new()
    } else {
        let hits: Vec<(std::borrow::Cow<'_, str>, InstId)> = (0..d.insts.len())
            .into_par_iter()
            .filter(|&i| *d.insts.alive.get(i) && *d.insts.parent.get(i) == top)
            .filter_map(|i| {
                let n = d.inst_name(i);
                watch.contains(&*n).then_some((n, InstId::new(i)))
            })
            .collect();
        hits.into_iter().collect()
    };
    // The instances the I/O steps made: the name is listed and the instance has the recorded cell.
    let ours: BTreeSet<std::borrow::Cow<'_, str>> = exist
        .iter()
        .filter(|&(n, &i)| made.get(&**n).is_some_and(|c| owns(d, libs, i, c)))
        .map(|(n, _)| n.clone())
        .collect();
    // A same-named instance that the I/O steps did not make is not the pad of the row.
    if let Some(s) = io.supplies.iter().find(|s| {
        selected.contains(&s.guide.as_str())
            && exist.contains_key(s.name.as_str())
            && !ours.contains(s.name.as_str())
    }) {
        return Err(Diagnostic::new(
            sc_pins::codes::IO_NAME_TAKEN,
            format!(
                "supply pad {} has the name of an instance of the top module that the I/O steps did not make; remove that instance or rename the supply pad",
                s.name
            ),
        ));
    }

    // The cells of the supply rows of the selected guides.
    let lib_refs: Vec<&Library> = libs.libs.iter().map(|l| &*l.library).collect();
    let mut by_role: BTreeMap<usize, SupplyCell> = BTreeMap::new();
    let mut supplies: Vec<(&IoSupply, SupplyCell)> = Vec::new();
    for s in io
        .supplies
        .iter()
        .filter(|s| selected.contains(&s.guide.as_str()))
    {
        let cell = match by_role.entry(s.role as usize) {
            std::collections::btree_map::Entry::Occupied(o) => o.into_mut(),
            std::collections::btree_map::Entry::Vacant(v) => {
                let (lib, master) =
                    sc_pins::io::resolve_supply_cell(io, &lib_refs, s.role, &s.name)?;
                let base: usize = libs.libs[..lib]
                    .iter()
                    .map(|l| l.library.masters.len())
                    .sum();
                let id = LibCellId::new(u32::try_from(base + master).unwrap_or(u32::MAX));
                let m = libs.master(id);
                let (side, npins) = cell_side(io, m);
                let side = side.ok_or_else(|| {
                    Diagnostic::new(
                        codes::PAD_NO_SIDE,
                        format!(
                            "supply pad cell {} has no bond pad side that can be told: the shapes of its {npins} pad pins do not lie on one side of the cell; name the side of the drawn cell that holds the bond pad in io_cells bond_side",
                            m.name
                        ),
                    )
                })?;
                v.insert(SupplyCell {
                    id,
                    geom: Geom {
                        cell: m.name.clone(),
                        size: size_of(m),
                        side,
                    },
                })
            }
        };
        supplies.push((s, cell.clone()));
    }
    let (grid, _) = sc_pins::io::position_grid(io, &lib_refs, libs.dbu_per_micron())?;

    // What each made instance that exists does for its row.
    let mut reuse: BTreeMap<&str, Reuse> = BTreeMap::new();
    for (s, cell) in &supplies {
        if ours.contains(s.name.as_str())
            && let Some(&inst) = exist.get(s.name.as_str())
        {
            let same = *d.insts.master.get(inst.raw()) == MasterRef::LibCell(cell.id);
            reuse.insert(
                s.name.as_str(),
                if same {
                    Reuse::Keep(inst)
                } else {
                    Reuse::Replace(inst)
                },
            );
        }
    }

    // The layout of each guide, in parallel.
    let resolved: BTreeMap<&str, Resolved> = pads;
    let laid: Vec<Result<Laid, Diagnostic>> = selected
        .par_iter()
        .map(|&guide| {
            let (lo, hi) = sc_pins::io::guide_ends(io, &lib_refs, guide)?;
            lay_out(&GuideIn {
                io,
                guide,
                die,
                grid,
                lo,
                hi,
                units,
                pads: &resolved,
                supplies: &supplies,
            })
        })
        .collect();
    let mut plan = PadsPlan::default();
    let mut placed: BTreeMap<&'static str, Vec<(Piece, i64)>> = BTreeMap::new();
    for (&guide, l) in selected.iter().zip(laid) {
        let (pieces, findings) = l?;
        if findings.is_empty() {
            placed.insert(guide, pieces);
        } else {
            plan.findings.extend(findings);
            plan.skipped.push(guide);
        }
    }

    // The boxes the pads have now, for the pads that stay where they are.
    let old_box = |inst: InstId| -> Option<Box4> {
        let i = inst.raw();
        if *d.insts.status.get(i) == PlaceStatus::Unplaced {
            return None;
        }
        let MasterRef::LibCell(c) = *d.insts.master.get(i) else {
            return None;
        };
        let m = libs.master(c);
        let (w, h) = if sideways(*d.insts.orient.get(i)) {
            (m.size.y, m.size.x)
        } else {
            (m.size.x, m.size.y)
        };
        let (x, y) = (i64::from(*d.insts.x.get(i)), i64::from(*d.insts.y.get(i)));
        Some((x, y, x + i64::from(w), y + i64::from(h)))
    };
    let mut old: HashMap<&str, Box4> = HashMap::new();
    for p in &pad_list {
        if let Some(b) = old_box(p.inst) {
            old.insert(p.name.as_str(), b);
        }
    }
    // Every supply pad the steps made stays where it is until its guide is placed, on a guide
    // that is not selected or left out too (also when its cell is not the cell of the row now).
    for s in &io.supplies {
        if ours.contains(s.name.as_str())
            && let Some(&inst) = exist.get(s.name.as_str())
            && let Some(b) = old_box(inst)
        {
            old.insert(s.name.as_str(), b);
        }
    }
    // The names of the pads of each guide by the rules, for the kept pads.
    let names_of = |guide: &str| -> Vec<&str> {
        io.groups
            .iter()
            .filter(|g| g.guide == guide)
            .flat_map(|g| g.ports.iter().map(String::as_str))
            .chain(
                io.pads
                    .iter()
                    .filter(|p| p.guide == guide)
                    .map(|p| p.port.as_str()),
            )
            .chain(
                io.supplies
                    .iter()
                    .filter(|s| s.guide == guide)
                    .map(|s| s.name.as_str()),
            )
            .collect()
    };
    // One rectangle check over every pad: the pads placed now and the pads that stay. A pad
    // that overlaps another one takes its guide out of the plan, and the check runs again, as
    // the guide then keeps the pads it had.
    loop {
        let mut items: Vec<Item> = Vec::new();
        for guide in GUIDES {
            if let Some(v) = placed.get(guide) {
                for (p, pos) in v {
                    items.push(Item {
                        b: box_of(guide, die, io.offset, *pos, p.size),
                        guide,
                        new: true,
                        name: p.name.clone(),
                    });
                }
            } else {
                for n in names_of(guide) {
                    if let Some(&b) = old.get(n) {
                        items.push(Item {
                            b,
                            guide,
                            new: false,
                            name: n.to_owned(),
                        });
                    }
                }
            }
        }
        let Some((i, j)) = first_overlap(&items) else {
            break;
        };
        let (a, b) = (&items[i], &items[j]);
        let at = |it: &Item| {
            format!(
                "{} (guide {}, {}, from ({}, {}))",
                it.name,
                it.guide,
                if it.new { "placed now" } else { "kept" },
                um(units, it.b.0),
                um(units, it.b.1)
            )
        };
        plan.findings.push(Diagnostic::new(
            codes::PAD_OVERLAP_ACROSS,
            format!("pad {} overlaps pad {}", at(a), at(b)),
        ));
        for it in [a, b] {
            if it.new {
                placed.remove(it.guide);
                if !plan.skipped.contains(&it.guide) {
                    plan.skipped.push(it.guide);
                }
            }
        }
    }
    plan.skipped
        .sort_by_key(|g| GUIDES.iter().position(|x| x == g));

    for guide in GUIDES {
        let Some(pieces) = placed.remove(guide) else {
            continue;
        };
        plan.guides.push(guide);
        for (p, pos) in pieces {
            let (x, y) = place_of(guide, die, io.offset, pos, p.size);
            // The pad is inside the die (`lay_out` checked), so the corner fits `i32`.
            let at = Point {
                x: to_i32(x),
                y: to_i32(y),
            };
            let orient = p.orient;
            match (p.inst, p.cell, p.role) {
                (Some(inst), _, _) => plan.moves.push(PadMove {
                    inst,
                    name: p.name,
                    guide,
                    pos,
                    at,
                    orient,
                }),
                (None, Some(cell), Some(role)) => {
                    let mut inst = None;
                    match reuse.get(p.name.as_str()) {
                        Some(Reuse::Keep(i)) => inst = Some(*i),
                        Some(Reuse::Replace(i)) => plan.deletes.push(*i),
                        None => {}
                    }
                    plan.creates.push(PadCreate {
                        name: p.name,
                        inst,
                        role,
                        cell,
                        guide,
                        pos,
                        at,
                        orient,
                    });
                }
                _ => {}
            }
        }
    }
    // The made instances whose rows are gone are deleted.
    let rows: HashSet<&str> = io.supplies.iter().map(|s| s.name.as_str()).collect();
    for n in made.keys() {
        if !rows.contains(n)
            && ours.contains(*n)
            && let Some(&inst) = exist.get(*n)
        {
            plan.deletes.push(inst);
        }
    }
    // The instances made after the plan: those of the rows that stay and that are ours (kept
    // with the cell they have), and those made or moved now with the cell of their row.
    let mut after: BTreeMap<String, String> = BTreeMap::new();
    for (n, c) in &made {
        if rows.contains(n) && ours.contains(*n) {
            after.insert((*n).to_owned(), (*c).to_owned());
        }
    }
    for c in &plan.creates {
        after.insert(c.name.clone(), libs.master(c.cell).name.clone());
    }
    let others = record
        .into_iter()
        .flat_map(|r| r.made.iter())
        .filter(|m| m.kind != MadeKind::SupplyPad)
        .cloned();
    let supplies = after.into_iter().map(|(name, cell)| MadePad {
        name,
        cell,
        kind: MadeKind::SupplyPad,
    });
    plan.made = supplies.chain(others).collect();
    plan.made
        .sort_by(|a, b| (a.kind, &a.name).cmp(&(b.kind, &b.name)));
    Ok(plan)
}

/// One line for a note: how many findings and the first of them.
#[must_use]
pub fn summary(findings: &[Diagnostic], guides_kept: usize) -> Option<String> {
    let first = findings.first()?;
    let mut s = format!(
        "{} findings on guides that cannot hold their pads; {guides_kept} guides were placed. First: {}",
        findings.len(),
        first.message
    );
    for f in findings.iter().skip(1).take(4) {
        let _ = write!(s, "; {}", f.message);
    }
    Some(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_grid_rounds_down_and_up_and_keeps_a_multiple() {
        assert_eq!(ceil_to(70_000, 1000), 70_000);
        assert_eq!(ceil_to(70_001, 1000), 71_000);
        assert_eq!(floor_to(70_999, 1000), 70_000);
        assert_eq!(floor_to(0, 1000), 0);
        assert_eq!(ceil_to(5, 4), 8);
    }

    #[test]
    fn the_bond_side_goes_to_the_die_edge_by_a_turn_or_a_mirror() {
        // (bond side as drawn, guide) -> orientation and whether width and height swap. The
        // bottom and right guides turn the cell, the top and left guides mirror it along the
        // guide: for a cell drawn with the bond pad north the reference has S, E, FN and FE.
        let cases = [
            (Side::North, "bottom", Orient::S, false),
            (Side::North, "right", Orient::E, true),
            (Side::North, "top", Orient::FN, false),
            (Side::North, "left", Orient::FE, true),
            (Side::South, "bottom", Orient::N, false),
            (Side::South, "right", Orient::W, true),
            (Side::South, "top", Orient::FS, false),
            (Side::South, "left", Orient::FW, true),
            (Side::East, "bottom", Orient::E, true),
            (Side::East, "right", Orient::N, false),
            (Side::West, "left", Orient::FS, false),
            (Side::West, "top", Orient::FE, true),
        ];
        for (side, guide, orient, swap) in cases {
            assert_eq!(orient_for(side, guide), (orient, swap), "{side:?} {guide}");
        }
    }

    #[test]
    fn the_length_along_a_guide_is_the_width_on_top_and_bottom_and_the_height_on_the_sides() {
        // A cell of 30 by 60 drawn: not turned, or turned by a quarter.
        assert_eq!(along_depth("bottom", (30, 60), false), (30, 60));
        assert_eq!(along_depth("right", (30, 60), true), (30, 60));
        assert_eq!(along_depth("bottom", (30, 60), true), (60, 30));
        assert_eq!(along_depth("left", (30, 60), false), (60, 30));
    }

    #[test]
    fn a_pad_sits_at_the_offset_inside_the_die_edge_on_each_guide() {
        let die = Rect {
            lo: Point { x: 0, y: 0 },
            hi: Point { x: 400, y: 300 },
        };
        // Along 30, depth 60, at 100 along the guide, offset 5.
        assert_eq!(place_of("bottom", die, 5, 100, (30, 60)), (100, 5));
        assert_eq!(place_of("right", die, 5, 100, (30, 60)), (335, 100));
        assert_eq!(place_of("top", die, 5, 100, (30, 60)), (270, 235));
        assert_eq!(place_of("left", die, 5, 100, (30, 60)), (5, 170));
        assert_eq!(guide_len("top", die), 400);
        assert_eq!(guide_len("left", die), 300);
    }

    fn item(b: Box4, new: bool) -> Item {
        Item {
            b,
            guide: "bottom",
            new,
            name: String::new(),
        }
    }

    #[test]
    fn the_sweep_finds_overlaps_with_a_new_pad_and_not_touching_or_kept_ones() {
        // Touching in x, then touching in y: no overlap.
        let items = [
            item((0, 0, 10, 10), true),
            item((10, 0, 20, 10), true),
            item((0, 10, 10, 20), true),
        ];
        assert_eq!(first_overlap(&items), None);
        // Two kept pads that overlap each other are not found; a new one that overlaps the
        // second is.
        let items = [
            item((0, 0, 10, 10), false),
            item((5, 5, 15, 15), false),
            item((12, 12, 30, 30), true),
        ];
        assert_eq!(first_overlap(&items), Some((1, 2)));
        let items = [item((0, 0, 10, 10), false), item((5, 5, 15, 15), false)];
        assert_eq!(first_overlap(&items), None);
    }

    fn rules_with(supplies: Vec<IoSupply>) -> IoRules {
        IoRules {
            offset: 0,
            slot: None,
            cells: sc_pins::io::IoCellNames::default(),
            supply_nets: [None, None, None, None],
            groups: Vec::new(),
            pads: Vec::new(),
            supplies,
            ring_nets: Vec::new(),
            pad_cells: Vec::new(),
        }
    }

    fn supply(name: &str, after: &str) -> IoSupply {
        IoSupply {
            name: name.into(),
            role: SupplyRole::CorePower,
            guide: "bottom".into(),
            place: SupplyPlace::After(after.into()),
        }
    }

    #[test]
    fn rules_that_follow_a_pad_nothing_places_are_inconsistent() {
        // Two supply pads that follow each other and no pad: nothing places them.
        let rules = rules_with(vec![supply("s0", "s1"), supply("s1", "s0")]);
        let cell = SupplyCell {
            id: LibCellId::new(0),
            geom: Geom {
                cell: "tsup".into(),
                size: (20_000, 60_000),
                side: Side::North,
            },
        };
        let rows: Vec<(&IoSupply, SupplyCell)> =
            rules.supplies.iter().map(|s| (s, cell.clone())).collect();
        let pads = BTreeMap::new();
        let die = Rect {
            lo: Point { x: 0, y: 0 },
            hi: Point {
                x: 400_000,
                y: 400_000,
            },
        };
        let e = lay_out(&GuideIn {
            io: &rules,
            guide: "bottom",
            die,
            grid: 1000,
            lo: 0,
            hi: 0,
            units: 1000,
            pads: &pads,
            supplies: &rows,
        })
        .err()
        .map(|e| (e.code().as_str().to_owned(), e.message));
        let (code, message) = e.unwrap_or_default();
        assert_eq!(code, "FLP0096");
        assert!(
            message.contains("supply pad s0 follows a pad that no pad rule of guide bottom places"),
            "{message}"
        );
    }

    #[test]
    fn a_pad_off_the_grid_is_flp0095_with_its_cell_and_length() {
        let rules = rules_with(vec![IoSupply {
            name: "s0".into(),
            role: SupplyRole::CorePower,
            guide: "bottom".into(),
            place: SupplyPlace::At(0),
        }]);
        let cell = SupplyCell {
            id: LibCellId::new(0),
            geom: Geom {
                cell: "tsup".into(),
                size: (20_500, 60_000),
                side: Side::North,
            },
        };
        let rows = vec![(&rules.supplies[0], cell)];
        let pads = BTreeMap::new();
        let die = Rect {
            lo: Point { x: 0, y: 0 },
            hi: Point {
                x: 400_000,
                y: 400_000,
            },
        };
        let e = lay_out(&GuideIn {
            io: &rules,
            guide: "bottom",
            die,
            grid: 1000,
            lo: 0,
            hi: 0,
            units: 1000,
            pads: &pads,
            supplies: &rows,
        })
        .err()
        .map(|e| (e.code().as_str().to_owned(), e.message));
        let (code, message) = e.unwrap_or_default();
        assert_eq!(code, "FLP0095");
        assert!(
            message.contains("pad cell tsup is 20.5 um long along guide bottom")
                && message.contains("grid of 1 um"),
            "{message}"
        );
    }
}
