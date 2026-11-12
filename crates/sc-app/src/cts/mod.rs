//! The clock tree commands: `cts.check` and `cts.build` (`build.rs`, `commit.rs`, `cmd.rs`, on
//! the builders of `sc-cts`), and on the record of `sc-ctree` `cts.adopt`, `cts.report`,
//! `cts.remove`, and the user data `cts.group`, `cts.balance_point` and `cts.exclude`.

use std::sync::Arc;

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Registry as _, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_api::knob::Knobs;
use sc_ctree::{ClockSource, ClockTreeRecord};
use sc_kernel::{Backend, Ctx};
use sc_timing::{Timer, TimingKnobs, WireKnobs};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::registry::Registry;

mod accept;
mod build;
mod cmd;
mod commit;
mod refine;
#[cfg(test)]
mod tests;

/// Adds the clock tree commands to `reg`.
pub(crate) fn add_all(reg: &mut Registry) {
    reg.add(Box::new(cmd::CheckCmd));
    reg.add(Box::new(cmd::BuildCmd));
    reg.add(Box::new(refine::RefineCmd));
    reg.add(Box::new(AdoptCmd));
    reg.add(Box::new(ReportCmd));
    reg.add(Box::new(RemoveCmd));
    reg.add(Box::new(GroupCmd));
    reg.add(Box::new(BalancePointCmd));
    reg.add(Box::new(ExcludeCmd));
}

