//! The choice of the ops that share: candidates grouped by kind, width and marks, each joined to
//! the first cluster whose condition it never meets, within the loop, proof and area checks.

use std::collections::BTreeMap;

use craft_api::diag::Diagnostic;
use craft_kernel::Job;
use craft_word::{OpId, OpKind, ValueId, WordIr};

use super::cond::{self, Arena, CondId, FALSE, TRUE};
use super::cost::{Operand, mux_cost, op_cost};
use super::graph::{Contract, ModGraph};
use super::prove::{Excl, Prover};
use super::{ExclusiveCounts, ModulePlan, ShareFault, ShareOpts};

/// One share to apply.
pub(super) struct ClusterPlan {
    /// The ops that become one, ascending; the first stays.
    pub(super) members: Vec<OpId>,
    /// Indexes of `members` in the order of the operand mux chain; the last needs no select.
    pub(super) chain: Vec<usize>,
    /// The select of each chain member but the last.
    pub(super) selects: Vec<CondId>,
    /// The operands of each member, in the operand order of the first one.
    pub(super) operands: Vec<Vec<ValueId>>,
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Key {
    kind: u8,
    attr: u32,
    width: u32,
    nargs: usize,
    region: Option<u32>,
}

struct Cl {
    members: Vec<u32>,
    acc: CondId,
    atoms: Vec<u32>,
}

fn candidate(k: OpKind) -> bool {
    matches!(
        k,
        OpKind::Add
            | OpKind::Sub
            | OpKind::Mul
            | OpKind::DivU
            | OpKind::DivS
            | OpKind::ModU
            | OpKind::ModS
            | OpKind::Shl
            | OpKind::ShrU
            | OpKind::ShrS
            | OpKind::Icmp
    )
}

/// Whether the op is part of an addend tree of the lowering: it reads, or is read by, an `add`,
/// `sub`, `neg` or `mul` (through extensions), so an operand mux in front of it would split
/// the tree and add a final adder.
fn in_tree(g: &ModGraph, node: usize) -> bool {
    fn arith(k: OpKind) -> bool {
        matches!(k, OpKind::Add | OpKind::Sub | OpKind::Neg | OpKind::Mul)
    }
    fn through(g: &ModGraph, mut n: u32) -> u32 {
        while matches!(g.kinds[n as usize], OpKind::Zext | OpKind::Sext) {
            match g.args[n as usize].first().and_then(|v| g.node_of(*v)) {
                Some(p) => n = p,
                None => break,
            }
        }
        n
    }
    if !arith(g.kinds[node]) {
        return false;
    }
    let reads = g.args[node]
        .iter()
        .filter_map(|v| g.node_of(*v))
        .any(|p| arith(g.kinds[through(g, p) as usize]));
    let mut readers = vec![u32::try_from(node).unwrap_or(0)];
    let mut read = false;
    while let Some(n) = readers.pop() {
        for (u, _) in &g.users[n as usize] {
            let k = g.kinds[*u as usize];
            if arith(k) {
                read = true;
            } else if matches!(k, OpKind::Zext | OpKind::Sext) {
                readers.push(*u);
            }
        }
    }
    reads || read
}

fn commutative(ir: &WordIr, op: OpId) -> bool {
    match ir.op_kind(op) {
        OpKind::Add | OpKind::Mul => true,
        OpKind::Icmp => matches!(
            ir.icmp_pred(op),
            Some(craft_word::Pred::Eq | craft_word::Pred::Ne)
        ),
        _ => false,
    }
}

/// `other` in the operand order of `base`: equal operands line up when the op is commutative.
fn align(comm: bool, base: &[ValueId], other: &[ValueId]) -> Vec<ValueId> {
    if !comm {
        return other.to_vec();
    }
    let mut out: Vec<Option<ValueId>> = vec![None; base.len()];
    let mut used = vec![false; other.len()];
    for (i, b) in base.iter().enumerate() {
        if let Some(j) = (0..other.len()).find(|j| !used[*j] && other[*j] == *b) {
            used[j] = true;
            out[i] = Some(other[j]);
        }
    }
    let mut rest = (0..other.len()).filter(|j| !used[*j]);
    out.into_iter()
        .map(|o| o.unwrap_or_else(|| other[rest.next().unwrap_or(0)]))
        .collect()
}

fn aligned(ir: &WordIr, g: &ModGraph, members: &[u32]) -> Vec<Vec<ValueId>> {
    let rep = members[0] as usize;
    let comm = commutative(ir, g.ops[rep]);
    members
        .iter()
        .map(|m| align(comm, &g.args[rep], &g.args[*m as usize]))
        .collect()
}

/// What the estimate knows of the operand `v`: a constant with its low zero bits, or the width
/// of what is no constant bit.
fn operand(ir: &WordIr, g: &ModGraph, v: ValueId) -> Operand {
    let w = ir.value_width(v);
    let Some(n) = g.node_of(v) else {
        return Operand {
            konst: None,
            eff: w,
        };
    };
    match g.kinds[n as usize] {
        OpKind::Const => {
            let bits = ir.const_bits(g.ops[n as usize]);
            let tz = (0..w).find(|i| bits.bit(*i)).unwrap_or(w);
            let len = (0..w).rev().find(|i| bits.bit(*i)).map_or(1, |i| i + 1);
            Operand {
                konst: Some(tz),
                eff: len,
            }
        }
        // A sign extension repeats a variable bit: it is as wide as its result.
        OpKind::Zext => match g.args[n as usize].first() {
            Some(inner) => Operand {
                konst: None,
                eff: operand(ir, g, *inner).eff.min(w),
            },
            None => Operand {
                konst: None,
                eff: w,
            },
        },
        _ => Operand {
            konst: None,
            eff: w,
        },
    }
}

/// The estimated AND nodes that sharing `members` saves: the ops that go (each with its own
/// operands), less the shared op (an operand is a constant only where all members have the
/// same one), the operand muxes and the gates of the selects.
fn gain(ir: &WordIr, g: &ModGraph, arena: &Arena, act: &[CondId], members: &[u32]) -> i64 {
    if members.len() < 2 {
        return 0;
    }
    let rep = members[0] as usize;
    let op = g.ops[rep];
    let kind = g.kinds[rep];
    let pred = ir.icmp_pred(op);
    let w = ir.value_width(g.args[rep][0]);
    let nargs = g.args[rep].len();
    let ops = aligned(ir, g, members);
    let infos: Vec<Vec<Operand>> = ops
        .iter()
        .map(|o| o.iter().map(|v| operand(ir, g, *v)).collect())
        .collect();
    let before: i64 = infos.iter().map(|o| op_cost(kind, pred, w, o)).sum();
    let mut muxes = 0;
    let mut shared: Vec<Operand> = Vec::with_capacity(nargs);
    for pos in 0..nargs {
        let mut vals: Vec<ValueId> = ops.iter().map(|o| o[pos]).collect();
        vals.sort_unstable();
        vals.dedup();
        if vals.len() > 1 {
            let eff = infos.iter().map(|o| o[pos].eff).max().unwrap_or(w);
            let has_const = infos.iter().any(|o| o[pos].konst.is_some());
            muxes += i64::try_from(vals.len() - 1).unwrap_or(1) * mux_cost(eff, has_const);
            shared.push(Operand { konst: None, eff });
        } else {
            shared.push(infos[0][pos]);
        }
    }
    let after = op_cost(kind, pred, w, &shared);
    let mut conds: Vec<i64> = members
        .iter()
        .map(|m| i64::from(arena.gates(act[*m as usize])))
        .collect();
    conds.sort_unstable();
    let conds: i64 = conds[..conds.len() - 1].iter().sum();
    before - after - muxes - conds
}

fn atom_nodes(g: &ModGraph, arena: &Arena, c: CondId) -> Vec<u32> {
    let mut atoms = Vec::new();
    arena.atoms(c, &mut atoms);
    let mut nodes: Vec<u32> = atoms.iter().filter_map(|(v, _)| g.node_of(*v)).collect();
    nodes.sort_unstable();
    nodes.dedup();
    nodes
}

/// The state of the choice of the shares of one module.
struct Planner<'a> {
    ir: &'a WordIr,
    g: &'a ModGraph,
    opts: &'a ShareOpts,
    arena: Arena,
    act: Vec<CondId>,
    counts: ExclusiveCounts,
    prover: Prover<'a>,
    contract: Contract,
    /// Nodes whose value an earlier share changed where it is not observed.
    tainted: Vec<bool>,
    /// The atoms of the conditions of the shares made so far.
    used: Vec<u32>,
    reach_cap: u64,
    over: bool,
}

