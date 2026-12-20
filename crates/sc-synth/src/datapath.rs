//! The adder regions of the Bit IR and their rebuild as another architecture: the Bit IR half of
//! The stage `datapath`.
//!
//! [`adder_sites`] reads every arithmetic region of kind `Add` whose boundary is intact: every
//! gate of the region reads only gates of the region, operand role nodes or constants, and the
//! logic outside reads only its sum and carry-out role nodes (a boundary check that changes
//! nothing; a region that fails it is left as lowered and counted by reason). [`rebuild`] builds
//! the chosen architecture of a set of sites in one batch: the new adders are built in the same
//! module with the region tag, each is checked against the adder it replaces (simulation on the
//! operand roles as shared free inputs), then one `UseIndex` of the old output nodes, one
//! `replace_uses_many_indexed` for the readers of all of them and one `kill_nodes` of all old
//! gates replace the regions, and the role literals follow their replacements.
//!
//! Cost: the boundary check and the collection of the region gates are one pass over the rows of
//! the modules that have regions and one `BitIr::reads_of` call over the region gates of the
//! design (serial scans, linear in the design and run once, never per region); the build and the
//! splice follow the rebuilt gates and their readers (one scan of the design for the index, in
//! parts that run in parallel); the simulation check is parallel by region, each cone sized by
//! its region. Nothing loops over regions times design nodes. The serial parts are the builds
//! into the shared Bit IR (edit-sized: the new gates) and the three batched edits.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::Arc;

use sc_api::diag::Diagnostic;
use sc_bit::{BModuleId, BitIr, Lit, NodeId, NodeKind, UseIndex};
use sc_check::{ConeSim, keyed};
use sc_core::id::DpRegionId;
use sc_db::Role;

use crate::adders::{BitSink, build_adder_as, live_positions};
use crate::codes::{SYN1401, SYN1405};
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

/// The roles of a region read as an adder: operands, carry-in and outputs.
struct Roles {
    a: Vec<Lit>,
    b: Vec<Lit>,
    cin: Lit,
    want: Vec<Option<u32>>,
    outs: Vec<Lit>,
}

fn read_roles(ports: &[(Role, Lit)]) -> Result<Roles, Skip> {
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
            Role::Row(..) | Role::RData(_) => return Err(Skip::Operands),
        }
    }
    let w = u32::try_from(a.len()).unwrap_or(u32::MAX);
    if w == 0 || b.len() != a.len() {
        return Err(Skip::Operands);
    }
    if a.keys().copied().ne(0..w) || b.keys().copied().ne(0..w) {
        return Err(Skip::Operands);
    }
    if outs.is_empty() {
        return Err(Skip::Outputs);
    }
    if outs.iter().any(|(bit, _)| bit.is_some_and(|i| i >= w)) {
        return Err(Skip::Outputs);
    }
    Ok(Roles {
        a: a.into_values().collect(),
        b: b.into_values().collect(),
        cin,
        want: outs.iter().map(|o| o.0).collect(),
        outs: outs.iter().map(|o| o.1).collect(),
    })
}

