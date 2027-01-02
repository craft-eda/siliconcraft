//! The holds in the data of a flop whose enable a clock gate carries: the rule `holds` of
//! `legalize_dff`.
//!
//! `ff_extract` takes the holds of a register of the Word IR as its enable when the whole
//! register holds. A register whose slices hold under different conditions (a wide counter
//! written by halves, a table written by entry and field) has no enable, or one for all its
//! bits, and keeps the hold of each slice in its data. In the Bit IR every flop has its own
//! controls, so the rule takes those holds here, bit by bit.
//!
//! The walk. The data `d` of a flop with output `q` is read as a graph from its root, each
//! gate once (memoised for the flop). A literal `l` is one of
//!
//! - `q`: a hold;
//! - a multiplexer `(s, t, f)`, the form `!(!(s & t) & !(!s & f))` that the lowering gives
//!   `s ? t : f`, when `t` or `f` reaches a hold;
//! - an AND `x & y` (or `!(x & y)`, with `c` the complement) where exactly one operand, `a`
//!   (`x` or `y` with the complement `c` applied, so `!x` for `!(x & y)`), reaches a hold and the
//!   other, `s`, does not. With `k = c` (0 for `x & y`, 1 for `!(x & y)`), `l` is the
//!   multiplexer `s ? a : k` with the constant arm `k`: `s & a` for `c = 0`, and
//!   `!(x & y) = !x | !y = y ? !x : 1` for `c = 1`. `s ? 0 : f` is `!s & f`, so the flush of a
//!   table is this form;
//! - any other literal: a leaf.
//!
//! An AND is also a plain function, so the AND form is taken only where exactly one operand
//! (`a`) reaches a hold and the other (`s`) does not; an AND of two operands that both reach
//! holds, or of none, is a leaf. Write `h(l)` for the condition under which `l` is the hold and
//! `d(l)` for `l` with the holds taken out (`d(q)` is none). The rule is
//!
//! - `h(q) = 1`, and a leaf has `h = 0`, `d = leaf`;
//! - `h(s ? t : f) = s ? h(t) : h(f)`, and `d` is the multiplexer of the `d` of the arms (the
//!   other arm when one arm is all hold);
//! - `h(s ? a : k) = s & h(a)`, and `d = s ? d(a) : k` (`k` when `a` is all hold).
//!
//! Claim: `h(l) -> l = q` and `!h(l) -> l = d(l)`, by induction on the graph (it has no cycle:
//! the flop output `q` is a leaf). Multiplexer: `h = 1` selects an arm with `h = 1`, which is
//! `q`; `h = 0` selects an arm with `h = 0`, which is its `d`. Constant arm: `h = 1` needs `s = 1`
//! and `h(a) = 1`, so `l = a = q`; `h = 0` is `s = 0`, where `l = k` (the constant arm), or
//! `s = 1` and `h(a) = 0`, where `l = a = d(a)`. The selects `s` are read as they are and never
//! rewritten, so they may hold anything. The flop becomes
//!
//! - enable `en & !h` (`!h` for a flop that had no enable), and
//! - data `d(root)`.
//!
//! This is exact: where `h` is 1 the flop held before (`en ? d : q = q`) and is not enabled
//! after; elsewhere `d(root)` is the old data and the old enable stays. The walk reads gates and
//! adds none.
//!
//! The bound. The walk reads at most `MAX_GATES` AND gates of one flop, by levels from the
//! root: the gates at the distance `k` from the root are read when the gates at the distances
//! up to `k` are at most the bound, so the set read is the same whatever the order of the arms
//! of a multiplexer, and a level that would pass the bound is left out whole. Every gate that
//! is not read is a leaf wherever it appears in that flop, so no gate is a multiplexer in one
//! place and a leaf in another, and a stage of a shared chain is never rewritten in one branch
//! and left in another. A leaf is always exact (it keeps its hold in the data), so the bound
//! loses a hold at worst and never gives a wrong result. The walk and the build of the graphs
//! run on explicit stacks, so a chain of thousands of stages needs no deep call stack. The
//! bound is a count of gates, not a depth: a deep chain of shared stages costs its gates once.
//! It is 4096 because the cones of the tables measured (`cva6.narrow`, a scoreboard of 2344
//! flops) are far below it, and it is also the work of a flop that holds nothing, which reads
//! its cone up to the bound before it is left alone: that work is the bound times the flops,
//! in parallel. `DffReport::holds_capped` counts the flops whose walk met the bound, with a
//! hold or without (a flop whose hold the bound cut off is among them).
//!
//! Which flops. The rule runs only with a clock gate as the carrier of the enable (the clock
//! gating is on), on flops with a clock on the rising edge (clock gating gives a flop on the
//! falling edge no gate, so its enable would come back as logic in front of the data) and no
//! synchronous control, with or without an enable,
//! and only for a group of at least `min_width` flops that get the same new enable: the same
//! module, clock, old enable and hold condition `h`. The condition is the group key, not the
//! shape of the data: each flop builds `h` in a local arena of hashed ANDs (constants folded,
//! equal gates once) and the key is that graph written in post order over the literals of the
//! selects, so two flops whose data differ in form and leaves (`s ? q : x` and `s & q`, both with
//! `h = s`) are one group, and no gate is added to the Bit IR for a
//! group that is dropped. The new enable of a group is one literal, so the stage `clock_gating`
//! sees the group as one group of that enable and gives it a gate when it has
//! `synth.clock_gating.min_width` bits; a smaller group may get no gate, and where no usable flop
//! carries the enable it would be built as logic in front of the data pin (`SYN0130`), which is
//! no gain, so it keeps its hold in the data.
//!
//! Depth. `h` is a graph over the selects it leaves, so the new enable is no deeper than the
//! select part of the data cone, plus the one AND with the old enable. The enable is timed at
//! the clock gate (its setup is at the gate, not at the flop); the rule does not weigh that
//! against the data path it shortens.
//!
//! Cost and parallel work. The scan reads the flops in chunks of `CHUNK` element rows in
//! parallel and keeps, for each flop that has a hold, the 128-bit digest of its key (module,
//! clock, enable, `h`) and its row: 24 bytes for a flop whatever the size of `h`. The digests
//! are sorted with the kernel's parallel sort and the runs of one digest of at least
//! `min_width` flops are compared by their exact keys (the keys are made again, in parallel by
//! run), so a collision never merges two groups. The flops of the groups are then planned in
//! waves of `PLAN_WAVE` tasks of `PLAN_CHUNK` flops in parallel (the walk again, `h` and the new
//! data as local graphs) and the plans are applied serially in element order (the Bit IR is one
//! arena whose node IDs follow creation order): the condition and the enable of a group are
//! built once (a map from key to enable literal), the data of each flop from its own plan. The
//! serial part is the edit itself, the gates of the new data of each flop that changes
//! (proportional to the gates of its graph up to `q`) and one condition for each group, never
//! a walk. Time: the walk of each flop is at most `MAX_GATES` gates, three times for a flop in
//! a kept group (scan, exact compare, plan). Memory: the scan keeps 24 bytes for each flop with
//! a hold; the plans of one wave are at most `PLAN_WAVE * PLAN_CHUNK` flops, each with a graph
//! of at most two words for each gate it reads, so the peak is that wave and not the design.
//! The gates the rule makes (`h`, the new enable and the new data) carry no datapath region.

