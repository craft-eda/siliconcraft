//! Scoped maps (`map.scope`): the critical-set selector, the region of a scope, the cover of
//! a region and its splice into the netlist.
//!
//! A region is a set of gates of one module, read from the netlist as it is now
//! (`net_region::import_region`): its nodes are the logic of those gates, its leaves the nets
//! they read that no region gate drives, its outputs the roots read from outside. The region is
//! copied into a scratch Bit IR of its own (one input per leaf, one output per root read from
//! outside), covered there by `cover_timed` and written back in place of its gates. Every
//! table of a region is sized by the region, never by the module or the design.

use std::collections::{BTreeMap, BTreeSet};

use craft_api::diag::Diagnostic;
use craft_bit::{BModuleId, BitIr, Lit, NodeId, NodeKind};
use craft_core::hier_name;
use craft_core::id::{InstId, LibCellId, ModuleId, NetId};
use craft_db::library::{Master, Repeater};
use craft_db::{Design, LibSet, MasterRef, Txn};

use super::MapOpts;
use super::cover::{CoverTiming, Gate, Relax};
use super::delay::{FS_INF, Fs, MatchDelay, ModuleTimes};
use super::engine::CoverInput;
use super::engine::cuts::{CutRank, CutTimes, enumerate_timed_slots_with};
use super::netlist::{check_outputs, gate_pins};
use super::timed::DelayInputs;
use crate::codes::{SYN0416, SYN0431, SYN0461, SYN0465, SYN0534};
use crate::knobs::CRITICAL_RANGE_DEFAULT;
use crate::matchlib::{MatchLib, RegionBuffer};
use crate::timing::{ModuleNets, WireModel};

/// The critical-set selector (`map.critical`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Critical {
    /// Gates whose slack is below the threshold in fs (`None`: below no finite slack).
    Slack(Option<Fs>),
    /// Gates whose slack is at most `wns + epsilon`, epsilon in ps; none when the worst slack is
    /// zero or more (`critical_epsilon` gives the epsilon).
    WnsRange(f64),
    /// The `p` percent of gates with the worst slack, ties by gate instance ID.
    PercentCells(f64),
}

impl Critical {
    /// The selector of the knob values: `mode` is `map.critical`, `slack_ps`
    /// `map.critical_slack`, `epsilon_ps` the epsilon of `wns_range` in ps (from
    /// [`critical_epsilon`]) and `percent` `map.critical_percent`; `None` for an unknown mode.
    #[must_use]
    pub fn from_knobs(
        mode: &str,
        slack_ps: f64,
        epsilon_ps: f64,
        percent: f64,
    ) -> Option<Critical> {
        match mode {
            "slack" => Some(Critical::Slack(super::delay::fs_of_ps(slack_ps))),
            "wns_range" => Some(Critical::WnsRange(epsilon_ps)),
            "percent_cells" => Some(Critical::PercentCells(percent)),
            _ => None,
        }
    }

    /// Which gates are critical. `slack_ps` is the slack of each gate in ps (NaN or infinite:
    /// never picked by `slack` or `wns_range`), `ids` the instance ID of each gate,
    /// The WNS is the least finite slack.
    #[must_use]
    pub fn pick(&self, slack_ps: &[f64], ids: &[u32]) -> Vec<bool> {
        let fs = |s: f64| super::delay::fs_of_ps(s).unwrap_or(FS_INF);
        let finite = |s: f64| s.is_finite();
        match *self {
            Critical::Slack(t) => slack_ps
                .iter()
                .map(|&s| finite(s) && t.is_some_and(|t| fs(s) < t))
                .collect(),
            Critical::WnsRange(eps) => {
                let wns = slack_ps
                    .iter()
                    .copied()
                    .filter(|s| finite(*s))
                    .min_by(f64::total_cmp);
                // A worst slack that is met leaves nothing to remap.
                let Some(wns) = wns.filter(|w| *w < 0.0) else {
                    return vec![false; slack_ps.len()];
                };
                let bound = wns + eps;
                slack_ps.iter().map(|&s| finite(s) && s <= bound).collect()
            }
            Critical::PercentCells(p) => {
                let mut order: Vec<usize> = (0..slack_ps.len()).collect();
                let key = |s: f64| if s.is_nan() { f64::INFINITY } else { s };
                order.sort_by(|&a, &b| {
                    key(slack_ps[a])
                        .total_cmp(&key(slack_ps[b]))
                        .then(ids[a].cmp(&ids[b]))
                });
                #[allow(
                    clippy::cast_possible_truncation,
                    clippy::cast_sign_loss,
                    clippy::cast_precision_loss,
                    reason = "p is in 0..=100, so the count is in 0..=len"
                )]
                let n = ((p / 100.0) * slack_ps.len() as f64).ceil() as usize;
                let mut out = vec![false; slack_ps.len()];
                for &i in order.iter().take(n.min(slack_ps.len())) {
                    out[i] = true;
                }
                out
            }
        }
    }
}

