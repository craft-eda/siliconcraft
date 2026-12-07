//! The in-module ternary fixpoint (Entrena and Cheng, ICCAD 1993).
//!
//! Four values: `Unset` (nothing known yet) above `Zero` and `One`, above `X` (not constant).
//! A value only goes down. Every update is `new = old meet f(inputs)`, so a node changes at most
//! twice (`Unset` to a constant to `X`), whatever the order of the events; `update` asserts it.
//!
//! Start: a candidate flop (a register whose reset is a listed port at its active level and that
//! passes the filters) holds its reset value; every other flop, latch, clock gate, input, cell
//! output is `X`; gates are `Unset`; module input bits and instance outputs are what the caller
//! says (`X` for one module alone, `Unset` or `X` in the rounds across modules, see `rounds.rs`,
//! which delivers port values into the kept [`ModState`]). The next state of a candidate is the data, merged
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
//! module order. The part that is serial is one module's own fixpoint. Under `hier.mode = flat`
//! the body is one module, so this part is as large as the design; it is a small share of the
//! step (the phase split is on the page `unread-registers`). Independent register groups, the
//! connected components of the register dependency graph, could each run it as one task.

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

/// The next value of a flop with the enable `en`, the data `d` and the output `qlit` (value `q`):
/// what the pins give, `mux(en, d, q)`, and what the same function gives as gates,
/// `(en & d) | (!en & q)` with the folds of the structural hash (`x & !x` is 0, `x & x` is
/// `x`). The two are not comparable: the multiplexer keeps a hold at 1 (`en` unknown, `d` and `q`
/// both 1), the gates keep the correlation of the data with the enable (`d` is `!en`), which the
/// netlist side has after `legalize_dff` folded the enable into the data. Both are exact, so a
/// constant of either is the value. The test hook `EnableRead` turns one of them off.
fn enable_next(v: &dyn Fn(Lit) -> Val, en: Lit, d: Lit, qlit: Lit, q: Val) -> Val {
    let pins = Val::mux(v(en), v(d), q);
    let and = |a: Lit, av: Val, b: Lit, bv: Val| {
        if a == b.not() {
            Val::Zero
        } else if a == b {
            av
        } else {
            av.and(bv)
        }
    };
    let taken = and(en, v(en), d, v(d));
    let kept = and(en.not(), v(en).flip(), qlit, q);
    let gates = taken.flip().and(kept.flip()).flip();
    let konst = |x: Val| matches!(x, Val::Zero | Val::One);
    match hooks::enable_read() {
        hooks::EnableRead::Pins => pins,
        hooks::EnableRead::Gates => gates,
        hooks::EnableRead::Both => {
            if konst(pins) {
                pins
            } else if konst(gates) {
                gates
            } else {
                pins
            }
        }
    }
}

/// Test faults of the enable read: one half of the union off. Off in a normal build.
pub mod hooks {
    /// What the next state of a flop with an enable reads.
    #[derive(Copy, Clone, Debug, PartialEq, Eq)]
    pub enum EnableRead {
        /// The multiplexer and the gates; a constant of either.
        Both,
        /// The multiplexer of the pins only (fault: the correlation is lost).
        Pins,
        /// The gates only (fault: a hold at 1 is lost).
        Gates,
    }

    #[cfg(feature = "testing")]
    mod armed {
        use super::EnableRead;
        use std::sync::atomic::{AtomicU8, Ordering};
        use std::sync::{Mutex, MutexGuard};

        static MODE: AtomicU8 = AtomicU8::new(0);
        static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

        /// The fault stays until the guard is dropped, also on a panic; one test holds it at a time.
        pub struct Armed(
            #[allow(dead_code, reason = "the guard holds the lock")] MutexGuard<'static, ()>,
        );

        impl Drop for Armed {
            fn drop(&mut self) {
                MODE.store(0, Ordering::SeqCst);
            }
        }

        /// Arms `mode` for every thread until the guard is dropped.
        #[must_use]
        pub fn arm(mode: EnableRead) -> Armed {
            let g = ONE_AT_A_TIME
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            MODE.store(
                match mode {
                    EnableRead::Both => 0,
                    EnableRead::Pins => 1,
                    EnableRead::Gates => 2,
                },
                Ordering::SeqCst,
            );
            Armed(g)
        }

        pub fn current() -> EnableRead {
            match MODE.load(Ordering::SeqCst) {
                1 => EnableRead::Pins,
                2 => EnableRead::Gates,
                _ => EnableRead::Both,
            }
        }
    }

    #[cfg(feature = "testing")]
    pub use armed::{Armed, arm};

    #[cfg(feature = "testing")]
    pub(super) fn enable_read() -> EnableRead {
        armed::current()
    }