/// The flow of the examples: a placed netlist with a buffered clock tree and its constraints,
/// adopted.
macro_rules! placed_flow {
    () => {
        r#"[knobs.diag.policy]
TIM0304 = "allow"
TIM0509 = "allow"

[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/help/hd.sclib"] }

[[step]]
path = "netlist"
command = "io.read_verilog"
params = { files = ["crates/sc-app/help/data/clock_tree.v"] }

[[step]]
path = "constraints"
command = "io.read_sdc"
params = { files = ["crates/sc-app/help/data/clock_tree.sdc"] }

[[step]]
path = "floorplan"
command = "floorplan.init"
params = { utilisation = 0.3, aspect_ratio = 1.0, core_margin_um = 2.0, site = "unithd", io_layers_horizontal = ["met3"], io_layers_vertical = ["met2"] }

[[step]]
path = "global"
command = "place.global"
params = { init = "center" }

[[step]]
path = "legalize"
command = "place.legalize"
params = { scope = "all" }

[[step]]
path = "adopt"
command = "cts.adopt"
params = {}
"#
    };
}

/// The flow of the examples with one more step.
macro_rules! flow_then {
    ($path:literal, $cmd:literal) => {
        flow_then!($path, $cmd, "")
    };
    ($path:literal, $cmd:literal, $params:literal) => {
        concat!(
            placed_flow!(),
            "\n[[step]]\npath = \"",
            $path,
            "\"\ncommand = \"",
            $cmd,
            "\"\nparams = { ",
            $params,
            " }\n"
        )
    };
}

/// The record of the committed design, or an empty one.
fn record_of(ctx: &Ctx) -> ClockTreeRecord {
    ClockTreeRecord::of(&ctx.db.snapshot().design)
        .cloned()
        .unwrap_or_default()
}

/// The clocks of the constraints and their sources, through the timer's resolution: each
/// source vertex by its flat name.
fn clock_sources(ctx: &mut Ctx) -> Result<Vec<ClockSource>, Diagnostic> {
    ctx.env.backend("sta", &[Backend::Cpu])?;
    let knobs = TimingKnobs::from_values(&ctx.env.knobs)?;
    let wire = WireKnobs::from_values(&ctx.env.knobs)?;
    let snap = ctx.db.snapshot();
    let (timer, notes) = Timer::new(&snap, &knobs, &wire, &ctx.env.job)?;
    for n in notes {
        ctx.env.emit(n);
    }
    Ok(sources_of(&snap, &timer))
}

/// The clocks of `timer` and their sources in the design of `snap`.
fn sources_of(snap: &sc_db::Snapshot, timer: &Timer) -> Vec<ClockSource> {
    let mut named: Vec<(String, Vec<String>)> = Vec::new();
    for c in &timer.resolved().clocks {
        named.push((
            c.name.clone(),
            c.sources.iter().map(|&v| timer.name(v)).collect(),
        ));
    }
    let all: Vec<String> = named.iter().flat_map(|(_, s)| s.iter().cloned()).collect();
    let found = sc_ctree::netlist::resolve_names(&snap.design, &all);
    let mut out = Vec::new();
    for (clock, srcs) in named {
        if srcs.is_empty() {
            out.push(ClockSource {
                clock: clock.clone(),
                obj: None,
            });
        }
        for s in srcs {
            out.push(ClockSource {
                clock: clock.clone(),
                obj: found.get(&s).copied(),
            });
        }
    }
    out
}

/// The parameters of `cts.adopt`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AdoptParams {}

/// The counts of the trees of a record.
#[derive(Debug, Serialize, JsonSchema)]
pub struct Counts {
    /// Trees: one per clock source and one per gate output.
    pub trees: u64,
    /// Nodes of all trees.
    pub nodes: u64,
    /// Sinks.
    pub sinks: u64,
    /// Gates.
    pub gates: u64,
    /// Buffers and inverters.
    pub repeaters: u64,
}

fn counts(rec: &ClockTreeRecord) -> Counts {
    let mut c = Counts {
        trees: rec.trees().len() as u64,
        nodes: rec.node_count(),
        sinks: 0,
        gates: 0,
        repeaters: 0,
    };
    for t in rec.trees() {
        for i in 0..t.len() {
            match t.role(i) {
                sc_ctree::Role::Sink => c.sinks += 1,
                sc_ctree::Role::Gate => c.gates += 1,
                r if r.is_repeater() => c.repeaters += 1,
                _ => {}
            }
        }
    }
    c
}

struct AdoptCmd;

impl Command<Ctx> for AdoptCmd {
    type Params = AdoptParams;
    type Output = Counts;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "cts.adopt",
            "Record the clock trees already in the netlist",
            CommandKind::Mutation,
            Stability::Experimental,
            &["timing", "wire", "kernel.backend.sta"],
            &[],
        )
        .with_description(
            "Derives the clock tree record (the extension `ctree`) from the clock network of the netlist, for example a tree that another tool built. Each clock of the constraints that is defined on a pin or port starts a tree at the net it drives. The trace follows the net through buffers and inverters; every other load ends the tree: a register clock pin or any other pin or output port is a sink, and a clock gate or a plain gate is a gate, whose output starts a tree below. A repeater whose output is the source of another clock is a gate too. Each node keeps its role, parent, place (the centre of its pin) and the net it drives; repeaters are marked as owned, so `cts.remove` takes them out.\n\n\
            The design must be flat (`CTR0001`). A clock without a source has no tree (note `CTR0005`), nor has a clock on an output port, a load of its net (note `CTR0009`); without any clock with a source the command fails (`CTR0004`), and it fails when every source is an output port (`CTR0010`). A source that drives no net is `CTR0002`, a trace that reaches a net twice `CTR0003`. Trees of one level are traced in parallel; the record is the same at any thread count. The skew groups, balance points and exceptions of a record before are kept. A failed run changes nothing.\n\n\
            It provides the fact `clock_tree`. Transactions keep the record up to date: resizes, moves, repeaters added or taken out and sinks that come or go. An edit the record cannot follow drops the trees with the note `CTR0101`; global placement, detailed placement and legalisation of every cell drop them with `CTR0102`. The metrics are `cts.adopt.trees`, `cts.adopt.sinks` and `cts.adopt.repeaters`.",
        )
        .with_examples(const { &[Example::flow("Record the clock tree of a placed netlist", placed_flow!())] })
        .with_see_also(&["cts.report", "cts.remove", "cts.group"])
        .with_diagnostics(&["CTR0001", "CTR0002", "CTR0003", "CTR0004", "CTR0005", "CTR0006", "CTR0009", "CTR0010"])
        .with_undoable(true)
        .with_summary(&["cts.adopt.trees", "cts.adopt.sinks"])
        .with_facts(
            &[Fact::Library, Fact::Netlist, Fact::Constraints, Fact::Placed],
            &[Fact::ClockTree],
            &[],
        )
    }

    fn run(&self, ctx: &mut Ctx, _: AdoptParams) -> Result<Counts, Diagnostic> {
        let sources = clock_sources(ctx)?;
        let user = record_of(ctx).user_arc();
        let snap = ctx.db.snapshot();
        let a = sc_ctree::adopt(&snap.design, &sources, user)?;
        ctx.env.job.charge(a.record.node_count())?;
        for n in a.notes {
            ctx.env.emit(n);
        }
        let c = counts(&a.record);
        let mut t = ctx.db.begin();
        t.set_extension(Arc::new(a.record))?;
        let _ = t.commit("cts.adopt");
        #[allow(clippy::cast_precision_loss, reason = "a count for a metric")]
        let mut metric = |name: &str, v: u64| ctx.env.events.metric(None, name, v as f64);
        metric("cts.adopt.trees", c.trees);
        metric("cts.adopt.sinks", c.sinks);
        metric("cts.adopt.repeaters", c.repeaters);
        Ok(c)
    }
}

/// The parameters of `cts.report`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReportParams {}

