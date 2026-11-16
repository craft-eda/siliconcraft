//! The pad ring: which top ports have a pad (`pad_ports`) and where the pads go (`plan`), for
//! `floorplan.place_pads`.
//!
//! A pad port is a top port whose net reaches the outer pin of a signal pad instance of the top
//! module. The outer pin of a pad cell is its only non-supply pin that Liberty marks `is_pad`;
//! a cell with no marked pin has it when it has exactly one non-supply pin; anything else is an
//! error, never a guess. The scan is one parallel pass over the instance table and one over the
//! port table; the rest costs time in the number of pads.
//!
//! [`plan`] lays the pads of each guide out in integer DBU. A guide is a full die side at the
//! I/O offset; positions run along it from its start (the lower-left corner of the bottom guide,
//! then counter-clockwise: right, top, left guides start at their lower-right, upper-right and
//! upper-left corners) and name the near end of the pad. The side of the drawn cell that holds
//! the bond pad is where the shapes of its pad pin lie (the pin Liberty marks `is_pad`, else the
//! outer pin); the orientation is the rotation (no mirroring) that turns that side to the die
//! edge (LEF/DEF 5.8 orientations: for a cell drawn with the bond pad on the north side, `S` on
//! the bottom guide, `E` on the right, `N` on top, `W` on the left).
//!
//! A supply pad that follows a pad (`after`) is part of that pad's cluster and goes at the next
//! grid position after the end of the pad before it; the spacing of a group spreads clusters. The
//! guides are independent and laid out in parallel; each is small (its pad count), so the work
//! per guide is serial and ordered by the rules.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt::Write as _;

use rayon::prelude::*;
use sc_api::diag::Diagnostic;
use sc_core::geom::{Orient, Point, Rect};
use sc_core::id::{InstId, LibCellId, ModuleId, PortId};
use sc_core::names::NameLookup as _;
use sc_db::library::io::{IoRole, Role};
use sc_db::library::{Library, Master, PinUse};
use sc_db::{Design, LibSet, MasterRef};
use sc_pins::IoRules;
use sc_pins::io::{GUIDES, Spacing, SupplyPlace, SupplyRole};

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
    /// The size of the pad cell as drawn in DBU.
    pub size: (i64, i64),
    /// The side of the drawn cell that holds the bond pad.
    pub side: Side,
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

/// Why a signal pad cell cannot be used.
enum Fault {
    /// No outer pin can be named.
    NoPin(String),
    /// The side of the bond pad cannot be told.
    NoSide(String),
}

/// The outer pin, the size and the bond side of a signal pad master.
type PadInfo = Result<(String, (i64, i64), Side), Fault>;

/// A pad port found: the port, its name, the pad instance, its drawn size and bond side.
type Found = (PortId, String, InstId, (i64, i64), Side);

/// A supply pad cell with its drawn size and bond side.
type SupplyCell = (LibCellId, (i64, i64), Side);

