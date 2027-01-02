//! Building the graph from a [`GraphInput`].
//!
//! Arcs are made in source order, before any vertex is renumbered: the arcs of each cell in
//! cell order (and in `.sclib` order within a cell), then the connections of each net in net
//! order, to its sinks in ascending order. Arc IDs are those positions. Then loops are broken,
//! levels are counted and the vertices are renumbered by `(level, source pin ID)`, each level
//! range followed by its spare slots.
//!
//! Every table is made in parallel: the length of each row, a prefix sum for the IDs, then each
//! row written into its own slice, cut by cost (`craft_kernel::cost_ranges`). Errors are found
//! with a filter that keeps order and raised from the lowest index, phase by phase. Memory is
//! bounded by the tables themselves plus a temporary row table of 16 bytes per arc and the
//! merge buffer of the sorts, whatever the thread count. Serial: the cut points, the level
//! table (one step per level), and the notes, which are few.

use std::collections::BTreeSet;

use craft_api::diag::Diagnostic;
use craft_db::Csr;
use craft_db::library::ArcKind as LibArcKind;
use craft_kernel::{
    Job, Levels, compact, cost_ranges, csr_by_rows, csr_from_pairs, exclusive_scan, fill_rows,
    for_ranges_mut, map_range, row_offsets, scatter, sort_by_key,
};

use super::bidir::{self, DRIVE_PIN, Shadow, ShadowNames, ShadowVertex};
use super::index_build::{GraphIndex, parallel_index};
use super::loops::levels_and_loops;
use super::{ArcKind, ArcTable, Graph, NO_PIN, NONE, NetTable, Rows};
use crate::build::checkpoint;
use crate::codes::{BIDIRECT_SPLIT, FLOATING_NET, INVARIANT, PRESET_CLEAR_OFF};
use crate::delay::{ArcModel, PackedLib};
use crate::source::{CellModel, GraphInput, Names, SrcCell, SrcNet, SrcPin, SrcPinRec};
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

/// Whether `net` is a constant, and its value. The one rule of the tie flag: a net tied to 0 or
/// 1 is one, and so is a net that a tie cell drives (`driver` is the record of the pin that
/// drives it, `None` for a net with no driver). The graph ([`NetTable::tie`]) and the lookup of
/// the constraints ([`crate::cons::LookupNets`] over a [`GraphInput`]) both call it.
pub(crate) fn net_tie(
    net: &SrcNet,
    driver: Option<&SrcPinRec>,
    cells: &[SrcCell],
    lib: &PackedLib,
) -> (bool, bool) {
    let cell_pin = driver.and_then(|rec| match (rec.cell, rec.lib_pin) {
        (Some(c), Some(k)) => match &cells[c as usize].model {
            CellModel::Lib(id) => Some((*id, k & !DRIVE_PIN)),
            CellModel::Arcs(_) => None,
        },
        _ => None,
    });
    // A constant net, or one a tie cell drives, has no arrival: its arcs are disabled
    // (the arc enable of scenario 0).
    let tie = net.constant.is_some() || cell_pin.is_some_and(|(id, k)| lib.pin_tie(id, k));
    let val = match net.constant {
        Some(b) => b,
        None => cell_pin.is_some_and(|(id, k)| lib.pin_tie_value(id, k) == Some(true)),
    };
    (tie, val)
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
    /// An arc kind that the timer does not time (`TIM0304`).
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
        | LibArcKind::HoldFalling
        | LibArcKind::RecoveryRising
        | LibArcKind::RecoveryFalling
        | LibArcKind::RemovalRising
        | LibArcKind::RemovalFalling => Role::Check,
        LibArcKind::NonSeqSetupRising
        | LibArcKind::NonSeqHoldRising
        | LibArcKind::MinPulseWidth => Role::Skip,
    }
}

