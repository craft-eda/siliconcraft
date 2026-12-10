//! The cycle search by bit, for a module whose word graph has a cycle.
//!
//! The word graph of `cycle.rs` has one node per value and merges the bits of a vector: a
//! struct port that carries two fields is one value, so an instance that maps field `a` to
//! field `b` looks like a path from the whole input to the whole output. A cycle of that
//! graph is a combinational cycle only if some bit depends on itself. This search decides it,
//! with the rules of the format page (section "Combinational cycles"): [`Rule`] gives, per op,
//! which operand bits a result bit reads.
//!
//! Only the values on a cycle of the word graph get nodes, one per bit, because a cycle of
//! bits lies on a cycle of words. A rule that reads bit `j` or a fixed bit is a plain edge;
//! `prefix` and the variable shifts are a chain of one node per bit; `all` and the select
//! inputs are one extra node per op. The graph is linear in the bits.
//!
//! An instance is not copied. Each module that an instance on a cycle calls has a bit
//! summary, made once and kept for the run ([`Memo`]): the input bits that each output bit
//! reads, from the same graph built over the whole module with the summaries of its own
//! instances. Input bits with the same set of outputs form one class, which is one extra
//! node in the graph of the caller. The cost is the bits of the values on cycles, plus once
//! per module below them the bits of the module and a set of `outputs / 64` words per input
//! bit that is alive at once. A graph above [`MAX_NODES`] nodes or a summary above
//! [`MAX_SUMMARY_WORDS`] words is not built, and the word cycle stands.
//!
//! The graph is reduced to strongly connected components (Tarjan, "Depth-First Search and
//! Linear Graph Algorithms", SIAM J. Comput. 1(2), 1972) with an explicit stack.

#![allow(
    clippy::cast_possible_truncation,
    reason = "node ids are below MAX_NODES (2^27), checked when a node is made"
)]
#![allow(
    clippy::many_single_char_names,
    clippy::too_many_lines,
    reason = "a value `v`, a bit `j`, operands `a`, `s`, `r`; one arm per rule"
)]

use std::collections::BTreeMap;

use super::Ctx;
use crate::op::OpKind;

/// The most nodes of one bit graph (2^27, proposed); above it the word cycle stands.
pub(super) const MAX_NODES: usize = 1 << 27;

/// The most `u64` words of one summary (2^26, proposed, 512 MiB), for the live sets of the
/// dataflow and, separately, for the numbers of the classes (two to a word).
pub(super) const MAX_SUMMARY_WORDS: usize = 1 << 26;

/// The bounds of the search. Above one of them the word cycle stands.
#[derive(Copy, Clone, Debug)]
pub(super) struct Limits {
    pub nodes: usize,
    pub summary_words: usize,
}

impl Limits {
    pub(super) const DEFAULT: Limits = Limits {
        nodes: MAX_NODES,
        summary_words: MAX_SUMMARY_WORDS,
    };
}

#[cfg(test)]
thread_local! {
    /// The limits that tests give to the next `Memo`.
    pub(super) static TEST_LIMITS: std::cell::Cell<Limits> =
        const { std::cell::Cell::new(Limits::DEFAULT) };
}

/// Which operand bits a result bit reads. The names are those of the format page.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) enum Rule {
    /// No operand: a port, a constant, a free value, or a register or latch, which cut the
    /// path.
    None,
    /// Bit `j` of every operand.
    Same,
    /// Bits `0..=j` of every operand.
    Prefix,
    /// Every bit of every operand.
    All,
    /// A shift: the selected bit for a constant amount, the bits below or above `j` for a
    /// variable one, and for that every bit of the amount.
    Shift,
    /// Bit `low + j` of the operand.
    Extract,
    /// The bit of the operand that the result bit comes from.
    Concat,
    /// Bit `j mod W` of the operand.
    Replicate,
    /// Bit `j` of the operand while `j < W`; none above.
    Zext,
    /// Bit `j` of the operand while `j < W`; its bit `W - 1` above.
    Sext,
    /// The select bit and bit `j` of both data operands.
    Mux,
    /// Every bit of the select and bit `j` of every data operand.
    OnehotMux,
    /// The enable and bit `j` of the data.
    Tristate,
    /// Every bit of the clock only.
    ClockGate,
    /// Bit `j mod W` of operand `floor(j / W)`.
    ArrayCreate,
    /// Every bit of the index and bit `k * R + j` of every element `k`.
    ArrayGet,
    /// Every bit of the index, bit `j` of the array and bit `j mod W_v` of the element.
    ArrayInject,
    /// Bit `j + k` for a constant start `k`, else bits `j..W` of `a` and every bit of `start`.
    Shiftx,
    /// The paths of the callee.
    Inst,
}

