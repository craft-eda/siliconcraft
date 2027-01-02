//! Technology mapping: priority cuts of the Bit IR, their matches to library cells, the
//! cover of a module for minimum area, the mapping of flops, latches and clock gates and the
//! mapped netlist.

use std::sync::Mutex;

use crate::codes::SYN0548;
use craft_api::diag::Diagnostic;
use craft_api::live::Live;
use craft_bit::{BModuleId, BitIr, MAX_NODES, NodeId};
use craft_db::{LibSet, Txn};
use craft_kernel::{TASK_COST, map_range, threads, try_map_costed};

/// The most cells the libraries may hold: a candidate of the cover names its cell by a 16-bit
/// entry of the table of the cells of its module (`MatchLib::new` refuses more, `SYN0306`).
pub(crate) const MAX_CELLS: u32 = 1 << 16;

pub mod budget;
pub mod copies;
pub mod cost;
pub mod cover;
pub mod decompose;
pub mod delay;
pub mod engine;
mod fold;
pub mod gates;
pub mod import;
pub mod lut;
pub mod multi;
pub mod net_region;
pub mod netlist;
mod objective;
pub mod scan;
pub mod scope;
mod scopes;
pub mod seq;
mod timed;
pub mod units;

pub use copies::{
    ModIndex, Side, copy_nets_by_name, copy_origins, same_structure, same_structure_between,
};
pub use cost::{CostModel, MinArea, Site};
pub use cover::{
    Cover, CoverTiming, FlopComplement, Gate, Relax, cover, cover_demands, cover_groups,
    cover_groups_counted, cover_passes, cover_timed, cover_timed_groups,
};
pub use decompose::{Decompose, Decomposed, Form, SOP_RUNS, decompose, worst_slack};
pub use delay::{CellGain, CellLine, FS_INF, Fs, MatchDelay, ModuleTimes, fs_of_ps};
pub use engine::cuts::{
    Cut, CutKnobs, CutMatcher, CutRank, CutStore, CutTimes, Cuts, MAX_LEAVES, MULTI_K, cut_matches,
    enumerate, enumerate_priced, enumerate_priced_nodes, enumerate_slot_nodes, enumerate_timed,
    enumerate_timed_slots,
};
pub use engine::{
    AreaFlowEngine, CoverEngine, CoverInput, CoverResult, EngineStats, Mapper, RoundStats,
};
pub use gates::take_clock_gates;
pub use import::{
    NetlistChecked, check_netlist, check_netlist_units, check_netlist_with, import, import_counted,
};
pub use netlist::{NetlistStats, demand_caps, scalar_ports, uninstantiated, write};
pub use scan::{MuxBind, NoScanTwin, ScanCounts, ScanMap};
pub use scope::{
    BandIn, Critical, Region, RegionCover, RegionRun, Spliced, TimerError, cover_region,
    critical_band_ps, critical_epsilon, is_buffer, next_names, no_buffer, splice,
};
pub use seq::{
    BuildCounts, DFF_NODES, DemandSink, GATE_NODES, PinBind, Priced, SeqBinding, SeqMap,
    SeqPending, carriers, carriers_for_gating, map_seq, map_seq_build, map_seq_build_scan,
    map_seq_cuts, map_seq_priced, map_seq_within,
};
pub use timed::{DelayInputs, GroupMargin};

use crate::matchlib::{FlopTwin, MatchLib};

/// The options of [`map_design`].
#[derive(Clone, Debug)]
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
    pub multi_output: bool,
    /// The test-ready mapping (`scan`): flops map to scan cells. `None` maps as without it.
    pub scan: Option<ScanMap>,
    /// The exact area passes of the cover after the area-flow pass: the most passes of the
    /// netlist of the flow (`map.exact_passes`, with `exact_stop`), 0 for the trial map of the
    /// stage `datapath`, which reads only the times of the netlist.
    pub exact_passes: u8,
    /// Whether the exact passes of a module end at the first one that does not lower the area
    /// of its cover, so that `exact_passes` is a bound: on for the netlist of the flow. A
    /// module whose passes still gained at the bound is counted in [`Mapped::exact_limited`]
    /// and named by the note `SYN0548`.
    pub exact_stop: bool,
}

