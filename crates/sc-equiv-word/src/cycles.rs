//! The combinational cycle rules of the format page ("Combinational cycles"), checked on the
//! Word IR here and not taken from the reader.
//!
//! A module has a cycle (`WRD0104`) when its word graph without instances has a cycle, or when
//! a cycle of the word graph through instances is also a cycle of the bit graph. The bit graph
//! has a node per bit of the values on such a cycle, and an edge from each result bit to the
//! operand bits that the per-op table of the page lists. Chains and "all bits" nodes keep the
//! edge count linear in the widths. An instance reads, per result bit, the argument bits that
//! reach it in the bit graph of the callee, or every bit of the listed inputs for a library
//! cell.
//!
//! The bounds are this reader's own and lower than the page's reference: a graph over them is
//! reported as a cycle, which the page allows.

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use sc_api::diag::Diagnostic;
use sc_word::codes::WRD0104;
use sc_word::{OpId, OpKind, StrId, ValueId, WModuleId, WordIr};

/// The most nodes of one bit graph.
const MAX_NODES: usize = 1 << 24;
/// The most edges of one bit graph.
const MAX_EDGES: usize = 1 << 26;
/// The most 64-bit words of the bit sets of one summary.
const MAX_SUMMARY_WORDS: usize = 1 << 24;

/// The input bits that reach each output bit of a module.
struct Summary {
    /// The first input bit of each input port, in port order.
    in_off: Vec<u32>,
    /// The bit sets, per output port and bit.
    outs: Vec<Vec<Vec<u64>>>,
}

fn diag(ir: &WordIr, m: WModuleId, why: &str) -> Diagnostic {
    Diagnostic::new(
        WRD0104,
        format!(
            "module {:?} has a combinational cycle: {why}",
            ir.module_name(m)
        ),
    )
}

fn bound(ir: &WordIr, m: WModuleId, what: &str) -> Diagnostic {
    diag(
        ir,
        m,
        &format!(
            "the bit graph is over the bound of this reader ({what}), so it is reported as a cycle"
        ),
    )
}

fn port_name(ir: &WordIr, op: OpId) -> &str {
    ir.str(StrId::new(ir.op_attr(op)[0]))
}

fn ports(ir: &WordIr, m: WModuleId, kind: OpKind) -> Vec<OpId> {
    ir.ops_of(m)
        .into_iter()
        .filter(|o| ir.op_kind(*o) == kind)
        .collect()
}

/// The word graph of a module: the operands of every value, by value.
struct WordGraph {
    /// The values in creation order.
    values: Vec<u32>,
    /// For each value (by position), the positions of the values it reads.
    deps: Vec<Vec<usize>>,
}

/// Builds the word graph; `with_inst` adds the edges of the instances.
fn word_graph(ir: &WordIr, m: WModuleId, with_inst: bool) -> WordGraph {
    let ops = ir.ops_of(m);
    let mut values = Vec::new();
    let mut index: BTreeMap<u32, usize> = BTreeMap::new();
    for o in &ops {
        for v in ir.op_results(*o) {
            index.insert(v, values.len());
            values.push(v);
        }
    }
    let mut deps = vec![Vec::new(); values.len()];
    for o in &ops {
        let args = ir.op_args(*o);
        let read: Vec<ValueId> = match ir.op_kind(*o) {
            OpKind::Reg | OpKind::Latch | OpKind::Input | OpKind::Const | OpKind::DontCare => {
                continue;
            }
            OpKind::Output => {
                // A library output lists its inputs; a module output has no result.
                continue;
            }
            OpKind::ClockGate => args.into_iter().take(1).collect(),
            OpKind::Inst if !with_inst => continue,
            _ => args,
        };
        for r in ir.op_results(*o) {
            let Some(&to) = index.get(&r) else { continue };
            for a in &read {
                if let Some(&from) = index.get(&a.raw()) {
                    deps[to].push(from);
                }
            }
        }
    }
    WordGraph { values, deps }
}

/// Kahn's algorithm over `deps` (an entry reads its dependencies): the order with the
/// dependencies first, or the nodes left over when there is a cycle.
fn topo(deps: &[Vec<usize>]) -> Result<Vec<usize>, Vec<usize>> {
    let n = deps.len();
    let mut remaining: Vec<usize> = deps.iter().map(Vec::len).collect();
    let mut users: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (i, d) in deps.iter().enumerate() {
        for &j in d {
            users[j].push(i);
        }
    }
    let mut order = Vec::with_capacity(n);
    let mut stack: Vec<usize> = (0..n).rev().filter(|i| remaining[*i] == 0).collect();
    while let Some(i) = stack.pop() {
        order.push(i);
        for &u in &users[i] {
            remaining[u] -= 1;
            if remaining[u] == 0 {
                stack.push(u);
            }
        }
    }
    if order.len() == n {
        Ok(order)
    } else {
        let done: BTreeSet<usize> = order.into_iter().collect();
        Err((0..n).filter(|i| !done.contains(i)).collect())
    }
}