/// The side of the drawn cell where the shapes of the pins `pins` lie: the side of the cell
/// centre that the middle of their box is furthest from, in units of the half cell. `None` for
/// no shape or a tie.
fn bond_side(m: &Master, pins: &[&str]) -> Option<Side> {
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
fn marked_pins(m: &Master) -> Vec<&str> {
    m.pins
        .iter()
        .filter(|p| p.pad.as_ref().is_some_and(|d| d.is_pad))
        .map(|p| p.name.as_str())
        .collect()
}

/// The drawn size of a master in DBU.
fn size_of(m: &Master) -> (i64, i64) {
    (i64::from(m.size.x), i64::from(m.size.y))
}

/// The orientation that turns the bond side `side` of a drawn cell to the die edge of `guide`,
/// and whether it swaps the width and the height of the cell.
fn orient_for(side: Side, guide: &str) -> (Orient, bool) {
    let drawn = match side {
        Side::East => 0_i32,
        Side::North => 90,
        Side::West => 180,
        Side::South => 270,
    };
    let out = match guide {
        "bottom" => 270_i32,
        "right" => 0,
        "top" => 90,
        _ => 180,
    };
    match (out - drawn).rem_euclid(360) {
        0 => (Orient::N, false),
        90 => (Orient::W, true),
        180 => (Orient::S, false),
        _ => (Orient::E, true),
    }
}

/// The length along `guide` and the depth into the die of a cell of the drawn size `size` that
/// the orientation `sideways` turns.
fn along_depth(guide: &str, size: (i64, i64), sideways: bool) -> (i64, i64) {
    let (bw, bh) = if sideways { (size.1, size.0) } else { size };
    if guide == "bottom" || guide == "top" {
        (bw, bh)
    } else {
        (bh, bw)
    }
}

/// The signal pad masters of the libraries by cell ID.
fn signal_pad_masters(libs: &LibSet) -> HashMap<u32, PadInfo> {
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
                let info: PadInfo = pick.map_err(Fault::NoPin).and_then(|n| {
                    bond_side(m, &[n.as_str()])
                        .map(|side| (n.clone(), size_of(m), side))
                        .ok_or_else(|| {
                            Fault::NoSide(format!(
                                "the shapes of its pad pin {n} do not lie on one side of the cell"
                            ))
                        })
                });
                out.insert(base + u32::try_from(c.master).unwrap_or(u32::MAX), info);
            }
        }
        base += u32::try_from(l.library.masters.len()).unwrap_or(u32::MAX);
    }
    out
}

/// The names of the live top ports, in port row order, as the rule file names them.
#[must_use]
pub fn top_port_names(d: &Design, top: ModuleId) -> Vec<(PortId, String)> {
    d.module_ports(top)
        .into_iter()
        .map(|p| (PortId::new(p), d.port_names(p).0))
        .collect()
}