use std::collections::BTreeMap;

use craft_api::diag::Diagnostic;
use craft_bit::hash::HashTable;
use craft_bit::{BModuleId, BitIr, Lit, NodeKind, SeqId};
use craft_kernel::{sort_by, try_map};
use rustc_hash::{FxHashMap, FxHashSet};

use super::{CHUNK, DffFault, enable_stays};
use crate::adders::BitSink;
use crate::ff_extract::Carriers;
use crate::prefix::GateSink;

/// The most AND gates that the walk of one flop visits.
pub(super) const MAX_GATES: usize = 4096;
/// The levels of the old tree walk (the fault `HoldDepthLimited`).
const OLD_DEPTH: usize = 8;
/// The multiplexers of the old tree walk (the fault `HoldDepthLimited`).
const OLD_GATES: usize = 32;
/// Flops planned by one task.
const PLAN_CHUNK: usize = 64;
/// Tasks planned before the plans are applied.
const PLAN_WAVE: usize = 64;

type Map<K, V> = FxHashMap<K, V>;

/// What the walk reads and the fault of the run.
#[derive(Clone, Copy, Debug)]
pub(super) struct Rules {
    /// The most gates one walk visits.
    pub bound: usize,
    /// A test-only fault.
    pub fault: Option<DffFault>,
}

