//! Building the graph from a [`GraphInput`].
//!
//! Arcs are made in source order, before any vertex is renumbered: the arcs of each cell in
//! cell order (and in `.sclib` order within a cell), then the connections of each net in net
//! order, to its sinks in ascending order. Arc IDs are those positions. Then loops are broken,
//! levels are counted and the vertices are renumbered by `(level, source pin ID)`, each level
//! range followed by its spare slots.

use std::collections::BTreeSet;

use sc_api::diag::Diagnostic;
use sc_db::Csr;
use sc_db::library::ArcKind as LibArcKind;
use sc_kernel::{Job, csr_from_pairs, exclusive_scan, sort_by_key};

use super::index_build::{GraphIndex, legacy_index};
use super::level::levelise;
use super::loops::break_loops;
use super::{ArcKind, ArcTable, Graph, NO_PIN, NONE, NetTable, Rows};
use crate::build::checkpoint;
use crate::codes::{FLOATING_NET, INVARIANT, PRESET_CLEAR_OFF};
use crate::delay::{ArcModel, PackedLib};
use crate::source::{CellModel, GraphInput, Names, SrcPin};
use crate::types::{ArcId, NetIdx};

/// The most nets a floating-net note names.
const NAMED: usize = 5;

/// The spare slots of a level of `len` vertices: `ceil(len * spare)`, none for an empty
/// level.
pub(crate) fn spare_slots(len: usize, spare: f64) -> usize {
    if len == 0 || spare <= 0.0 {
        return 0;
    }
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a level count and a fraction below 1; the product is small and not negative"
    )]
    let k = (len as f64 * spare).ceil() as usize;
    k
}

fn bad(msg: impl Into<String>) -> Diagnostic {
    Diagnostic::new(INVARIANT, msg)
}

fn to_u32(n: usize, what: &str) -> Result<u32, Diagnostic> {
    u32::try_from(n).map_err(|_| bad(format!("{what} do not fit 32 bits")))
}

/// How a library arc enters the graph.
enum Role {
    /// A cell arc that counts for levels.
    Delay,
    /// A cell arc that starts a path: clock to output.
    Launch,
    /// A timing check.
    Check,
    /// An arc kind that M1a does not time (`TIM0304`).
    Skip,
    /// An asynchronous preset or clear arc with `timing.preset_clear_arcs` off (`TIM0110`).
    Async,
}

fn role(kind: LibArcKind, latch: bool, preset_clear: bool) -> Role {
    match kind {
        LibArcKind::Combinational if latch => Role::Launch,
        LibArcKind::Clear | LibArcKind::Preset if !preset_clear => Role::Async,
        LibArcKind::Combinational
        | LibArcKind::Clear
        | LibArcKind::Preset
        | LibArcKind::ThreeStateEnable
        | LibArcKind::ThreeStateDisable => Role::Delay,
        LibArcKind::RisingEdge | LibArcKind::FallingEdge => Role::Launch,
        LibArcKind::SetupRising
        | LibArcKind::SetupFalling
        | LibArcKind::HoldRising
        | LibArcKind::HoldFalling => Role::Check,
        LibArcKind::RecoveryRising
        | LibArcKind::RecoveryFalling
        | LibArcKind::RemovalRising
        | LibArcKind::RemovalFalling
        | LibArcKind::NonSeqSetupRising
        | LibArcKind::NonSeqHoldRising
        | LibArcKind::MinPulseWidth => Role::Skip,
    }
}

impl Graph {
    /// Builds the graph of `input` with no spare slots and without the preset and clear arcs:
    /// [`Graph::build_with`] with a spare fraction of 0 and `preset_clear` false.
    ///
    /// # Errors
    /// As [`Graph::build_with`].
    pub fn build(
        input: &GraphInput,
        lib: &PackedLib,
        job: &Job,
        names: &dyn Names,
    ) -> Result<(Graph, Vec<Diagnostic>), Diagnostic> {
        Graph::build_with(input, lib, job, names, 0.0, false)
    }

