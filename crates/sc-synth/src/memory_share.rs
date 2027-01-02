//! `memory_share`: write ports of one memory that use the same address become one port.
//!
//! The pass runs first in the stage `lower`, before `memory_map`, on the `write_port` ops of
//! each `memory`. A memory with fewer ports has fewer `array_inject` steps after `memory_map`,
//! and one address decoder serves the merged port. Nothing is assumed: every merge keeps the
//! meaning of the format page, with the priority order of the ports.
//!
//! Two ports are merged only when they are next to each other in the priority order and have
//! the same address value (the pass reads value identity, `gvn` makes equal values one). A port
//! between them could write the same row, so a merge across it would change which write wins.
//! Two rules make the merged port; each group of ports takes one of them:
//!
//! - **Exclusive enables.** When no two enables of the group are ever 1 together, the merged
//!   port has `en = or(en_i)`, and its data and mask are the data and the mask of the port that
//!   is enabled (a `mux` chain; the mask is the common mask when the ports share it). Exclusion
//!   is by construction (an enable and its `not`, or two compares of one value with different
//!   constants, under `and`) or proved by the prover of `resource_share` within
//!   `sat.inproc_conflicts` conflicts; an open or refuted pair is not exclusive.
//! - **Lanes.** When the masks are constants and two ports with overlapping masks have the same
//!   enable (disjoint masks need no condition, so the byte lanes of one row merge), the merged
//!   port has the enables joined by `or`, the mask `or(mux(en_e, K_e, 0))` over the distinct
//!   enables `e` (the constant `K_e` itself when there is one), and each bit of the data is the
//!   data of the last port whose mask has the bit, as runs of bit moves in one `concat`. This
//!   form needs no condition on the enables.
//!
//! The merged port has the priority of the last port of its group and the region tag of the
//! last port. A port with an `undef` operand is never merged: the merged port reads an enable
//! or a mask twice, and each read of a free value is a choice of its own.
//!
//! The choice is by cost, stated in two-input gates. A merge removes one port: the rows times
//! (the width plus one) gates of its decode and row muxes. It adds `1 + w` gates for the enable
//! `or` and the data `mux` of the exclusive rule, `w` more when the masks differ, and for the
//! lane rule `(c - 1) * (1 + w)` plus the ones of the masks for `c` distinct enables. A port
//! joins a group only when the gain is above the cost. The cheaper of the two rules wins, the
//! exclusive rule on a tie. A read after write is out of scope: the pass reads only the write
//! ports.
//!
//! The pass costs time and memory in proportion to the ports, not to the rows. The memories of
//! all modules are scanned in parallel (one task for each memory, costed by ports squared times
//! rows), the pairs of enables that need a proof go to the prover once for each module (one
//! graph and one solver for a module, so the modules run in parallel and the proofs of a module
//! run one after the other, as in `resource_share`; there are at most ports squared of them for
//! each memory), the plans are made in parallel and are applied in module and memory order by
//! the serial part, which only adds the ops of the plans and reorders each module that changed.
//! Peak memory is the plans of a run and the graph and solver of the largest module for each
//! thread.
//!
//! The self-check is [`crate::WordRefinement`], which compares the next contents of each
//! memory, so a change of the order or the meaning of the ports is a difference.

use std::collections::{BTreeMap, BTreeSet};

use craft_api::diag::Diagnostic;
use craft_api::knob::Knobs as _;
use craft_core::id::DpRegionId;
use craft_kernel::{Env, try_map_costed};
use craft_pass::{CheckKind, IrKind, OutputBy, Pass, PassMeta};
use craft_word::{Bits, OpId, OpKind, OpSpec, Pred, ValueId, WModuleId, WordIr};

use crate::memory_map::{Make, Ref, Step, add_step, const_of, scan_module};
use crate::resource_share::exclusive_pairs;
use crate::word::WordSubject;

