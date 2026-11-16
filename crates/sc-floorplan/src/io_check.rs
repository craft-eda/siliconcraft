//! The I/O checks of `floorplan.pin_check`: the pads, corners and fillers of the ring against the
//! rules, and the ring against itself. One code per kind of violation.
//!
//! The checks start from the ring as it is in the design ([`crate::ring::collect`]) and never
//! change it. The work is serial and grows with the number of I/O cells (a few thousand on a
//! large chip), which is small beside the design; the runs and the touching pairs come from
//! sorting the box edges. The findings of each kind are in ring order (pads in rule order, then
//! the cells the finish made by position), at any thread count.

use std::collections::{BTreeSet, HashMap};

use sc_api::diag::{Code, Diagnostic};
use sc_core::geom::{Orient, Point, Rect, place_rect};
use sc_core::id::{InstId, LibCellId, ModuleId};
use sc_core::names::NameLookup as _;
use sc_db::{Design, LibSet};
use sc_pins::check::{Findings, LISTED};
use sc_pins::io::{GUIDES, SupplyRole};

use crate::codes;
use crate::pads::{Box4, guide_len, signal_pad_insts, size_of, um};
use crate::ring::{Kind, Ring, RingCell, collect, outer_ok, overlap, pairs, pos_len};

/// The kinds of the I/O check, in the order of the report.
pub const KINDS: [Code; 18] = [
    codes::PAD_NO_PAD,
    codes::PAD_NO_RULE,
    codes::IO_NOT_PLACED,
    codes::IO_SUPPLY_NOT_MADE,
    codes::IO_OFF_GUIDE,
    codes::IO_PAD_OFF_GRID,
    codes::IO_FILLER_OFF_GUIDE,
    codes::IO_CORNER_OFF_SQUARE,
    codes::IO_OVERLAP,
    codes::IO_GAP,
    codes::IO_NOT_ABUTTING,
    codes::IO_PIN_NOT_ON_NET,
    codes::IO_RING_STALE,
    codes::IO_RUN_NO_SUPPLY,
    codes::IO_GROUP,
    codes::IO_TERMINAL_OFF_PAD,
    codes::IO_PAD_NO_PORT,
    codes::IO_PORT_NO_PAD,
];

/// What one kind is called in a message.
const WHAT: [&str; 18] = [
    "ports with an I/O rule have no pad",
    "pad ports have no I/O rule",
    "pads are not placed",
    "supply pads are not made",
    "pads are off the strip of their guide",
    "pads are off the position grid",
    "fillers are on no guide",
    "corners are on no corner square",
    "pairs of I/O cells overlap",
    "gaps on filled guides",
    "pairs of cells of a run touch but do not abut",
    "rails are on another net than io_ring_nets gives",
    "stored ring nets are not the ring of the cells and rules now",
    "rail segments have no supply pad of a net they need",
    "I/O groups are out of order or outside their interval",
    "pad terminals are not on their pad",
    "signal pads have no port",
    "ports have no pad on a chip with pads",
];

/// The findings of the I/O checks, one entry for each of [`KINDS`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IoReport {
    /// The I/O cells checked (pads, corners, fillers).
    pub cells: u64,
    /// The findings of each kind, in the order of [`KINDS`].
    pub kinds: Vec<Findings>,
}

impl IoReport {
    /// Whether no kind that is an error has a finding.
    #[must_use]
    pub fn clean(&self) -> bool {
        self.kinds
            .iter()
            .all(|k| k.count == 0 || k.code.severity() != Some(sc_api::diag::Severity::Error))
    }

    /// The count of `code`.
    #[must_use]
    pub fn count(&self, code: &Code) -> u64 {
        self.kinds
            .iter()
            .find(|k| &k.code == code)
            .map_or(0, |k| k.count)
    }

    /// One diagnostic for each kind with findings, in order: the count and the first findings.
    /// The severity is that of the code.
    #[must_use]
    pub fn diagnostics(&self) -> Vec<Diagnostic> {
        self.kinds
            .iter()
            .enumerate()
            .filter(|(_, k)| k.count > 0)
            .map(|(i, k)| {
                Diagnostic::new(
                    k.code.clone(),
                    format!("{} {}: {}", k.count, WHAT[i], k.first.join("; ")),
                )
            })
            .collect()
    }