impl Rule {
    /// The name on the format page.
    #[cfg(test)]
    pub(super) const fn name(self) -> &'static str {
        match self {
            Rule::None => "none",
            Rule::Same => "same",
            Rule::Prefix => "prefix",
            Rule::All => "all",
            Rule::Shift => "shift",
            Rule::Extract => "extract",
            Rule::Concat => "concat",
            Rule::Replicate => "replicate",
            Rule::Zext => "zext",
            Rule::Sext => "sext",
            Rule::Mux => "mux",
            Rule::OnehotMux => "onehot_mux",
            Rule::Tristate => "tristate",
            Rule::ClockGate => "clock_gate",
            Rule::ArrayCreate => "array_create",
            Rule::ArrayGet => "array_get",
            Rule::ArrayInject => "array_inject",
            Rule::Shiftx => "shiftx",
            Rule::Inst => "inst",
        }
    }
}

/// The rule of an op. `library` says that the op is a port of a library module.
pub(super) const fn rule_of(kind: OpKind, library: bool) -> Rule {
    match kind {
        OpKind::Input
        | OpKind::Const
        | OpKind::Undef
        | OpKind::Reg
        | OpKind::Latch
        | OpKind::Memory
        | OpKind::WritePort => Rule::None,
        OpKind::Output => {
            if library {
                Rule::All
            } else {
                Rule::None
            }
        }
        OpKind::Add | OpKind::Sub | OpKind::Mul | OpKind::Neg => Rule::Prefix,
        OpKind::DivU
        | OpKind::DivS
        | OpKind::ModU
        | OpKind::ModS
        | OpKind::AndR
        | OpKind::OrR
        | OpKind::XorR
        | OpKind::Icmp
        | OpKind::Macc
        | OpKind::ReadPort => Rule::All,
        OpKind::ArrayCreate => Rule::ArrayCreate,
        OpKind::ArrayGet => Rule::ArrayGet,
        OpKind::ArrayInject => Rule::ArrayInject,
        OpKind::Shiftx => Rule::Shiftx,
        OpKind::And | OpKind::Or | OpKind::Xor | OpKind::Not | OpKind::Freeze | OpKind::Bitcast => {
            Rule::Same
        }
        OpKind::Shl | OpKind::ShrU | OpKind::ShrS => Rule::Shift,
        OpKind::Extract => Rule::Extract,
        OpKind::Concat => Rule::Concat,
        OpKind::Replicate => Rule::Replicate,
        OpKind::Zext => Rule::Zext,
        OpKind::Sext => Rule::Sext,
        OpKind::Mux => Rule::Mux,
        OpKind::OnehotMux => Rule::OnehotMux,
        OpKind::Tristate => Rule::Tristate,
        OpKind::ClockGate => Rule::ClockGate,
        OpKind::Inst => Rule::Inst,
    }
}

/// The result of the search.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Verdict {
    /// No bit depends on itself.
    Acyclic,
    /// A cycle of bits; the ops of the module that it passes, sorted.
    Cycle(Vec<u32>),
    /// The graph could not be built or is too large; the word cycle stands.
    Unknown,
}

#[cfg(test)]
thread_local! {
    /// The nodes and edges of the last graph of a module that `refine` searched.
    pub(super) static LAST_SIZE: std::cell::Cell<(usize, usize)> =
        const { std::cell::Cell::new((0, 0)) };
}

/// The strongly connected components of a graph in compressed form: the component of each
/// node and whether it is a cycle (two or more nodes, or one node with an edge to itself).
/// Component numbers follow the finishing order, so a component comes after every component
/// that it reaches.
pub(super) fn components(offsets: &[usize], targets: &[u32]) -> (Vec<u32>, Vec<bool>) {
    const NONE: u32 = u32::MAX;
    let n = offsets.len().saturating_sub(1);
    let mut index = vec![NONE; n];
    let mut low = vec![0u32; n];
    let mut comp = vec![NONE; n];
    let mut cyclic: Vec<bool> = Vec::new();
    let mut open: Vec<u32> = Vec::new();
    let mut calls: Vec<(u32, usize)> = Vec::new();
    let mut counter = 0u32;
    for root in 0..n {
        if index[root] != NONE {
            continue;
        }
        let r = root as u32;
        index[root] = counter;
        low[root] = counter;
        counter += 1;
        open.push(r);
        calls.push((r, offsets[root]));
        while let Some(&mut (v, ref mut next)) = calls.last_mut() {
            let vi = v as usize;
            if *next < offsets[vi + 1] {
                let w = targets[*next];
                *next += 1;
                let wi = w as usize;
                if index[wi] == NONE {
                    index[wi] = counter;
                    low[wi] = counter;
                    counter += 1;
                    open.push(w);
                    calls.push((w, offsets[wi]));
                } else if comp[wi] == NONE {
                    low[vi] = low[vi].min(index[wi]);
                }
                continue;
            }
            calls.pop();
            if let Some(&(parent, _)) = calls.last() {
                low[parent as usize] = low[parent as usize].min(low[vi]);
            }
            if low[vi] != index[vi] {
                continue;
            }
            let id = cyclic.len() as u32;
            let mut size = 0usize;
            while let Some(w) = open.pop() {
                comp[w as usize] = id;
                size += 1;
                if w == v {
                    break;
                }
            }
            let self_loop = targets[offsets[vi]..offsets[vi + 1]].contains(&v);
            cyclic.push(size > 1 || self_loop);
        }
    }
    (comp, cyclic)
}