/// The values on a cycle of the word graph: the strongly connected components with a cycle.
fn cyclic_values(g: &WordGraph, left: &[usize]) -> BTreeSet<u32> {
    // Iterative Tarjan over the nodes that Kahn left over.
    let n = g.deps.len();
    let in_left: BTreeSet<usize> = left.iter().copied().collect();
    let mut index = vec![usize::MAX; n];
    let mut low = vec![0usize; n];
    let mut on = vec![false; n];
    let mut stack: Vec<usize> = Vec::new();
    let mut next = 0usize;
    let mut out = BTreeSet::new();
    for &root in left {
        if index[root] != usize::MAX {
            continue;
        }
        let mut call: Vec<(usize, usize)> = vec![(root, 0)];
        index[root] = next;
        low[root] = next;
        next += 1;
        stack.push(root);
        on[root] = true;
        while let Some(&(v, k)) = call.last() {
            if let Some(&w) = g.deps[v].get(k) {
                if let Some(top) = call.last_mut() {
                    top.1 += 1;
                }
                if !in_left.contains(&w) {
                    continue;
                }
                if index[w] == usize::MAX {
                    index[w] = next;
                    low[w] = next;
                    next += 1;
                    stack.push(w);
                    on[w] = true;
                    call.push((w, 0));
                } else if on[w] {
                    low[v] = low[v].min(index[w]);
                }
            } else {
                call.pop();
                if low[v] == index[v] {
                    let mut comp = Vec::new();
                    while let Some(x) = stack.pop() {
                        on[x] = false;
                        comp.push(x);
                        if x == v {
                            break;
                        }
                    }
                    if comp.len() > 1 || g.deps[v].contains(&v) {
                        out.extend(comp.into_iter().map(|c| g.values[c]));
                    }
                }
                if let Some(&(p, _)) = call.last() {
                    low[p] = low[p].min(low[v]);
                }
            }
        }
    }
    out
}

/// The bit graph of a module: node `base[v] + b` is bit `b` of value `v`. An edge `(a, b)`
/// says that `a` reads `b`.
struct BitGraph {
    base: BTreeMap<u32, u32>,
    nodes: usize,
    edges: Vec<(u32, u32)>,
}

enum Fail {
    Bound(&'static str),
}

struct Builder<'a> {
    ir: &'a WordIr,
    g: BitGraph,
}

impl Builder<'_> {
    fn node(&mut self) -> Result<u32, Fail> {
        if self.g.nodes >= MAX_NODES {
            return Err(Fail::Bound("nodes"));
        }
        let n = u32::try_from(self.g.nodes).map_err(|_| Fail::Bound("nodes"))?;
        self.g.nodes += 1;
        Ok(n)
    }

    fn edge(&mut self, from: u32, to: u32) -> Result<(), Fail> {
        if self.g.edges.len() >= MAX_EDGES {
            return Err(Fail::Bound("edges"));
        }
        self.g.edges.push((from, to));
        Ok(())
    }

    /// Bit `b` of value `v`, when the value is in the graph.
    fn bit(&self, v: ValueId, b: u32) -> Option<u32> {
        let base = *self.g.base.get(&v.raw())?;
        (b < self.ir.value_width(v)).then(|| base + b)
    }

    /// A node that reads every bit of `v`.
    fn all_of(&mut self, v: ValueId) -> Result<u32, Fail> {
        let n = self.node()?;
        for b in 0..self.ir.value_width(v) {
            if let Some(t) = self.bit(v, b) {
                self.edge(n, t)?;
            }
        }
        Ok(n)
    }

    /// Chain nodes `c_j` that read bits `0..=j` (prefix) or `j..W` (suffix) of `v`.
    fn chain(&mut self, v: ValueId, prefix: bool) -> Result<Vec<u32>, Fail> {
        let w = self.ir.value_width(v);
        let mut nodes = Vec::new();
        for _ in 0..w {
            nodes.push(self.node()?);
        }
        for j in 0..w {
            let c = nodes[j as usize];
            if let Some(t) = self.bit(v, j) {
                self.edge(c, t)?;
            }
            if prefix && j > 0 {
                self.edge(c, nodes[j as usize - 1])?;
            }
            if !prefix && j + 1 < w {
                self.edge(c, nodes[j as usize + 1])?;
            }
        }
        Ok(nodes)
    }

    fn result_bits(&self, r: u32) -> Option<(u32, u32)> {
        let base = *self.g.base.get(&r)?;
        Some((base, self.ir.value_width(ValueId::new(r))))
    }
}