/// The adder regions of `ir` for which `is_add` holds, with an intact boundary, in (module,
/// region) order, and the regions left out with their reason.
#[must_use]
pub fn adder_sites(
    ir: &BitIr,
    is_add: &dyn Fn(DpRegionId) -> bool,
) -> (Vec<AdderSite>, Vec<(DpRegionId, Skip)>) {
    let mut skipped: Vec<(DpRegionId, Skip)> = Vec::new();
    // The regions with roles that read as an adder, by module.
    let mut cand: Vec<(BModuleId, DpRegionId, Roles)> = Vec::new();
    for (m, r, ports) in ir.arith_regions() {
        if !is_add(r) {
            continue;
        }
        match read_roles(ports) {
            Ok(roles) => cand.push((m, r, roles)),
            Err(why) => skipped.push((r, why)),
        }
    }
    if cand.is_empty() {
        skipped.sort_unstable();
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
        if gates.is_empty() {
            skipped.push((r, Skip::NoGates));
            continue;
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
        if roles.outs.iter().any(|l| {
            !inside.contains(&l.node().raw())
                && ir
                    .node_dp_region(l.node())
                    .is_some_and(|t| t != r && is_add(t))
        }) {
            skipped.push((r, Skip::Outputs));
            continue;
        }
        let mut seen = BTreeSet::new();
        if outs.is_empty() || !outs.iter().all(|l| seen.insert(l.node().raw())) {
            skipped.push((r, Skip::Outputs));
            continue;
        }
        let roles = Roles {
            want,
            outs,
            ..roles
        };
        let operands: HashSet<u32> = roles
            .a
            .iter()
            .chain(&roles.b)
            .chain(std::iter::once(&roles.cin))
            .map(|l| l.node().raw())
            .collect();
        let outputs: HashSet<u32> = roles.outs.iter().map(|l| l.node().raw()).collect();
        if let Some(why) = boundary(ir, r, &gates, rows, &inside, &operands, &outputs) {
            skipped.push((r, why));
            continue;
        }
        sites.push(AdderSite {
            module: m,
            region: r,
            a: roles.a,
            b: roles.b,
            cin: roles.cin,
            want: roles.want,
            outs: roles.outs,
            gates,
        });
    }
    skipped.sort_unstable();
    (sites, skipped)
}

/// The boundary check of one region: `None` when it holds.
fn boundary(
    ir: &BitIr,
    r: DpRegionId,
    gates: &[NodeId],
    reads: &[(Vec<NodeId>, u32)],
    inside: &HashSet<u32>,
    operands: &HashSet<u32>,
    outputs: &HashSet<u32>,
) -> Option<Skip> {
    if operands.iter().any(|o| inside.contains(o)) {
        return Some(Skip::OperandInside);
    }
    for (g, (readers, others)) in gates.iter().zip(reads) {
        for f in ir.fanins(*g) {
            let n = f.node().raw();
            if n != 0 && !inside.contains(&n) && !operands.contains(&n) {
                return Some(Skip::ReadsOutside);
            }
        }
        let outside_reader =
            *others > 0 || readers.iter().any(|x| ir.node_dp_region(*x) != Some(r));
        if outside_reader && !outputs.contains(&g.raw()) {
            return Some(Skip::ReadFromOutside);
        }
    }
    None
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
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Rebuilt {
    /// The gates the new adders hold.
    pub made: u64,
    /// The gates of the old adders that were removed (not the new gates that nothing reads).
    pub killed: u64,
}

/// The cone of the region before and after, copied into a scratch Bit IR whose inputs are the
/// operand nodes (and any other node the cones read that is no gate of the region or of the new
/// adder): the check then costs the region and not the fan-in cone behind its operands.
struct Scratch {
    ir: BitIr,
    m: BModuleId,
    /// The scratch literal of each original node that became an input, by original node.
    inputs: BTreeMap<u32, Lit>,
    old: Vec<Lit>,
    new: Vec<Lit>,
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
) -> Result<Scratch, Diagnostic> {
    let mut s = BitIr::new();
    let m = s.add_module("region");
    let inside: HashSet<u32> = site
        .gates
        .iter()
        .map(|g| g.raw())
        .chain(made.iter().copied())
        .collect();
    let mut memo = BTreeMap::new();
    let mut inputs = BTreeMap::new();
    // The operands first, so that every operand node is an input even when a cone ignores it.
    for l in site
        .a
        .iter()
        .chain(&site.b)
        .chain(std::iter::once(&site.cin))
    {
        let n = l.node().raw();
        if n != 0 && !inside.contains(&n) && !inputs.contains_key(&n) {
            let k = u32::try_from(inputs.len()).unwrap_or(u32::MAX);
            let x = s.add_input(m, "x", k)?;
            inputs.insert(n, x);
            memo.insert(n, x);
        }
    }
    let mut old = Vec::with_capacity(site.outs.len());
    let mut fresh = Vec::with_capacity(new.len());
    for &l in &site.outs {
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
/// patterns of [`check_patterns`], over a scratch copy of the two cones. `Err` names the first
/// output that differs.
fn check_region(
    ir: &BitIr,
    site: &AdderSite,
    new: &[Lit],
    made: &HashSet<u32>,
    seed: u64,
) -> Result<Result<(), usize>, Diagnostic> {
    let sc = scratch(ir, site, new, made)?;
    let lits: Vec<Lit> = sc.old.iter().chain(&sc.new).copied().collect();
    let sim = ConeSim::new(&sc.ir, sc.m, &lits)?;
    let pats = check_patterns(site, &sc, sim.leaves(), seed);
    let vals = sim.run(&pats)?;
    for k in 0..sc.old.len() {
        for w in 0..pats.words() {
            if vals.word(sc.old[k], w) != vals.word(sc.new[k], w) {
                return Ok(Err(k));
            }
        }
    }
    Ok(Ok(()))
}

/// The self-check of each rebuilt region against the one it replaces, in parallel by region.
fn check_rebuilt(
    ir: &BitIr,
    sites: &[AdderSite],
    picks: &[Pick],
    news: &[Vec<Lit>],
    kept_new: &[HashSet<u32>],
    seed: u64,
) -> Result<(), Diagnostic> {
    let checks = sc_kernel::try_map(picks, |k, p| {
        check_region(ir, &sites[p.site], &news[k], &kept_new[k], seed)
    })?;
    for (k, c) in checks.iter().enumerate() {
        if let Err(out) = c {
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
    Ok(())
}

/// The number of parts the one scan of the design for the use index is cut into.
const SCAN_PARTS: u32 = 32;

/// Rebuilds the sites of `picks` as their architectures, in one batch. With `check` on (the
/// session knob `run.self_check`, read by the caller) each rebuilt region is compared with the
/// one it replaces by simulation; with it off no region is read for the check and the edit is
/// the same.
///
/// # Errors
/// `SYN1401` when `check` is on and a rebuilt region differs from the one it replaces on the
/// check patterns (the Bit IR is then left with the new gates unread: the caller drops its copy), and the errors of
/// the Bit IR edits.
pub fn rebuild(
    ir: &mut BitIr,
    sites: &[AdderSite],
    picks: &[Pick],
    seed: u64,
    check: bool,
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
    if check {
        check_rebuilt(ir, sites, picks, &news, &kept_new, seed)?;
    }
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
    let mut idx = UseIndex::new(pairs.iter().map(|p| p.0.node()));
    let hits = sc_kernel::map_range(SCAN_PARTS as usize, |part| {
        idx.scan_part(ir, u32::try_from(part).unwrap_or(0), SCAN_PARTS)
    });
    for h in hits {
        idx.absorb(h);
    }
    ir.replace_uses_many_indexed(&mut idx, &pairs)?;
    let killed = old_gates.len() as u64;
    old_gates.extend(extra);
    old_gates.sort_unstable();
    old_gates.dedup();
    ir.kill_nodes(&old_gates)?;
    Ok(Rebuilt {
        made: made_total,
        killed,
    })
}