/// One tree of the report.
#[derive(Debug, Serialize, JsonSchema)]
pub struct TreeOut {
    /// The root: the clock source, or the output of the gate of the tree above.
    pub root: String,
    /// The clocks of the tree.
    pub clocks: Vec<String>,
    /// The input pin of the gate of the tree above, if any.
    pub parent_gate: Option<String>,
    /// `adopted`, or the builder that made the tree.
    pub builder: String,
    /// The most repeaters and gates from the root to a leaf.
    pub levels: u32,
    /// Sinks.
    pub sinks: u64,
    /// Gates.
    pub gates: u64,
    /// Buffers.
    pub buffers: u64,
    /// Inverters.
    pub inverters: u64,
    /// Repeaters that `cts.remove` takes out.
    pub owned: u64,
    /// Nets the tree drives.
    pub nets: u64,
    /// The planned wire of the tree in database units.
    pub wire_dbu: i64,
    /// The longest planned wire from the root to a leaf, in database units.
    pub max_path_dbu: i64,
    /// The shortest planned wire from the root to a leaf, in database units.
    pub min_path_dbu: i64,
    /// The wire of the nets of the tree as Steiner trees over the places of their nodes (the
    /// driver and the loads of each net, Steiner points left out), in database units: one
    /// measure for every tree, built or adopted.
    pub steiner_wire_dbu: i64,
    /// The library area of the repeaters in um^2.
    pub repeater_area_um2: f64,
    /// The latency of each clock of the tree over the register sinks of the tree, from the
    /// latencies of `timing.clock_latency`; empty when the timer is not available (`CTR0303`, `CTR0305`).
    pub latency: Vec<TreeLatency>,
}

/// The nodes of one unit of the parallel passes of the report over the trees.
pub(crate) const UNIT_NODES: u32 = 1024;

/// The units of work of the passes over the nodes of the trees: `(tree, first node, end)`,
/// at most [`UNIT_NODES`] nodes each and never across a tree, in tree and node order. A node
/// is a pin of one net, so the cost of a unit follows its node count whatever the size of the
/// tree: a large tree is many units and the threads share it.
fn node_units(trees: &[Arc<sc_ctree::Tree>]) -> Vec<(u32, u32, u32)> {
    let mut out = Vec::new();
    for (k, t) in (0_u32..).zip(trees) {
        let mut lo = 0;
        while lo < t.len() {
            let hi = t.len().min(lo.saturating_add(UNIT_NODES));
            out.push((k, lo, hi));
            lo = hi;
        }
    }
    out
}

/// The Steiner wire of the nets driven by the nodes `nodes` of `t` and the areas of the
/// repeaters among them, in node order.
fn tree_extra(
    d: &sc_db::Design,
    t: &sc_ctree::Tree,
    nodes: std::ops::Range<u32>,
    knobs: &sc_steiner::SteinerKnobs,
    lut: &sc_steiner::Lut,
) -> (i64, Vec<f64>) {
    let mut wire = 0;
    let mut area = Vec::new();
    for i in nodes {
        let role = t.role(i);
        if role.is_repeater()
            && let sc_ctree::Obj::Pin(p) = t.obj(i)
            && let Some((m, _, _)) = build::master_pin(d, p)
        {
            area.push(m.area_um2.unwrap_or(0.0));
        }
        if !role.drives() {
            continue;
        }
        // The loads of the net of node `i`: its descendants through Steiner points.
        let mut pins = vec![(t.at(i), 0u32)];
        let mut stack: Vec<u32> = t.children(i).collect();
        while let Some(c) = stack.pop() {
            if t.role(c) == sc_ctree::Role::Steiner {
                stack.extend(t.children(c));
            } else {
                pins.push((t.at(c), u32::try_from(pins.len()).unwrap_or(u32::MAX)));
            }
        }
        if pins.len() > 1 {
            wire += sc_steiner::steiner(&pins, knobs, lut).length();
        }
    }
    (wire, area)
}

/// The Steiner wire and the repeater area of each tree of `rec`, in tree order. The units are
/// those of [`node_units`]; the areas of a tree are summed in node order, so the sum does not
/// depend on the units or the threads. Memory: the areas of the repeaters.
///
/// # Errors
/// The error of the parallel map.
fn trees_extra(
    d: &sc_db::Design,
    rec: &ClockTreeRecord,
    knobs: &sc_steiner::SteinerKnobs,
    lut: &sc_steiner::Lut,
) -> Result<Vec<(i64, f64)>, Diagnostic> {
    let trees = rec.trees();
    let units = node_units(trees);
    let parts = sc_kernel::try_map(&units, |_, &(k, lo, hi)| {
        Ok(tree_extra(d, &trees[k as usize], lo..hi, knobs, lut))
    })?;
    let mut out = vec![(0_i64, 0.0_f64); trees.len()];
    for (&(k, _, _), (wire, area)) in units.iter().zip(parts) {
        let o = &mut out[k as usize];
        o.0 += wire;
        for a in area {
            o.1 += a;
        }
    }
    Ok(out)
}

/// The latency of one clock over the sinks of one tree.
#[derive(Debug, Serialize, JsonSchema)]
pub struct TreeLatency {
    /// The clock.
    pub clock: String,
    /// Whether the clock is propagated at every sink of the tree.
    pub propagated: bool,
    /// The register sinks of the tree the clock reaches.
    pub sinks: u64,
    /// The smallest and largest latency and their difference for the rising edge at the
    /// pins; `null` when no sink has one.
    pub rise: Option<crate::timing::clocks::GlobalOut>,
    /// The same for the falling edge at the pins.
    pub fall: Option<crate::timing::clocks::GlobalOut>,
}