/// The measured error of the timer of a step's model, in ps: how far the model the mapper reads
/// can be from the timer that judges the result.
#[derive(Clone, Debug, PartialEq)]
pub struct TimerError {
    /// The error in ps.
    pub ps: f64,
    /// Where the measurement is from.
    pub source: String,
}

/// The width in ps of the critical band: `range` (`map.critical_range`) times `path_ps`, the
/// delay of the worst path (`sc_timing::TimingReady::worst_path_delay`), halved once for each
/// halving of the worst slack `wns_ps` below `narrow` (`map.critical_narrow`) times that delay,
/// and the number of halvings. So the band is as wide as a share of the path while the worst
/// slack is far from zero, and follows the worst slack in steps of a factor of two near it:
/// between `range / narrow` and half of that times the magnitude of the worst slack.
///
/// The delay of a path does not move with the clock period, and the steps are a factor of two
/// apart, so the band has the same width at every period between two steps: a change of the
/// period by a few ps takes the same gates. A band that is a share of the worst slack moves
/// its edge over the gates with every change of the period. `narrow` 0 never halves. The one
/// rule of the remap rounds and of the trees of the stage `buffer`.
#[must_use]
pub fn critical_band_ps(range: f64, narrow: f64, path_ps: f64, wns_ps: f64) -> (f64, u32) {
    let gap = wns_ps.abs();
    let (mut band, mut edge, mut halved) = (range * path_ps, narrow * path_ps, 0);
    // Halving, not a logarithm: the same bits on every platform. 64 halvings leave no band.
    while gap < edge && halved < 64 {
        band *= 0.5;
        edge *= 0.5;
        halved += 1;
    }
    (band, halved)
}

/// What the epsilon of the critical band is read from.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BandIn {
    /// The delay of the worst path in ps.
    pub path_ps: f64,
    /// The worst slack in ps.
    pub wns_ps: f64,
    /// `map.critical_range`.
    pub range: f64,
    /// `map.critical_narrow`.
    pub narrow: f64,
    /// The times the band is doubled: a loop of rounds doubles it for the round after one
    /// that made no edit or was no gain (`Rounds::widened` of the round driver), 0 otherwise.
    pub widened: u32,
}

/// `eps` doubled `widened` times (at most 64 times: the same bits on every platform).
fn doubled(eps: f64, widened: u32) -> f64 {
    let mut e = eps;
    for _ in 0..widened.min(64) {
        e *= 2.0;
    }
    e
}

/// The epsilon of `map.critical = wns_range` in ps (Singh et al. 1988, the epsilon-critical
/// network). The measured timer error `measured` is the epsilon when the knob `map.critical_range`
/// is not given; a given knob (`knob_given`) is the user's and wins: the band of `b`
/// ([`critical_band_ps`]), with the note `SYN0461`. Without a measurement the registered range
/// applies in place of `b.range`, with the note `SYN0465` that names `model`. Pure: the note is
/// returned, not raised. The epsilon is doubled `b.widened` times; the note names the band of the
/// rule and is the same for every doubling, since a loop emits it once, for its first round.
#[must_use]
pub fn critical_epsilon(
    b: BandIn,
    knob_given: bool,
    measured: Option<&TimerError>,
    model: &str,
) -> (f64, Option<Diagnostic>) {
    let halvings = |n: u32| {
        if n == 0 {
            String::new()
        } else {
            format!(
                ", halved {n} times for a worst slack within {} times that delay (`map.critical_narrow`)",
                b.narrow
            )
        }
    };
    if knob_given {
        let range = b.range;
        let (eps, n) = critical_band_ps(range, b.narrow, b.path_ps, b.wns_ps);
        let eps = doubled(eps, b.widened);
        let instead = measured.map_or_else(String::new, |m| {
            format!(
                ", in place of the measured timer error of {} ps ({})",
                m.ps, m.source
            )
        });
        let note = Diagnostic::new(
            SYN0461,
            format!(
                "`map.critical_range` is given as {range}: the epsilon of `map.critical = wns_range` is {eps} ps, {range} times the delay of the worst path{}{instead}",
                halvings(n)
            ),
        );
        return (eps, Some(note));
    }
    if let Some(m) = measured {
        return (doubled(m.ps, b.widened), None);
    }
    let (eps, n) = critical_band_ps(CRITICAL_RANGE_DEFAULT, b.narrow, b.path_ps, b.wns_ps);
    let eps = doubled(eps, b.widened);
    let note = Diagnostic::new(
        SYN0465,
        format!(
            "no measured timer error for the model `{model}`: the epsilon of `map.critical = wns_range` is {eps} ps, the registered `map.critical_range` of {CRITICAL_RANGE_DEFAULT} times the delay of the worst path{}",
            halvings(n)
        ),
    );
    (eps, Some(note))
}

