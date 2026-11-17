//! `synth.map`: the Bit IR mapped to library cells and written as the netlist.
//!
//! The command maps the sequential elements, covers the logic and writes the netlist in one
//! pass on the snapshot, and opens its transaction only for the write, so a failure of any
//! step leaves the design as it was.

use std::collections::BTreeMap;
use std::sync::Arc;

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Registry as _, Stability};
use sc_api::diag::Diagnostic;
use sc_api::knob::Knobs;
use sc_bit::BModuleId;
use sc_bit::{BIT, BitIr, MAX_NODES, NodeKind};
use sc_check::{CheckKnobs, CheckOpts, MEMBER_TRIES};
use sc_core::id::ModuleId;
use sc_db::{Snapshot, Txn};
use sc_kernel::{Ctx, TaskKey};
use sc_sat::{Budget, SatKnobs};
use sc_synth::LiveProgress;
use sc_synth::codes::{SYN0005, SYN0412, SYN0424, SYN0425, SYN0506, SYN0507};
use sc_synth::timing::{BufferedWire, wire_model};
use sc_synth::{
    CellLine, CostKind, CutRank, DelayMode, DelayRun, DontUse, HierKnobs, LIT_NETS, LoadRounds,
    MAP_RECORD, MapKnobs, MapOpts, MapRecord, MatchLib, ModuleTimes, ProviderKnobs, Relax,
    StoredLitNets, SynthKnobs, TimingProvider, WireModel, check_netlist_with, map_design_live,
    map_design_timed,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::rtl::contract;
use super::scoped;
use super::stats::{NetlistStats, netlist_stats};
use crate::builtin::fail;
use crate::registry::Registry;

pub(super) fn add(reg: &mut Registry) {
    sc_api::command::Registry::add_knobs(reg, HierKnobs::defs());
    sc_api::command::Registry::add_knobs(reg, ProviderKnobs::defs());
    reg.add(Box::new(MapCmd));
}

/// The parameters of `synth.map`: none. The knobs `map`, `synth` and `hier` steer it.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MapParams {}

/// The output of `synth.map`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct Mapping {
    /// The outputs of the self-check proved equal to the Bit IR. Absent without the
    /// self-check.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outputs_proved: Option<u64>,
    /// The outputs the self-check left open within its budgets (`SYN0542`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outputs_unproved: Option<u64>,
    /// The outputs the self-check found different. The step fails on one, so a step that
    /// ends reports 0.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outputs_different: Option<u64>,
    /// The number of modules written.
    pub modules: u32,
    /// The number of library cells written.
    pub cells: u32,
    /// The area of the library cells of every module written, each module counted once, in
    /// square microns. A module that the design instantiates `n` times is counted once here
    /// and `n` times in `netlist.area_um2`.
    pub area_um2: f64,
    /// The area of the flops, latches and clock gates, in square microns.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seq_area_um2: Option<f64>,
    /// The flops placed as the library cell with a complement output, whose second output
    /// drives the complement of the stored value.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub flop_complements: Option<u32>,
    /// The number of combinational cells, inverters included.
    pub gates: u32,
    /// The number of flops.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub flops: Option<u32>,
    /// The number of latches.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latches: Option<u32>,
    /// The number of clock gates.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub clock_gates: Option<u32>,
    /// The number of library cells that the RTL instantiates.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fixed_cells: Option<u32>,
    /// The number of tri-state cells.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tri_cells: Option<u32>,
    /// The number of instances of modules.
    pub instances: u32,
    /// The AND levels of the Bit IR at the map input: the longest path of AND gates, with each
    /// XOR as three ANDs (two levels), from the inputs, registers, cells and instance outputs,
    /// over the logic of a module, the largest over the modules (a path does not cross a
    /// module boundary). Absent for a scoped map.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub aig_levels: Option<u32>,
    /// The number of instances of each library cell, by cell name.
    pub by_cell: BTreeMap<String, u32>,
    /// With `map.objective = delay`: the module outputs whose delay-optimal arrival misses
    /// their required time, held to that arrival (`SYN0410`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub relaxed: Option<u32>,
    /// With `map.objective = delay`: the latest arrival of a module output in the final cover
    /// under the mapper's delay model, in ps.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worst_arrival_ps: Option<f64>,
    /// With `map.scope = critical` or `noncritical`: what the scoped map did. The counts of
    /// sequential, fixed and tri-state cells above are absent then: the splice does not change
    /// them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scope: Option<ScopeOut>,
    /// The statistics of the netlist: `netlist.*` counts every module instance, a module instantiated `n` times counts `n` times, as the later steps do, while the top-level counts above count each module once. `netlist.ports` are the ports of the top module and `netlist.instance_pins` leave out power and ground pins. Absent when no library is loaded.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub netlist: Option<NetlistStats>,
    /// With `map.multi_output` on: what the pair search found and what the cover took.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub multi: Option<MultiOut>,
}

/// The pairs of nodes that a cell with several outputs computes together, and what became of
/// them.
#[derive(Debug, Serialize, JsonSchema)]
pub struct MultiOut {
    /// The kept cuts of two or three leaves of logic nodes (the pair records).
    pub records: u64,
    /// The candidate groups: two nodes over one leaf set that one cell computes, one per cell.
    pub groups: u64,
    /// The groups chosen with three leaves, so that a node is a root of at most one.
    pub chosen3: u64,
    /// The groups chosen with two leaves.
    pub chosen2: u64,
    /// The cells with several outputs in the cover.
    pub cells: u64,
    /// Of those, the cells with two outputs connected.
    pub cells_pairs: u64,
}