/// The pad ports of the top module, in port row order.
///
/// # Errors
/// `FLP0082` for a signal pad instance whose cell has no outer pin that can be named; `FLP0083`
/// for a pad whose outer pin net has two ports, or a port whose net reaches two pads.
pub fn pad_ports(d: &Design, libs: &LibSet, top: ModuleId) -> Result<Vec<PadPort>, Diagnostic> {
    let masters = signal_pad_masters(libs);
    if masters.is_empty() {
        return Ok(Vec::new());
    }
    // The signal pad instances of the top module, in instance order.
    let pads: Vec<(InstId, u32)> = (0..d.insts.len())
        .into_par_iter()
        .filter_map(|i| {
            if !*d.insts.alive.get(i) || *d.insts.parent.get(i) != top {
                return None;
            }
            match *d.insts.master.get(i) {
                MasterRef::LibCell(c) if masters.contains_key(&c.raw()) => {
                    Some((InstId::new(i), c.raw()))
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
    let found: Vec<Result<Option<Found>, Diagnostic>> = pads
        .par_iter()
        .map(|&(inst, cell)| {
            let (outer, dims, bond) = match &masters[&cell] {
                Ok(v) => v.clone(),
                Err(f) => {
                    let (code, what, why) = match f {
                        Fault::NoPin(w) => (codes::PAD_NO_OUTER_PIN, "has no outer pin that can be named", w),
                        Fault::NoSide(w) => (codes::PAD_NO_SIDE, "has no bond pad side that can be told", w),
                    };
                    return Err(Diagnostic::new(
                        code,
                        format!(
                            "pad instance {} is a {}, which {what}: {why}",
                            d.name(*d.insts.name.get(inst.raw())),
                            libs.master(LibCellId::new(cell)).name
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
                Some([(p, name)]) => Ok(Some((*p, name.clone(), inst, dims, bond))),
                Some(many) => Err(Diagnostic::new(
                    codes::PAD_AMBIGUOUS,
                    format!(
                        "the outer pin {outer} of pad instance {} is on a net with {} top ports ({}); a pad has one port",
                        d.name(*d.insts.name.get(inst.raw())),
                        many.len(),
                        many.iter().map(|m| m.1.as_str()).collect::<Vec<_>>().join(", ")
                    ),
                )),
            }
        })
        .collect();
    let mut out: Vec<PadPort> = Vec::new();
    for f in found {
        if let Some((port, name, inst, size, side)) = f? {
            out.push(PadPort {
                port,
                name,
                inst,
                size,
                side,
            });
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
                    d.name(*d.insts.name.get(w[0].inst.raw())),
                    d.name(*d.insts.name.get(w[1].inst.raw()))
                ),
            ));
        }
    }
    Ok(out)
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

/// A supply pad to create.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PadCreate {
    /// The instance name.
    pub name: String,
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
    /// The supply pads to create and fix, guide by guide.
    pub creates: Vec<PadCreate>,
    /// The findings of the guides that cannot hold their pads, in guide order. A guide with a
    /// finding has no move and no create.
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

fn um(units: i64, v: i64) -> String {
    #[allow(clippy::cast_precision_loss, reason = "a message")]
    let x = v as f64 / units as f64;
    format!("{x} um")
}

/// The lower-left corner of a pad on a guide, from its length along the guide and its depth.
fn place_of(guide: &str, die: Rect, offset: i64, pos: i64, size: (i64, i64)) -> (i64, i64) {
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

/// The length of a guide in DBU.
fn guide_len(guide: &str, die: Rect) -> i64 {
    if guide == "bottom" || guide == "top" {
        i64::from(die.hi.x) - i64::from(die.lo.x)
    } else {
        i64::from(die.hi.y) - i64::from(die.lo.y)
    }
}

/// The inputs of the layout of one guide.
struct GuideIn<'a> {
    io: &'a IoRules,
    guide: &'static str,
    die: Rect,
    grid: i64,
    units: i64,
    pads: &'a BTreeMap<&'a str, &'a PadPort>,
    cells: &'a [Option<SupplyCell>; 4],
}

type Laid = (Vec<(Piece, i64)>, Vec<Diagnostic>);

/// Lays the pads of one guide out: the pieces with their positions, or the findings.
#[allow(
    clippy::too_many_lines,
    reason = "one pass per rule kind, then the checks"
)]
fn lay_out(g: &GuideIn<'_>) -> Result<Laid, Diagnostic> {
    let io = g.io;
    let len = guide_len(g.guide, g.die);
    let mut pieces: Vec<Piece> = Vec::new();
    let mut index: HashMap<&str, usize> = HashMap::new();
    let signal = |name: &str| -> Option<Piece> {
        g.pads.get(name).map(|p| {
            let (orient, sideways) = orient_for(p.side, g.guide);
            Piece {
                name: name.to_owned(),
                role: None,
                inst: Some(p.inst),
                cell: None,
                size: along_depth(g.guide, p.size, sideways),
                orient,
            }
        })
    };
    // Every pad of the guide, signal pads first in rule order, then the supply pads.
    for grp in io.groups.iter().filter(|x| x.guide == g.guide) {
        for p in &grp.ports {
            if let Some(piece) = signal(p) {
                index.insert(p.as_str(), pieces.len());
                pieces.push(piece);
            }
        }
    }
    for pad in io.pads.iter().filter(|x| x.guide == g.guide) {
        if let Some(piece) = signal(&pad.port) {
            index.insert(pad.port.as_str(), pieces.len());
            pieces.push(piece);
        }
    }
    let mut followers: HashMap<&str, usize> = HashMap::new();
    let mut supplies = Vec::new();
    for s in io.supplies.iter().filter(|x| x.guide == g.guide) {
        let (cell, raw, side) = g.cells[s.role as usize].ok_or_else(|| {
            Diagnostic::new(
                sc_pins::codes::IO_NO_SUPPLY_CELL,
                format!("supply pad {} has no cell for its role", s.name),
            )
        })?;
        index.insert(s.name.as_str(), pieces.len());
        if let SupplyPlace::After(x) = &s.place {
            followers.insert(x.as_str(), pieces.len());
        }
        supplies.push(pieces.len());
        let (orient, sideways) = orient_for(side, g.guide);
        pieces.push(Piece {
            name: s.name.clone(),
            role: Some(s.role),
            inst: None,
            cell: Some(cell),
            size: along_depth(g.guide, raw, sideways),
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
                return Err(Diagnostic::new(
                    sc_pins::codes::IO_BAD_REF,
                    format!(
                        "the `after` chain of supply pad {} leads back to a pad it already follows",
                        pieces[next].name
                    ),
                ));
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
    for &si in &supplies {
        let s = io
            .supplies
            .iter()
            .find(|s| s.name == pieces[si].name)
            .ok_or_else(|| Diagnostic::new(sc_pins::codes::IO_BAD_REF, "supply pad vanished"))?;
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
        let from = grp.from.unwrap_or(0);
        let to = grp.to.unwrap_or(len);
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
                    floor_to(from + i64::try_from(share).unwrap_or(0) + before, g.grid)
                }
                Spacing::Packed => from,
                Spacing::Pitch(p) => from + k * p,
            };
            let floor = if k == 0 {
                from
            } else {
                ceil_to(prev_end, g.grid)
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
    if let Some(&si) = supplies.iter().find(|s| !used.contains(s)) {
        return Err(Diagnostic::new(
            sc_pins::codes::IO_BAD_REF,
            format!(
                "supply pad {} follows a pad that no pad rule of guide {} places",
                pieces[si].name, g.guide
            ),
        ));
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

/// Plans the pad ring of the design from its stored I/O rules.
///
/// `guides` limits the plan to those guides; `None` takes every guide that has a rule.
///
/// # Errors
/// `FLP0080` to `FLP0084`, `FLP0090` to `FLP0092`, `PIN0009`, `PIN0050`, `PIN0051`, `PIN0052`,
/// `PIN0054`, `PIN0063` and the grid errors of `sc_pins::io::position_grid`. A guide that cannot
/// hold its pads (`FLP0085` to `FLP0087`) is a finding, so the caller can fail or report.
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
    let io = sc_pins::record_of(d)
        .and_then(|r| r.io.as_ref())
        .ok_or_else(|| {
            Diagnostic::new(
                codes::NO_IO_RULES,
                "the design has no I/O rules; read a pin rule file with I/O tables (floorplan.pin_rules) first",
            )
        })?;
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
    // A rule without a pad, on a selected guide.
    for (p, guide) in &port_rules {
        if selected.contains(guide) && !by_name.contains_key(p) {
            return Err(Diagnostic::new(
                codes::PAD_NO_PAD,
                format!(
                    "the I/O rule of port {p} (guide {guide}) has no pad: the net of the port reaches no outer pin of a signal pad instance of the top module"
                ),
            ));
        }
    }
    // The supply pad names against the instances now.
    let mut taken = BTreeSet::new();
    let wanted: HashSet<&str> = io
        .supplies
        .iter()
        .filter(|s| selected.contains(&s.guide.as_str()))
        .map(|s| s.name.as_str())
        .collect();
    if !wanted.is_empty() {
        let hits: Vec<&str> = (0..d.insts.len())
            .into_par_iter()
            .filter(|&i| *d.insts.alive.get(i) && *d.insts.parent.get(i) == top)
            .filter_map(|i| {
                let n = d.name(*d.insts.name.get(i));
                wanted.contains(n).then_some(n)
            })
            .collect();
        taken.extend(hits);
    }
    if let Some(s) = io.supplies.iter().find(|s| taken.contains(s.name.as_str())) {
        return Err(Diagnostic::new(
            sc_pins::codes::IO_NAME_TAKEN,
            format!(
                "supply pad {} has the name of an instance of the top module; remove that instance or rename the supply pad",
                s.name
            ),
        ));
    }
    // The cells of the supply roles in use.
    let lib_refs: Vec<&Library> = libs.libs.iter().map(|l| &*l.library).collect();
    let mut cells: [Option<SupplyCell>; 4] = [None; 4];
    for r in SupplyRole::ALL {
        let Some(s) = io
            .supplies
            .iter()
            .find(|s| s.role == r && selected.contains(&s.guide.as_str()))
        else {
            continue;
        };
        let name = sc_pins::io::resolve_supply_cell(io, &lib_refs, r, &s.name)?;
        let id = libs.cell(&name).ok_or_else(|| {
            Diagnostic::new(
                sc_pins::codes::IO_UNKNOWN_CELL,
                format!("io_cells names {name}, which no library of the design has"),
            )
        })?;
        let m = libs.master(id);
        // The pins Liberty marks as the pad; a cell without a marker has the shapes of all its
        // pins taken (the bond side of a supply pad is then where its pins are).
        let mut pins = marked_pins(m);
        if pins.is_empty() {
            pins = m.pins.iter().map(|p| p.name.as_str()).collect();
        }
        let side = bond_side(m, &pins).ok_or_else(|| {
            Diagnostic::new(
                codes::PAD_NO_SIDE,
                format!(
                    "supply pad cell {name} has no bond pad side that can be told: the shapes of its {} pad pins do not lie on one side of the cell",
                    pins.len()
                ),
            )
        })?;
        cells[r as usize] = Some((id, size_of(m), side));
    }
    let (grid, _) = sc_pins::io::position_grid(io, &lib_refs, libs.dbu_per_micron())?;

    // The layout of each guide, in parallel.
    let laid: Vec<Result<Laid, Diagnostic>> = selected
        .par_iter()
        .map(|&guide| {
            lay_out(&GuideIn {
                io,
                guide,
                die,
                grid,
                units,
                pads: &by_name,
                cells: &cells,
            })
        })
        .collect();
    let mut plan = PadsPlan::default();
    for (&guide, l) in selected.iter().zip(laid) {
        let (pieces, findings) = l?;
        if !findings.is_empty() {
            plan.findings.extend(findings);
            plan.skipped.push(guide);
            continue;
        }
        plan.guides.push(guide);
        for (p, pos) in pieces {
            let (x, y) = place_of(guide, die, io.offset, pos, p.size);
            let orient = p.orient;
            let at = match (i32::try_from(x), i32::try_from(y)) {
                (Ok(x), Ok(y)) => Point { x, y },
                _ => {
                    return Err(Diagnostic::new(
                        codes::PAD_OUTSIDE_GUIDE,
                        format!(
                            "pad {} on guide {guide} at {} is out of the coordinate range",
                            p.name,
                            um(units, pos)
                        ),
                    ));
                }
            };
            match (p.inst, p.cell, p.role) {
                (Some(inst), _, _) => plan.moves.push(PadMove {
                    inst,
                    name: p.name,
                    guide,
                    pos,
                    at,
                    orient,
                }),
                (None, Some(cell), Some(role)) => plan.creates.push(PadCreate {
                    name: p.name,
                    role,
                    cell,
                    guide,
                    pos,
                    at,
                    orient,
                }),
                _ => {}
            }
        }
    }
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
    fn the_bond_side_goes_to_the_die_edge_by_a_rotation() {
        // (bond side as drawn, guide) -> orientation and whether width and height swap.
        let cases = [
            (Side::North, "bottom", Orient::S, false),
            (Side::North, "right", Orient::E, true),
            (Side::North, "top", Orient::N, false),
            (Side::North, "left", Orient::W, true),
            (Side::South, "bottom", Orient::N, false),
            (Side::South, "right", Orient::W, true),
            (Side::South, "top", Orient::S, false),
            (Side::South, "left", Orient::E, true),
            (Side::East, "bottom", Orient::E, true),
            (Side::East, "right", Orient::N, false),
            (Side::West, "left", Orient::N, false),
            (Side::West, "top", Orient::E, true),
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
}
