//! `synth.map`: the Bit IR mapped to library cells and written as the netlist.
//!
//! The command maps the sequential elements, covers the logic and writes the netlist in one
//! pass on the snapshot, and opens its transaction only for the write, so a failure of any
//! step leaves the design as it was.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Registry as _, Stability};
use sc_api::diag::Diagnostic;
use sc_api::knob::Knobs;
use sc_bit::BModuleId;
use sc_bit::{BIT, BitIr, MAX_NODES, NodeKind};
use sc_check::{CheckKnobs, CheckOpts, MEMBER_TRIES};
use sc_kernel::{Ctx, TaskKey};
use sc_sat::{Budget, SatKnobs};
use sc_synth::LiveProgress;
use sc_synth::codes::{SYN0005, SYN0414, SYN0506, SYN0507, SYN0546};
use sc_synth::net_region::design_gates;
use sc_synth::{
    DontUse, HierKnobs, LIT_NETS, MapKnobs, MapOpts, MatchLib, ProviderKnobs, StoredLitNets,
    SynthKnobs, check_netlist_with, map_design_live,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::rtl::contract;
use super::scoped;
use super::stats::{NetlistStats, netlist_stats};
use crate::builtin::fail;
use crate::dft::DftKnobs;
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
    /// With `dft.scan` on: the flops mapped to a scan cell. Absent with `dft.scan` off.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scan_mapped: Option<u32>,
    /// With `dft.scan` on: the flops with no scan cell that took a multiplexer in front of the
    /// data pin (`SYN1303`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scan_mux: Option<u32>,
    /// With `dft.scan` on: the flops that `dft.exclude` left plain (`SYN1301`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scan_excluded_user: Option<u32>,
    /// With `dft.scan` on: the flops with no scan cell that stayed plain because
    /// `dft.no_scan_twin` is `exclude` (`SYN1302`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scan_no_twin: Option<u32>,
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
    /// With `map.scope = critical` or `noncritical`: the module outputs of the region covers
    /// whose delay-optimal arrival misses their required time, held to that arrival.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub relaxed: Option<u32>,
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
    /// The regions whose cover is the cells they have: not spliced.
    pub unchanged: u32,
    /// The regions left as they are because they touch a constant net.
    pub constant_left: u32,
    /// The cells with two outputs the splices took out, net of those they made.
    pub multi_output_replaced: u32,
    /// The worst slack of a gate before the map, in ps, under the provider.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worst_slack_before_ps: Option<f64>,
    /// The worst slack of a gate after the splice, in ps, under a refreshed provider.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worst_slack_after_ps: Option<f64>,
}

struct MapCmd;

/// The phases only some runs open: the scope path, the trial placement, and the
/// passes inside `map` (see `sc_synth::map_design_live`).
const OPTIONAL_PHASES: &[&str] = &[
    "region_gates",
    "bounds",
    "grow",
    "import",
    "cover",
    "splice",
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

/// The options of the read-back.
pub(crate) fn check_opts(ctx: &Ctx, check: &CheckKnobs, sat: &SatKnobs) -> CheckOpts {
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
/// instances, and the gates a region may take (`net_region::design_gates`).
fn netlist_counts(d: &sc_db::Design, fixed: &BTreeSet<String>) -> Mapping {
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
        scan_mapped: None,
        scan_mux: None,
        scan_excluded_user: None,
        scan_no_twin: None,
        fixed_cells: None,
        tri_cells: None,
        instances: 0,
        aig_levels: None,
        by_cell: BTreeMap::new(),
        relaxed: None,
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
            }
        }
    }
    out.gates = design_gates(d, fixed).map_or(0, |g| {
        u32::try_from(g.iter().map(|x| x.1.len()).sum::<usize>()).unwrap_or(u32::MAX)
    });
    out
}

/// What the one round of a scoped map left.
#[allow(clippy::large_enum_variant, reason = "one value per command")]
enum Done {
    /// Nothing changed.
    Noop(sc_synth::rewrite::ScopeReport),
    /// The netlist was committed: the report, and the counts of the netlist as spliced.
    Spliced(sc_synth::rewrite::ScopeReport, Mapping),
}

