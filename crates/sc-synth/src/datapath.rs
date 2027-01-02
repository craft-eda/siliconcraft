//! The adder regions of the Bit IR and their rebuild as another architecture: the Bit IR half of
//! The stage `datapath`.
//!
//! [`adder_sites`] reads every arithmetic region of kind `Add` whose boundary is intact: every
//! gate of the region reads only gates of the region, operand role nodes or constants, and the
//! logic outside reads only its sum and carry-out role nodes (a boundary check that changes
//! nothing; a region that fails it is left as lowered and counted by reason). [`rebuild`] builds
//! the chosen architecture of a set of sites in one batch: the new adders are built in the same
//! module with the region tag, each is checked against the adder it replaces (simulation on the
//! operand roles as shared free inputs; a difference is settled over the logic that drives the
//! operands, see `check_with_operands`), then one `UseIndex` of the old output nodes, one
//! `replace_uses_many_indexed` for the readers of all of them and one `kill_nodes` of all old
//! gates replace the regions, and the role literals follow their replacements.
//!
//! Cost: the boundary check and the collection of the region gates are one pass over the rows of
//! the modules that have regions and one `BitIr::reads_of` call over the region gates of the
//! design (serial scans, linear in the design and run once, never per region); the build and the
//! splice follow the rebuilt gates and their readers (one scan of the design for the index, in
//! parts that run in parallel); the simulation check is parallel by region, each cone sized by
//! its region. Only a region that differs there costs the fan-in cone of its operands and a
//! proof within the conflict budget; peak memory is the threads times the largest such cone. Nothing loops over regions times design nodes. The serial parts are the builds
//! into the shared Bit IR (edit-sized: the new gates) and the three batched edits.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::Arc;

use craft_api::diag::Diagnostic;
use craft_bit::{BModuleId, BitIr, Lit, NodeId, NodeKind, UseIndex, name_key};
use craft_core::id::DpRegionId;
use craft_db::Role;
use craft_kernel::Job;
use craft_sat::{BatSolver, Budget, SatKnobs};
use sc_check::{
    CheckKnobs, CheckOpts, ConeSim, CutPoint, OutStatus, check_comb, comb_cut, keyed, pair,
};

use crate::adders::{BitSink, build_adder_as, live_positions};
use crate::codes::{SYN1401, SYN1405, SYN1414};
use crate::prefix::{AdderArch, PrefixGraph};

/// One adder region with an intact boundary, as the selection reads it.
#[derive(Clone, Debug)]
pub struct AdderSite {
    /// The module of the region.
    pub module: BModuleId,
    /// The region.
    pub region: DpRegionId,
    /// The literals of operand `a`, bit 0 upward (constants stay constants).
    pub a: Vec<Lit>,
    /// The literals of operand `b`.
    pub b: Vec<Lit>,
    /// The carry-in (constant false for none).
    pub cin: Lit,
    /// The output of each role literal of `outs`: `Some(bit)` a sum bit, `None` the carry out.
    pub want: Vec<Option<u32>>,
    /// The role literal of each output, in the order of `want`.
    pub outs: Vec<Lit>,
    /// The gates of the region, ascending.
    pub gates: Vec<NodeId>,
    /// The operand positions with no role, which `a` and `b` hold as the constant 0
    /// ([`SiteRules::pruned_operands`]).
    pub pruned: u32,
    /// The gates of other adder regions that the gates of the region read, with the gates those
    /// read, down to the operand role nodes, ascending ([`SiteRules::shared_gates`]). They are
    /// not gates of the region: a rebuild leaves them.
    pub foreign: Vec<NodeId>,
    /// The gates of the region that are no output role and that gates of other adder regions
    /// read, with the gates of the region those read ([`SiteRules::shared_gates`]). A rebuild
    /// keeps the ones that are still read.
    pub lent: u32,
}

impl AdderSite {
    /// The number of prefix positions a candidate graph of this site runs over.
    #[must_use]
    pub fn live(&self) -> usize {
        live_positions(&self.a, &self.b, self.cin)
    }

    /// Whether the carry out is an output.
    #[must_use]
    pub fn needs_cout(&self) -> bool {
        self.want.iter().any(Option::is_none)
    }

    /// The share of the adder that a rebuild of the region removes: its gates less the ones it
    /// lends, over its gates and the foreign ones it reads. 1 for a region that shares no gate.
    /// An adder timed alone holds all of these gates, so its area times this share is the area
    /// that the region gives up.
    #[must_use]
    #[allow(clippy::cast_precision_loss, reason = "gate counts far below 2^53")]
    pub fn own_share(&self) -> f64 {
        let all = self.gates.len() + self.foreign.len();
        if all == 0 {
            return 1.0;
        }
        self.gates.len().saturating_sub(self.lent as usize) as f64 / all as f64
    }
}

/// Why a region is left as lowered.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Skip {
    /// The region has no gate of its own.
    NoGates,
    /// The operand roles are not two runs of bits from 0.
    Operands,
    /// An output role is a constant, an operand or shared with another output.
    Outputs,
    /// A gate of the region reads a node that is no gate of the region and no operand.
    ReadsOutside,
    /// The logic outside the region reads a gate that is no output role.
    ReadFromOutside,
    /// An operand role node is a gate of the region.
    OperandInside,
}

impl Skip {
    /// Every reason, in order.
    pub const ALL: [Skip; 6] = [
        Skip::NoGates,
        Skip::Operands,
        Skip::Outputs,
        Skip::ReadsOutside,
        Skip::ReadFromOutside,
        Skip::OperandInside,
    ];

    /// The name of the reason, as the metrics spell it.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Skip::NoGates => "no_gates",
            Skip::Operands => "operands",
            Skip::Outputs => "outputs",
            Skip::ReadsOutside => "reads_outside",
            Skip::ReadFromOutside => "read_from_outside",
            Skip::OperandInside => "operand_inside",
        }
    }
}