/// The latency of the clocks of each tree of `rec` over its sinks, by the timer of the
/// committed design; `None` when the design has no constraints (note `CTR0303`) or the timer
/// cannot be built or updated (note `CTR0305`).
///
/// # Errors
/// The error of the parallel map over the trees.
fn tree_latency(
    ctx: &mut Ctx,
    rec: &ClockTreeRecord,
) -> Result<Option<Vec<Vec<TreeLatency>>>, Diagnostic> {
    let snap = ctx.db.snapshot();
    if snap.design.constraints.cmds.is_empty() {
        ctx.env.emit(Diagnostic::new(
            sc_ctree::codes::NO_LATENCY,
            "the report gives no latency or skew: the design has no constraints",
        ));
        return Ok(None);
    }
    // On a served view the latency comes from the served timer: its clock values are those of a
    // clock network timer bit for bit (the same pre-pass), and nothing is built.
    if let Some(model) = crate::timing::served_model(ctx) {
        let Ok(mut t) = crate::served_timing::TimerModel::lease(model) else {
            return Err(Diagnostic::new(
                crate::codes::SERVED_TIMER_BUSY,
                "the timer of the served view is in use by another request; ask again",
            ));
        };
        let sinks = t.clock_latency(&ctx.env.job)?;
        return tree_latencies(&*t, &sinks, rec.trees()).map(Some);
    }
    // The latency of real trees: a report never reads the buffered-net model.
    let mut t = match crate::timing::clock_network_timer(ctx) {
        Ok(t) => t,
        Err(e) => {
            ctx.env.emit(Diagnostic::new(
                sc_ctree::codes::NO_TIMER,
                format!(
                    "the report gives no latency or skew: the timer cannot be built: {}: {}",
                    e.code().as_str(),
                    e.message
                ),
            ));
            return Ok(None);
        }
    };
    let update = ctx.env.live.phase("update");
    let sinks = t.latency(&ctx.env.job);
    drop(update);
    let sinks = match sinks {
        Ok(s) => s,
        Err(e) => {
            ctx.env.emit(Diagnostic::new(
                sc_ctree::codes::NO_TIMER,
                format!(
                    "the report gives no latency or skew: the timer cannot be updated: {}: {}",
                    e.code().as_str(),
                    e.message
                ),
            ));
            return Ok(None);
        }
    };
    for n in t.notes() {
        ctx.env.emit(n);
    }
    tree_latencies(&t, &sinks, rec.trees()).map(Some)
}

/// What [`tree_latencies`] reads of a timer: the clock network timer of `cts.report` or the
/// full timer of the server. Both give the same values bit for bit.
pub(crate) trait ClockQuery: Sync {
    /// The vertex of a pin of a cell or a port of the top module, by its ID.
    fn obj_vertex(&self, obj: sc_ctree::Obj) -> Option<sc_timing::VertexId>;
    /// The clock of the constraints with this name.
    fn clock_id(&self, name: &str) -> Option<sc_timing::ClockId>;
    /// The global skew over `sinks`.
    fn skew_of(
        &self,
        sinks: &[&sc_timing::skew::SinkLatency],
    ) -> [Option<sc_timing::skew::GlobalSkew>; 2];
    /// The name of a vertex.
    fn vertex_name(&self, v: sc_timing::VertexId) -> String;
}

impl ClockQuery for sc_timing::skew::ClockNetworkTimer {
    fn obj_vertex(&self, obj: sc_ctree::Obj) -> Option<sc_timing::VertexId> {
        match obj {
            sc_ctree::Obj::Pin(p) => self.pin_vertex(p),
            sc_ctree::Obj::Port(p) => self.port_vertex(p),
            sc_ctree::Obj::Point => None,
        }
    }
    fn clock_id(&self, name: &str) -> Option<sc_timing::ClockId> {
        self.clock(name)
    }
    fn skew_of(
        &self,
        sinks: &[&sc_timing::skew::SinkLatency],
    ) -> [Option<sc_timing::skew::GlobalSkew>; 2] {
        self.global_skew(sinks)
    }
    fn vertex_name(&self, v: sc_timing::VertexId) -> String {
        self.name(v)
    }
}

impl ClockQuery for Timer {
    fn obj_vertex(&self, obj: sc_ctree::Obj) -> Option<sc_timing::VertexId> {
        match obj {
            sc_ctree::Obj::Pin(p) => self.pin_vertex(p),
            sc_ctree::Obj::Port(p) => self.port_vertex(p).map(sc_timing::VertexId),
            sc_ctree::Obj::Point => None,
        }
    }
    fn clock_id(&self, name: &str) -> Option<sc_timing::ClockId> {
        crate::timing::clocks::clock_of(self, name).ok()
    }
    fn skew_of(
        &self,
        sinks: &[&sc_timing::skew::SinkLatency],
    ) -> [Option<sc_timing::skew::GlobalSkew>; 2] {
        self.global_skew(sinks)
    }
    fn vertex_name(&self, v: sc_timing::VertexId) -> String {
        self.name(v)
    }
}

