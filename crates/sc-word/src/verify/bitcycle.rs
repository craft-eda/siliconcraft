//! The cycle search by bit, for a module whose word graph has a cycle.
//!
//! The word graph of `cycle.rs` has one node per value and merges the bits of a vector: a
//! struct port that carries two fields is one value, so an instance that maps field `a` to
//! field `b` looks like a path from the whole input to the whole output. A cycle of that
//! graph is a combinational cycle only if some bit depends on itself. This search decides it.
//!
//! Only the values on a cycle of the word graph are looked at, because a cycle of bits lies
//! on a cycle of words. Each such value gets one node per bit. A bitwise op, a slice, a
//! concatenation, a replication, an extension and a shift by a constant connect the bits
//! that they select. Any other op (arithmetic, comparison, reduction, select by a one-hot
//! value, tri-state) joins all bits of its operands to all bits of its results through one
//! extra node, so the graph stays linear in the bits. An instance is replaced by the
//! bit graph of its callee, nested instances included, joined to the operands and results
//! of the instance. The cost is the bits of the values on the cycles plus the bits of the
//! callees below the instances on them, and each callee is copied once per instance. A graph
//! above [`MAX_NODES`] nodes is not searched and the word cycle is reported.
//!
//! The graph is reduced to strongly connected components (Tarjan, "Depth-First Search and
//! Linear Graph Algorithms", SIAM J. Comput. 1(2), 1972) with an explicit stack. A component
//! that lies wholly inside a callee is a cycle of the callee and is reported there.

#![allow(
    clippy::cast_possible_truncation,
    reason = "node ids are below MAX_NODES (2^27), checked when a node is made"
)]
#![allow(
    clippy::many_single_char_names,
    clippy::too_many_lines,
    reason = "a value `v`, a bit `j`, operands `a`, `s`, `r`; one arm per kind of op"
)]

use super::Ctx;
use crate::op::OpKind;

/// The most nodes of the bit graph (2^27, proposed); above it the word cycle stands.
pub const MAX_NODES: usize = 1 << 27;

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

/// The strongly connected components of a graph in compressed form: the component of each
/// node and whether it is a cycle (two or more nodes, or one node with an edge to itself).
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

/// A value of a scope: its id, the node of its first bit and its width.
#[derive(Clone, Copy)]
struct Slot {
    value: u32,
    base: u32,
    width: u32,
}