    #[cfg(not(feature = "testing"))]
    pub(super) fn enable_read() -> EnableRead {
        EnableRead::Both
    }
}

/// The next value of the candidate flop `n` as the registers see it, from the current state.
fn next_state(ir: &BitIr, state: &[u8], idx: &ModIndex, n: NodeId, q: Val, correlate: bool) -> Val {
    let Some(seq) = ir.seq_of(n) else {
        return Val::X;
    };
    let info = ir.seq_info(seq);
    let v = |l: Lit| lit_val(state, idx, l);
    let mut nxt = v(info.data);
    if let Some(en) = info.en {
        nxt = if correlate {
            enable_next(&v, en, info.data, Lit::new(n, false), q)
        } else {
            Val::mux(v(en), nxt, q)
        };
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
#[allow(clippy::too_many_arguments, reason = "the tables of one start state")]
fn start_state(
    ir: &BitIr,
    facts: &Facts,
    m: BModuleId,
    idx: &ModIndex,
    forced: &[NodeId],
    out: &mut ModuleHold,
    cone: &dyn Fn(&ModIndex) -> Vec<bool>,
    port: &dyn Fn(NodeId) -> Val,
) -> Vec<u8> {
    let mut bad: Option<Vec<bool>> = None;
    let mut state = vec![Val::X.bits(); idx.nodes().len()];
    for (i, &node) in idx.nodes().iter().enumerate() {
        match ir.node_kind(node) {
            NodeKind::And | NodeKind::Xor => state[i] = Val::Unset.bits(),
            NodeKind::Input | NodeKind::InstOut => state[i] = port(node).bits(),
            NodeKind::Dff => {
                // A register that the prover dropped stays `X`: no claim.
                if forced.binary_search(&node).is_ok() {
                    continue;
                }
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
                    let unsafe_ = bad.get_or_insert_with(|| cone(idx));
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

/// The state of the fixpoint of one module, kept across the rounds: the dense index, one byte
/// per live node (value, queue flag, candidate flag), the queue and the port events that wait for
/// the next run. The module is never run again from scratch: a port event updates its node and
/// queues only the readers.
#[derive(Debug)]
pub struct ModState {
    idx: ModIndex,
    state: Vec<u8>,
    queue: VecDeque<u32>,
    /// Port events (local node, value) that the next [`ModState::run`] takes first.
    pub inbox: Vec<(u32, Val)>,
    out: ModuleHold,
    changes: Option<Vec<u8>>,
    /// `Facts::correlate_enables`.
    correlate: bool,
}

impl ModState {
    /// The start state of module `m` with the index `idx`. `cone` gives the step-0 cone verdict
    /// (called once, only when a sync register needs it); `forced` (sorted) are registers held at `X`; `port` the start value of an input or
    /// instance output node. With `count`, the changes of each node are counted.
    #[allow(clippy::too_many_arguments, reason = "the tables of one start state")]
    pub fn new(
        ir: &BitIr,
        facts: &Facts,
        m: BModuleId,
        idx: ModIndex,
        forced: &[NodeId],
        cone: &dyn Fn(&ModIndex) -> Vec<bool>,
        port: &dyn Fn(NodeId) -> Val,
        count: bool,
    ) -> ModState {
        let mut out = ModuleHold {
            module: Some(m),
            ..ModuleHold::default()
        };
        let n = idx.nodes().len();
        out.stats.nodes = u32::try_from(n).unwrap_or(u32::MAX);
        let state = start_state(ir, facts, m, &idx, forced, &mut out, cone, port);
        let mut s = ModState {
            idx,
            state,
            queue: VecDeque::new(),
            inbox: Vec::new(),
            out,
            changes: count.then(|| vec![0u8; n]),
            correlate: facts.correlate_enables(),
        };
        for i in 0..n {
            let is_gate = matches!(
                ir.node_kind(s.idx.nodes()[i]),
                NodeKind::And | NodeKind::Xor
            );
            if is_gate || s.state[i] & CAND != 0 {
                s.state[i] |= QUEUED;
                s.queue.push_back(u32::try_from(i).unwrap_or(u32::MAX));
            }
        }
        s
    }

    /// The index.
    #[must_use]
    pub fn index(&self) -> &ModIndex {
        &self.idx
    }

    /// The value of the literal `l` of this module.
    #[must_use]
    pub fn lit(&self, l: Lit) -> Val {
        lit_val(&self.state, &self.idx, l)
    }

    /// The value of local node `i`.
    #[must_use]
    pub fn val(&self, i: usize) -> Val {
        Val::from_bits(self.state[i])
    }

    /// The changes of the work so far.
    #[must_use]
    pub fn stats(&self) -> Stats {
        self.out.stats
    }

    fn wake(queue: &mut VecDeque<u32>, state: &mut [u8], j: usize) {
        if state[j] & QUEUED == 0 {
            state[j] |= QUEUED;
            queue.push_back(u32::try_from(j).unwrap_or(u32::MAX));
        }
    }

    /// Meets local node `i` with `new`; on a change counts it and queues the readers.
    fn set(&mut self, i: usize, new: Val) -> bool {
        if !update(&mut self.state, i, new) {
            return false;
        }
        self.out.stats.changes += 1;
        if let Some(c) = self.changes.as_mut() {
            c[i] += 1;
            self.out.stats.max_changes = self.out.stats.max_changes.max(c[i]);
        }
        let ModState {
            idx, state, queue, ..
        } = self;
        // A candidate reads its own value through the enable.
        if state[i] & CAND != 0 {
            Self::wake(queue, state, i);
        }
        for (j, pin) in idx.reads(i) {
            let live = match pin {
                Pin::Gate => true,
                Pin::Data | Pin::En | Pin::Sync | Pin::Async => state[j] & CAND != 0,
                Pin::Clk | Pin::Other | Pin::Port => false,
            };
            if live {
                Self::wake(queue, state, j);
            }
        }
        true
    }

    /// Takes the inbox and runs the events to the fixpoint. True when a value changed.
    pub fn run(&mut self, ir: &BitIr) -> bool {
        let before = self.out.stats.changes;
        for (i, v) in std::mem::take(&mut self.inbox) {
            self.set(i as usize, v);
        }
        while let Some(i) = self.queue.pop_front() {
            let i = i as usize;
            self.state[i] &= !QUEUED;
            self.out.stats.evals += 1;
            let node = self.idx.nodes()[i];
            let new = if self.state[i] & CAND != 0 {
                let q = Val::from_bits(self.state[i]);
                next_state(ir, &self.state, &self.idx, node, q, self.correlate)
            } else {
                let [la, lb] = ir.fanins(node);
                let (va, vb) = (self.lit(la), self.lit(lb));
                if ir.node_kind(node) == NodeKind::And {
                    va.and(vb)
                } else {
                    va.xor(vb)
                }
            };
            self.set(i, new);
        }
        self.out.stats.changes != before
    }

    /// The result: the claims and the counts. Latches and clock gates are never claimed; those
    /// that hold one value are counted.
    #[must_use]
    pub fn summary(&self, ir: &BitIr) -> ModuleHold {
        let mut out = self.out.clone();
        let konst = |v: Val| matches!(v, Val::Zero | Val::One);
        for (i, &node) in self.idx.nodes().iter().enumerate() {
            if self.state[i] & CAND != 0 {
                match Val::from_bits(self.state[i]) {
                    Val::Zero => out.claims.push((node, false)),
                    Val::One => out.claims.push((node, true)),
                    Val::X | Val::Unset => {}
                }
            }
            let Some(seq) = ir.seq_of(node) else { continue };
            let info = ir.seq_info(seq);
            let v = |l: Lit| self.lit(l);
            match ir.node_kind(node) {
                NodeKind::Latch => {
                    if konst(v(info.data)) {
                        out.latches += 1;
                    }
                }
                NodeKind::ClockGate => {
                    let off =
                        info.en.is_some_and(|e| v(e) == Val::Zero) && v(info.data) == Val::Zero;
                    if off || info.clk.is_some_and(|c| konst(v(c))) {
                        out.clock_gates += 1;
                    }
                }
                _ => {}
            }
        }
        out
    }
}

/// The in-module fixpoint of module `m` alone: every port is `X`, every instance pin unsafe in
/// the step-0 cone. With `count`, the most changes of one node are measured.
#[must_use]
pub fn module_hold(ir: &BitIr, facts: &Facts, m: BModuleId, count: bool) -> ModuleHold {
    module_hold_forced(ir, facts, m, count, &[])
}

/// [`module_hold`] with the registers of `forced` (sorted) held at `X`: they are no candidates,
/// so no claim rests on them. The prover runs it again for a module after it dropped a claim
/// that it could not decide.
#[must_use]
pub fn module_hold_forced(
    ir: &BitIr,
    facts: &Facts,
    m: BModuleId,
    count: bool,
    forced: &[NodeId],
) -> ModuleHold {
    let idx = ModIndex::build(ir, m);
    let mut st = ModState::new(
        ir,
        facts,
        m,
        idx,
        forced,
        &|idx| idx.unsafe_nodes(ir, facts, m),
        &|_| Val::X,
        count,
    );
    st.run(ir);
    st.summary(ir)
}