/// The latency of each clock of each tree of `rec` over the register sinks of the tree, from
/// `sinks` (sorted by vertex, as `Timer::clock_latency` gives them), in tree order.
///
/// The work is split by cost, never by tree: the sink pins of all trees are found in the units
/// of [`node_units`], sorted by (tree, vertex) in parallel, matched with `sinks` in units of
/// [`UNIT_NODES`] pins (a binary search each), and the global skew of a tree and clock is a
/// fixed-tree reduction over its sinks. What stays serial is the loop over the trees and their
/// clocks, a few steps each. Memory: the sink pins and the matched sinks of all trees, at most
/// the nodes of the record and the entries of `sinks`.
///
/// # Errors
/// The error of the parallel map.
pub(crate) fn tree_latencies(
    t: &dyn ClockQuery,
    sinks: &[sc_timing::skew::SinkLatency],
    trees: &[Arc<sc_ctree::Tree>],
) -> Result<Vec<Vec<TreeLatency>>, Diagnostic> {
    use sc_timing::skew::{SinkKind, SinkLatency};
    let units = node_units(trees);
    let found = sc_kernel::try_map(&units, |_, &(k, lo, hi)| {
        let tree = &trees[k as usize];
        Ok((lo..hi)
            .filter(|&i| tree.role(i) == sc_ctree::record::Role::Sink)
            .filter_map(|i| t.obj_vertex(tree.obj(i)).map(|v| (k, v)))
            .collect::<Vec<_>>())
    })?;
    let mut pins: Vec<(u32, sc_timing::VertexId)> = found.concat();
    sc_kernel::sort_by_key(&mut pins, |&p| p);
    pins.dedup();
    // The register sinks at each pin, as (tree, index in `sinks`): sorted by tree, and within
    // a tree in the order of `sinks`, which is by vertex.
    let starts: Vec<usize> = (0..pins.len()).step_by(UNIT_NODES as usize).collect();
    let matched = sc_kernel::try_map(&starts, |_, &lo| {
        let hi = pins.len().min(lo + UNIT_NODES as usize);
        let mut out = Vec::new();
        for &(k, v) in &pins[lo..hi] {
            let a = sinks.partition_point(|s| s.pin < v);
            let b = sinks.partition_point(|s| s.pin <= v);
            out.extend(
                (a..b)
                    .filter(|&i| sinks[i].kind == SinkKind::Register)
                    .map(|i| (k, i)),
            );
        }
        Ok(out)
    })?;
    let at: Vec<(u32, usize)> = matched.concat();
    let mut out = Vec::with_capacity(trees.len());
    for (k, tree) in (0_u32..).zip(trees) {
        let range = at.partition_point(|x| x.0 < k)..at.partition_point(|x| x.0 <= k);
        let mut per = Vec::new();
        for name in &tree.meta().clocks {
            let Some(c) = t.clock_id(name) else {
                continue;
            };
            let starts: Vec<usize> = range.clone().step_by(UNIT_NODES as usize).collect();
            let mine: Vec<&SinkLatency> = sc_kernel::try_map(&starts, |_, &lo| {
                let hi = range.end.min(lo + UNIT_NODES as usize);
                Ok(at[lo..hi]
                    .iter()
                    .map(|&(_, i)| &sinks[i])
                    .filter(|s| s.clock == c)
                    .collect::<Vec<_>>())
            })?
            .concat();
            let propagated = sc_kernel::tree_reduce(
                &mine,
                UNIT_NODES as usize,
                |chunk| chunk.iter().all(|s| s.propagated),
                |a, b| a && b,
            )
            .unwrap_or(false);
            let g = t.skew_of(&mine);
            per.push(TreeLatency {
                clock: name.clone(),
                propagated,
                sinks: mine.len() as u64,
                rise: g[0]
                    .as_ref()
                    .map(|x| crate::timing::clocks::global_out_named(&|v| t.vertex_name(v), x)),
                fall: g[1]
                    .as_ref()
                    .map(|x| crate::timing::clocks::global_out_named(&|v| t.vertex_name(v), x)),
            });
        }
        out.push(per);
    }
    Ok(out)
}

/// The output of `cts.report`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct ReportOut {
    /// The trees in record order: roots on pins by pin ID, then roots on ports.
    pub trees: Vec<TreeOut>,
    /// The most repeaters and gates from a root to a leaf over all trees: the largest `levels`
    /// (a gate counts as a level, as a buffer does).
    pub buffer_levels: u32,
    /// The largest latency over the register sinks of all trees, clocks and both edges, in ps
    /// (the insertion delay); `null` when no tree has a latency (`CTR0303`, `CTR0305`).
    pub insertion_delay_max_ps: Option<f64>,
}