/// How [`adder_sites_with`] reads the operand roles.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct SiteRules {
    /// An operand position with no role is read as the constant 0 (`datapath.pruned_operands`).
    /// A role is taken off an operand only when its node is dead (`arith::prune_unread_operands`):
    /// nothing reads the node, so no output of the region depends on it, and the sum of the
    /// operands with that bit at any constant has the same outputs. Off, such a region is left
    /// as lowered ([`Skip::Operands`]).
    pub pruned_operands: bool,
    /// The fault `datapath.pruned_operands_packed` of the tests: the bits of an operand that have
    /// a role are read as its positions from 0, in order, and the constants fill the top.
    pub pruned_packed: bool,
    /// Two adder regions with equal operand bits share gates (the lowering hashes them, and the
    /// first region keeps them). With this rule a region whose gates read gates of other adder
    /// regions is a site when the cones of those gates end at its own operand role nodes
    /// ([`AdderSite::foreign`]), and a region whose inner gates are read from outside only by
    /// gates of other adder regions is a site too ([`AdderSite::lent`]). Off, they are left as
    /// lowered ([`Skip::ReadsOutside`], [`Skip::ReadFromOutside`]).
    pub shared_gates: bool,
}

impl Default for SiteRules {
    fn default() -> Self {
        SiteRules {
            pruned_operands: false,
            pruned_packed: false,
            shared_gates: true,
        }
    }
}

/// A region left as lowered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Skipped {
    /// The region.
    pub region: DpRegionId,
    /// The reason.
    pub why: Skip,
    /// The live gates that carry the tag of the region (0 for a region whose roles do not read
    /// as an adder: its gates are not collected).
    pub gates: u64,
    /// What the reader found, for the report of the stage.
    pub detail: String,
}

/// The roles of a region read as an adder: operands, carry-in and outputs.
struct Roles {
    a: Vec<Lit>,
    b: Vec<Lit>,
    cin: Lit,
    want: Vec<Option<u32>>,
    outs: Vec<Lit>,
    /// The operand positions with no role, read as a constant.
    pruned: u32,
}

/// The bits of an operand as runs, for the detail of a skipped region (`0..29` or `2..31`).
fn runs(keys: &BTreeMap<u32, Lit>) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut run: Option<(u32, u32)> = None;
    for &k in keys.keys() {
        run = match run {
            Some((lo, hi)) if hi + 1 == k => Some((lo, k)),
            Some((lo, hi)) => {
                out.push(format!("{lo}..{hi}"));
                Some((k, k))
            }
            None => Some((k, k)),
        };
    }
    if let Some((lo, hi)) = run {
        out.push(format!("{lo}..{hi}"));
    }
    if out.is_empty() {
        "none".to_owned()
    } else {
        out.join(",")
    }
}

fn read_roles(ports: &[(Role, Lit)], opt: SiteRules) -> Result<Roles, (Skip, String)> {
    let mut a: BTreeMap<u32, Lit> = BTreeMap::new();
    let mut b: BTreeMap<u32, Lit> = BTreeMap::new();
    let mut cin = Lit::FALSE;
    let mut outs: Vec<(Option<u32>, Lit)> = Vec::new();
    for &(role, l) in ports {
        match role {
            Role::A(i) => {
                a.insert(i, l);
            }
            Role::B(i) => {
                b.insert(i, l);
            }
            Role::Cin => cin = l,
            Role::Sum(i) => outs.push((Some(i), l)),
            Role::Cout => outs.push((None, l)),
            Role::FuseA(..) | Role::FuseB(..) => {}
            Role::Row(..) | Role::RData(_) => {
                return Err((Skip::Operands, "a role of an array read".to_owned()));
            }
        }
    }
    // The width: one past the highest operand position that has a role.
    let top = a.keys().chain(b.keys()).copied().max();
    let Some(w) = top.and_then(|t| t.checked_add(1)) else {
        return Err((Skip::Operands, "no operand role".to_owned()));
    };
    let full = |m: &BTreeMap<u32, Lit>| m.len() == w as usize;
    let mut pruned = 0u32;
    if !full(&a) || !full(&b) {
        if !opt.pruned_operands {
            return Err((
                Skip::Operands,
                format!(
                    "operand positions with no role: a has {}, b has {} of {w}",
                    runs(&a),
                    runs(&b)
                ),
            ));
        }
        for m in [&mut a, &mut b] {
            if opt.pruned_packed {
                let packed: Vec<Lit> = m.values().copied().collect();
                *m = (0u32..).zip(packed).collect();
            }
            for i in 0..w {
                m.entry(i).or_insert_with(|| {
                    pruned += 1;
                    Lit::FALSE
                });
            }
        }
    }
    if outs.is_empty() {
        return Err((Skip::Outputs, "no output role".to_owned()));
    }
    if let Some((bit, _)) = outs.iter().find(|(bit, _)| bit.is_some_and(|i| i >= w)) {
        return Err((
            Skip::Outputs,
            format!("sum bit {} above the operand width {w}", bit.unwrap_or(0)),
        ));
    }
    Ok(Roles {
        a: a.into_values().collect(),
        b: b.into_values().collect(),
        cin,
        want: outs.iter().map(|o| o.0).collect(),
        outs: outs.iter().map(|o| o.1).collect(),
        pruned,
    })
}

/// The adder regions of `ir` for which `is_add` holds, with an intact boundary, in (module,
/// region) order, and the regions left out with their reason. The rules are the defaults of
/// [`SiteRules`], which are those of the knobs `datapath.pruned_operands` and
/// `datapath.shared_gates`.
#[must_use]
pub fn adder_sites(
    ir: &BitIr,
    is_add: &dyn Fn(DpRegionId) -> bool,
) -> (Vec<AdderSite>, Vec<(DpRegionId, Skip)>) {
    let (sites, skipped) = adder_sites_with(ir, is_add, SiteRules::default());
    (
        sites,
        skipped.into_iter().map(|s| (s.region, s.why)).collect(),
    )
}