/// A test-only fault of the pass, one for each rule. No flow sets one; the cases name them as
/// `memory_share.<name>`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemoryShareFault {
    /// Ports of different addresses are merged.
    AnyAddress,
    /// A merge may reach over a port of another address.
    AcrossPort,
    /// The enables of the exclusive rule are not checked for exclusion.
    Overlap,
    /// A pair of enables that is not proved exclusive counts as exclusive.
    OpenProof,
    /// The `mux` of the data takes its arms the wrong way round.
    SwapArms,
    /// The `mux` of the masks takes its arms the wrong way round.
    SwapMasks,
    /// The lane rule merges ports with overlapping masks and other enables.
    LaneOverlap,
    /// A bit of the lane data comes from the first port that has it, not the last.
    LaneData,
    /// The lane mask has no enable in it.
    LaneMask,
    /// A port with an `undef` operand is merged.
    MergeUndef,
    /// A port joins a group even when the cost is above the gain.
    NoGain,
    /// The merged port has the priority of the first port of its group.
    FirstPriority,
}

impl MemoryShareFault {
    /// Every fault, in a fixed order.
    pub const ALL: &'static [MemoryShareFault] = &[
        MemoryShareFault::AnyAddress,
        MemoryShareFault::AcrossPort,
        MemoryShareFault::Overlap,
        MemoryShareFault::OpenProof,
        MemoryShareFault::SwapArms,
        MemoryShareFault::SwapMasks,
        MemoryShareFault::LaneOverlap,
        MemoryShareFault::LaneData,
        MemoryShareFault::LaneMask,
        MemoryShareFault::MergeUndef,
        MemoryShareFault::NoGain,
        MemoryShareFault::FirstPriority,
    ];

    /// The name after `memory_share.` in a `MUTATE:` line.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            MemoryShareFault::AnyAddress => "any_address",
            MemoryShareFault::AcrossPort => "across_port",
            MemoryShareFault::Overlap => "overlap",
            MemoryShareFault::OpenProof => "open_proof",
            MemoryShareFault::SwapArms => "swap_arms",
            MemoryShareFault::SwapMasks => "swap_masks",
            MemoryShareFault::LaneOverlap => "lane_overlap",
            MemoryShareFault::LaneData => "lane_data",
            MemoryShareFault::LaneMask => "lane_mask",
            MemoryShareFault::MergeUndef => "merge_undef",
            MemoryShareFault::NoGain => "no_gain",
            MemoryShareFault::FirstPriority => "first_priority",
        }
    }

    /// The fault called `name`.
    #[must_use]
    pub fn parse(name: &str) -> Option<MemoryShareFault> {
        Self::ALL.iter().copied().find(|f| f.name() == name)
    }
}

/// What the pass does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MemoryShareCfg {
    /// A fault for the tests.
    pub fault: Option<MemoryShareFault>,
    /// The conflict budget of one exclusion proof, when it is not `sat.inproc_conflicts` (the
    /// option `conflicts` of the pass on IR text).
    pub conflicts: Option<u64>,
}

/// What the pass counted in one run.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MemoryShareCounts {
    /// The memories that got fewer ports.
    pub memories: u32,
    /// The write ports that went into another port.
    pub merged: u32,
    /// The merged ports that follow the exclusive rule.
    pub exclusive: u32,
    /// The merged ports that follow the lane rule.
    pub lanes: u32,
    /// The pairs of enables that went to the prover.
    pub proofs: u32,
    /// The pairs that the prover did not decide within the budget.
    pub open: u32,
}

/// One write port of a memory.
#[derive(Clone, Debug)]
struct Port {
    op: OpId,
    clk: ValueId,
    addr: ValueId,
    en: ValueId,
    data: ValueId,
    mask: ValueId,
    konst: Option<Bits>,
    prio: u32,
    /// An operand is an `undef`.
    free: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Exclusive,
    Lanes,
}

/// A port of the result.
#[derive(Clone, Debug)]
struct NewPort {
    clk: ValueId,
    addr: ValueId,
    en: Ref,
    data: Ref,
    mask: Ref,
    prio: u32,
    tag: Option<DpRegionId>,
}

