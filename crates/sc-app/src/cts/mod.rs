//! The clock tree commands: `cts.check` and `cts.build` (`build.rs`, `commit.rs`, `cmd.rs`, on
//! the builders of `sc-cts`), and on the record of `sc-ctree` `cts.adopt`, `cts.report`,
//! `cts.remove`, and the user data `cts.group`, `cts.balance_point` and `cts.exclude`.

use std::sync::Arc;

use craft_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use craft_api::diag::Diagnostic;
use craft_api::fact::Fact;
use craft_api::knob::Knobs;
use craft_kernel::{Backend, Ctx};
use sc_ctree::{ClockSource, ClockTreeRecord};
use sc_timing::{Timer, TimingKnobs, WireKnobs};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

mod accept;
mod annotate;
#[cfg(test)]
mod annotate_tests;
mod attr;
mod build;
mod close;
mod cmd;
mod commit;
mod cut;
mod gates;
mod model;
mod network;
mod refine;
mod sites;
#[cfg(test)]
mod tests;
pub mod tiles;
mod trial;

/// Adds the clock tree commands to `reg`.
pub(crate) fn add_all(reg: &mut dyn craft_api::command::Registry<craft_kernel::Ctx>) {
    reg.add(Box::new(cmd::CheckCmd));
    reg.add(Box::new(cmd::BuildCmd));
    reg.add(Box::new(annotate::AnnotateCmd));
    reg.add(Box::new(refine::RefineCmd));
    reg.add(Box::new(AdoptCmd));
    reg.add(Box::new(ReportCmd));
    reg.add(Box::new(RemoveCmd));
    reg.add(Box::new(GroupCmd));
    reg.add(Box::new(BalancePointCmd));
    reg.add(Box::new(ExcludeCmd));
}

/// The script of the examples: the notes of the timer that the small design raises allowed, a
/// placed netlist with a buffered clock tree and its constraints, adopted.
macro_rules! placed_flow {
    () => {
        r"knob set diag.policy {TIM0304 allow TIM0509 allow}
lib.load -corner tt -sclib out/help/hd.sclib -label load
io.read_verilog -files crates/sc-app/help/data/clock_tree.v -label netlist
io.read_sdc -files crates/sc-app/help/data/clock_tree.sdc -label constraints
floorplan.init -utilisation 0.3 \
    -aspect_ratio 1.0 \
    -core_margin_um 2.0 \
    -site unithd \
    -io_layers_horizontal met3 \
    -io_layers_vertical met2 \
    -label floorplan
place.global -init center -label global
place.legalize -scope all -label legalize
cts.adopt -label adopt
"
    };
}

