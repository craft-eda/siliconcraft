//! Technology mapping: priority cuts of the Bit IR, their matches to library cells, the
//! cover of a module for minimum area, the mapping of flops, latches and clock gates and the
//! mapped netlist.

use std::sync::Mutex;

use sc_api::diag::Diagnostic;
use sc_bit::{BModuleId, BitIr, MAX_NODES, NodeId};
use sc_db::{LibSet, Txn};
use sc_kernel::try_map;

pub mod cover;
pub mod cuts;
pub mod import;
pub mod netlist;
pub mod seq;

pub use cover::{Cover, Gate, cover, cover_demands, cover_passes};
pub use cuts::{
    Cut, CutMatcher, Cuts, cut_matches, enumerate, enumerate_priced, enumerate_priced_nodes,
};
pub use import::{check_netlist, check_netlist_with, import};
pub use netlist::{NetlistStats, reg_name, write};
pub use seq::{
    BuildCounts, DFF_NODES, GATE_NODES, PinBind, Priced, SeqBinding, SeqMap, SeqPending, carriers,
    map_seq, map_seq_build, map_seq_cuts, map_seq_priced, map_seq_within,
};

use crate::matchlib::MatchLib;

/// The options of [`map_design`].
#[derive(Clone, Copy, Debug)]
pub struct MapOpts {
    /// The most inputs of a cut (2 to 6).
    pub cut_size: u8,
    /// The most cuts kept per node.
    pub priority_cuts: u16,
    /// The most nodes a Bit IR holds while mapping, at most `MAX_NODES`. The sequential mapping
    /// checks its worst case against it before it edits a module.
    pub node_limit: u32,
}

impl Default for MapOpts {
    fn default() -> Self {
        MapOpts {
            cut_size: 6,
            priority_cuts: 8,
            node_limit: MAX_NODES,
        }
    }
}

/// What [`map_design`] made.
#[derive(Clone, Debug, Default)]
pub struct Mapped {
    /// The counts and areas of the netlist.
    pub stats: NetlistStats,
    /// The notes of the sequential mapping and the warning of the netlist (`SYN0513`).
    pub notes: Vec<Diagnostic>,
    /// How the flops with an enable or a synchronous control were built, over all modules.
    pub builds: BuildCounts,
}

/// Maps every module of `ir` and writes the netlist into `txn`, in one pass.
///
/// First, for each module in ID order, [`map_seq_build`] on a working copy (the logic a cell
/// lacks becomes new nodes of the copy). Then the priority cuts that price the flop builds,
/// for all modules with flops at once ([`SeqPending::price`]; a module without flops has
/// none), and the builds that lose are removed in ID order ([`SeqPending::finish`]). Then, for
/// all modules at once and without editing the copy, the priority
/// cuts, the literals that [`netlist::demands`] lists and their cover. Then [`write()`] writes
/// all modules. The node budget that `map_seq_within` reserves is the budget of the whole pass:
/// the cover and the writer add no node. `ir` is not changed; the transaction is left as it is
/// on error and the caller drops it.
///
/// The pricing and the cover are parallel over the modules (`sc_kernel::try_map`), and its result does
/// not depend on the thread count: covers, notes and bindings are merged in module order, and
/// an error is the one the serial order would raise first (the lowest module, its sequential
/// mapping before its cover).
///
/// Memory: besides the working copy and the results (a cover and a list of notes and bindings
/// per module), a task holds the cut sets and the tables of the cover of its own module, sized
/// by the nodes that the module knows (`Cuts::known`, up to about 500 bytes each: a logic node keeps up to
/// `priority_cuts` + 1 cuts of about 48 bytes), never by the design.
/// At most one task per pool thread runs, so the peak is the results plus the threads times the
/// largest module times about 500 bytes.
///
/// # Errors
/// The errors of [`map_seq_build`], [`cover_demands`], [`netlist::demands`] and [`write()`].
pub fn map_design(
    ir: &BitIr,
    lib: &MatchLib,
    libs: &LibSet,
    opts: &MapOpts,
    txn: &mut Txn<'_>,
) -> Result<Mapped, Vec<Diagnostic>> {
    map_design_with(ir, lib, libs, opts, txn, &|_, _| {})
}

/// [`map_design`] that calls `progress(steps done, steps)` with two steps for each module: the
/// sequential mapping (serial, in ID order) and the cover (one call as each module finishes,
/// serialised, so the count only goes up). The result does not depend on `progress`.
///
/// # Errors
/// The errors of [`map_design`].
pub fn map_design_with(
    ir: &BitIr,
    lib: &MatchLib,
    libs: &LibSet,
    opts: &MapOpts,
    txn: &mut Txn<'_>,
    progress: &(dyn Fn(u64, u64) + Sync),
) -> Result<Mapped, Vec<Diagnostic>> {
    let mut work = ir.clone();
    let mut merged = SeqMap::default();
    let modules = ir.modules();
    let steps = 2 * u64::try_from(modules.len()).unwrap_or(u64::MAX / 2);
    progress(0, steps);
    let (maps, early) = map_seq_windows(&mut work, &modules, lib, *opts, progress, steps)?;
    let listed = nodes_by_module(&work, &modules[..maps.len()]);
    // Cuts, demands and cover only read `work`. One task per module; the pool runs at most one
    // task per thread, so the cut sets and cover tables of a module live only while it runs.
    let done = Mutex::new(modules.len() as u64);
    let work_ref = &work;
    let items: Vec<(BModuleId, &SeqMap, &[NodeId])> = modules
        .iter()
        .copied()
        .zip(&maps)
        .zip(&listed)
        .map(|((m, map), n)| (m, map, n.as_slice()))
        .collect();
    let covers: Vec<(BModuleId, Cover)> = try_map(&items, |_, &(m, map, nodes)| {
        let cuts =
            enumerate_priced_nodes(work_ref, m, nodes, opts.cut_size, opts.priority_cuts, lib);
        let demands = netlist::demands(work_ref, m, map, libs)?;
        let cover = cover_demands(work_ref, m, &cuts, lib, 2, &demands)?;
        if let Ok(mut d) = done.lock() {
            *d += 1;
            progress(*d, steps);
        }
        Ok((m, cover))
    })
    .map_err(|d| vec![d])?;
    if let Some(e) = early {
        return Err(e);
    }
    for map in maps {
        merged.notes.extend(map.notes);
        merged.builds.add(&map.builds);
        merged.bindings.extend(map.bindings);
    }
    merged.bindings.sort_by_key(|b| b.seq.raw());
    let mut stats = write(&work, &covers, &merged, libs, txn).map_err(|d| vec![d])?;
    let mut notes = merged.notes;
    notes.append(&mut stats.notes);
    Ok(Mapped {
        stats,
        notes,
        builds: merged.builds,
    })
}

