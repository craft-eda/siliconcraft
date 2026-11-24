//! The drive of the clock gates of `cts.build`: with the new buffers at their planned points,
//! a gate whose output stage breaks the slew limit takes the smallest cell of its sizes that
//! keeps it. The build then places the gates that changed with its buffers.
//!
//! A clock gate drives the root of the tree below it, the loads of its output net at their
//! places.
//! The rule is the one the builder applies to its own buffers: the first cell, smallest first,
//! whose stage keeps the slew and capacitance limits \[@tellez97\], among the cells that can
//! stand for the gate (`sc_buffer::Sizes`: the same pins, functions and sequential behaviour).
//! The stage is the timer's estimate of the gate driving its loads at their places, the
//! pins lumped with the clock wire of a star from the gate to each load. The gates are judged
//! in parallel, one task per gate, and resized in tree order in the transaction of the build.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use sc_api::diag::Diagnostic;
use sc_core::geom::Point;
use sc_core::id::{InstId, LibCellId, NetId};
use sc_ctree::Obj;
use sc_cts::NodeKind;
use sc_cts::codes::{GATES_DRIVE_TREE, GATES_OVER_SLEW, GATES_SIZED};
use sc_cts::dme::NONE;
use sc_db::{LibSet, MasterRef, Txn};
use sc_opt::ResizePlan;
use sc_timing::stage::StageSink;

use super::cmd::Edit;

/// One gate to judge: the instance, its cell and output pin, and the stage it drives.
struct Gate {
    inst: InstId,
    cell: LibCellId,
    /// The cell the build chose for the gate to drive its tree with no root buffer, else its
    /// own.
    start: LibCellId,
    out_pin: u16,
    at: Point,
    loads: Vec<StageSink>,
}

/// What a gate gets: its cell (the same when it keeps the limits), the worst slew of the
/// stage with it, and whether that keeps the limit.
struct Choice {
    to: LibCellId,
    slew_ps: f64,
    fits: bool,
}

/// The cells that can stand for the clock gate `cell` with a larger area, in (area, ID) order:
/// the same pins with the same names, directions and functions and the same sequential
/// behaviour, a Liberty model and an area, and no `dont_use` or special purpose. The output of
/// a clock gate has no Liberty function (the cell's state table gives it), so the sizes of the
/// optimiser (`sc_buffer::Sizes`, which needs one) do not hold it. One pass over the cells of
/// the library set.
pub(super) fn larger(libs: &LibSet, cell: LibCellId) -> Vec<LibCellId> {
    let old = libs.master(cell);
    let Some(area) = old.area_um2 else {
        return Vec::new();
    };
    let mut out: Vec<(f64, LibCellId)> = (0..libs.cell_count())
        .map(LibCellId::new)
        .filter_map(|id| {
            let m = libs.master(id);
            let a = m.area_um2.filter(|a| a.is_finite() && *a > area)?;
            (sc_buffer::sizes::compatible(old, m)
                && m.has_liberty
                && !m.dont_use
                && m.special.is_empty())
            .then_some((a, id))
        })
        .collect();
    out.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    out.into_iter().map(|x| x.1).collect()
}