/// The script of the examples with one more step.
macro_rules! flow_then {
    ($path:literal, $cmd:literal) => {
        concat!(placed_flow!(), $cmd, " -label ", $path, "\n")
    };
    ($path:literal, $cmd:literal, $params:literal) => {
        concat!(placed_flow!(), $cmd, " ", $params, " -label ", $path, "\n")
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
fn sources_of(snap: &craft_db::Snapshot, timer: &Timer) -> Vec<ClockSource> {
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
            &["timing", "wire", "route.estimate", "kernel.backend.sta"],
            &[],
        )
        .with_description(
            "Derives the clock tree record (the extension `ctree`) from the clock network of the netlist, for example a tree that another tool built. Each clock of the constraints that is defined on a pin or port starts a tree at the net it drives. The trace follows the net through buffers and inverters; every other load ends the tree: a register clock pin or any other pin or output port is a sink, and a clock gate or a plain gate that leads to a clock pin is a gate, whose output starts a tree below. The input of a plain gate that leads to no clock pin is a sink, since the clock is data from there on. A repeater whose output is the source of another clock is a gate too. Each node keeps its role, parent, place (the centre of its pin) and the net it drives; repeaters are marked as owned, so `cts.remove` takes them out.\n\n\
            The design must be flat (`CTR0001`). A clock without a source has no tree (note `CTR0005`), nor has a clock on an output port, a load of its net (note `CTR0009`); without any clock with a source the command fails (`CTR0004`), and it fails when every source is an output port (`CTR0010`). A source that drives no net is `CTR0002`, a trace that reaches a net twice `CTR0003`. Trees of one level are traced in parallel; the record is the same at any thread count. The skew groups, balance points and exceptions of a record before are kept. A failed run changes nothing.\n\n\
            It needs a placed design (the fact `placed`), because a node keeps the place of its pin; right after synthesis it fails with `APP0701`. It provides the fact `clock_tree`. Transactions keep the record up to date: resizes, moves, repeaters added or taken out and sinks that come or go. An edit the record cannot follow drops the trees with the note `CTR0101`; global placement, detailed placement and legalisation of every cell drop them with `CTR0102`. The metrics are `cts.adopt.trees`, `cts.adopt.sinks` and `cts.adopt.repeaters`.",
        )
        .with_examples(const { &[Example::script("Record the clock tree of a placed netlist", placed_flow!())] })
        .with_see_also(&["cts.report", "cts.remove", "cts.group"])
        .with_diagnostics(&["CTR0001", "CTR0002", "CTR0003", "CTR0004", "CTR0005", "CTR0006", "CTR0007", "CTR0008", "CTR0009", "CTR0010"])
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
pub struct ReportParams {
    /// Only this tree, by its number in the record (`tree` of the trees `cts.report` lists); the
    /// cost is that tree's nodes. All trees without it.
    #[serde(default)]
    pub tree: Option<u32>,
    /// Only the subtree below this node of `tree` (its number in the record order of the tree):
    /// the figures, the latency, the histogram and the worst sinks count that subtree's nodes and
    /// sinks only, and the cost is the subtree. Needs `tree`.
    #[serde(default)]
    pub subtree: Option<u32>,
    /// The number of bins (1 to 256) of the histogram of the sink arrivals; none without it.
    #[serde(default)]
    pub histogram_bins: Option<u32>,
    /// Only the figures of the record (root, clocks, builder, levels, counts, wire): no latency,
    /// no histogram, no Steiner wire, so the cost is the nodes and not the clock network, and the
    /// timer is not read. Not with `histogram_bins`.
    #[serde(default)]
    pub figures_only: bool,
    /// Report the clock network of the tree (or of every tree without `tree`) instead of the
    /// tree: the trees of one clock from its source, joined at the clock gates. An entry of the
    /// output is then one network, named by its root tree, with the figures summed over its trees,
    /// the levels from the source, and the latency, skew and histogram over all the sinks of the
    /// clock (the one skew function over the union of the sinks). The nodes are numbered over the
    /// network (the number of a node in its tree plus the offset of the tree, `network_trees` of
    /// the entry), and `subtree` and `cut` take such numbers.
    #[serde(default)]
    pub network: bool,
    /// The cut of `tree` for the clock tree diagram, in `cut` of the output: the visible nodes
    /// with their arrivals, and aggregates for the rest. Needs `tree`; the cost is the visible
    /// nodes, and the figures, latency and histogram are not made. Not with `subtree`,
    /// `histogram_bins` or `figures_only`.
    #[serde(default)]
    pub cut: Option<cut::CutParams>,
}

/// One tree of the report.
#[derive(Debug, Serialize, JsonSchema)]
pub struct TreeOut {
    /// The number of the tree in the record.
    pub tree: u32,
    /// With `subtree`: the node the figures are scoped to.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subtree: Option<u32>,
    /// With `subtree`: the nodes of the subtree as runs of node numbers `[start, end)`, one run
    /// for each depth below the node (the record is breadth-first, so the nodes of a depth below a
    /// node are consecutive). A node is in the subtree when a run holds its number.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runs: Option<Vec<[u32; 2]>>,
    /// The skew target in ps the tree was built to; `null` for an adopted tree.
    pub target_skew_ps: Option<f64>,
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
    /// With `network`: the trees of the network in node order, each with the number of its node 0.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub network_trees: Vec<cut::CutTree>,
    /// The wire of the nets of the tree as Steiner trees over the places of their nodes (the
    /// driver and the loads of each net, Steiner points left out), in database units: one
    /// measure for every tree, built or adopted.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub steiner_wire_dbu: Option<i64>,
    /// The library area of the repeaters in um^2.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repeater_area_um2: Option<f64>,
    /// The latency of each clock of the tree over the register sinks of the tree, from the
    /// latencies of `timing.clock_latency`; empty when the timer is not available (`CTR0303`, `CTR0305`).
    pub latency: Vec<TreeLatency>,
    /// With `histogram_bins` and propagated clocks: the distribution of the sink arrivals.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub histogram: Option<HistogramOut>,
    /// A clock of the tree that has sinks is ideal at them: the latency of its sinks is the constant
    /// of the constraints and they are not in the histogram (which is left out when no clock is
    /// propagated).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<ReasonOut>,
}

/// A reason with its code, for a viewer that has no notes.
#[derive(Debug, Serialize, JsonSchema)]
pub struct ReasonOut {
    /// The code of the note.
    pub code: String,
    /// What it says.
    pub message: String,
}

/// The distribution of the arrivals of the register sinks of a tree over the clocks of the tree.
#[derive(Debug, Serialize, JsonSchema)]
pub struct HistogramOut {
    /// The sinks that have an arrival.
    pub sinks: u64,
    /// The smallest early arrival in ps: the start of the axis the four counts share.
    pub lo: f64,
    /// The largest late arrival in ps: the end of the axis.
    pub hi: f64,
    /// Sinks per bin of the early arrival for the rising edge at the pin; `histogram_bins` bins
    /// from `lo` to `hi`.
    pub early_rise: Vec<u64>,
    /// The same for the falling edge at the pin.
    pub early_fall: Vec<u64>,
    /// Sinks per bin of the late arrival for the rising edge at the pin.
    pub late_rise: Vec<u64>,
    /// The same for the falling edge at the pin.
    pub late_fall: Vec<u64>,
    /// The worst sink of each kind.
    pub worst: WorstOut,
    /// The skew per edge: the largest late minus the smallest early arrival, in ps.
    pub skew: SkewOut,
}

/// The sink with the smallest early and the sink with the largest late arrival per edge.
#[derive(Debug, Serialize, JsonSchema)]
pub struct WorstOut {
    /// The sink with the smallest early arrival of the rising edge; `null` when none has one.
    pub early_rise: Option<WorstSink>,
    /// The same for the falling edge.
    pub early_fall: Option<WorstSink>,
    /// The sink with the largest late arrival of the rising edge.
    pub late_rise: Option<WorstSink>,
    /// The same for the falling edge.
    pub late_fall: Option<WorstSink>,
    /// The sink with the largest early arrival of the rising edge: the last end of the early
    /// spread.
    pub early_last_rise: Option<WorstSink>,
    /// The same for the falling edge.
    pub early_last_fall: Option<WorstSink>,
    /// The sink with the smallest late arrival of the rising edge: the first end of the late
    /// spread.
    pub late_first_rise: Option<WorstSink>,
    /// The same for the falling edge.
    pub late_first_fall: Option<WorstSink>,
}

/// One worst sink.
#[derive(Debug, Serialize, JsonSchema)]
pub struct WorstSink {
    /// The node in the tree (`ctree:<tree>/<node>`).
    pub node: u32,
    /// The clock pin by its flat name.
    pub pin: String,
    /// The arrival in ps.
    pub arrival: f64,
}

/// The skew of the sink arrivals per edge at the pin.
#[derive(Debug, Serialize, JsonSchema)]
pub struct SkewOut {
    /// The rising edge; `null` when no sink has an early and a late arrival.
    pub rise: Option<f64>,
    /// The falling edge.
    pub fall: Option<f64>,
    /// The early skew per edge: the largest early minus the smallest early arrival, in ps.
    pub early: SkewEdges,
    /// The late skew per edge: the largest late minus the smallest late arrival, in ps.
    pub late: SkewEdges,
}

/// A skew for the rising and the falling edge at the pin.
#[derive(Debug, Serialize, JsonSchema)]
pub struct SkewEdges {
    /// The rising edge; `null` when no sink has an arrival.
    pub rise: Option<f64>,
    /// The falling edge.
    pub fall: Option<f64>,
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
    d: &craft_db::Design,
    t: &sc_ctree::Tree,
    nodes: impl Iterator<Item = u32>,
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
    d: &craft_db::Design,
    trees: &[Arc<sc_ctree::Tree>],
    knobs: &sc_steiner::SteinerKnobs,
    lut: &sc_steiner::Lut,
) -> Result<Vec<(i64, f64)>, Diagnostic> {
    let units = node_units(trees);
    let parts = craft_kernel::try_map(&units, |_, &(k, lo, hi)| {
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

/// The Steiner wire and the repeater area of the nodes in `ranges` (a subtree by depth, see
/// `sc_ctree::report::depth_ranges`) of `t`; the cost is the subtree. The nets whose driver is in
/// the subtree are all inside it. The runs are cut into units of [`UNIT_NODES`] and the areas are
/// summed in node order, so the sum does not depend on the threads.
///
/// # Errors
/// The error of the parallel map.
fn subtree_extra(
    d: &craft_db::Design,
    t: &sc_ctree::Tree,
    ranges: &[std::ops::Range<u32>],
    knobs: &sc_steiner::SteinerKnobs,
    lut: &sc_steiner::Lut,
) -> Result<(i64, f64), Diagnostic> {
    let units = unit_ranges(ranges);
    let parts = craft_kernel::try_map(&units, |_, u| Ok(tree_extra(d, t, u.clone(), knobs, lut)))?;
    let mut wire = 0;
    let mut area = 0.0;
    for (w, a) in parts {
        wire += w;
        for x in a {
            area += x;
        }
    }
    Ok((wire, area))
}

/// The runs cut into units of [`UNIT_NODES`] nodes.
fn unit_ranges(ranges: &[std::ops::Range<u32>]) -> Vec<std::ops::Range<u32>> {
    ranges
        .iter()
        .flat_map(|r| {
            (r.start..r.end)
                .step_by(UNIT_NODES as usize)
                .map(|lo| lo..r.end.min(lo.saturating_add(UNIT_NODES)))
        })
        .collect()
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

/// What a report covers: a slice of the trees of the record and, for a subtree, its runs of nodes.
pub(crate) struct Scope<'a> {
    /// The trees, in tree order.
    pub trees: &'a [Arc<sc_ctree::Tree>],
    /// The runs of nodes of the one tree that count (a subtree by depth), or all.
    pub ranges: Option<&'a [std::ops::Range<u32>]>,
    /// Whether the scope is one tree: the timer is then asked for the pins of its sinks only.
    pub scoped: bool,
    /// The trees are grouped into networks: see [`NetScope`].
    pub net: Option<NetScope>,
}

/// How the trees of a scope are grouped into networks. A group is reported as one: its sinks are
/// the union of the sinks of its trees, so the skew of a clock is that of the one timer function
/// over all of them.
pub(crate) struct NetScope {
    /// The root tree of each group (the clocks of a group are its root's).
    pub roots: Vec<Arc<sc_ctree::Tree>>,
    /// The group of each tree of the scope.
    pub group: Vec<u32>,
    /// The network number of node 0 of each tree.
    pub offset: Vec<u32>,
    /// The runs of nodes of each tree that count (a subtree), or all.
    pub ranges: Vec<Option<Vec<std::ops::Range<u32>>>>,
}

/// The sink pins of a scope and the trees whose clocks the latency is taken for.
type ScopePins<'a> = (
    Vec<(u32, sc_timing::VertexId, u32)>,
    &'a [Arc<sc_ctree::Tree>],
);

/// The sink pins of a scope as `(group or tree, vertex, node)` and the trees whose clocks the
/// latency is taken for: the trees themselves, or for networks the root of each group, with the
/// nodes numbered over the network.
///
/// # Errors
/// The error of the parallel map.
fn scope_pins<'a>(t: &dyn ClockQuery, scope: &'a Scope<'a>) -> Result<ScopePins<'a>, Diagnostic> {
    let Some(n) = &scope.net else {
        return Ok((sink_pins(t, scope.trees, scope.ranges)?, scope.trees));
    };
    let mut pins = Vec::new();
    for (i, tree) in scope.trees.iter().enumerate() {
        let part = sink_pins(t, std::slice::from_ref(tree), n.ranges[i].as_deref())?;
        pins.extend(
            part.into_iter()
                .map(|(_, v, node)| (n.group[i], v, node + n.offset[i])),
        );
    }
    craft_kernel::sort_by_key(&mut pins, |&p| p);
    pins.dedup_by_key(|p| (p.0, p.1));
    Ok((pins, &n.roots))
}

/// The latency of each tree and its histogram.
type Latencies = Vec<(Vec<TreeLatency>, Option<HistogramOut>)>;

/// The latency of the clocks of each tree of the scope over its sinks, by the timer of the
/// committed design; `None` when the design has no constraints (note `CTR0303`) or the timer
/// cannot be built or updated (note `CTR0305`). On a served view with one tree the timer is asked
/// for the clock pins of that tree only.
///
/// # Errors
/// The error of the parallel map over the trees.
fn tree_latency(
    ctx: &mut Ctx,
    scope: &Scope<'_>,
    bins: Option<u32>,
    attr: Option<&mut Vec<attr::ClockAttrOut>>,
) -> Result<Option<Latencies>, Diagnostic> {
    let snap = ctx.db.snapshot();
    if craft_db::scenarios::timed_constraints(&snap.design)
        .cmds
        .is_empty()
    {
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
                craft_cmd_base::codes::SERVED_TIMER_BUSY,
                "the timer of the served view is in use by another request; ask again",
            ));
        };
        let (pins, lat_trees) = scope_pins(&*t, scope)?;
        let sinks = if scope.scoped {
            let mut vs: Vec<sc_timing::VertexId> = pins.iter().map(|p| p.1).collect();
            vs.sort_unstable();
            vs.dedup();
            crate::timing::clocks::latency_at(
                &mut t,
                sc_timing::Scenario(0),
                Some(&vs),
                false,
                &ctx.env.job,
            )?
            .0
        } else {
            crate::timing::clocks::latency_at(
                &mut t,
                sc_timing::Scenario(0),
                None,
                false,
                &ctx.env.job,
            )?
            .0
        };
        if let Some(out) = attr {
            let rec = ClockTreeRecord::of(&snap.design)
                .cloned()
                .unwrap_or_default();
            *out = attr::attribute(&mut *t, &snap.design, &rec, &pins, &sinks, &ctx.env.job)?;
        }
        return latencies_from(&*t, &pins, &sinks, lat_trees, bins).map(Some);
    }
    // The latency of real trees: a report never reads the buffered-net model.
    let mut t = match sc_timing::ctx::clock_network_timer(ctx) {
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
    let sinks = t.latency(sc_timing::Scenario(0), &ctx.env.job);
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
    for n in t.notes(sc_timing::Scenario(0))? {
        ctx.env.emit(n);
    }
    let (pins, lat_trees) = scope_pins(&t, scope)?;
    if let Some(out) = attr {
        let rec = ClockTreeRecord::of(&snap.design)
            .cloned()
            .unwrap_or_default();
        *out = attr::attribute(&mut t, &snap.design, &rec, &pins, &sinks, &ctx.env.job)?;
    }
    latencies_from(&t, &pins, &sinks, lat_trees, bins).map(Some)
}

/// What [`latencies_from`] reads of a timer: the clock network timer of `cts.report` or the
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

/// The sink nodes of the trees as `(tree, vertex, node)`, sorted by (tree, vertex, node) with one
/// node for each pin of a tree. `only` limits the first tree to those runs of nodes. The work is
/// split by cost: units of [`UNIT_NODES`] nodes, never across a tree.
///
/// # Errors
/// The error of the parallel map.
pub(crate) fn sink_pins(
    t: &dyn ClockQuery,
    trees: &[Arc<sc_ctree::Tree>],
    only: Option<&[std::ops::Range<u32>]>,
) -> Result<Vec<(u32, sc_timing::VertexId, u32)>, Diagnostic> {
    let units: Vec<(u32, u32, u32)> = match only {
        None => node_units(trees),
        Some(ranges) => unit_ranges(ranges)
            .into_iter()
            .map(|u| (0, u.start, u.end))
            .collect(),
    };
    let found = craft_kernel::try_map(&units, |_, &(k, lo, hi)| {
        let tree = &trees[k as usize];
        Ok((lo..hi)
            .filter(|&i| tree.role(i) == sc_ctree::record::Role::Sink)
            .filter_map(|i| t.obj_vertex(tree.obj(i)).map(|v| (k, v, i)))
            .collect::<Vec<_>>())
    })?;
    let mut pins: Vec<(u32, sc_timing::VertexId, u32)> = found.concat();
    craft_kernel::sort_by_key(&mut pins, |&p| p);
    pins.dedup_by_key(|p| (p.0, p.1));
    Ok(pins)
}

/// The arrival at one sink of a tree: for each edge at the pin, the earliest early and the latest
/// late latency over the propagated register entries of the clocks of the tree; NaN where there
/// is none.
struct Arrival {
    tree: u32,
    early: [f64; 2],
    late: [f64; 2],
}

/// The latency of each clock of each tree over the register sinks of the tree, from `sinks`
/// (sorted by vertex, as `Timer::clock_latency` gives them, or the entries at the pins of `pins`),
/// in tree order, and with `bins` the histogram of the sink arrivals of each tree. The extremes,
/// the worst sinks and the skew of the histogram are those of `ClockQuery::skew_of` over the
/// sinks of the tree (the one function behind the latency of each clock), so the two never
/// differ; the histogram adds the counts.
///
/// The work is split by cost, never by tree: the sink pins come from [`sink_pins`], are matched
/// with `sinks` in units of [`UNIT_NODES`] pins (a binary search each), and the global skew of a
/// tree and clock and the counts are fixed-tree reductions over its sinks. What stays serial is
/// the loop over the trees and their clocks, a few steps each. Memory: the sink pins and the
/// matched sinks of all trees, at most the nodes of the record and the entries of `sinks`.
///
/// # Errors
/// The error of the parallel map.
#[allow(
    clippy::too_many_lines,
    clippy::many_single_char_names,
    reason = "one pass over the matched sinks with short names, in order"
)]
pub(crate) fn latencies_from(
    t: &dyn ClockQuery,
    pins: &[(u32, sc_timing::VertexId, u32)],
    sinks: &[sc_timing::skew::SinkLatency],
    trees: &[Arc<sc_ctree::Tree>],
    bins: Option<u32>,
) -> Result<Latencies, Diagnostic> {
    use sc_timing::skew::{SinkKind, SinkLatency};
    let clock_ids: Vec<Vec<sc_timing::ClockId>> = trees
        .iter()
        .map(|tree| {
            tree.meta()
                .clocks
                .iter()
                .filter_map(|n| t.clock_id(n))
                .collect()
        })
        .collect();
    // The register sinks at each pin, as (tree, index in `sinks`) and the arrival at the pin:
    // sorted by tree, and within a tree in the order of `sinks`, which is by vertex.
    let starts: Vec<usize> = (0..pins.len()).step_by(UNIT_NODES as usize).collect();
    let matched = craft_kernel::try_map(&starts, |_, &lo| {
        let hi = pins.len().min(lo + UNIT_NODES as usize);
        let mut out = Vec::new();
        let mut arrivals = Vec::new();
        for &(k, v, _) in &pins[lo..hi] {
            let a = sinks.partition_point(|s| s.pin < v);
            let b = sinks.partition_point(|s| s.pin <= v);
            let mut early = [f64::INFINITY; 2];
            let mut late = [f64::NEG_INFINITY; 2];
            let mut any = false;
            for i in (a..b).filter(|&i| sinks[i].kind == SinkKind::Register) {
                out.push((k, i));
                if bins.is_some()
                    && sinks[i].propagated
                    && clock_ids[k as usize].contains(&sinks[i].clock)
                {
                    any = true;
                    for rf in sc_timing::Rf::ALL {
                        let e = sinks[i].latency(sc_timing::El::Early, rf);
                        let l = sinks[i].latency(sc_timing::El::Late, rf);
                        // `f64::min` and `max` leave out a NaN: an edge without a value.
                        early[rf.idx()] = early[rf.idx()].min(e);
                        late[rf.idx()] = late[rf.idx()].max(l);
                    }
                }
            }
            if any {
                let fin = |x: f64| if x.is_finite() { x } else { f64::NAN };
                arrivals.push(Arrival {
                    tree: k,
                    early: early.map(fin),
                    late: late.map(fin),
                });
            }
        }
        Ok((out, arrivals))
    })?;
    let mut at: Vec<(u32, usize)> = Vec::new();
    let mut arrivals: Vec<Arrival> = Vec::new();
    for (a, b) in matched {
        at.extend(a);
        arrivals.extend(b);
    }
    let mut out = Vec::with_capacity(trees.len());
    for (k, tree) in (0_u32..).zip(trees) {
        let range = at.partition_point(|x| x.0 < k)..at.partition_point(|x| x.0 <= k);
        let mut per = Vec::new();
        for name in &tree.meta().clocks {
            let Some(c) = t.clock_id(name) else {
                continue;
            };
            let starts: Vec<usize> = range.clone().step_by(UNIT_NODES as usize).collect();
            let mine: Vec<&SinkLatency> = craft_kernel::try_map(&starts, |_, &lo| {
                let hi = range.end.min(lo + UNIT_NODES as usize);
                Ok(at[lo..hi]
                    .iter()
                    .map(|&(_, i)| &sinks[i])
                    .filter(|s| s.clock == c)
                    .collect::<Vec<_>>())
            })?
            .concat();
            let propagated = craft_kernel::tree_reduce(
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
        let hist = match bins {
            Some(n) => {
                let mine = &arrivals[arrivals.partition_point(|a| a.tree < k)
                    ..arrivals.partition_point(|a| a.tree <= k)];
                // The sinks of the histogram: the propagated entries of the clocks of the tree.
                let starts: Vec<usize> = range.clone().step_by(UNIT_NODES as usize).collect();
                let all: Vec<&SinkLatency> = craft_kernel::try_map(&starts, |_, &lo| {
                    let hi = range.end.min(lo + UNIT_NODES as usize);
                    Ok(at[lo..hi]
                        .iter()
                        .map(|&(_, i)| &sinks[i])
                        .filter(|s| s.propagated && clock_ids[k as usize].contains(&s.clock))
                        .collect::<Vec<_>>())
                })?
                .concat();
                histogram(t, pins, k, mine, &t.skew_of(&all), n)
            }
            None => None,
        };
        out.push((per, hist));
    }
    Ok(out)
}

/// The histogram of the sink arrivals of tree `tree`: the four kinds share the axis from the
/// smallest early to the largest late value of `g`, in `bins` bins; `None` without a sink
/// arrival. The worst sinks and the skew are those of `g`, the global skew of the sinks. One
/// reduction over fixed chunks of the sinks counts the bins, so the result does not depend on the
/// thread count. Memory: four arrays of `bins` counts per chunk.
#[allow(
    clippy::many_single_char_names,
    reason = "short names of a numeric function"
)]
#[allow(
    clippy::too_many_lines,
    reason = "the extremes, the counts and the ends of the spreads in order"
)]
fn histogram(
    t: &dyn ClockQuery,
    pins: &[(u32, sc_timing::VertexId, u32)],
    tree: u32,
    arrivals: &[Arrival],
    g: &[Option<sc_timing::skew::GlobalSkew>; 2],
    bins: u32,
) -> Option<HistogramOut> {
    const CHUNK: usize = UNIT_NODES as usize;
    if arrivals.is_empty() {
        return None;
    }
    let lo = g
        .iter()
        .flatten()
        .map(|x| x.min.latency)
        .fold(f64::INFINITY, f64::min);
    let hi = g
        .iter()
        .flatten()
        .map(|x| x.max.latency)
        .fold(f64::NEG_INFINITY, f64::max);
    if !(lo.is_finite() && hi.is_finite()) {
        return None;
    }
    let n = bins as usize;
    let bin_of = |x: f64| -> usize {
        if hi > lo {
            #[allow(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                clippy::cast_precision_loss,
                reason = "a value between lo and hi maps into 0..bins, at most 256"
            )]
            let b = (((x - lo) / (hi - lo)) * n as f64) as usize;
            b.min(n - 1)
        } else {
            0
        }
    };
    let counts = craft_kernel::tree_reduce(
        arrivals,
        CHUNK,
        |chunk| {
            let mut c = [vec![0u64; n], vec![0u64; n], vec![0u64; n], vec![0u64; n]];
            for a in chunk {
                for rf in 0..2 {
                    if a.early[rf].is_finite() {
                        c[rf][bin_of(a.early[rf])] += 1;
                    }
                    if a.late[rf].is_finite() {
                        c[2 + rf][bin_of(a.late[rf])] += 1;
                    }
                }
            }
            c
        },
        |mut a, b| {
            for (x, y) in a.iter_mut().zip(b) {
                for (p, q) in x.iter_mut().zip(y) {
                    *p += q;
                }
            }
            a
        },
    )
    .unwrap_or_default();
    let [early_rise, early_fall, late_rise, late_fall] = counts;
    let sink = |e: Option<sc_timing::skew::Extreme>| {
        e.and_then(|e| {
            let at = pins
                .binary_search_by_key(&(tree, e.pin), |p| (p.0, p.1))
                .ok()?;
            Some(WorstSink {
                node: pins[at].2,
                pin: t.vertex_name(e.pin),
                arrival: e.latency + 0.0,
            })
        })
    };
    Some(HistogramOut {
        sinks: arrivals.len() as u64,
        lo: lo + 0.0,
        hi: hi + 0.0,
        early_rise,
        early_fall,
        late_rise,
        late_fall,
        skew: SkewOut {
            rise: g[0].as_ref().map(|x| x.skew() + 0.0),
            fall: g[1].as_ref().map(|x| x.skew() + 0.0),
            early: SkewEdges {
                rise: g[0].as_ref().map(|x| x.early_skew() + 0.0),
                fall: g[1].as_ref().map(|x| x.early_skew() + 0.0),
            },
            late: SkewEdges {
                rise: g[0].as_ref().map(|x| x.late_skew() + 0.0),
                fall: g[1].as_ref().map(|x| x.late_skew() + 0.0),
            },
        },
        worst: WorstOut {
            early_rise: sink(g[0].as_ref().map(|x| x.min)),
            early_fall: sink(g[1].as_ref().map(|x| x.min)),
            late_rise: sink(g[0].as_ref().map(|x| x.max)),
            late_fall: sink(g[1].as_ref().map(|x| x.max)),
            early_last_rise: sink(g[0].as_ref().map(|x| x.early_max)),
            early_last_fall: sink(g[1].as_ref().map(|x| x.early_max)),
            late_first_rise: sink(g[0].as_ref().map(|x| x.late_min)),
            late_first_fall: sink(g[1].as_ref().map(|x| x.late_min)),
        },
    })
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
    /// With `cut`: the cut of the tree; the other fields are empty.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cut: Option<cut::CutOut>,
    /// For each clock with a propagated latency, the latency of its latest register sink split
    /// by the role of the buffers on the way to it, and the cells and area of each role. Left
    /// out for a report of one tree, a subtree, a network, a cut or `figures_only`, and when the
    /// timer is not available.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub attribution: Vec<attr::ClockAttrOut>,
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
            &["timing", "wire", "route.estimate", "kernel.backend.sta"],
            &[],
        )
        .with_description(
            "Gives the figures of each tree of the clock tree record: its root, clocks and builder, the levels (the most repeaters and gates from the root to a leaf), the sinks, gates, buffers and inverters, the nets it drives, and its planned wire: the total, and the longest and shortest from the root to a leaf, each the rectilinear distance between the places of the nodes plus the detours. As a measure that does not depend on how the tree was made, the report also gives the wire of each net of the tree as a Steiner tree over the places of its driver and loads (`steiner_wire_dbu`, the trees of the defaults of `timing.pd_degree` and `timing.pd_alpha`) and the library area of the repeaters.\n\n\
            For each clock of a tree it gives the smallest and largest latency over the register sinks of the tree and their difference, for the rising and the falling edge at the pins: the latencies of `timing.clock_latency` (propagated delays for a propagated clock, the latency of the constraints for an ideal one), from a timer built on the committed design with the `timing` and `wire` knobs. The values are those of a full timer. Its build is that of a full timer and gives the same notes, also on data nets and endpoints; only the Steiner wires and the update are scoped to the clock network: no wire on a data net and no data pass, so the notes of the update count the clock network only, and a pin on a data net with no location does not stop the report, while `timing.clock_skew` gives `TIM0401` for it. A pin on a net of the clock network with no location is `CTR0305`. Without constraints the report has no latency (note `CTR0303`); when the timer cannot be built or updated it has none either, and the note `CTR0305` gives the error of the timer. A design without a live record is `CTR0201`; a live record with no tree gives an empty list (note `CTR0306`). The metrics are `cts.report.trees`, `cts.report.levels` (the most of any tree), `cts.report.sinks` and `cts.report.wire_dbu`. `tree` reports one tree and `subtree` the part of it below one node, at a cost of that tree or subtree (the latency pass reads only its clock pins from the served timer). `histogram_bins` adds the distribution of the sink arrivals of each tree: counts per bin for early and late, rising and falling edge at the pin, on one axis from the smallest early to the largest late arrival, the worst sink of each kind with its node, and the skew per edge. `figures_only` gives the figures of the record without the timer, the latency, the histogram and the Steiner wire, at the cost of the nodes. When a clock of a tree is ideal at its sinks the note `CTR0310` says so, the tree has a `reason` with that code and message, and its histogram is left out: the latency of an ideal clock is the constant of the constraints. A tree or node that does not exist is `CTR0307`; `histogram_bins` outside 1 to 256 is `CTR0308`; a `subtree` without `tree`, `histogram_bins` with `figures_only`, or `cut` without `tree` or with `subtree`, `histogram_bins` or `figures_only`, is `CTR0309`. `cut` gives the cut of `tree` for the clock tree diagram in `cut` and nothing else, at the cost of its visible nodes: the nodes are opened level by level, a level as a whole while the nodes visible then are no more than `budget` (200, 1 to 2000), so the same depth is open everywhere; `expand` opens a node and every ancestor of it whatever the budget (`over_budget` says when the nodes visible because of `expand` alone are more than the budget) and `collapse` keeps a node closed unless it is such an ancestor; each node has its arrival and slew at the pin (early and late, rise and fall), its level, and the aggregates of its subtree (sinks, buffers, inverters, gates, and the smallest and largest sink arrival of each kind); a node whose children are sinks is a `driver`, and any node that drives sinks gives `ticks`, quantiles (14 per kind, 2 to 64) of its sinks' arrivals taken at i / (k - 1), so the first is the earliest sink and the last the latest, never the sinks themselves. A `budget` or `ticks` out of range is `CTR0308`, and so is an `expand` that opens more nodes than a cut can show (a cut has at most 2000 nodes in all, those opened by the request included), a node of `expand` or `collapse` that the tree does not have is `CTR0307`. The aggregates are made once per timer, bottom-up and in parallel by depth, and kept by a served view; arrivals are kept at f32. `skew.early` and `skew.late` of the histogram give the spread of the early and of the late arrivals. For the report of all trees, with a propagated latency, `attribution` has for each clock its latest register sink (largest late latency, rising edge at the pin) and the time of the way to it from the first pin of the way, the clock source, split by role: each stage, from the input pin of a driver to the input pin of the next node, is timed by the timer (the driver's cell and the wire of its net) and counts for the role of its driver (`cluster`, `line`, `delay`, `tune` or `root` for a repeater that `cts.build` made, `unknown` for any other repeater, `gate` for a clock gate and the net after it, `port` for the net of the clock port); `start_ps` and the `latency_ps` of the roles add up to the latency of the sink, and each role has the cells and area of the trees of the clock and the stages it has on the way. It is left out with `tree`, `subtree`, `network`, `cut` and `figures_only`. `buffer_levels` is the largest `levels` of any tree, `insertion_delay_max_ps` the largest latency of any clock and edge over the register sinks of all trees (`null` without latency). `network` reports the clock network of the tree instead of the tree: the trees of one clock from its source, joined at the clock gates (the tree below a gate has the gate output as its root, named by `parent_gate`). An entry is one network, named by its root tree, with the figures summed over its trees, `levels` from the source, `network_trees` (the trees with the number of their node 0), and the latency, the skew and the histogram over all the sinks of the clock by the one skew function; the nodes are numbered over the network (the root tree first, a node of a tree is its number plus the offset of the tree), and `subtree` (with the trees below its gates) and `cut` take such numbers: in a cut a clock gate is one node with its input pin (`pin`) and its output pin (`out_pin`, with `out_arrival`: the root of the tree below it), the nodes below that root hang from the gate, and it counts everything below it. The tile layer of a served view numbers its nodes the same way. It changes nothing.",
        )
        .with_examples(const { &[Example::script("Report the adopted clock tree", flow_then!("report", "cts.report"))] })
        .with_see_also(&["cts.adopt", "cts.remove", "timing.clock_latency", "timing.clock_skew"])
        .with_diagnostics(&["APP1426", "CTR0201", "CTR0303", "CTR0305", "CTR0306", "CTR0307", "CTR0308", "CTR0309", "CTR0310"])
        .with_summary(&["cts.report.levels", "cts.report.sinks"])
        .with_optional_phases(&["build", "update"])
        .with_serving(craft_api::command::Serving::WithTimer)
        .with_facts(&[Fact::Netlist, Fact::ClockTree], &[], &[])
    }

    #[allow(
        clippy::too_many_lines,
        reason = "the scope, the figures, the latency and the output in order"
    )]
    fn run(&self, ctx: &mut Ctx, p: ReportParams) -> Result<ReportOut, Diagnostic> {
        sc_timing::ctx::note_first_scenario(ctx, "cts.report");
        let snap = ctx.db.snapshot();
        let rec = ClockTreeRecord::of(&snap.design)
            .cloned()
            .unwrap_or_default();
        if let Some(n) = p.histogram_bins
            && !(1..=256).contains(&n)
        {
            return Err(Diagnostic::new(
                sc_ctree::codes::REPORT_PARAM,
                format!("`histogram_bins` is {n}, not from 1 to 256"),
            ));
        }
        for (bad, why) in [
            (
                p.cut.is_some() && p.tree.is_none(),
                "`cut` needs `tree`: the cut is of one tree",
            ),
            (
                p.cut.is_some()
                    && (p.subtree.is_some() || p.histogram_bins.is_some() || p.figures_only),
                "`cut` gives the nodes only: not with `subtree`, `histogram_bins` or `figures_only`",
            ),
            (
                p.subtree.is_some() && p.tree.is_none(),
                "`subtree` needs `tree`: the node is a node of that tree",
            ),
            (
                p.figures_only && p.histogram_bins.is_some(),
                "`histogram_bins` needs the latency that `figures_only` leaves out",
            ),
        ] {
            if bad {
                return Err(Diagnostic::new(sc_ctree::codes::REPORT_COMBO, why));
            }
        }
        if let (Some(c), Some(k)) = (&p.cut, p.tree) {
            let cut = cut::run(ctx, &rec, k, c, p.network)?;
            return Ok(ReportOut {
                trees: Vec::new(),
                buffer_levels: 0,
                insertion_delay_max_ps: None,
                cut: Some(cut),
                attribution: Vec::new(),
            });
        }
        if p.network {
            return network_report(ctx, &rec, &p);
        }
        // The scope: all trees, one tree, or the subtree of a node (by depth runs of the record).
        let (first, trees): (u32, &[Arc<sc_ctree::Tree>]) = match p.tree {
            None => (0, rec.trees()),
            Some(k) => {
                if rec.is_live() {
                    sc_ctree::report::scoped_tree(&rec, k)?;
                }
                let k = k as usize;
                (
                    u32::try_from(k).unwrap_or(0),
                    rec.trees().get(k..=k).unwrap_or_default(),
                )
            }
        };
        let ranges: Option<Vec<std::ops::Range<u32>>> = match (p.tree, p.subtree) {
            (Some(_), Some(n)) if rec.is_live() => {
                let t = &trees[0];
                if n >= t.len() {
                    return Err(Diagnostic::new(
                        sc_ctree::codes::REPORT_SCOPE,
                        format!("tree {first} has {} nodes, no node {n}", t.len()),
                    ));
                }
                Some(sc_ctree::report::depth_ranges(t, n))
            }
            _ => None,
        };
        let d = &snap.design;
        let reps = match (&p.tree, &ranges) {
            (Some(_), Some(r)) => vec![sc_ctree::report::report_ranges(d, &trees[0], r)?],
            (Some(_), None) => {
                sc_ctree::report::require_live(&rec)?;
                vec![sc_ctree::report::report_ranges(
                    d,
                    &trees[0],
                    &sc_ctree::report::depth_ranges(&trees[0], 0),
                )?]
            }
            (None, _) => sc_ctree::report::report(d, &rec)?,
        };
        ctx.env.job.charge(match &ranges {
            Some(r) => r.iter().map(|x| u64::from(x.end - x.start)).sum(),
            None => trees.iter().map(|t| u64::from(t.len())).sum(),
        })?;
        let mut attribution = Vec::new();
        let lat = if reps.is_empty() {
            ctx.env.emit(Diagnostic::new(
                sc_ctree::codes::REPORT_NO_TREES,
                "the clock tree record holds no tree: the report has no latency or skew",
            ));
            None
        } else if p.figures_only {
            None
        } else {
            let scope = Scope {
                trees,
                ranges: ranges.as_deref(),
                scoped: p.tree.is_some(),
                net: None,
            };
            let whole = p.tree.is_none() && ranges.is_none();
            tree_latency(
                ctx,
                &scope,
                p.histogram_bins,
                whole.then_some(&mut attribution),
            )?
        };
        let (latency, hist): (Vec<_>, Vec<_>) = match lat {
            Some(l) => l.into_iter().unzip(),
            None => reps.iter().map(|_| (Vec::new(), None)).unzip(),
        };
        // A clock that is ideal at the sinks of a tree: the note, and the reason in the data.
        // A clock with no register sink in the scope (a tree of gates only) says nothing about
        // propagation, so only a clock with sinks that is not propagated is ideal.
        let reasons: Vec<Option<ReasonOut>> = latency
            .iter()
            .zip(0..)
            .map(|(l, k): (&Vec<TreeLatency>, u32)| {
                let ideal: Vec<&str> = l
                    .iter()
                    .filter(|c| c.sinks > 0 && !c.propagated)
                    .map(|c| c.clock.as_str())
                    .collect();
                let some_propagated = l.iter().any(|c| c.sinks > 0 && c.propagated);
                (!ideal.is_empty()).then(|| ReasonOut {
                    code: sc_ctree::codes::IDEAL_CLOCKS.as_str().to_owned(),
                    message: format!(
                        "the clock {} of tree {} is ideal at its sinks: its latency is the constant of the constraints, the same for every sink, and its sinks are {}; propagate it (set_propagated_clock, or timing.clocks = propagated)",
                        ideal.join(", "),
                        first + k,
                        if some_propagated {
                            "not in the histogram, which has the propagated clocks"
                        } else {
                            "not in a histogram, which is left out"
                        }
                    ),
                })
            })
            .collect();
        for r in reasons.iter().flatten() {
            ctx.env.emit(Diagnostic::new(
                sc_ctree::codes::IDEAL_CLOCKS,
                r.message.clone(),
            ));
        }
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
        let extra: Vec<Option<(i64, f64)>> = if p.figures_only {
            reps.iter().map(|_| None).collect()
        } else {
            let lut = sc_steiner::Lut::load()?;
            let sk = sc_timing::wire::pd_knobs(&TimingKnobs::default());
            match &ranges {
                // The Steiner wire of the nets inside the subtree.
                Some(r) => vec![Some(subtree_extra(d, &trees[0], r, &sk, lut)?)],
                None => trees_extra(d, trees, &sk, lut)?
                    .into_iter()
                    .map(Some)
                    .collect(),
            }
        };
        // Serial: one step per tree and clock, not per node.
        let insertion_delay_max_ps = latency
            .iter()
            .flatten()
            .flat_map(|l| [&l.rise, &l.fall])
            .flatten()
            .map(|g| g.max_latency)
            .reduce(f64::max);
        let mut latency = latency.into_iter();
        let mut hist = hist.into_iter();
        let mut reasons = reasons.into_iter();
        Ok(ReportOut {
            buffer_levels: levels,
            insertion_delay_max_ps,
            cut: None,
            attribution,
            trees: reps
                .into_iter()
                .zip(extra)
                .zip(0..)
                .map(|((r, extra), k)| TreeOut {
                    tree: first + k,
                    subtree: p.subtree,
                    runs: ranges
                        .as_ref()
                        .map(|r| r.iter().map(|x| [x.start, x.end]).collect()),
                    network_trees: Vec::new(),
                    target_skew_ps: trees[k as usize].meta().target_skew_ps,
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
                    steiner_wire_dbu: extra.map(|e| e.0),
                    repeater_area_um2: extra.map(|e| e.1),
                    latency: latency.next().unwrap_or_default(),
                    histogram: hist.next().flatten(),
                    reason: reasons.next().flatten(),
                })
                .collect(),
        })
    }
}