/// The plan of one memory.
#[derive(Clone, Debug)]
struct Plan {
    module: WModuleId,
    mem: OpId,
    steps: Vec<Step>,
    ports: Vec<NewPort>,
    old: Vec<OpId>,
    exclusive: u32,
    lanes: u32,
}

/// One memory to look at.
struct Seed {
    module: WModuleId,
    mem: OpId,
    ports: Vec<OpId>,
    cost: u64,
}

fn is_undef(ir: &WordIr, v: ValueId) -> bool {
    ir.op_kind(ir.value_op(v)) == OpKind::Undef
}

fn read_ports(ir: &WordIr, seed: &Seed) -> Vec<Port> {
    seed.ports
        .iter()
        .map(|p| {
            let a = ir.op_args(*p);
            Port {
                op: *p,
                clk: a[1],
                addr: a[2],
                en: a[3],
                data: a[4],
                mask: a[5],
                konst: const_of(ir, a[5]),
                prio: ir.op_attr(*p)[0],
                free: [a[2], a[3], a[4], a[5]].iter().any(|v| is_undef(ir, *v)),
            }
        })
        .collect()
}

/// A literal of an enable: what it is when it is 1.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Lit {
    Is(ValueId),
    Not(ValueId),
    /// A value equal to a constant (words, low first).
    Eq(ValueId, Vec<u32>),
}

/// The literals that an enable needs to be 1: its operands under `and`, a `not` as the
/// complement, a compare with a constant as such.
fn lits(ir: &WordIr, v: ValueId, depth: u32, out: &mut Vec<Lit>) {
    let op = ir.value_op(v);
    match ir.op_kind(op) {
        OpKind::And if depth > 0 => {
            for a in ir.op_args(op) {
                lits(ir, a, depth - 1, out);
            }
        }
        OpKind::Not if ir.value_width(v) == 1 => out.push(Lit::Not(ir.op_args(op)[0])),
        OpKind::Icmp if ir.icmp_pred(op) == Some(Pred::Eq) => {
            let a = ir.op_args(op);
            let pick = match (const_of(ir, a[0]), const_of(ir, a[1])) {
                (Some(c), None) => Some((a[1], c)),
                (None, Some(c)) => Some((a[0], c)),
                _ => None,
            };
            match pick {
                Some((x, c)) => out.push(Lit::Eq(x, bits_words(&c))),
                None => out.push(Lit::Is(v)),
            }
        }
        _ => out.push(Lit::Is(v)),
    }
}

fn bits_words(b: &Bits) -> Vec<u32> {
    let mut w = vec![0u32; (b.width() as usize).div_ceil(32)];
    for i in 0..b.width() {
        if b.bit(i) {
            w[(i / 32) as usize] |= 1 << (i % 32);
        }
    }
    w
}

/// Whether the two enables are never 1 together by their structure.
fn by_construction(ir: &WordIr, first: ValueId, second: ValueId) -> bool {
    let (mut left, mut right) = (Vec::new(), Vec::new());
    lits(ir, first, 8, &mut left);
    lits(ir, second, 8, &mut right);
    left.iter().any(|l| {
        right.iter().any(|r| match (l, r) {
            (Lit::Is(x), Lit::Not(y)) | (Lit::Not(x), Lit::Is(y)) => x == y,
            (Lit::Eq(x, cx), Lit::Eq(y, cy)) => x == y && cx != cy,
            _ => false,
        })
    })
}

fn pair_key(a: ValueId, b: ValueId) -> (ValueId, ValueId) {
    if a <= b { (a, b) } else { (b, a) }
}

/// Whether the ports `i` and `j` of a run can be asked about: both free of `undef`, same
/// address, different enables.
fn same_run(ports: &[Port], i: usize, j: usize) -> bool {
    ports[i].addr == ports[j].addr && !ports[i].free && !ports[j].free
}