/// The one round of a scoped map, for the round driver: no sizing, a judge that keeps, and the
/// outcome of the command.
struct MapRound<'a> {
    prov: &'a mut crate::NetlistTiming,
    st: &'a mut sc_synth::rewrite::EngineState,
    map: &'a MapKnobs,
    fixed: &'a BTreeSet<String>,
    checks_on: bool,
    done: Option<Done>,
}

impl sc_synth::rewrite::RoundHooks for MapRound<'_> {
    fn parts(
        &mut self,
    ) -> (
        &mut dyn sc_synth::rewrite::RoundTiming,
        &mut sc_synth::rewrite::EngineState,
    ) {
        (&mut *self.prov, &mut *self.st)
    }

    fn notes(
        &mut self,
        env: &mut sc_kernel::Env,
        why: Option<&sc_synth::rewrite::NoopWhy>,
        rep: &sc_synth::rewrite::ScopeReport,
    ) {
        use sc_synth::rewrite::NoopWhy;
        let map = self.map;
        let none = |what: String| {
            Diagnostic::new(
                SYN0414,
                format!(
                    "map.scope = {} with map.critical = {}: {what}; the netlist is unchanged",
                    map.scope, map.critical,
                ),
            )
        };
        match why {
            Some(NoopWhy::NoGate(gates)) => env.emit(
                none(format!("no gate is in the scope ({gates} gates)")).with_payload(
                    serde_json::json!({
                        "scope": map.scope, "critical": map.critical, "gates": gates,
                    }),
                ),
            ),
            Some(NoopWhy::NoRegion) => {
                env.emit(none("no region could be read".to_owned()));
            }
            Some(NoopWhy::Unchanged) | None => {}
        }
        for n in &rep.notes {
            env.emit(n.clone());
        }
        if why.is_none() && !self.checks_on {
            env.emit(Diagnostic::new(
                SYN0005,
                "pass synth.map was not compared with its input",
            ));
        }
    }

    fn before_commit(
        &mut self,
        t: &mut sc_db::Txn<'_>,
        rep: &sc_synth::rewrite::ScopeReport,
    ) -> Result<(), Diagnostic> {
        let out = netlist_counts(t.design(), self.fixed);
        // The splices reuse freed nets, so the literal table of an earlier map is out of date.
        t.remove_extension(&LIT_NETS);
        self.done = Some(Done::Spliced(rep.clone(), out));
        Ok(())
    }

    fn committed(&mut self, _: &mut Ctx) -> Result<(), Diagnostic> {
        // The provider is behind the netlist now: the manager makes it again, and the value
        // goes when the slack is read.
        Ok(())
    }

    fn replan(
        &mut self,
        _: &sc_synth::rewrite::NoopWhy,
        _: &sc_synth::rewrite::ScopeReport,
        _: u64,
    ) -> Option<u64> {
        None
    }

    fn no_edit(
        &mut self,
        _: &mut Ctx,
        _: u32,
        _: Option<&sc_synth::rewrite::NoopWhy>,
        rep: &sc_synth::rewrite::ScopeReport,
    ) {
        self.done = Some(Done::Noop(rep.clone()));
    }

    fn after_splice(
        &mut self,
        _: &mut Ctx,
        _: &mut sc_kernel::Analyses,
        _: &mut sc_synth::rewrite::RoundEdit<'_>,
    ) -> Result<sc_synth::rewrite::Flow, Diagnostic> {
        Ok(sc_synth::rewrite::Flow::Judge)
    }

    fn judge(
        &mut self,
        _: &mut Ctx,
        _: &mut sc_kernel::Analyses,
    ) -> Result<sc_synth::rewrite::Verdict, Diagnostic> {
        Ok(sc_synth::rewrite::Verdict::Keep)
    }

    fn kept(
        &mut self,
        _: &mut Ctx,
        _: &mut sc_kernel::Analyses,
        _: &mut sc_synth::rewrite::RoundEdit<'_>,
    ) -> Result<sc_synth::rewrite::Next, Diagnostic> {
        Ok(sc_synth::rewrite::Next::Go)
    }

    fn undone(
        &mut self,
        _: &mut Ctx,
        _: &mut sc_synth::rewrite::RoundEdit<'_>,
    ) -> Result<sc_synth::rewrite::Next, Diagnostic> {
        Ok(sc_synth::rewrite::Next::Stop("undone"))
    }
}