/// The multiplexer `(s, t, f)` that `l` is in the form of the lowering, if it is one.
#[allow(
    clippy::many_single_char_names,
    reason = "the select and the arms of a multiplexer and the fanins read best as single letters"
)]
fn as_mux(ir: &BitIr, l: Lit) -> Option<(Lit, Lit, Lit)> {
    if !l.is_compl() || ir.node_kind(l.node()) != NodeKind::And {
        return None;
    }
    let [x, y] = ir.fanins(l.node());
    let both = |a: Lit| a.is_compl() && ir.node_kind(a.node()) == NodeKind::And;
    if !both(x) || !both(y) {
        return None;
    }
    let [a, b] = ir.fanins(x.node());
    let [c, e] = ir.fanins(y.node());
    for (s, t) in [(a, b), (b, a)] {
        for (ns, f) in [(c, e), (e, c)] {
            if ns == s.not() {
                return Some((s, t, f));
            }
        }
    }
    None
}

/// Whether the data `d` of a flop with output `q` is a multiplexer at its root with `q` as one
/// arm: the hold that the rule `holds` and the controls of `ff_extract` own.
pub(crate) fn root_hold(ir: &BitIr, d: Lit, q: Lit) -> bool {
    as_mux(ir, d).is_some_and(|(_, t, f)| t == q || f == q)
}

/// What a gate of the data is, when it leads to a hold.
#[derive(Clone, Copy, Debug)]
enum Entry {
    /// `s ? t : f`.
    Mux(Lit, Lit, Lit),
    /// `sel ? arm : k`, with the constant arm `k` (1 when `high`): an AND.
    And { sel: Lit, arm: Lit, high: bool },
}

/// `l` with the complement `c` applied.
fn flip(l: Lit, c: bool) -> Lit {
    if c { l.not() } else { l }
}

/// The memoised walk of the data of one flop: the gates it reaches that lead to a hold, in post
/// order (a gate after the gates it reads).
struct Walk<'a> {
    ir: &'a BitIr,
    q: Lit,
    rules: Rules,
    memo: Map<u32, Entry>,
    order: Vec<Lit>,
    /// A level of gates was left as leaves because of the bound.
    capped: bool,
}