/// Whether `m` is a buffer: [`Master::repeater`] that copies its input. A three-state cell or a
/// well-tap level shifter is not one.
#[must_use]
pub fn is_buffer(m: &Master) -> bool {
    m.repeater().is_some_and(|r| r.kind == Repeater::Buffer)
}

/// The region of a scoped map in one module.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Region {
    /// The gates the region replaces, ascending by root literal.
    pub gates: Vec<(Lit, InstId)>,
    /// The Bit IR nodes the region covers, ascending.
    pub nodes: Vec<NodeId>,
    /// The leaves: per node outside the region that a region node reads, the literal of it
    /// that has a net (the positive one when both have), ascending.
    pub leaves: Vec<Lit>,
}

/// What [`cover_region`] reads besides the region and the library.
#[derive(Clone, Copy)]
pub struct RegionRun<'a> {
    /// The delay of a match.
    pub model: &'a dyn MatchDelay,
    /// The wire model of the structural load.
    pub wire: &'a dyn WireModel,
    /// The cut ranking.
    pub rank: CutRank,
    /// How missed outputs are relaxed.
    pub relax: Relax,
    /// Whether the cover may take cells with two outputs (half and full adders): the cuts then
    /// carry the small-cut slot, the pairs are found on the region (`multi::find_in`) and the
    /// cover chooses per node between a group and single-output cells.
    ///
    /// Memory: the slot cuts of a region (up to `2 * priority_cuts + 1` per node) and the pair
    /// records of its cuts, on top of the cuts of a cover without groups. A wave of regions
    /// holds that of its largest region per thread, so the peak is the wave size times the
    /// largest region, which `map.region_cost` bounds.
    pub groups: bool,
    /// The rule for the cells with two outputs and one drive: the slack such a cell must leave
    /// at each of its roots, the width of the critical range of the step
    /// (`DelayInputs::group_margin`). `None` takes such a cell wherever it fits.
    pub group_margin: Option<crate::GroupMargin>,
}

/// The cover of a region, in the literals of its module.
#[derive(Clone, Debug, PartialEq)]
pub struct RegionCover {
    /// The cells, in the order of the scratch cover. A root is a literal of the module.
    pub gates: Vec<Gate>,
    /// The wires of the cover inside the region (literal, literal of its driver).
    pub wires: Vec<(Lit, Lit)>,
    /// The outputs the cover drives with no gate of their own (output literal, literal it is
    /// a wire to): an output equal to a leaf, to the root of another output, to the
    /// complement of one of them (the source is then the complemented literal, read from the
    /// inverter of that net), or constant. The splice drives each with the buffer of
    /// [`MatchLib::buffer`], so the net of the output stays.
    pub feeds: Vec<(Lit, Lit)>,
    /// The area of the cells.
    pub area: f64,
    /// The times of the cover.
    pub timing: Option<CoverTiming>,
}