/// One cycle inside component `c`, found from `start`, as nodes in order; iterative.
fn cycle_in(offsets: &[usize], targets: &[u32], comp: &[u32], c: u32, start: u32) -> Vec<u32> {
    const WHITE: u8 = 0;
    const GREY: u8 = 1;
    const BLACK: u8 = 2;
    let mut color = vec![WHITE; comp.len()];
    color[start as usize] = GREY;
    let mut stack: Vec<(u32, usize)> = vec![(start, offsets[start as usize])];
    while let Some(&mut (n, ref mut next)) = stack.last_mut() {
        if *next >= offsets[n as usize + 1] {
            color[n as usize] = BLACK;
            stack.pop();
            continue;
        }
        let t = targets[*next];
        *next += 1;
        if comp[t as usize] != c {
            continue;
        }
        match color[t as usize] {
            WHITE => {
                color[t as usize] = GREY;
                stack.push((t, offsets[t as usize]));
            }
            GREY => {
                let from = stack.iter().position(|s| s.0 == t).unwrap_or(0);
                return stack[from..].iter().map(|s| s.0).collect();
            }
            _ => {}
        }
    }
    Vec::new()
}

/// A graph in compressed form.
struct Csr {
    offsets: Vec<usize>,
    targets: Vec<u32>,
}

impl Csr {
    fn new(n: usize, edges: &[(u32, u32)]) -> Csr {
        let mut offsets = vec![0usize; n + 1];
        for &(f, _) in edges {
            offsets[f as usize + 1] += 1;
        }
        for i in 0..n {
            offsets[i + 1] += offsets[i];
        }
        let mut targets = vec![0u32; edges.len()];
        let mut fill = offsets.clone();
        for &(f, t) in edges {
            targets[fill[f as usize]] = t;
            fill[f as usize] += 1;
        }
        Csr { offsets, targets }
    }

    fn succ(&self, n: u32) -> &[u32] {
        &self.targets[self.offsets[n as usize]..self.offsets[n as usize + 1]]
    }
}

/// For each root, the set of outputs it reaches, as a bitset of `words` words, given to `f`.
/// `outs` are the output nodes with their positions, sorted by node. The sets of the strongly
/// connected components are made in the order of `components`, a component after every one it
/// reaches, and a set is dropped after its last reading edge or root, so only the sets still
/// to be read are alive. Returns `false` when the live sets would exceed `limit` words.
fn reach(
    g: &Csr,
    roots: &[u32],
    outs: &[(u32, u32)],
    words: usize,
    limit: usize,
    mut f: impl FnMut(usize, &[u64]),
) -> bool {
    let n = g.offsets.len() - 1;
    let (comp, cyclic) = components(&g.offsets, &g.targets);
    let ncomp = cyclic.len();
    // The nodes reached from the roots.
    let mut marked = vec![false; n];
    let mut stack: Vec<u32> = Vec::new();
    for &r in roots {
        if !marked[r as usize] {
            marked[r as usize] = true;
            stack.push(r);
        }
    }
    while let Some(x) = stack.pop() {
        for &t in g.succ(x) {
            if !marked[t as usize] {
                marked[t as usize] = true;
                stack.push(t);
            }
        }
    }
    // The marked nodes by component, in component order.
    let mut count = vec![0usize; ncomp + 1];
    for x in 0..n {
        if marked[x] {
            count[comp[x] as usize + 1] += 1;
        }
    }
    for c in 0..ncomp {
        count[c + 1] += count[c];
    }
    let mut order = vec![0u32; count[ncomp]];
    let mut fill = count.clone();
    for x in 0..n {
        if marked[x] {
            order[fill[comp[x] as usize]] = x as u32;
            fill[comp[x] as usize] += 1;
        }
    }
    // The reads still to come of each component.
    let mut left = vec![0u32; ncomp];
    for &x in &order {
        for &t in g.succ(x) {
            if comp[t as usize] != comp[x as usize] {
                left[comp[t as usize] as usize] += 1;
            }
        }
    }
    for &r in roots {
        left[comp[r as usize] as usize] += 1;
    }
    let mut sets: Vec<Vec<u64>> = vec![Vec::new(); ncomp];
    let mut pool: Vec<Vec<u64>> = Vec::new();
    let mut alive = 0usize;
    for c in 0..ncomp {
        let members = &order[count[c]..count[c + 1]];
        if members.is_empty() {
            continue;
        }
        let mut set = pool.pop().unwrap_or_default();
        set.clear();
        set.resize(words, 0);
        for &x in members {
            let lo = outs.partition_point(|e| e.0 < x);
            for e in outs[lo..].iter().take_while(|e| e.0 == x) {
                set[e.1 as usize / 64] |= 1 << (e.1 % 64);
            }
            for &t in g.succ(x) {
                let d = comp[t as usize] as usize;
                if d == c {
                    continue;
                }
                for (w, &bits) in set.iter_mut().zip(&sets[d]) {
                    *w |= bits;
                }
                left[d] -= 1;
                if left[d] == 0 {
                    alive -= sets[d].len();
                    pool.push(std::mem::take(&mut sets[d]));
                }
            }
        }
        alive += set.len();
        if alive > limit {
            return false;
        }
        sets[c] = set;
    }
    for (k, &r) in roots.iter().enumerate() {
        let c = comp[r as usize] as usize;
        f(k, &sets[c]);
        left[c] -= 1;
        if left[c] == 0 {
            sets[c] = Vec::new();
        }
    }
    true
}