#[allow(
    clippy::many_single_char_names,
    reason = "the select, the arms, the operands and their conditions read best as single letters"
)]
impl<'a> Walk<'a> {
    /// The walk of the data `root` of the flop output `q`.
    ///
    /// Two passes, both iterative (a chain of a thousand stages costs no stack). The first finds
    /// the gates to read, level by level from the root: the gates at the distance `k` are read
    /// when the gates of the distances up to `k` are at most the bound, so the set is the same
    /// whatever the order of the arms, and every gate of a level that would pass the bound is a
    /// leaf (so is each gate below it). The second reads them from the leaves up.
    fn new(ir: &'a BitIr, q: Lit, root: Lit, rules: Rules) -> Walk<'a> {
        let mut w = Walk {
            ir,
            q,
            rules,
            memo: Map::default(),
            order: Vec::new(),
            capped: false,
        };
        let mut seen: FxHashSet<u32> = FxHashSet::default();
        let mut gates: Vec<Lit> = Vec::new();
        let mut level = vec![root];
        let mut depth = 0usize;
        while !level.is_empty() {
            level.retain(|l| *l != q && ir.node_kind(l.node()) == NodeKind::And);
            level.sort_unstable_by_key(|l| l.raw());
            level.dedup();
            level.retain(|l| !seen.contains(&l.raw()));
            let over = gates.len() + level.len() > rules.bound;
            let old = rules.fault == Some(DffFault::HoldDepthLimited)
                && (depth >= OLD_DEPTH || gates.len() + level.len() > OLD_GATES);
            if over || old {
                w.capped |= over;
                break;
            }
            let mut next = Vec::new();
            for &l in &level {
                seen.insert(l.raw());
                gates.push(l);
                next.extend(w.kids(l));
            }
            level = next;
            depth += 1;
        }
        w.read(&gates, &seen);
        w
    }

    /// The literals a gate reads for the walk: the arms of a multiplexer, else both operands
    /// (complemented as the gate is).
    fn kids(&self, l: Lit) -> [Lit; 2] {
        if let Some((_, t, f)) = as_mux(self.ir, l) {
            return [t, f];
        }
        let c = l.is_compl();
        let [x, y] = self.ir.fanins(l.node());
        [flip(x, c), flip(y, c)]
    }

    /// Reads the `gates` from the leaves up: an entry for each that leads to a hold.
    fn read(&mut self, gates: &[Lit], seen: &FxHashSet<u32>) {
        let fault = self.rules.fault;
        let mut done: FxHashSet<u32> = FxHashSet::default();
        let mut stack: Vec<(Lit, bool)> = Vec::new();
        for &g in gates {
            stack.push((g, false));
            while let Some((l, expanded)) = stack.pop() {
                if done.contains(&l.raw()) {
                    continue;
                }
                if !expanded {
                    stack.push((l, true));
                    for k in self.kids(l) {
                        if seen.contains(&k.raw()) && !done.contains(&k.raw()) {
                            stack.push((k, false));
                        }
                    }
                    continue;
                }
                done.insert(l.raw());
                let entry = if let Some((s, t, f)) = as_mux(self.ir, l) {
                    (self.has(t) || self.has(f)).then_some(Entry::Mux(s, t, f))
                } else if fault == Some(DffFault::HoldAndNotRead) {
                    None
                } else {
                    let c = l.is_compl();
                    let [x, y] = self.ir.fanins(l.node());
                    let (ax, ay) = (flip(x, c), flip(y, c));
                    let (hx, hy) = (self.has(ax), self.has(ay));
                    let both = hx && hy && fault == Some(DffFault::HoldAndBothHold);
                    (hx != hy || both).then(|| {
                        let (sel, arm) = if hx { (y, ax) } else { (x, ay) };
                        let high = c != (fault == Some(DffFault::HoldAndConstFlipped));
                        Entry::And { sel, arm, high }
                    })
                };
                if let Some(e) = entry {
                    self.memo.insert(l.raw(), e);
                    self.order.push(l);
                }
            }
        }
    }

    /// Whether `l` reaches a hold.
    fn has(&self, l: Lit) -> bool {
        l == self.q || self.memo.contains_key(&l.raw())
    }
}

/// A literal of the local graph: an IR literal (its raw value) or a local gate (`LOCAL` plus
/// two for each gate, plus the complement).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
struct Hl(u64);

/// The first raw value of a local gate; an IR literal is a `u32`.
const LOCAL: u64 = 1 << 33;

impl Hl {
    const FALSE: Hl = Hl(0);
    const TRUE: Hl = Hl(1);

    fn of(l: Lit) -> Hl {
        Hl(u64::from(l.raw()))
    }

    fn not(self) -> Hl {
        Hl(self.0 ^ 1)
    }

    fn is_local(self) -> bool {
        self.0 >= LOCAL
    }