/// The site of the region `at.1` of module `at.0` with the roles `roles`, the gates `gates` and
/// their readers `rows`, or why it is left as lowered. `shared` is the test for an adder region
/// when [`SiteRules::shared_gates`] is on.
fn site_of(
    ir: &BitIr,
    is_add: &dyn Fn(DpRegionId) -> bool,
    shared: Option<&dyn Fn(DpRegionId) -> bool>,
    at: (BModuleId, DpRegionId),
    roles: Roles,
    gates: Vec<NodeId>,
    rows: &[(Vec<NodeId>, u32)],
) -> Result<AdderSite, (Skip, String)> {
    let (m, r) = at;
    if gates.is_empty() {
        return Err((Skip::NoGates, "no live gate carries the tag".to_owned()));
    }
    let inside: HashSet<u32> = gates.iter().map(|g| g.raw()).collect();
    // An output role that is no gate of the region (an operand or a constant, as the low sum
    // bit of an incrementer or a negation, or a gate that an earlier region owns) stays as
    // it is: the rebuilt adder makes the same signal.
    let (want, outs): (Vec<Option<u32>>, Vec<Lit>) = roles
        .want
        .iter()
        .copied()
        .zip(roles.outs.iter().copied())
        .filter(|(_, l)| inside.contains(&l.node().raw()))
        .unzip();
    // A role on a gate that another adder region owns would dangle when that region is
    // rebuilt. A gate of a region that is no adder (the partial products and counters of a
    // sum region: the low sum bit of a product is one of them) is never rebuilt, so it
    // stays.
    let foreign = roles
        .outs
        .iter()
        .filter(|l| {
            !inside.contains(&l.node().raw())
                && ir
                    .node_dp_region(l.node())
                    .is_some_and(|t| t != r && is_add(t))
        })
        .count();
    if foreign > 0 {
        return Err((
            Skip::Outputs,
            format!("{foreign} output roles on gates of another adder region"),
        ));
    }
    let mut seen = BTreeSet::new();
    if outs.is_empty() {
        return Err((
            Skip::Outputs,
            "no output role on a gate of the region".to_owned(),
        ));
    }
    if !outs.iter().all(|l| seen.insert(l.node().raw())) {
        return Err((Skip::Outputs, "two output roles on one gate".to_owned()));
    }
    let operands: HashSet<u32> = roles
        .a
        .iter()
        .chain(&roles.b)
        .chain(std::iter::once(&roles.cin))
        .map(|l| l.node().raw())
        .collect();
    let outputs: HashSet<u32> = outs.iter().map(|l| l.node().raw()).collect();
    let cut = Cut {
        tags: &[r],
        inside: &inside,
        operands: &operands,
        outputs: &outputs,
    };
    let share = boundary(ir, &cut, &gates, rows, shared)?;
    Ok(AdderSite {
        module: m,
        region: r,
        a: roles.a,
        b: roles.b,
        cin: roles.cin,
        want,
        outs,
        gates,
        pruned: roles.pruned,
        foreign: share.foreign,
        lent: share.lent,
    })
}

/// [`adder_sites`] with the rules `opt`; each region left out comes with its gate count and
/// what the reader found.
#[must_use]
pub fn adder_sites_with(
    ir: &BitIr,
    is_add: &dyn Fn(DpRegionId) -> bool,
    opt: SiteRules,
) -> (Vec<AdderSite>, Vec<Skipped>) {
    let mut skipped: Vec<Skipped> = Vec::new();
    let by_key = |s: &Skipped| (s.region, s.why);
    // The regions with roles that read as an adder, by module.
    let mut cand: Vec<(BModuleId, DpRegionId, Roles)> = Vec::new();
    for (m, r, ports) in ir.arith_regions() {
        if !is_add(r) {
            continue;
        }
        match read_roles(ports, opt) {
            Ok(roles) => cand.push((m, r, roles)),
            Err((why, detail)) => skipped.push(Skipped {
                region: r,
                why,
                gates: 0,
                detail,
            }),
        }
    }
    if cand.is_empty() {
        skipped.sort_unstable_by_key(by_key);
        return (Vec::new(), skipped);
    }
    // The gates of each region: one pass over the rows of the modules that have candidates.
    let mut by_region: BTreeMap<u32, Vec<NodeId>> =
        cand.iter().map(|c| (c.1.raw(), Vec::new())).collect();
    let mut modules: Vec<BModuleId> = cand.iter().map(|c| c.0).collect();
    modules.dedup();
    for m in modules {
        for n in ir.nodes_of(m) {
            if !matches!(ir.node_kind(n), NodeKind::And | NodeKind::Xor) {
                continue;
            }
            if let Some(t) = ir.node_dp_region(n)
                && let Some(v) = by_region.get_mut(&t.raw())
            {
                v.push(n);
            }
        }
    }
    // The readers of all region gates, in one pass over the design.
    let all: Vec<NodeId> = cand
        .iter()
        .flat_map(|c| by_region[&c.1.raw()].iter().copied())
        .collect();
    let reads = ir.reads_of(&all);
    let mut at = 0usize;
    let mut sites = Vec::with_capacity(cand.len());
    for (m, r, roles) in cand {
        let gates = by_region.remove(&r.raw()).unwrap_or_default();
        let rows = &reads[at..at + gates.len()];
        at += gates.len();
        let n = gates.len() as u64;
        let shared = opt.shared_gates.then_some(is_add);
        match site_of(ir, is_add, shared, (m, r), roles, gates, rows) {
            Ok(site) => sites.push(site),
            Err((why, detail)) => skipped.push(Skipped {
                region: r,
                why,
                gates: n,
                detail,
            }),
        }
    }
    skipped.sort_unstable_by_key(by_key);
    (sites, skipped)
}