/// What a scoped map did.
#[derive(Debug, Serialize, JsonSchema)]
pub struct ScopeOut {
    /// The modules with a non-empty region.
    pub regions: u32,
    /// The gates the regions replaced.
    pub replaced: u32,
    /// The gates the splices made.
    pub created: u32,
    /// The copies of a module (`design.uniquify`) that a region was spliced into besides the
    /// module the literal table names.
    pub copies: u32,
    /// The gates that another step changed, kept out of the scope.
    pub excluded: u32,
    /// The worst slack of a gate before the map, in ps, under the provider.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worst_slack_before_ps: Option<f64>,
    /// The worst slack of a gate after the splice, in ps, under a refreshed provider.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worst_slack_after_ps: Option<f64>,
}

struct MapCmd;

/// The phases only some runs open: the delay and scope paths, the trial placement, and the
/// passes inside `map` (see `sc_synth::map_design_live`).
const OPTIONAL_PHASES: &[&str] = &[
    "bounds",
    "calibrate",
    "flops",
    "flop_price",
    "demands",
    "cuts",
    "pairs",
    "candidates",
    "flow",
    "references",
    "exact_1",
    "exact_2",
    "emit",
    "write",
    "modules",
    "trial",
    "density",
    "global",
    "mlg",
    "filler",
    "cgp",
];

/// What a delay map reads: the model, the wire model, the times of each module and the notes
/// of the provider.
struct DelayInputs {
    model: CellLine,
    /// The load-aware model of `map.load_rounds` above 0.
    load_model: Option<CellLine>,
    wire: Box<dyn WireModel>,
    times: Vec<(BModuleId, ModuleTimes)>,
    notes: Vec<Diagnostic>,
}

/// Times the netlist of `snap` with the provider (`synth.provider.*`, the timer knobs) and
/// reads the boundary times of every module of `bit` that the stored literal table names.
fn delay_inputs(
    ctx: &mut Ctx,
    snap: &Snapshot,
    bit: &BitIr,
    libs: &sc_db::LibSet,
    lib: &MatchLib,
    map: &MapKnobs,
) -> Result<DelayInputs, Diagnostic> {
    let Some(stored) = snap.design.ext::<StoredLitNets>(&LIT_NETS) else {
        return Err(Diagnostic::new(
            SYN0412,
            "map.objective = delay needs the netlist and literal table of an area map: run synth.map with map.objective = area first",
        ));
    };
    let (times, wire_map, notes) = boundary_times(ctx, snap, bit, libs, stored)?;
    let model = CellLine::new(libs, lib, map.gain, map.fanout_term);
    let load_model = (map.load_rounds > 0).then(|| model.clone().load_aware(libs, lib));
    Ok(DelayInputs {
        model,
        load_model,
        wire: wire_map,
        times,
        notes,
    })
}

/// The boundary times of every module of `bit` that the stored literal table names, read from
/// the timing provider on the netlist of `snap`; the wire model of the map and the notes of the
/// provider.
fn boundary_times(
    ctx: &mut Ctx,
    snap: &Snapshot,
    bit: &BitIr,
    libs: &sc_db::LibSet,
    stored: &StoredLitNets,
) -> Result<BoundaryTimes, Diagnostic> {
    let pk = ProviderKnobs::from_values(&ctx.env.knobs)?;
    #[allow(
        clippy::expect_used,
        reason = "the knob registry keeps synth.provider.delay and .wire to their values"
    )]
    let (delay, wire, mut wire_map) = (
        DelayMode::from_knob(&pk.delay).expect("a delay mode of the knob"),
        wire_model(&pk.wire).expect("a wire model of the knob"),
        wire_model(&pk.wire).expect("a wire model of the knob"),
    );
    // The same model in the structural load of the delay pass as in the timer of the provider.
    let tk = sc_timing::TimingKnobs::from_values(&ctx.env.knobs)?;
    let wk = sc_timing::WireKnobs::from_values(&ctx.env.knobs)?;
    if let Some((b, _)) = crate::timing::buffered::of_knobs(&ctx.env, libs, &tk, &wk)? {
        wire_map = Box::new(BufferedWire::new(wire_map, b.model));
    }
    let nets = stored.lit_nets();
    let modules: Vec<BModuleId> = bit
        .modules()
        .into_iter()
        .filter(|m| nets.module(*m).is_some())
        .collect();
    // The mapper's own delay pass costs nets without a wire under a placed model (its wire
    // model gives none); the boundary times below include the Steiner wires of the trial.
    let mut prov = super::provider::build_provider(&mut ctx.env, snap, nets, delay, wire)?;
    let mut times = Vec::with_capacity(modules.len());
    for m in modules {
        let b = prov.bounds(m, &ctx.env.job)?;
        times.push((m, ModuleTimes::from_bounds(&b)));
    }
    Ok((times, wire_map, prov.notes().to_vec()))
}

/// The times of the modules, the wire model of the map and the notes of the provider.
type BoundaryTimes = (
    Vec<(BModuleId, ModuleTimes)>,
    Box<dyn WireModel>,
    Vec<Diagnostic>,
);

/// The delay run of `map` over `times`.
fn delay_run<'a>(
    i: &'a DelayInputs,
    times: &'a [(BModuleId, ModuleTimes)],
    map: &MapKnobs,
) -> DelayRun<'a> {
    DelayRun {
        model: &i.model,
        wire: &*i.wire,
        times,
        rank: CutRank::Arrival { area_slot: true },
        relax: if map.relax == "worst" {
            Relax::Worst
        } else {
            Relax::PerOutput
        },
        load: i.load_model.as_ref().map(|m| LoadRounds {
            model: m,
            rounds: u8::try_from(map.load_rounds).unwrap_or(u8::MAX),
        }),
    }
}