/// The values of one module (or the chosen ones of it) with their nodes, sorted by value.
struct Scope {
    module: u32,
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

/// An instance whose callee is to be copied into the graph.
struct Task {
    callee: u32,
    /// The nodes (first bit, width) of the operands and results of the instance, `None` for a
    /// value that is not in the graph.
    args: Vec<Option<(u32, u32)>>,
    res: Vec<Option<(u32, u32)>>,
    depth: u32,
}

struct Builder<'a, 'b> {
    ctx: &'a Ctx<'b>,
    nodes: usize,
    edges: Vec<(u32, u32)>,
    /// The op of each node of the top module, filled while the top module is built.
    owner: Vec<u32>,
    top: bool,
    tasks: Vec<Task>,
    ok: bool,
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
    if (start + 1..start + count).any(|i| *ctx.ir.consts_words.get(i) != 0) {
        return None;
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

impl Builder<'_, '_> {
    fn node(&mut self, owner: u32) -> u32 {
        let id = self.nodes;
        if id >= MAX_NODES {
            self.ok = false;
            return 0;
        }
        self.nodes += 1;
        if self.top {
            self.owner.push(owner);
        }
        id as u32
    }

    /// The slots of the result values of the ops, in one run of nodes per value.
    fn scope(&mut self, module: u32, ops: &[u32]) -> Scope {
        let mut slots = Vec::new();
        for &o in ops {
            for v in self.ctx.results_of(o) {
                let width = *self.ctx.ir.values_width.get(v);
                let base = self.nodes as u32;
                if self.nodes + width as usize > MAX_NODES {
                    self.ok = false;
                    return Scope { module, slots };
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
        Scope { module, slots }
    }

    fn edge(&mut self, from: u32, to: u32) {
        if self.edges.len() >= MAX_NODES * 2 {
            self.ok = false;
            return;
        }
        self.edges.push((from, to));
    }

    /// The edges of the ops of a scope.
    fn ops(&mut self, scope: &Scope, ops: &[u32], depth: u32) {
        for &o in ops {
            if !self.ok {
                return;
            }
            self.op(scope, o, depth);
        }
    }

    #[allow(clippy::too_many_lines, reason = "one arm per kind of op")]
    fn op(&mut self, scope: &Scope, o: u32, depth: u32) {
        let ctx = self.ctx;
        let kind = *ctx.ir.ops_kind.get(o);
        let Some(args) = ctx.args_of(o) else {
            return;
        };
        let res: Vec<Option<Slot>> = ctx.results_of(o).map(|v| scope.slot(v)).collect();
        if kind == OpKind::Inst {
            let callee = ctx.ir.ops_attr.get(o)[0];
            let to_pair = |s: Option<Slot>| s.map(|s| (s.base, s.width));
            self.tasks.push(Task {
                callee,
                args: args.iter().map(|a| to_pair(scope.slot(*a))).collect(),
                res: res.iter().copied().map(to_pair).collect(),
                depth: depth + 1,
            });
            return;
        }
        if res.iter().all(Option::is_none) {
            return;
        }
        let asl: Vec<Option<Slot>> = args.iter().map(|a| scope.slot(*a)).collect();
        let one = res.len() == 1;
        let r = res.first().copied().flatten();
        let mut precise = false;
        if let (true, Some(r)) = (one, r) {
            precise = self.precise(kind, o, &args, &asl, r);
        }
        match kind {
            OpKind::Input | OpKind::Const | OpKind::DontCare | OpKind::Reg | OpKind::Latch => {}
            OpKind::Output if !ctx.is_library(scope.module) => {}
            _ if precise => {}
            _ => {
                // One node joins every operand bit to every result bit.
                let hub = self.node(o);
                let keep_args: &[Option<Slot>] = if kind == OpKind::ClockGate {
                    &asl[..asl.len().min(1)]
                } else {
                    &asl
                };
                for s in keep_args.iter().flatten() {
                    for b in 0..s.width {
                        self.edge(s.base + b, hub);
                    }
                }
                for s in res.iter().flatten() {
                    for b in 0..s.width {
                        self.edge(hub, s.base + b);
                    }
                }
            }
        }
    }

    /// A chain of `w` nodes for an op whose bit `j` reads bits `0..=j` of its operands
    /// (`up` false) or bits `j..w` (`up` true): node `j` reads the operand bits `j` and the
    /// next node of the chain, and result bit `j` reads node `j`. Linear in `w`.
    fn chain(
        &mut self,
        o: u32,
        w: u32,
        ins: &[(usize, &[Option<Slot>])],
        up: bool,
        r: Slot,
    ) -> bool {
        let first = self.nodes as u32;
        for _ in 0..w {
            self.node(o);
        }
        if !self.ok {
            return false;
        }
        for j in 0..w {
            let c = first + j;
            for (i, asl) in ins {
                if let Some(Some(s)) = asl.get(*i) {
                    if s.width != w {
                        return false;
                    }
                    self.edge(s.base + j, c);
                }
            }
            if up && j + 1 < w {
                self.edge(c + 1, c);
            } else if !up && j > 0 {
                self.edge(c - 1, c);
            }
            self.edge(c, r.base + j);
        }
        true
    }

    /// Adds the bit edges of an op whose bits are selected from its operands. Returns whether
    /// the op is one of those and its widths fit; otherwise nothing is added.
    fn precise(
        &mut self,
        kind: OpKind,
        o: u32,
        args: &[u32],
        asl: &[Option<Slot>],
        r: Slot,
    ) -> bool {
        let w = r.width;
        let arg_w = |i: usize| asl.get(i).copied().flatten().map(|s| s.width);
        // Whether every operand is in the graph or can be skipped: an operand that is not on
        // a word cycle has no edge to add.
        let from = |me: &mut Self, i: usize, ab: u32, j: u32| {
            if let Some(Some(s)) = asl.get(i) {
                me.edge(s.base + ab, r.base + j);
            }
        };
        let known = |i: usize| -> Option<u32> {
            // The width of operand `i` even when it is not in the graph.
            arg_w(i).or_else(|| {
                let v = *args.get(i)?;
                (v < self.ctx.values).then(|| *self.ctx.ir.values_width.get(v))
            })
        };
        match kind {
            OpKind::And | OpKind::Or | OpKind::Xor | OpKind::Not => {
                if args.is_empty() || (0..args.len()).any(|i| known(i) != Some(w)) {
                    return false;
                }
                for i in 0..args.len() {
                    for j in 0..w {
                        from(self, i, j, j);
                    }
                }
            }
            OpKind::Mux => {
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
            OpKind::Slice => {
                let low = self.ctx.ir.ops_attr.get(o)[0];
                let Some(wa) = known(0) else { return false };
                if args.len() != 1 || u64::from(low) + u64::from(w) > u64::from(wa) {
                    return false;
                }
                for j in 0..w {
                    from(self, 0, low + j, j);
                }
            }
            OpKind::Concat => {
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
            OpKind::Replicate => {
                let Some(wa) = known(0) else { return false };
                if args.len() != 1 || wa == 0 {
                    return false;
                }
                for j in 0..w {
                    from(self, 0, j % wa, j);
                }
            }
            OpKind::Zext | OpKind::Sext => {
                let Some(wa) = known(0) else { return false };
                if args.len() != 1 || wa == 0 || wa > w {
                    return false;
                }
                for j in 0..w {
                    if j < wa {
                        from(self, 0, j, j);
                    } else if kind == OpKind::Sext {
                        from(self, 0, wa - 1, j);
                    }
                }
            }
            OpKind::Shl | OpKind::ShrU | OpKind::ShrS => {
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
                    // An amount that is not known: bit `j` reads the operand bits from `j`
                    // up (right shifts) or down (left shift), and the amount reads all.
                    let up = kind != OpKind::Shl;
                    let chain = self.chain(o, w, &[(0, asl)], up, r);
                    if !chain {
                        return false;
                    }
                    if let Some(Some(s)) = asl.get(1) {
                        let hub = self.node(o);
                        for b in 0..s.width {
                            self.edge(s.base + b, hub);
                        }
                        for j in 0..w {
                            self.edge(hub, r.base + j);
                        }
                    }
                }
            }
            OpKind::Add | OpKind::Sub | OpKind::Mul | OpKind::Neg => {
                // Bit `j` of the result reads the operand bits up to `j`.
                if args.is_empty() || (0..args.len()).any(|i| known(i) != Some(w)) {
                    return false;
                }
                let all: Vec<(usize, &[Option<Slot>])> =
                    (0..args.len()).map(|i| (i, asl)).collect();
                if !self.chain(o, w, &all, false, r) {
                    return false;
                }
            }
            OpKind::OnehotMux => {
                if args.len() < 3 || (1..args.len()).any(|i| known(i) != Some(w)) {
                    return false;
                }
                for i in 1..args.len() {
                    for j in 0..w {
                        from(self, i, j, j);
                    }
                }
                if let Some(Some(s)) = asl.first() {
                    let hub = self.node(o);
                    for b in 0..s.width {
                        self.edge(s.base + b, hub);
                    }
                    for j in 0..w {
                        self.edge(hub, r.base + j);
                    }
                }
            }
            OpKind::Tristate => {
                if args.len() != 2 || known(0) != Some(1) || known(1) != Some(w) {
                    return false;
                }
                for j in 0..w {
                    from(self, 0, 0, j);
                    from(self, 1, j, j);
                }
            }
            _ => return false,
        }
        true
    }

    /// Copies the callee of a task into the graph.
    fn copy_callee(&mut self, t: &Task) {
        let ctx = self.ctx;
        let c = t.callee;
        if !ctx.module_alive(c) || t.depth > ctx.mods {
            self.ok = false;
            return;
        }
        let ops = &ctx.ops_by_module[c as usize];
        let scope = self.scope(c, ops);
        if !self.ok {
            return;
        }
        let (ins, outs) = (&ctx.inputs[c as usize], &ctx.outputs[c as usize]);
        if ins.len() != t.args.len() || outs.len() != t.res.len() {
            self.ok = false;
            return;
        }
        // The operands feed the input ports bit by bit.
        for (i, a) in ins.iter().zip(&t.args) {
            let Some((abase, aw)) = *a else { continue };
            let Some(p) = ctx.results_of(*i).next().and_then(|v| scope.slot(v)) else {
                self.ok = false;
                return;
            };
            if p.width != aw {
                self.ok = false;
                return;
            }
            for b in 0..aw {
                self.edge(abase + b, p.base + b);
            }
        }
        // The output ports feed the results bit by bit. The value of an output is its
        // driver, or its own result in a library module.
        for (o, r) in outs.iter().zip(&t.res) {
            let Some((rbase, rw)) = *r else { continue };
            let value = if ctx.is_library(c) {
                ctx.results_of(*o).next()
            } else {
                ctx.args_of(*o).and_then(|a| a.first().copied())
            };
            let Some(p) = value.and_then(|v| scope.slot(v)) else {
                self.ok = false;
                return;
            };
            if p.width != rw {
                self.ok = false;
                return;
            }
            for b in 0..rw {
                self.edge(p.base + b, rbase + b);
            }
        }
        self.ops(&scope, ops, t.depth);
    }
}

/// Searches module `m` by bit. `on_cycle[i]` says whether value `vals[i]` lies on a cycle of
/// the word graph.
pub(super) fn refine(ctx: &Ctx<'_>, m: u32, vals: &[u32], on_cycle: &[bool]) -> Verdict {
    let mut b = Builder {
        ctx,
        nodes: 0,
        edges: Vec::new(),
        owner: Vec::new(),
        top: true,
        tasks: Vec::new(),
        ok: true,
    };
    // The ops of the module that make a value on a cycle.
    let kept = |v: u32| vals.binary_search(&v).is_ok_and(|i| on_cycle[i]);
    let ops: Vec<u32> = ctx.ops_by_module[m as usize]
        .iter()
        .copied()
        .filter(|&o| ctx.results_of(o).any(kept))
        .collect();
    // Values on a cycle only; the others cannot lie on a cycle of bits.
    let mut slots = Vec::new();
    for &o in &ops {
        for v in ctx.results_of(o).filter(|v| kept(*v)) {
            let width = *ctx.ir.values_width.get(v);
            let base = b.nodes as u32;
            if b.nodes + width as usize > MAX_NODES {
                return Verdict::Unknown;
            }
            for _ in 0..width {
                b.node(o);
            }
            slots.push(Slot {
                value: v,
                base,
                width,
            });
        }
    }
    slots.sort_by_key(|s| s.value);
    let scope = Scope { module: m, slots };
    b.ops(&scope, &ops, 0);
    b.top = false;
    let top_end = b.nodes as u32;
    let mut done = 0;
    while done < b.tasks.len() && b.ok {
        let t = std::mem::replace(
            &mut b.tasks[done],
            Task {
                callee: 0,
                args: Vec::new(),
                res: Vec::new(),
                depth: 0,
            },
        );
        done += 1;
        b.copy_callee(&t);
        // The tasks of the callee are appended and handled in turn.
    }
    if !b.ok {
        return Verdict::Unknown;
    }
    let n = b.nodes;
    let mut offsets = vec![0usize; n + 1];
    for &(f, _) in &b.edges {
        offsets[f as usize + 1] += 1;
    }
    for i in 0..n {
        offsets[i + 1] += offsets[i];
    }
    let mut targets = vec![0u32; b.edges.len()];
    let mut fill = offsets.clone();
    for &(f, t) in &b.edges {
        targets[fill[f as usize]] = t;
        fill[f as usize] += 1;
    }
    drop(fill);
    let (comp, cyclic) = components(&offsets, &targets);
    // A component that holds a node of the module itself; one wholly inside a callee is the
    // callee's own cycle.
    let Some(start) = (0..top_end).find(|&x| cyclic[comp[x as usize] as usize]) else {
        return Verdict::Acyclic;
    };
    let c = comp[start as usize];
    let cycle = cycle_in(&offsets, &targets, &comp, c, start);
    let mut ops: Vec<u32> = cycle
        .iter()
        .filter(|&&x| x < top_end)
        .map(|&x| b.owner[x as usize])
        .collect();
    if ops.is_empty() {
        ops = (0..top_end)
            .filter(|&x| comp[x as usize] == c)
            .map(|x| b.owner[x as usize])
            .collect();
    }
    ops.sort_unstable();
    ops.dedup();
    Verdict::Cycle(ops)
}