/// The unsigned value of a constant, saturated at `u64::MAX`.
fn const_sat(ir: &WordIr, v: ValueId) -> Option<u64> {
    let op = ir.value_op(v);
    if ir.op_kind(op) != OpKind::Const {
        return None;
    }
    let bits = ir.const_bits(op);
    let mut value = 0u64;
    for (i, w) in bits.words().iter().enumerate() {
        if i < 2 {
            value |= u64::from(*w) << (32 * i);
        } else if *w != 0 {
            return Some(u64::MAX);
        }
    }
    Some(value)
}

/// Adds the edges of one op.
#[allow(clippy::too_many_lines, reason = "one arm per rule of the page")]
fn op_edges(
    b: &mut Builder<'_>,
    m: WModuleId,
    op: OpId,
    summary_of: &mut dyn FnMut(WModuleId) -> Result<Rc<Summary>, Fail>,
) -> Result<(), Fail> {
    let ir = b.ir;
    let kind = ir.op_kind(op);
    let args = ir.op_args(op);
    let results: Vec<u32> = ir.op_results(op).collect();
    let width = |v: ValueId| ir.value_width(v);
    // The rules that need equal widths fall back to `all` when the widths break them.
    let r0 = results.first().copied();
    let rw = r0.map_or(0, |r| width(ValueId::new(r)));
    let equal = args.iter().all(|a| width(*a) == rw);
    let mut all_rule = false;
    match kind {
        OpKind::Input
        | OpKind::Output
        | OpKind::Const
        | OpKind::DontCare
        | OpKind::Reg
        | OpKind::Latch => {}
        OpKind::ClockGate => {
            if let (Some((base, _)), Some(t)) = (
                r0.and_then(|r| b.result_bits(r)),
                args.first().and_then(|c| b.bit(*c, 0)),
            ) {
                b.edge(base, t)?;
            }
        }
        OpKind::And | OpKind::Or | OpKind::Xor | OpKind::Not if equal => {
            if let Some((base, w)) = r0.and_then(|r| b.result_bits(r)) {
                for j in 0..w {
                    for a in &args {
                        if let Some(t) = b.bit(*a, j) {
                            b.edge(base + j, t)?;
                        }
                    }
                }
            }
        }
        OpKind::Add | OpKind::Sub | OpKind::Mul | OpKind::Neg if equal => {
            if let Some((base, w)) = r0.and_then(|r| b.result_bits(r)) {
                for a in &args {
                    let chain = b.chain(*a, true)?;
                    for j in 0..w {
                        b.edge(base + j, chain[j as usize])?;
                    }
                }
            }
        }
        OpKind::Shl | OpKind::ShrU | OpKind::ShrS
            if args.len() == 2 && width(args[0]) == rw && width(args[1]) == rw =>
        {
            if let Some((base, w)) = r0.and_then(|r| b.result_bits(r)) {
                if let Some(k) = const_sat(ir, args[1]) {
                    for j in 0..w {
                        let at = match kind {
                            OpKind::Shl => u64::from(j).checked_sub(k),
                            OpKind::ShrU => {
                                let t = u64::from(j).saturating_add(k);
                                (t < u64::from(w)).then_some(t)
                            }
                            _ => Some(u64::from(j).saturating_add(k).min(u64::from(w) - 1)),
                        };
                        if let Some(t) = at
                            .and_then(|t| u32::try_from(t).ok())
                            .and_then(|t| b.bit(args[0], t))
                        {
                            b.edge(base + j, t)?;
                        }
                    }
                } else {
                    let amount = b.all_of(args[1])?;
                    let chain = b.chain(args[0], kind == OpKind::Shl)?;
                    for j in 0..w {
                        b.edge(base + j, amount)?;
                        b.edge(base + j, chain[j as usize])?;
                    }
                }
            }
        }
        OpKind::Slice => {
            if let (Some((base, w)), Some(a)) = (r0.and_then(|r| b.result_bits(r)), args.first()) {
                let lo = ir.op_attr(op)[0];
                for j in 0..w {
                    if let Some(t) = b.bit(*a, lo.saturating_add(j)) {
                        b.edge(base + j, t)?;
                    }
                }
            }
        }
        OpKind::Concat => {
            if let Some((base, _)) = r0.and_then(|r| b.result_bits(r)) {
                let mut high = rw;
                for a in &args {
                    let wa = width(*a);
                    high = high.saturating_sub(wa);
                    for k in 0..wa {
                        if let Some(t) = b.bit(*a, k) {
                            b.edge(base + high + k, t)?;
                        }
                    }
                }
            }
        }
        OpKind::Replicate => {
            if let (Some((base, w)), Some(a)) = (r0.and_then(|r| b.result_bits(r)), args.first()) {
                let wa = width(*a).max(1);
                for j in 0..w {
                    if let Some(t) = b.bit(*a, j % wa) {
                        b.edge(base + j, t)?;
                    }
                }
            }
        }
        OpKind::Zext | OpKind::Sext => {
            if let (Some((base, w)), Some(a)) = (r0.and_then(|r| b.result_bits(r)), args.first()) {
                let wa = width(*a);
                for j in 0..w {
                    let at = if j < wa {
                        Some(j)
                    } else if kind == OpKind::Sext {
                        wa.checked_sub(1)
                    } else {
                        None
                    };
                    if let Some(t) = at.and_then(|t| b.bit(*a, t)) {
                        b.edge(base + j, t)?;
                    }
                }
            }
        }
        OpKind::Mux if args.len() == 3 && width(args[1]) == rw && width(args[2]) == rw => {
            if let Some((base, w)) = r0.and_then(|r| b.result_bits(r)) {
                for j in 0..w {
                    for t in [b.bit(args[0], 0), b.bit(args[1], j), b.bit(args[2], j)]
                        .into_iter()
                        .flatten()
                    {
                        b.edge(base + j, t)?;
                    }
                }
            }
        }
        OpKind::OnehotMux if args.len() >= 2 && args[1..].iter().all(|a| width(*a) == rw) => {
            if let Some((base, w)) = r0.and_then(|r| b.result_bits(r)) {
                let sel = b.all_of(args[0])?;
                for j in 0..w {
                    b.edge(base + j, sel)?;
                    for a in &args[1..] {
                        if let Some(t) = b.bit(*a, j) {
                            b.edge(base + j, t)?;
                        }
                    }
                }
            }
        }
        OpKind::Tristate if args.len() == 2 && width(args[1]) == rw => {
            if let Some((base, w)) = r0.and_then(|r| b.result_bits(r)) {
                for j in 0..w {
                    for t in [b.bit(args[0], 0), b.bit(args[1], j)].into_iter().flatten() {
                        b.edge(base + j, t)?;
                    }
                }
            }
        }
        OpKind::Inst => {
            let callee = WModuleId::new(ir.op_attr(op)[0]);
            let summary = summary_of(callee)?;
            for (p, r) in results.iter().enumerate() {
                let Some((base, w)) = b.result_bits(*r) else {
                    continue;
                };
                for j in 0..w {
                    let Some(set) = summary.outs.get(p).and_then(|o| o.get(j as usize)) else {
                        continue;
                    };
                    for (word, bits) in set.iter().enumerate() {
                        let mut bits = *bits;
                        while bits != 0 {
                            let low = bits.trailing_zeros();
                            bits &= bits - 1;
                            let idx = u32::try_from(word * 64).unwrap_or(u32::MAX) + low;
                            let port = summary.in_off.partition_point(|o| *o <= idx) - 1;
                            let Some(a) = args.get(port) else { continue };
                            if let Some(t) = b.bit(*a, idx - summary.in_off[port]) {
                                b.edge(base + j, t)?;
                            }
                        }
                    }
                }
            }
        }
        _ => all_rule = true,
    }
    let _ = m;
    if all_rule || !equal_ok(kind, equal) {
        // The widths break the rule of the row, or the op reads every bit.
        let mut readers = Vec::new();
        for a in &args {
            readers.push(b.all_of(*a)?);
        }
        for r in &results {
            if let Some((base, w)) = b.result_bits(*r) {
                for j in 0..w {
                    for n in &readers {
                        b.edge(base + j, *n)?;
                    }
                }
            }
        }
    }
    Ok(())
}