/// The sum of the figures of the trees of a network.
fn merge_reps(reps: &[&sc_ctree::report::TreeReport], levels: u32) -> sc_ctree::report::TreeReport {
    let first = reps[0];
    let mut out = first.clone();
    out.parent_gate = None;
    out.levels = levels;
    for r in &reps[1..] {
        out.sinks += r.sinks;
        out.gates += r.gates;
        out.buffers += r.buffers;
        out.inverters += r.inverters;
        out.owned += r.owned;
        out.nets += r.nets;
        out.wire_dbu += r.wire_dbu;
        out.max_path_dbu = out.max_path_dbu.max(r.max_path_dbu);
        out.min_path_dbu = out.min_path_dbu.min(r.min_path_dbu);
    }
    out
}

/// A tree of a network and the runs of its nodes that count.
struct Member {
    tree: u32,
    offset: u32,
    ranges: Option<Vec<std::ops::Range<u32>>>,
}

/// `cts.report` with `network`: one entry for each network (or the one of `tree`), with the
/// figures summed over its trees, the levels from the source, and the latency, skew and histogram
/// over all the sinks of its clock. With `subtree` the entry covers the nodes below a node of the
/// network, the trees below its gates included.
///
/// Cost: the trees of the networks (the scope), in the units of the single-tree report; the
/// grouping reads the networks of the record once (see `network`).
///
/// # Errors
/// The errors of the single-tree report.
#[allow(
    clippy::too_many_lines,
    reason = "the scope, the figures, the latency and the output in order"
)]
fn network_report(
    ctx: &mut Ctx,
    rec: &ClockTreeRecord,
    p: &ReportParams,
) -> Result<ReportOut, Diagnostic> {
    let snap = ctx.db.snapshot();
    let d = &snap.design;
    let nets = cut::net_cache(ctx)?.networks(rec);
    let roots: Vec<u32> = match p.tree {
        None => nets.members.keys().copied().collect(),
        Some(k) => {
            if rec.is_live() {
                sc_ctree::report::scoped_tree(rec, k)?;
            }
            vec![nets.root_of(k)]
        }
    };
    let mut groups: Vec<Vec<Member>> = roots
        .iter()
        .map(|r| {
            nets.members[r]
                .iter()
                .map(|&t| Member {
                    tree: t,
                    offset: nets.offset[t as usize],
                    ranges: None,
                })
                .collect()
        })
        .collect();
    let mut runs: Option<Vec<[u32; 2]>> = None;
    if let (Some(k), Some(g)) = (p.tree, p.subtree) {
        sc_ctree::report::require_live(rec)?;
        let Some((t0, local)) = nets.locate(rec, k, g) else {
            return Err(Diagnostic::new(
                sc_ctree::codes::REPORT_SCOPE,
                format!(
                    "the network of tree {k} has {} nodes, no node {g}",
                    nets.total(rec, k)
                ),
            ));
        };
        // The runs below the node, and below every gate in them the whole tree under the gate.
        let mut by_tree: std::collections::BTreeMap<u32, Vec<std::ops::Range<u32>>> =
            std::collections::BTreeMap::new();
        let mut queue = vec![(
            t0,
            sc_ctree::report::depth_ranges(&rec.trees()[t0 as usize], local),
        )];
        while let Some((t, rs)) = queue.pop() {
            for (&(_, gate), &c) in nets.below.range((t, 0)..=(t, u32::MAX)) {
                if rs.iter().any(|r| r.contains(&gate)) {
                    queue.push((
                        c,
                        sc_ctree::report::depth_ranges(&rec.trees()[c as usize], 0),
                    ));
                }
            }
            by_tree.entry(t).or_default().extend(rs);
        }
        let mut all: Vec<[u32; 2]> = by_tree
            .iter()
            .flat_map(|(&t, rs)| {
                let off = nets.offset[t as usize];
                rs.iter().map(move |r| [r.start + off, r.end + off])
            })
            .collect();
        all.sort_unstable();
        runs = Some(all);
        groups[0] = by_tree
            .into_iter()
            .map(|(t, rs)| Member {
                tree: t,
                offset: nets.offset[t as usize],
                ranges: Some(rs),
            })
            .collect();
    }
    // The figures of each tree of the scope, summed by network.
    // All the trees at once for the list of the networks; only the trees of the network for one.
    let all_reps = if p.subtree.is_none() && p.tree.is_none() {
        sc_ctree::report::require_live(rec)?;
        Some(sc_ctree::report::report(d, rec)?)
    } else {
        None
    };
    if p.subtree.is_none() && p.tree.is_some() {
        sc_ctree::report::require_live(rec)?;
    }
    let mut reps = Vec::new();
    for g in &groups {
        let mut per = Vec::new();
        for m in g {
            let tree = &rec.trees()[m.tree as usize];
            per.push(match (&m.ranges, &all_reps) {
                (Some(r), _) => sc_ctree::report::report_ranges(d, tree, r)?,
                (None, Some(all)) => all[m.tree as usize].clone(),
                (None, None) => sc_ctree::report::report_ranges(
                    d,
                    tree,
                    &sc_ctree::report::depth_ranges(tree, 0),
                )?,
            });
        }
        let levels = g
            .iter()
            .zip(&per)
            .map(|(m, r)| {
                if m.ranges.is_some() {
                    r.levels
                } else {
                    nets.depth(rec, m.tree, r.levels)
                }
            })
            .max()
            .unwrap_or(0);
        let parts: Vec<&sc_ctree::report::TreeReport> = per.iter().collect();
        reps.push(merge_reps(&parts, levels));
    }
    ctx.env.job.charge(
        groups
            .iter()
            .flatten()
            .map(|m| match &m.ranges {
                Some(r) => r.iter().map(|x| u64::from(x.end - x.start)).sum(),
                None => u64::from(rec.trees()[m.tree as usize].len()),
            })
            .sum(),
    )?;
    let flat: Vec<Arc<sc_ctree::Tree>> = groups
        .iter()
        .flatten()
        .map(|m| Arc::clone(&rec.trees()[m.tree as usize]))
        .collect();
    let lat = if reps.is_empty() {
        ctx.env.emit(Diagnostic::new(
            sc_ctree::codes::REPORT_NO_TREES,
            "the clock tree record holds no tree: the report has no latency or skew",
        ));
        None
    } else if p.figures_only {
        None
    } else {
        let scope = Scope {
            trees: &flat,
            ranges: None,
            scoped: p.tree.is_some(),
            net: Some(NetScope {
                roots: roots
                    .iter()
                    .map(|&r| Arc::clone(&rec.trees()[r as usize]))
                    .collect(),
                group: groups
                    .iter()
                    .zip(0..)
                    .flat_map(|(g, i): (&Vec<Member>, u32)| g.iter().map(move |_| i))
                    .collect(),
                offset: groups.iter().flatten().map(|m| m.offset).collect(),
                ranges: groups.iter().flatten().map(|m| m.ranges.clone()).collect(),
            }),
        };
        tree_latency(ctx, &scope, p.histogram_bins, None)?
    };
    let (latency, hist): (Vec<_>, Vec<_>) = match lat {
        Some(l) => l.into_iter().unzip(),
        None => reps.iter().map(|_| (Vec::new(), None)).unzip(),
    };
    let reasons: Vec<Option<ReasonOut>> = latency
        .iter()
        .zip(&roots)
        .map(|(l, &root): (&Vec<TreeLatency>, &u32)| {
            let ideal: Vec<&str> = l
                .iter()
                .filter(|c| c.sinks > 0 && !c.propagated)
                .map(|c| c.clock.as_str())
                .collect();
            let some_propagated = l.iter().any(|c| c.sinks > 0 && c.propagated);
            (!ideal.is_empty()).then(|| ReasonOut {
                code: sc_ctree::codes::IDEAL_CLOCKS.as_str().to_owned(),
                message: format!(
                    "the clock {} of the network of tree {root} is ideal at its sinks: its latency is the constant of the constraints, the same for every sink, and its sinks are {}; propagate it (set_propagated_clock, or timing.clocks = propagated)",
                    ideal.join(", "),
                    if some_propagated {
                        "not in the histogram, which has the propagated clocks"
                    } else {
                        "not in a histogram, which is left out"
                    }
                ),
            })
        })
        .collect();
    for r in reasons.iter().flatten() {
        ctx.env.emit(Diagnostic::new(
            sc_ctree::codes::IDEAL_CLOCKS,
            r.message.clone(),
        ));
    }
    let levels = reps.iter().map(|r| r.levels).max().unwrap_or(0);
    // The Steiner wire and the repeater area, summed over the trees of each network.
    let extra: Vec<Option<(i64, f64)>> = if p.figures_only {
        reps.iter().map(|_| None).collect()
    } else {
        let lut = sc_steiner::Lut::load()?;
        let sk = sc_timing::wire::pd_knobs(&TimingKnobs::default());
        let mut out = Vec::new();
        for g in &groups {
            let mut sum = (0_i64, 0.0_f64);
            for m in g {
                let tree = &rec.trees()[m.tree as usize];
                let e = match &m.ranges {
                    Some(r) => subtree_extra(d, tree, r, &sk, lut)?,
                    None => trees_extra(d, std::slice::from_ref(&Arc::clone(tree)), &sk, lut)?[0],
                };
                sum.0 += e.0;
                sum.1 += e.1;
            }
            out.push(Some(sum));
        }
        out
    };
    let insertion_delay_max_ps = latency
        .iter()
        .flatten()
        .flat_map(|l| [&l.rise, &l.fall])
        .flatten()
        .map(|g| g.max_latency)
        .reduce(f64::max);
    let mut latency = latency.into_iter();
    let mut hist = hist.into_iter();
    let mut reasons = reasons.into_iter();
    let mut extra = extra.into_iter();
    Ok(ReportOut {
        buffer_levels: levels,
        insertion_delay_max_ps,
        cut: None,
        attribution: Vec::new(),
        trees: reps
            .into_iter()
            .zip(&roots)
            .zip(&groups)
            .map(|((r, &root), g)| {
                let extra = extra.next().flatten();
                TreeOut {
                    tree: root,
                    subtree: p.subtree,
                    runs: runs.clone(),
                    network_trees: g
                        .iter()
                        .map(|m| cut::CutTree {
                            tree: m.tree,
                            offset: m.offset,
                        })
                        .collect(),
                    target_skew_ps: rec.trees()[root as usize].meta().target_skew_ps,
                    root: r.root,
                    clocks: r.clocks,
                    parent_gate: None,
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
                    steiner_wire_dbu: extra.map(|e| e.0),
                    repeater_area_um2: extra.map(|e| e.1),
                    latency: latency.next().unwrap_or_default(),
                    histogram: hist.next().flatten(),
                    reason: reasons.next().flatten(),
                }
            })
            .collect(),
    })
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
            A pin behind an odd number of removed inverters would see the inverted clock, so the command refuses (`CTR0202`) and changes nothing. It needs the trees of `cts.build` or `cts.adopt`: a design without live trees is `CTR0201`. All edits are one transaction, so undo brings the trees back.",
        )
        .with_examples(const { &[Example::script("Take an adopted clock tree out", flow_then!("remove", "cts.remove"))] })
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
            "Sets the skew group `name` to the pins `pins`: the sinks to balance together, with the skew target `target_skew_ps` when it is given. `cts.build` does not use it (note `CTS0033`). A group of the same name is replaced. An empty name or no pin is `CTR0304`; a target that is not a finite number of at least 0 is `CTR0302`.",
            "\n\nThe user data lives in the clock tree record by pin name, so it outlives `cts.adopt`, `cts.remove` and the trees being dropped; every step after it hashes it with the design. A name that is no pin of a cell of the top module and no port of it is `CTR0301`, and nothing changes."
        ))
        .with_examples(const { &[Example::script("Group two registers", flow_then!("group", "cts.group", "-name core -pins {f0/CLK f1/CLK} -target_skew_ps 10.0"))] })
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
            "Makes `pin` a balance point: a sink that needs `offset_ps` of latency on top of the tree. `cts.build` does not use it (note `CTS0033`). A balance point on the same pin is replaced. An offset that is not a finite number is `CTR0302`.",
            "\n\nThe user data lives in the clock tree record by pin name, so it outlives `cts.adopt`, `cts.remove` and the trees being dropped; every step after it hashes it with the design. A name that is no pin of a cell of the top module and no port of it is `CTR0301`, and nothing changes."
        ))
        .with_examples(const { &[Example::script("A balance point with an offset", flow_then!("balance", "cts.balance_point", "-pin f2/CLK -offset_ps 25.0"))] })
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
            "Adds `pins` to the exceptions: sinks to leave out of balancing. `cts.build` does not use them (note `CTS0033`) and balances every sink. Pins already listed stay listed once.",
            "\n\nThe user data lives in the clock tree record by pin name, so it outlives `cts.adopt`, `cts.remove` and the trees being dropped; every step after it hashes it with the design. A name that is no pin of a cell of the top module and no port of it is `CTR0301`, and nothing changes."
        ))
        .with_examples(const { &[Example::script("Leave a register out", flow_then!("exclude", "cts.exclude", "-pins f3/CLK"))] })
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