/// A set of node numbers of one region. It is asked for membership only; a reader that walks
/// it sorts what it takes, so no output depends on its order.
pub(crate) type NodeSet = HashSet<u32>;

/// The cut of one region: its tags (the region, and the regions nested in it that are read as
/// part of it), its gates, its operand role nodes and its output role nodes.
pub(crate) struct Cut<'a> {
    pub(crate) tags: &'a [DpRegionId],
    pub(crate) inside: &'a HashSet<u32>,
    pub(crate) operands: &'a HashSet<u32>,
    pub(crate) outputs: &'a HashSet<u32>,
}

/// What a region shares with other adder regions.
#[derive(Default)]
pub(crate) struct Shared {
    pub(crate) foreign: Vec<NodeId>,
    pub(crate) lent: u32,
}

/// The gates of other adder regions below the nodes `roots` that gates of the region read, down
/// to the operand role nodes of the region, ascending. `None` when a node on the way is no gate
/// of an adder region, or reads a gate of the region itself. The walk visits each foreign gate
/// once, so it costs the gates of the regions that the region shares with.
fn foreign_cone(
    ir: &BitIr,
    cut: &Cut<'_>,
    roots: &[NodeId],
    is_add: &dyn Fn(DpRegionId) -> bool,
) -> Option<Vec<NodeId>> {
    let mut seen: BTreeSet<u32> = BTreeSet::new();
    let mut stack: Vec<NodeId> = roots.to_vec();
    while let Some(n) = stack.pop() {
        let raw = n.raw();
        if raw == 0 || cut.operands.contains(&raw) || seen.contains(&raw) {
            continue;
        }
        let gate = matches!(ir.node_kind(n), NodeKind::And | NodeKind::Xor);
        let adder = ir
            .node_dp_region(n)
            .is_some_and(|t| !cut.tags.contains(&t) && is_add(t));
        if cut.inside.contains(&raw) || !gate || !adder {
            return None;
        }
        seen.insert(raw);
        stack.extend(ir.fanins(n).iter().map(|f| f.node()));
    }
    Some(seen.into_iter().map(NodeId::new).collect())
}

/// The boundary check of one region: what it shares when the boundary holds, else the reason
/// and the count of the gates that break it. `shared` is the test for an adder region when
/// [`SiteRules::shared_gates`] is on.
pub(crate) fn boundary(
    ir: &BitIr,
    cut: &Cut<'_>,
    gates: &[NodeId],
    reads: &[(Vec<NodeId>, u32)],
    shared: Option<&dyn Fn(DpRegionId) -> bool>,
) -> Result<Shared, (Skip, String)> {
    let inner = cut
        .operands
        .iter()
        .filter(|o| cut.inside.contains(o))
        .count();
    if inner > 0 {
        return Err((
            Skip::OperandInside,
            format!("{inner} operand roles on gates of the region"),
        ));
    }
    // The first reason in gate order decides; the counts are over all gates.
    let mut first: Option<Skip> = None;
    let (mut reading, mut read) = (0u64, 0u64);
    let mut roots: Vec<NodeId> = Vec::new();
    let mut lent: Vec<NodeId> = Vec::new();
    let mut plain_reader = false;
    for (g, (readers, others)) in gates.iter().zip(reads) {
        let mut out = false;
        for f in ir.fanins(*g) {
            let n = f.node().raw();
            if n != 0 && !cut.inside.contains(&n) && !cut.operands.contains(&n) {
                out = true;
                roots.push(f.node());
            }
        }
        if out {
            reading += 1;
            first.get_or_insert(Skip::ReadsOutside);
        }
        let outside_reader = *others > 0
            || readers
                .iter()
                .any(|x| !ir.node_dp_region(*x).is_some_and(|t| cut.tags.contains(&t)));
        if outside_reader && !cut.outputs.contains(&g.raw()) {
            read += 1;
            first.get_or_insert(Skip::ReadFromOutside);
            lent.push(*g);
            // A reader that is no gate of an adder region reads the signal as it is.
            plain_reader |= *others > 0
                || readers.iter().any(|x| {
                    !ir.node_dp_region(*x).is_some_and(|t| {
                        cut.tags.contains(&t) || shared.is_some_and(|is_add| is_add(t))
                    })
                });
        }
    }
    let Some(why) = first else {
        return Ok(Shared::default());
    };
    let detail = format!(
        "{reading} gates read a node that is no gate of the region and no operand, {read} gates that are no output role are read from outside"
    );
    let Some(is_add) = shared else {
        return Err((why, detail));
    };
    if plain_reader {
        return Err((
            Skip::ReadFromOutside,
            format!("{detail}, not only by gates of adder regions"),
        ));
    }
    let Some(foreign) = foreign_cone(ir, cut, &roots, is_add) else {
        return Err((
            Skip::ReadsOutside,
            format!("{detail}, not only gates of adder regions over its own operands"),
        ));
    };
    // The lent gates and the gates of the region below them.
    let mut cone: BTreeSet<u32> = BTreeSet::new();
    while let Some(g) = lent.pop() {
        if cut.inside.contains(&g.raw()) && cone.insert(g.raw()) {
            lent.extend(ir.fanins(g).iter().map(|f| f.node()));
        }
    }
    Ok(Shared {
        foreign,
        lent: u32::try_from(cone.len()).unwrap_or(u32::MAX),
    })
}