/// The pairs of enables of memory `seed` that need the prover: same address, enables different
/// and not exclusive by construction.
fn queries(ir: &WordIr, seed: &Seed) -> Vec<(ValueId, ValueId)> {
    let ports = read_ports(ir, seed);
    let mut out: BTreeSet<(ValueId, ValueId)> = BTreeSet::new();
    for i in 0..ports.len() {
        for j in i + 1..ports.len() {
            if same_run(&ports, i, j)
                && ports[i].en != ports[j].en
                && !by_construction(ir, ports[i].en, ports[j].en)
            {
                out.insert(pair_key(ports[i].en, ports[j].en));
            }
        }
    }
    out.into_iter().collect()
}

/// The cost of a group by the exclusive rule.
fn cost_exclusive(g: &[&Port], w: u64) -> u64 {
    let k = g.len() as u64 - 1;
    let same_mask = g
        .iter()
        .all(|p| p.mask == g[0].mask || (p.konst.is_some() && p.konst == g[0].konst));
    k * (1 + w) + if same_mask { 0 } else { k * w }
}

fn popcount(b: &Bits) -> u64 {
    (0..b.width()).filter(|i| b.bit(*i)).count() as u64
}

/// The enables of a lane group, in order of first appearance, with the union of their masks.
fn lane_enables(g: &[&Port], w: u32) -> Vec<(ValueId, Bits)> {
    let mut out: Vec<(ValueId, Vec<bool>)> = Vec::new();
    for p in g {
        let k = p.konst.as_ref();
        let at = out.iter().position(|(e, _)| *e == p.en).unwrap_or_else(|| {
            out.push((p.en, vec![false; w as usize]));
            out.len() - 1
        });
        if let Some(k) = k {
            for i in 0..w {
                if k.bit(i) {
                    out[at].1[i as usize] = true;
                }
            }
        }
    }
    out.into_iter()
        .map(|(e, bits)| (e, from_fn(w, |i| bits[i as usize])))
        .collect()
}

fn from_fn(w: u32, f: impl Fn(u32) -> bool) -> Bits {
    let mut words = vec![0u32; (w as usize).div_ceil(32)];
    for i in 0..w {
        if f(i) {
            words[(i / 32) as usize] |= 1 << (i % 32);
        }
    }
    Bits::from_words(w, &words).unwrap_or_else(|_| Bits::zero(w))
}

/// The cost of a group by the lane rule.
fn cost_lanes(g: &[&Port], w: u32) -> u64 {
    let lanes = lane_enables(g, w);
    let c = lanes.len() as u64;
    if c <= 1 {
        return 0;
    }
    (c - 1) + lanes.iter().map(|(_, k)| popcount(k)).sum::<u64>() + (c - 1) * u64::from(w)
}

struct Planner<'a> {
    ir: &'a WordIr,
    fault: Option<MemoryShareFault>,
    rows: u64,
    w: u32,
    /// The pairs of enables the prover showed exclusive.
    proved: &'a BTreeMap<(ValueId, ValueId), bool>,
    steps: Vec<Step>,
}