/// The sequential maps of the modules done, and the error that ended the pass, if any.
type Windowed = (Vec<SeqMap>, Option<Vec<Diagnostic>>);

/// The builds edit `work`, so they run serially in ID order. The flop builds are priced in
/// windows of `threads` modules: build the window, price it in parallel (read-only, none for
/// a module without flops), remove the builds that lose in ID order, drop the window, take
/// the next. A module's cuts do not depend on the nodes of another module, and rows are never
/// reused, so this gives the result of mapping the modules one after the other. The first
/// error ends the pass; the covers of the modules before that one still run, as the serial
/// order would have raised their errors first.
///
/// Memory: a window holds the pending builds of at most `threads` modules, and each task its
/// cut sets, so the peak of this step is the threads times the largest module (the bound of
/// the cover below), not the sum over the design.
fn map_seq_windows(
    work: &mut BitIr,
    modules: &[BModuleId],
    lib: &MatchLib,
    opts: MapOpts,
    progress: &(dyn Fn(u64, u64) + Sync),
    steps: u64,
) -> Result<Windowed, Vec<Diagnostic>> {
    let window = sc_kernel::threads();
    let first_nodes = nodes_by_module(work, modules);
    let mut maps: Vec<SeqMap> = Vec::with_capacity(modules.len());
    let mut early: Option<Vec<Diagnostic>> = None;
    let mut start = 0;
    while start < modules.len() && early.is_none() {
        let end = (start + window).min(modules.len());
        // Each pending module with its nodes: the ones it had before and those the build made.
        let mut pending: Vec<(SeqPending, Vec<NodeId>)> = Vec::with_capacity(end - start);
        for i in start..end {
            let before = work.node_count();
            match map_seq_build(work, modules[i], lib, opts.node_limit) {
                Ok(p) => {
                    // All nodes the build made belong to the module and are alive.
                    let mut nodes = first_nodes[i].clone();
                    nodes.extend((before..work.node_count()).map(NodeId::new));
                    debug_assert_eq!(nodes, work.nodes_of(modules[i]));
                    pending.push((p, nodes));
                }
                Err(e) => {
                    early = Some(e);
                    break;
                }
            }
            progress(i as u64 + 1, steps);
        }
        let priced: Vec<Priced> = {
            let work_ref: &BitIr = work;
            let items: Vec<(BModuleId, &SeqPending, &[NodeId])> = pending
                .iter()
                .enumerate()
                .filter(|(_, (p, _))| p.has_registers())
                .map(|(k, (p, n))| (modules[start + k], p, n.as_slice()))
                .collect();
            let mut done = try_map(&items, |_, &(m, p, nodes)| {
                Ok::<_, Diagnostic>(p.price(
                    work_ref,
                    m,
                    lib,
                    nodes,
                    opts.cut_size,
                    opts.priority_cuts,
                ))
            })
            .map_err(|d| vec![d])?
            .into_iter();
            pending
                .iter()
                .map(|(p, _)| {
                    if p.has_registers() {
                        done.next().unwrap_or_default()
                    } else {
                        Priced::default()
                    }
                })
                .collect()
        };
        for ((p, _), priced) in pending.into_iter().zip(priced) {
            match p.finish(work, priced) {
                Ok(map) => maps.push(map),
                Err(e) => {
                    early = Some(e);
                    break;
                }
            }
        }
        start = end;
    }
    Ok((maps, early))
}

/// The nodes of each of `modules` (ascending), listed in one pass over the design.
fn nodes_by_module(ir: &BitIr, modules: &[BModuleId]) -> Vec<Vec<NodeId>> {
    let mut slot: Vec<Option<usize>> = Vec::new();
    for (i, m) in modules.iter().enumerate() {
        let r = m.raw() as usize;
        if slot.len() <= r {
            slot.resize(r + 1, None);
        }
        slot[r] = Some(i);
    }
    let mut out: Vec<Vec<NodeId>> = vec![Vec::new(); modules.len()];
    for i in 0..ir.node_count() {
        let n = NodeId::new(i);
        if !ir.is_alive(n) {
            continue;
        }
        if let Some(m) = ir.node_module(n)
            && let Some(Some(k)) = slot.get(m.raw() as usize)
        {
            out[*k].push(n);
        }
    }
    out
}