/// `synth.map` with `map.scope = critical | noncritical`, on the analyses of the session.
fn run_scoped(
    ctx: &mut Ctx,
    snap: &sc_db::Snapshot,
    bit: &BitIr,
    lib: &MatchLib,
    map: &MapKnobs,
    opts: &MapOpts,
    checks: Option<&CheckOpts>,
) -> Result<Mapping, Diagnostic> {
    let mut an = sc_kernel::take(&mut ctx.env);
    let r = scoped_with(ctx, &mut an, snap, bit, lib, map, opts, checks);
    sc_kernel::put_back(&mut ctx.env, an, r)
}

/// [`run_scoped`] with the analyses taken out of the environment.
#[allow(
    clippy::too_many_lines,
    clippy::too_many_arguments,
    reason = "plan, check, store and report in order"
)]
fn scoped_with(
    ctx: &mut Ctx,
    an: &mut sc_kernel::Analyses,
    snap: &sc_db::Snapshot,
    bit: &BitIr,
    lib: &MatchLib,
    map: &MapKnobs,
    opts: &MapOpts,
    checks: Option<&CheckOpts>,
) -> Result<Mapping, Diagnostic> {
    let (mut prov, mut st) = match scoped::prepare(ctx, an, snap, bit) {
        Ok(x) => x,
        Err(d) => return Err(fail(ctx, vec![d], "mapping the scope")),
    };
    // The regions are checked one by one before the commit (`SYN0429`), not the whole netlist.
    let fixed = sc_synth::rewrite::fixed_names(bit);
    let mut hooks = MapRound {
        prov: &mut prov,
        st: &mut st,
        map,
        fixed: &fixed,
        checks_on: checks.is_some(),
        done: None,
    };
    if let Err(e) = scoped::run(ctx, an, lib, map, opts, checks, &mut hooks) {
        return Err(match e {
            sc_synth::rewrite::RoundError::Round(diags) => fail(ctx, diags, "mapping the scope"),
            sc_synth::rewrite::RoundError::Hook(d) => d,
        });
    }
    // Every end of the loop calls a hook that sets it.
    let done = hooks
        .done
        .take()
        .unwrap_or_else(|| Done::Noop(sc_synth::rewrite::ScopeReport::default()));
    let (report, mut out) = match done {
        Done::Noop(rep) => {
            // No change: the transaction was dropped, so the epoch stays.
            let mut out = netlist_counts(&snap.design, &fixed);
            out.scope = Some(ScopeOut {
                regions: rep.regions,
                replaced: 0,
                created: 0,
                unchanged: rep.unchanged,
                constant_left: rep.constant_left,
                multi_output_replaced: 0,
                worst_slack_before_ps: rep.worst_slack_before_ps,
                worst_slack_after_ps: rep.worst_slack_before_ps,
            });
            out.netlist = netlist_stats(&ctx.db);
            record(ctx, &out);
            record_scope(ctx, &rep, rep.worst_slack_before_ps);
            an.give_back(&ctx.db, st);
            an.give_back(&ctx.db, prov);
            return Ok(out);
        }
        Done::Spliced(rep, out) => (rep, out),
    };
    let after = ctx.db.snapshot();
    st.at(after.epoch);
    // The netlist is committed: a timer that fails now only leaves the slack out.
    // The provider of the plan is behind the netlist now: the manager makes it again (and never
    // holds two), and the value goes when the slack is read.
    an.give_back(&ctx.db, prov);
    an.give_back(&ctx.db, st);
    let knobs = ctx.env.knobs.clone();
    let worst_after = match an.lease::<crate::NetlistTiming>(
        &ctx.db,
        &mut ctx.env,
        crate::ProviderScope::Synth,
        knobs,
    ) {
        Ok(mut p) => {
            let w = scoped::worst_gate_slack(&mut p, &after.design, &fixed, &ctx.env.job)
                .ok()
                .flatten();
            an.discard(p);
            w
        }
        Err(_) => None,
    };
    out.relaxed = Some(report.relaxed);
    out.scope = Some(ScopeOut {
        regions: report.regions,
        replaced: report.replaced,
        created: report.created,
        unchanged: report.unchanged,
        constant_left: report.constant_left,
        multi_output_replaced: report.multi_output_replaced(),
        worst_slack_before_ps: report.worst_slack_before_ps,
        worst_slack_after_ps: worst_after,
    });
    out.netlist = netlist_stats(&ctx.db);
    record(ctx, &out);
    record_scope(ctx, &report, worst_after);
    Ok(out)
}