/// One region and the architecture it is rebuilt as.
#[derive(Clone, Debug)]
pub struct Pick {
    /// The index of the site in the list given to [`rebuild`].
    pub site: usize,
    /// The architecture.
    pub arch: AdderArch,
    /// The graph of a region rebuilt as [`AdderArch::Profile`], over the live positions of the
    /// site; `None` for an architecture that names its graph.
    pub graph: Option<Arc<PrefixGraph>>,
}

/// What a rebuild did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Rebuilt {
    /// The gates the new adders hold.
    pub made: u64,
    /// The gates of the old adders that were removed (not the new gates that nothing reads).
    pub killed: u64,
    /// The outputs that the check did not settle, as (index of the site, index of the output),
    /// in the order of the picks: they differ for some value of the operands, and the proof over
    /// the logic of the operands used its budget.
    pub open: Vec<(usize, usize)>,
}

impl Rebuilt {
    /// The warning of the outputs left open ([`Rebuilt::open`]); `None` when there is none.
    #[must_use]
    pub fn open_warning(&self, sites: &[AdderSite]) -> Option<Diagnostic> {
        let &(site, out) = self.open.first()?;
        Some(Diagnostic::new(
            SYN1414,
            format!(
                "{} outputs of rebuilt adder regions were not proved equal to those of the regions they replace (the solver did not decide within `sat.inproc_conflicts`), the first is output {out} of region {}",
                self.open.len(),
                sites[site].region.raw()
            ),
        ))
    }
}

/// The cone of the region before and after, copied into a scratch Bit IR whose inputs are the
/// operand nodes (and any other node the cones read that is no gate of the region or of the new
/// adder): the check then costs the region and not the fan-in cone behind its operands.
pub(crate) struct Scratch {
    pub(crate) ir: BitIr,
    pub(crate) m: BModuleId,
    /// The scratch literal of each original node that became an input, by original node.
    pub(crate) inputs: BTreeMap<u32, Lit>,
    pub(crate) old: Vec<Lit>,
    pub(crate) new: Vec<Lit>,
}

#[allow(
    clippy::many_single_char_names,
    reason = "ir, s, m and the sets of one cone copy, named as in the Bit IR API"
)]
fn copy_cone(
    ir: &BitIr,
    s: &mut BitIr,
    m: BModuleId,
    inside: &HashSet<u32>,
    memo: &mut BTreeMap<u32, Lit>,
    inputs: &mut BTreeMap<u32, Lit>,
    root: Lit,
) -> Result<Lit, Diagnostic> {
    let mut stack = vec![root.node()];
    while let Some(n) = stack.last().copied() {
        if memo.contains_key(&n.raw()) {
            stack.pop();
            continue;
        }
        if n.raw() == 0 {
            memo.insert(0, Lit::FALSE);
            continue;
        }
        if !inside.contains(&n.raw()) {
            let k = u32::try_from(inputs.len()).unwrap_or(u32::MAX);
            let l = s.add_input(m, "x", k)?;
            inputs.insert(n.raw(), l);
            memo.insert(n.raw(), l);
            continue;
        }
        let [a, b] = ir.fanins(n);
        match (memo.get(&a.node().raw()), memo.get(&b.node().raw())) {
            (Some(&x), Some(&y)) => {
                let x = if a.is_compl() { x.not() } else { x };
                let y = if b.is_compl() { y.not() } else { y };
                let l = if ir.node_kind(n) == NodeKind::And {
                    s.and(m, x, y, None)?
                } else {
                    s.xor(m, x, y, None)?
                };
                memo.insert(n.raw(), l);
                stack.pop();
            }
            (x, y) => {
                if x.is_none() {
                    stack.push(a.node());
                }
                if y.is_none() {
                    stack.push(b.node());
                }
            }
        }
    }
    let l = memo[&root.node().raw()];
    Ok(if root.is_compl() { l.not() } else { l })
}

#[allow(
    clippy::many_single_char_names,
    reason = "s and m of the scratch module, named as in the Bit IR API"
)]
fn scratch(
    ir: &BitIr,
    site: &AdderSite,
    new: &[Lit],
    made: &HashSet<u32>,
    blind: bool,
) -> Result<Scratch, Diagnostic> {
    // The foreign gates are part of the old cone: they are functions of the operands.
    let foreign: &[NodeId] = if blind { &[] } else { &site.foreign };
    let gates: Vec<NodeId> = site.gates.iter().chain(foreign).copied().collect();
    let operands: Vec<Lit> = site
        .a
        .iter()
        .chain(&site.b)
        .chain(std::iter::once(&site.cin))
        .copied()
        .collect();
    scratch_of(ir, (&operands, &gates), (&site.outs, new), made)
}

/// The cones of the outputs `outs.0` (old, over the gates `cone.1`) and `outs.1` (new, over
/// the gates `made`) copied into a scratch Bit IR whose inputs are the operand nodes `cone.0`
/// (each an input even when no cone reads it) and any other node the cones read.
#[allow(
    clippy::many_single_char_names,
    reason = "s and m of the scratch module, named as in the Bit IR API"
)]
pub(crate) fn scratch_of(
    ir: &BitIr,
    (operands, gates): (&[Lit], &[NodeId]),
    (outs, new): (&[Lit], &[Lit]),
    made: &HashSet<u32>,
) -> Result<Scratch, Diagnostic> {
    let mut s = BitIr::new();
    let m = s.add_module("region");
    let inside: HashSet<u32> = gates
        .iter()
        .map(|g| g.raw())
        .chain(made.iter().copied())
        .collect();
    let mut memo = BTreeMap::new();
    let mut inputs = BTreeMap::new();
    // The operands first, so that every operand node is an input even when a cone ignores it.
    for l in operands {
        let n = l.node().raw();
        if n != 0 && !inside.contains(&n) && !inputs.contains_key(&n) {
            let k = u32::try_from(inputs.len()).unwrap_or(u32::MAX);
            let x = s.add_input(m, "x", k)?;
            inputs.insert(n, x);
            memo.insert(n, x);
        }
    }
    let mut old = Vec::with_capacity(outs.len());
    let mut fresh = Vec::with_capacity(new.len());
    for &l in outs {
        old.push(copy_cone(
            ir,
            &mut s,
            m,
            &inside,
            &mut memo,
            &mut inputs,
            l,
        )?);
    }
    for &l in new {
        fresh.push(copy_cone(
            ir,
            &mut s,
            m,
            &inside,
            &mut memo,
            &mut inputs,
            l,
        )?);
    }
    Ok(Scratch {
        ir: s,
        m,
        inputs,
        old,
        new: fresh,
    })
}