/// The trial maps of `map.timer_rounds`: each maps the design on a scratch copy of the
/// database, buffers the netlist as `opt.buffer` does, times it with the NLDM timer and tightens the required time of every
/// output to the arrival of the model plus the timer slack where that is earlier ([`ModuleTimes::calibrated`]). Returns the times of the final map. The design is not changed.
fn calibrate(
    ctx: &mut Ctx,
    bit: &BitIr,
    libs: &sc_db::LibSet,
    lib: &MatchLib,
    opts: MapOpts,
    inputs: &DelayInputs,
    map: &MapKnobs,
) -> Result<Vec<(BModuleId, ModuleTimes)>, Diagnostic> {
    let pk = ProviderKnobs::from_values(&ctx.env.knobs)?;
    let mut times = inputs.times.clone();
    for _ in 0..map.timer_rounds {
        ctx.env.job.check()?;
        let mut scratch = ctx.db.fork();
        let mut t = scratch.begin();
        clear_netlist(&mut t)?;
        let mapped = {
            let run = delay_run(inputs, &times, map);
            match map_design_timed(bit, lib, libs, &opts, &mut t, Some(&run), &|_, _| {}) {
                Ok(m) => m,
                Err(diags) => {
                    drop(t);
                    return Err(fail(ctx, diags, "mapping the trial"));
                }
            }
        };
        sc_db::uniquify(&mut t).map_err(Diagnostic::from)?;
        t.set_extension(Arc::new(StoredLitNets::new(&mapped.stats.lit_nets)))
            .map_err(Diagnostic::from)?;
        let _ = t.commit("synth.map");
        // The trial netlist is buffered as the flow will buffer it (`opt.buffer`, on the scratch
        // copy: the design, the knobs and the events of the command are not touched), so the
        // timer sees the netlist the map ends as, not the unbuffered fanout.
        std::mem::swap(&mut ctx.db, &mut scratch);
        let events = std::mem::take(&mut ctx.env.events);
        let live = std::mem::replace(&mut ctx.env.live, sc_api::live::Live::none());
        let buffered = crate::opt::buffer_trial(ctx);
        ctx.env.live = live;
        ctx.env.events = events;
        std::mem::swap(&mut ctx.db, &mut scratch);
        buffered?;
        let snap = scratch.snapshot();
        #[allow(
            clippy::expect_used,
            reason = "the knob registry keeps synth.provider.wire to its values"
        )]
        let wire = wire_model(&pk.wire).expect("a wire model of the knob");
        let mut prov = super::provider::build_provider(
            &mut ctx.env,
            &snap,
            mapped.stats.lit_nets.clone(),
            DelayMode::Nldm,
            wire,
        )?;
        let s = prov.scenarios().max(1);
        let mut next = Vec::with_capacity(times.len());
        let (mut tightened, mut largest) = (0_u64, 0_i64);
        let (mut moved, mut drift) = (0_u64, 0_i64);
        for (m, prev) in &times {
            let Ok(at) = mapped.timing.binary_search_by_key(&m.raw(), |e| e.0.raw()) else {
                next.push((*m, prev.clone()));
                continue;
            };
            let ct = &mapped.timing[at].1;
            let demands: Vec<_> = ct.arrival.iter().map(|e| e.0).collect();
            let raw = prov.slack(*m, &demands, &ctx.env.job)?;
            let slack: Vec<_> = demands
                .iter()
                .zip(raw.chunks(s))
                .filter_map(|(l, c)| {
                    let w = c.iter().copied().filter(|v| !v.is_nan()).reduce(f64::min)?;
                    Some((*l, sc_synth::fs_of_ps(w)?))
                })
                .collect();
            let trial = ModuleTimes::from_bounds(&prov.bounds(*m, &ctx.env.job)?);
            let cal = prev.calibrated(ct, &slack, &trial.inputs);
            for (a, b) in prev.inputs.iter().zip(&cal.inputs) {
                if b.1 > a.1 {
                    moved += 1;
                    drift = drift.max(b.1 - a.1);
                }
            }
            for (a, b) in prev.outputs.iter().zip(&cal.outputs) {
                if b.1 < a.1 {
                    tightened += 1;
                    largest = largest.max(a.1 - b.1);
                }
            }
            next.push((*m, cal));
        }
        #[allow(
            clippy::cast_precision_loss,
            reason = "a count and a time in fs for a metric"
        )]
        {
            ctx.env
                .events
                .metric(None, "synth.map.timer_tightened", tightened as f64);
            ctx.env
                .events
                .metric(None, "synth.map.timer_shift_ps", largest as f64 / 1000.0);
            ctx.env
                .events
                .metric(None, "synth.map.timer_inputs_moved", moved as f64);
            ctx.env
                .events
                .metric(None, "synth.map.timer_drift_ps", drift as f64 / 1000.0);
        }
        times = next;
    }
    Ok(times)
}

/// The AND levels of the Bit IR, the largest over the modules (see [`Mapping::aig_levels`]):
/// one task per module on a dense index of its own nodes, an iterative walk with no export, so
/// the memory is the threads times the largest module and the result is the same at any thread
/// count.
fn aig_levels(bit: &BitIr) -> u32 {
    let modules = bit.modules();
    sc_kernel::map_range(modules.len(), |k| module_levels(bit, modules[k]))
        .into_iter()
        .max()
        .unwrap_or(0)
}

/// The levels of the AND and XOR nodes of module `m`: a source (input, register, cell or
/// instance output) is level 0, an AND is one more than its deeper operand and an XOR two more
/// (three ANDs). The nodes are looked up by ID in the sorted list of the module. A loop, which
/// the verifier refuses, would end the walk early instead of running for ever.
fn module_levels(bit: &BitIr, m: BModuleId) -> u32 {
    let nodes = bit.nodes_of(m);
    let mut level = vec![u32::MAX; nodes.len()];
    let mut deepest = 0;
    let mut stack: Vec<usize> = Vec::new();
    for start in 0..nodes.len() {
        if level[start] != u32::MAX {
            continue;
        }
        stack.push(start);
        while let Some(&i) = stack.last() {
            if stack.len() > 2 * nodes.len() + 2 {
                return deepest;
            }
            let n = nodes[i];
            let weight = match bit.node_kind(n) {
                NodeKind::And => 1,
                NodeKind::Xor => 2,
                _ => {
                    level[i] = 0;
                    stack.pop();
                    continue;
                }
            };
            let mut ready = true;
            let mut base = 0;
            for l in bit.fanins(n) {
                let Ok(j) = nodes.binary_search(&l.node()) else {
                    continue;
                };
                if level[j] == u32::MAX {
                    stack.push(j);
                    ready = false;
                } else {
                    base = base.max(level[j]);
                }
            }
            if ready {
                level[i] = base + weight;
                deepest = deepest.max(level[i]);
                stack.pop();
            }
        }
    }
    deepest
}