impl Default for MapOpts {
    fn default() -> Self {
        MapOpts {
            cut_size: 6,
            priority_cuts: 8,
            node_limit: MAX_NODES,
            multi_output: true,
            scan: None,
            exact_passes: 2,
            exact_stop: false,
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
    /// What the test-ready mapping did to the flops, over all modules (all 0 without it).
    pub scan: ScanCounts,
    /// The pairs found over all modules, when `MapOpts::multi_output` is on.
    pub pairs: multi::PairStats,
    /// What the exact passes of the area covers did when they ran in rounds (a pool of more
    /// than one thread; all 0 otherwise), summed over the modules: the first pass, and the
    /// passes after it together. The serial passes have no rounds, so these counts depend on the
    /// thread count and go into no output of a step.
    pub exact: [RoundStats; 2],
    /// The most exact passes that the area cover of a module ran.
    pub exact_passes: u32,
    /// The modules whose exact passes ended at the bound `MapOpts::exact_passes` while the last
    /// pass still lowered the area (only with `MapOpts::exact_stop`; note `SYN0548`).
    pub exact_limited: u32,
}

/// The exact passes that the cover `c` ran and whether the bound of `opts` ended them while
/// they still gained (the last pass lowered the area by more than the tolerance of a choice, the
/// test that ends the passes in the engine): the objective after the area-flow pass and after each exact pass is in
/// `Cover::objective_passes`.
fn exact_run(c: &Cover, opts: &MapOpts) -> (u32, bool) {
    let ran = c.objective_passes.len().saturating_sub(1);
    let limited = opts.exact_stop
        && ran > 0
        && ran == usize::from(opts.exact_passes)
        && c.objective_passes[ran] < c.objective_passes[ran - 1] - cost::AREA_TIE;
    (u32::try_from(ran).unwrap_or(u32::MAX), limited)
}

/// What the cover of one module gives: its cover, its pair statistics and the rounds of its
/// exact passes.
type Found = (BModuleId, Cover, multi::PairStats, [RoundStats; 2]);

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
/// The pricing and the cover are parallel over the modules (`craft_kernel::try_map`), and its result does
/// not depend on the thread count: covers, notes and bindings are merged in module order, and
/// an error is the one the serial order would raise first (the lowest module, its sequential
/// mapping before its cover).
///
/// Memory of the sequential mapping: the builds of the flops are made once for their nodes and
/// the table of the gates they share, and dropped; the choice of a flop makes its builds again
/// from that table (`SeqPending::pick`, a replay that makes no node) and drops them, so the
/// builds alive are those of the registers of the chunks that run, not of every register of the
/// module (a flat module has them all: several KB for each register).
///
/// Memory: besides the working copy and the results (a cover and a list of notes and bindings
/// per module), a task holds the cut sets and the tables of the cover of its own module, sized
/// by the nodes that the module knows (`Cuts::known`), never by the design: the cuts of all
/// nodes in one list (48 bytes a cut, up to `priority_cuts` + 1 per logic node) and the
/// candidates of the cover in one list of 8 bytes each (tens per node), with a few tables of
/// about 80 bytes per node. At most one task per pool thread runs, so the peak is the
/// results plus the threads times the largest module times about 1.0 KB per node.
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
    map_design_live(ir, lib, libs, opts, txn, progress, &Live::none())
}

/// [`map_design_with`] that times its passes as phases of `live` (the handle of the step,
/// called on the thread that runs the step). The phases are nested in the open phase.
///
/// The phases and what each times are listed on the design page `technology-mapping`
/// ("Phases of the map step").
///
/// A phase opens and closes on the step's thread, so the passes of a cover are phases only when
/// one module is mapped (the cover then runs on the calling thread). With several modules the
/// covers run on pool threads at the same time, and `live.phase` has no way to sum a phase over
/// concurrent tasks (the open phases are one stack, a worker has no parent span, and the
/// wall time of a key runs from its first enter to its last exit); their time is the one phase
/// `modules`, and `flops` and `write` are reported as with one module.
///
/// # Errors
/// The errors of [`map_design`].
#[allow(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "map_design_live and the live handle; the stages of one pass"
)]
pub fn map_design_live(
    ir: &BitIr,
    lib: &MatchLib,
    libs: &LibSet,
    opts: &MapOpts,
    txn: &mut Txn<'_>,
    progress: &(dyn Fn(u64, u64) + Sync),
    live: &Live,
) -> Result<Mapped, Vec<Diagnostic>> {
    let modules = ir.modules();
    let steps = 2 * u64::try_from(modules.len()).unwrap_or(u64::MAX / 2);
    let SeqStage {
        work,
        notes,
        maps,
        early,
    } = {
        let _p = live.phase("flops");
        seq_stage(ir, &modules, lib, opts, progress, steps, live)?
    };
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
    // One module runs on this thread, where the phases of its cover belong to the step; several
    // run on pool threads at the same time, and their time is one phase.
    let single = items.len() == 1;
    let cover_live = single.then_some(live);
    let task = |k: usize, chunk_cost: u64| {
        let (m, map) = items[k];
        let _unit = live.unit(work_ref.module_name(m)); // ends with the task
        let demands = {
            let _p = cover_live.map(|l| l.phase("demands"));
            netlist::demands(work_ref, m, map, libs)?
        };
        let roles = netlist::role_nodes(work_ref, m);
        let (cover, stats, exact) = area_cover(
            work_ref,
            m,
            opts,
            lib,
            &demands,
            &roles,
            &seq::flop_twins(work_ref, m, map, lib),
            chunk_cost,
            cover_live,
        )?;
        if let Ok(mut d) = done.lock() {
            *d += 1;
            progress(*d, steps);
        }
        Ok::<_, Diagnostic>((m, cover, stats, exact))
    };
    let costs: Vec<u64> = if single {
        vec![0]
    } else {
        map_range(items.len(), |k| work_ref.nodes_of(items[k].0).len() as u64)
    };
    let found: Vec<Found> = by_share(&costs, Some(live), task)
        .map_err(|d| vec![d])?
        .into_iter()
        .collect::<Result<_, _>>()
        .map_err(|d| vec![d])?;
    if let Some(e) = early {
        return Err(e);
    }
    let (mut pairs, mut exact) = (multi::PairStats::default(), [RoundStats::default(); 2]);
    let (mut exact_passes, mut exact_limited) = (0u32, 0u32);
    let covers: Vec<(BModuleId, Cover)> = found
        .into_iter()
        .map(|(m, c, s, e)| {
            pairs.add(&s);
            RoundStats::add_passes(&mut exact, &e);
            let (ran, limited) = exact_run(&c, opts);
            exact_passes = exact_passes.max(ran);
            exact_limited += u32::from(limited);
            (m, c)
        })
        .collect();
    let mut hits: Vec<bool> = Vec::new();
    for map in maps {
        for (i, h) in map.exclude_hits.iter().enumerate() {
            if hits.len() <= i {
                hits.resize(i + 1, false);
            }
            hits[i] |= *h;
        }
        merged.notes.extend(map.notes);
        merged.builds.add(&map.builds);
        merged.scan.add(&map.scan);
        merged.bindings.extend(map.bindings);
    }
    merged.bindings.sort_by_key(|b| b.seq.raw());
    // The patterns of `dft.exclude` that no flop of any module matched.
    merged
        .notes
        .extend(opts.scan.as_ref().and_then(|m| m.unmatched_note(&hits)));
    let names: Vec<&str> = libs.libs.iter().map(|l| l.path.as_str()).collect();
    merged.notes.extend(scan::no_test_gate_note(
        merged.scan.no_test_gate,
        lib.clock_gates().len(),
        &names,
    ));
    let mut stats = {
        let _p = live.phase("write");
        write(&work, &covers, &merged, libs, txn).map_err(|d| vec![d])?
    };
    let mut notes = merged.notes;
    notes.append(&mut stats.notes);
    if exact_limited > 0 {
        notes.push(Diagnostic::new(
            SYN0548,
            format!(
                "the exact passes of the area cover ended at the bound of {} passes in {exact_limited} modules while the last pass still lowered the area: raise `map.exact_passes` to let them go on",
                opts.exact_passes
            ),
        ));
    }
    Ok(Mapped {
        stats,
        notes,
        builds: merged.builds,
        scan: merged.scan,
        pairs,
        exact,
        exact_passes,
        exact_limited,
    })
}