/// Covers `region` of module `m` for the literals `outputs` (ascending; region roots read
/// from outside), with `times` keyed by literals of the module: the arrival of each leaf and
/// the required time and outside load of each output.
///
/// # Errors
/// The errors of `CoverEngine::cover`; `SYN0416` when the scratch copy of the region cannot
/// be built, or when an output is a wire to itself (a buffer from a net to the same net).
#[allow(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    clippy::many_single_char_names,
    clippy::similar_names,
    reason = "the parts of one region map, in the order they are built"
)]
pub fn cover_region(
    ir: &BitIr,
    m: BModuleId,
    e: &ModuleNets,
    region: &Region,
    outputs: &[Lit],
    times: &ModuleTimes,
    lib: &MatchLib,
    opts: &MapOpts,
    run: &RegionRun<'_>,
) -> Result<RegionCover, Diagnostic> {
    let err =
        |what: String| Diagnostic::new(SYN0416, format!("module `{}`: {what}", ir.module_name(m)));
    // The net of each region root literal, so that a leaf on that net (a wire of the earlier
    // cover to the root) reads the new root instead of a net the splice frees.
    let root_net: BTreeMap<u32, Lit> = region
        .gates
        .iter()
        .filter_map(|(l, _)| e.net(*l).map(|n| (n.raw(), *l)))
        .collect();
    let mut sub = BitIr::new();
    let sm = sub.add_module("region");
    // The copy keeps the scopes of the module, so that the cells of the region cover have the
    // origins of the roots they are chosen for.
    sub.set_module_scopes(sm, ir.module_scopes(m))
        .map_err(|d| err(d.message))?;
    // By node of the module: the scratch literal of its positive literal.
    let mut map: BTreeMap<u32, Lit> = BTreeMap::new();
    let mut alias: BTreeMap<u32, Lit> = BTreeMap::new();
    let mut back: Vec<Lit> = vec![Lit::FALSE];
    let mut st = ModuleTimes::default();
    let mut bit = 0u32;
    for &l in &region.leaves {
        if let Some(r) = e.net(l).and_then(|n| root_net.get(&n.raw())) {
            // l is carried by the net of root r: l equals r.
            alias.insert(l.node().raw(), if l.is_compl() { r.not() } else { *r });
            continue;
        }
        let x = sub.add_input(sm, "l", bit).map_err(|d| err(d.message))?;
        bit += 1;
        push_back(&mut back, x, l);
        map.insert(l.node().raw(), if l.is_compl() { x.not() } else { x });
        if let Some(a) = times.arrival(l) {
            st.inputs.push((x, a));
        }
    }
    // Node IDs are not a topological order: a replacement of uses (the logic optimisation
    // splice) points an older node at a newer one. The copy visits fanins first, so every
    // node it reads is already copied.
    let order = topological_nodes(ir, &region.nodes, &alias).map_err(err)?;
    for &n in &order {
        let [a, b] = ir.fanins(n);
        let (Some(x), Some(y)) = (lit_of(&map, &alias, a), lit_of(&map, &alias, b)) else {
            return Err(err(format!(
                "node {} of the region reads a node that is neither in the region nor a leaf with a net",
                n.raw()
            )));
        };
        let s = match ir.node_kind(n) {
            NodeKind::Xor => sub.xor(sm, x, y, None),
            _ => sub.and(sm, x, y, None),
        }
        .map_err(|d| err(d.message))?;
        sub.set_node_origin(s.node(), ir.node_origin(n))
            .map_err(|d| err(d.message))?;
        push_back(&mut back, s, Lit::new(n, false));
        map.insert(n.raw(), s);
    }
    let mut demands = Vec::with_capacity(outputs.len());
    let mut caps = Vec::with_capacity(outputs.len());
    for (k, &o) in outputs.iter().enumerate() {
        let Some(x) = lit_of(&map, &alias, o) else {
            return Err(err(format!(
                "output literal {} is not in the region",
                o.raw()
            )));
        };
        sub.add_output(sm, "o", u32::try_from(k).unwrap_or(u32::MAX), x)
            .map_err(|d| err(d.message))?;
        demands.push(x);
        caps.push(times.load(o).unwrap_or(run.model.c_ref_ff()));
        let r = times.required(o);
        if r != FS_INF {
            st.outputs.push((x, r));
        }
        if let Some(c) = times.load(o) {
            st.loads.push((x, c));
        }
    }
    st.inputs.sort_by_key(|e| e.0.raw());
    st.outputs.sort_by_key(|e| e.0.raw());
    st.outputs.dedup_by_key(|e| e.0.raw());
    st.loads.sort_by_key(|e| e.0.raw());
    st.loads.dedup_by_key(|e| e.0.raw());
    let nodes = sub.nodes_of(sm);
    let mapper = super::engine::area_mapper(lib);
    let cuts = enumerate_timed_slots_with(
        &sub,
        sm,
        &nodes,
        opts.cut_size,
        opts.priority_cuts,
        lib,
        mapper.cost(),
        &CutTimes {
            model: run.model,
            wire: run.wire,
            times: &st,
            demands: &demands,
            sink_caps: Some(&caps),
            rank: run.rank,
        },
        run.groups,
        // The region is covered inside a task of a module: its waves run whole on that thread.
        u64::MAX,
    );
    let groups = if run.groups {
        super::multi::find_in(&sub, &cuts, lib, u64::MAX).0
    } else {
        Vec::new()
    };
    let timed = DelayInputs {
        model: run.model,
        wire: run.wire,
        times: &st,
        sink_caps: Some(&caps),
        relax: run.relax,
        group_margin: run.group_margin,
    };
    let input = CoverInput {
        role_nodes: &[],
        ir: &sub,
        module: sm,
        cuts: &cuts,
        lib,
        demands: &demands,
        groups: &groups,
        exact: 2,
        exact_stop: false,
        flop_qn: &[],
        timed: Some(&timed),
        live: None,
        chunk_cost: craft_kernel::TASK_COST,
    };
    let cover = mapper.cover(&input).map(|r| r.cover).map_err(|mut d| {
        d.message = format!("region of module `{}`: {}", ir.module_name(m), d.message);
        d
    })?;
    let t = |x: Lit| {
        let b = back[x.node().index()];
        if x.is_compl() { b.not() } else { b }
    };
    // An output with no gate of its own (a wire to a leaf or to another root, or a constant)
    // is driven by a buffer of the splice from the literal it is a wire to.
    let mut feeds = Vec::new();
    for (&o, &x) in outputs.iter().zip(&demands) {
        if cover.driver(x) != x || !cover.gates.iter().any(|g| g.roots().any(|r| r == x)) {
            let src = t(cover.driver(x));
            // A wire from a net to itself has no driver: a fault of the cover.
            if src == o && src.node().raw() != 0 {
                return Err(err(format!(
                    "output literal {} is a wire to itself",
                    o.raw()
                )));
            }
            feeds.push((o, src));
        }
    }
    Ok(RegionCover {
        gates: cover
            .gates
            .iter()
            .map(|g| Gate {
                root: t(g.root),
                cell: g.cell,
                inputs: g.inputs.iter().map(|&x| t(x)).collect(),
                root_out: g.root_out,
                partners: g.partners.iter().map(|&(p, x)| (p, t(x))).collect(),
                copy: g.copy,
                input_copies: g.input_copies.clone(),
            })
            .collect(),
        wires: cover.wires.iter().map(|&(x, y)| (t(x), t(y))).collect(),
        feeds,
        area: cover.area,
        timing: cover.timing,
    })
}