/// Removes the netlist of an earlier map from `t`: no top, no modules.
fn clear_netlist(t: &mut Txn<'_>) -> Result<(), Diagnostic> {
    let d = t.design();
    let live: Vec<ModuleId> = (0..d.modules.len())
        .filter(|&i| *d.modules.alive.get(i))
        .map(ModuleId::new)
        .collect();
    t.set_top(None).map_err(Diagnostic::from)?;
    t.delete_modules(&live).map_err(Diagnostic::from)?;
    Ok(())
}

/// The options of the read-back.
fn check_opts(ctx: &Ctx, check: &CheckKnobs, sat: &SatKnobs) -> CheckOpts {
    CheckOpts {
        sim_words: u32::try_from(check.sim_words).unwrap_or(u32::MAX),
        budget: Budget::conflicts(u64::try_from(sat.inproc_conflicts).unwrap_or(1)),
        escalation: u64::try_from(check.escalation_conflicts).unwrap_or(0),
        members: MEMBER_TRIES,
        local: check.local_match,
        seed: ctx.env.rng(TaskKey(0)).next_u64(),
    }
}

/// The counts of the netlist in `d`: modules, library cells, their area and names, module
/// instances, and the gates of the map record.
fn netlist_counts(d: &sc_db::Design, record: &MapRecord) -> Mapping {
    let mut out = Mapping {
        outputs_proved: None,
        outputs_unproved: None,
        outputs_different: None,
        modules: 0,
        cells: 0,
        area_um2: 0.0,
        seq_area_um2: None,
        flop_complements: None,
        gates: 0,
        flops: None,
        latches: None,
        clock_gates: None,
        fixed_cells: None,
        tri_cells: None,
        instances: 0,
        aig_levels: None,
        by_cell: BTreeMap::new(),
        relaxed: None,
        worst_arrival_ps: None,
        scope: None,
        netlist: None,
        multi: None,
    };
    out.modules = u32::try_from(
        (0..d.modules.len())
            .filter(|&i| *d.modules.alive.get(i))
            .count(),
    )
    .unwrap_or(u32::MAX);
    for i in 0..d.insts.len() {
        if !*d.insts.alive.get(i) {
            continue;
        }
        match *d.insts.master.get(i) {
            sc_db::MasterRef::Module(_) => out.instances += 1,
            sc_db::MasterRef::LibCell(c) => {
                let Some(libs) = d.libs.as_deref() else {
                    continue;
                };
                let m = libs.master(c);
                out.cells += 1;
                out.area_um2 += m.area_um2.unwrap_or(0.0);
                *out.by_cell.entry(m.name.clone()).or_default() += 1;
                if record.cell(sc_core::id::InstId::new(i)) == Some(c) {
                    out.gates += 1;
                }
            }
        }
    }
    out
}

/// `synth.map` with `map.scope = critical | noncritical`.
#[allow(
    clippy::too_many_lines,
    reason = "plan, check, store and report in order"
)]
fn run_scoped(
    ctx: &mut Ctx,
    snap: &sc_db::Snapshot,
    bit: &BitIr,
    lib: &MatchLib,
    map: &MapKnobs,
    opts: MapOpts,
    checks: Option<&CheckOpts>,
) -> Result<Mapping, Diagnostic> {
    let mut t = ctx.db.begin();
    let planned = match scoped::plan(&mut ctx.env, snap, &mut t, bit, lib, map, opts) {
        Ok(p) => p,
        Err(diags) => {
            drop(t);
            return Err(fail(ctx, diags, "mapping the scope"));
        }
    };
    let (nets, map_record, report) = match planned {
        scoped::Planned::Noop(note, rep) => {
            // No change: the transaction is dropped, so the epoch stays.
            drop(t);
            ctx.env.emit(note);
            let rows = snap
                .design
                .ext::<MapRecord>(&MAP_RECORD)
                .cloned()
                .unwrap_or_default();
            let mut out = netlist_counts(&snap.design, &rows);
            out.scope = Some(ScopeOut {
                regions: 0,
                replaced: 0,
                created: 0,
                copies: 0,
                excluded: rep.excluded,
                worst_slack_before_ps: rep.worst_slack_before_ps,
                worst_slack_after_ps: rep.worst_slack_before_ps,
            });
            out.netlist = netlist_stats(&ctx.db);
            record(ctx, &out);
            record_scope(ctx, &rep, rep.worst_slack_before_ps);
            return Ok(out);
        }
        scoped::Planned::Spliced(n, r, rep) => (n, r, rep),
    };
    for note in &report.notes {
        ctx.env.emit(note.clone());
    }
    let _check = ctx.env.live.phase("check");
    let mut counts: Option<(u64, u64, u64)> = None;
    if let Some(o) = checks {
        let charged = ctx.env.job.charge(
            u64::from(bit.node_count())
                .max(1)
                .saturating_mul(u64::from(o.sim_words)),
        );
        if let Err(e) = charged {
            drop(t);
            return Err(e);
        }
        match check_netlist_with(
            bit,
            t.design(),
            Some(&nets),
            o,
            &ctx.env.job,
            &LiveProgress(&ctx.env.live),
        ) {
            Ok(c) => {
                for note in c.notes {
                    ctx.env.emit(note);
                }
                counts = Some((c.outputs.saturating_sub(c.unproved), c.unproved, 0));
            }
            Err(diags) => {
                drop(t);
                return Err(fail(ctx, diags, "checking the netlist"));
            }
        }
    } else {
        ctx.env.emit(Diagnostic::new(
            SYN0005,
            "pass synth.map was not compared with its input",
        ));
    }
    let mut out = netlist_counts(t.design(), &map_record);
    out.outputs_proved = counts.map(|c| c.0);
    out.outputs_unproved = counts.map(|c| c.1);
    out.outputs_different = counts.map(|c| c.2);
    if let Err(e) = scoped::store(&mut t, &nets, map_record) {
        drop(t);
        return Err(e);
    }
    let _ = t.commit("synth.map");
    let after = ctx.db.snapshot();
    // The netlist is committed: a timer that fails now only leaves the slack out.
    let worst_after = scoped::provider(&mut ctx.env, &after, nets.clone())
        .and_then(|mut prov| {
            let groups = scoped::groups(&after.design, &nets)?;
            scoped::worst_gate_slack(&mut prov, &groups, &ctx.env.job)
        })
        .ok()
        .flatten();
    out.relaxed = Some(report.relaxed);
    out.scope = Some(ScopeOut {
        regions: report.regions,
        replaced: report.replaced,
        created: report.created,
        copies: report.copies,
        excluded: report.excluded,
        worst_slack_before_ps: report.worst_slack_before_ps,
        worst_slack_after_ps: worst_after,
    });
    out.netlist = netlist_stats(&ctx.db);
    record(ctx, &out);
    record_scope(ctx, &report, worst_after);
    Ok(out)
}

