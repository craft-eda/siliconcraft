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
//! The bound. The walk visits at most `MAX_GATES` AND gates of one flop. A gate that would be
//! the next one is a leaf wherever it appears in that flop (it is not memoised, so it meets the
//! bound again and gives the same answer), so the graph has no gate that is a multiplexer in
//! one place and a leaf in another and a stage of a shared chain is never rewritten in one
//! branch and left in another. A leaf is always exact (it keeps its hold in the data), so the
//! bound loses a hold at worst, and never gives a wrong result. The bound is a count of visited
//! gates, not a depth: a deep chain of shared stages (the flush of a table row below the write
//! of each field) is visited once. It is 4096 because the cones of the tables measured
//! (`cva6.narrow`, a scoreboard of 2344 flops) are far below it and the bound is also the work
//! of a flop that holds nothing, which reads its cone up to the bound before it is left
//! alone: that work is the bound times the flops, in parallel. `DffReport::holds_capped` counts
//! the flops with a hold whose walk met the bound.
//!
//! Which flops. The rule runs only with a clock gate as the carrier of the enable (the clock
//! gating is on), on flops with a clock and no synchronous control, with or without an enable,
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
//! Cost and parallel work. The first scan reads the flops in chunks of `CHUNK` element rows in
//! parallel and returns the key of each flop that has a hold (module, clock, enable, `h`); the
//! keys are sorted with the kernel's parallel sort and the groups counted in one pass. The
//! second step plans the flops of the groups in waves of `PLAN_WAVE` tasks of `PLAN_CHUNK` flops
//! in parallel (the walk again, the data `d` and `h` as local graphs) and applies the plans
//! serially in element order (the Bit IR is one arena whose node IDs follow creation order): the
//! condition and the enable of a group are built once (a map from key to enable literal), the
//! data of each flop is built from its own plan. The serial part is the edit itself, the nodes
//! of the new data of each flop that changes (proportional to the nodes of its graph to `q`) and
//! one condition for each group, never a walk. Time: the walk of each flop is at most `MAX_GATES`
//! gates, twice (scan and plan); the serial build is the new gates. Memory: a key for each flop
//! with a hold (its `h` graph, two words for each gate and four more) in the scan, and for the
//! plans of one wave at most `PLAN_WAVE * PLAN_CHUNK` flops each with a graph of at most two
//! words for each gate it visits, so peak memory is that wave, not the design. The gates the
//! rule makes (`h`, the new enable and the new data) carry no datapath region.
//!
//! Exactness of the result is also checked by the SAT check of [`super::LegalizeRefinement`]:
//! the next state of each flop the rule changed, before and after, proved equal.

use std::collections::{BTreeMap, HashMap};
use std::hash::{BuildHasherDefault, Hasher};

use sc_api::diag::Diagnostic;
use sc_bit::hash::HashTable;
use sc_bit::{BModuleId, BitIr, Lit, NodeKind, SeqId};
use sc_kernel::{sort_by, try_map};

use super::{CHUNK, DffFault, enable_stays};
use crate::adders::BitSink;
use crate::ff_extract::Carriers;
use crate::prefix::GateSink;

/// The most AND gates that the walk of one flop visits.
pub(super) const MAX_GATES: usize = 4096;
/// The depth of the old tree walk (the fault `HoldDepthLimited`).
const OLD_DEPTH: u32 = 8;
/// The multiplexers of the old tree walk (the fault `HoldDepthLimited`).
const OLD_GATES: usize = 32;
/// Flops planned by one task.
const PLAN_CHUNK: usize = 64;
/// Tasks planned before the plans are applied.
const PLAN_WAVE: usize = 64;

/// A fast hasher for the lookup tables of the walk (never iterated).
#[derive(Default)]
struct Fx(u64);

impl Hasher for Fx {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for b in bytes {
            self.write_u64(u64::from(*b));
        }
    }

    fn write_u32(&mut self, v: u32) {
        self.write_u64(u64::from(v));
    }

    fn write_u64(&mut self, v: u64) {
        self.0 = (self.0.rotate_left(5) ^ v).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
}

type Map<K, V> = HashMap<K, V, BuildHasherDefault<Fx>>;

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
    /// No hold below, or a gate that the bound cut.
    Leaf,
    /// `s ? t : f`.
    Mux(Lit, Lit, Lit),
    /// `sel ? arm : k`, with the constant arm `k` (1 when `high`): an AND.
    And { sel: Lit, arm: Lit, high: bool },
}

/// The memoised walk of the data of one flop.
struct Walk<'a> {
    ir: &'a BitIr,
    q: Lit,
    rules: Rules,
    memo: Map<u32, Entry>,
    /// A gate was left as a leaf because of the bound.
    capped: bool,
}