/// The input bits that each output bit of a module reads, by classes: the input bits of a
/// class read the same output bits.
pub(super) struct Summary {
    /// The width of each input and each output, in port order.
    in_w: Vec<u32>,
    out_w: Vec<u32>,
    /// Input bit numbers and output bit numbers, counted over the ports in order.
    classes: Vec<(Vec<u32>, Vec<u32>)>,
}

impl Summary {
    /// The numbers in the classes, for tests.
    #[cfg(test)]
    pub(super) fn entries(&self) -> usize {
        self.classes.iter().map(|(i, o)| i.len() + o.len()).sum()
    }

    /// The pairs (input bit, output bit) of the summary, for tests.
    #[cfg(test)]
    pub(super) fn pairs(&self) -> std::collections::BTreeSet<(u32, u32)> {
        let mut out = std::collections::BTreeSet::new();
        for (ins, outs) in &self.classes {
            for &i in ins {
                for &o in outs {
                    out.insert((i, o));
                }
            }
        }
        out
    }
}

/// The state of the summary of a module.
enum Made {
    /// Not made yet.
    No,
    /// Not possible: a recursion, a mismatch or a limit.
    Failed,
    Yes(Summary),
}

/// The bit summaries of the modules, made on demand and kept.
pub(super) struct Memo {
    sums: Vec<Made>,
    visiting: Vec<bool>,
    limits: Limits,
}

impl Memo {
    pub(super) fn new(mods: u32) -> Memo {
        let n = mods as usize;
        Memo {
            sums: (0..n).map(|_| Made::No).collect(),
            visiting: vec![false; n],
            #[cfg(test)]
            limits: TEST_LIMITS.with(std::cell::Cell::get),
            #[cfg(not(test))]
            limits: Limits::DEFAULT,
        }
    }

    /// The summary of `m`, when it was made.
    pub(super) fn get(&self, m: u32) -> Option<&Summary> {
        match self.sums.get(m as usize) {
            Some(Made::Yes(s)) => Some(s),
            _ => None,
        }
    }

    /// Whether a summary was tried for `m`.
    fn tried(&self, m: u32) -> bool {
        !matches!(self.sums.get(m as usize), Some(Made::No))
    }

    /// Makes the summary of `root` and of the modules below it that have none.
    pub(super) fn ensure(&mut self, ctx: &Ctx<'_>, root: u32) {
        let mut stack: Vec<(u32, bool)> = vec![(root, false)];
        while let Some((m, expanded)) = stack.pop() {
            if m >= ctx.mods || self.tried(m) {
                continue;
            }
            if expanded {
                self.visiting[m as usize] = false;
                self.sums[m as usize] = match summarize(ctx, self, m) {
                    Some(s) => Made::Yes(s),
                    None => Made::Failed,
                };
                continue;
            }
            if self.visiting[m as usize] {
                continue;
            }
            self.visiting[m as usize] = true;
            stack.push((m, true));
            for &o in &ctx.ops_by_module[m as usize] {
                if *ctx.ir.ops_kind.get(o) == OpKind::Inst {
                    let callee = ctx.ir.ops_attr.get(o)[0];
                    if ctx.module_alive(callee) && !self.tried(callee) {
                        stack.push((callee, false));
                    }
                }
            }
        }
    }
}

/// A value of a scope: its id, the node of its first bit and its width.
#[derive(Clone, Copy)]
struct Slot {
    value: u32,
    base: u32,
    width: u32,
}

/// The values of one module (or the chosen ones of it) with their nodes, sorted by value.
struct Scope {
    library: bool,
    slots: Vec<Slot>,
}

impl Scope {
    fn slot(&self, v: u32) -> Option<Slot> {
        self.slots
            .binary_search_by_key(&v, |s| s.value)
            .ok()
            .map(|i| self.slots[i])
    }
}

/// The amount of a shift when the amount operand is a constant that fits in 32 bits.
fn const_amount(ctx: &Ctx<'_>, v: u32) -> Option<u32> {
    if v >= ctx.values {
        return None;
    }
    let op = *ctx.ir.values_op.get(v);
    if op >= ctx.ops || *ctx.ir.ops_kind.get(op) != OpKind::Const {
        return None;
    }
    let [start, count] = *ctx.ir.ops_attr.get(op);
    let end = u64::from(start) + u64::from(count);
    if end > u64::from(ctx.ir.consts_words.len()) || count == 0 {
        return None;
    }
    // A value of 2^32 or more is a constant too: it is above every width, so it shifts all
    // bits out. It saturates.
    if (start + 1..start + count).any(|i| *ctx.ir.consts_words.get(i) != 0) {
        return Some(u32::MAX);
    }
    Some(*ctx.ir.consts_words.get(start))
}

