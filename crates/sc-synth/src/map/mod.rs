//! Technology mapping: priority cuts of the Bit IR, their matches to library cells, the
//! cover of a module for minimum area, the mapping of flops, latches and clock gates and the
//! mapped netlist.

use std::sync::Mutex;

use sc_api::diag::Diagnostic;
use sc_bit::{BModuleId, BitIr, MAX_NODES, NodeId};
use sc_db::{LibSet, Txn};
use sc_kernel::try_map;

pub mod budget;
pub mod copies;
pub mod cost;
pub mod cover;
pub mod cuts;
pub mod delay;
pub mod dump;
pub mod engine;
pub mod gain;
pub mod gain_engine;
pub mod gain_time;
pub mod gates;
pub mod import;
pub mod multi;
pub mod netlist;
pub mod scope;
pub mod seq;
pub mod units;

pub use copies::{
    ModIndex, copies_by_origin, copy_nets, copy_nets_by_name, copy_origins, same_structure,
};
pub use cost::{CostKind, CostModel, MinArea, Site};
pub use cover::{
    Cover, CoverTiming, Gate, Relax, Timed, cover, cover_demands, cover_groups,
    cover_groups_counted, cover_passes, cover_timed, cover_timed_groups,
};
pub use cuts::{
    Cut, CutMatcher, CutRank, CutTimes, Cuts, cut_matches, enumerate, enumerate_priced,
    enumerate_priced_nodes, enumerate_slot_nodes, enumerate_timed, enumerate_timed_slots,
};
use cuts::{enumerate_priced_with, enumerate_slot_nodes_with, enumerate_timed_slots_with};
pub use delay::{CellLine, FS_INF, Fs, Loads, MatchDelay, ModuleTimes, fs_of_ps};
pub use dump::{CutDump, cut_aig, cut_dump, distinct};
pub use engine::{AreaFlowEngine, CoverEngine, CoverInput, CoverResult, EngineStats, Mapper};
pub use gain_engine::{GainEngine, GainModel, GainModule, GainRun};
pub use gates::take_clock_gates;
pub use import::{check_netlist, check_netlist_units, check_netlist_with, import};
pub use netlist::{
    NetlistStats, cover_copy_loads, cover_loads, demand_caps, reg_name, scalar_ports,
    uninstantiated, write,
};
pub use scope::{
    Critical, Region, RegionCover, RegionRun, Spliced, cover_region, is_buffer, next_names, region,
    splice,
};
pub use seq::{
    BuildCounts, DFF_NODES, DemandSink, GATE_NODES, PinBind, Priced, SeqBinding, SeqMap,
    SeqPending, carriers, map_seq, map_seq_build, map_seq_cuts, map_seq_priced, map_seq_within,
};

use crate::codes::SYN0410;
use crate::matchlib::MatchLib;
use crate::timing::WireModel;

/// What a delay map reads besides the library: the delay model, the wire model and the times
/// of each module (`map.objective = delay`).
#[derive(Clone, Copy)]
pub struct DelayRun<'a> {
    /// The delay of a match.
    pub model: &'a dyn MatchDelay,
    /// The wire model of the structural load.
    pub wire: &'a dyn WireModel,
    /// The times of the modules, ascending by module; a module without an entry has inputs at
    /// 0 and unconstrained outputs.
    pub times: &'a [(BModuleId, ModuleTimes)],
    /// The ranking of the cuts.
    pub rank: CutRank,
    /// How outputs that miss their required time are relaxed.
    pub relax: Relax,
    /// The load estimate (`map.load_rounds`): `None` prices every arc at the target gain.
    pub load: Option<LoadRounds<'a>>,
}

/// The load estimate of a delay map: after the cover at the target gain, each round estimates the
/// load of every net from the cells of the cover and covers the module again with `model`, which
/// reads the delay of an arc at that load ([`CellLine::load_aware`]).
#[derive(Clone, Copy)]
pub struct LoadRounds<'a> {
    /// The load-aware delay of a match.
    pub model: &'a dyn MatchDelay,
    /// The number of rounds, at least 1.
    pub rounds: u8,
}