    fn id(self) -> usize {
        usize::try_from((self.0 - LOCAL) >> 1).unwrap_or(usize::MAX)
    }
}

/// The ANDs of the conditions and of the new data of one flop, hashed, with constants folded as
/// the gate sink folds them. It is a plan: no gate goes into the Bit IR until the plan is
/// applied.
#[derive(Default)]
struct Arena {
    ands: Vec<[Hl; 2]>,
    table: Map<[Hl; 2], u32>,
}

#[allow(
    clippy::many_single_char_names,
    reason = "the select, the arms, the operands and their conditions read best as single letters"
)]
impl Arena {
    fn and(&mut self, a: Hl, b: Hl) -> Hl {
        if a == Hl::FALSE || b == Hl::FALSE || a == b.not() {
            return Hl::FALSE;
        }
        if a == Hl::TRUE || a == b {
            return b;
        }
        if b == Hl::TRUE {
            return a;
        }
        let key = if a <= b { [a, b] } else { [b, a] };
        if let Some(id) = self.table.get(&key) {
            return Hl(LOCAL + 2 * u64::from(*id));
        }
        let id = u32::try_from(self.ands.len()).unwrap_or(u32::MAX);
        self.ands.push(key);
        self.table.insert(key, id);
        Hl(LOCAL + 2 * u64::from(id))
    }

    fn or(&mut self, a: Hl, b: Hl) -> Hl {
        self.and(a.not(), b.not()).not()
    }

    /// `s ? t : f`, as the gate sink builds it.
    fn mux(&mut self, s: Hl, t: Hl, f: Hl) -> Hl {
        if s == Hl::TRUE || t == f {
            return t;
        }
        if s == Hl::FALSE {
            return f;
        }
        let on = self.and(s, t);
        let off = self.and(s.not(), f);
        self.or(on, off)
    }

    /// The key of the graph below `root`: its gates in post order over IR literals and the
    /// numbers of the gates before them, then the root.
    fn key(&self, root: Hl, out: &mut Vec<u64>) {
        let mut ord: Vec<u64> = vec![u64::MAX; self.ands.len()];
        let mut next = 0u64;
        let code = |ord: &[u64], h: Hl| {
            if h.is_local() {
                LOCAL + 2 * ord[h.id()] + (h.0 & 1)
            } else {
                h.0
            }
        };
        let mut stack = Vec::new();
        if root.is_local() {
            stack.push((root.id(), false));
        }
        while let Some((id, done)) = stack.pop() {
            if done {
                if ord[id] == u64::MAX {
                    ord[id] = next;
                    next += 1;
                    let [a, b] = self.ands[id];
                    out.push(code(&ord, a));
                    out.push(code(&ord, b));
                }
                continue;
            }
            if ord[id] != u64::MAX {
                continue;
            }
            stack.push((id, true));
            for h in self.ands[id] {
                if h.is_local() && ord[h.id()] == u64::MAX {
                    stack.push((h.id(), false));
                }
            }
        }
        out.push(code(&ord, root));
    }

    /// The literal of `root` in the Bit IR: each gate of the graph below it made once on `sink`,
    /// in post order. `made` holds the literals of the gates made for this graph so far.
    fn realize<S: GateSink<Error = Diagnostic>>(
        &self,
        root: Hl,
        sink: &mut S,
        made: &mut Vec<Option<Lit>>,
    ) -> Result<Lit, Diagnostic> {
        made.resize(self.ands.len(), None);
        let lit = |made: &[Option<Lit>], h: Hl| -> Lit {
            if h.is_local() {
                let l = made[h.id()].unwrap_or(Lit::FALSE);
                flip(l, h.0 & 1 == 1)
            } else {
                Lit::from_raw(u32::try_from(h.0).unwrap_or(0))
            }
        };
        let mut stack = Vec::new();
        if root.is_local() {
            stack.push((root.id(), false));
        }
        while let Some((id, done)) = stack.pop() {
            if made[id].is_some() {
                continue;
            }
            if done {
                let [a, b] = self.ands[id];
                let l = sink.and(lit(made, a), lit(made, b))?;
                made[id] = Some(l);
                continue;
            }
            stack.push((id, true));
            for h in self.ands[id] {
                if h.is_local() && made[h.id()].is_none() {
                    stack.push((h.id(), false));
                }
            }
        }
        Ok(lit(made, root))
    }
}