/// The bit of the operand that bit `j` of a shift by `k` of a `w`-bit value is, or `None` for
/// a bit that is shifted in as 0.
fn shifted(kind: OpKind, k: u32, w: u32, j: u32) -> Option<u32> {
    let (j, k, w) = (u64::from(j), u64::from(k), u64::from(w));
    let bit = match kind {
        OpKind::Shl => j.checked_sub(k),
        OpKind::ShrU => (j + k < w).then_some(j + k),
        _ => Some((j + k).min(w - 1)),
    };
    bit.and_then(|b| u32::try_from(b).ok())
}

struct Builder<'a, 'b> {
    ctx: &'a Ctx<'b>,
    memo: &'a Memo,
    nodes: usize,
    edges: Vec<(u32, u32)>,
    /// The op of each node, when the owners are wanted.
    owner: Option<Vec<u32>>,
    ok: bool,
}

impl<'a, 'b> Builder<'a, 'b> {
    fn new(ctx: &'a Ctx<'b>, memo: &'a Memo, owners: bool) -> Self {
        Builder {
            ctx,
            memo,
            nodes: 0,
            edges: Vec::new(),
            owner: owners.then(Vec::new),
            ok: true,
        }
    }

    fn node(&mut self, owner: u32) -> u32 {
        let id = self.nodes;
        if id >= self.memo.limits.nodes {
            self.ok = false;
            return 0;
        }
        self.nodes += 1;
        if let Some(o) = &mut self.owner {
            o.push(owner);
        }
        id as u32
    }

    fn edge(&mut self, from: u32, to: u32) {
        if self.edges.len() >= self.memo.limits.nodes.saturating_mul(2) {
            self.ok = false;
            return;
        }
        self.edges.push((from, to));
    }

    /// The nodes of the result values of the ops, one run of nodes per value; with `keep`,
    /// only the values it accepts.
    fn scope(&mut self, ops: &[u32], library: bool, keep: Option<&dyn Fn(u32) -> bool>) -> Scope {
        let mut slots = Vec::new();
        for &o in ops {
            for v in self.ctx.results_of(o) {
                if keep.is_some_and(|k| !k(v)) {
                    continue;
                }
                let width = *self.ctx.ir.values_width.get(v);
                let base = self.nodes as u32;
                if self.nodes + width as usize > self.memo.limits.nodes {
                    self.ok = false;
                    return Scope { library, slots };
                }
                for _ in 0..width {
                    self.node(o);
                }
                slots.push(Slot {
                    value: v,
                    base,
                    width,
                });
            }
        }
        slots.sort_by_key(|s| s.value);
        Scope { library, slots }
    }

    /// The edges of the ops of a scope.
    fn ops(&mut self, scope: &Scope, ops: &[u32]) {
        for &o in ops {
            if !self.ok {
                return;
            }
            self.op(scope, o);
        }
    }

    fn op(&mut self, scope: &Scope, o: u32) {
        let ctx = self.ctx;
        let kind = *ctx.ir.ops_kind.get(o);
        let Some(args) = ctx.args_of(o) else {
            return;
        };
        let res: Vec<Option<Slot>> = ctx.results_of(o).map(|v| scope.slot(v)).collect();
        let asl: Vec<Option<Slot>> = args.iter().map(|a| scope.slot(*a)).collect();
        let rule = rule_of(kind, scope.library);
        if rule == Rule::Inst {
            self.inst(o, &args, &asl, &res);
            return;
        }
        if rule == Rule::None || res.iter().all(Option::is_none) {
            return;
        }
        let handled = match res.as_slice() {
            [Some(r)] => self.bitwise(rule, kind, o, &args, &asl, *r),
            _ => false,
        };
        if !handled {
            // Every operand bit to every result bit through one node. A clock gate reads
            // its clock only.
            let used = if rule == Rule::ClockGate {
                &asl[..asl.len().min(1)]
            } else {
                &asl[..]
            };
            self.join(o, used, &res);
        }
    }

    /// One node that every bit of `from` reaches and that reaches every bit of `to`.
    fn join(&mut self, o: u32, from: &[Option<Slot>], to: &[Option<Slot>]) {
        let hub = self.node(o);
        for s in from.iter().flatten() {
            for b in 0..s.width {
                self.edge(s.base + b, hub);
            }
        }
        for s in to.iter().flatten() {
            for b in 0..s.width {
                self.edge(hub, s.base + b);
            }
        }
    }

    /// The width of operand `i`, also when it has no node.
    fn width_of(&self, args: &[u32], asl: &[Option<Slot>], i: usize) -> Option<u32> {
        asl.get(i).copied().flatten().map(|s| s.width).or_else(|| {
            let v = *args.get(i)?;
            (v < self.ctx.values).then(|| *self.ctx.ir.values_width.get(v))
        })
    }