impl DelayRun<'_> {
    /// The times of module `m`.
    fn of(&self, m: BModuleId) -> Option<&ModuleTimes> {
        self.times
            .binary_search_by_key(&m.raw(), |e| e.0.raw())
            .ok()
            .map(|i| &self.times[i].1)
    }
}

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
    /// Keep the small cuts the ranking drops and find the pairs of nodes that a cell with
    /// several outputs computes together (`map.multi_output`), and let the cover take them.
    /// With the area objective only.
    pub multi_output: bool,
    /// The price of the cover and of the cut ranking (`map.cost_model`).
    pub cost_model: CostKind,
}

impl Default for MapOpts {
    fn default() -> Self {
        MapOpts {
            cut_size: 6,
            priority_cuts: 8,
            node_limit: MAX_NODES,
            multi_output: false,
            cost_model: CostKind::default(),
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
    /// The times of the cover of each module of a delay map, in module order; empty for an
    /// area map.
    pub timing: Vec<(BModuleId, CoverTiming)>,
    /// The pairs found over all modules, when `MapOpts::multi_output` is on.
    pub pairs: multi::PairStats,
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
/// by the nodes that the module knows (`Cuts::known`), never by the design: the cuts of all
/// nodes in one list (48 bytes a cut, up to `priority_cuts` + 1 per logic node) and the
/// candidates of the cover in one list of 12 bytes each (tens per node), with a few tables of
/// about 80 bytes per node. At most one task per pool thread runs, so the peak is the
/// results plus the threads times the largest module times about 1.3 KB per node.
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
    map_design_timed(ir, lib, libs, opts, txn, None, progress)
}

/// [`map_design_with`] that covers each module with [`cover_timed`] when `delay` is given:
/// for delay under the module's times, then for area under the required times. The note
/// `SYN0410` counts the relaxed outputs of each module, in module order.
///
/// # Errors
/// The errors of [`map_design`] and of [`cover_timed`].
pub fn map_design_timed(
    ir: &BitIr,
    lib: &MatchLib,
    libs: &LibSet,
    opts: &MapOpts,
    txn: &mut Txn<'_>,
    delay: Option<&DelayRun<'_>>,
    progress: &(dyn Fn(u64, u64) + Sync),
) -> Result<Mapped, Vec<Diagnostic>> {
    map_design_inner(ir, lib, libs, opts, txn, delay, None, progress)
}

/// [`map_design_with`] that covers each module with the gain-based mapper
/// ([`GainEngine`], `map.cost_model = gain`): the cuts are ranked by
/// arrival under the class delays, the cover is Hu's, under the times of `gain` and the library's wire-load model. The
/// notes of the mapper (`SYN0438`, `SYN0439`, `SYN0441`) come after those of the sequential
/// mapping, module by module.
///
/// # Errors
/// The errors of [`map_design`] and the diagnostics of the gain mapper (`SYN0443` to `SYN0449`,
/// `SYN0440`).
pub fn map_design_gain(
    ir: &BitIr,
    lib: &MatchLib,
    libs: &LibSet,
    opts: &MapOpts,
    txn: &mut Txn<'_>,
    gain: &GainRun<'_>,
    progress: &(dyn Fn(u64, u64) + Sync),
) -> Result<Mapped, Vec<Diagnostic>> {
    map_design_inner(ir, lib, libs, opts, txn, None, Some(gain), progress)
}

/// A module's cover with its pair statistics and the notes of the engine.
type Found = (BModuleId, Cover, multi::PairStats, Vec<Diagnostic>);

/// The gain cover of module `m` for `demands`.
#[allow(
    clippy::too_many_arguments,
    reason = "the module with its sequential map, the libraries, the options and the gain run"
)]
fn gain_cover(
    ir: &BitIr,
    m: BModuleId,
    map: &SeqMap,
    libs: &LibSet,
    opts: MapOpts,
    lib: &MatchLib,
    run: &GainRun<'_>,
    demands: &[sc_bit::Lit],
) -> Result<(Cover, Vec<Diagnostic>), Diagnostic> {
    let none = ModuleTimes::default();
    let times = run.of(m);
    let caps = netlist::demand_caps(ir, m, map, libs, times.unwrap_or(&none), run.model.c_ref_ff);
    let nodes = ir.nodes_of(m);
    let mut regs: Vec<(u32, sc_core::id::LibCellId, u16)> = nodes
        .iter()
        .filter_map(|&n| {
            let b = map.binding(ir.seq_of(n)?)?;
            Some((n.raw(), b.cell, b.q))
        })
        .collect();
    regs.sort_unstable_by_key(|r| r.0);
    let mapper = opts.cost_model.mapper(
        lib,
        Some(GainModule {
            model: run.model,
            times,
            caps: &caps,
            drives: run.drives_of(m),
            regs: &regs,
        }),
    )?;
    // The cuts are ranked by arrival under the class delays, with the area slot.
    let class_delay = gain_engine::ClassDelay { model: run.model };
    let cuts = enumerate_timed_slots_with(
        ir,
        m,
        &nodes,
        opts.cut_size,
        opts.priority_cuts,
        lib,
        mapper.cost(),
        &CutTimes {
            model: &class_delay,
            wire: &crate::timing::NoWire,
            times: times.unwrap_or(&none),
            demands,
            sink_caps: Some(&caps),
            rank: CutRank::Arrival { area_slot: true },
        },
        false,
    );
    let input = CoverInput {
        ir,
        module: m,
        cuts: &cuts,
        lib,
        demands,
        groups: &[],
        exact: 2,
        timed: None,
    };
    let result = mapper.cover(&input)?;
    Ok((result.cover, result.notes))
}