/// Why an op did not join a cluster, or the cluster it makes.
enum Join {
    Refused,
    Joined(Cl),
}

impl<'a> Planner<'a> {
    fn new(ir: &'a WordIr, g: &'a ModGraph, opts: &'a ShareOpts, job: &Job) -> Planner<'a> {
        let n = g.len();
        let mut arena = Arena::new(64 * n + 4096);
        let act = cond::activations(g, &mut arena, opts.fault);
        Planner {
            ir,
            g,
            opts,
            arena,
            act,
            counts: ExclusiveCounts::default(),
            prover: Prover::new(
                ir,
                g,
                u32::try_from(64 * n + 100_000).unwrap_or(u32::MAX),
                opts.conflicts,
                job.child(None),
            ),
            contract: Contract::new(n),
            tainted: vec![false; n],
            used: Vec::new(),
            reach_cap: 64 * n as u64 + 100_000,
            over: false,
        }
    }

    /// The candidates grouped by what must be equal for two ops to share.
    fn groups(&mut self) -> BTreeMap<Key, Vec<u32>> {
        let (ir, g) = (self.ir, self.g);
        let mut groups: BTreeMap<Key, Vec<u32>> = BTreeMap::new();
        for (node, act) in self.act.iter().enumerate() {
            let kind = g.kinds[node];
            if !candidate(kind)
                || *act == TRUE
                || *act == FALSE
                || (self.opts.require_gain
                    && self.opts.fault != Some(ShareFault::SplitsAddendTree)
                    && in_tree(g, node))
            {
                continue;
            }
            let op = g.ops[node];
            let key = Key {
                kind: kind.code(),
                attr: ir.op_attr(op)[0],
                width: if self.opts.fault == Some(ShareFault::KeyIgnoresWidth) {
                    0
                } else {
                    ir.value_width(g.args[node][0])
                },
                nargs: g.args[node].len(),
                region: if self.opts.fault == Some(ShareFault::KeyIgnoresTag) {
                    None
                } else {
                    ir.op_dp_region(op).map(craft_core::id::DpRegionId::raw)
                },
            };
            groups
                .entry(key)
                .or_default()
                .push(u32::try_from(node).unwrap_or(u32::MAX));
            self.counts.candidates += 1;
        }
        groups
    }

    /// Whether `cand` joins `cl`: the checks of the taint, the area, the loop and the proof, in
    /// the order of their cost.
    fn try_join(&mut self, cl: &Cl, cand: u32, cand_atoms: &[u32]) -> Result<Join, Diagnostic> {
        let (ir, g) = (self.ir, self.g);
        let mut atoms = cl.atoms.clone();
        atoms.extend(cand_atoms);
        atoms.sort_unstable();
        atoms.dedup();
        if self.opts.fault != Some(ShareFault::NoTaintCheck)
            && atoms.iter().any(|a| self.tainted[*a as usize])
        {
            self.counts.loops += 1;
            return Ok(Join::Refused);
        }
        let mut members = cl.members.clone();
        members.push(cand);
        members.sort_unstable();
        if self.opts.require_gain
            && self.opts.fault != Some(ShareFault::NoGainCheck)
            && gain(ir, g, &self.arena, &self.act, &members)
                <= gain(ir, g, &self.arena, &self.act, &cl.members)
        {
            self.counts.no_gain += 1;
            return Ok(Join::Refused);
        }
        let left = self.reach_cap.saturating_sub(self.contract.work);
        if !self.contract.search(g, &members, left) {
            self.over = true;
            return Ok(Join::Refused);
        }
        let hit = members.iter().any(|s| self.contract.marked(*s))
            || atoms
                .iter()
                .any(|a| self.contract.marked(*a) || members.contains(a))
            || self.used.iter().any(|a| self.contract.marked(*a));
        if hit && self.opts.fault != Some(ShareFault::NoLoopCheck) {
            self.counts.loops += 1;
            return Ok(Join::Refused);
        }
        match self
            .prover
            .exclusive(&self.arena, cl.acc, self.act[cand as usize])?
        {
            Excl::Yes => {}
            Excl::No if self.opts.fault == Some(ShareFault::OverlapShares) => {}
            Excl::No => {
                self.counts.overlapping += 1;
                return Ok(Join::Refused);
            }
            Excl::Open if self.opts.fault == Some(ShareFault::OpenShares) => {}
            Excl::Open => {
                self.counts.open += 1;
                return Ok(Join::Refused);
            }
        }
        let acc = self.arena.or(cl.acc, self.act[cand as usize]);
        self.merged(&members, &atoms);
        Ok(Join::Joined(Cl {
            members,
            acc,
            atoms,
        }))
    }

    /// Records a share: the members are one node, the atoms feed it, and what it feeds is
    /// tainted, so no later share may read it as a select.
    fn merged(&mut self, members: &[u32], atoms: &[u32]) {
        let root = self.contract.merge(members);
        for a in atoms {
            self.contract.add_edge(*a, root);
        }
        let _ = self.contract.search(self.g, &[root], u64::MAX / 2);
        for (node, t) in self.tainted.iter_mut().enumerate() {
            if self.contract.marked(u32::try_from(node).unwrap_or(0)) {
                *t = true;
            }
        }
        for m in members {
            self.tainted[*m as usize] = true;
        }
        self.used.extend(atoms);
    }

    /// Joins each candidate of a group to the first cluster that takes it.
    fn cluster_group(&mut self, nodes: &[u32]) -> Result<Vec<Cl>, Diagnostic> {
        let mut clusters: Vec<Cl> = Vec::new();
        for cand in nodes {
            let cand_atoms = atom_nodes(self.g, &self.arena, self.act[*cand as usize]);
            let mut joined = false;
            for slot in &mut clusters {
                if let Join::Joined(cl) = self.try_join(slot, *cand, &cand_atoms)? {
                    *slot = cl;
                    joined = true;
                    break;
                }
            }
            if !joined {
                clusters.push(Cl {
                    members: vec![*cand],
                    acc: self.act[*cand as usize],
                    atoms: cand_atoms,
                });
            }
        }
        Ok(clusters
            .into_iter()
            .filter(|c| c.members.len() > 1)
            .collect())
    }

    /// The plan of a cluster: its operands lined up, the chain of its muxes and their selects.
    fn plan(&mut self, c: &Cl) -> ClusterPlan {
        let (ir, g) = (self.ir, self.g);
        let mut chain: Vec<usize> = (0..c.members.len()).collect();
        chain.sort_by_key(|i| (self.arena.gates(self.act[c.members[*i] as usize]), *i));
        let selects: Vec<CondId> = chain[..chain.len() - 1]
            .iter()
            .map(|i| self.act[c.members[*i] as usize])
            .collect();
        self.counts.clusters += 1;
        self.counts.shared += u32::try_from(c.members.len() - 1).unwrap_or(0);
        self.counts.saved += gain(ir, g, &self.arena, &self.act, &c.members);
        ClusterPlan {
            members: c.members.iter().map(|m| g.ops[*m as usize]).collect(),
            chain,
            selects,
            operands: aligned(ir, g, &c.members),
        }
    }
}

/// Plans the shares of one module.
pub(super) fn plan_module(
    ir: &WordIr,
    g: &ModGraph,
    opts: &ShareOpts,
    job: &Job,
) -> Result<ModulePlan, Diagnostic> {
    let mut p = Planner::new(ir, g, opts, job);
    let groups = p.groups();
    let mut finished: Vec<Cl> = Vec::new();
    for nodes in groups.values() {
        finished.extend(p.cluster_group(nodes)?);
    }
    let plans: Vec<ClusterPlan> = finished.iter().map(|c| p.plan(c)).collect();
    p.counts.proofs = p.prover.calls;
    p.counts.over_budget = u32::from(p.over || p.arena.overflow);
    Ok(ModulePlan {
        arena: p.arena.snapshot(),
        clusters: plans,
        counts: p.counts,
    })
}