/// Records the counts of a scoped map as metrics, the no-op included.
fn record_scope(ctx: &mut Ctx, report: &scoped::ScopeReport, worst_after: Option<f64>) {
    for (name, v) in [
        ("regions", f64::from(report.regions)),
        ("replaced", f64::from(report.replaced)),
        ("created", f64::from(report.created)),
        ("copies", f64::from(report.copies)),
        ("excluded", f64::from(report.excluded)),
    ] {
        ctx.env
            .events
            .metric(None, &format!("synth.map.scope.{name}"), v);
    }
    if let Some(w) = worst_after {
        ctx.env
            .events
            .metric(None, "synth.map.scope.worst_slack_after_ps", w);
    }
}

/// Records the counts as metrics.
fn record(ctx: &mut Ctx, out: &Mapping) {
    for (name, v) in [
        ("modules", out.modules),
        ("cells", out.cells),
        ("gates", out.gates),
        ("instances", out.instances),
    ] {
        ctx.env
            .events
            .metric(None, &format!("synth.map.{name}"), f64::from(v));
    }
    for (name, v) in [
        ("flops", out.flops),
        ("flop_complements", out.flop_complements),
        ("latches", out.latches),
        ("clock_gates", out.clock_gates),
        ("fixed_cells", out.fixed_cells),
        ("tri_cells", out.tri_cells),
    ] {
        let Some(v) = v else { continue };
        ctx.env
            .events
            .metric(None, &format!("synth.map.{name}"), f64::from(v));
    }
    #[allow(clippy::cast_precision_loss, reason = "the counts stay far below 2^52")]
    for (name, v) in [
        ("outputs_proved", out.outputs_proved),
        ("outputs_unproved", out.outputs_unproved),
        ("outputs_different", out.outputs_different),
    ] {
        let Some(v) = v else { continue };
        ctx.env
            .events
            .metric(None, &format!("synth.map.{name}"), v as f64);
    }
    ctx.env
        .events
        .metric(None, "synth.map.area_um2", out.area_um2);
    if let Some(v) = out.seq_area_um2 {
        ctx.env.events.metric(None, "synth.map.seq_area_um2", v);
    }
    if let Some(v) = out.aig_levels {
        ctx.env
            .events
            .metric(None, "synth.map.aig_levels", f64::from(v));
    }
}

