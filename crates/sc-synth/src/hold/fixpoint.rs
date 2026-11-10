//! The in-module ternary fixpoint (Entrena and Cheng, ICCAD 1993).
//!
//! Four values: `Unset` (nothing known yet) above `Zero` and `One`, above `X` (not constant).
//! A value only goes down. Every update is `new = old meet f(inputs)`, so a node changes at most
//! twice (`Unset` to a constant to `X`), whatever the order of the events; [`update`] asserts it.
//!
//! Start: a candidate flop (a register whose reset is a listed port at its active level and that
//! passes the filters) holds its reset value; every other flop, latch, clock gate, input, cell
//! output and instance output is `X` (the ports are `X` in this version; the rounds across
//! modules come later); gates are `Unset`. The next state of a candidate is the data, merged
//! with the held value where the enable is not 1, then with the synchronous reset value where
//! that control is not 0, then with the asynchronous one. A merge is defined only where both
//! arms agree. A candidate whose next value is not its own value goes to `X` and leaves the claim
//! set.
//!
//! The work is event-driven: a worklist of local indices, each queued at most once at a time,
//! seeded with every gate and candidate in ID order. A node is queued again only when one of its
//! inputs changed, so the work is linear in the reads of the module (each node changes at most
//! twice and each change queues its readers).
//!
//! Memory: 1 byte per live node for the values, the queue flag and the candidate flag, plus the
//! queue (at most 4 bytes per node, each node queued once at a time) and the [`ModIndex`] (see
//! `cone.rs`). All of it is built for one module and dropped with it, so a thread holds the
//! module it works on. Modules run in parallel (`sc_kernel::try_map`) and the results come in
//! module order. The part that is serial is one module's own fixpoint, which is small compared
//! with the design and has no order to split.

use std::collections::VecDeque;

use sc_bit::{BModuleId, BitIr, Lit, NodeId, NodeKind, SetReset};

use super::cone::{ModIndex, Pin, is_listed};
use super::facts::Facts;
use super::{ResetKind, reset_kind};

/// A value of the lattice.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Val {
    /// The constant 0.
    Zero,
    /// The constant 1.
    One,
    /// Not constant.
    X,
    /// Nothing known yet.
    Unset,
}

impl Val {
    /// The height in the lattice: `Unset` 0, a constant 1, `X` 2. A value only goes up in it.
    #[must_use]
    pub fn rank(self) -> u8 {
        match self {
            Val::Unset => 0,
            Val::Zero | Val::One => 1,
            Val::X => 2,
        }
    }

    /// The constant of a bool.
    #[must_use]
    pub fn of(b: bool) -> Val {
        if b { Val::One } else { Val::Zero }
    }

    /// The complement.
    #[must_use]
    pub fn flip(self) -> Val {
        match self {
            Val::Zero => Val::One,
            Val::One => Val::Zero,
            v => v,
        }
    }

    /// The meet: what both values allow.
    #[must_use]
    pub fn meet(self, o: Val) -> Val {
        match (self, o) {
            (Val::Unset, v) | (v, Val::Unset) => v,
            (a, b) if a == b => a,
            _ => Val::X,
        }
    }

    /// `and`: a 0 decides, even against `Unset`.
    #[must_use]
    pub fn and(self, o: Val) -> Val {
        match (self, o) {
            (Val::Zero, _) | (_, Val::Zero) => Val::Zero,
            (Val::Unset, _) | (_, Val::Unset) => Val::Unset,
            (Val::One, Val::One) => Val::One,
            _ => Val::X,
        }
    }

    /// `xor`: needs both values.
    #[must_use]
    pub fn xor(self, o: Val) -> Val {
        match (self, o) {
            (Val::Unset, _) | (_, Val::Unset) => Val::Unset,
            (Val::X, _) | (_, Val::X) => Val::X,
            (a, b) => Val::of(a != b),
        }
    }

    /// `sel ? a : b`. A constant select takes its arm. Otherwise the result is defined only where
    /// both arms agree on a constant; an `Unset` input that could still decide it gives `Unset`.
    #[must_use]
    pub fn mux(sel: Val, a: Val, b: Val) -> Val {
        match sel {
            Val::One => a,
            Val::Zero => b,
            _ if a == b && matches!(a, Val::Zero | Val::One) => a,
            _ if sel == Val::Unset || a == Val::Unset || b == Val::Unset => Val::Unset,
            _ => Val::X,
        }
    }

    fn bits(self) -> u8 {
        match self {
            Val::Zero => 0,
            Val::One => 1,
            Val::X => 2,
            Val::Unset => 3,
        }
    }