/// Whether an op of a rule that needs equal widths had them; the other kinds always pass.
fn equal_ok(kind: OpKind, equal: bool) -> bool {
    !matches!(
        kind,
        OpKind::And
            | OpKind::Or
            | OpKind::Xor
            | OpKind::Not
            | OpKind::Add
            | OpKind::Sub
            | OpKind::Mul
            | OpKind::Neg
    ) || equal
}

/// Builds the bit graph of `m` over the values `only` (all values when `None`).
fn build(
    ir: &WordIr,
    m: WModuleId,
    only: Option<&BTreeSet<u32>>,
    summary_of: &mut dyn FnMut(WModuleId) -> Result<Rc<Summary>, Fail>,
) -> Result<BitGraph, Fail> {
    let ops = ir.ops_of(m);
    let mut base = BTreeMap::new();
    let mut total = 0usize;
    for o in &ops {
        for v in ir.op_results(*o) {
            if only.is_some_and(|s| !s.contains(&v)) {
                continue;
            }
            base.insert(v, u32::try_from(total).map_err(|_| Fail::Bound("nodes"))?);
            total += ir.value_width(ValueId::new(v)) as usize;
            if total > MAX_NODES {
                return Err(Fail::Bound("nodes"));
            }
        }
    }
    let mut b = Builder {
        ir,
        g: BitGraph {
            base,
            nodes: total,
            edges: Vec::new(),
        },
    };
    for o in &ops {
        // An op whose results are all outside the graph adds nothing.
        if ir.op_results(*o).all(|r| !b.g.base.contains_key(&r)) {
            continue;
        }
        op_edges(&mut b, m, *o, summary_of)?;
    }
    Ok(b.g)
}