struct ReportCmd;

impl Command<Ctx> for ReportCmd {
    type Params = ReportParams;
    type Output = ReportOut;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "cts.report",
            "Report the clock trees of the record",
            CommandKind::Query,
            Stability::Experimental,
            &["timing", "wire", "kernel.backend.sta"],
            &[],
        )
        .with_description(
            "Gives the figures of each tree of the clock tree record: its root, clocks and builder, the levels (the most repeaters and gates from the root to a leaf), the sinks, gates, buffers and inverters, the nets it drives, and its planned wire: the total, and the longest and shortest from the root to a leaf, each the rectilinear distance between the places of the nodes plus the detours. As a measure that does not depend on how the tree was made, the report also gives the wire of each net of the tree as a Steiner tree over the places of its driver and loads (`steiner_wire_dbu`, the trees of the timer's default settings) and the library area of the repeaters.\n\n\
            For each clock of a tree it gives the smallest and largest latency over the register sinks of the tree and their difference, for the rising and the falling edge at the pins: the latencies of `timing.clock_latency` (propagated delays for a propagated clock, the latency of the constraints for an ideal one), from a timer built on the committed design with the `timing` and `wire` knobs. The values are those of a full timer. Its build is that of a full timer and gives the same notes, also on data nets and endpoints; only the Steiner wires and the update are scoped to the clock network: no wire on a data net and no data pass, so the notes of the update count the clock network only, and a pin on a data net with no location does not stop the report, while `timing.clock_skew` gives `TIM0401` for it. A pin on a net of the clock network with no location is `CTR0305`. Without constraints the report has no latency (note `CTR0303`); when the timer cannot be built or updated it has none either, and the note `CTR0305` gives the error of the timer. A design without a live record is `CTR0201`; a live record with no tree gives an empty list (note `CTR0306`). The metrics are `cts.report.trees`, `cts.report.levels` (the most of any tree), `cts.report.sinks` and `cts.report.wire_dbu`. `buffer_levels` is the largest `levels` of any tree, `insertion_delay_max_ps` the largest latency of any clock and edge over the register sinks of all trees (`null` without latency). It changes nothing.",
        )
        .with_examples(const { &[Example::flow("Report the adopted clock tree", flow_then!("report", "cts.report"))] })
        .with_see_also(&["cts.adopt", "cts.remove", "timing.clock_latency", "timing.clock_skew"])
        .with_diagnostics(&["CTR0201", "CTR0303", "CTR0305", "CTR0306"])
        .with_summary(&["cts.report.levels", "cts.report.sinks"])
        .with_optional_phases(&["build", "update"])
        .with_serving(sc_api::command::Serving::WithTimer)
        .with_facts(&[Fact::Netlist, Fact::ClockTree], &[], &[])
    }

    fn run(&self, ctx: &mut Ctx, _: ReportParams) -> Result<ReportOut, Diagnostic> {
        let snap = ctx.db.snapshot();
        let rec = ClockTreeRecord::of(&snap.design)
            .cloned()
            .unwrap_or_default();
        let reps = sc_ctree::report::report(&snap.design, &rec)?;
        ctx.env.job.charge(rec.node_count())?;
        let lat = if reps.is_empty() {
            ctx.env.emit(Diagnostic::new(
                sc_ctree::codes::REPORT_NO_TREES,
                "the clock tree record holds no tree: the report has no latency or skew",
            ));
            None
        } else {
            tree_latency(ctx, &rec)?
        };
        let latency: Vec<Vec<TreeLatency>> =
            lat.unwrap_or_else(|| reps.iter().map(|_| Vec::new()).collect());
        let levels = reps.iter().map(|r| r.levels).max().unwrap_or(0);
        let sinks: u64 = reps.iter().map(|r| r.sinks).sum();
        let wire: i64 = reps.iter().map(|r| r.wire_dbu).sum();
        #[allow(clippy::cast_precision_loss, reason = "counts for metrics")]
        {
            let ev = &mut ctx.env.events;
            ev.metric(None, "cts.report.trees", reps.len() as f64);
            ev.metric(None, "cts.report.levels", f64::from(levels));
            ev.metric(None, "cts.report.sinks", sinks as f64);
            ev.metric(None, "cts.report.wire_dbu", wire as f64);
        }
        let lut = sc_steiner::Lut::load()?;
        let sk = sc_timing::wire::steiner_knobs(&TimingKnobs::default());
        let extra = trees_extra(&snap.design, &rec, &sk, lut)?;
        // Serial: one step per tree and clock, not per node.
        let insertion_delay_max_ps = latency
            .iter()
            .flatten()
            .flat_map(|l| [&l.rise, &l.fall])
            .flatten()
            .map(|g| g.max_latency)
            .reduce(f64::max);
        let mut latency = latency.into_iter();
        Ok(ReportOut {
            buffer_levels: levels,
            insertion_delay_max_ps,
            trees: reps
                .into_iter()
                .zip(extra)
                .map(|(r, (steiner_wire_dbu, repeater_area_um2))| TreeOut {
                    root: r.root,
                    clocks: r.clocks,
                    parent_gate: r.parent_gate,
                    builder: r.builder,
                    levels: r.levels,
                    sinks: r.sinks,
                    gates: r.gates,
                    buffers: r.buffers,
                    inverters: r.inverters,
                    owned: r.owned,
                    nets: r.nets,
                    wire_dbu: r.wire_dbu,
                    max_path_dbu: r.max_path_dbu,
                    min_path_dbu: r.min_path_dbu,
                    steiner_wire_dbu,
                    repeater_area_um2,
                    latency: latency.next().unwrap_or_default(),
                })
                .collect(),
        })
    }
}