    /// Adds the edges of a rule for an op with one result. Returns `false`, and adds nothing,
    /// when the widths do not fit the rule (the verifier reports them) and for the rule `All`.
    fn bitwise(
        &mut self,
        rule: Rule,
        kind: OpKind,
        o: u32,
        args: &[u32],
        asl: &[Option<Slot>],
        r: Slot,
    ) -> bool {
        let w = r.width;
        let ws: Vec<Option<u32>> = (0..args.len())
            .map(|i| self.width_of(args, asl, i))
            .collect();
        let known = |i: usize| ws.get(i).copied().flatten();
        let from = |me: &mut Self, i: usize, ab: u32, j: u32| {
            if let Some(Some(s)) = asl.get(i) {
                me.edge(s.base + ab, r.base + j);
            }
        };
        match rule {
            Rule::Same => {
                if args.is_empty() || (0..args.len()).any(|i| known(i) != Some(w)) {
                    return false;
                }
                for i in 0..args.len() {
                    for j in 0..w {
                        from(self, i, j, j);
                    }
                }
            }
            Rule::Mux => {
                if args.len() != 3
                    || known(0) != Some(1)
                    || known(1) != Some(w)
                    || known(2) != Some(w)
                {
                    return false;
                }
                for j in 0..w {
                    from(self, 0, 0, j);
                    from(self, 1, j, j);
                    from(self, 2, j, j);
                }
            }
            Rule::Extract => {
                let Some(wa) = known(0) else { return false };
                let low = self.ctx.ir.ops_attr.get(o)[0];
                if args.len() != 1 || u64::from(low) + u64::from(w) > u64::from(wa) {
                    return false;
                }
                for j in 0..w {
                    from(self, 0, low + j, j);
                }
            }
            Rule::Concat => {
                let mut total = 0u64;
                for i in 0..args.len() {
                    let Some(wa) = known(i) else { return false };
                    total += u64::from(wa);
                }
                if args.is_empty() || total != u64::from(w) {
                    return false;
                }
                // The first operand is the most significant.
                let mut top = w;
                for i in 0..args.len() {
                    let wa = known(i).unwrap_or(0);
                    top -= wa;
                    for b in 0..wa {
                        from(self, i, b, top + b);
                    }
                }
            }
            Rule::Replicate => {
                let Some(wa) = known(0) else { return false };
                if args.len() != 1 || wa == 0 {
                    return false;
                }
                for j in 0..w {
                    from(self, 0, j % wa, j);
                }
            }
            Rule::Zext | Rule::Sext => {
                let Some(wa) = known(0) else { return false };
                if args.len() != 1 || wa == 0 || wa > w {
                    return false;
                }
                for j in 0..w {
                    if j < wa {
                        from(self, 0, j, j);
                    } else if rule == Rule::Sext {
                        from(self, 0, wa - 1, j);
                    }
                }
            }
            Rule::Shift => {
                let (Some(wa), Some(&amount)) = (known(0), args.get(1)) else {
                    return false;
                };
                if args.len() != 2 || wa != w || wa == 0 {
                    return false;
                }
                if let Some(k) = const_amount(self.ctx, amount) {
                    for j in 0..w {
                        if let Some(src) = shifted(kind, k, wa, j) {
                            from(self, 0, src, j);
                        }
                    }
                } else {
                    // Bit `j` reads the operand bits from `j` up (right shifts) or from 0 to
                    // `j` (left shift), and every bit of the amount.
                    let up = kind != OpKind::Shl;
                    self.chain(w, &[0], asl, up, r);
                    self.fan_all(asl.get(1).copied().flatten(), r);
                }
            }
            Rule::Prefix => {
                if args.is_empty() || (0..args.len()).any(|i| known(i) != Some(w)) {
                    return false;
                }
                let all: Vec<usize> = (0..args.len()).collect();
                self.chain(w, &all, asl, false, r);
            }
            Rule::OnehotMux => {
                if args.len() < 3 || (1..args.len()).any(|i| known(i) != Some(w)) {
                    return false;
                }
                for i in 1..args.len() {
                    for j in 0..w {
                        from(self, i, j, j);
                    }
                }
                self.fan_all(asl.first().copied().flatten(), r);
            }
            Rule::Tristate => {
                if args.len() != 2 || known(0) != Some(1) || known(1) != Some(w) {
                    return false;
                }
                for j in 0..w {
                    from(self, 0, 0, j);
                    from(self, 1, j, j);
                }
            }
            Rule::ArrayCreate => {
                if args.is_empty() {
                    return false;
                }
                let Some(ew) = known(0) else { return false };
                if ew == 0
                    || (0..args.len()).any(|i| known(i) != Some(ew))
                    || u64::from(ew).saturating_mul(args.len() as u64) != u64::from(w)
                {
                    return false;
                }
                for i in 0..args.len() {
                    let off = i as u32 * ew;
                    for b in 0..ew {
                        from(self, i, b, off + b);
                    }
                }
            }
            Rule::ArrayGet => {
                let (Some(wa), Some(_)) = (known(0), known(1)) else {
                    return false;
                };
                if args.len() != 2 || w == 0 || wa == 0 || !wa.is_multiple_of(w) {
                    return false;
                }
                let n = wa / w;
                for k in 0..n {
                    let off = k * w;
                    for j in 0..w {
                        from(self, 0, off + j, j);
                    }
                }
                self.fan_all(asl.get(1).copied().flatten(), r);
            }
            Rule::ArrayInject => {
                let (Some(wa), Some(_), Some(wv)) = (known(0), known(1), known(2)) else {
                    return false;
                };
                if args.len() != 3 || wa != w || wv == 0 || !w.is_multiple_of(wv) {
                    return false;
                }
                for b in 0..w {
                    from(self, 0, b, b);
                    from(self, 2, b % wv, b);
                }
                self.fan_all(asl.get(1).copied().flatten(), r);
            }
            Rule::Shiftx => {
                let (Some(wa), Some(&start)) = (known(0), args.get(1)) else {
                    return false;
                };
                if args.len() != 2 || wa == 0 || w == 0 {
                    return false;
                }
                if let Some(k) = const_amount(self.ctx, start) {
                    for j in 0..w {
                        if let Some(src) = u64::from(j)
                            .checked_add(u64::from(k))
                            .filter(|&s| s < u64::from(wa))
                            .and_then(|s| u32::try_from(s).ok())
                        {
                            from(self, 0, src, j);
                        }
                    }
                } else {
                    self.chain(wa, &[0], asl, true, r);
                    self.fan_all(asl.get(1).copied().flatten(), r);
                }
            }
            Rule::None | Rule::All | Rule::ClockGate | Rule::Inst => return false,
        }
        true
    }