    fn from_bits(b: u8) -> Val {
        match b & 3 {
            0 => Val::Zero,
            1 => Val::One,
            2 => Val::X,
            _ => Val::Unset,
        }
    }
}

/// The queue flag of a state byte.
const QUEUED: u8 = 4;
/// The candidate flag of a state byte.
const CAND: u8 = 8;

/// What the fixpoint of one module did.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    /// The live nodes of the module.
    pub nodes: u32,
    /// The evaluations done.
    pub evals: u64,
    /// The updates that changed a value.
    pub changes: u64,
    /// The most changes of one node; only measured when asked (it costs a byte per node).
    pub max_changes: u8,
}

/// The result of one module: the claims and the filtered counts. It holds no notes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModuleHold {
    /// The module.
    pub module: Option<BModuleId>,
    /// The registers that hold their reset value, sorted by node, with that value.
    pub claims: Vec<(NodeId, bool)>,
    /// Candidates by async or sync reset that the fixpoint started with.
    pub candidates: u32,
    /// `SYN0905`: sync-reset registers whose clock is not the top clock port through pins.
    pub not_top_clock: u32,
    /// `SYN0906`: sync-reset registers whose step-0 cone is not safe.
    pub cone_unsafe: u32,
    /// `SYN0907`: latches that hold one value.
    pub latches: u32,
    /// `SYN0908`: clock gates that hold one value.
    pub clock_gates: u32,
    /// The work done.
    pub stats: Stats,
}

fn lit_val(state: &[u8], idx: &ModIndex, l: Lit) -> Val {
    let v = match idx.local(l.node()) {
        Some(i) => Val::from_bits(state[i]),
        None if l.node().raw() == 0 => Val::Zero,
        // A node of another module cannot be read; the verifier forbids it.
        None => Val::X,
    };
    if l.is_compl() { v.flip() } else { v }
}

fn reset_val(sr: SetReset) -> Val {
    Val::of(sr == SetReset::Set)
}

/// The next value of the candidate flop `n` as the registers see it, from the current state.
fn next_state(ir: &BitIr, state: &[u8], idx: &ModIndex, n: NodeId, q: Val) -> Val {
    let Some(seq) = ir.seq_of(n) else {
        return Val::X;
    };
    let info = ir.seq_info(seq);
    let v = |l: Lit| lit_val(state, idx, l);
    let mut nxt = v(info.data);
    if let Some(en) = info.en {
        nxt = Val::mux(v(en), nxt, q);
    }
    if let Some((c, sr)) = info.sync_ctrl {
        nxt = Val::mux(v(c), reset_val(sr), nxt);
    }
    if let Some((c, sr)) = info.async_ctrl {
        nxt = Val::mux(v(c), reset_val(sr), nxt);
    }
    nxt
}

/// Sets node `i` to `old meet new`; true when it changed. A value that would go up is a fault.
fn update(state: &mut [u8], i: usize, new: Val) -> bool {
    let old = Val::from_bits(state[i]);
    let m = old.meet(new);
    if m == old {
        return false;
    }
    assert!(m.rank() > old.rank(), "a value of the fixpoint went up");
    state[i] = (state[i] & !3) | m.bits();
    true
}

/// The candidates of module `m` as the start state: a candidate holds its reset value with the
/// `CAND` flag, a gate is `Unset`, everything else is `X`. Counts the filtered registers in
/// `out`. The step-0 cone is decided once, and only if a sync register needs it.
fn start_state(
    ir: &BitIr,
    facts: &Facts,
    m: BModuleId,
    idx: &ModIndex,
    out: &mut ModuleHold,
) -> Vec<u8> {
    let mut bad: Option<Vec<bool>> = None;
    let mut state = vec![Val::X.bits(); idx.nodes().len()];
    for (i, &node) in idx.nodes().iter().enumerate() {
        match ir.node_kind(node) {
            NodeKind::And | NodeKind::Xor => state[i] = Val::Unset.bits(),
            NodeKind::Dff => {
                let Some(seq) = ir.seq_of(node) else { continue };
                let info = ir.seq_info(seq);
                let kind = reset_kind(
                    ir,
                    facts,
                    m,
                    info.async_ctrl.map(|c| c.0),
                    info.sync_ctrl.map(|c| c.0),
                );
                if kind != ResetKind::Listed {
                    continue;
                }
                let rv = if let Some((_, sr)) =
                    info.async_ctrl.filter(|&(c, _)| is_listed(ir, facts, m, c))
                {
                    // Async decides.
                    sr
                } else {
                    let Some((_, sr)) = info.sync_ctrl else {
                        continue;
                    };
                    let top_clock = info
                        .clk
                        .is_some_and(|c| facts.of_lit(ir, m, c).clock.is_some());
                    if !top_clock {
                        out.not_top_clock += 1;
                        continue;
                    }
                    let unsafe_ = bad.get_or_insert_with(|| idx.unsafe_nodes(ir, facts, m));
                    if unsafe_[i] {
                        out.cone_unsafe += 1;
                        continue;
                    }
                    sr
                };
                state[i] = reset_val(rv).bits() | CAND;
                out.candidates += 1;
            }
            _ => {}
        }
    }
    state
}