impl Command<Ctx> for MapCmd {
    type Params = MapParams;
    type Output = Mapping;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "synth.map",
            "Map the Bit IR to library cells and write the netlist",
            CommandKind::Mutation,
            Stability::Experimental,
            &[
                "map",
                "synth",
                "hier",
                "check",
                "sat",
                "opt",
                "timing",
                "wire",
                "place.global",
                "place.mlg",
                "kernel.backend.place",
            ],
            &[],
        )
        .with_description(
            "Maps the Bit IR of the design to the cells of the loaded libraries for minimum area and writes the netlist. Each module of the Bit IR becomes a module of the design with the same name, and the module hierarchy is kept (`hier.mode = keep`).\n\n\
            Flops, latches and clock gates go to library cells first; the logic a cell lacks (an enable multiplexer, a synchronous set or reset) is added as logic. Then the logic is covered by priority cuts (`map.cut_size`, `map.priority_cuts`): an area-flow pass and two exact-area passes choose a cell, a wire or an inverter for each demanded signal. A constant stays a constant net; `synth.insert_ties` places the tie cells. A cell is usable when its Liberty `dont_use` flag is off, no pattern of `synth.dont_use` matches its name and it has no special purpose. Mapping never chooses another cell.\n\n\
            Names in the netlist: a gate is `g<k>` in cover order; a flop, latch or clock gate is the element name with `_reg` put after it with its trailing selectors cut off, so `q` is `q_reg`, `q[5]` is `q_reg[5]` and `g[1].c[3]` is `g[1].c_reg[3]`; a library cell that the RTL instantiates keeps its name and its pins, which are connected by their index in the master; a tri-state port bit is driven by `<port>_tri`. A net is named after its port, or after its element, or `<instance>_<pin>`, or `n<k>` for gate `k`; port names are never taken by another net. A port with one bit that is bit 0 is a scalar port, unless the RTL declares a range for it (`logic [0:0] q`), which stays the vector bit `q[0]`. The module that no other module instantiates is the top; with several such modules the top stays unset and the warning `SYN0513` names them. The self-check below needs a top, so with several such modules the command fails with `SYN0518` while `synth.self_check` is on, and succeeds with `SYN0513` and no top when it is off.\n\n\
            With `synth.self_check` on, which is the default, the netlist is read back as a Bit IR, from the Liberty function and sequential data of each cell and from the instance names, and compared with the Bit IR it was written from on `check.sim_words` words of 64 random patterns and then by SAT within `sat.inproc_conflicts` conflicts a call, paired by name (`sc_bit::name_key`). An output that this budget leaves undecided is asked again in rounds, with the budget doubled in each round, within `check.escalation_conflicts` conflicts per module. Before SAT, a node of the netlist is matched to a node of the other side by its truth table over points already proved equal (`check.local_match`). A register is compared by its next-state value. A difference is `CHK0001` naming `synth.map`; the netlist is not committed. A netlist that cannot be read back is `SYN0514` to `SYN0525`, `SYN0540` (a net with `inout` pins that logic reads or drives) or `SYN0541`; a cell kept as it is, an instance or the ports of a module that differ from the Bit IR are `SYN0526` to `SYN0528`. An output that is not decided within these budgets is not a failure: it is a `CHK0002` warning, the netlist is committed, the warning `SYN0542` gives the count and the step reports the outputs proved, unproved and different. This is a check of our own work; sign-off is the external checker.\n\n\
            With `map.objective = delay` the command maps again over the netlist of an earlier area map (`SYN0412` without one). It times that netlist with the timing provider (`synth.provider.delay`, `synth.provider.wire` and the timer knobs) and reads the arrival at the inputs and the required time at the outputs of each module. Each cover then chooses per node the cell of least arrival, with the delay of each pin of a cell as its fitted line at the target gain `map.gain` and, with `map.fanout_term`, the delay of an ideal buffer tree on a node whose structural load exceeds that gain; outputs that miss their required time are held to their delay-optimal arrival (note `SYN0410`), or with `map.relax = worst` every output of the module is held to at least the latest delay-optimal arrival of the module when one output misses. The area-flow pass and the two exact-area passes then choose only cells that keep every node within its required time, checked after each pass (`SYN0411`). The new netlist replaces the old one in one transaction, with the same names for the same signals, and is copied by `design.uniquify` in the same transaction, so a module that the old netlist had copied keeps its copies, each with the cover of its module; the counts of the output are those of the netlist before the copies, one module each. The output adds the relaxed outputs and the latest arrival under the mapper's model.\n\n\
            With `map.scope = critical` or `noncritical` the command remaps part of the netlist of an earlier map in place (`SYN0415` without its literal table and map record). It times the netlist with the timing provider and takes the slack of each gate at its output. The selector `map.critical` picks the critical gates: `slack` those below `map.critical_slack` ps, `wns_range` those within `map.critical_range` times the worst slack of it, `percent_cells` the `map.critical_percent` percent with the worst slack. `critical` remaps those gates plus `map.scope_halo` levels of the gates that feed them; `noncritical` remaps the other gates. A gate that another step changed is never remapped: one whose master differs from the cell the map placed, one the map did not place, a buffer and a gate on the net of a buffer. The region is the logic those gates cover; it is covered for delay and then for area under the arrival at its inputs and the required time at its outputs from the provider, and spliced in one transaction: its gates are deleted, the nets read outside keep their IDs, new gates continue the names `g<k>` of the module, and every other instance keeps its ID and name. A scope with no gate changes nothing, keeps the epoch and says so in the note `SYN0414`. The self-check reads the whole netlist back. The output adds the gates replaced and made and the worst gate slack before and after; the counts of flops, latches, clock gates, fixed and tri-state cells are absent, as the splice does not change them.\n\n\
            The command fails on any error and leaves the design as it was. It does not change the Bit IR. The statistics in the output count every module instance, and `logic_depth` is the largest depth of one module: paths that cross a module boundary are not followed.",
        )
        .with_examples(const { &[
            Example::flow(
                "Lower, optimise and map a register behind a select",
                r#"[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/help/hd.sclib"] }

[[step]]
path = "rtl"
command = "rtl.read"
params = { sources = ["crates/sc-app/help/data/sel_reg.sv"], compilation_unit = "single" }

[[step]]
path = "elaborate"
command = "synth.elaborate"
params = { top = ["sel_reg"] }

[[step]]
path = "lower"
command = "synth.lower"

[[step]]
path = "opt"
command = "synth.logic_opt"

[[step]]
path = "constraints"
command = "io.read_sdc"
params = { files = ["crates/sc-app/help/data/sel_reg.sdc"] }

[[step]]
path = "map"
command = "synth.map"
"#,
            ).with_worker(),
        ]})
        .with_see_also(&["synth.logic_opt", "synth.insert_ties", "io.read_sdc"])
        .with_diagnostics(&[
            "SYN0301", "SYN0304", "SYN0401", "SYN0402", "SYN0403", "SYN0404", "SYN0405",
            "SYN0406", "SYN0407", "SYN0408", "SYN0409", "SYN0410", "SYN0411", "SYN0412", "SYN0414", "SYN0415", "SYN0416", "SYN0417", "SYN0418", "SYN0501", "SYN0537", "SYN0538", "SYN0502", "SYN0503", "SYN0504", "SYN0505",
            "SYN0005", "SYN0506", "SYN0507", "SYN0508", "SYN0509", "SYN0510", "SYN0511", "SYN0512",
            "SYN0513", "SYN0514", "SYN0515", "SYN0516", "SYN0517", "SYN0518", "SYN0540", "SYN0541",
            "SYN0520", "SYN0521", "SYN0522", "SYN0523", "SYN0524", "SYN0525", "SYN0526",
            "SYN0527", "SYN0528", "SYN0542", "CHK0001", "CHK0002", "CHK0101", "CHK0102", "CHK0103", "CHK0104", "BIT0002",
        ])
        .with_undoable(true)
        .with_cancellable(true)
        .with_phases(&["map", "check", "commit"])
        .with_optional_phases(OPTIONAL_PHASES)
        .with_progress(&[
            ("map", "modules"),
            ("flops", "modules"),
            ("modules", "modules"),
            ("check", "modules"),
            ("global", "iterations"),
            ("filler", "iterations"),
            ("cgp", "iterations"),
        ])
        .with_summary(&["synth.map.area_um2", "synth.map.instances"])
        .with_facts(
            contract("synth.map").requires,
            contract("synth.map").provides,
            contract("synth.map").invalidates,
        )
    }

    #[allow(
        clippy::too_many_lines,
        reason = "one command: knobs, map, check, commit"
    )]
    fn run(&self, ctx: &mut Ctx, _: MapParams) -> Result<Mapping, Diagnostic> {
        let map = MapKnobs::from_values(&ctx.env.knobs)?;
        let synth = SynthKnobs::from_values(&ctx.env.knobs)?;
        let check = CheckKnobs::from_values(&ctx.env.knobs)?;
        let sat = SatKnobs::from_values(&ctx.env.knobs)?;
        HierKnobs::from_values(&ctx.env.knobs)?;
        let dont_use = match DontUse::from_knobs(&ctx.env.knobs) {
            Ok(d) => d,
            Err(diags) => return Err(fail(ctx, diags, "reading synth.dont_use")),
        };
        ctx.env.job.check()?;
        let snap = ctx.db.snapshot();
        let design = &snap.design;
        let Some(bit) = design.ext::<BitIr>(&BIT) else {
            return Err(Diagnostic::new(
                SYN0506,
                "the design holds no Bit IR: run `synth.lower` first",
            ));
        };
        let Some(libs) = design.libs.as_deref() else {
            return Err(Diagnostic::new(
                SYN0507,
                "the design holds no library set: run `lib.load` first",
            ));
        };
        let lib = match MatchLib::new(libs, &dont_use) {
            Ok(l) => l,
            Err(diags) => return Err(fail(ctx, diags, "reading the usable library")),
        };
        ctx.env.job.charge(u64::from(bit.node_count()).max(1))?;
        #[allow(
            clippy::expect_used,
            reason = "the knob registry keeps map.cut_size in 2..=6, map.priority_cuts in 1..=64 and map.cost_model in its one_of list"
        )]
        let opts = MapOpts {
            cut_size: u8::try_from(map.cut_size).expect("map.cut_size is in 2..=6"),
            priority_cuts: u16::try_from(map.priority_cuts)
                .expect("map.priority_cuts is in 1..=64"),
            node_limit: MAX_NODES,
            multi_output: map.multi_output == "on",
            cost_model: CostKind::parse(&map.cost_model)
                .expect("the knob registry keeps map.cost_model in its one_of list"),
        };
        let mut opts = opts;
        if opts.multi_output && map.scope != "all" {
            opts.multi_output = false;
            // A scoped map never takes groups. The knob registry gives a default and a set value
            // alike, so no note says so: the knob help does.
        }
        if map.load_rounds > 0 && (map.scope != "all" || map.objective != "delay") {
            ctx.env.emit(Diagnostic::new(
                SYN0424,
                if map.objective == "delay" {
                    "`map.load_rounds` is above 0 and ignored: `map.scope` is not `all`; the knob acts on the map of the whole design only"
                } else {
                    "`map.load_rounds` is above 0 and ignored: `map.objective` is not `delay`; the knob acts on the delay map"
                },
            ));
        }
        if map.timer_rounds > 0 && (map.scope != "all" || map.objective != "delay") {
            ctx.env.emit(Diagnostic::new(
                SYN0425,
                if map.objective == "delay" {
                    "`map.timer_rounds` is above 0 and ignored: `map.scope` is not `all`; the knob acts on the map of the whole design only"
                } else {
                    "`map.timer_rounds` is above 0 and ignored: `map.objective` is not `delay`; the knob acts on the delay map"
                },
            ));
        }
        if map.scope != "all" {
            let checks = synth.self_check.then(|| check_opts(ctx, &check, &sat));
            return run_scoped(ctx, &snap, bit, &lib, &map, opts, checks.as_ref());
        }
        let inputs = if map.objective == "delay" {
            let _bounds = ctx.env.live.phase("bounds");
            Some(delay_inputs(ctx, &snap, bit, libs, &lib, &map)?)
        } else {
            None
        };
        let calibrated = match &inputs {
            Some(i) if map.timer_rounds > 0 => {
                let _phase = ctx.env.live.phase("calibrate");
                Some(calibrate(ctx, bit, libs, &lib, opts, i, &map)?)
            }
            _ => None,
        };
        let run = inputs
            .as_ref()
            .map(|i| delay_run(i, calibrated.as_deref().unwrap_or(&i.times), &map));
        let remap = run.is_some();
        let aig_levels = Some(aig_levels(bit));
        let mut t = ctx.db.begin();
        if remap && let Err(e) = clear_netlist(&mut t) {
            drop(t);
            return Err(e);
        }
        let mapping = ctx.env.live.phase("map");
        let progress = |d, n| ctx.env.live.progress(d, n);
        let result = map_design_live(
            bit,
            &lib,
            libs,
            &opts,
            &mut t,
            run.as_ref(),
            &progress,
            &ctx.env.live,
        );
        let mapped = match result {
            Ok(m) => m,
            Err(diags) => {
                drop(t);
                return Err(fail(ctx, diags, "mapping"));
            }
        };
        drop(mapping);
        // The netlist is written with one module per Bit IR module. The provider timed a
        // netlist without a shared module (`TIM0101`), so its copies are made again here, with
        // the names and copy links of the input (the instance with the lowest ID keeps the
        // module, as before), and every copy gets the cover of its module.
        if remap && let Err(e) = sc_db::uniquify(&mut t) {
            drop(t);
            for note in mapped.notes {
                ctx.env.emit(note);
            }
            return Err(Diagnostic::from(e));
        }
        let check_phase = ctx.env.live.phase("check");
        let mut counts: Option<(u64, u64, u64)> = None;
        if synth.self_check {
            let words = u32::try_from(check.sim_words).unwrap_or(u32::MAX);
            let opts = CheckOpts {
                sim_words: words,
                budget: Budget::conflicts(u64::try_from(sat.inproc_conflicts).unwrap_or(1)),
                escalation: u64::try_from(check.escalation_conflicts).unwrap_or(0),
                members: MEMBER_TRIES,
                local: check.local_match,
                seed: ctx.env.rng(TaskKey(0)).next_u64(),
            };
            let charged = ctx.env.job.charge(
                u64::from(bit.node_count())
                    .max(1)
                    .saturating_mul(u64::from(words)),
            );
            if let Err(e) = charged {
                drop(t);
                return Err(e);
            }
            match check_netlist_with(
                bit,
                t.design(),
                Some(&mapped.stats.lit_nets),
                &opts,
                &ctx.env.job,
                &LiveProgress(&ctx.env.live),
            ) {
                Ok(c) => {
                    for note in c.notes {
                        ctx.env.emit(note);
                    }
                    counts = Some((c.outputs.saturating_sub(c.unproved), c.unproved, 0));
                }
                Err(diags) => {
                    drop(t);
                    // The notes of the mapping (`SYN0513`) are not lost with the netlist.
                    for note in mapped.notes {
                        ctx.env.emit(note);
                    }
                    return Err(fail(ctx, diags, "checking the netlist"));
                }
            }
        } else {
            ctx.env.emit(Diagnostic::new(
                SYN0005,
                "pass synth.map was not compared with its input",
            ));
        }
        drop(check_phase);
        let s = &mapped.stats;
        let mut out = Mapping {
            outputs_proved: counts.map(|c| c.0),
            outputs_unproved: counts.map(|c| c.1),
            outputs_different: counts.map(|c| c.2),
            modules: s.modules,
            cells: s.cells(),
            area_um2: s.area_um2,
            seq_area_um2: Some(s.seq_area_um2),
            flop_complements: Some(s.flop_complements),
            gates: s.gates,
            flops: Some(s.flops),
            latches: Some(s.latches),
            clock_gates: Some(s.clock_gates),
            fixed_cells: Some(s.fixed_cells),
            tri_cells: Some(s.tri_cells),
            instances: s.instances,
            aig_levels,
            by_cell: s.by_cell.clone(),
            relaxed: inputs
                .as_ref()
                .map(|_| mapped.timing.iter().map(|(_, t)| t.relaxed).sum()),
            #[allow(
                clippy::cast_precision_loss,
                reason = "an arrival in fs is far below 2^53"
            )]
            worst_arrival_ps: inputs.as_ref().map(|_| {
                mapped
                    .timing
                    .iter()
                    .filter_map(|(_, t)| t.worst.last().copied())
                    .max()
                    .unwrap_or(0) as f64
                    / 1000.0
            }),
            scope: None,
            netlist: None,
            multi: opts.multi_output.then_some(MultiOut {
                records: mapped.pairs.records,
                groups: mapped.pairs.groups,
                chosen3: mapped.pairs.chosen3,
                chosen2: mapped.pairs.chosen2,
                cells: mapped.pairs.taken,
                cells_pairs: mapped.pairs.taken_pairs,
            }),
        };
        // The literal table, for the hints of `synth.check` and later readers.
        let commit = ctx.env.live.phase("commit");
        if let Err(e) = t
            .set_extension(Arc::new(StoredLitNets::new(&s.lit_nets)))
            .and_then(|()| t.set_extension(Arc::new(MapRecord::new(&s.record))))
        {
            drop(t);
            return Err(Diagnostic::from(e));
        }
        let _ = t.commit("synth.map");
        drop(commit);
        out.netlist = netlist_stats(&ctx.db);
        record(ctx, &out);
        // The bytes of the cuts, the candidates and the tables of the area cover for each node
        // they are sized by (a delay map reports none).
        if mapped.pairs.cover_nodes > 0 {
            #[allow(clippy::cast_precision_loss, reason = "a byte count is far below 2^53")]
            ctx.env.events.metric(
                None,
                "synth.map.cover_bytes_per_node",
                mapped.pairs.cover_bytes as f64 / mapped.pairs.cover_nodes as f64,
            );
        }
        // The exact passes in rounds (a pool of more than one thread): what each did.
        for (k, r) in mapped.exact.iter().enumerate() {
            if r.rounds == 0 {
                continue;
            }
            #[allow(clippy::cast_precision_loss, reason = "a count is far below 2^53")]
            for (name, v) in [
                ("visits", r.visits),
                ("rounds", r.rounds),
                ("reevaluations", r.reevaluations),
                ("changed", r.changed),
                ("reads_total", r.reads_total),
                ("reads_max", r.reads_max),
                ("cost_total", r.cost_total),
                ("cost_max", r.cost_max),
            ] {
                ctx.env
                    .events
                    .metric(None, &format!("synth.map.exact_{}_{name}", k + 1), v as f64);
            }
        }
        if opts.multi_output {
            let p = &mapped.pairs;
            #[allow(
                clippy::cast_precision_loss,
                reason = "a count of records is far below 2^53"
            )]
            for (name, v) in [
                ("pair_records", p.records),
                ("pair_groups", p.groups),
                ("pairs_3", p.chosen3),
                ("pairs_2", p.chosen2),
                ("cells_multi", p.taken),
                ("cells_multi_pairs", p.taken_pairs),
                ("group_ties", p.ties),
            ] {
                // The delay cover keeps no tie count.
                if name == "group_ties" && map.objective == "delay" {
                    continue;
                }
                ctx.env
                    .events
                    .metric(None, &format!("synth.map.{name}"), v as f64);
            }
        }
        if let Some(i) = inputs {
            if let (Some(r), Some(w)) = (out.relaxed, out.worst_arrival_ps) {
                ctx.env
                    .events
                    .metric(None, "synth.map.relaxed", f64::from(r));
                ctx.env.events.metric(None, "synth.map.worst_arrival_ps", w);
            }
            for note in i.notes {
                ctx.env.emit(note);
            }
        }
        for note in mapped.notes {
            ctx.env.emit(note);
        }
        Ok(out)
    }
}