/// The gates of the built trees whose output stage breaks the slew limit get a stronger cell
/// (see the module). `bufs` holds per new buffer its tree, its node, its instance, its output
/// net and its cell index. Returns the gates that took another cell, in tree order.
///
/// # Errors
/// The errors of the stage estimate and of the edit.
#[allow(
    clippy::too_many_lines,
    clippy::many_single_char_names,
    reason = "the loads, the choice and the edit of one step; short names of the transaction and its design"
)]
pub(super) fn size(
    env: &mut sc_kernel::Env,
    t: &mut Txn<'_>,
    libs: &LibSet,
    e: &Edit<'_>,
    bufs: &[(usize, usize, InstId, NetId, usize)],
) -> Result<Vec<InstId>, Diagnostic> {
    let d = t.design();
    let by_node: BTreeMap<(usize, usize), (InstId, usize)> = bufs
        .iter()
        .map(|&(k, i, inst, _, c)| ((k, i), (inst, c)))
        .collect();
    let place = |inst: InstId, cell: LibCellId, pin: usize| -> Option<Point> {
        sc_timing::stage::pin_at(
            libs.master(cell),
            pin,
            Point {
                x: *d.insts.x.get(inst.raw()),
                y: *d.insts.y.get(inst.raw()),
            },
            *d.insts.orient.get(inst.raw()),
        )
    };
    let trees = e.a.record.trees();
    let mut gates = Vec::new();
    for (k, m) in e.made.iter().enumerate() {
        let src = &trees[m.tree];
        if src.meta().parent_gate.is_none() {
            continue;
        }
        let Obj::Pin(out) = src.root() else { continue };
        let Some((master, ix, inst)) = super::build::master_pin(d, out) else {
            continue;
        };
        let MasterRef::LibCell(cell) = d.insts.master.get(inst.raw()).to_owned() else {
            continue;
        };
        if e.marks.inst(inst) || master.seq.is_none() {
            continue;
        }
        let Some(at) = place(inst, cell, ix) else {
            continue;
        };
        // The loads of the root stage: the buffers and sinks below the root, through Steiner
        // points.
        let nodes = &m.built.nodes;
        let mut loads = Vec::new();
        let mut wire = 0.0;
        for (i, v) in nodes.iter().enumerate().skip(1) {
            let mut p = v.parent;
            while p != 0 && p != NONE && matches!(nodes[p as usize].kind, NodeKind::Steiner) {
                p = nodes[p as usize].parent;
            }
            if p != 0 {
                continue;
            }
            let (pt, cap) = match v.kind {
                NodeKind::Buffer(_) => {
                    let Some(&(b, c)) = by_node.get(&(k, i)) else {
                        continue;
                    };
                    let bm = libs.master(e.cells.ids[c]);
                    let Some(rep) = bm.repeater() else { continue };
                    let Some(pt) = place(b, e.cells.ids[c], usize::from(rep.input)) else {
                        continue;
                    };
                    (pt, e.cells.model.cells[c].in_cap_ff)
                }
                NodeKind::Sink(s) => {
                    let Some(s) = m.sinks.get(s as usize) else {
                        continue;
                    };
                    (s.at, s.cap_ff)
                }
                _ => continue,
            };
            wire += e.cells.model.wire.cap(sc_cts::geom::manhattan(at, pt));
            loads.push(StageSink {
                at: pt,
                cap_ff: cap,
                pin: None,
            });
        }
        if loads.is_empty() {
            continue;
        }
        loads.push(StageSink {
            at,
            cap_ff: wire,
            pin: None,
        });
        gates.push(Gate {
            inst,
            cell,
            start: m.gate_cell.unwrap_or(cell),
            out_pin: u16::try_from(ix).unwrap_or(u16::MAX),
            at,
            loads,
        });
    }
    if gates.is_empty() {
        return Ok(Vec::new());
    }
    let mut by_cell: BTreeMap<LibCellId, Vec<LibCellId>> = BTreeMap::new();
    for g in &gates {
        by_cell
            .entry(g.start)
            .or_insert_with(|| larger(libs, g.start));
    }
    let limit = e.lim.share * e.lim.max_slew_ps;
    let chosen = sc_kernel::try_map(&gates, |_, g| {
        let est = |c: LibCellId| {
            e.timer
                .driver_stage_estimate(sc_timing::Scenario(0), c, g.out_pin, g.at, &g.loads, true)
                .map(|s| s.worst_slew_ps)
        };
        let s0 = est(g.start)?;
        if s0 <= limit {
            return Ok(Choice {
                to: g.start,
                slew_ps: s0,
                fits: true,
            });
        }
        // The first cell that keeps the limit; when none does, the one with the least slew
        // (the gate keeps its cell unless another gives less).
        let mut best = Choice {
            to: g.start,
            slew_ps: s0,
            fits: false,
        };
        for &c in by_cell.get(&g.start).into_iter().flatten() {
            let s = est(c)?;
            if s <= limit {
                return Ok(Choice {
                    to: c,
                    slew_ps: s,
                    fits: true,
                });
            }
            if s < best.slew_ps {
                best = Choice {
                    to: c,
                    slew_ps: s,
                    fits: false,
                };
            }
        }
        Ok(best)
    })?;
    let mut resizes = Vec::new();
    let (mut sized, mut over, mut drive) = (String::new(), String::new(), String::new());
    let (mut n_sized, mut n_over, mut n_drive) = (0u64, 0u64, 0u64);
    for (g, c) in gates.iter().zip(&chosen) {
        if c.to != g.cell {
            resizes.push(ResizePlan {
                inst: g.inst,
                from: g.cell,
                to: c.to,
            });
        }
        if c.to == g.start && g.start != g.cell {
            n_drive += 1;
            if n_drive <= 3 {
                let _ = write!(
                    drive,
                    "{}`{}` from `{}` to `{}` ({:.0} ps)",
                    if n_drive > 1 { ", " } else { "" },
                    t.name(*d.insts.name.get(g.inst.raw())),
                    libs.master(g.cell).name,
                    libs.master(c.to).name,
                    c.slew_ps
                );
            }
        }
        if c.to != g.start {
            n_sized += 1;
            if n_sized <= 3 {
                let _ = write!(
                    sized,
                    "{}`{}` from `{}` to `{}` ({:.0} ps)",
                    if n_sized > 1 { ", " } else { "" },
                    t.name(*d.insts.name.get(g.inst.raw())),
                    libs.master(g.cell).name,
                    libs.master(c.to).name,
                    c.slew_ps
                );
            }
        }
        if !c.fits {
            n_over += 1;
            if n_over <= 3 {
                let _ = write!(
                    over,
                    "{}`{}` as `{}` ({:.0} ps)",
                    if n_over > 1 { ", " } else { "" },
                    t.name(*d.insts.name.get(g.inst.raw())),
                    libs.master(c.to).name,
                    c.slew_ps
                );
            }
        }
    }
    if n_drive > 0 {
        env.emit(Diagnostic::new(
            GATES_DRIVE_TREE,
            format!(
                "{n_drive} clock gates take a stronger cell to drive the tree below them with no root buffer; first: {drive}"
            ),
        ));
    }
    if n_sized > 0 {
        env.emit(Diagnostic::new(
            GATES_SIZED,
            format!(
                "{n_sized} clock gates take a stronger cell so that their output stage keeps {limit:.0} ps of slew; first: {sized}"
            ),
        ));
    }
    if n_over > 0 {
        env.emit(Diagnostic::new(
            GATES_OVER_SLEW,
            format!(
                "{n_over} clock gates break {limit:.0} ps of slew at their output with the strongest cell that can stand for them; first: {over}"
            ),
        ));
    }
    if !resizes.is_empty() {
        let top = d.top.ok_or_else(|| {
            Diagnostic::new(sc_ctree::codes::NOT_FLAT, "the design has no top module")
        })?;
        let mut names = sc_opt::Names::scan(d, &[top]);
        sc_opt::apply(
            t,
            libs,
            &mut names,
            &[],
            &resizes,
            sc_db::InstOrigin::Netlist,
            &e.marks,
        )?;
    }
    Ok(resizes.iter().map(|r| r.inst).collect())
}