    /// One hub node from every bit of `src` to every bit of `dst`, when `src` is in scope.
    fn fan_all(&mut self, src: Option<Slot>, dst: Slot) {
        let Some(s) = src else { return };
        let hub = self.node(r_owner(self, dst));
        for b in 0..s.width {
            self.edge(s.base + b, hub);
        }
        for j in 0..dst.width {
            self.edge(hub, dst.base + j);
        }
    }

    /// A chain of `w` nodes for an op whose bit `j` reads the bits `0..=j` of its operands
    /// `ins` (`up` false) or the bits `j..w` of them (`up` true): node `j` reads the operand
    /// bits `j` and the next node of the chain, and result bit `j` reads node `j` (for `j <
    /// r.width`). All the operands in `ins` have the width `w`.
    fn chain(&mut self, w: u32, ins: &[usize], asl: &[Option<Slot>], up: bool, r: Slot) {
        let owner = r_owner(self, r);
        let first = self.nodes as u32;
        for _ in 0..w {
            self.node(owner);
        }
        if !self.ok {
            return;
        }
        for j in 0..w {
            let c = first + j;
            for &i in ins {
                if let Some(Some(s)) = asl.get(i) {
                    self.edge(s.base + j, c);
                }
            }
            if up && j + 1 < w {
                self.edge(c + 1, c);
            } else if !up && j > 0 {
                self.edge(c - 1, c);
            }
            if j < r.width {
                self.edge(c, r.base + j);
            }
        }
    }

    /// An instance: one node per class of the summary of its callee.
    fn inst(&mut self, o: u32, args: &[u32], asl: &[Option<Slot>], res: &[Option<Slot>]) {
        let ctx = self.ctx;
        let callee = ctx.ir.ops_attr.get(o)[0];
        let Some(s) = self.memo.get(callee) else {
            self.ok = false;
            return;
        };
        let widths = |vs: &mut dyn Iterator<Item = u32>| -> Vec<u32> {
            vs.map(|v| {
                if v < ctx.values {
                    *ctx.ir.values_width.get(v)
                } else {
                    0
                }
            })
            .collect()
        };
        let want_in = widths(&mut args.iter().copied());
        let want_out = widths(&mut ctx.results_of(o));
        if s.in_w != want_in || s.out_w != want_out {
            self.ok = false;
            return;
        }
        let offsets = |ws: &[u32]| -> Vec<u32> {
            let mut off = Vec::with_capacity(ws.len());
            let mut at = 0u32;
            for w in ws {
                off.push(at);
                at += w;
            }
            off
        };
        let (in_off, out_off) = (offsets(&s.in_w), offsets(&s.out_w));
        let locate = |off: &[u32], slots: &[Option<Slot>], bit: u32| -> Option<u32> {
            let k = off.partition_point(|&x| x <= bit).checked_sub(1)?;
            slots[k].map(|sl| sl.base + (bit - off[k]))
        };
        for (ins, outs) in &s.classes {
            let from: Vec<u32> = ins
                .iter()
                .filter_map(|&i| locate(&in_off, asl, i))
                .collect();
            let to: Vec<u32> = outs
                .iter()
                .filter_map(|&b| locate(&out_off, res, b))
                .collect();
            if from.is_empty() || to.is_empty() {
                continue;
            }
            if let ([f], [t]) = (from.as_slice(), to.as_slice()) {
                self.edge(*f, *t);
                continue;
            }
            let hub = self.node(o);
            for f in from {
                self.edge(f, hub);
            }
            for t in to {
                self.edge(hub, t);
            }
        }
    }
}