    /// The note `FLP0120` with the count of each kind with findings, or `None` when there are
    /// none.
    #[must_use]
    pub fn summary(&self) -> Option<Diagnostic> {
        let parts: Vec<String> = self
            .kinds
            .iter()
            .filter(|k| k.count > 0)
            .map(|k| format!("{} {}", k.count, k.code.as_str()))
            .collect();
        (!parts.is_empty()).then(|| {
            Diagnostic::new(
                codes::IO_CHECK_REPORT,
                format!("the I/O checks found {}", parts.join(", ")),
            )
        })
    }
}

/// A list of findings of one kind.
struct Bag {
    count: u64,
    first: Vec<String>,
}

impl Bag {
    fn new() -> Self {
        Bag {
            count: 0,
            first: Vec::new(),
        }
    }

    fn push(&mut self, f: impl FnOnce() -> String) {
        self.count += 1;
        if self.first.len() < LISTED {
            self.first.push(f());
        }
    }
}

/// All the shapes of pin `pin` of the cell, placed.
fn shapes(libs: &LibSet, cell: LibCellId, pin: &str, at: Point, orient: Orient) -> Vec<Rect> {
    let m = libs.master(cell);
    m.pins
        .iter()
        .filter(|p| p.name == pin)
        .flat_map(|p| &p.shapes)
        .filter_map(|s| place_rect(s.rect, m.size, orient, at))
        .collect()
}

/// The guide of a filler or a corner by its box, if it sits on one.
///
/// A filler in the square where two guides meet fits both: the finish names a filler by its guide
/// (`io_fill_<guide>_<position>`), and that guide is the one when the box fits it.
fn guide_of_box(die: Rect, offset: i64, name: &str, b: Box4) -> Option<&'static str> {
    let fits = |g: &str| {
        let (pos, len) = pos_len(g, die, b);
        outer_ok(g, die, offset, b) && pos >= 0 && pos + len <= guide_len(g, die)
    };
    if let Some(g) = GUIDES.iter().copied().find(|g| {
        name.strip_prefix("io_fill_")
            .is_some_and(|r| r.starts_with(&format!("{g}_")))
    }) && fits(g)
    {
        return Some(g);
    }
    GUIDES.iter().copied().find(|g| {
        let (pos, len) = pos_len(g, die, b);
        outer_ok(g, die, offset, b) && pos >= 0 && pos + len <= guide_len(g, die)
    })
}