/// The patterns of the simulation check: random rows keyed by the original leaf node, and in
/// the first lanes the corner patterns of an adder (all zeros, all ones, a full propagate with
/// and without the carry-in, and for each bit a carry generated or killed there that has to
/// travel the rest).
fn check_patterns(
    site: &AdderSite,
    sc: &Scratch,
    leaves: &[NodeId],
    seed: u64,
) -> sc_check::Patterns {
    let w = site.a.len();
    let lanes = 2 * w + 6;
    let words = u32::try_from(lanes.div_ceil(64) + 8).unwrap_or(u32::MAX);
    let orig_of: BTreeMap<u32, u32> = sc
        .inputs
        .iter()
        .map(|(o, l)| (l.node().raw(), *o))
        .collect();
    let mut p = keyed(
        seed,
        leaves
            .iter()
            .map(|n| u64::from(orig_of.get(&n.raw()).copied().unwrap_or(n.raw()))),
        words,
    );
    let row_of: BTreeMap<u32, u32> = leaves
        .iter()
        .enumerate()
        .map(|(k, n)| (n.raw(), u32::try_from(k).unwrap_or(0)))
        .collect();
    let mut set = |l: Lit, lane: usize, v: bool| {
        let Some(sl) = sc.inputs.get(&l.node().raw()) else {
            return;
        };
        if let Some(&row) = row_of.get(&sl.node().raw()) {
            let bit = v != l.is_compl();
            let word = lane / 64;
            let mask = 1u64 << (lane % 64);
            let r = p.row_mut(row);
            if bit {
                r[word] |= mask;
            } else {
                r[word] &= !mask;
            }
        }
    };
    let mut lane = 0usize;
    let fixed: [(bool, bool, bool); 6] = [
        (false, false, false),
        (true, true, true),
        (true, false, true),
        (true, false, false),
        (false, true, true),
        (false, true, false),
    ];
    for (va, vb, vc) in fixed {
        for i in 0..w {
            set(site.a[i], lane, va);
            set(site.b[i], lane, vb);
        }
        set(site.cin, lane, vc);
        lane += 1;
    }
    for k in 0..w {
        // A carry generated at bit k that propagates to the top.
        for i in 0..w {
            set(site.a[i], lane, true);
            set(site.b[i], lane, i == k);
        }
        set(site.cin, lane, false);
        lane += 1;
        // A carry-in that is killed at bit k.
        for i in 0..w {
            set(site.a[i], lane, i != k);
            set(site.b[i], lane, false);
        }
        set(site.cin, lane, true);
        lane += 1;
    }
    p
}

/// The simulation check of one region: the new output literals equal the old ones on the
/// patterns of [`check_patterns`], over a scratch copy of the two cones. Gives the outputs that
/// differ, ascending.
fn check_region(
    ir: &BitIr,
    site: &AdderSite,
    new: &[Lit],
    made: &HashSet<u32>,
    seed: u64,
    blind: bool,
) -> Result<Vec<usize>, Diagnostic> {
    let sc = scratch(ir, site, new, made, blind)?;
    let lits: Vec<Lit> = sc.old.iter().chain(&sc.new).copied().collect();
    let sim = ConeSim::new(&sc.ir, sc.m, &lits)?;
    let pats = check_patterns(site, &sc, sim.leaves(), seed);
    let vals = sim.run(&pats)?;
    Ok((0..sc.old.len())
        .filter(|&k| (0..pats.words()).any(|w| vals.word(sc.old[k], w) != vals.word(sc.new[k], w)))
        .collect())
}

/// What the check of a rebuilt region says about the outputs that differ with free operands.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Settled {
    /// This output differs for some value of the inputs of the operand logic.
    Differs(usize),
    /// These outputs are not decided within the budget; the others are equal.
    Open(Vec<usize>),
}