/// The nodes of a region with the nodes they read first. A node reads a node of the region
/// directly or through a leaf that is a wire to a region root (`alias`, by node). Nodes come in
/// ascending ID order wherever that is already a valid order, so the order of a region whose
/// IDs are topological does not change. The order is `craft_bit::post_order`, with a table the
/// size of the region.
///
/// # Errors
/// A message when the nodes read each other in a loop.
fn topological_nodes(
    ir: &BitIr,
    nodes: &[NodeId],
    alias: &BTreeMap<u32, Lit>,
) -> Result<Vec<NodeId>, String> {
    let dep = |i: usize, k: usize| -> Option<usize> {
        let c = ir.fanins(nodes[i])[k].node();
        match nodes.binary_search(&c) {
            Ok(j) => Some(j),
            Err(_) => alias
                .get(&c.raw())
                .and_then(|r| nodes.binary_search(&r.node()).ok()),
        }
    };
    craft_bit::post_order(nodes.len(), |_| true, dep)
        .map(|order| order.into_iter().map(|i| nodes[i]).collect())
        .map_err(|l| {
            format!(
                "node {} of the region reads itself through the region",
                nodes[l.node].raw()
            )
        })
}

/// The scratch literal of module literal `l`: through the node map, or through the root a
/// leaf is an alias of.
fn lit_of(map: &BTreeMap<u32, Lit>, alias: &BTreeMap<u32, Lit>, l: Lit) -> Option<Lit> {
    if l.node().raw() == 0 {
        return Some(l);
    }
    let n = l.node().raw();
    let x = if let Some(x) = map.get(&n) {
        *x
    } else {
        let r = alias.get(&n)?;
        let y = *map.get(&r.node().raw())?;
        if r.is_compl() { y.not() } else { y }
    };
    Some(if l.is_compl() { x.not() } else { x })
}

/// Records that scratch literal `x` is module literal `l`.
fn push_back(back: &mut Vec<Lit>, x: Lit, l: Lit) {
    let i = x.node().index();
    if back.len() <= i {
        back.resize(i + 1, Lit::FALSE);
    }
    back[i] = if x.is_compl() { l.not() } else { l };
}