/// Records the counts of a scoped map as metrics, the no-op included.
fn record_scope(ctx: &mut Ctx, report: &sc_synth::rewrite::ScopeReport, worst_after: Option<f64>) {
    for (name, v) in [
        ("regions", f64::from(report.regions)),
        ("replaced", f64::from(report.replaced)),
        ("created", f64::from(report.created)),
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
        ("scan_mapped", out.scan_mapped),
        ("scan_mux", out.scan_mux),
        ("scan_excluded_user", out.scan_excluded_user),
        ("scan_no_twin", out.scan_no_twin),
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
                "dft",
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
            "Maps the Bit IR of the design to the cells of the loaded libraries for minimum area and writes the netlist. Each module of the Bit IR becomes a module of the design with the same name, and the module hierarchy is kept.\n\n\
            Flops, latches and clock gates go to library cells first; the logic a cell lacks (an enable multiplexer, a synchronous set or reset) is added as logic. Then the logic is covered by priority cuts (`map.cut_size`, `map.priority_cuts`): an area-flow pass and two exact-area passes choose a cell, a wire or an inverter for each demanded signal. A constant stays a constant net; `synth.insert_ties` places the tie cells. A cell is usable when its Liberty `dont_use` flag is off, no pattern of `synth.dont_use` matches its name and it has no special purpose. Mapping never chooses another cell.\n\n\
            Names in the netlist: a gate is `g<k>` in cover order; a flop, latch or clock gate is the element name with `_reg` put after it with its trailing selectors cut off, so `q` is `q_reg`, `q[5]` is `q_reg[5]` and `g[1].c[3]` is `g[1].c_reg[3]`; a library cell that the RTL instantiates keeps its name and its pins, which are connected by their index in the master; a tri-state port bit is driven by `<port>_tri`. A net is named after its port, or after its element, or `<instance>_<pin>`, or `n<k>` for gate `k`; port names are never taken by another net. A port with one bit that is bit 0 is a scalar port, unless the RTL declares a range for it (`logic [0:0] q`), which stays the vector bit `q[0]`. The module that no other module instantiates is the top; with several such modules the top stays unset and the warning `SYN0513` names them. The self-check below needs a top, so with several such modules the command fails with `SYN0518` while `synth.self_check` is on, and succeeds with `SYN0513` and no top when it is off.\n\n\
            With `synth.self_check` on, which is the default, the netlist is read back as a Bit IR, from the Liberty function and sequential data of each cell and from the instance names, and compared with the Bit IR it was written from on `check.sim_words` words of 64 random patterns and then by SAT within `sat.inproc_conflicts` conflicts a call, paired by name (`sc_bit::name_key`). An output that this budget leaves undecided is asked again in rounds, with the budget doubled in each round, within `check.escalation_conflicts` conflicts per module. Before SAT, a node of the netlist is matched to a node of the other side by its truth table over points already proved equal (`check.local_match`). A register is compared by its next-state value. A difference is `CHK0001` naming `synth.map`; the netlist is not committed. A netlist that cannot be read back is `SYN0514` to `SYN0525`, `SYN0540` (a net with `inout` pins that logic reads or drives) or `SYN0541`; a cell kept as it is, an instance or the ports of a module that differ from the Bit IR are `SYN0526` to `SYN0528`. An output that is not decided within these budgets is not a failure: it is a `CHK0002` warning, the netlist is committed, the warning `SYN0542` gives the count and the step reports the outputs proved, unproved and different. This is a check of our own work; sign-off is the external checker.\n\n\
            With `map.scope = critical` or `noncritical` the command remaps part of the netlist in place (read from the netlist as it is now, so it works after `design.flatten`, a resize or a buffer step). It times the netlist with the timing provider and takes the slack of each gate at its output. The selector `map.critical` picks the critical gates: `slack` those below `map.critical_slack` ps, `wns_range` (the default) those within an epsilon of the worst slack, none when the worst slack is met, and the epsilon is `map.critical_range` times the magnitude of the worst slack (no timer error is measured; the note is `SYN0461` when the knob is given and `SYN0465` when it is not); `percent_cells` takes the `map.critical_percent` percent of gates with the worst slack. `critical` remaps those gates plus `map.scope_halo` levels of the gates that feed them; `noncritical` remaps the other gates. A gate is a library cell named `g<k>` (after the last `/` of a flattened name) whose Liberty function is a truth table, not a buffer, not a tie cell and not a cell the RTL instantiated; a buffer is a leaf of a region, and a gate that was resized or swapped is read as it is now. A region is a connected set of these gates, cut into parts of at most `map.region_cost` where it is larger; it is the logic those gates compute; it is covered for delay and then for area under the arrival at its inputs and the required time at its outputs from the provider, and spliced in one transaction: its gates are deleted, the nets read outside keep their IDs (an output the cover makes equal to a leaf, to another output, to the complement of one of them or to a constant is driven by a buffer, the smallest usable buffer by area and then name; a region that needs a buffer when the libraries have no usable one is left as it is, warning `SYN0431`), new gates continue the names `g<k>` of the module, and every other instance keeps its ID and name. A scope with no gate changes nothing, keeps the epoch and says so in the note `SYN0414`. With `synth.self_check` each region is read from the netlist again after its splice, before the commit, and compared with the region before it on random patterns (`SYN0429`); no output is proved. The output adds the gates replaced and made and the worst gate slack before and after; the counts of flops, latches, clock gates, fixed and tri-state cells are absent, as the splice does not change them.\n\n\
            With `dft.scan` on, the flops map to scan cells of the libraries, so the area and the timing of the mapping are those of the scan cell that a scan chain uses: the scan enable pin is held at its inactive value, the scan in pin at 0, and the rest of the cell is the flop it would be without the scan part. Only the flops `dft.exclude` does not name are mapped this way. A flop that no scan cell of the libraries fits (one with an asynchronous control that no scan cell has) follows `dft.no_scan_twin`: with `mux`, which is the default, it maps as a plain flop with a library 2-input multiplexer in front of its data pin, a cell named `<flop>_scanmux` with its select and second input at 0 (an AND-OR cell with the complement of the select on its own pin where the libraries have no multiplexer); with `exclude` it stays a plain flop. Each flop left out is counted in a note with the first names: `SYN1301` for `dft.exclude`, `SYN1302` for no scan cell with `exclude`, `SYN1303` for the multiplexers; `SYN1306` lists the patterns of `dft.exclude` that match no flop; `SYN1304` is the error when a multiplexer is needed and the libraries have none. The output counts the flops in each class (`scan_mapped`, `scan_mux`, `scan_excluded_user`, `scan_no_twin`). A netlist with a scan cell whose scan enable is at its inactive value is read back as the plain flop, so the self-check of this step and `synth.check` compare the netlist with the design as without `dft.scan`. Off, which is the default, the mapping and the netlist are as without the knob.\n\n\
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
            "OPT0090", "SYN0301", "SYN0304", "SYN0401", "SYN0402", "SYN0403", "SYN0404", "SYN0405",
            "SYN0406", "SYN0407", "SYN0408", "SYN0409", "SYN0411", "SYN0414", "SYN0461", "SYN0465", "SYN0416", "SYN0418", "SYN0501", "SYN0428", "SYN0429", "SYN0432", "SYN0433", "SYN0431", "SYN0538", "SYN0502", "SYN0503", "SYN0504", "SYN0505",
            "SYN0005", "SYN0506", "SYN0507", "SYN0508", "SYN0509", "SYN0510", "SYN0511", "SYN0512",
            "SYN0513", "SYN0514", "SYN0515", "SYN0516", "SYN0517", "SYN0518", "SYN0540", "SYN0541",
            "SYN0520", "SYN0521", "SYN0522", "SYN0523", "SYN0524", "SYN0525", "SYN0526",
            "SYN0527", "SYN0528", "SYN0542", "SYN1301", "SYN1302", "SYN1303", "SYN1304", "SYN1305", "SYN1306", "SYN1307", "SYN1308", "SYN1309", "CHK0001", "CHK0002", "CHK0101", "CHK0102", "CHK0103", "CHK0104", "BIT0002",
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
        let dft = DftKnobs::from_values(&ctx.env.knobs)?;
        let scan = match crate::dft::scan_map(&dft) {
            Ok(s) => s,
            Err(diags) => return Err(fail(ctx, diags, "reading dft.exclude")),
        };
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
            reason = "the knob registry keeps map.cut_size in 2..=6, map.priority_cuts in 1..=64"
        )]
        let opts = MapOpts {
            cut_size: u8::try_from(map.cut_size).expect("map.cut_size is in 2..=6"),
            priority_cuts: u16::try_from(map.priority_cuts)
                .expect("map.priority_cuts is in 1..=64"),
            node_limit: MAX_NODES,
            multi_output: map.multi_output == "on",
            scan,
            exact_passes: 2,
        };
        if map.scope != "all" {
            let checks = synth.self_check.then(|| check_opts(ctx, &check, &sat));
            return run_scoped(ctx, &snap, bit, &lib, &map, &opts, checks.as_ref());
        }
        let aig_levels = Some(aig_levels(bit));
        let mut t = ctx.db.begin();
        let mapping = ctx.env.live.phase("map");
        let progress = |d, n| ctx.env.live.progress(d, n);
        let result = map_design_live(bit, &lib, libs, &opts, &mut t, &progress, &ctx.env.live);
        let mapped = match result {
            Ok(m) => m,
            Err(diags) => {
                drop(t);
                return Err(fail(ctx, diags, "mapping"));
            }
        };
        drop(mapping);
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
            scan_mapped: opts.scan.is_some().then_some(mapped.scan.mapped),
            scan_mux: opts.scan.is_some().then_some(mapped.scan.mux),
            scan_excluded_user: opts.scan.is_some().then_some(mapped.scan.excluded_user),
            scan_no_twin: opts.scan.is_some().then_some(mapped.scan.no_twin),
            fixed_cells: Some(s.fixed_cells),
            tri_cells: Some(s.tri_cells),
            instances: s.instances,
            aig_levels,
            by_cell: s.by_cell.clone(),
            relaxed: None,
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
        // The boundary nets of the arithmetic regions by role. A role literal is a demand of
        // the cover, so its net exists; a constant has none and the port holds its value.
        for (bm, r, ports) in bit.arith_regions() {
            if r.raw() >= t.design().dp_regions.len() || !t.design().dp_regions.is_alive(r) {
                continue;
            }
            let Some(nets) = s.lit_nets.module(bm) else {
                continue;
            };
            // The net of a role is the net of its literal, or the net of the complement when the
            // cover made the signal in the other polarity (the port says so). A constant has no
            // net: the port holds its value. Any other signal must have a net.
            let mut v = Vec::with_capacity(ports.len());
            for &(role, l) in ports {
                if l.node().raw() == 0 {
                    v.push((role, None, l.is_compl()));
                    continue;
                }
                let found = nets
                    .net(l)
                    .map(|n| (n, false))
                    .or_else(|| nets.net(l.not()).map(|n| (n, true)));
                // A node whose function is constant has no net: the port holds its value.
                if found.is_none()
                    && let Some(&value) = s.constants.get(&(bm.raw(), l.raw()))
                {
                    v.push((role, None, value));
                    continue;
                }
                let Some((n, inverted)) = found else {
                    drop(t);
                    return Err(Diagnostic::new(
                        SYN0546,
                        format!(
                            "the signal of the role {role:?} of the arithmetic region {r} has no net in the netlist"
                        ),
                    ));
                };
                v.push((role, Some(n), inverted));
            }
            if let Err(e) = t.set_dp_ports(r, v) {
                drop(t);
                return Err(Diagnostic::from(e));
            }
        }
        if let Err(e) = t.set_extension(Arc::new(StoredLitNets::new(&s.lit_nets))) {
            drop(t);
            return Err(Diagnostic::from(e));
        }
        let _ = t.commit("synth.map");
        drop(commit);
        out.netlist = netlist_stats(&ctx.db);
        record(ctx, &out);
        // The bytes of the cuts, the candidates and the tables of the area cover for each node
        // they are sized by.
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
                ctx.env
                    .events
                    .metric(None, &format!("synth.map.{name}"), v as f64);
            }
        }
        for note in mapped.notes {
            ctx.env.emit(note);
        }
        Ok(out)
    }
}