/// The area cover of module `m` for `demands`, and with `opts.multi_output` the pairs found, the
/// groups the cover took and the ties it kept. `chunk_cost` is the cost of a chunk of the waves
/// of the cuts and the pair search (see [`by_share`]).
#[allow(
    clippy::too_many_arguments,
    reason = "the module with its demands and twins, the options, the library, the chunk and the live handle"
)]
fn area_cover(
    ir: &BitIr,
    m: BModuleId,
    opts: &MapOpts,
    lib: &MatchLib,
    demands: &[craft_bit::Lit],
    roles: &[u32],
    flop_qn: &[(u32, FlopTwin)],
    chunk_cost: u64,
    live: Option<&Live>,
) -> Result<(Cover, multi::PairStats, [RoundStats; 2]), Diagnostic> {
    // The model is built once and ranks the cuts and prices the cover.
    let cost = MinArea::new(lib);
    let (cuts, mut stats, groups) = area_cuts(ir, m, opts, lib, &cost, chunk_cost, live);
    let mapper = engine::area_mapper_with(cost);
    let input = CoverInput {
        ir,
        module: m,
        cuts: &cuts,
        lib,
        demands,
        role_nodes: roles,
        groups: &groups,
        exact: opts.exact_passes,
        exact_stop: opts.exact_stop,
        flop_qn,
        timed: None,
        live,
        chunk_cost,
    };
    let result = mapper.cover(&input)?;
    let cover = result.cover;
    stats.ties = result.stats.ties;
    let exact = result.stats.exact;
    stats.cover_bytes = result.stats.bytes + cuts.bytes() as u64;
    stats.cover_nodes = result.stats.nodes;
    count_taken(&mut stats, &cover, lib);
    Ok((cover, stats, exact))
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
fn area_cuts<C: CostModel>(
    ir: &BitIr,
    m: BModuleId,
    opts: &MapOpts,
    lib: &MatchLib,
    cost: &C,
    chunk_cost: u64,
    live: Option<&Live>,
) -> (Cuts, multi::PairStats, Vec<multi::Group>) {
    let cuts_phase = engine::state::phase(live, "cuts");
    let lim = (opts.cut_size, opts.priority_cuts, opts.multi_output);
    let (cuts, _) = engine::cuts::priced(ir, m, &ir.nodes_of(m), lim, cost, chunk_cost);
    drop(cuts_phase);
    if opts.multi_output {
        let _pairs_phase = engine::state::phase(live, "pairs");
        let (groups, stats) = multi::find_in(ir, &cuts, lib, chunk_cost);
        (cuts, stats, groups)
    } else {
        (cuts, multi::PairStats::default(), Vec::new())
    }
}

/// What the passes before the cover make: the working copy of the Bit IR, the notes of the clock
/// gates, the sequential map of each module (in module order) and the error that ended the
/// sequential mapping, if any. The one place that runs this prefix: [`map_design_live`].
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
    opts: &MapOpts,
    progress: &(dyn Fn(u64, u64) + Sync),
    steps: u64,
    live: &Live,
) -> Result<SeqStage, Vec<Diagnostic>> {
    let mut work = ir.clone();
    let notes = take_clock_gates(&mut work, lib).map_err(|d| vec![d])?;
    progress(0, steps);
    let (maps, early) = map_seq_windows(&mut work, modules, lib, opts, progress, steps, live)?;
    Ok(SeqStage {
        work,
        notes,
        maps,
        early,
    })
}