/// The hold condition and the data of a walk, built in an arena from the leaves up.
struct Built {
    arena: Arena,
    /// The condition that the data chooses a hold.
    h: Hl,
    /// The data with the holds out: `None` where every leaf is a hold.
    d: Option<Hl>,
    /// Whether every leaf below the root is a hold.
    all_hold: bool,
}

#[allow(
    clippy::many_single_char_names,
    reason = "the select, the arms, the operands and their conditions read best as single letters"
)]
fn build(walk: &Walk<'_>, root: Lit, want_d: bool) -> Built {
    let q = walk.q;
    let mut arena = Arena::default();
    let mut hm: Map<u32, Hl> = Map::default();
    let mut dm: Map<u32, Option<Hl>> = Map::default();
    let mut am: Map<u32, bool> = Map::default();
    for &l in &walk.order {
        let Some(e) = walk.memo.get(&l.raw()).copied() else {
            continue;
        };
        let hval = |hm: &Map<u32, Hl>, l: Lit| {
            if l == q {
                Hl::TRUE
            } else {
                hm.get(&l.raw()).copied().unwrap_or(Hl::FALSE)
            }
        };
        let dval = |dm: &Map<u32, Option<Hl>>, l: Lit| {
            if l == q {
                None
            } else {
                dm.get(&l.raw()).copied().unwrap_or(Some(Hl::of(l)))
            }
        };
        let aval = |am: &Map<u32, bool>, l: Lit| l == q || am.get(&l.raw()).copied() == Some(true);
        match e {
            Entry::Mux(s, t, f) => {
                let (a, b) = (hval(&hm, t), hval(&hm, f));
                hm.insert(l.raw(), arena.mux(Hl::of(s), a, b));
                am.insert(l.raw(), aval(&am, t) && aval(&am, f));
                if want_d {
                    let r = match (dval(&dm, t), dval(&dm, f)) {
                        (None, None) => None,
                        (Some(x), None) | (None, Some(x)) => Some(x),
                        (Some(x), Some(y)) => Some(arena.mux(Hl::of(s), x, y)),
                    };
                    dm.insert(l.raw(), r);
                }
            }
            Entry::And { sel, arm, high } => {
                let a = hval(&hm, arm);
                hm.insert(l.raw(), arena.and(Hl::of(sel), a));
                am.insert(l.raw(), false);
                if want_d {
                    let r = match dval(&dm, arm) {
                        None => {
                            if high {
                                Hl::TRUE
                            } else {
                                Hl::FALSE
                            }
                        }
                        Some(x) if high => arena.and(Hl::of(sel), x.not()).not(),
                        Some(x) => arena.and(Hl::of(sel), x),
                    };
                    dm.insert(l.raw(), Some(r));
                }
            }
        }
    }
    let h = if root == q {
        Hl::TRUE
    } else {
        hm.get(&root.raw()).copied().unwrap_or(Hl::FALSE)
    };
    let d = if root == q {
        None
    } else {
        dm.get(&root.raw()).copied().unwrap_or(Some(Hl::of(root)))
    };
    let all_hold = root == q || am.get(&root.raw()).copied() == Some(true);
    Built {
        arena,
        h,
        d,
        all_hold,
    }
}

/// What the rule knows of one flop that it may change.
struct Analysis {
    module: BModuleId,
    clk: Lit,
    en: Option<Lit>,
    arena: Arena,
    /// The condition that the data chooses a hold.
    h: Hl,
    /// The data with the holds out (only when asked for).
    d: Option<Hl>,
    /// The form of the root, for the fault that groups by shape.
    shape: u64,
}