impl Planner<'_> {
    fn excl(&self, a: ValueId, b: ValueId) -> bool {
        if self.fault == Some(MemoryShareFault::Overlap) {
            return true;
        }
        if a == b {
            return false;
        }
        if by_construction(self.ir, a, b) {
            return true;
        }
        match self.proved.get(&pair_key(a, b)) {
            Some(yes) => *yes || self.fault == Some(MemoryShareFault::OpenProof),
            None => false,
        }
    }

    fn eligible(&self, p: &Port) -> bool {
        !p.free || self.fault == Some(MemoryShareFault::MergeUndef)
    }

    /// The cost of the group with `x` less the cost of the group, when `x` can join by `mode`.
    fn extend(&self, g: &[&Port], x: &Port, mode: Mode) -> Option<u64> {
        let mut all: Vec<&Port> = g.to_vec();
        all.push(x);
        match mode {
            Mode::Exclusive => {
                if !g.iter().all(|m| self.excl(m.en, x.en)) {
                    return None;
                }
                Some(cost_exclusive(&all, u64::from(self.w)) - cost_exclusive(g, u64::from(self.w)))
            }
            Mode::Lanes => {
                let k = x.konst.as_ref()?;
                let fine = g.iter().all(|m| {
                    m.konst.as_ref().is_some_and(|mk| {
                        let overlap = (0..self.w).any(|i| mk.bit(i) && k.bit(i));
                        !overlap
                            || m.en == x.en
                            || self.fault == Some(MemoryShareFault::LaneOverlap)
                    })
                });
                if !fine {
                    return None;
                }
                Some(cost_lanes(&all, self.w).saturating_sub(cost_lanes(g, self.w)))
            }
        }
    }

    /// The groups of ports, as indices in the order of their last port.
    fn groups(&self, ports: &[Port]) -> Vec<(Vec<usize>, Option<Mode>)> {
        let across = self.fault == Some(MemoryShareFault::AcrossPort);
        let any_addr = self.fault == Some(MemoryShareFault::AnyAddress);
        let gain = self.rows * (u64::from(self.w) + 1);
        let mut used = vec![false; ports.len()];
        let mut out: Vec<(Vec<usize>, Option<Mode>)> = Vec::new();
        for i in 0..ports.len() {
            if used[i] {
                continue;
            }
            used[i] = true;
            let mut g = vec![i];
            let mut mode: Option<Mode> = None;
            if self.eligible(&ports[i]) {
                loop {
                    let last = g[g.len() - 1];
                    let next = if across {
                        (last + 1..ports.len())
                            .find(|k| !used[*k] && ports[*k].addr == ports[i].addr)
                    } else {
                        Some(last + 1).filter(|k| {
                            *k < ports.len() && (any_addr || ports[*k].addr == ports[i].addr)
                        })
                    };
                    let Some(n) = next else { break };
                    if used[n] || !self.eligible(&ports[n]) {
                        break;
                    }
                    let members: Vec<&Port> = g.iter().map(|k| &ports[*k]).collect();
                    let cost = |m: Mode| self.extend(&members, &ports[n], m);
                    let pay = |c: u64| c < gain || self.fault == Some(MemoryShareFault::NoGain);
                    let choice = if let Some(m) = mode {
                        cost(m).filter(|c| pay(*c)).map(|_| m)
                    } else {
                        let a = cost(Mode::Exclusive).filter(|c| pay(*c));
                        let l = cost(Mode::Lanes).filter(|c| pay(*c));
                        match (a, l) {
                            (Some(a), Some(l)) => {
                                Some(if l < a { Mode::Lanes } else { Mode::Exclusive })
                            }
                            (Some(_), None) => Some(Mode::Exclusive),
                            (None, Some(_)) => Some(Mode::Lanes),
                            (None, None) => None,
                        }
                    };
                    let Some(m) = choice else { break };
                    mode = Some(m);
                    used[n] = true;
                    g.push(n);
                }
            }
            out.push((g, mode));
        }
        out.sort_by_key(|(g, _)| g[g.len() - 1]);
        out
    }

    fn push(&mut self, make: Make, tag: Option<DpRegionId>, owner: OpId) -> Ref {
        let at = u32::try_from(self.steps.len()).unwrap_or(u32::MAX);
        self.steps.push(Step {
            make,
            tag,
            anchor: None,
            owner,
        });
        Ref::New(at)
    }

    fn exclusive_port(&mut self, g: &[&Port], tag: Option<DpRegionId>) -> (Ref, Ref, Ref) {
        let owner = g[g.len() - 1].op;
        let ens: Vec<Ref> = g.iter().map(|p| Ref::Old(p.en)).collect();
        let en = self.push(Make::Nary(OpKind::Or, ens), tag, owner);
        let swap = |on: bool, sel: Ref, t: Ref, acc: Ref| {
            if on {
                Make::Mux(sel, acc, t)
            } else {
                Make::Mux(sel, t, acc)
            }
        };
        let swap_data = self.fault == Some(MemoryShareFault::SwapArms);
        let swap_mask = self.fault == Some(MemoryShareFault::SwapMasks);
        let mut data = Ref::Old(g[0].data);
        for p in &g[1..] {
            let m = swap(swap_data, Ref::Old(p.en), Ref::Old(p.data), data);
            data = self.push(m, tag, owner);
        }
        let same = cost_exclusive(g, 1) == (g.len() as u64 - 1) * 2;
        let mut mask = Ref::Old(g[0].mask);
        if !same {
            for p in &g[1..] {
                let m = swap(swap_mask, Ref::Old(p.en), Ref::Old(p.mask), mask);
                mask = self.push(m, tag, owner);
            }
        }
        (en, data, mask)
    }

    fn lane_port(&mut self, g: &[&Port], tag: Option<DpRegionId>) -> (Ref, Ref, Ref) {
        let w = self.w;
        let owner = g[g.len() - 1].op;
        let lanes = lane_enables(g, w);
        let en = if lanes.len() == 1 {
            Ref::Old(lanes[0].0)
        } else {
            let ens: Vec<Ref> = lanes.iter().map(|(e, _)| Ref::Old(*e)).collect();
            self.push(Make::Nary(OpKind::Or, ens), tag, owner)
        };
        let mask = if lanes.len() == 1 || self.fault == Some(MemoryShareFault::LaneMask) {
            let k = from_fn(w, |i| lanes.iter().any(|(_, k)| k.bit(i)));
            self.push(Make::Const(k), tag, owner)
        } else {
            let zero = self.push(Make::Const(Bits::zero(w)), tag, owner);
            let mut terms = Vec::with_capacity(lanes.len());
            for (e, k) in &lanes {
                let c = self.push(Make::Const(k.clone()), tag, owner);
                terms.push(self.push(Make::Mux(Ref::Old(*e), c, zero), tag, owner));
            }
            self.push(Make::Nary(OpKind::Or, terms), tag, owner)
        };
        // The owner of each bit: the last port that has it, or the first with the fault; a bit
        // that no mask has takes the owner of the bit above it.
        let first = self.fault == Some(MemoryShareFault::LaneData);
        let owner_of = |i: u32| -> Option<usize> {
            let mut it: Box<dyn Iterator<Item = usize>> = if first {
                Box::new(0..g.len())
            } else {
                Box::new((0..g.len()).rev())
            };
            it.find(|k| g[*k].konst.as_ref().is_some_and(|b| b.bit(i)))
        };
        let mut own: Vec<usize> = Vec::with_capacity(w as usize);
        let mut prev = (0..w).rev().find_map(owner_of).unwrap_or(0);
        for i in (0..w).rev() {
            prev = owner_of(i).unwrap_or(prev);
            own.push(prev);
        }
        // `own[0]` is bit `w - 1`. Runs from the top bit down.
        let mut pieces: Vec<Ref> = Vec::new();
        let mut at = 0usize;
        while at < own.len() {
            let mut end = at;
            while end + 1 < own.len() && own[end + 1] == own[at] {
                end += 1;
            }
            let len = u32::try_from(end - at + 1).unwrap_or(1);
            let lo = w - 1 - u32::try_from(end).unwrap_or(0);
            let src = Ref::Old(g[own[at]].data);
            pieces.push(if len == w {
                src
            } else {
                self.push(Make::Extract(src, lo, len), tag, owner)
            });
            at = end + 1;
        }
        let data = if pieces.len() == 1 {
            pieces[0]
        } else {
            self.push(Make::Nary(OpKind::Concat, pieces), tag, owner)
        };
        (en, data, mask)
    }
}