/// The next free index `k` of the names `g<k>` and `n<k>` of each module: one more than the
/// largest such local name of a live instance or net of the module, in any scope (the name
/// `u1/g5` has the local name `g5`). One pass over the design.
#[must_use]
pub fn next_names(d: &Design) -> BTreeMap<u32, u32> {
    let mut out: BTreeMap<u32, u32> = BTreeMap::new();
    let mut see = |m: ModuleId, name: &str, p: char| {
        let (_, local) = hier_name::split_leaf(name);
        if let Some(k) = local.strip_prefix(p).and_then(|r| r.parse::<u32>().ok()) {
            let e = out.entry(m.raw()).or_insert(0);
            *e = (*e).max(k.saturating_add(1));
        }
    };
    for i in 0..d.insts.len() {
        if *d.insts.alive.get(i) {
            see(*d.insts.parent.get(i), &d.inst_name(i), 'g');
        }
    }
    for n in 0..d.nets.len() {
        if d.nets.is_alive(NetId::new(n)) {
            see(*d.nets.parent.get(n), &d.net_name(n), 'n');
        }
    }
    out
}

/// What [`splice`] made.
#[derive(Clone, Debug, PartialEq)]
pub struct Spliced {
    /// The literal table of the module after the splice.
    pub nets: ModuleNets,
    /// The instances made and their cells, in cover order.
    pub created: Vec<(InstId, LibCellId)>,
    /// The instances deleted, ascending by root literal.
    pub deleted: Vec<InstId>,
}