/// Runs `f(index, chunk_cost)` for every item and returns the results in item order.
///
/// `costs` is the size of each item. An item of at most the fair share (the total over the
/// threads) runs as one task among others with `chunk_cost` `u64::MAX`: its waves run whole on
/// its thread. The other items run one at a time on the calling thread with `TASK_COST`: their
/// waves are cut into chunks that fill the pool. So no pool of chunks nests in a pool of
/// modules, and a task holds at most its own module (at most the fair share) while the large
/// one is alone. A single item is large. With `live`, small and large items together are the
/// one phase `modules` (a phase opens on the thread of the step, and the stage list of the
/// command has `modules` and nothing inside a task); one item gets no phase here, its caller
/// times it.
///
/// The items run in no order that a result may depend on: each `f` reads shared data only. The
/// error is the one of the lowest index (`f` itself never fails here).
///
/// # Errors
///
/// The error of the lowest failing item of the small ones.
fn by_share<R: Send>(
    costs: &[u64],
    live: Option<&Live>,
    f: impl Fn(usize, u64) -> R + Sync,
) -> Result<Vec<R>, Diagnostic> {
    if costs.len() == 1 {
        return Ok(vec![f(0, TASK_COST)]);
    }
    let total: u64 = costs.iter().sum();
    let t = threads() as u64;
    let (small, large): (Vec<usize>, Vec<usize>) =
        (0..costs.len()).partition(|&k| costs[k].saturating_mul(t) <= total);
    let mut out: Vec<Option<R>> = (0..costs.len()).map(|_| None).collect();
    let _p = live.map(|l| l.phase("modules"));
    if !small.is_empty() {
        let done = try_map_costed(&small, |&k| costs[k], |_, &k| Ok(f(k, u64::MAX)))?;
        for (&k, r) in small.iter().zip(done) {
            out[k] = Some(r);
        }
    }
    for &k in &large {
        out[k] = Some(f(k, TASK_COST));
    }
    Ok(out.into_iter().flatten().collect())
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
    opts: &MapOpts,
    progress: &(dyn Fn(u64, u64) + Sync),
    steps: u64,
    live: &Live,
) -> Result<Windowed, Vec<Diagnostic>> {
    let window = craft_kernel::threads();
    let mut maps: Vec<SeqMap> = Vec::with_capacity(modules.len());
    let mut early: Option<Vec<Diagnostic>> = None;
    let mut start = 0;
    while start < modules.len() && early.is_none() {
        let end = (start + window).min(modules.len());
        // Each pending module with its nodes after the build (`BitIr::nodes_of` visits the rows
        // of the module only).
        let mut pending: Vec<(SeqPending, Vec<NodeId>)> = Vec::with_capacity(end - start);
        for (i, &m) in modules.iter().enumerate().take(end).skip(start) {
            match map_seq_build_scan(work, m, lib, opts.node_limit, opts.scan.as_ref()) {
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
            let _price = live.phase("flop_price");
            let costs: Vec<u64> = items.iter().map(|x| x.2.len() as u64).collect();
            let mut done = by_share(&costs, None, |k, chunk_cost| {
                let (m, p, nodes) = items[k];
                p.price_in(
                    work_ref,
                    m,
                    lib,
                    nodes,
                    (opts.cut_size, opts.priority_cuts),
                    &MinArea::new(lib),
                    chunk_cost,
                )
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