fn plan_memory(
    ir: &WordIr,
    seed: &Seed,
    cfg: MemoryShareCfg,
    proved: &BTreeMap<(ValueId, ValueId), bool>,
) -> Option<Plan> {
    let (rows, w) = ir.memory_shape(seed.mem)?;
    if seed.ports.len() < 2 {
        return None;
    }
    let ports = read_ports(ir, seed);
    let mut p = Planner {
        ir,
        fault: cfg.fault,
        rows: u64::from(rows),
        w,
        proved,
        steps: Vec::new(),
    };
    let groups = p.groups(&ports);
    if groups.iter().all(|(g, _)| g.len() == 1) {
        return None;
    }
    let (mut exclusive, mut lanes) = (0, 0);
    let mut out: Vec<NewPort> = Vec::with_capacity(groups.len());
    for (g, mode) in &groups {
        let members: Vec<&Port> = g.iter().map(|k| &ports[*k]).collect();
        let last = members[members.len() - 1];
        let tag = ir.op_dp_region(last.op);
        let (en, data, mask, prio) = match mode {
            None => (
                Ref::Old(last.en),
                Ref::Old(last.data),
                Ref::Old(last.mask),
                last.prio,
            ),
            Some(m) => {
                let (en, data, mask) = match m {
                    Mode::Exclusive => {
                        exclusive += 1;
                        p.exclusive_port(&members, tag)
                    }
                    Mode::Lanes => {
                        lanes += 1;
                        p.lane_port(&members, tag)
                    }
                };
                let prio = if cfg.fault == Some(MemoryShareFault::FirstPriority) {
                    members[0].prio
                } else {
                    last.prio
                };
                (en, data, mask, prio)
            }
        };
        out.push(NewPort {
            clk: last.clk,
            addr: last.addr,
            en,
            data,
            mask,
            prio,
            tag,
        });
    }
    Some(Plan {
        module: seed.module,
        mem: seed.mem,
        steps: p.steps,
        ports: out,
        old: seed.ports.clone(),
        exclusive,
        lanes,
    })
}