/// Replaces the gates of `region` in netlist module `e.module` by the cells of `cover`, in
/// one transaction: the region's instances are deleted, the outputs keep their nets (and IDs),
/// the nets of the other region roots are reused for new internal signals, new gates and nets
/// continue the names of the module from `next`, and the literal table is updated. A new cell
/// lies in the scope of its deciding root (`scope_ids` gives the scope table row of each scope of
/// the scope tree of `ir`; the root when it has none), so the hierarchy stays true. Instances
/// outside the region are not touched.
///
/// An output the cover drives with no gate of its own is driven by `buffer`.
///
/// # Errors
/// `SYN0431` when the cover has such an output and `buffer` is `None` (nothing is changed);
/// `SYN0416` when a literal the cover reads has no net; the errors of the transaction.
#[allow(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    clippy::similar_names,
    reason = "the parts of one splice, in the order they are made"
)]
pub fn splice(
    ir: &BitIr,
    txn: &mut Txn<'_>,
    libs: &LibSet,
    buffer: Option<RegionBuffer>,
    e: &ModuleNets,
    region: &Region,
    outputs: &[Lit],
    cover: &RegionCover,
    scope_ids: &[craft_core::id::ScopeId],
    next: &mut u32,
) -> Result<Spliced, Diagnostic> {
    let dm = e.module;
    let scope_at = |origin: u32| {
        scope_ids
            .get(origin as usize)
            .copied()
            .unwrap_or(craft_core::id::ScopeId::ROOT)
    };
    if buffer.is_none() && !cover.feeds.is_empty() {
        return Err(no_buffer(
            txn.name(*txn.design().modules.name.get(dm.raw())),
            cover.feeds.len(),
        ));
    }
    let mname = txn
        .name(*txn.design().modules.name.get(dm.raw()))
        .to_owned();
    let err = |what: String| Diagnostic::new(SYN0416, format!("module {mname}: {what}"));
    let outs: BTreeSet<u32> = outputs.iter().map(|l| l.raw()).collect();
    let mut freed: BTreeSet<u32> = BTreeSet::new();
    for (l, _) in &region.gates {
        if !outs.contains(&l.raw())
            && let Some(n) = e.net(*l)
        {
            freed.insert(n.raw());
        }
    }
    // A cell with several outputs has a row for each root and is deleted once.
    let mut deleted = Vec::with_capacity(region.gates.len());
    let mut seen: BTreeSet<u32> = BTreeSet::new();
    for (_, i) in &region.gates {
        if seen.insert(i.raw()) {
            txn.delete_inst(*i).map_err(Diagnostic::from)?;
            deleted.push(*i);
        }
    }
    let mut spare: Vec<u32> = freed.iter().copied().collect();
    spare.reverse();
    let mut new_net: BTreeMap<u32, NetId> = BTreeMap::new();
    for g in &cover.gates {
        for root in g.roots() {
            let n = if outs.contains(&root.raw()) {
                e.net(root)
                    .ok_or_else(|| err(format!("output literal {} has no net", root.raw())))?
            } else if let Some(n) = spare.pop() {
                NetId::new(n)
            } else {
                let n = txn
                    .add_net(craft_db::ROOT_SCOPE, &format!("n{next}"), dm)
                    .map_err(Diagnostic::from)?;
                *next += 1;
                n
            };
            new_net.insert(root.raw(), n);
        }
    }
    if let Some(g) = cover
        .gates
        .iter()
        .find(|g| g.copy != 0 || g.input_copies.iter().any(|&c| c != 0))
    {
        return Err(err(format!(
            "the region cover has a copy of the gate of literal {}, which a splice does not take",
            g.root.raw()
        )));
    }
    let mut created = Vec::with_capacity(cover.gates.len());
    for g in &cover.gates {
        let master = libs.master(g.cell);
        let Some((ins, out_pins)) = gate_pins(master) else {
            return Err(err(format!(
                "cell {} is no combinational cell",
                master.name
            )));
        };
        if let Err(why) = check_outputs(g, &out_pins, &master.name) {
            return Err(Diagnostic::new(SYN0534, format!("module {mname}: {why}")));
        }
        if ins.len() != g.inputs.len() {
            return Err(err(format!(
                "a gate has {} inputs and cell {} has {} input pins",
                g.inputs.len(),
                master.name,
                ins.len()
            )));
        }
        let inst = txn
            .add_inst(
                scope_at(g.origin(ir)),
                &format!("g{next}"),
                dm,
                MasterRef::LibCell(g.cell),
            )
            .map_err(Diagnostic::from)?;
        *next += 1;
        txn.set_inst_dp_region(inst, ir.node_dp_region(g.deciding_root().node()))
            .map_err(Diagnostic::from)?;
        for (pin, lit) in ins.iter().zip(&g.inputs) {
            let net = if lit.node().raw() == 0 {
                txn.add_const_net(dm, lit.is_compl())
                    .map_err(Diagnostic::from)?
            } else if let Some(n) = new_net.get(&lit.raw()) {
                *n
            } else {
                e.net(*lit)
                    .filter(|n| !freed.contains(&n.raw()))
                    .ok_or_else(|| {
                        err(format!(
                            "the region cover reads literal {}, which has no net",
                            lit.raw()
                        ))
                    })?
            };
            connect(txn, inst, master, *pin, net)?;
        }
        for (pos, root) in g.outputs() {
            connect(
                txn,
                inst,
                master,
                out_pins[usize::from(pos)],
                new_net[&root.raw()],
            )?;
        }
        created.push((inst, g.cell));
    }
    // An output with no gate of its own: a buffer from the net of the literal it is a wire to.
    let mut fed: Vec<(Lit, InstId)> = Vec::with_capacity(cover.feeds.len());
    if let Some(RegionBuffer {
        cell: buf,
        input: ins,
        output: outp,
    }) = buffer
    {
        for &(out, src) in &cover.feeds {
            let onet = e
                .net(out)
                .ok_or_else(|| err(format!("output literal {} has no net", out.raw())))?;
            let snet = if src.node().raw() == 0 {
                txn.add_const_net(dm, src.is_compl())
                    .map_err(Diagnostic::from)?
            } else if let Some(n) = new_net.get(&src.raw()) {
                *n
            } else {
                e.net(src)
                    .filter(|n| !freed.contains(&n.raw()))
                    .ok_or_else(|| {
                        err(format!(
                            "output literal {} is a wire to literal {}, which has no net",
                            out.raw(),
                            src.raw()
                        ))
                    })?
            };
            let master = libs.master(buf);
            let inst = txn
                .add_inst(
                    scope_at(ir.node_origin(out.node())),
                    &format!("g{next}"),
                    dm,
                    MasterRef::LibCell(buf),
                )
                .map_err(Diagnostic::from)?;
            *next += 1;
            txn.set_inst_dp_region(inst, ir.node_dp_region(out.node()))
                .map_err(Diagnostic::from)?;
            connect(txn, inst, master, ins, snet)?;
            connect(txn, inst, master, outp, onet)?;
            created.push((inst, buf));
            fed.push((out, inst));
        }
    }
    // The literal table: the rows of freed nets and deleted gates go, the new roots and the
    // wires of the region cover come.
    let mut nets: BTreeMap<u32, NetId> = e
        .nets
        .iter()
        .filter(|(_, n)| !freed.contains(&n.raw()))
        .map(|(l, n)| (l.raw(), *n))
        .collect();
    for (&l, &n) in &new_net {
        nets.entry(l).or_insert(n);
    }
    for &(x, y) in &cover.wires {
        if let Some(&n) = new_net.get(&y.raw()) {
            nets.entry(x.raw()).or_insert(n);
        }
    }
    let gone: BTreeSet<u32> = deleted.iter().map(|i| i.raw()).collect();
    let mut gates: BTreeMap<u32, InstId> = e
        .gates
        .iter()
        .filter(|(_, i)| !gone.contains(&i.raw()))
        .map(|(l, i)| (l.raw(), *i))
        .collect();
    for (g, (inst, _)) in cover.gates.iter().zip(&created) {
        for root in g.roots() {
            gates.entry(root.raw()).or_insert(*inst);
        }
    }
    for &(out, inst) in &fed {
        gates.entry(out.raw()).or_insert(inst);
    }
    Ok(Spliced {
        nets: ModuleNets {
            bit: e.bit,
            module: dm,
            nets: nets
                .into_iter()
                .map(|(l, n)| (Lit::from_raw(l), n))
                .collect(),
            gates: gates
                .into_iter()
                .map(|(l, i)| (Lit::from_raw(l), i))
                .collect(),
        },
        created,
        deleted,
    })
}