/// The op that made the result `r` of the op being built, for the owner of extra nodes.
fn r_owner(b: &Builder<'_, '_>, r: Slot) -> u32 {
    *b.ctx.ir.values_op.get(r.value)
}

/// The bit summary of module `m`; the summaries of the modules it instantiates are in `memo`.
fn summarize(ctx: &Ctx<'_>, memo: &Memo, m: u32) -> Option<Summary> {
    let ops = &ctx.ops_by_module[m as usize];
    let library = ctx.is_library(m);
    let mut b = Builder::new(ctx, memo, false);
    let scope = b.scope(ops, library, None);
    b.ops(&scope, ops);
    if !b.ok {
        return None;
    }
    // The input bits, the output bits and their numbers.
    let mut roots = Vec::new();
    let mut in_w = Vec::new();
    for &i in &ctx.inputs[m as usize] {
        let sl = ctx.results_of(i).next().and_then(|v| scope.slot(v))?;
        in_w.push(sl.width);
        roots.extend((0..sl.width).map(|k| sl.base + k));
    }
    let mut outs: Vec<(u32, u32)> = Vec::new();
    let mut out_w = Vec::new();
    let mut at = 0u32;
    for &o in &ctx.outputs[m as usize] {
        let value = if library {
            ctx.results_of(o).next()
        } else {
            ctx.args_of(o).and_then(|a| a.first().copied())
        };
        let sl = value.and_then(|v| scope.slot(v))?;
        out_w.push(sl.width);
        outs.extend((0..sl.width).map(|k| (sl.base + k, at + k)));
        at += sl.width;
    }
    outs.sort_unstable();
    let total_out = at as usize;
    let words = total_out.div_ceil(64).max(1);
    let g = Csr::new(b.nodes, &b.edges);
    let limit = memo.limits.summary_words;
    // The classes: the output bits of an input bit as a sorted list, and the input bits that
    // have the same list. The numbers of the keys and of the classes (two to a word) are
    // counted against the limit, as the live sets are.
    let mut by_set: BTreeMap<Vec<u32>, Vec<u32>> = BTreeMap::new();
    let mut kept_entries = 0usize;
    let mut over = false;
    let ok = reach(&g, &roots, &outs, words, limit, |k, set| {
        if over || set.iter().all(|w| *w == 0) {
            return;
        }
        let mut bits = Vec::new();
        for (w, &word) in set.iter().enumerate() {
            let mut word = word;
            while word != 0 {
                bits.push(w as u32 * 64 + word.trailing_zeros());
                word &= word - 1;
            }
        }
        // The key is new, or the input bit joins a class.
        let cost = if by_set.contains_key(&bits) {
            1
        } else {
            bits.len() + 1
        };
        kept_entries += cost;
        if kept_entries.div_ceil(2) > limit {
            over = true;
            return;
        }
        by_set.entry(bits).or_default().push(k as u32);
    });
    if !ok || over {
        return None;
    }
    let classes = by_set.into_iter().map(|(bits, ins)| (ins, bits)).collect();
    Some(Summary {
        in_w,
        out_w,
        classes,
    })
}

/// Searches module `m` by bit. `on_cycle[i]` says whether value `vals[i]` lies on a cycle of
/// the word graph.
pub(super) fn refine(
    ctx: &Ctx<'_>,
    memo: &mut Memo,
    m: u32,
    vals: &[u32],
    on_cycle: &[bool],
) -> Verdict {
    // The ops of the module that make a value on a cycle.
    let kept = |v: u32| vals.binary_search(&v).is_ok_and(|i| on_cycle[i]);
    let ops: Vec<u32> = ctx.ops_by_module[m as usize]
        .iter()
        .copied()
        .filter(|&o| ctx.results_of(o).any(kept))
        .collect();
    for &o in &ops {
        if *ctx.ir.ops_kind.get(o) == OpKind::Inst {
            memo.ensure(ctx, ctx.ir.ops_attr.get(o)[0]);
        }
    }
    let mut b = Builder::new(ctx, memo, true);
    let scope = b.scope(&ops, ctx.is_library(m), Some(&kept));
    b.ops(&scope, &ops);
    if !b.ok {
        return Verdict::Unknown;
    }
    let nodes = b.nodes;
    #[cfg(test)]
    LAST_SIZE.with(|c| c.set((nodes, b.edges.len())));
    let g = Csr::new(b.nodes, &b.edges);
    let owner = b.owner.unwrap_or_default();
    let (comp, cyclic) = components(&g.offsets, &g.targets);
    match (0..nodes as u32).find(|&x| cyclic[comp[x as usize] as usize]) {
        None => Verdict::Acyclic,
        Some(start) => {
            let cycle = cycle_in(&g.offsets, &g.targets, &comp, comp[start as usize], start);
            let mut ops: Vec<u32> = cycle.iter().map(|&x| owner[x as usize]).collect();
            ops.sort_unstable();
            ops.dedup();
            Verdict::Cycle(ops)
        }
    }
}