fn apply_plan(ir: &mut WordIr, plan: &Plan, cands: &mut Vec<OpId>) -> Result<(), Diagnostic> {
    let m = plan.module;
    let mut made: Vec<ValueId> = Vec::with_capacity(plan.steps.len());
    let mem = ValueId::new(ir.op_results(plan.mem).start);
    for s in &plan.steps {
        let get = |r: Ref| match r {
            Ref::Old(v) => v,
            Ref::New(i) => made[i as usize],
            Ref::Q => mem,
        };
        let op = add_step(ir, m, s, &get)?;
        cands.push(op);
        made.push(ValueId::new(ir.op_results(op).start));
    }
    let get = |r: Ref| match r {
        Ref::Old(v) => v,
        Ref::New(i) => made[i as usize],
        Ref::Q => mem,
    };
    for p in &plan.ports {
        ir.add_op(
            m,
            OpSpec::WritePort {
                mem,
                clk: p.clk,
                addr: p.addr,
                en: get(p.en),
                data: get(p.data),
                mask: get(p.mask),
                priority: p.prio,
            },
            p.tag,
            None,
        )?;
    }
    cands.extend(plan.old.iter().copied());
    Ok(())
}

/// The pass `memory_share`.
#[derive(Debug, Default)]
pub struct MemoryShare {
    /// What the pass does.
    pub cfg: MemoryShareCfg,
    /// What the last run did.
    pub counts: MemoryShareCounts,
}

impl MemoryShare {
    /// The pass with `cfg`.
    #[must_use]
    pub fn with(cfg: MemoryShareCfg) -> MemoryShare {
        MemoryShare {
            cfg,
            counts: MemoryShareCounts::default(),
        }
    }

    /// The description of the pass.
    pub const META: PassMeta = PassMeta::new(
        "memory_share",
        "Merge the write ports of a memory that use the same address",
        IrKind::Word,
    )
    .with_parts(
        &[craft_api::fact::Fact::Word],
        &[craft_api::fact::Fact::Word],
    )
    .with_knobs(&["synth", "run.self_check", "sat"])
    .with_facts(&[craft_api::fact::Fact::Word], &[], &[])
    .with_input_kinds(&["write_port"])
    .with_check(CheckKind::Output {
        by: OutputBy::Simulate {
            patterns: "synth.self_check_patterns",
        },
    });
}

impl Pass<WordSubject> for MemoryShare {
    type Evidence = ();

    fn meta(&self) -> PassMeta {
        Self::META
    }