/// The parameters of `cts.remove`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RemoveParams {}

/// The output of `cts.remove`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct RemoveOut {
    /// Repeaters taken out.
    pub repeaters: u64,
    /// Nets deleted: those the repeaters drove.
    pub nets: u64,
    /// Pins and ports put on the net of the nearest driver that stays.
    pub moved: u64,
}

struct RemoveCmd;

impl Command<Ctx> for RemoveCmd {
    type Params = RemoveParams;
    type Output = RemoveOut;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "cts.remove",
            "Take the repeaters of the clock trees out",
            CommandKind::Mutation,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_description(
            "Takes every owned repeater of the clock tree record out of the netlist, deletes the nets they drove and puts each pin and port behind them on the net of the nearest driver that stays: for an adopted tree, the clock source or the gate output. Gates, sinks and repeaters the record does not own stay. The record keeps its user data and holds no trees afterwards; the fact `clock_tree` is lost.\n\n\
            A pin behind an odd number of removed inverters would see the inverted clock, so the command refuses (`CTR0202`) and changes nothing. A design without live trees is `CTR0201`. All edits are one transaction, so undo brings the trees back.",
        )
        .with_examples(const { &[Example::flow("Take an adopted clock tree out", flow_then!("remove", "cts.remove"))] })
        .with_see_also(&["cts.adopt", "cts.report"])
        .with_diagnostics(&["CTR0201", "CTR0202"])
        .with_undoable(true)
        .with_summary(&["cts.remove.repeaters"])
        .with_facts(&[Fact::Netlist], &[], &[Fact::ClockTree, Fact::Parasitics, Fact::GlobalRouted])
    }

    fn run(&self, ctx: &mut Ctx, _: RemoveParams) -> Result<RemoveOut, Diagnostic> {
        let snap = ctx.db.snapshot();
        let rec = ClockTreeRecord::of(&snap.design)
            .cloned()
            .unwrap_or_default();
        let plan = sc_ctree::remove::plan(&snap.design, &rec)?;
        ctx.env.job.charge(rec.node_count())?;
        let mut t = ctx.db.begin();
        sc_ctree::remove::apply(&mut t, &rec, &plan)?;
        let _ = t.commit("cts.remove");
        let out = RemoveOut {
            repeaters: plan.insts.len() as u64,
            nets: plan.nets.len() as u64,
            moved: (plan.pins.len() + plan.ports.len()) as u64,
        };
        #[allow(clippy::cast_precision_loss, reason = "a count for a metric")]
        ctx.env
            .events
            .metric(None, "cts.remove.repeaters", out.repeaters as f64);
        Ok(out)
    }
}

/// The parameters of `cts.group`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GroupParams {
    /// The name of the skew group; a group of that name is replaced.
    pub name: String,
    /// The pins (`instance/pin`) and ports of the group.
    pub pins: Vec<String>,
    /// The skew target of the group in ps; none when not given.
    pub target_skew_ps: Option<f64>,
}

/// The output of the user data commands.
#[derive(Debug, Serialize, JsonSchema)]
pub struct UserOut {
    /// Skew groups in the record.
    pub groups: u64,
    /// Balance points in the record.
    pub balance_points: u64,
    /// Exceptions in the record.
    pub exclude: u64,
}

fn set_user(ctx: &mut Ctx, rec: ClockTreeRecord, label: &str) -> Result<UserOut, Diagnostic> {
    let u = rec.user();
    let out = UserOut {
        groups: u.groups.len() as u64,
        balance_points: u.balance_points.len() as u64,
        exclude: u.exclude.len() as u64,
    };
    let mut t = ctx.db.begin();
    t.set_extension(Arc::new(rec))?;
    let _ = t.commit(label);
    Ok(out)
}

struct GroupCmd;