/// Checks the I/O ring of the design. `None` when the design has no I/O rules.
///
/// # Errors
/// The errors of [`collect`], `PIN0051`, `PIN0052`, `PIN0054`, `PIN0063` for supply pads that
/// cannot be resolved, `PIN0067` for a corner that anchors a grid and is not decided, and the grid
/// errors of `sc_pins::io::position_grid`.
#[allow(clippy::too_many_lines, reason = "one block for each kind, in order")]
pub fn check(d: &Design, libs: &LibSet, top: ModuleId) -> Result<Option<IoReport>, Diagnostic> {
    let record = sc_pins::record_of(d);
    let Some(io) = record.and_then(|r| r.io.as_ref()) else {
        return Ok(None);
    };
    let Some(die) = d.die else {
        return Err(Diagnostic::new(
            codes::PADS_NO_DIE,
            "the ring sits on the die edge, and the design has no die; run floorplan.init or read a DEF with a die first",
        ));
    };
    let made_in = record.map_or(&[][..], |r| &r.made[..]);
    let units = i64::from(libs.dbu_per_micron());
    let lib_refs: Vec<&sc_db::library::Library> = libs.libs.iter().map(|l| &*l.library).collect();
    let (grid, _) = sc_pins::io::position_grid(io, &lib_refs, libs.dbu_per_micron())?;
    // The grid of a guide starts at the inner edge of its start corner: the one anchor of
    // `place_pads` and the read-time grid check.
    let mut guide_ends = [(0_i64, 0_i64); 4];
    for (k, g) in GUIDES.iter().enumerate() {
        guide_ends[k] = sc_pins::io::guide_ends(io, &lib_refs, g)?;
    }
    let grid_from: [i64; 4] = guide_ends.map(|e| e.0);
    let ring = collect(d, libs, top, io, made_in, &[])?;
    let mut bags: Vec<Bag> = KINDS.iter().map(|_| Bag::new()).collect();
    let [
        no_pad,
        no_rule,
        not_placed,
        no_supply,
        off_guide,
        off_grid,
        filler_off,
        corner_off,
        overl,
        gap,
        abut,
        on_net,
        stale,
        run_supply,
        group,
        terminal,
        no_port,
        port_no_pad,
    ] = &mut bags[..]
    else {
        unreachable!("one bag for each kind")
    };

    // A rule without a pad; a pad port without a rule.
    for n in &ring.no_pad {
        no_pad.push(|| {
            format!(
                "port {n} (guide {}) reaches no outer pin of a signal pad instance of the top module",
                ring.rule_guide.get(n).copied().unwrap_or("?")
            )
        });
    }
    for n in &ring.no_rule {
        no_rule.push(|| format!("pad port {n} has no io_group or io_pad"));
    }

    // The cells: the pads, then the corners and fillers the finish made.
    let cells: Vec<&RingCell> = ring.pads.iter().chain(&ring.made).collect();
    let pad_count = ring.pads.len();
    let at_of = |b: Box4| format!("from ({}, {})", um(units, b.0), um(units, b.1));

    // On the guide, on the grid.
    for n in &ring.unplaced {
        not_placed.push(|| format!("{n} is not placed"));
    }
    for n in &ring.missing {
        no_supply.push(|| format!("supply pad {n} is not made"));
    }
    let corner_boxes = |i: usize, c: &RingCell| {
        let size = size_of(libs.master(c.cell));
        crate::finish::corner_box(die, io.offset, i, size)
    };
    for c in &cells {
        match c.kind {
            Kind::Signal | Kind::Supply(_) => {
                let guide = c.guide.unwrap_or("bottom");
                let (pos, len) = pos_len(guide, die, c.b);
                if !outer_ok(guide, die, io.offset, c.b) {
                    off_guide.push(|| {
                        format!(
                            "pad {} is off its guide {guide}: its outer edge is not at the offset inside the die edge ({})",
                            c.name,
                            at_of(c.b)
                        )
                    });
                } else if pos < 0 || pos + len > guide_len(guide, die) {
                    off_guide.push(|| {
                        format!(
                            "pad {} is not inside its guide {guide} ({})",
                            c.name,
                            at_of(c.b)
                        )
                    });
                } else if (pos - grid_from[GUIDES.iter().position(|x| *x == guide).unwrap_or(0)])
                    % grid
                    != 0
                {
                    off_grid.push(|| {
                        format!(
                            "pad {} is at {} along guide {guide}, off the position grid of {}",
                            c.name,
                            um(units, pos),
                            um(units, grid)
                        )
                    });
                }
            }
            Kind::Filler => {
                if guide_of_box(die, io.offset, &c.name, c.b).is_none() {
                    filler_off
                        .push(|| format!("filler {} is on no guide ({})", c.name, at_of(c.b)));
                }
            }
            Kind::Corner => {
                if !(0..4).any(|i| corner_boxes(i, c) == c.b) {
                    corner_off.push(|| {
                        format!("corner {} is on no corner square ({})", c.name, at_of(c.b))
                    });
                }
            }
        }
    }

    // Overlaps: sweep by x.
    let mut order: Vec<usize> = (0..cells.len()).collect();
    order.sort_by_key(|&i| (cells[i].b.0, i));
    for (k, &i) in order.iter().enumerate() {
        for &j in &order[k + 1..] {
            if cells[j].b.0 >= cells[i].b.2 {
                break;
            }
            if overlap(cells[i].b, cells[j].b) {
                overl.push(|| {
                    format!(
                        "{} ({}) overlaps {} ({})",
                        cells[i].name,
                        at_of(cells[i].b),
                        cells[j].name,
                        at_of(cells[j].b)
                    )
                });
            }
        }
    }

    // Gaps on filled guides: the cells of a guide with a filler cover it from corner to corner.
    for (gi, &guide) in GUIDES.iter().enumerate() {
        let (start, end) = guide_ends[gi];
        let on_guide: Vec<(i64, i64, bool)> = cells
            .iter()
            .filter(|c| match c.kind {
                Kind::Filler => guide_of_box(die, io.offset, &c.name, c.b) == Some(guide),
                Kind::Signal | Kind::Supply(_) => c.guide == Some(guide),
                Kind::Corner => false,
            })
            .map(|c| {
                let (p, l) = pos_len(guide, die, c.b);
                (p, l, c.kind == Kind::Filler)
            })
            .collect();
        if !on_guide.iter().any(|c| c.2) {
            continue;
        }
        let mut v = on_guide;
        v.sort_unstable();
        let mut at = start;
        let to = guide_len(guide, die) - end;
        for (p, l, _) in &v {
            if *p > at {
                let (from, len) = (at, *p - at);
                gap.push(|| {
                    format!(
                        "guide {guide} has a gap at {} of {}",
                        um(units, from),
                        um(units, len)
                    )
                });
            }
            at = at.max(*p + *l);
        }
        if at < to {
            let (from, len) = (at, to - at);
            gap.push(|| {
                format!(
                    "guide {guide} has a gap at {} of {}",
                    um(units, from),
                    um(units, len)
                )
            });
        }
    }

    // Cells that touch and do not abut.
    let boxes: Vec<Box4> = cells.iter().map(|c| c.b).collect();
    for (i, j, shared, need) in pairs(&boxes) {
        if shared < need {
            abut.push(|| {
                format!(
                    "{} and {} share {} and the shorter one is {} deep",
                    cells[i].name,
                    cells[j].name,
                    um(units, shared),
                    um(units, need)
                )
            });
        }
    }

    // The ring nets. The ring the cells and rules give now (runs cut at a cell that has pins but
    // not the rail) is the reference: the stored ring must be the same ring, and each stored rail
    // is on the net `io_ring_nets` lists for its name. A ring finished without `connect` has no
    // stored nets and nothing to compare.
    let current = if crate::ring::complete(&ring).is_ok() {
        crate::finish::runs_of_ring(d, libs, io, &ring)
    } else {
        Vec::new()
    };
    let stored: &[sc_pins::RingRun] = record.map_or(&[][..], |r| &r.ring[..]);
    if !stored.is_empty() {
        if let Some(why) = crate::ring::ring_difference(stored, &current, false) {
            stale.push(|| why);
        } else {
            // The same segments: each stored rail is on the net the cells and rules give now.
            for (run, now) in stored.iter().zip(&current) {
                for (seg, want) in run.pins.iter().zip(&now.pins) {
                    if seg.net != want.net {
                        for cell in &seg.cells {
                            on_net.push(|| {
                                format!(
                                    "pin {} of {cell} is on the ring net {}, not on {}",
                                    seg.pin, seg.net, want.net
                                )
                            });
                        }
                    }
                }
            }
        }
    }
    // Runs with the supply pads they need: a segment of a rail on the net of a role needs a
    // supply pad of the role among the cells of the segment.
    // Only the roles that an `io_supply` row uses are expected to have a pad.
    let role_nets: BTreeSet<&str> = SupplyRole::ALL
        .iter()
        .filter(|r| io.supplies.iter().any(|s| s.role == **r))
        .filter_map(|r| io.net(*r))
        .collect();
    let supply_net_of: HashMap<String, &str> = ring
        .pads
        .iter()
        .filter_map(|c| match c.kind {
            Kind::Supply(r) => io.net(r).map(|n| (c.name.clone(), n)),
            _ => None,
        })
        .collect();
    for run in &current {
        for seg in &run.pins {
            let Some(net) = io.ring_net(&seg.pin).filter(|n| role_nets.contains(n)) else {
                continue;
            };
            let fed = seg
                .cells
                .iter()
                .any(|c| supply_net_of.get(c).is_some_and(|n| *n == net));
            if !fed {
                run_supply.push(|| {
                    format!(
                        "the {} cells of the rail {} in the run {} (from {} to {}) have no supply pad for {net}",
                        seg.cells.len(),
                        seg.pin,
                        run.name,
                        seg.cells[0],
                        seg.cells[seg.cells.len() - 1]
                    )
                });
            }
        }
    }

    // Groups: order along the guide and the interval.
    let pad_at: HashMap<&str, &RingCell> = ring.pads[..pad_count]
        .iter()
        .map(|c| (c.name.as_str(), c))
        .collect();
    for g in &io.groups {
        let mut last: Option<(i64, &str)> = None;
        for p in &g.ports {
            let Some(c) = pad_at.get(p.as_str()) else {
                continue;
            };
            let (pos, len) = pos_len(&g.guide, die, c.b);
            let out = g.from.is_some_and(|f| pos < f) || g.to.is_some_and(|t| pos + len > t);
            if out {
                group.push(|| {
                    format!(
                        "pad {p} of group {} is at {} along {}, outside its interval",
                        g.name,
                        um(units, pos),
                        g.guide
                    )
                });
            }
            if g.ordered
                && let Some((before, who)) = last
                && pos < before
            {
                group.push(|| {
                    format!(
                        "pad {p} of group {} is at {} along {}, before {who} that is listed before it",
                        g.name,
                        um(units, pos),
                        g.guide
                    )
                });
            }
            last = Some((pos, p.as_str()));
        }
    }

    // Terminals on their pads.
    for p in &ring.pad_list {
        let pins_of = d.io_pins_of(p.port);
        if pins_of.is_empty() {
            continue;
        }
        let Some(pad) = pad_at.get(p.name.as_str()) else {
            continue;
        };
        let at = Point {
            x: i32::try_from(pad.b.0).unwrap_or(0),
            y: i32::try_from(pad.b.1).unwrap_or(0),
        };
        let mut allowed = shapes(libs, pad.cell, &p.outer, at, pad.orient);
        let bond = format!("io_bond_{}", d.name(*d.insts.name.get(p.inst.raw())));
        if let Some((_, inst, cell)) = ring.bonds.iter().find(|b| b.0 == bond)
            && let Some((b, o, _)) = crate::ring::placed(d, libs, *inst)
        {
            let bat = Point {
                x: i32::try_from(b.0).unwrap_or(0),
                y: i32::try_from(b.1).unwrap_or(0),
            };
            let bm = libs.master(*cell);
            for mp in &bm.pins {
                allowed.extend(shapes(libs, *cell, &mp.name, bat, o));
            }
        }
        for pin in pins_of {
            let i = pin.raw();
            let (at, s) = (*d.io_pins.at.get(i), *d.io_pins.shape.get(i));
            let (x0, y0) = (
                i64::from(at.x) + i64::from(s.lo.x),
                i64::from(at.y) + i64::from(s.lo.y),
            );
            let (x1, y1) = (
                i64::from(at.x) + i64::from(s.hi.x),
                i64::from(at.y) + i64::from(s.hi.y),
            );
            let inside = allowed.iter().any(|r| {
                i64::from(r.lo.x) <= x0
                    && i64::from(r.lo.y) <= y0
                    && x1 <= i64::from(r.hi.x)
                    && y1 <= i64::from(r.hi.y)
            });
            if !inside {
                terminal.push(|| {
                    format!(
                        "the terminal of port {} from ({}, {}) to ({}, {}) is not on its pad",
                        p.name,
                        um(units, x0),
                        um(units, y0),
                        um(units, x1),
                        um(units, y1)
                    )
                });
            }
        }
    }

    // Signal pads without a port, and ports without a pad.
    let ported: BTreeSet<InstId> = ring.pad_list.iter().map(|p| p.inst).collect();
    for (inst, cell) in signal_pad_insts(d, libs, top) {
        if !ported.contains(&inst) {
            no_port.push(|| {
                format!(
                    "pad instance {} ({}) has a pad pin on no net with a top port",
                    d.name(*d.insts.name.get(inst.raw())),
                    libs.master(cell).name
                )
            });
        }
    }
    if !ring.pad_list.is_empty() {
        let padded: BTreeSet<&str> = ring.pad_list.iter().map(|p| p.name.as_str()).collect();
        for (_, n) in crate::pads::top_port_names(d, top) {
            if !padded.contains(n.as_str()) {
                port_no_pad.push(|| format!("port {n}"));
            }
        }
    }

    let kinds = KINDS
        .iter()
        .zip(bags)
        .map(|(code, b)| Findings {
            code: code.clone(),
            count: b.count,
            first: b.first,
        })
        .collect();
    Ok(Some(IoReport {
        cells: u64::try_from(cells.len()).unwrap_or(u64::MAX),
        kinds,
    }))
}

/// The ring cells of a design for a caller that needs the picture itself.
///
/// # Errors
/// The errors of [`collect`].
pub fn ring_of(d: &Design, libs: &LibSet, top: ModuleId) -> Result<Option<Ring>, Diagnostic> {
    let record = sc_pins::record_of(d);
    let Some(io) = record.and_then(|r| r.io.as_ref()) else {
        return Ok(None);
    };
    collect(
        d,
        libs,
        top,
        io,
        record.map_or(&[][..], |r| &r.made[..]),
        &[],
    )
    .map(Some)
}