    /// Builds the graph of `input`, each level range followed by `ceil(len * spare)` spare
    /// slots (`timing.level_spare`). The asynchronous preset and clear arcs are delay arcs when
    /// `preset_clear` is set (`timing.preset_clear_arcs`) and left out otherwise, with one
    /// folded `TIM0110`.
    ///
    /// The diagnostics are `TIM0103` for each loop that was broken and one folded `TIM0105`
    /// for nets with sinks and no driver. A cell arc whose pins are not both in the graph (a pin
    /// of the cell that is not connected) is left out. One charge of `job` per phase.
    ///
    /// # Errors
    /// `TIM0001` when the input breaks its contract: pins not in ascending ID order, a pin of a
    /// cell that does not exist, two pins of one cell with the same number, a net that names a
    /// pin the input does not have, or a library cell the packed library does not have.
    /// `KRN0002` or `KRN0003` from the job.
    #[allow(
        clippy::too_many_lines,
        reason = "one pass per table, in the order the tables depend on each other"
    )]
    pub fn build_with(
        input: &GraphInput,
        lib: &PackedLib,
        job: &Job,
        names: &dyn Names,
        spare: f64,
        preset_clear: bool,
    ) -> Result<(Graph, Vec<Diagnostic>), Diagnostic> {
        let n = input.pins.len();
        let mut diags = Vec::new();
        let GraphIndex {
            src,
            pos_of,
            cell_pairs,
        } = legacy_index(input, job)?;
        let max_id = pos_of.len();
        let pos = |p: SrcPin| -> Result<u32, Diagnostic> {
            pos_of
                .get(p.0 as usize)
                .copied()
                .filter(|&v| v != NONE)
                .ok_or_else(|| {
                    bad(format!(
                        "a net names source pin {}, which has no record",
                        p.0
                    ))
                })
        };

        checkpoint(Some(job), "graph.cell_csr.before")?;
        let mut cell_pins: Csr<(u16, u32)> = csr_from_pairs(input.cells.len(), &cell_pairs)?;
        drop(cell_pairs);
        checkpoint(Some(job), "graph.cell_csr.after")?;
        for c in 0..cell_pins.rows() {
            let (lo, hi) = (
                cell_pins.offsets[c] as usize,
                cell_pins.offsets[c + 1] as usize,
            );
            let row = &mut cell_pins.items[lo..hi];
            checkpoint(Some(job), "graph.cell_sort.before")?;
            row.sort_unstable_by_key(|&(k, _)| k);
            checkpoint(Some(job), "graph.cell_sort.after")?;
            for w in row.windows(2) {
                checkpoint(Some(job), "graph.cell_unique")?;
                if w[0].0 == w[1].0 {
                    return Err(bad(format!("cell {c} has two pins with the same number")));
                }
            }
        }
        let find = |c: usize, k: u16| -> Option<u32> {
            let row = cell_pins.row(c);
            row.binary_search_by_key(&k, |&(k, _)| k)
                .ok()
                .map(|i| row[i].1)
        };
        job.charge(n as u64)?;

        // Cell arcs.
        let mut arcs = ArcTable::default();
        let mut models: Vec<ArcModel> = Vec::new();
        // The preset and clear arcs left out: their count and the first one.
        let mut async_out: (usize, Option<(u32, u32)>) = (0, None);
        let push = |arcs: &mut ArcTable, f: u32, t: u32, kind: ArcKind, cut: bool| {
            arcs.from.push(f);
            arcs.to.push(t);
            arcs.kind.push(kind);
            arcs.disabled.push(false);
            arcs.cut.push(cut);
        };
        for (c, cell) in input.cells.iter().enumerate() {
            checkpoint(Some(job), "graph.cell")?;
            match &cell.model {
                CellModel::Lib(id) => {
                    let rec = lib.cells.get(id.raw() as usize).ok_or_else(|| {
                        bad(format!(
                            "cell {c} is library cell {}, which the packed library lacks",
                            id.raw()
                        ))
                    })?;
                    for a in rec.arcs.clone() {
                        checkpoint(Some(job), "graph.cell_arc")?;
                        let ar = &lib.arcs[a as usize];
                        let (Some(f), Some(t)) = (find(c, ar.from_pin), find(c, ar.to_pin)) else {
                            continue;
                        };
                        let m = to_u32(models.len(), "arc models")?;
                        match role(ar.kind, rec.latch, preset_clear) {
                            Role::Delay => push(&mut arcs, f, t, ArcKind::Cell(m), false),
                            Role::Launch => push(&mut arcs, f, t, ArcKind::Cell(m), true),
                            Role::Check => push(&mut arcs, f, t, ArcKind::Check(m), false),
                            Role::Skip => continue,
                            Role::Async => {
                                async_out.0 += 1;
                                async_out.1.get_or_insert((f, t));
                                continue;
                            }
                        }
                        models.push(ArcModel::Lib(a));
                    }
                }
                CellModel::Arcs(list) => {
                    for &(from, to, model) in list {
                        checkpoint(Some(job), "graph.model_arc")?;
                        let (Some(f), Some(t)) = (find(c, from), find(c, to)) else {
                            continue;
                        };
                        let m = to_u32(models.len(), "arc models")?;
                        push(&mut arcs, f, t, ArcKind::Cell(m), false);
                        models.push(model);
                    }
                }
            }
        }
        job.charge(arcs.len() as u64)?;
        if let (n, Some((f, t))) = async_out {
            diags.push(Diagnostic::new(
                PRESET_CLEAR_OFF,
                format!(
                    "{n} asynchronous preset and clear arcs are not timed because \
                     `timing.preset_clear_arcs` is false; first: `{}` to `{}`",
                    names.pin(input.pins[f as usize].id),
                    names.pin(input.pins[t as usize].id)
                ),
            ));
        }

        // Net arcs.
        let mut floating = Vec::new();
        let mut ties = vec![false; input.nets.len()];
        let mut vals = vec![false; input.nets.len()];
        for (i, net) in input.nets.iter().enumerate() {
            checkpoint(Some(job), "graph.net")?;
            let idx = NetIdx(to_u32(i, "nets")?);
            let Some(driver) = net.driver else {
                ties[i] = net.constant.is_some();
                vals[i] = net.constant == Some(true);
                // A net tied to a constant has a value, so its sinks are not startpoints
                // without one.
                if !net.sinks.is_empty() && net.constant.is_none() {
                    floating.push(i);
                }
                continue;
            };
            let f = pos(driver)?;
            // A constant net, or one a tie cell drives, has no arrival: its arcs are disabled
            // (the arc enable of scenario 0).
            let rec = &input.pins[f as usize];
            let tie = net.constant.is_some()
                || match (rec.cell, rec.lib_pin) {
                    (Some(c), Some(k)) => match &input.cells[c as usize].model {
                        CellModel::Lib(id) => lib.pin_tie(*id, k),
                        CellModel::Arcs(_) => false,
                    },
                    _ => false,
                };
            ties[i] = tie;
            vals[i] = match net.constant {
                Some(b) => b,
                None => match (rec.cell, rec.lib_pin) {
                    (Some(c), Some(k)) => match &input.cells[c as usize].model {
                        CellModel::Lib(id) => lib.pin_tie_value(*id, k) == Some(true),
                        CellModel::Arcs(_) => false,
                    },
                    _ => false,
                },
            };
            for &s in &net.sinks {
                checkpoint(Some(job), "graph.net_arc")?;
                push(&mut arcs, f, pos(s)?, ArcKind::Net(idx), false);
                if let Some(d) = arcs.disabled.last_mut() {
                    *d = tie;
                }
            }
        }
        to_u32(arcs.len(), "arcs")?;
        job.charge(input.nets.len() as u64)?;
        if !floating.is_empty() {
            let first: Vec<String> = floating
                .iter()
                .take(NAMED)
                .map(|&i| format!("`{}`", names.net(input.nets[i].name_id)))
                .collect();
            diags.push(Diagnostic::new(
                FLOATING_NET,
                format!(
                    "{} nets have sinks and no driver, for example {}; their sinks are \
                     unconstrained startpoints",
                    floating.len(),
                    first.join(", ")
                ),
            ));
        }

        // Loops, then levels, then the order of the vertices.
        let broken = break_loops(n, &mut arcs, &src, names, job)?;
        let loops = !broken.is_empty();
        diags.extend(broken);
        let level = levelise(n, &arcs, job)?;
        let mut order: Vec<u32> = (0..to_u32(n, "pins")?).collect();
        checkpoint(Some(job), "graph.order.before")?;
        // The sort is stable and `order` starts in source order, so ties keep the source order.
        sort_by_key(&mut order, |&p| level[p as usize]);
        checkpoint(Some(job), "graph.order.after")?;
        let mut levels = 0;
        for &l in &level {
            checkpoint(Some(job), "graph.level_count")?;
            levels = levels.max(l as usize + 1);
        }
        let mut count = vec![0_usize; levels];
        for &l in &level {
            checkpoint(Some(job), "graph.level_size")?;
            count[l as usize] += 1;
        }
        // Each range holds its vertices and then its spare slots.
        let mut level_start = vec![0_u32; levels + 1];
        let mut free = Vec::with_capacity(levels);
        for l in 0..levels {
            checkpoint(Some(job), "graph.level_start")?;
            let slots = count[l] + spare_slots(count[l], spare);
            let start = level_start[l];
            level_start[l + 1] = to_u32(start as usize + slots, "vertices")?;
            free.push(
                (start + to_u32(count[l], "pins")?..level_start[l + 1]).collect::<BTreeSet<u32>>(),
            );
        }
        let total = level_start[levels] as usize;
        let mut vertex_of = vec![NONE; n];
        let mut next = level_start.clone();
        for &p in &order {
            checkpoint(Some(job), "graph.remap")?;
            let l = level[p as usize] as usize;
            vertex_of[p as usize] = next[l];
            next[l] += 1;
        }

        // Renumber the arcs' vertices and make fan-in and fan-out.
        for v in &mut arcs.from {
            checkpoint(Some(job), "graph.remap_from")?;
            *v = vertex_of[*v as usize];
        }
        for v in &mut arcs.to {
            checkpoint(Some(job), "graph.remap_to")?;
            *v = vertex_of[*v as usize];
        }
        // A counting sort of the arcs by their end: items stay in arc order within a row,
        // with no pair list and no sorted copy.
        let by_end = |ends: &[u32]| -> Result<Csr<ArcId>, Diagnostic> {
            let mut counts = vec![0_u32; total];
            for &v in ends {
                checkpoint(Some(job), "graph.end_pair")?;
                let c = counts.get_mut(v as usize).ok_or_else(|| {
                    Diagnostic::new(INVARIANT, format!("arc end {v} past {total} vertices"))
                })?;
                *c += 1;
            }
            checkpoint(Some(job), "graph.end_csr.before")?;
            let offsets = exclusive_scan(&counts)
                .ok_or_else(|| Diagnostic::new(INVARIANT, "arcs do not fit 32 bits"))?;
            drop(counts);
            let mut next: Vec<u32> = offsets[..total].to_vec();
            let mut items = vec![ArcId(0); ends.len()];
            for (a, &v) in ends.iter().enumerate() {
                let at = &mut next[v as usize];
                items[*at as usize] = ArcId(u32::try_from(a).unwrap_or(u32::MAX));
                *at += 1;
            }
            checkpoint(Some(job), "graph.end_csr.after")?;
            Ok(Csr { offsets, items })
        };
        let fanin = by_end(&arcs.to)?;
        let fanout = by_end(&arcs.from)?;

        // Nets.
        let mut sink_pairs: Vec<(u32, u32)> = Vec::new();
        let mut driver = Vec::with_capacity(input.nets.len());
        for (i, net) in input.nets.iter().enumerate() {
            checkpoint(Some(job), "graph.net_remap")?;
            driver.push(match net.driver {
                Some(d) => vertex_of[pos(d)? as usize],
                None => NONE,
            });
            for &s in &net.sinks {
                checkpoint(Some(job), "graph.sink_pair")?;
                sink_pairs.push((to_u32(i, "nets")?, vertex_of[pos(s)? as usize]));
            }
        }
        checkpoint(Some(job), "graph.sink_sort.before")?;
        sort_by_key(&mut sink_pairs, |&p| p);
        checkpoint(Some(job), "graph.sink_sort.after")?;
        checkpoint(Some(job), "graph.sink_csr.before")?;
        let sinks = csr_from_pairs(input.nets.len(), &sink_pairs)?;
        drop(sink_pairs);
        checkpoint(Some(job), "graph.sink_csr.after")?;
        let mut name_id = Vec::with_capacity(input.nets.len());
        for net in &input.nets {
            checkpoint(Some(job), "graph.net_name")?;
            name_id.push(net.name_id);
        }
        let nets = NetTable {
            name_id,
            driver,
            sinks: Rows::new(sinks),
            tie: ties,
            val: vals,
        };

        let mut vertex_src = vec![NO_PIN; total];
        let mut vlevel = vec![NONE; total];
        let mut src_vertex = vec![NONE; max_id];
        for (p, &v) in vertex_of.iter().enumerate() {
            checkpoint(Some(job), "graph.source_vertex")?;
            vertex_src[v as usize] = src[p];
            vlevel[v as usize] = level[p];
            src_vertex[src[p].0 as usize] = v;
        }
        job.charge(n as u64)?;
        Ok((
            Graph {
                level_start,
                vlevel,
                overflow: vec![BTreeSet::new(); levels],
                free,
                loops,
                edited: false,
                fanin: Rows::new(fanin),
                fanout: Rows::new(fanout),
                arcs,
                models,
                vertex_src,
                src_vertex,
                nets,
                sink_const: Vec::new(),
                derived: false,
                const_pins: Vec::new(),
                prop_off: Vec::new(),
            },
            diags,
        ))
    }
}
