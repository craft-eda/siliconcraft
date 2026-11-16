//! The I/O ring as it is in the design: its cells with their boxes and guides, and its runs.
//!
//! `floorplan.finish_io` and the I/O checks of `floorplan.pin_check` both start from the same
//! picture: the signal pads of the pad ports, the supply pads of the `io_supply` rows, and the
//! corners and fillers the finish made before (listed in the record, with their cell). One scan
//! over the instance table finds them by name. A run is a maximal chain of cells that abut; the
//! runs are found from the boxes alone, in time proportional to the cells.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use rayon::prelude::*;
use sc_api::diag::Diagnostic;
use sc_core::geom::{Orient, Rect, sideways};
use sc_core::id::{InstId, LibCellId, ModuleId};
use sc_core::names::NameLookup as _;
use sc_db::{Design, LibSet, MasterRef, PlaceStatus};
use sc_pins::io::{GUIDES, SupplyRole};
use sc_pins::{IoRules, MadeKind, MadePad};

use crate::codes;
use crate::pads::{Box4, PadPort, owns, pad_ports, top_port_names};

/// What a cell of the ring is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// The signal pad of a pad port.
    Signal,
    /// The supply pad of an `io_supply` row.
    Supply(SupplyRole),
    /// A corner the finish made.
    Corner,
    /// A filler the finish made.
    Filler,
}

/// A placed cell of the ring.
#[derive(Debug, Clone)]
pub struct RingCell {
    /// The instance name.
    pub name: String,
    /// The instance.
    pub inst: InstId,
    /// Its cell.
    pub cell: LibCellId,
    /// What it is.
    pub kind: Kind,
    /// The guide of its rule (a pad); `None` for a corner or a filler.
    pub guide: Option<&'static str>,
    /// Its box in DBU.
    pub b: Box4,
    /// Its orientation.
    pub orient: Orient,
}

/// The ring as the design has it.
#[derive(Debug, Default)]
pub struct Ring {
    /// The placed signal pads and supply pads, in rule order (pad ports in port row order, then
    /// supply rows).
    pub pads: Vec<RingCell>,
    /// The corners and fillers an earlier finish made, still in the design.
    pub made: Vec<RingCell>,
    /// The bond pads an earlier finish made: name, instance, cell.
    pub bonds: Vec<(String, InstId, LibCellId)>,
    /// Every instance the finish made before and that is still ours (corners, fillers, bond
    /// pads), in made-list order.
    pub old: Vec<InstId>,
    /// The names of pads that exist and are not placed.
    pub unplaced: Vec<String>,
    /// The names of supply rows whose instance does not exist.
    pub missing: Vec<String>,
    /// The pad ports with no I/O rule.
    pub no_rule: Vec<String>,
    /// The ports with an I/O rule and no pad.
    pub no_pad: Vec<String>,
    /// The names that have the form of a name the finish makes, belong to an instance of the top
    /// module and are not ours.
    pub taken: Vec<String>,
    /// The pad ports.
    pub pad_list: Vec<PadPort>,
    /// The guide of the rule of each pad port and supply row, by name.
    pub rule_guide: BTreeMap<String, &'static str>,
}

/// The prefixes of the names the finish gives its cells.
pub const PREFIXES: [&str; 3] = ["io_corner_", "io_fill_", "io_bond_"];

/// The guide of the static list that is called `name`.
fn guide_static(name: &str) -> &'static str {
    GUIDES
        .iter()
        .copied()
        .find(|g| *g == name)
        .unwrap_or(GUIDES[0])
}

/// The box, orientation and cell of a placed instance; `None` while it is unplaced or not a
/// library cell.
#[allow(
    clippy::many_single_char_names,
    reason = "the table row, the cell, the box corner"
)]
pub(crate) fn placed(d: &Design, libs: &LibSet, inst: InstId) -> Option<(Box4, Orient, LibCellId)> {
    let i = inst.raw();
    if *d.insts.status.get(i) == PlaceStatus::Unplaced {
        return None;
    }
    let MasterRef::LibCell(c) = *d.insts.master.get(i) else {
        return None;
    };
    let m = libs.master(c);
    let o = *d.insts.orient.get(i);
    let (w, h) = if sideways(o) {
        (m.size.y, m.size.x)
    } else {
        (m.size.x, m.size.y)
    };
    let (x, y) = (i64::from(*d.insts.x.get(i)), i64::from(*d.insts.y.get(i)));
    Some(((x, y, x + i64::from(w), y + i64::from(h)), o, c))
}