/// The walk of the data of the flop `seq`, when the rule may take its holds; `want_d` also
/// builds the new data. The second value is whether the walk met the bound.
fn analyse(
    ir: &BitIr,
    carriers: &Carriers,
    seq: SeqId,
    rules: Rules,
    want_d: bool,
) -> (Option<Analysis>, bool) {
    let Some((module, node)) = ir.seq_live(seq) else {
        return (None, false);
    };
    if ir.node_kind(node) != NodeKind::Dff {
        return (None, false);
    }
    let info = ir.seq_info(seq);
    let sync_ok = info.sync_ctrl.is_none() || rules.fault == Some(DffFault::HoldSyncTaken);
    let en_ok = info.en.is_some() || rules.fault != Some(DffFault::HoldEnableRequired);
    let Some(clk) = info.clk else {
        return (None, false);
    };
    // The clock gating gives a flop on the falling edge no gate: its enable would come back as
    // logic in front of the data.
    let edge_ok = !clk.is_compl() || rules.fault == Some(DffFault::HoldFallingTaken);
    if !sync_ok || !en_ok || !edge_ok || !enable_stays(carriers, &info) {
        return (None, false);
    }
    let q = Lit::new(node, false);
    if info.data == q {
        return (None, false);
    }
    let walk = Walk::new(ir, q, info.data, rules);
    let capped = walk.capped;
    if !walk.has(info.data) {
        return (None, capped);
    }
    let shape = match walk.memo.get(&info.data.raw()) {
        Some(Entry::Mux(..)) => 1,
        _ => 2,
    };
    let b = build(&walk, info.data, want_d);
    if b.all_hold || b.h == Hl::TRUE || b.h == Hl::FALSE {
        return (None, capped);
    }
    if want_d && b.d.is_none() {
        return (None, capped);
    }
    (
        Some(Analysis {
            module,
            clk,
            en: info.en,
            arena: b.arena,
            h: b.h,
            d: b.d,
            shape,
        }),
        capped,
    )
}

/// The key of the group of a flop: module, clock, enable (`u64::MAX` for none), then the graph
/// of the condition.
fn key(a: &Analysis, fault: Option<DffFault>) -> Vec<u64> {
    let mut k = vec![
        u64::from(a.module.raw()),
        u64::from(a.clk.raw()),
        a.en.map_or(u64::MAX, |e| u64::from(e.raw())),
    ];
    a.arena.key(a.h, &mut k);
    if fault == Some(DffFault::HoldGroupByShape) {
        k.push(a.shape);
    }
    k
}

/// The digest of a key: the sort key of the scan, so a key is not kept for each flop.
fn digest(key: &[u64]) -> u128 {
    let mut h = blake3::Hasher::new();
    for w in key {
        h.update(&w.to_le_bytes());
    }
    let mut out = [0u8; 16];
    out.copy_from_slice(&h.finalize().as_bytes()[..16]);
    u128::from_le_bytes(out)
}

/// What the scan found.
#[derive(Debug, Default)]
pub(super) struct Selected {
    /// The flops whose holds the rule takes, in element order.
    pub flops: Vec<SeqId>,
    /// The flops whose walk met the bound, whether or not they have a hold.
    pub capped: u64,
}

/// The flops whose holds the rule takes, in element order: the flops of the groups of at least
/// `min_width` flops (any group with the fault `HoldBelowMinWidth`).
///
/// The scan keeps a digest of the key of each flop that has a hold (24 bytes with its row); the
/// flops with one digest are then compared by their keys, so two groups never merge by a
/// collision.
pub(super) fn select(
    ir: &BitIr,
    carriers: &Carriers,
    min_width: u32,
    rules: Rules,
) -> Result<Selected, Diagnostic> {
    let total = ir.seq_count();
    let starts: Vec<u32> = (0..total).step_by(CHUNK).collect();
    let found = try_map(&starts, |_, &lo| {
        let hi = lo
            .saturating_add(u32::try_from(CHUNK).unwrap_or(u32::MAX))
            .min(total);
        let mut out = Vec::new();
        let mut capped = 0u64;
        for row in lo..hi {
            let seq = SeqId::new(row);
            let (a, c) = analyse(ir, carriers, seq, rules, false);
            capped += u64::from(c);
            if let Some(a) = a {
                out.push((digest(&key(&a, rules.fault)), seq));
            }
        }
        Ok((out, capped))
    })?;
    let mut capped = 0;
    let mut keyed: Vec<(u128, SeqId)> = Vec::new();
    for (chunk, c) in found {
        capped += c;
        keyed.extend(chunk);
    }
    sort_by(&mut keyed, Ord::cmp);
    let min = usize::try_from(min_width).unwrap_or(usize::MAX);
    let wide = |n: usize| n >= min || rules.fault == Some(DffFault::HoldBelowMinWidth);
    let runs: Vec<&[(u128, SeqId)]> = keyed
        .chunk_by(|a, b| a.0 == b.0)
        .filter(|g| wide(g.len()))
        .collect();
    // The flops of one digest with their exact keys: a collision would split the run here.
    let exact = try_map(&runs, |_, run| {
        let mut with_key: Vec<(Vec<u64>, SeqId)> = Vec::with_capacity(run.len());
        for (_, seq) in *run {
            if let (Some(a), _) = analyse(ir, carriers, *seq, rules, false) {
                with_key.push((key(&a, rules.fault), *seq));
            }
        }
        with_key.sort();
        let mut out = Vec::new();
        for g in with_key.chunk_by(|a, b| a.0 == b.0) {
            if wide(g.len()) {
                out.extend(g.iter().map(|(_, s)| *s));
            }
        }
        Ok(out)
    })?;
    let mut flops: Vec<SeqId> = exact.into_iter().flatten().collect();
    flops.sort_unstable();
    Ok(Selected { flops, capped })
}