/// Compares the outputs `outs` of a region again, with the logic that drives its operands: the
/// old and the new cone down to the inputs, the registers and the cell and instance outputs of
/// the module. An earlier step may have simplified the gates of the region for operand values
/// that never occur (the two rows of a counter tree are not independent), so the old adder is
/// then the sum only for the values that do occur, and a difference with free operands is no
/// difference of the design. The proof is [`check_comb`], which replays each counterexample.
pub(crate) fn check_with_operands(
    ir: &BitIr,
    site_outs: &[Lit],
    new: &[Lit],
    outs: &[usize],
    effort: &CheckOpts,
    job: &Job,
) -> Result<Settled, Diagnostic> {
    let old: Vec<Lit> = outs.iter().map(|&k| site_outs[k]).collect();
    let new: Vec<Lit> = outs.iter().map(|&k| new[k]).collect();
    // The gates and the leaves of the union of both cones: both circuits get the same inputs.
    let mut inside: HashSet<u32> = HashSet::new();
    let mut leaves: BTreeSet<u32> = BTreeSet::new();
    let mut stack: Vec<NodeId> = old.iter().chain(&new).map(|l| l.node()).collect();
    while let Some(n) = stack.pop() {
        match ir.node_kind(n) {
            NodeKind::Const0 => {}
            NodeKind::And | NodeKind::Xor => {
                if inside.insert(n.raw()) {
                    stack.extend(ir.fanins(n).iter().map(|f| f.node()));
                }
            }
            _ => {
                leaves.insert(n.raw());
            }
        }
    }
    let circuit = |lits: &[Lit]| -> Result<(BitIr, BModuleId), Diagnostic> {
        let mut s = BitIr::new();
        let m = s.add_module("cone");
        let mut memo = BTreeMap::new();
        let mut inputs = BTreeMap::new();
        for (k, &n) in (0u32..).zip(&leaves) {
            memo.insert(n, s.add_input(m, "x", k)?);
        }
        for (k, &l) in (0u32..).zip(lits) {
            let l = copy_cone(ir, &mut s, m, &inside, &mut memo, &mut inputs, l)?;
            s.add_output(m, "y", k, l)?;
        }
        Ok((s, m))
    };
    let ((a, ma), (b, mb)) = (circuit(&old)?, circuit(&new)?);
    let pairs = pair(
        &comb_cut(&a, ma),
        &comb_cut(&b, mb),
        &name_key(&a, ma),
        &name_key(&b, mb),
    )?;
    let report = check_comb(
        (&a, ma),
        (&b, mb),
        &pairs,
        effort,
        &mut BatSolver::new(),
        job,
    )?;
    let mut open = Vec::new();
    let mut differs = Vec::new();
    for (point, status) in &report.outputs {
        // The outputs come in the order of their keys; the port bit is the place in `outs`.
        let CutPoint::Port { bit, .. } = *point else {
            continue;
        };
        match status {
            OutStatus::Equal => {}
            OutStatus::Differs(_) => differs.push(outs[bit as usize]),
            OutStatus::Undecided => open.push(outs[bit as usize]),
        }
    }
    open.sort_unstable();
    Ok(differs
        .into_iter()
        .min()
        .map_or(Settled::Open(open), Settled::Differs))
}

/// The self-check of each rebuilt region against the one it replaces, in parallel by region
/// (one region after the other when `job` has a work budget). Gives the outputs left open, as
/// [`Rebuilt::open`].
fn check_rebuilt(
    ir: &BitIr,
    sites: &[AdderSite],
    picks: &[Pick],
    (news, kept_new): (&[Vec<Lit>], &[HashSet<u32>]),
    (effort, job): (&CheckOpts, &Job),
    (seed, blind): (u64, bool),
) -> Result<Vec<(usize, usize)>, Diagnostic> {
    let one = |k: usize, p: &Pick| {
        let site = &sites[p.site];
        let outs = check_region(ir, site, &news[k], &kept_new[k], seed, blind)?;
        match outs.first() {
            None => Ok(Settled::Open(Vec::new())),
            Some(&first) if blind => Ok(Settled::Differs(first)),
            Some(_) => check_with_operands(ir, &site.outs, &news[k], &outs, effort, job),
        }
    };
    let checks = if job.remaining().is_some() {
        picks
            .iter()
            .enumerate()
            .map(|(k, p)| one(k, p))
            .collect::<Result<Vec<_>, Diagnostic>>()?
    } else {
        craft_kernel::try_map(picks, one)?
    };
    let mut open = Vec::new();
    for (k, c) in checks.iter().enumerate() {
        if let Settled::Open(outs) = c {
            open.extend(outs.iter().map(|&o| (picks[k].site, o)));
        }
        if let Settled::Differs(out) = c {
            let site = &sites[picks[k].site];
            return Err(Diagnostic::new(
                SYN1401,
                format!(
                    "the adder {} of region {} differs from the region it replaces at output {out}",
                    picks[k].arch.name(),
                    site.region.raw()
                ),
            ));
        }
    }
    Ok(open)
}

/// Takes out of `old_gates` (the gates of the regions of `picks`) the gates that a region lends
/// and that a gate outside the batch still reads, with the gates below them: they stay. Called
/// after the readers of the old outputs moved. One more scan of the design (`BitIr::reads_of`),
/// only for a batch with a region that lends gates.
fn keep_lent(ir: &BitIr, sites: &[AdderSite], picks: &[Pick], old_gates: &mut Vec<NodeId>) {
    if !picks.iter().any(|p| sites[p.site].lent > 0) {
        return;
    }
    let going: HashSet<u32> = old_gates.iter().map(|g| g.raw()).collect();
    let lenders: Vec<NodeId> = picks
        .iter()
        .filter(|p| sites[p.site].lent > 0)
        .flat_map(|p| sites[p.site].gates.iter().copied())
        .collect();
    let reads = ir.reads_of(&lenders);
    let mut stack: Vec<NodeId> = lenders
        .iter()
        .zip(&reads)
        .filter(|(_, (readers, others))| {
            *others > 0 || readers.iter().any(|x| !going.contains(&x.raw()))
        })
        .map(|(g, _)| *g)
        .collect();
    let mut stay: HashSet<u32> = HashSet::new();
    while let Some(g) = stack.pop() {
        if going.contains(&g.raw()) && stay.insert(g.raw()) {
            stack.extend(ir.fanins(g).iter().map(|f| f.node()));
        }
    }
    old_gates.retain(|g| !stay.contains(&g.raw()));
}

/// The number of parts the one scan of the design for the use index is cut into.
const SCAN_PARTS: u32 = 32;

/// Replaces every use of the nodes `pairs[i].0` (uncomplemented) by `pairs[i].1`: one
/// `UseIndex` of the old nodes (one scan of the design in `SCAN_PARTS` parts that run in
/// parallel) and one `replace_uses_many_indexed`; the role literals follow their replacements.
///
/// # Errors
/// The errors of the Bit IR edit.
pub(crate) fn replace_indexed(ir: &mut BitIr, pairs: &[(Lit, Lit)]) -> Result<(), Diagnostic> {
    let mut idx = UseIndex::new(pairs.iter().map(|p| p.0.node()));
    let hits = craft_kernel::map_range(SCAN_PARTS as usize, |part| {
        idx.scan_part(ir, u32::try_from(part).unwrap_or(0), SCAN_PARTS)
    });
    for h in hits {
        idx.absorb(h);
    }
    ir.replace_uses_many_indexed(&mut idx, pairs)?;
    Ok(())
}