impl Graph {
    /// Builds the graph of `input` with no spare slots, without the preset and clear arcs and
    /// with one vertex for each bidirectional pin: [`Graph::build_with`] with a spare fraction
    /// of 0, `preset_clear` false and `bidirect_inst_paths` true.
    ///
    /// # Errors
    /// As [`Graph::build_with`].
    pub fn build(
        input: &GraphInput,
        lib: &PackedLib,
        job: &Job,
        names: &dyn Names,
    ) -> Result<(Graph, Vec<Diagnostic>), Diagnostic> {
        Graph::build_with(input, lib, job, names, 0.0, false, true)
    }

    /// Builds the graph of `input`, each level range followed by `ceil(len * spare)` spare
    /// slots (`timing.level_spare`). The asynchronous preset and clear arcs are delay arcs when
    /// `preset_clear` is set (`timing.preset_clear_arcs`) and left out otherwise, with one
    /// folded `TIM0110`.
    ///
    /// With `bidirect_inst_paths` off, the bidirectional pins of pads are split (see `bidir`,
    /// `TIM0114`); with it on a pin is one vertex.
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
        bidirect_inst_paths: bool,
    ) -> Result<(Graph, Vec<Diagnostic>), Diagnostic> {
        let expanded = if bidirect_inst_paths {
            None
        } else {
            bidir::expand(input, lib)
        };
        let (input, shadows, split_nets): (&GraphInput, &[Shadow], &[(u32, u32)]) = match &expanded
        {
            Some((i, s, n)) => (i, s, n),
            None => (input, &[], &[]),
        };
        let shadow_names;
        let names: &dyn Names = if shadows.is_empty() {
            names
        } else {
            shadow_names = ShadowNames {
                inner: names,
                shadows,
            };
            &shadow_names
        };
        let n = input.pins.len();
        let mut diags = Vec::new();
        let GraphIndex {
            src,
            pos_of,
            cell_pairs,
        } = parallel_index(input, job)?;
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

        // The pins of each cell, sorted by their number, per cell in parallel.
        checkpoint(Some(job), "graph.cell_csr.before")?;
        let mut cell_pins: Csr<(u16, u32)> = csr_from_pairs(input.cells.len(), &cell_pairs)?;
        drop(cell_pairs);
        checkpoint(Some(job), "graph.cell_csr.after")?;
        {
            let Csr { offsets, items } = &mut cell_pins;
            let cuts = cost_ranges(offsets);
            let mut bounds: Vec<usize> = cuts.iter().map(|r| offsets[r.start] as usize).collect();
            bounds.push(items.len());
            for_ranges_mut(items, &bounds, |k, slice| {
                let base = offsets[cuts[k].start] as usize;
                for c in cuts[k].clone() {
                    let (lo, hi) = (offsets[c] as usize - base, offsets[c + 1] as usize - base);
                    slice[lo..hi].sort_unstable_by_key(|&(k, _)| k);
                }
            });
        }
        checkpoint(Some(job), "graph.cell_sort.after")?;
        if let Some(&c) = compact(cell_pins.rows(), |c| {
            cell_pins.row(c).windows(2).any(|w| w[0].0 == w[1].0)
        })
        .first()
        {
            return Err(bad(format!("cell {c} has two pins with the same number")));
        }
        let find = |c: usize, k: u16| -> Option<u32> {
            let row = cell_pins.row(c);
            row.binary_search_by_key(&k, |&(k, _)| k)
                .ok()
                .map(|i| row[i].1)
        };
        // The pin that an arc ends at: the driver side of a split pin when the cell has one.
        let find_to =
            |c: usize, k: u16| -> Option<u32> { find(c, k | DRIVE_PIN).or_else(|| find(c, k)) };
        job.charge(n as u64)?;

        // A cell library lacks is an error, at the lowest cell.
        if let Some(&c) = compact(input.cells.len(), |c| {
            matches!(&input.cells[c].model, CellModel::Lib(id) if lib.cells.get(id.raw() as usize).is_none())
        })
        .first()
        {
            let CellModel::Lib(id) = &input.cells[c as usize].model else {
                unreachable!("a cell the library lacks is a library cell");
            };
            return Err(bad(format!(
                "cell {c} is library cell {}, which the packed library lacks",
                id.raw()
            )));
        }
        // The arcs of a cell, in `.sclib` order; `Async` arcs are counted, not made.
        let cell_arcs =
            |c: usize, visit: &mut dyn FnMut(u32, u32, RowRole, u32)| match &input.cells[c].model {
                CellModel::Lib(id) => {
                    let rec = &lib.cells[id.raw() as usize];
                    for a in rec.arcs.clone() {
                        let ar = &lib.arcs[a as usize];
                        let (Some(f), Some(t)) = (find(c, ar.from_pin), find_to(c, ar.to_pin))
                        else {
                            continue;
                        };
                        match role(ar.kind, rec.latch, preset_clear) {
                            Role::Delay => visit(f, t, RowRole::Delay, a),
                            Role::Launch => visit(f, t, RowRole::Launch, a),
                            Role::Check => visit(f, t, RowRole::Check, a),
                            Role::Skip => {}
                            Role::Async => visit(f, t, RowRole::Async, a),
                        }
                    }
                }
                CellModel::Arcs(list) => {
                    for (k, &(from, to, _)) in list.iter().enumerate() {
                        if let (Some(f), Some(t)) = (find(c, from), find_to(c, to)) {
                            visit(f, t, RowRole::Delay, u32::try_from(k).unwrap_or(NONE));
                        }
                    }
                }
            };
        // How many arcs each cell makes and leaves out.
        let cell_counts: Vec<(u32, u32)> = map_range(input.cells.len(), |c| {
            let (mut made, mut left) = (0_u32, 0_u32);
            cell_arcs(c, &mut |_, _, r, _| {
                if matches!(r, RowRole::Async) {
                    left += 1;
                } else {
                    made += 1;
                }
            });
            (made, left)
        });
        let left = exclusive_scan(&map_range(cell_counts.len(), |c| cell_counts[c].1))
            .ok_or_else(|| bad("arc models do not fit 32 bits"))?;
        // Every arc of a net is one row of the net; a net without a driver has none.
        let cells = input.cells.len();
        let net_of = |r: usize| &input.nets[r - cells];
        let offsets = row_offsets(cells + input.nets.len(), |r| {
            if r < cells {
                cell_counts[r].0
            } else if net_of(r).driver.is_some() {
                u32::try_from(net_of(r).sinks.len()).unwrap_or(NONE)
            } else {
                0
            }
        })
        .ok_or_else(|| {
            let made = cell_counts.iter().map(|c| u64::from(c.0)).sum::<u64>();
            bad(if u32::try_from(made).is_err() {
                "arc models do not fit 32 bits"
            } else {
                "arcs do not fit 32 bits"
            })
        })?;
        let cell_total = offsets[cells] as usize;
        job.charge(cell_total as u64)?;
        if let Some(c) = (left.last().is_some_and(|&t| t > 0))
            .then(|| left.partition_point(|&s| s == 0).saturating_sub(1))
        {
            let mut first = None;
            cell_arcs(c, &mut |f, t, r, _| {
                if matches!(r, RowRole::Async) && first.is_none() {
                    first = Some((f, t));
                }
            });
            if let Some((f, t)) = first {
                diags.push(Diagnostic::new(
                    PRESET_CLEAR_OFF,
                    format!(
                        "{} asynchronous preset and clear arcs are not timed because \
                         `timing.preset_clear_arcs` is false; first: `{}` to `{}`",
                        left.last().copied().unwrap_or(0),
                        names.pin(input.pins[f as usize].id),
                        names.pin(input.pins[t as usize].id)
                    ),
                ));
            }
        }

        // A driver or a sink of a net with a driver that has no record, at the lowest net: here
        // for a net with a driver, and for one without a driver when the sinks are mapped below.
        let net_pins_ok = |net: &crate::source::SrcNet| {
            net.driver.is_none_or(|d| pos(d).is_ok()) && net.sinks.iter().all(|&s| pos(s).is_ok())
        };
        let first_bad_net = |only_driven: bool| -> Option<usize> {
            compact(input.nets.len(), |i| {
                let net = &input.nets[i];
                (!only_driven || net.driver.is_some()) && !net_pins_ok(net)
            })
            .first()
            .map(|&i| i as usize)
        };
        if let Some(i) = first_bad_net(true) {
            let net = &input.nets[i];
            if let Some(d) = net.driver {
                pos(d)?;
            }
            for &s in &net.sinks {
                pos(s)?;
            }
        }
        // What each net is: constant and value, from its driver when it has one.
        let tie_val: Vec<(bool, bool)> = map_range(input.nets.len(), |i| {
            let net = &input.nets[i];
            let driver = net
                .driver
                .map(|d| &input.pins[pos_of[d.0 as usize] as usize]);
            net_tie(net, driver, &input.cells, lib)
        });
        // A net tied to a constant has a value, so its sinks are not startpoints without one.
        let floating = compact(input.nets.len(), |i| {
            let net = &input.nets[i];
            net.driver.is_none() && !net.sinks.is_empty() && net.constant.is_none()
        });
        // Arc IDs are positions: the rows of the cells, then the rows of the nets, each written
        // into its own slice. Each row costs its arcs.
        let rows = fill_rows(
            &offsets,
            ArcRow {
                from: 0,
                to: 0,
                src: 0,
                role: RowRole::Delay,
            },
            |r, out| {
                if r < cells {
                    let mut k = 0;
                    cell_arcs(r, &mut |f, t, role, src| {
                        if !matches!(role, RowRole::Async) {
                            out[k] = ArcRow {
                                from: f,
                                to: t,
                                src,
                                role,
                            };
                            k += 1;
                        }
                    });
                } else {
                    let net = net_of(r);
                    let f = net.driver.map_or(NONE, |d| pos_of[d.0 as usize]);
                    for (slot, &s) in out.iter_mut().zip(&net.sinks) {
                        *slot = ArcRow {
                            from: f,
                            to: pos_of[s.0 as usize],
                            src: 0,
                            role: RowRole::Net,
                        };
                    }
                }
            },
        );
        let total = rows.len();
        // The arcs of a row are told by its offset: the cell or net they belong to.
        let kinds = fill_rows(&offsets, ArcKind::Net(NetIdx(0)), |r, out| {
            let base = offsets[r];
            for (k, slot) in out.iter_mut().enumerate() {
                let a = base + u32::try_from(k).unwrap_or(NONE);
                *slot = match rows[a as usize].role {
                    RowRole::Check => ArcKind::Check(a),
                    RowRole::Net => ArcKind::Net(NetIdx(u32::try_from(r - cells).unwrap_or(NONE))),
                    RowRole::Delay | RowRole::Launch | RowRole::Async => ArcKind::Cell(a),
                };
            }
        });
        let disabled = fill_rows(&offsets, false, |r, out| {
            if r >= cells {
                out.fill(tie_val[r - cells].0);
            }
        });
        let mut arcs = ArcTable {
            from: map_range(total, |a| rows[a].from),
            to: map_range(total, |a| rows[a].to),
            kind: kinds,
            disabled,
            cut: map_range(total, |a| matches!(rows[a].role, RowRole::Launch)),
        };
        // The model of a cell arc: the model position is the arc ID.
        let models: Vec<ArcModel> = fill_rows(&offsets[..=cells], ArcModel::Lib(0), |c, out| {
            let base = offsets[c] as usize;
            for (k, slot) in out.iter_mut().enumerate() {
                let src = rows[base + k].src;
                *slot = match &input.cells[c].model {
                    CellModel::Lib(_) => ArcModel::Lib(src),
                    CellModel::Arcs(list) => list[src as usize].2,
                };
            }
        });
        drop(rows);
        job.charge(input.nets.len() as u64)?;
        if !floating.is_empty() {
            let first: Vec<String> = floating
                .iter()
                .take(NAMED)
                .map(|&i| format!("`{}`", names.net(input.nets[i as usize].name_id)))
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
        let (levels_out, broken) = levels_and_loops(n, &mut arcs, &src, names, job)?;
        let Levels { level, waves } = levels_out;
        let loops = !broken.is_empty();
        diags.extend(broken);
        let mut order: Vec<u32> = map_range(n, |p| u32::try_from(p).unwrap_or(NONE));
        if !shadows.is_empty() {
            // Within a level a vertex that stands for a split pin follows the vertex of the
            // pin: the order of `Graph::key` (the pin that is split, then its role). The pins
            // that a split added have the last positions, in the order of `shadows`.
            let base = n - shadows.len();
            let rank = |p: u32| -> u64 {
                match (p as usize).checked_sub(base).and_then(|k| shadows.get(k)) {
                    Some(s) => 2 * u64::from(pos_of[s.real.0 as usize]) + 1,
                    None => 2 * u64::from(p),
                }
            };
            sort_by_key(&mut order, |&p| rank(p));
        }
        checkpoint(Some(job), "graph.order.before")?;
        // The sort is stable and `order` starts in source order, so ties keep the source order.
        sort_by_key(&mut order, |&p| level[p as usize]);
        checkpoint(Some(job), "graph.order.after")?;
        // A wave is a level. Each range holds its vertices and then its spare slots.
        let levels = waves.len();
        let mut level_start = vec![0_u32; levels + 1];
        // The position in `order` of the first vertex of each level.
        let mut order_start = vec![0_u32; levels + 1];
        for l in 0..levels {
            checkpoint(Some(job), "graph.level_start")?;
            let count = waves[l] as usize;
            let slots = count + spare_slots(count, spare);
            level_start[l + 1] = to_u32(level_start[l] as usize + slots, "vertices")?;
            order_start[l + 1] = order_start[l] + waves[l];
        }
        let free: Vec<BTreeSet<u32>> = map_range(levels, |l| {
            (level_start[l] + waves[l]..level_start[l + 1]).collect::<BTreeSet<u32>>()
        });
        let total_v = level_start[levels] as usize;
        let vertex_of = scatter(n, NONE, n, |k| {
            let p = order[k];
            let l = level[p as usize] as usize;
            let k = u32::try_from(k).unwrap_or(NONE);
            Some((p, level_start[l] + (k - order_start[l])))
        });
        drop(order);

        // Renumber the arcs' vertices and make fan-in and fan-out.
        checkpoint(Some(job), "graph.remap")?;
        arcs.from = map_range(total, |a| vertex_of[arcs.from[a] as usize]);
        arcs.to = map_range(total, |a| vertex_of[arcs.to[a] as usize]);
        // Items stay in arc order within a row.
        let by_end = |ends: &[u32]| -> Result<Csr<ArcId>, Diagnostic> {
            checkpoint(Some(job), "graph.end_csr.before")?;
            let pairs = map_range(ends.len(), |a| {
                (ends[a], ArcId(u32::try_from(a).unwrap_or(NONE)))
            });
            let csr = csr_from_pairs(total_v, &pairs)?;
            checkpoint(Some(job), "graph.end_csr.after")?;
            Ok(csr)
        };
        let fanin = by_end(&arcs.to)?;
        let fanout = by_end(&arcs.from)?;

        // Nets. A sink of a net without a driver is checked here.
        if let Some(i) = first_bad_net(false) {
            for &s in &input.nets[i].sinks {
                pos(s)?;
            }
        }
        let driver = map_range(input.nets.len(), |i| {
            input.nets[i]
                .driver
                .map_or(NONE, |d| vertex_of[pos_of[d.0 as usize] as usize])
        });
        // The sinks of each net in ascending vertex order, each sorted in its own task.
        checkpoint(Some(job), "graph.sink_sort.before")?;
        let sinks = csr_by_rows(
            input.nets.len(),
            0_u32,
            |i| u32::try_from(input.nets[i].sinks.len()).unwrap_or(NONE),
            |i, row| {
                for (slot, &s) in row.iter_mut().zip(&input.nets[i].sinks) {
                    *slot = vertex_of[pos_of[s.0 as usize] as usize];
                }
                row.sort_unstable();
            },
        )
        .ok_or_else(|| bad("sinks do not fit 32 bits"))?;
        checkpoint(Some(job), "graph.sink_sort.after")?;
        let nets = NetTable {
            name_id: map_range(input.nets.len(), |i| input.nets[i].name_id),
            driver,
            sinks: Rows::new(sinks),
            tie: map_range(input.nets.len(), |i| tie_val[i].0),
            val: map_range(input.nets.len(), |i| tie_val[i].1),
        };

        // Each vertex holds one pin, so each entry has one writer.
        let raw_src = scatter(total_v, NO_PIN.0, n, |p| Some((vertex_of[p], src[p].0)));
        let vertex_src: Vec<SrcPin> = map_range(total_v, |v| SrcPin(raw_src[v]));
        drop(raw_src);
        let vlevel = scatter(total_v, NONE, n, |p| Some((vertex_of[p], level[p])));
        let mut src_vertex = scatter(max_id, NONE, n, |p| Some((src[p].0, vertex_of[p])));
        // A pin that was split keeps its identity: the vertices of the pins that were added
        // have the source pin of the pin they split, and only that one has a vertex of its own.
        let mut vertex_src = vertex_src;
        let mut split: Vec<ShadowVertex> = Vec::with_capacity(shadows.len());
        let mut pad_nets: Vec<(u32, u32)> = Vec::new();
        let mut shadow_pins: Vec<(u32, u32)> = Vec::new();
        for s in shadows {
            let v = vertex_of[pos_of[s.id.0 as usize] as usize];
            vertex_src[v as usize] = s.real;
            split.push(ShadowVertex {
                vertex: v,
                real: s.real,
                end: s.end,
            });
        }
        if let Some(first) = shadows.first() {
            src_vertex.truncate(first.id.0 as usize);
            split.sort_unstable_by_key(|s| s.vertex);
            pad_nets = split_nets.to_vec();
            shadow_pins = split.iter().map(|s| (s.real.0, s.vertex)).collect();
            shadow_pins.sort_unstable();
            diags.push(Diagnostic::new(
                BIDIRECT_SPLIT,
                format!(
                    "{} bidirectional pins of pads are timed as a driver and a receiver \
                     apart: a path that the cell drives into the pin does not go on into \
                     the cell (`timing.bidirect_inst_paths` is off); first: `{}`",
                    shadows.iter().filter(|s| !s.end).count(),
                    names.pin(
                        shadows
                            .iter()
                            .find(|s| !s.end)
                            .map_or(first.real, |s| s.real)
                    ),
                ),
            ));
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
                shadows: split,
                shadow_pins,
                pad_nets,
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

/// How a row of the arc table is timed.
#[derive(Clone, Copy)]
enum RowRole {
    Delay,
    Launch,
    Check,
    Net,
    /// An asynchronous arc that is left out; never in a row.
    Async,
}

/// One arc as it is first made: before the columns of [`ArcTable`]. `src` is the library arc,
/// or the position in the arc list of the cell.
#[derive(Clone, Copy)]
struct ArcRow {
    from: u32,
    to: u32,
    src: u32,
    role: RowRole,
}