/// Kahn's algorithm on a bit graph: the order with the dependencies first, or one node that is
/// left over.
fn bit_topo(g: &BitGraph) -> Result<Vec<u32>, u32> {
    let n = g.nodes;
    let mut remaining = vec![0u32; n];
    let mut count = vec![0u32; n + 1];
    for &(a, t) in &g.edges {
        remaining[a as usize] += 1;
        count[t as usize + 1] += 1;
    }
    for i in 0..n {
        count[i + 1] += count[i];
    }
    let mut fill = count.clone();
    let mut users = vec![0u32; g.edges.len()];
    for &(a, t) in &g.edges {
        let at = &mut fill[t as usize];
        users[*at as usize] = a;
        *at += 1;
    }
    let mut order = Vec::with_capacity(n);
    let mut stack: Vec<u32> = (0..n)
        .rev()
        .filter(|i| remaining[*i] == 0)
        .map(|i| u32::try_from(i).unwrap_or(u32::MAX))
        .collect();
    while let Some(i) = stack.pop() {
        order.push(i);
        let (lo, hi) = (count[i as usize] as usize, count[i as usize + 1] as usize);
        for &u in &users[lo..hi] {
            remaining[u as usize] -= 1;
            if remaining[u as usize] == 0 {
                stack.push(u);
            }
        }
    }
    if order.len() == n {
        Ok(order)
    } else {
        let left = (0..n).find(|i| remaining[*i] != 0).unwrap_or(0);
        Err(u32::try_from(left).unwrap_or(u32::MAX))
    }
}

/// The value that holds bit node `node`, for a message.
fn value_of(g: &BitGraph, node: u32) -> Option<u32> {
    g.base
        .iter()
        .filter(|(_, b)| **b <= node)
        .max_by_key(|(_, b)| **b)
        .map(|(v, _)| *v)
}

struct Checker<'a> {
    ir: &'a WordIr,
    memo: BTreeMap<WModuleId, Result<Rc<Summary>, &'static str>>,
}