/// `l` with the complement `c` applied.
fn flip(l: Lit, c: bool) -> Lit {
    if c { l.not() } else { l }
}

#[allow(
    clippy::many_single_char_names,
    reason = "the select, the arms, the operands and their conditions read best as single letters"
)]
impl<'a> Walk<'a> {
    fn new(ir: &'a BitIr, q: Lit, rules: Rules) -> Walk<'a> {
        Walk {
            ir,
            q,
            rules,
            memo: Map::default(),
            capped: false,
        }
    }

    /// Whether `l` reaches a hold. The answer for a gate is the same wherever it is read.
    fn has(&mut self, l: Lit, depth: u32) -> bool {
        if l == self.q {
            return true;
        }
        if let Some(e) = self.memo.get(&l.raw()) {
            return !matches!(e, Entry::Leaf);
        }
        if self.ir.node_kind(l.node()) != NodeKind::And {
            return false;
        }
        let fault = self.rules.fault;
        if fault == Some(DffFault::HoldDepthLimited)
            && (depth >= OLD_DEPTH || self.memo.len() >= OLD_GATES)
        {
            return false;
        }
        if self.memo.len() >= self.rules.bound {
            self.capped = true;
            return false;
        }
        self.memo.insert(l.raw(), Entry::Leaf);
        if let Some((s, t, f)) = as_mux(self.ir, l) {
            let a = self.has(t, depth + 1);
            let b = self.has(f, depth + 1);
            if a || b {
                self.memo.insert(l.raw(), Entry::Mux(s, t, f));
            }
            return a || b;
        }
        if fault == Some(DffFault::HoldAndNotRead) {
            return false;
        }
        let c = l.is_compl();
        let [x, y] = self.ir.fanins(l.node());
        let (ax, ay) = (flip(x, c), flip(y, c));
        let hx = self.has(ax, depth + 1);
        let hy = self.has(ay, depth + 1);
        let both = hx && hy && fault == Some(DffFault::HoldAndBothHold);
        if hx != hy || both {
            let (sel, arm) = if hx { (y, ax) } else { (x, ay) };
            let high = c != (fault == Some(DffFault::HoldAndConstFlipped));
            self.memo.insert(l.raw(), Entry::And { sel, arm, high });
            return true;
        }
        false
    }

    /// The entry of `l`: `None` for the hold.
    fn entry(&self, l: Lit) -> Option<Entry> {
        if l == self.q {
            None
        } else {
            Some(self.memo.get(&l.raw()).copied().unwrap_or(Entry::Leaf))
        }
    }

    /// Whether every leaf below `l` is a hold.
    fn all_hold(&self, l: Lit, seen: &mut Map<u32, bool>) -> bool {
        let Some(e) = self.entry(l) else {
            return true;
        };
        if let Some(r) = seen.get(&l.raw()) {
            return *r;
        }
        let r = match e {
            Entry::Mux(_, t, f) => self.all_hold(t, seen) && self.all_hold(f, seen),
            Entry::Leaf | Entry::And { .. } => false,
        };
        seen.insert(l.raw(), r);
        r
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

/// The hold condition and the data of a walk, built in an arena.
struct Build<'w, 'a> {
    walk: &'w Walk<'a>,
    arena: Arena,
    hm: Map<u32, Hl>,
    dm: Map<u32, Option<Hl>>,
}

#[allow(
    clippy::many_single_char_names,
    reason = "the select, the arms, the operands and their conditions read best as single letters"
)]
impl<'w, 'a> Build<'w, 'a> {
    fn new(walk: &'w Walk<'a>) -> Build<'w, 'a> {
        Build {
            walk,
            arena: Arena::default(),
            hm: Map::default(),
            dm: Map::default(),
        }
    }

    /// The condition that `l` chooses a hold.
    fn h(&mut self, l: Lit) -> Hl {
        let Some(e) = self.walk.entry(l) else {
            return Hl::TRUE;
        };
        if let Some(r) = self.hm.get(&l.raw()) {
            return *r;
        }
        let r = match e {
            Entry::Leaf => Hl::FALSE,
            Entry::Mux(s, t, f) => {
                let (a, b) = (self.h(t), self.h(f));
                self.arena.mux(Hl::of(s), a, b)
            }
            Entry::And { sel, arm, .. } => {
                let a = self.h(arm);
                self.arena.and(Hl::of(sel), a)
            }
        };
        self.hm.insert(l.raw(), r);
        r
    }