#[allow(
    clippy::too_many_arguments,
    reason = "the design, the libraries, the options, the transaction and the two kinds of run"
)]
fn map_design_inner(
    ir: &BitIr,
    lib: &MatchLib,
    libs: &LibSet,
    opts: &MapOpts,
    txn: &mut Txn<'_>,
    delay: Option<&DelayRun<'_>>,
    gain: Option<&GainRun<'_>>,
    progress: &(dyn Fn(u64, u64) + Sync),
) -> Result<Mapped, Vec<Diagnostic>> {
    let modules = ir.modules();
    let steps = 2 * u64::try_from(modules.len()).unwrap_or(u64::MAX / 2);
    let SeqStage {
        work,
        notes,
        maps,
        early,
    } = seq_stage(ir, &modules, lib, *opts, progress, steps)?;
    let mut merged = SeqMap {
        notes,
        ..SeqMap::default()
    };
    // Cuts, demands and cover only read `work`. One task per module; the pool runs at most one
    // task per thread, so the node list, the cut sets and the cover tables of a module live
    // only while it runs. `BitIr::nodes_of` visits the rows of the module only.
    let done = Mutex::new(modules.len() as u64);
    let work_ref = &work;
    let items: Vec<(BModuleId, &SeqMap)> = modules.iter().copied().zip(&maps).collect();
    let found: Vec<Found> = try_map(&items, |_, &(m, map)| {
        let demands = netlist::demands(work_ref, m, map, libs)?;
        let mut gain_notes = Vec::new();
        let (cover, stats) = match (gain, delay) {
            (Some(run), _) => {
                let (c, n) = gain_cover(work_ref, m, map, libs, *opts, lib, run, &demands)?;
                gain_notes = n;
                (c, multi::PairStats::default())
            }
            (None, None) => area_cover(work_ref, m, *opts, lib, &demands)?,
            (None, Some(run)) => delay_cover(work_ref, m, map, libs, *opts, lib, run, &demands)?,
        };
        if let Ok(mut d) = done.lock() {
            *d += 1;
            progress(*d, steps);
        }
        Ok((m, cover, stats, gain_notes))
    })
    .map_err(|d| vec![d])?;
    if let Some(e) = early {
        return Err(e);
    }
    let mut pairs = multi::PairStats::default();
    let mut gain_notes: Vec<Diagnostic> = Vec::new();
    let covers: Vec<(BModuleId, Cover)> = found
        .into_iter()
        .map(|(m, c, s, n)| {
            pairs.add(&s);
            gain_notes.extend(n);
            (m, c)
        })
        .collect();
    for map in maps {
        merged.notes.extend(map.notes);
        merged.builds.add(&map.builds);
        merged.bindings.extend(map.bindings);
    }
    merged.notes.extend(gain_notes);
    merged.bindings.sort_by_key(|b| b.seq.raw());
    let timing: Vec<(BModuleId, CoverTiming)> = covers
        .iter()
        .filter_map(|(m, c)| c.timing.clone().map(|t| (*m, t)))
        .collect();
    if delay.is_some() {
        for (m, t) in &timing {
            if let Some(note) = relax_note(ir, *m, t) {
                merged.notes.push(note);
            }
        }
    }
    let mut stats = write(&work, &covers, &merged, libs, txn).map_err(|d| vec![d])?;
    let mut notes = merged.notes;
    notes.append(&mut stats.notes);
    Ok(Mapped {
        stats,
        notes,
        builds: merged.builds,
        timing,
        pairs,
    })
}