    fn run(&mut self, subject: &mut WordSubject, env: &mut Env) -> Result<(), Diagnostic> {
        self.counts = MemoryShareCounts::default();
        let cfg = self.cfg;
        let sat = craft_sat::SatKnobs::from_values(&env.knobs)?;
        let conflicts = cfg
            .conflicts
            .unwrap_or_else(|| u64::try_from(sat.inproc_conflicts).unwrap_or(1));
        let ir = &subject.ir;
        let modules: Vec<WModuleId> = ir
            .modules()
            .into_iter()
            .filter(|m| !ir.is_library(*m))
            .collect();
        let found = try_map_costed(
            &modules,
            |m| ir.ops_of(*m).len() as u64,
            |_, m| Ok(scan_module(ir, *m)),
        )?;
        let seeds: Vec<Seed> = found
            .into_iter()
            .flatten()
            .filter(|s| s.ports.len() >= 2)
            .map(|s| {
                let (rows, w) = ir.memory_shape(s.mem).unwrap_or((1, 1));
                let p = s.ports.len() as u64;
                Seed {
                    module: s.module,
                    mem: s.mem,
                    cost: (p * p)
                        .saturating_mul(u64::from(rows) * u64::from(w))
                        .max(1),
                    ports: s.ports,
                }
            })
            .collect();
        if seeds.is_empty() {
            return Ok(());
        }
        // The pairs of enables that need a proof, by module.
        let asked = try_map_costed(&seeds, |s| s.cost, |_, s| Ok(queries(ir, s)))?;
        let mut by_module: BTreeMap<u32, (WModuleId, BTreeSet<(ValueId, ValueId)>)> =
            BTreeMap::new();
        for (s, q) in seeds.iter().zip(asked) {
            if !q.is_empty() {
                by_module
                    .entry(s.module.raw())
                    .or_insert_with(|| (s.module, BTreeSet::new()))
                    .1
                    .extend(q);
            }
        }
        let jobs: Vec<(WModuleId, Vec<(ValueId, ValueId)>)> = by_module
            .into_values()
            .map(|(m, q)| (m, q.into_iter().collect()))
            .collect();
        let proofs = try_map_costed(
            &jobs,
            |(m, q)| ir.ops_of(*m).len() as u64 + q.len() as u64,
            |_, (m, q)| exclusive_pairs(ir, *m, q, conflicts, &env.job),
        )?;
        let mut proved: BTreeMap<u32, BTreeMap<(ValueId, ValueId), bool>> = BTreeMap::new();
        for ((m, q), (yes, open)) in jobs.iter().zip(proofs) {
            self.counts.proofs += u32::try_from(q.len()).unwrap_or(u32::MAX);
            self.counts.open += open;
            proved.insert(m.raw(), q.iter().copied().zip(yes).collect());
        }
        let none = BTreeMap::new();
        let plans = try_map_costed(
            &seeds,
            |s| s.cost,
            |_, s| {
                let p = proved.get(&s.module.raw()).unwrap_or(&none);
                Ok(plan_memory(ir, s, cfg, p))
            },
        )?;
        let plans: Vec<Plan> = plans.into_iter().flatten().collect();
        if plans.is_empty() {
            return Ok(());
        }
        let mut out = subject.ir.clone();
        let mut at = 0;
        while at < plans.len() {
            let m = plans[at].module;
            let mut cands: Vec<OpId> = Vec::new();
            while at < plans.len() && plans[at].module == m {
                let plan = &plans[at];
                apply_plan(&mut out, plan, &mut cands)?;
                self.counts.memories += 1;
                self.counts.merged +=
                    u32::try_from(plan.old.len() - plan.ports.len()).unwrap_or(u32::MAX);
                self.counts.exclusive += plan.exclusive;
                self.counts.lanes += plan.lanes;
                at += 1;
            }
            cands.sort_unstable();
            cands.dedup();
            out.kill_unread_among(m, cands)?;
            let order = out.topological_order(m);
            out.reorder_module(m, &order)?;
        }
        subject.ir = out;
        Ok(())
    }
}