    /// The data with the holds taken out: `None` where every leaf is a hold.
    fn d(&mut self, l: Lit) -> Option<Hl> {
        let e = self.walk.entry(l)?;
        if let Some(r) = self.dm.get(&l.raw()) {
            return *r;
        }
        let r = match e {
            Entry::Leaf => Some(Hl::of(l)),
            Entry::Mux(s, t, f) => match (self.d(t), self.d(f)) {
                (None, None) => None,
                (Some(x), None) | (None, Some(x)) => Some(x),
                (Some(x), Some(y)) => Some(self.arena.mux(Hl::of(s), x, y)),
            },
            Entry::And { sel, arm, high } => Some(match self.d(arm) {
                None => {
                    if high {
                        Hl::TRUE
                    } else {
                        Hl::FALSE
                    }
                }
                Some(x) => {
                    if high {
                        self.arena.and(Hl::of(sel), x.not()).not()
                    } else {
                        self.arena.and(Hl::of(sel), x)
                    }
                }
            }),
        };
        self.dm.insert(l.raw(), r);
        r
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
    /// The walk met the bound.
    capped: bool,
    /// The form of the root, for the fault that groups by shape.
    shape: u64,
}

/// The walk of the data of the flop `seq`, when the rule may take its holds; `want_d` also
/// builds the new data.
fn analyse(
    ir: &BitIr,
    carriers: &Carriers,
    seq: SeqId,
    rules: Rules,
    want_d: bool,
) -> Option<Analysis> {
    let (module, node) = ir.seq_live(seq)?;
    if ir.node_kind(node) != NodeKind::Dff {
        return None;
    }
    let info = ir.seq_info(seq);
    let sync_ok = info.sync_ctrl.is_none() || rules.fault == Some(DffFault::HoldSyncTaken);
    let en_ok = info.en.is_some() || rules.fault != Some(DffFault::HoldEnableRequired);
    let clk = info.clk?;
    if !sync_ok || !en_ok || !enable_stays(carriers, &info) {
        return None;
    }
    let q = Lit::new(node, false);
    if info.data == q {
        return None;
    }
    let mut walk = Walk::new(ir, q, rules);
    if !walk.has(info.data, 0) || walk.all_hold(info.data, &mut Map::default()) {
        return None;
    }
    let shape = match walk.entry(info.data) {
        Some(Entry::Mux(..)) => 1,
        _ => 2,
    };
    let capped = walk.capped;
    let mut b = Build::new(&walk);
    let h = b.h(info.data);
    if h == Hl::TRUE || h == Hl::FALSE {
        return None;
    }
    let d = if want_d { Some(b.d(info.data)?) } else { None };
    Some(Analysis {
        module,
        clk,
        en: info.en,
        arena: b.arena,
        h,
        d,
        capped,
        shape,
    })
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

/// The flops whose holds the rule takes, in element order: the flops of the groups of at least
/// `min_width` flops (any group with the fault `HoldBelowMinWidth`).
pub(super) fn select(
    ir: &BitIr,
    carriers: &Carriers,
    min_width: u32,
    rules: Rules,
) -> Result<Vec<SeqId>, Diagnostic> {
    let total = ir.seq_count();
    let starts: Vec<u32> = (0..total).step_by(CHUNK).collect();
    let found = try_map(&starts, |_, &lo| {
        let hi = lo
            .saturating_add(u32::try_from(CHUNK).unwrap_or(u32::MAX))
            .min(total);
        let mut out = Vec::new();
        for row in lo..hi {
            let seq = SeqId::new(row);
            if let Some(a) = analyse(ir, carriers, seq, rules, false) {
                out.push((key(&a, rules.fault), seq));
            }
        }
        Ok(out)
    })?;
    let mut keyed: Vec<(Vec<u64>, SeqId)> = found.into_iter().flatten().collect();
    sort_by(&mut keyed, Ord::cmp);
    let min = usize::try_from(min_width).unwrap_or(usize::MAX);
    let mut out = Vec::new();
    for group in keyed.chunk_by(|a, b| a.0 == b.0) {
        if group.len() >= min || rules.fault == Some(DffFault::HoldBelowMinWidth) {
            out.extend(group.iter().map(|(_, s)| *s));
        }
    }
    out.sort_unstable();
    Ok(out)
}

/// What `apply` did.
#[derive(Debug, Default)]
pub(super) struct Applied {
    /// The flops changed, in element order.
    pub flops: Vec<SeqId>,
    /// Of them, the flops whose walk met the bound.
    pub capped: u64,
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
                    let Some(a) = analyse(ir, carriers, seq, rules, true) else {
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
            applied.capped += u64::from(plan.a.capped);
        }
    }
    ir.set_dff_controls(&controls)?;
    Ok(applied)
}