/// The delay cover of module `m` for `demands`, and with `opts.multi_output` the pairs found and
/// the groups the cover took.
#[allow(
    clippy::too_many_arguments,
    reason = "the module with its sequential map, the libraries, the options and the delay run"
)]
fn delay_cover(
    ir: &BitIr,
    m: BModuleId,
    map: &SeqMap,
    libs: &LibSet,
    opts: MapOpts,
    lib: &MatchLib,
    run: &DelayRun<'_>,
    demands: &[sc_bit::Lit],
) -> Result<(Cover, multi::PairStats), Diagnostic> {
    let none = ModuleTimes::default();
    let bounds = run.of(m).unwrap_or(&none);
    let caps = netlist::demand_caps(ir, m, map, libs, bounds, run.model.c_ref_ff());
    let mapper = opts.cost_model.mapper(lib, None)?;
    let cuts = enumerate_timed_slots_with(
        ir,
        m,
        &ir.nodes_of(m),
        opts.cut_size,
        opts.priority_cuts,
        lib,
        mapper.cost(),
        &CutTimes {
            model: run.model,
            wire: run.wire,
            times: bounds,
            demands,
            sink_caps: Some(&caps),
            rank: run.rank,
        },
        opts.multi_output,
    );
    let (groups, mut stats) = if opts.multi_output {
        multi::find(ir, &cuts, lib)
    } else {
        (Vec::new(), multi::PairStats::default())
    };
    let timed = Timed {
        model: run.model,
        wire: run.wire,
        times: bounds,
        sink_caps: Some(&caps),
        loads: None,
        relax: run.relax,
    };
    let input = CoverInput {
        ir,
        module: m,
        cuts: &cuts,
        lib,
        demands,
        groups: &groups,
        exact: 2,
        timed: Some(&timed),
    };
    let mut cover = mapper.cover(&input)?.cover;
    if let Some(l) = run.load {
        // Each round reads the loads of the cover before it. The cuts and groups stay.
        for _ in 0..l.rounds {
            let loads =
                netlist::cover_loads(&cover, libs, demands, Some(&caps), run.model.c_ref_ff());
            let timed = Timed {
                model: l.model,
                loads: Some(&loads),
                ..timed
            };
            let input = CoverInput {
                timed: Some(&timed),
                ..input
            };
            cover = mapper.cover(&input)?.cover;
        }
    }
    count_taken(&mut stats, &cover, lib);
    Ok((cover, stats))
}

/// The area cover of module `m` for `demands`, and with `opts.multi_output` the pairs found, the
/// groups the cover took and the ties it kept.
fn area_cover(
    ir: &BitIr,
    m: BModuleId,
    opts: MapOpts,
    lib: &MatchLib,
    demands: &[sc_bit::Lit],
) -> Result<(Cover, multi::PairStats), Diagnostic> {
    let mapper = opts.cost_model.mapper(lib, None)?;
    let (cuts, mut stats, groups) = area_cuts(ir, m, opts, lib, mapper.cost());
    let input = CoverInput {
        ir,
        module: m,
        cuts: &cuts,
        lib,
        demands,
        groups: &groups,
        exact: 2,
        timed: None,
    };
    let result = mapper.cover(&input)?;
    let cover = result.cover;
    stats.ties = result.stats.ties;
    count_taken(&mut stats, &cover, lib);
    Ok((cover, stats))
}

/// Counts the cells of `cover` that have several outputs, and those that use two of them.
fn count_taken(stats: &mut multi::PairStats, cover: &Cover, lib: &MatchLib) {
    let multi = |g: &&Gate| lib.multi_cells().iter().any(|c| c.cell == g.cell);
    stats.taken = cover.gates.iter().filter(multi).count() as u64;
    stats.taken_pairs = cover
        .gates
        .iter()
        .filter(|g| !g.partners.is_empty())
        .count() as u64;
}

/// The cuts of the area cover of module `m`, and with `opts.multi_output` the pairs found on
/// them (the small-cut slot of [`enumerate_slot_nodes`] and [`multi::find`]).
fn area_cuts(
    ir: &BitIr,
    m: BModuleId,
    opts: MapOpts,
    lib: &MatchLib,
    cost: &dyn CostModel,
) -> (Cuts, multi::PairStats, Vec<multi::Group>) {
    if opts.multi_output {
        let cuts = enumerate_slot_nodes_with(
            ir,
            m,
            &ir.nodes_of(m),
            opts.cut_size,
            opts.priority_cuts,
            cost,
        );
        let (groups, stats) = multi::find(ir, &cuts, lib);
        (cuts, stats, groups)
    } else {
        let cuts = enumerate_priced_with(ir, m, opts.cut_size, opts.priority_cuts, cost);
        (cuts, multi::PairStats::default(), Vec::new())
    }
}

