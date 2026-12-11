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
//! The bounds follow the page: 2^27 nodes and 2^26 words of summary (the live bit sets of a
//! callee and its lists of classes, two numbers to a word). The page sets no bound on edges;
//! this reader stops at 2^27 and reports a cycle, which the page allows.

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use sc_api::diag::Diagnostic;
use sc_word::codes::WRD0104;
use sc_word::{OpId, OpKind, ValueId, WModuleId, WordIr};

/// The limits of one check. A graph over a limit is reported as a cycle.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Bounds {
    /// The most nodes of one bit graph.
    pub nodes: usize,
    /// The most edges of one bit graph.
    pub edges: usize,
    /// The most words of the live bit sets and class lists of one summary.
    pub words: usize,
}

/// The bounds of the page (and of the edges, this reader's own).
pub(crate) const BOUNDS: Bounds = Bounds {
    nodes: 1 << 27,
    edges: 1 << 27,
    words: 1 << 26,
};

/// A bound that a graph went over; the text names it.
#[derive(Clone, Copy, Debug)]
struct Over(&'static str);

/// What the input bits of a module reach: the input bits that reach the same output bits form
/// a class.
struct Summary {
    /// The first input bit of each input port, in port order.
    in_off: Vec<u32>,
    /// The first output bit of each output port, in port order.
    out_off: Vec<u32>,
    /// The classes, ordered by their first member. Input bits that reach no output are in none.
    classes: Vec<Class>,
}

struct Class {
    /// The input bits (numbered over all input ports) of the class, ascending.
    members: Vec<u32>,
    /// The output bits (numbered over all output ports) that these input bits reach, ascending.
    outs: Vec<u32>,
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
            OpKind::Reg | OpKind::Latch | OpKind::Input | OpKind::Const | OpKind::Undef => {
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

struct Builder<'a> {
    ir: &'a WordIr,
    bounds: Bounds,
    g: BitGraph,
}

impl Builder<'_> {
    fn node(&mut self) -> Result<u32, Over> {
        if self.g.nodes >= self.bounds.nodes {
            return Err(Over("nodes"));
        }
        let n = u32::try_from(self.g.nodes).map_err(|_| Over("nodes"))?;
        self.g.nodes += 1;
        Ok(n)
    }

    fn edge(&mut self, from: u32, to: u32) -> Result<(), Over> {
        if self.g.edges.len() >= self.bounds.edges {
            return Err(Over("edges"));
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
    fn all_of(&mut self, v: ValueId) -> Result<u32, Over> {
        let n = self.node()?;
        for b in 0..self.ir.value_width(v) {
            if let Some(t) = self.bit(v, b) {
                self.edge(n, t)?;
            }
        }
        Ok(n)
    }

    /// Chain nodes `c_j` that read bits `0..=j` (prefix) or `j..W` (suffix) of `v`.
    fn chain(&mut self, v: ValueId, prefix: bool) -> Result<Vec<u32>, Over> {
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
    op: OpId,
    summary_of: &mut dyn FnMut(WModuleId) -> Result<Rc<Summary>, Over>,
) -> Result<(), Over> {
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
        | OpKind::Undef
        | OpKind::Reg
        | OpKind::Memory
        | OpKind::Latch => {}
        OpKind::ClockGate => {
            if let (Some((base, _)), Some(t)) = (
                r0.and_then(|r| b.result_bits(r)),
                args.first().and_then(|c| b.bit(*c, 0)),
            ) {
                b.edge(base, t)?;
            }
        }
        OpKind::And | OpKind::Or | OpKind::Xor | OpKind::Not | OpKind::Freeze | OpKind::Bitcast
            if equal =>
        {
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
        OpKind::Extract => {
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
        OpKind::ArrayCreate
            if !args.is_empty()
                && width(args[0]) > 0
                && args.iter().all(|a| width(*a) == width(args[0]))
                && u64::from(width(args[0])).saturating_mul(args.len() as u64) == u64::from(rw) =>
        {
            if let Some((base, _)) = r0.and_then(|r| b.result_bits(r)) {
                let ew = width(args[0]);
                for (i, a) in args.iter().enumerate() {
                    let off = u32::try_from(i).unwrap_or(0) * ew;
                    for k in 0..ew {
                        if let Some(t) = b.bit(*a, k) {
                            b.edge(base + off + k, t)?;
                        }
                    }
                }
            }
        }
        OpKind::ArrayGet
            if args.len() == 2
                && rw > 0
                && width(args[0]) > 0
                && width(args[0]).is_multiple_of(rw) =>
        {
            if let Some((base, w)) = r0.and_then(|r| b.result_bits(r)) {
                let n = width(args[0]) / w;
                let idx = b.all_of(args[1])?;
                for j in 0..w {
                    b.edge(base + j, idx)?;
                    for k in 0..n {
                        if let Some(t) = b.bit(args[0], k * w + j) {
                            b.edge(base + j, t)?;
                        }
                    }
                }
            }
        }
        OpKind::ArrayInject
            if args.len() == 3
                && width(args[0]) == rw
                && width(args[2]) > 0
                && rw.is_multiple_of(width(args[2])) =>
        {
            if let Some((base, w)) = r0.and_then(|r| b.result_bits(r)) {
                let wv = width(args[2]);
                let idx = b.all_of(args[1])?;
                for j in 0..w {
                    b.edge(base + j, idx)?;
                    if let Some(t) = b.bit(args[0], j) {
                        b.edge(base + j, t)?;
                    }
                    if let Some(t) = b.bit(args[2], j % wv) {
                        b.edge(base + j, t)?;
                    }
                }
            }
        }
        OpKind::Shiftx if args.len() == 2 && width(args[0]) > 0 && rw > 0 => {
            if let Some((base, w)) = r0.and_then(|r| b.result_bits(r)) {
                if let Some(k) = const_sat(ir, args[1]) {
                    for j in 0..w {
                        if let Some(t) = u64::from(j)
                            .checked_add(k)
                            .and_then(|s| u32::try_from(s).ok())
                            .and_then(|s| b.bit(args[0], s))
                        {
                            b.edge(base + j, t)?;
                        }
                    }
                } else {
                    let start = b.all_of(args[1])?;
                    let chain = b.chain(args[0], false)?;
                    for j in 0..w {
                        b.edge(base + j, start)?;
                        if let Some(&c) = chain.get(j as usize) {
                            b.edge(base + j, c)?;
                        }
                    }
                }
            }
        }
        OpKind::Inst => {
            let callee = WModuleId::new(ir.op_attr(op)[0]);
            let summary = summary_of(callee)?;
            // The result bit node of output bit `o` of the callee.
            let out_bit = |b: &Builder<'_>, o: u32| {
                let port = summary
                    .out_off
                    .partition_point(|x| *x <= o)
                    .checked_sub(1)?;
                let r = *results.get(port)?;
                let (base, w) = b.result_bits(r)?;
                let j = o - summary.out_off[port];
                (j < w).then_some(base + j)
            };
            for class in &summary.classes {
                let readers: Vec<u32> = class.outs.iter().filter_map(|o| out_bit(b, *o)).collect();
                let mut read = Vec::new();
                for i in &class.members {
                    let port = summary.in_off.partition_point(|x| *x <= *i) - 1;
                    if let Some(a) = args.get(port)
                        && let Some(t) = b.bit(*a, *i - summary.in_off[port])
                    {
                        read.push(t);
                    }
                }
                if readers.is_empty() || read.is_empty() {
                    continue;
                }
                let class_node = b.node()?;
                for t in read {
                    b.edge(class_node, t)?;
                }
                for r in readers {
                    b.edge(r, class_node)?;
                }
            }
        }
        _ => all_rule = true,
    }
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
            | OpKind::Freeze
            | OpKind::Bitcast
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
    bounds: Bounds,
    summary_of: &mut dyn FnMut(WModuleId) -> Result<Rc<Summary>, Over>,
) -> Result<BitGraph, Over> {
    let ops = ir.ops_of(m);
    let mut base = BTreeMap::new();
    let mut total = 0usize;
    for o in &ops {
        for v in ir.op_results(*o) {
            if only.is_some_and(|s| !s.contains(&v)) {
                continue;
            }
            base.insert(v, u32::try_from(total).map_err(|_| Over("nodes"))?);
            total += ir.value_width(ValueId::new(v)) as usize;
            if total > bounds.nodes {
                return Err(Over("nodes"));
            }
        }
    }
    let mut b = Builder {
        ir,
        bounds,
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
        op_edges(&mut b, *o, summary_of)?;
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

/// The edges `(reader, read)` of a graph, grouped by reader: `start[n]..start[n+1]`
/// indexes `targets` for node `n`.
fn by_reader(g: &BitGraph) -> (Vec<u32>, Vec<u32>) {
    let mut start = vec![0u32; g.nodes + 1];
    for &(a, _) in &g.edges {
        start[a as usize + 1] += 1;
    }
    for i in 0..g.nodes {
        start[i + 1] += start[i];
    }
    let mut fill = start.clone();
    let mut targets = vec![0u32; g.edges.len()];
    for &(a, t) in &g.edges {
        let at = &mut fill[a as usize];
        targets[*at as usize] = t;
        *at += 1;
    }
    (start, targets)
}

/// Groups the input bits by the output bits that they reach: the bit sets
/// `out_sets` (one per output bit, over `total_in` input bits) become classes.
fn classes_of(
    out_sets: &[Vec<u64>],
    total_in: u32,
    fixed: usize,
    bounds: Bounds,
) -> Result<Vec<Class>, Over> {
    let mut columns: Vec<Vec<u32>> = vec![Vec::new(); total_in as usize];
    let mut entries = 0usize;
    for (o, set) in out_sets.iter().enumerate() {
        let o = u32::try_from(o).map_err(|_| Over("summary words"))?;
        for (word, bits) in set.iter().enumerate() {
            let mut bits = *bits;
            while bits != 0 {
                let low = bits.trailing_zeros();
                bits &= bits - 1;
                let i = word * 64 + low as usize;
                entries += 1;
                // Two numbers to a word.
                if fixed.saturating_add(entries.div_ceil(2)) > bounds.words {
                    return Err(Over("summary words"));
                }
                if let Some(c) = columns.get_mut(i) {
                    c.push(o);
                }
            }
        }
    }
    let mut groups: BTreeMap<Vec<u32>, Vec<u32>> = BTreeMap::new();
    for (i, column) in columns.into_iter().enumerate() {
        if !column.is_empty() {
            let i = u32::try_from(i).map_err(|_| Over("summary words"))?;
            groups.entry(column).or_default().push(i);
        }
    }
    let mut classes: Vec<Class> = groups
        .into_iter()
        .map(|(outs, members)| Class { members, outs })
        .collect();
    classes.sort_by_key(|c| c.members[0]);
    Ok(classes)
}

struct Checker<'a> {
    ir: &'a WordIr,
    bounds: Bounds,
    memo: BTreeMap<WModuleId, Result<Rc<Summary>, Over>>,
}

impl Checker<'_> {
    fn summary(&mut self, c: WModuleId) -> Result<Rc<Summary>, Over> {
        if let Some(r) = self.memo.get(&c) {
            return r.clone();
        }
        let r = self.compute_summary(c);
        self.memo.insert(c, r.clone());
        r
    }

    fn compute_summary(&mut self, module: WModuleId) -> Result<Rc<Summary>, Over> {
        let ir = self.ir;
        let bounds = self.bounds;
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
        let out_width = |o: &OpId| -> u32 {
            if ir.is_library(module) {
                ir.op_results(*o)
                    .next()
                    .map_or(0, |r| ir.value_width(ValueId::new(r)))
            } else {
                ir.op_args(*o).first().map_or(0, |v| ir.value_width(*v))
            }
        };
        let mut out_off = Vec::new();
        let mut total_out = 0usize;
        for o in &outputs {
            out_off.push(u32::try_from(total_out).map_err(|_| Over("summary words"))?);
            total_out += out_width(o) as usize;
        }
        // The bit sets of the output bits stay to the end.
        let fixed = total_out.saturating_mul(words);
        if fixed > bounds.words {
            return Err(Over("summary words"));
        }
        let mut out_sets: Vec<Vec<u64>> = Vec::with_capacity(total_out);
        if ir.is_library(module) {
            // A library output reads every bit of the inputs that it lists.
            for o in &outputs {
                let mut set = vec![0u64; words];
                for dep in ir.op_args(*o) {
                    if let Some(off) = in_val.get(&dep.raw()) {
                        for k in 0..ir.value_width(dep) {
                            let at = (off + k) as usize;
                            set[at / 64] |= 1 << (at % 64);
                        }
                    }
                }
                for _ in 0..out_width(o) {
                    out_sets.push(set.clone());
                }
            }
        } else {
            out_sets = self.reach_of_outputs(module, &outputs, &in_val, words, total_out)?;
        }
        let classes = classes_of(&out_sets, total_in, fixed, bounds)?;
        Ok(Rc::new(Summary {
            in_off,
            out_off,
            classes,
        }))
    }

    /// The input bits that reach each output bit of a module with a body. A bit set stays only
    /// while a node that reads it is still to come.
    fn reach_of_outputs(
        &mut self,
        module: WModuleId,
        outputs: &[OpId],
        in_val: &BTreeMap<u32, u32>,
        words: usize,
        total_out: usize,
    ) -> Result<Vec<Vec<u64>>, Over> {
        let ir = self.ir;
        let bounds = self.bounds;
        let graph = {
            let mut f = |callee: WModuleId| self.summary(callee);
            build(ir, module, None, bounds, &mut f)?
        };
        let order = bit_topo(&graph).map_err(|_| Over("a callee has a cycle"))?;
        let (start, targets) = by_reader(&graph);
        let mut left = vec![0u32; graph.nodes];
        for &(_, t) in &graph.edges {
            left[t as usize] += 1;
        }
        let mut input_bit: BTreeMap<u32, u32> = BTreeMap::new();
        for (v, off) in in_val {
            if let Some(base) = graph.base.get(v) {
                for k in 0..ir.value_width(ValueId::new(*v)) {
                    input_bit.insert(base + k, off + k);
                }
            }
        }
        // The output bits that each node stands for.
        let mut pinned: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
        let mut at = 0usize;
        for o in outputs {
            let Some(value) = ir.op_args(*o).first().copied() else {
                continue;
            };
            let base = graph.base.get(&value.raw()).copied();
            for j in 0..ir.value_width(value) {
                if let Some(b) = base {
                    pinned.entry(b + j).or_default().push(at);
                }
                at += 1;
            }
        }
        let fixed = total_out.saturating_mul(words);
        let mut out_sets: Vec<Vec<u64>> = vec![vec![0u64; words]; total_out];
        let mut live: BTreeMap<u32, Vec<u64>> = BTreeMap::new();
        for node in order {
            let mut set = vec![0u64; words];
            if let Some(bit) = input_bit.get(&node) {
                set[*bit as usize / 64] |= 1 << (bit % 64);
            }
            let (lo, hi) = (
                start[node as usize] as usize,
                start[node as usize + 1] as usize,
            );
            for &t in &targets[lo..hi] {
                if let Some(src) = live.get(&t) {
                    for (d, s) in set.iter_mut().zip(src) {
                        *d |= *s;
                    }
                }
                left[t as usize] -= 1;
                if left[t as usize] == 0 {
                    live.remove(&t);
                }
            }
            for idx in pinned.get(&node).map_or(&[][..], Vec::as_slice) {
                out_sets[*idx].clone_from(&set);
            }
            if left[node as usize] > 0 {
                live.insert(node, set);
                if fixed.saturating_add(live.len().saturating_mul(words)) > bounds.words {
                    return Err(Over("summary words"));
                }
            }
        }
        Ok(out_sets)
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
        let bounds = self.bounds;
        let g = {
            let mut f = |callee: WModuleId| self.summary(callee);
            build(ir, m, Some(&on_cycle), bounds, &mut f).map_err(|Over(w)| bound(ir, m, w))?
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
    check_with(ir, order, BOUNDS)
}

/// [`check`] with other bounds.
pub(crate) fn check_with(ir: &WordIr, order: &[WModuleId], bounds: Bounds) -> Vec<Diagnostic> {
    let mut c = Checker {
        ir,
        bounds,
        memo: BTreeMap::new(),
    };
    order.iter().filter_map(|m| c.check(*m).err()).collect()
}

#[cfg(test)]
#[allow(
    clippy::many_single_char_names,
    reason = "test builders use short names"
)]
mod tests {
    use super::*;
    use crate::read_text;
    use sc_word::OpSpec;

    fn codes_of(d: &[Diagnostic]) -> Vec<&str> {
        d.iter().map(|d| d.code().as_str()).collect()
    }

    fn module(ir: &WordIr, name: &str) -> WModuleId {
        ir.modules()
            .into_iter()
            .find(|m| ir.module_name(*m) == name)
            .unwrap_or_else(|| panic!("no module {name}"))
    }

    fn first_of(ir: &WordIr, m: WModuleId, kind: OpKind) -> OpId {
        ir.ops_of(m)
            .into_iter()
            .find(|o| ir.op_kind(*o) == kind)
            .unwrap_or_else(|| panic!("no {kind:?}"))
    }

    fn result(ir: &WordIr, op: OpId) -> ValueId {
        ValueId::new(ir.op_results(op).start)
    }

    /// `f` maps `a[3:0]` to `y = {a[hi], a[lo]}`. `top` feeds `y` back into the low bits of `a`.
    fn two_class_ir(hi: u32, lo: u32) -> WordIr {
        let text = format!(
            "sc.word 1\nmodule \"f\" {{\n  %0 = input \"a\" : i4\n  %1 = extract %0, {hi} : i1\n  \
             %2 = extract %0, {lo} : i1\n  %3 = concat %1, %2 : i2\n  output \"y\" %3\n}}\n\
             module \"top\" {{\n  %0 = input \"x\" : i2\n  %1 = input \"w\" : i2\n  \
             %2 = concat %0, %1 : i4\n  %3 = inst \"f\" \"u\" (%2) : i2\n  output \"o\" %3\n}}\n"
        );
        let mut ir = read_text(&text, "t.wir")
            .unwrap_or_else(|d| panic!("{d:#?}"))
            .0;
        let top = module(&ir, "top");
        let concat = first_of(&ir, top, OpKind::Concat);
        let inst = first_of(&ir, top, OpKind::Inst);
        let y = result(&ir, inst);
        ir.set_arg(concat, 1, y).unwrap_or_else(|d| panic!("{d:?}"));
        ir
    }

    fn run(ir: &WordIr, bounds: Bounds) -> Vec<Diagnostic> {
        let order = [module(ir, "f"), module(ir, "top")];
        check_with(ir, &order, bounds)
    }

    #[test]
    fn classes_keep_which_input_bit_reaches_which_output_bit() {
        // y = {a[3], a[1]}: a[1] and a[3] reach different output bits. y[0] = a[1] = y[1] =
        // a[3] = x[1] is no cycle.
        let ir = two_class_ir(3, 1);
        assert_eq!(codes_of(&run(&ir, BOUNDS)), Vec::<&str>::new());
        // y = {a[0], a[1]}: y[1] = a[0] = y[0] = a[1] = y[1].
        let ir = two_class_ir(0, 1);
        let e = run(&ir, BOUNDS);
        assert_eq!(codes_of(&e), ["WRD0104"]);
        assert!(
            e[0].message.contains("depends on itself"),
            "{}",
            e[0].message
        );
        // y = {a[1], a[1]}: one class of input bits reaches two output bits, and y[1] = a[1]
        // closes the loop through the second.
        let ir = two_class_ir(1, 1);
        assert_eq!(codes_of(&run(&ir, BOUNDS)), ["WRD0104"]);
    }

    #[test]
    fn classes_group_input_bits_with_the_same_outputs() {
        let ir = two_class_ir(3, 1);
        let mut c = Checker {
            ir: &ir,
            bounds: BOUNDS,
            memo: BTreeMap::new(),
        };
        let s = c
            .summary(module(&ir, "f"))
            .unwrap_or_else(|e| panic!("{e:?}"));
        // Bit 1 reaches output bit 0, bit 3 reaches output bit 1, bits 0 and 2 reach none.
        let classes: Vec<(&[u32], &[u32])> = s
            .classes
            .iter()
            .map(|c| (c.members.as_slice(), c.outs.as_slice()))
            .collect();
        assert_eq!(classes, [(&[1][..], &[0][..]), (&[3][..], &[1][..])]);
    }

    /// Adds an op and returns its first value.
    fn add(ir: &mut WordIr, m: WModuleId, spec: OpSpec<'_>) -> ValueId {
        let op = ir
            .add_op(m, spec, None, None)
            .unwrap_or_else(|d| panic!("{d:?}"));
        result(ir, op)
    }

    /// `big` holds 64 chained `not` ops over `a[4095:0]`; `top` feeds `y[4094+lo:lo]` back into
    /// the low 4095 bits of the input of `big`.
    fn big_ir(lo: u32) -> WordIr {
        let mut ir = WordIr::new();
        let big = ir.add_module("big").unwrap_or_else(|d| panic!("{d:?}"));
        let mut v = add(
            &mut ir,
            big,
            OpSpec::Input {
                name: "a",
                width: 4096,
            },
        );
        for _ in 0..64 {
            let spec = OpSpec::Nary {
                kind: OpKind::Not,
                args: &[v],
            };
            v = add(&mut ir, big, spec);
        }
        let out = OpSpec::Output {
            name: "y",
            value: v,
        };
        add(&mut ir, big, out);
        let top = ir.add_module("top").unwrap_or_else(|d| panic!("{d:?}"));
        let input = |name, width| OpSpec::Input { name, width };
        let x = add(&mut ir, top, input("x", 1));
        let z = add(&mut ir, top, input("z", 4095));
        let cat = OpSpec::Nary {
            kind: OpKind::Concat,
            args: &[x, z],
        };
        let c = add(&mut ir, top, cat);
        let concat = ir.value_op(c);
        let inst = OpSpec::Inst {
            callee: big,
            name: "u",
            args: &[c],
        };
        let y = add(&mut ir, top, inst);
        let extract = OpSpec::Extract {
            a: y,
            low: lo,
            width: 4095,
        };
        let s = add(&mut ir, top, extract);
        ir.set_arg(concat, 1, s).unwrap_or_else(|d| panic!("{d:?}"));
        ir
    }

    #[test]
    fn a_big_callee_with_many_inputs_is_inside_the_bounds() {
        // 4096 input bits and about 266 000 nodes: a summary that kept one bit set of 64 words
        // for every node would need 17 million words and be refused by a bound of 2^24 words.
        // The live bit sets of the sweep and the classes stay far below 2^26.
        let ir = big_ir(1);
        let order = [module(&ir, "big"), module(&ir, "top")];
        assert_eq!(codes_of(&check(&ir, &order)), Vec::<&str>::new());
        // A bit set is dropped when its last reader is done: 2^22 words are enough, where
        // all the sets together would need 17 million.
        let tight = Bounds {
            words: 1 << 22,
            ..BOUNDS
        };
        assert_eq!(
            codes_of(&check_with(&ir, &order, tight)),
            Vec::<&str>::new()
        );
        // The same callee with the extract at 0: z[i] = y[i] = a[i] = z[i].
        let ir = big_ir(0);
        let order = [module(&ir, "big"), module(&ir, "top")];
        let e = check(&ir, &order);
        assert_eq!(codes_of(&e), ["WRD0104"]);
        assert!(
            e[0].message.contains("depends on itself"),
            "{}",
            e[0].message
        );
    }

    #[test]
    fn a_bound_is_reported_as_a_cycle_with_its_name() {
        let ir = big_ir(1);
        let order = [module(&ir, "big"), module(&ir, "top")];
        for (bounds, name) in [
            (
                Bounds {
                    words: 1000,
                    ..BOUNDS
                },
                "summary words",
            ),
            (
                Bounds {
                    nodes: 100_000,
                    ..BOUNDS
                },
                "nodes",
            ),
            (
                Bounds {
                    edges: 100_000,
                    ..BOUNDS
                },
                "edges",
            ),
        ] {
            let e = check_with(&ir, &order, bounds);
            assert_eq!(codes_of(&e), ["WRD0104"], "{name}");
            assert!(
                e[0].message.contains(&format!("({name})")),
                "{name}: {}",
                e[0].message
            );
        }
    }

    /// Whether `top` has a cycle when output bit `out_bit` of an instance of `f` (inputs of
    /// `widths`) is fed back into bit `in_bit` of its argument `arg`.
    fn check_callee_loop(
        callee_text: &str,
        widths: &[u32],
        out_bit: u32,
        (arg, in_bit): (u32, u32),
    ) -> bool {
        let mut ir = read_text(callee_text, "t.wir").unwrap().0;
        let f = module(&ir, "f");
        let top = ir.add_module("top").unwrap();
        let mut args = Vec::new();
        for (k, &w) in widths.iter().enumerate() {
            args.push(add(
                &mut ir,
                top,
                OpSpec::Input {
                    name: &format!("p{k}"),
                    width: w,
                },
            ));
        }
        let x = args[arg as usize];
        let in_width = widths[arg as usize];
        let inst = ir
            .add_op(
                top,
                OpSpec::Inst {
                    callee: f,
                    name: "u",
                    args: &args,
                },
                None,
                None,
            )
            .unwrap();
        let y = result(&ir, inst);
        let fb = add(
            &mut ir,
            top,
            OpSpec::Extract {
                a: y,
                low: out_bit,
                width: 1,
            },
        );
        let parts: Vec<ValueId> = (0..in_width)
            .rev()
            .map(|b| {
                if b == in_bit {
                    fb
                } else {
                    add(
                        &mut ir,
                        top,
                        OpSpec::Extract {
                            a: x,
                            low: b,
                            width: 1,
                        },
                    )
                }
            })
            .collect();
        let joined = if in_width == 1 {
            fb
        } else {
            add(
                &mut ir,
                top,
                OpSpec::Nary {
                    kind: OpKind::Concat,
                    args: &parts,
                },
            )
        };
        ir.set_arg(inst, arg, joined).unwrap();
        !check(&ir, &[f, top]).is_empty()
    }

    #[test]
    fn array_ops_keep_independent_bits_acyclic() {
        // array_create: y = bitcast(array_create(a[1:0], a[3:2])) -> bit 0 comes from a[0], bit 2 from a[2].
        let array_create_txt = "sc.word 1\nmodule \"f\" {\n  %0 = input \"a\" : i4\n  %1 = extract %0, 0 : i2\n  \
            %2 = extract %0, 2 : i2\n  %3 = array_create %1, %2 : !array<2 x i2>\n  \
            %4 = bitcast %3 : i4\n  output \"y\" %4\n}\n";
        for (out_bit, in_bit, cyclic) in [(0, 2, false), (0, 0, true), (2, 0, false), (3, 3, true)]
        {
            assert_eq!(
                check_callee_loop(array_create_txt, &[4], out_bit, (0, in_bit)),
                cyclic,
                "array_create out={out_bit} in={in_bit}"
            );
        }

        // array_get: y = array_get(bitcast(a[3:0]), i[1:0]) -> y[0] reads a[0], a[2], i[1:0], not a[1]/a[3].
        let array_get_txt = "sc.word 1\nmodule \"f\" {\n  %0 = input \"a\" : i4\n  %1 = input \"i\" : i2\n  \
            %2 = bitcast %0 : !array<2 x i2>\n  %3 = array_get %2, %1 : i2\n  \
            output \"y\" %3\n}\n";
        // Argument 1 is the index: every bit of it is read.
        for (arg, in_bit, cyclic) in [
            (0, 1, false),
            (0, 3, false),
            (0, 0, true),
            (0, 2, true),
            (1, 0, true),
            (1, 1, true),
        ] {
            assert_eq!(
                check_callee_loop(array_get_txt, &[4, 2], 0, (arg, in_bit)),
                cyclic,
                "array_get arg={arg} in={in_bit}"
            );
        }

        // array_inject: y = bitcast(array_inject(bitcast(a[3:0]), i, v[1:0])) -> y[0] reads a[0], v[0], i.
        let array_inject_txt = "sc.word 1\nmodule \"f\" {\n  %0 = input \"a\" : i4\n  %1 = input \"i\" : i1\n  \
            %2 = input \"v\" : i2\n  %3 = bitcast %0 : !array<2 x i2>\n  \
            %4 = array_inject %3, %1, %2 : !array<2 x i2>\n  %5 = bitcast %4 : i4\n  \
            output \"y\" %5\n}\n";
        // Argument 1 is the index (read by every bit), argument 2 the new element (bit `j mod 2`).
        for (out_bit, arg, in_bit, cyclic) in [
            (0, 0, 1, false),
            (0, 0, 2, false),
            (0, 0, 3, false),
            (0, 0, 0, true),
            (0, 1, 0, true),
            (3, 1, 0, true),
            (0, 2, 0, true),
            (0, 2, 1, false),
            (2, 2, 0, true),
            (3, 2, 0, false),
        ] {
            assert_eq!(
                check_callee_loop(array_inject_txt, &[4, 1, 2], out_bit, (arg, in_bit)),
                cyclic,
                "array_inject out={out_bit} arg={arg} in={in_bit}"
            );
        }
    }

    #[test]
    fn shiftx_keeps_independent_bits_acyclic() {
        // shiftx (variable start): y = shiftx(a[3:0], s[1:0]) -> y[1] reads s and a[1..3], not a[0].
        let shiftx_txt = "sc.word 1\nmodule \"f\" {\n  %0 = input \"a\" : i4\n  %1 = input \"s\" : i2\n  \
            %2 = shiftx %0, %1 : i2\n  output \"y\" %2\n}\n";
        // Argument 1 is the start: every bit of it is read.
        for (arg, in_bit, cyclic) in [
            (0, 0, false),
            (0, 1, true),
            (0, 3, true),
            (1, 0, true),
            (1, 1, true),
        ] {
            assert_eq!(
                check_callee_loop(shiftx_txt, &[4, 2], 1, (arg, in_bit)),
                cyclic,
                "shiftx arg={arg} in={in_bit}"
            );
        }

        // shiftx (constant start, including j + k >= W): y = shiftx(a[2:0], 1) : i4 -> y[0] reads a[1] only;
        // y[2] (1 + 2 = 3 >= 3) reads nothing.
        let shiftx_const_txt = "sc.word 1\nmodule \"f\" {\n  %0 = input \"a\" : i3\n  %1 = const 0x1 : i2\n  \
            %2 = shiftx %0, %1 : i4\n  output \"y\" %2\n}\n";
        for (out_bit, in_bit, cyclic) in [
            (0, 0, false),
            (0, 1, true),
            (0, 2, false),
            (2, 0, false),
            (2, 1, false),
            (2, 2, false),
        ] {
            assert_eq!(
                check_callee_loop(shiftx_const_txt, &[3], out_bit, (0, in_bit)),
                cyclic,
                "shiftx const out={out_bit} in={in_bit}"
            );
        }

        // shiftx (constant start of 2^35): every bit is past the width, nothing is read.
        let shiftx_huge_txt = "sc.word 1\nmodule \"f\" {\n  %0 = input \"a\" : i3\n  \
            %1 = const 0x800000000 : i40\n  %2 = shiftx %0, %1 : i4\n  output \"y\" %2\n}\n";
        for out_bit in 0..4 {
            for in_bit in 0..3 {
                assert!(
                    !check_callee_loop(shiftx_huge_txt, &[3], out_bit, (0, in_bit)),
                    "shiftx huge out={out_bit} in={in_bit}"
                );
            }
        }

        // shiftx (variable start, result wider than `a`): y = shiftx(a[1:0], s) : i4. Bit 1 reads
        // a[1] and s; bits 2 and 3 read only s.
        let shiftx_wide_txt = "sc.word 1\nmodule \"f\" {\n  %0 = input \"a\" : i2\n  \
            %1 = input \"s\" : i2\n  %2 = shiftx %0, %1 : i4\n  output \"y\" %2\n}\n";
        for (out_bit, arg, in_bit, cyclic) in [
            (1, 0, 0, false),
            (1, 0, 1, true),
            (2, 0, 0, false),
            (2, 0, 1, false),
            (3, 0, 1, false),
            (3, 1, 0, true),
            (3, 1, 1, true),
        ] {
            assert_eq!(
                check_callee_loop(shiftx_wide_txt, &[2, 2], out_bit, (arg, in_bit)),
                cyclic,
                "shiftx wide out={out_bit} arg={arg} in={in_bit}"
            );
        }
    }
}