/// Finds the pads and the cells of an earlier finish.
///
/// `prefixes` are the name prefixes whose instances the finish would collide with; an instance
/// with one of them that the record does not list as ours is in `taken`.
///
/// # Errors
/// `PIN0009` for a port of the rules that the top module no longer has, `PIN0050` for a supply
/// pad name that another instance has, and the errors of [`pad_ports`].
#[allow(
    clippy::too_many_lines,
    reason = "one scan, then each kind of cell in order"
)]
pub fn collect(
    d: &Design,
    libs: &LibSet,
    top: ModuleId,
    io: &IoRules,
    made: &[MadePad],
    prefixes: &[&str],
) -> Result<Ring, Diagnostic> {
    let ports = top_port_names(d, top);
    let live: HashSet<&str> = ports.iter().map(|p| p.1.as_str()).collect();
    let mut ring = Ring::default();
    let rule_ports: Vec<(&str, &str)> = io
        .groups
        .iter()
        .flat_map(|g| g.ports.iter().map(|p| (p.as_str(), g.guide.as_str())))
        .chain(io.pads.iter().map(|p| (p.port.as_str(), p.guide.as_str())))
        .collect();
    for (p, guide) in &rule_ports {
        if !live.contains(p) {
            return Err(Diagnostic::new(
                sc_pins::codes::UNKNOWN_PORT,
                format!(
                    "the stored I/O rules name the port {p}, which the top module no longer has; set the rules again (floorplan.pin_rules)"
                ),
            ));
        }
        ring.rule_guide.insert((*p).to_owned(), guide_static(guide));
    }
    for s in &io.supplies {
        ring.rule_guide
            .insert(s.name.clone(), guide_static(&s.guide));
    }
    ring.pad_list = pad_ports(d, libs, top)?;
    let by_name: BTreeSet<&str> = ring.pad_list.iter().map(|p| p.name.as_str()).collect();
    ring.no_pad = rule_ports
        .iter()
        .filter(|(p, _)| !by_name.contains(p))
        .map(|(p, _)| (*p).to_owned())
        .collect();
    let ruled: BTreeSet<&str> = rule_ports.iter().map(|r| r.0).collect();
    ring.no_rule = ring
        .pad_list
        .iter()
        .filter(|p| !ruled.contains(p.name.as_str()))
        .map(|p| p.name.clone())
        .collect();

    // One scan: the supply rows by name, the finish cells of the record, the generated names.
    let finish_kinds =
        |k: MadeKind| matches!(k, MadeKind::Corner | MadeKind::Filler | MadeKind::BondPad);
    let supply_made: BTreeMap<&str, &str> = made
        .iter()
        .filter(|m| m.kind == MadeKind::SupplyPad)
        .map(|m| (m.name.as_str(), m.cell.as_str()))
        .collect();
    let finish_made: BTreeMap<&str, (&str, MadeKind)> = made
        .iter()
        .filter(|m| finish_kinds(m.kind))
        .map(|m| (m.name.as_str(), (m.cell.as_str(), m.kind)))
        .collect();
    let watch: HashSet<&str> = io
        .supplies
        .iter()
        .map(|s| s.name.as_str())
        .chain(supply_made.keys().copied())
        .chain(finish_made.keys().copied())
        .collect();
    let hits: Vec<(&str, InstId)> = if watch.is_empty() && prefixes.is_empty() {
        Vec::new()
    } else {
        (0..d.insts.len())
            .into_par_iter()
            .filter(|&i| *d.insts.alive.get(i) && *d.insts.parent.get(i) == top)
            .filter_map(|i| {
                let n = d.name(*d.insts.name.get(i));
                (watch.contains(n) || prefixes.iter().any(|p| n.starts_with(p)))
                    .then_some((n, InstId::new(i)))
            })
            .collect()
    };
    let exist: BTreeMap<&str, InstId> = hits.into_iter().collect();

    for p in &ring.pad_list {
        if !ring.rule_guide.contains_key(&p.name) {
            continue;
        }
        match placed(d, libs, p.inst) {
            Some((b, orient, cell)) => ring.pads.push(RingCell {
                name: p.name.clone(),
                inst: p.inst,
                cell,
                kind: Kind::Signal,
                guide: ring.rule_guide.get(&p.name).copied(),
                b,
                orient,
            }),
            None => ring
                .unplaced
                .push(d.name(*d.insts.name.get(p.inst.raw())).to_owned()),
        }
    }
    for s in &io.supplies {
        let Some(&inst) = exist.get(s.name.as_str()) else {
            ring.missing.push(s.name.clone());
            continue;
        };
        let ours = supply_made
            .get(s.name.as_str())
            .is_some_and(|c| owns(d, libs, inst, c));
        if !ours {
            return Err(Diagnostic::new(
                sc_pins::codes::IO_NAME_TAKEN,
                format!(
                    "supply pad {} has the name of an instance of the top module that the I/O steps did not make; remove that instance or rename the supply pad",
                    s.name
                ),
            ));
        }
        match placed(d, libs, inst) {
            Some((b, orient, cell)) => ring.pads.push(RingCell {
                name: s.name.clone(),
                inst,
                cell,
                kind: Kind::Supply(s.role),
                guide: Some(guide_static(&s.guide)),
                b,
                orient,
            }),
            None => ring.unplaced.push(s.name.clone()),
        }
    }
    let mut ours_names: HashSet<&str> = HashSet::new();
    for m in made.iter().filter(|m| finish_kinds(m.kind)) {
        let Some(&inst) = exist.get(m.name.as_str()) else {
            continue;
        };
        if !owns(d, libs, inst, &m.cell) {
            continue;
        }
        ours_names.insert(m.name.as_str());
        ring.old.push(inst);
        match m.kind {
            MadeKind::Corner | MadeKind::Filler => {
                if let Some((b, orient, cell)) = placed(d, libs, inst) {
                    ring.made.push(RingCell {
                        name: m.name.clone(),
                        inst,
                        cell,
                        kind: if m.kind == MadeKind::Corner {
                            Kind::Corner
                        } else {
                            Kind::Filler
                        },
                        guide: None,
                        b,
                        orient,
                    });
                }
            }
            _ => {
                if let MasterRef::LibCell(c) = *d.insts.master.get(inst.raw()) {
                    ring.bonds.push((m.name.clone(), inst, c));
                }
            }
        }
    }
    ring.taken = exist
        .keys()
        .filter(|n| prefixes.iter().any(|p| n.starts_with(p)) && !ours_names.contains(**n))
        .map(|n| (*n).to_owned())
        .collect();
    Ok(ring)
}