/// Rebuilds the sites of `picks` as their architectures, in one batch. With `check` on (the
/// session knob `run.self_check`, read by the caller) each rebuilt region is compared with the
/// one it replaces, with the default budgets of the knobs `check` and `sat`; with it off no
/// region is read for the check and the edit is the same.
///
/// # Errors
/// `SYN1401` when `check` is on and a rebuilt region differs from the one it replaces for some
/// value of the logic of its operands (the Bit IR is then left with the new gates unread: the caller drops its copy), and the errors of
/// the Bit IR edits.
pub fn rebuild(
    ir: &mut BitIr,
    sites: &[AdderSite],
    picks: &[Pick],
    seed: u64,
    check: bool,
) -> Result<Rebuilt, Diagnostic> {
    let (sim, sat) = (CheckKnobs::default(), SatKnobs::default());
    let opts = CheckOpts {
        sim_words: u32::try_from(sim.sim_words).unwrap_or(u32::MAX),
        budget: Budget::conflicts(u64::try_from(sat.inproc_conflicts).unwrap_or(1)),
        escalation: 0,
        members: sc_check::MEMBER_TRIES,
        local: sim.local_match,
        seed,
    };
    let job = Job::default();
    let check = check.then_some((&opts, &job));
    rebuild_with(ir, sites, picks, seed, check, RebuildFaults::default())
}

/// The faults of [`rebuild_with`], for the tests of the shared gates.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct RebuildFaults {
    /// The gates a region lends are removed with it although a gate of another region reads
    /// them (`datapath.shared_gates_killed`).
    pub kill_lent: bool,
    /// The check reads everything outside a region as free inputs: its foreign gates, and its
    /// operands when a difference is settled (`datapath.shared_check_blind`).
    pub blind_check: bool,
}

/// [`rebuild`] with the effort and the job of the check (`None`: no check) and the faults
/// `faults`.
///
/// # Errors
/// As [`rebuild`].
pub fn rebuild_with(
    ir: &mut BitIr,
    sites: &[AdderSite],
    picks: &[Pick],
    seed: u64,
    check: Option<(&CheckOpts, &Job)>,
    faults: RebuildFaults,
) -> Result<Rebuilt, Diagnostic> {
    // The builds into the shared Bit IR, serial and edit-sized.
    let mut news: Vec<Vec<Lit>> = Vec::with_capacity(picks.len());
    let mut kept_new: Vec<HashSet<u32>> = Vec::with_capacity(picks.len());
    let mut extra: Vec<NodeId> = Vec::new();
    let mut made_total = 0u64;
    for p in picks {
        let site = &sites[p.site];
        let (sums, cout, made) = {
            let mut s = BitSink::new(ir, site.module, Some(site.region));
            let (sums, cout) = build_adder_as(
                &mut s,
                p.arch,
                p.graph.as_deref(),
                &site.a,
                &site.b,
                site.cin,
                site.needs_cout(),
            )?;
            (sums, cout, s.made)
        };
        let mut new = Vec::with_capacity(site.want.len());
        for bit in &site.want {
            let l = match bit {
                Some(i) => sums.get(*i as usize).copied(),
                None => cout,
            };
            match l {
                Some(l) if l.node().raw() != 0 => new.push(l),
                _ => {
                    return Err(Diagnostic::new(
                        SYN1405,
                        format!(
                            "the adder {} of region {} has a constant output",
                            p.arch.name(),
                            site.region.raw()
                        ),
                    ));
                }
            }
        }
        // The gates of a sum bit that nothing reads are not kept.
        let mut keep: HashSet<u32> = HashSet::new();
        let made_set: HashSet<u32> = made.iter().map(|n| n.raw()).collect();
        let mut stack: Vec<NodeId> = new.iter().map(|l| l.node()).collect();
        while let Some(n) = stack.pop() {
            if !made_set.contains(&n.raw()) || !keep.insert(n.raw()) {
                continue;
            }
            for f in ir.fanins(n) {
                stack.push(f.node());
            }
        }
        made_total += keep.len() as u64;
        extra.extend(made.iter().copied().filter(|n| !keep.contains(&n.raw())));
        news.push(new);
        kept_new.push(keep);
    }
    let open = match check {
        Some(effort) => check_rebuilt(
            ir,
            sites,
            picks,
            (&news, &kept_new),
            effort,
            (seed, faults.blind_check),
        )?,
        None => Vec::new(),
    };
    // The batched splice: one index, one replacement, one removal.
    let mut pairs: Vec<(Lit, Lit)> = Vec::new();
    let mut old_gates: Vec<NodeId> = Vec::new();
    for (p, new) in picks.iter().zip(&news) {
        let site = &sites[p.site];
        for (o, n) in site.outs.iter().zip(new) {
            let pos = Lit::new(o.node(), false);
            pairs.push((pos, if o.is_compl() { n.not() } else { *n }));
        }
        old_gates.extend(site.gates.iter().copied());
    }
    replace_indexed(ir, &pairs)?;
    if !faults.kill_lent {
        keep_lent(ir, sites, picks, &mut old_gates);
    }
    let killed = old_gates.len() as u64;
    old_gates.extend(extra);
    old_gates.sort_unstable();
    old_gates.dedup();
    ir.kill_nodes(&old_gates)?;
    Ok(Rebuilt {
        made: made_total,
        killed,
        open,
    })
}