/// What `apply` did.
#[derive(Debug, Default)]
pub(super) struct Applied {
    /// The flops changed, in element order.
    pub flops: Vec<SeqId>,
}

/// One flop to change: its key, and the graphs of its condition and its data.
struct Plan {
    seq: SeqId,
    key: Vec<u64>,
    a: Analysis,
    d: Hl,
}

/// Takes the holds of the flops `seqs` into their enables.
pub(super) fn apply(
    ir: &mut BitIr,
    carriers: &Carriers,
    seqs: &[SeqId],
    rules: Rules,
) -> Result<Applied, Diagnostic> {
    let mut tables: BTreeMap<u32, HashTable> = BTreeMap::new();
    let mut enables: Map<Vec<u64>, Lit> = Map::default();
    let mut controls = Vec::new();
    let mut applied = Applied::default();
    let chunks: Vec<&[SeqId]> = seqs.chunks(PLAN_CHUNK).collect();
    for wave in chunks.chunks(PLAN_WAVE) {
        let planned = {
            let ir: &BitIr = ir;
            try_map(wave, |_, chunk| {
                let mut out = Vec::new();
                for &seq in *chunk {
                    let (Some(a), _) = analyse(ir, carriers, seq, rules, true) else {
                        continue;
                    };
                    let Some(d) = a.d else {
                        continue;
                    };
                    out.push(Plan {
                        seq,
                        key: key(&a, rules.fault),
                        a,
                        d,
                    });
                }
                Ok(out)
            })?
        };
        for plan in planned.into_iter().flatten() {
            let m = plan.a.module;
            let table = tables.remove(&m.raw()).unwrap_or_default();
            let mut sink = BitSink::with_table(ir, m, None, table);
            let mut made = Vec::new();
            let built = (|| -> Result<(Lit, Lit), Diagnostic> {
                let en = if let Some(e) = enables.get(&plan.key) {
                    *e
                } else {
                    let h = plan.a.arena.realize(plan.a.h, &mut sink, &mut made)?;
                    let off = if rules.fault == Some(DffFault::HoldConditionFlipped) {
                        h
                    } else {
                        h.not()
                    };
                    let en = match plan.a.en {
                        Some(e) if rules.fault != Some(DffFault::HoldEnableDropped) => {
                            sink.and(e, off)?
                        }
                        _ => off,
                    };
                    enables.insert(plan.key.clone(), en);
                    en
                };
                let d = plan.a.arena.realize(plan.d, &mut sink, &mut made)?;
                Ok((d, en))
            })();
            tables.insert(m.raw(), sink.into_table());
            let (d, en) = built?;
            ir.set_seq_data(plan.seq, d)?;
            controls.push((plan.seq, plan.a.clk, Some(en)));
            applied.flops.push(plan.seq);
        }
    }
    ir.set_dff_controls(&controls)?;
    Ok(applied)
}