/// The position along `guide` (from its start) and the length of a box on it.
#[must_use]
pub fn pos_len(guide: &str, die: Rect, b: Box4) -> (i64, i64) {
    let (lo_x, lo_y) = (i64::from(die.lo.x), i64::from(die.lo.y));
    let (hi_x, hi_y) = (i64::from(die.hi.x), i64::from(die.hi.y));
    match guide {
        "bottom" => (b.0 - lo_x, b.2 - b.0),
        "right" => (b.1 - lo_y, b.3 - b.1),
        "top" => (hi_x - b.2, b.2 - b.0),
        _ => (hi_y - b.3, b.3 - b.1),
    }
}

/// Whether the outer edge of a box is the outer edge of the strip of `guide`.
#[must_use]
pub fn outer_ok(guide: &str, die: Rect, offset: i64, b: Box4) -> bool {
    match guide {
        "bottom" => b.1 == i64::from(die.lo.y) + offset,
        "right" => b.2 == i64::from(die.hi.x) - offset,
        "top" => b.3 == i64::from(die.hi.y) - offset,
        _ => b.0 == i64::from(die.lo.x) + offset,
    }
}

/// The shared stretch of two boxes that touch along an edge and the extent of the shorter box
/// across that edge, or `None` when the boxes do not touch along an edge of positive length.
#[must_use]
pub fn touch(a: Box4, b: Box4) -> Option<(i64, i64)> {
    let ov = |lo0: i64, hi0: i64, lo1: i64, hi1: i64| hi0.min(hi1) - lo0.max(lo1);
    if a.2 == b.0 || b.2 == a.0 {
        let shared = ov(a.1, a.3, b.1, b.3);
        return (shared > 0).then_some((shared, (a.3 - a.1).min(b.3 - b.1)));
    }
    if a.3 == b.1 || b.3 == a.1 {
        let shared = ov(a.0, a.2, b.0, b.2);
        return (shared > 0).then_some((shared, (a.2 - a.0).min(b.2 - b.0)));
    }
    None
}