impl Command<Ctx> for GroupCmd {
    type Params = GroupParams;
    type Output = UserOut;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "cts.group",
            "Set a skew group of the clock trees",
            CommandKind::Mutation,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_description(concat!(
            "Sets the skew group `name` to the pins `pins`: the sinks the tree builder balances together, with the skew target `target_skew_ps` when it is given. A group of the same name is replaced. An empty name or no pin is `CTR0304`; a target that is not a finite number of at least 0 is `CTR0302`.",
            "\n\nThe user data lives in the clock tree record by pin name, so it outlives `cts.adopt`, `cts.remove` and the trees being dropped; every step after it hashes it with the design. A name that is no pin of a cell of the top module and no port of it is `CTR0301`, and nothing changes."
        ))
        .with_examples(const { &[Example::flow("Group two registers", flow_then!("group", "cts.group", "name = \"core\", pins = [\"f0/CLK\", \"f1/CLK\"], target_skew_ps = 10.0"))] })
        .with_see_also(&["cts.balance_point", "cts.exclude", "cts.adopt"])
        .with_diagnostics(&["CTR0301", "CTR0302", "CTR0304"])
        .with_plain_strings(&["name", "pins"])
        .with_undoable(true)
        .with_facts(&[Fact::Netlist, Fact::Constraints], &[], &[])
    }

    fn run(&self, ctx: &mut Ctx, p: GroupParams) -> Result<UserOut, Diagnostic> {
        let rec = record_of(ctx);
        let snap = ctx.db.snapshot();
        let rec =
            sc_ctree::user::set_group(&snap.design, &rec, &p.name, &p.pins, p.target_skew_ps)?;
        set_user(ctx, rec, "cts.group")
    }
}

/// The parameters of `cts.balance_point`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BalancePointParams {
    /// The pin (`instance/pin`) or port treated as a sink.
    pub pin: String,
    /// The latency the pin needs on top of the tree, in ps (for example the clock latency
    /// inside a macro).
    pub offset_ps: f64,
}

struct BalancePointCmd;

impl Command<Ctx> for BalancePointCmd {
    type Params = BalancePointParams;
    type Output = UserOut;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "cts.balance_point",
            "Set a balance point of the clock trees",
            CommandKind::Mutation,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_description(concat!(
            "Makes `pin` a balance point: the tree builder treats it as a sink that needs `offset_ps` of latency on top of the tree. A balance point on the same pin is replaced. An offset that is not a finite number is `CTR0302`.",
            "\n\nThe user data lives in the clock tree record by pin name, so it outlives `cts.adopt`, `cts.remove` and the trees being dropped; every step after it hashes it with the design. A name that is no pin of a cell of the top module and no port of it is `CTR0301`, and nothing changes."
        ))
        .with_examples(const { &[Example::flow("A balance point with an offset", flow_then!("balance", "cts.balance_point", "pin = \"f2/CLK\", offset_ps = 25.0"))] })
        .with_see_also(&["cts.group", "cts.exclude"])
        .with_diagnostics(&["CTR0301", "CTR0302"])
        .with_plain_strings(&["pin"])
        .with_undoable(true)
        .with_facts(&[Fact::Netlist, Fact::Constraints], &[], &[])
    }

    fn run(&self, ctx: &mut Ctx, p: BalancePointParams) -> Result<UserOut, Diagnostic> {
        let rec = record_of(ctx);
        let snap = ctx.db.snapshot();
        let rec = sc_ctree::user::set_balance_point(&snap.design, &rec, &p.pin, p.offset_ps)?;
        set_user(ctx, rec, "cts.balance_point")
    }
}

/// The parameters of `cts.exclude`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExcludeParams {
    /// The pins (`instance/pin`) and ports left out of balancing.
    pub pins: Vec<String>,
}

struct ExcludeCmd;

impl Command<Ctx> for ExcludeCmd {
    type Params = ExcludeParams;
    type Output = UserOut;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "cts.exclude",
            "Leave pins out of clock balancing",
            CommandKind::Mutation,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_description(concat!(
            "Adds `pins` to the exceptions: sinks that the tree builder reaches but does not balance. Pins already listed stay listed once.",
            "\n\nThe user data lives in the clock tree record by pin name, so it outlives `cts.adopt`, `cts.remove` and the trees being dropped; every step after it hashes it with the design. A name that is no pin of a cell of the top module and no port of it is `CTR0301`, and nothing changes."
        ))
        .with_examples(const { &[Example::flow("Leave a register out", flow_then!("exclude", "cts.exclude", "pins = [\"f3/CLK\"]"))] })
        .with_see_also(&["cts.group", "cts.balance_point"])
        .with_diagnostics(&["CTR0301"])
        .with_plain_strings(&["pins"])
        .with_undoable(true)
        .with_facts(&[Fact::Netlist, Fact::Constraints], &[], &[])
    }

    fn run(&self, ctx: &mut Ctx, p: ExcludeParams) -> Result<UserOut, Diagnostic> {
        let rec = record_of(ctx);
        let snap = ctx.db.snapshot();
        let rec = sc_ctree::user::add_exclude(&snap.design, &rec, &p.pins)?;
        set_user(ctx, rec, "cts.exclude")
    }
}