impl Checker<'_> {
    fn summary(&mut self, c: WModuleId) -> Result<Rc<Summary>, Fail> {
        if let Some(r) = self.memo.get(&c) {
            return r.clone().map_err(Fail::Bound);
        }
        let r = self.compute_summary(c);
        self.memo.insert(c, r.clone());
        r.map_err(Fail::Bound)
    }

    fn compute_summary(&mut self, module: WModuleId) -> Result<Rc<Summary>, &'static str> {
        let ir = self.ir;
        let mut in_off = Vec::new();
        let mut total_in = 0u32;
        let mut in_val: BTreeMap<u32, u32> = BTreeMap::new();
        for input in ports(ir, module, OpKind::Input) {
            let Some(v) = ir.op_results(input).next() else {
                continue;
            };
            in_off.push(total_in);
            in_val.insert(v, total_in);
            total_in = total_in.saturating_add(ir.value_width(ValueId::new(v)));
        }
        let words = (total_in as usize).div_ceil(64).max(1);
        let outputs = ports(ir, module, OpKind::Output);
        let mut outs = Vec::new();
        let mut used = 0usize;
        if ir.is_library(module) {
            for o in &outputs {
                let width = ir
                    .op_results(*o)
                    .next()
                    .map_or(0, |r| ir.value_width(ValueId::new(r)));
                used = used.saturating_add(width as usize * words);
                if used > MAX_SUMMARY_WORDS {
                    return Err("summary words");
                }
                let mut set = vec![0u64; words];
                for dep in ir.op_args(*o) {
                    if let Some(off) = in_val.get(&dep.raw()) {
                        for k in 0..ir.value_width(dep) {
                            let at = (off + k) as usize;
                            set[at / 64] |= 1 << (at % 64);
                        }
                    }
                }
                outs.push(vec![set; width as usize]);
            }
            return Ok(Rc::new(Summary { in_off, outs }));
        }
        let graph = {
            let mut f = |callee: WModuleId| self.summary(callee);
            build(ir, module, None, &mut f).map_err(|Fail::Bound(w)| w)?
        };
        let order = bit_topo(&graph).map_err(|_| "cycle in a callee")?;
        let cells = graph
            .nodes
            .checked_mul(words)
            .filter(|c| *c <= MAX_SUMMARY_WORDS)
            .ok_or("summary words")?;
        let mut reach = vec![0u64; cells];
        for (v, off) in &in_val {
            let Some(base) = graph.base.get(v) else {
                continue;
            };
            for k in 0..ir.value_width(ValueId::new(*v)) {
                let node = (base + k) as usize;
                let bit = (off + k) as usize;
                reach[node * words + bit / 64] |= 1 << (bit % 64);
            }
        }
        let mut reads: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
        for &(a, t) in &graph.edges {
            reads.entry(a).or_default().push(t);
        }
        for node in order {
            let at = node as usize * words;
            for dep in reads.get(&node).map_or(&[][..], Vec::as_slice) {
                for k in 0..words {
                    let w = reach[*dep as usize * words + k];
                    reach[at + k] |= w;
                }
            }
        }
        for o in &outputs {
            let Some(value) = ir.op_args(*o).first().copied() else {
                outs.push(Vec::new());
                continue;
            };
            let width = ir.value_width(value) as usize;
            used = used.saturating_add(width * words);
            if used > MAX_SUMMARY_WORDS {
                return Err("summary words");
            }
            let base = graph.base.get(&value.raw()).copied();
            let sets = (0..width)
                .map(|j| match base {
                    Some(b) => {
                        let node = b as usize + j;
                        reach[node * words..(node + 1) * words].to_vec()
                    }
                    None => vec![0u64; words],
                })
                .collect();
            outs.push(sets);
        }
        Ok(Rc::new(Summary { in_off, outs }))
    }

    fn check(&mut self, m: WModuleId) -> Result<(), Diagnostic> {
        let ir = self.ir;
        if ir.is_library(m) {
            return Ok(());
        }
        let plain = word_graph(ir, m, false);
        if let Err(left) = topo(&plain.deps) {
            let v = plain.values[left[0]];
            return Err(diag(
                ir,
                m,
                &format!(
                    "the word graph without instances has a cycle through {}",
                    ValueId::new(v)
                ),
            ));
        }
        let full = word_graph(ir, m, true);
        let Err(left) = topo(&full.deps) else {
            return Ok(());
        };
        let on_cycle = cyclic_values(&full, &left);
        let g = {
            let mut f = |callee: WModuleId| self.summary(callee);
            build(ir, m, Some(&on_cycle), &mut f).map_err(|Fail::Bound(w)| bound(ir, m, w))?
        };
        match bit_topo(&g) {
            Ok(_) => Ok(()),
            Err(node) => {
                let v =
                    value_of(&g, node).map_or_else(String::new, |v| ValueId::new(v).to_string());
                Err(diag(ir, m, &format!("a bit of {v} depends on itself")))
            }
        }
    }
}

/// Checks the modules of `order`, which lists callees before their callers, for combinational
/// cycles by the rules of the page.
///
/// # Errors
///
/// `WRD0104` for each module with a cycle.
pub(crate) fn check(ir: &WordIr, order: &[WModuleId]) -> Vec<Diagnostic> {
    let mut c = Checker {
        ir,
        memo: BTreeMap::new(),
    };
    let _ = port_name;
    order.iter().filter_map(|m| c.check(*m).err()).collect()
}