/// Two boxes share area.
#[must_use]
pub fn overlap(a: Box4, b: Box4) -> bool {
    a.0 < b.2 && b.0 < a.2 && a.1 < b.3 && b.1 < a.3
}

/// The pairs of boxes that touch along an edge of positive length, each once as `(i, j)` with
/// `i < j`, with the stretch they share and the extent of the shorter box across the edge. The
/// time is that of sorting the edges plus the touching pairs.
#[must_use]
pub fn pairs(boxes: &[Box4]) -> Vec<(usize, usize, i64, i64)> {
    let mut by_left: BTreeMap<i64, Vec<usize>> = BTreeMap::new();
    let mut by_bottom: BTreeMap<i64, Vec<usize>> = BTreeMap::new();
    for (i, b) in boxes.iter().enumerate() {
        by_left.entry(b.0).or_default().push(i);
        by_bottom.entry(b.1).or_default().push(i);
    }
    let mut out = Vec::new();
    for (i, b) in boxes.iter().enumerate() {
        let cands = by_left
            .get(&b.2)
            .into_iter()
            .chain(by_bottom.get(&b.3))
            .flatten();
        for &j in cands {
            if j != i
                && let Some((shared, need)) = touch(*b, boxes[j])
            {
                out.push((i.min(j), i.max(j), shared, need));
            }
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

/// The run of each box: a label that is the lowest box index of its run. Boxes are in one run
/// when a chain of boxes that touch along an edge joins them.
#[must_use]
pub fn runs(boxes: &[Box4]) -> Vec<usize> {
    let mut parent: Vec<usize> = (0..boxes.len()).collect();
    for (i, j, _, _) in pairs(boxes) {
        let (ri, rj) = (root(&mut parent, i), root(&mut parent, j));
        let (lo, hi) = (ri.min(rj), ri.max(rj));
        parent[hi] = lo;
    }
    (0..boxes.len()).map(|i| root(&mut parent, i)).collect()
}

/// The root of `i` in a union-find forest, with path halving.
fn root(p: &mut [usize], mut i: usize) -> usize {
    while p[i] != i {
        p[i] = p[p[i]];
        i = p[i];
    }
    i
}

/// The errors a collected ring that cannot be finished gives, first one: a rule or pad that is
/// missing, a pad that is not placed, or a name that is taken.
///
/// # Errors
/// `FLP0080`, `FLP0081`, `FLP0098` and `FLP0106`.
pub fn complete(ring: &Ring) -> Result<(), Diagnostic> {
    let list = |v: &[String]| {
        let more = if v.len() > 5 { " and more" } else { "" };
        format!(
            "{}{more}",
            v.iter().take(5).cloned().collect::<Vec<_>>().join(", ")
        )
    };
    if let Some(p) = ring.no_pad.first() {
        return Err(Diagnostic::new(
            codes::PAD_NO_PAD,
            format!(
                "the I/O rule of port {p} has no pad: the net of the port reaches no outer pin of a signal pad instance of the top module ({} ports have no pad)",
                ring.no_pad.len()
            ),
        ));
    }
    if !ring.no_rule.is_empty() {
        return Err(Diagnostic::new(
            codes::PAD_NO_RULE,
            format!(
                "{} pad ports have no I/O rule: {}; give each an io_group or io_pad",
                ring.no_rule.len(),
                list(&ring.no_rule)
            ),
        ));
    }
    if !ring.unplaced.is_empty() || !ring.missing.is_empty() {
        let what: Vec<String> = ring
            .unplaced
            .iter()
            .map(|n| format!("{n} is not placed"))
            .chain(
                ring.missing
                    .iter()
                    .map(|n| format!("supply pad {n} is not made")),
            )
            .collect();
        return Err(Diagnostic::new(
            codes::IO_NOT_PLACED,
            format!(
                "the ring has pads that floorplan.place_pads has not placed: {}; run it first",
                list(&what)
            ),
        ));
    }
    if let Some(n) = ring.taken.first() {
        return Err(Diagnostic::new(
            codes::IO_FINISH_NAME_TAKEN,
            format!(
                "the instance {n} has the name of a cell the finish makes and the finish did not make it; rename it"
            ),
        ));
    }
    Ok(())
}