/// The diagnostic of a region left as it is because `outputs` of its cover need a buffer and
/// the mapping has none to choose (`SYN0431`).
#[must_use]
pub fn no_buffer(module: &str, outputs: usize) -> Diagnostic {
    Diagnostic::new(
        SYN0431,
        format!(
            "module {module}: the region is left as it is: {outputs} output(s) of its cover need a buffer and no usable buffer exists"
        ),
    )
}

fn connect(
    txn: &mut Txn<'_>,
    inst: InstId,
    master: &Master,
    idx: u16,
    net: NetId,
) -> Result<(), Diagnostic> {
    let pin = master.pins.get(usize::from(idx)).ok_or_else(|| {
        Diagnostic::new(SYN0416, format!("cell {} has no pin {idx}", master.name))
    })?;
    let p = txn.add_pin(inst, &pin.name).map_err(Diagnostic::from)?;
    txn.connect(p, Some(net)).map_err(Diagnostic::from)?;
    Ok(())
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "tests; the nodes are named as in the formulas"
)]
mod tests {
    use super::*;

    /// `a = i0 & i1`, `b = a & i2` and `c = b & i3`: the IDs are topological.
    fn chain() -> (BitIr, Vec<NodeId>, Vec<Lit>) {
        let mut ir = BitIr::new();
        let m = ir.add_module("top");
        let i: Vec<Lit> = (0..4).map(|k| ir.add_input(m, "i", k).unwrap()).collect();
        let a = ir.and(m, i[0], i[1], None).unwrap();
        let b = ir.and(m, a, i[2], None).unwrap();
        let c = ir.and(m, b, i[3], None).unwrap();
        (ir, vec![a.node(), b.node(), c.node()], i)
    }

    #[test]
    fn topological_ids_keep_their_order_and_a_newer_fanin_comes_first() {
        let (ir, nodes, _) = chain();
        assert_eq!(
            topological_nodes(&ir, &nodes, &BTreeMap::new()).unwrap(),
            nodes
        );
        // `n = t1 & i2` is older than `t2`, and the use of `t1` is replaced by `t2`: `n` reads
        // a node with a higher ID, so `t2` is listed before it.
        let mut ir = BitIr::new();
        let m = ir.add_module("top");
        let i: Vec<Lit> = (0..4).map(|k| ir.add_input(m, "i", k).unwrap()).collect();
        let t1 = ir.and(m, i[0], i[1], None).unwrap();
        let n = ir.and(m, t1, i[2], None).unwrap();
        let t2 = ir.xor(m, i[0], i[3], None).unwrap();
        ir.replace_uses(t1, t2).unwrap();
        let ids = [t1.node(), n.node(), t2.node()];
        assert_eq!(
            topological_nodes(&ir, &ids, &BTreeMap::new()).unwrap(),
            vec![ids[0], ids[2], ids[1]]
        );
    }

    #[test]
    fn nodes_that_read_each_other_through_a_wire_are_a_loop() {
        let (ir, nodes, i) = chain();
        // `i[2]` is a wire to the root `b`, which reads `i[2]` itself.
        let wire: BTreeMap<u32, Lit> = [(i[2].node().raw(), Lit::new(nodes[1], false))].into();
        let err = topological_nodes(&ir, &nodes, &wire).unwrap_err();
        assert_eq!(
            err,
            format!(
                "node {} of the region reads itself through the region",
                nodes[1].raw()
            )
        );
    }
}