/// `SYN0410` for module `m` when its cover relaxed outputs: their count and the missed output
/// whose delay-optimal arrival is latest, with its required time.
/// The working copy of `ir` that the cover of every module reads: `ir` with the logic of the
/// sequential mapping added, as [`map_design_timed`] makes it. The literal table of a map
/// names literals of this copy.
///
/// # Errors
/// The errors of the sequential mapping.
pub fn seq_work(ir: &BitIr, lib: &MatchLib, opts: &MapOpts) -> Result<BitIr, Vec<Diagnostic>> {
    let stage = seq_stage(ir, &ir.modules(), lib, *opts, &|_, _| {}, 1)?;
    match stage.early {
        Some(e) => Err(e),
        None => Ok(stage.work),
    }
}

/// What the passes before the cover make: the working copy of the Bit IR, the notes of the clock
/// gates, the sequential map of each module (in module order) and the error that ended the
/// sequential mapping, if any. The one place that runs this prefix: [`map_design_timed`],
/// [`seq_work`] and [`dump::cut_dump`] call it, so they cover the same literals.
pub(crate) struct SeqStage {
    pub(crate) work: BitIr,
    pub(crate) notes: Vec<Diagnostic>,
    pub(crate) maps: Vec<SeqMap>,
    pub(crate) early: Option<Vec<Diagnostic>>,
}

/// Runs [`take_clock_gates`] and the sequential mapping of `modules` (all modules of `ir`) on a
/// copy of `ir`, reporting `progress(0, steps)` first.
pub(crate) fn seq_stage(
    ir: &BitIr,
    modules: &[BModuleId],
    lib: &MatchLib,
    opts: MapOpts,
    progress: &(dyn Fn(u64, u64) + Sync),
    steps: u64,
) -> Result<SeqStage, Vec<Diagnostic>> {
    let mut work = ir.clone();
    let notes = take_clock_gates(&mut work, lib).map_err(|d| vec![d])?;
    progress(0, steps);
    let (maps, early) = map_seq_windows(&mut work, modules, lib, opts, progress, steps)?;
    Ok(SeqStage {
        work,
        notes,
        maps,
        early,
    })
}

pub(crate) fn relax_note(ir: &BitIr, m: BModuleId, t: &CoverTiming) -> Option<Diagnostic> {
    if t.relaxed == 0 {
        return None;
    }
    let (a, r) = t.latest_miss;
    let module = ir.module_name(m);
    Some(
        Diagnostic::new(
            SYN0410,
            format!(
                "module `{module}`: {} outputs miss their required time under the delay model and are relaxed (`map.relax`); the latest of them arrives at its delay-optimal arrival of {a} fs against {r} fs",
                t.relaxed
            ),
        )
        .with_payload(serde_json::json!({
            "module": module, "relaxed": t.relaxed, "arrival_fs": a, "required_fs": r,
        })),
    )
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
    let mut maps: Vec<SeqMap> = Vec::with_capacity(modules.len());
    let mut early: Option<Vec<Diagnostic>> = None;
    let mut start = 0;
    while start < modules.len() && early.is_none() {
        let end = (start + window).min(modules.len());
        // Each pending module with its nodes after the build (`BitIr::nodes_of` visits the rows
        // of the module only).
        let mut pending: Vec<(SeqPending, Vec<NodeId>)> = Vec::with_capacity(end - start);
        for (i, &m) in modules.iter().enumerate().take(end).skip(start) {
            match map_seq_build(work, m, lib, opts.node_limit) {
                Ok(p) => {
                    let nodes = work.nodes_of(m);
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
            let mapper = CostKind::Area.mapper(lib, None).map_err(|d| vec![d])?;
            let mut done = try_map(&items, |_, &(m, p, nodes)| {
                Ok::<_, Diagnostic>(p.price(
                    work_ref,
                    m,
                    lib,
                    nodes,
                    opts.cut_size,
                    opts.priority_cuts,
                    mapper.cost(),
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