/// Runs the events to the fixpoint. With `count`, the most changes of one node are measured.
fn run_events(ir: &BitIr, idx: &ModIndex, state: &mut [u8], count: bool, work: &mut Stats) {
    let nodes = idx.nodes();
    let mut changes = count.then(|| vec![0u8; nodes.len()]);
    let mut queue: VecDeque<u32> = VecDeque::new();
    for (i, s) in state.iter_mut().enumerate() {
        let is_gate = matches!(ir.node_kind(nodes[i]), NodeKind::And | NodeKind::Xor);
        if is_gate || *s & CAND != 0 {
            *s |= QUEUED;
            queue.push_back(u32::try_from(i).unwrap_or(u32::MAX));
        }
    }
    while let Some(i) = queue.pop_front() {
        let i = i as usize;
        state[i] &= !QUEUED;
        work.evals += 1;
        let node = nodes[i];
        let new = if state[i] & CAND != 0 {
            let q = Val::from_bits(state[i]);
            next_state(ir, state, idx, node, q)
        } else {
            let [la, lb] = ir.fanins(node);
            let (va, vb) = (lit_val(state, idx, la), lit_val(state, idx, lb));
            if ir.node_kind(node) == NodeKind::And {
                va.and(vb)
            } else {
                va.xor(vb)
            }
        };
        if !update(state, i, new) {
            continue;
        }
        work.changes += 1;
        if let Some(c) = changes.as_mut() {
            c[i] += 1;
            work.max_changes = work.max_changes.max(c[i]);
        }
        let mut wake = |j: usize, state: &mut [u8]| {
            if state[j] & QUEUED == 0 {
                state[j] |= QUEUED;
                queue.push_back(u32::try_from(j).unwrap_or(u32::MAX));
            }
        };
        // A candidate reads its own value through the enable.
        if state[i] & CAND != 0 {
            wake(i, state);
        }
        for (j, pin) in idx.reads(i) {
            let live = match pin {
                Pin::Gate => true,
                Pin::Data | Pin::En | Pin::Sync | Pin::Async => state[j] & CAND != 0,
                Pin::Clk | Pin::Other | Pin::Port => false,
            };
            if live {
                wake(j, state);
            }
        }
    }
}

/// The in-module fixpoint of module `m`. With `count`, the most changes of one node are
/// measured.
#[must_use]
pub fn module_hold(ir: &BitIr, facts: &Facts, m: BModuleId, count: bool) -> ModuleHold {
    let idx = ModIndex::build(ir, m);
    let nodes = idx.nodes();
    let mut out = ModuleHold {
        module: Some(m),
        ..ModuleHold::default()
    };
    out.stats.nodes = u32::try_from(nodes.len()).unwrap_or(u32::MAX);
    let mut state = start_state(ir, facts, m, &idx, &mut out);
    run_events(ir, &idx, &mut state, count, &mut out.stats);
    let konst = |v: Val| matches!(v, Val::Zero | Val::One);
    for (i, &node) in nodes.iter().enumerate() {
        if state[i] & CAND != 0 {
            match Val::from_bits(state[i]) {
                Val::Zero => out.claims.push((node, false)),
                Val::One => out.claims.push((node, true)),
                Val::X | Val::Unset => {}
            }
        }
        // Latches and clock gates are never claimed; count those that hold one value.
        let Some(seq) = ir.seq_of(node) else { continue };
        let info = ir.seq_info(seq);
        let v = |l: Lit| lit_val(&state, &idx, l);
        match ir.node_kind(node) {
            NodeKind::Latch => {
                if konst(v(info.data)) {
                    out.latches += 1;
                }
            }
            NodeKind::ClockGate => {
                let off = info.en.is_some_and(|e| v(e) == Val::Zero) && v(info.data) == Val::Zero;
                if off || info.clk.is_some_and(|c| konst(v(c))) {
                    out.clock_gates += 1;
                }
            }
            _ => {}
        }
    }
    out
}
