//! Recursion in the hierarchy and combinational cycles.
//!
//! Both searches are iterative, with an explicit stack. Modules are visited callee first, so
//! the input to output paths of a callee (its summary) exist when its instances are read.

use craft_api::diag::Diagnostic;

use crate::codes::{WRD0104, WRD0114};
use crate::ids::{OpId, WModuleId};
use crate::ir::WordIr;
use crate::op::{OpKind, ResetKind};
use crate::rank::ValueRank;

use super::bitcycle::{self, Verdict};
use super::{Ctx, Obj, Sink};

const WHITE: u8 = 0;
const GREY: u8 = 1;
const BLACK: u8 = 2;

/// For each input of a module, the outputs it reaches combinationally, by output position.
type Summary = PortReads;

/// The components of the graph reached from the inputs of a module.
struct Components {
    /// The component of each node, `u32::MAX` for a node that is not reached.
    comp: Vec<u32>,
    /// The number of edges and inputs that read each node.
    readers: Vec<u32>,
    /// The nodes grouped by component, in component order.
    grouped: Vec<u32>,
    /// Where each group starts, and the length of `grouped` last.
    starts: Vec<usize>,
}

/// What the result of a register reads in the same step.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum RegReads {
    /// Nothing: the register cuts every path. The rule of the cycle check.
    Nothing,
    /// The result of a register with an asynchronous reset reads its reset signal and value;
    /// any other register reads nothing.
    AsyncReset,
}

/// For each input port of a module, in port order, the outputs (by position) that read it
/// in the same step.
pub type PortReads = Vec<Vec<u32>>;

/// The port summaries of the `wanted` modules, in that order: for each input port, the
/// outputs that read it through the logic of the module and of the instances below it.
///
/// Precondition: `ir` is one that the verifier accepted (no recursion, operands are values of
/// the module). It never panics on any other IR; the answer for one is unspecified. A module
/// that is dead or out of range has an empty summary. `rule` is the rule of the register; the
/// graph is the one of the cycle check otherwise (a latch reads nothing, a clock gate reads
/// its clock, an instance reads as its callee does, a library module as its listed inputs).
///
/// Cost: the modules below the wanted ones are summarised once each, callee first, by an
/// explicit stack, and no other module is read. A module costs time linear in its ops plus
/// its edges and the size of the summaries of its callees (components and bitsets, no search
/// per output). The arrays that are indexed by module (a few words each) cost the number of
/// modules of the IR; everything else is sized by the modules reached. The work is serial.
#[must_use]
pub fn port_reads(ir: &WordIr, rule: RegReads, wanted: &[WModuleId]) -> Vec<PortReads> {
    let mut all = summaries_for(ir, rule, wanted);
    wanted
        .iter()
        .map(|m| {
            all.get_mut(m.index())
                .and_then(Option::take)
                .unwrap_or_default()
        })
        .collect()
}

/// The summaries of the wanted modules and of the ones below them, by module; `None` for a
/// module that no wanted module reaches.
fn summaries_for(ir: &WordIr, rule: RegReads, wanted: &[WModuleId]) -> Vec<Option<Summary>> {
    let n = ir.modules_alive.len();
    let alive = |m: u32| m < n && *ir.modules_alive.get(m);
    let calls = |m: u32| -> Vec<u32> {
        ir.ops_of(WModuleId::new(m))
            .into_iter()
            .filter(|o| ir.op_kind(*o) == OpKind::Inst)
            .map(|o| ir.op_attr(o)[0])
            .filter(|c| alive(*c))
            .collect()
    };
    // The modules reached, callee first, by an explicit stack. A grey module is skipped, so
    // a recursion that the verifier would refuse ends the walk instead of looping.
    let mut color = vec![WHITE; n as usize];
    let mut order: Vec<u32> = Vec::new();
    let mut stack: Vec<(u32, Vec<u32>, usize)> = Vec::new();
    for root in wanted.iter().map(|m| m.raw()).filter(|m| alive(*m)) {
        if color[root as usize] != WHITE {
            continue;
        }
        color[root as usize] = GREY;
        stack.push((root, calls(root), 0));
        while let Some((m, list, next)) = stack.last_mut() {
            let Some(&callee) = list.get(*next) else {
                color[*m as usize] = BLACK;
                order.push(*m);
                stack.pop();
                continue;
            };
            *next += 1;
            if color[callee as usize] == WHITE {
                color[callee as usize] = GREY;
                stack.push((callee, calls(callee), 0));
            }
        }
    }
    let ctx = Ctx::for_modules(ir, &order);
    let mut summaries: Vec<Option<Summary>> = vec![None; n as usize];
    for m in order {
        let graph = Graph::build_with(&ctx, m, &summaries, false, rule);
        summaries[m as usize] = Some(graph.summary(&ctx, m));
    }
    summaries
}

pub(super) fn check(ctx: &Ctx<'_>, sink: &mut Sink) {
    run(ctx, sink, false, Graph::summary);
}

/// The cycle search over all modules, callee first. Returns the summaries of the called
/// modules, or of every module with `all`; `summarize` makes one.
fn run(
    ctx: &Ctx<'_>,
    sink: &mut Sink,
    all: bool,
    summarize: fn(&Graph, &Ctx<'_>, u32) -> Summary,
) -> Vec<Option<Summary>> {
    let (order, is_callee) = hierarchy(ctx, sink);
    let mut summaries: Vec<Option<Summary>> = vec![None; ctx.mods as usize];
    let mut memo = bitcycle::Memo::new(ctx.mods);
    for m in order {
        let graph = Graph::build(ctx, m, &summaries);
        let found = graph.find_cycle().map(|cycle| {
            let mut ops: Vec<u32> = cycle
                .iter()
                .map(|n| *ctx.ir.values_op.get(graph.rank.values()[*n as usize]))
                .collect();
            ops.sort_unstable();
            ops.dedup();
            // The word graph merges the bits of a vector. The cycle stands only if a bit
            // depends on itself.
            // Only a cycle that needs an instance is looked at by bit: the evaluator and the
            // consumers that order the ops need a module without a word cycle once the
            // instances are cut.
            let on_cycle = graph.cyclic_values();
            let verdict = if Graph::build_with(ctx, m, &summaries, true, RegReads::Nothing)
                .find_cycle()
                .is_some()
            {
                Verdict::Unknown
            } else {
                bitcycle::refine(ctx, &mut memo, m, graph.rank.values(), &on_cycle)
            };
            match verdict {
                Verdict::Acyclic => Vec::new(),
                Verdict::Cycle(bit_ops) => bit_ops,
                Verdict::Unknown => ops,
            }
        });
        if let Some(ops) = found.filter(|o| !o.is_empty()) {
            let list: Vec<String> = ops.iter().map(|o| OpId::new(*o).to_string()).collect();
            let d = Diagnostic::new(
                WRD0104,
                format!(
                    "combinational cycle in {}: {}",
                    ctx.module_name(m),
                    list.join(", ")
                ),
            );
            let d = ctx.about_op(d, ops[0]).with_payload(serde_json::json!({
                "module": ctx.module_name(m),
                "op": ops[0],
                "ops": ops,
            }));
            sink.push(Obj::Op, ops[0], d);
        }
        if all || is_callee[m as usize] {
            summaries[m as usize] = Some(summarize(&graph, ctx, m));
        }
    }
    summaries
}

/// The modules callee first, and which modules are called. Reports each recursion once at
/// the instance that closes it, with the path of the loop (`WRD0114`): the shared walk
/// (`craft_db::occurrence::callee_first`) cuts a loop without a trace, so this verifier keeps its own.
fn hierarchy(ctx: &Ctx<'_>, sink: &mut Sink) -> (Vec<u32>, Vec<bool>) {
    let n = ctx.mods as usize;
    let mut calls: Vec<Vec<(u32, u32)>> = vec![Vec::new(); n];
    let mut is_callee = vec![false; n];
    for m in 0..ctx.mods {
        for &o in &ctx.ops_by_module[m as usize] {
            if *ctx.ir.ops_kind.get(o) != OpKind::Inst {
                continue;
            }
            let callee = ctx.ir.ops_attr.get(o)[0];
            if ctx.module_alive(callee) {
                calls[m as usize].push((callee, o));
                is_callee[callee as usize] = true;
            }
        }
    }
    let mut color = vec![WHITE; n];
    let mut order = Vec::new();
    let mut stack: Vec<(u32, usize)> = Vec::new();
    for root in 0..ctx.mods {
        if !ctx.module_alive(root) || color[root as usize] != WHITE {
            continue;
        }
        color[root as usize] = GREY;
        stack.push((root, 0));
        while let Some(&mut (m, ref mut next)) = stack.last_mut() {
            let Some(&(callee, op)) = calls[m as usize].get(*next) else {
                color[m as usize] = BLACK;
                order.push(m);
                stack.pop();
                continue;
            };
            *next += 1;
            match color[callee as usize] {
                WHITE => {
                    color[callee as usize] = GREY;
                    stack.push((callee, 0));
                }
                GREY => {
                    let from = stack.iter().position(|s| s.0 == callee).unwrap_or(0);
                    let mut names: Vec<String> =
                        stack[from..].iter().map(|s| ctx.module_name(s.0)).collect();
                    names.push(ctx.module_name(callee));
                    let d = Diagnostic::new(
                        WRD0114,
                        format!("recursive hierarchy: {}", names.join(" -> ")),
                    );
                    sink.push(Obj::Op, op, ctx.about_op(d, op));
                }
                _ => {}
            }
        }
    }
    (order, is_callee)
}

/// The combinational graph of one module. Nodes are values, so an instance with several
/// outputs keeps its paths apart.
struct Graph {
    /// The values of the live ops of the module, sorted. A node is the rank of a value.
    rank: ValueRank,
    /// CSR offsets and targets.
    offsets: Vec<usize>,
    targets: Vec<u32>,
}

impl Graph {
    fn build(ctx: &Ctx<'_>, m: u32, summaries: &[Option<Summary>]) -> Graph {
        Graph::build_with(ctx, m, summaries, false, RegReads::Nothing)
    }

    /// The graph of module `m`; with `cut_inst` an instance has no edges, as when a consumer
    /// treats it as state. `rule` is the rule of the register.
    fn build_with(
        ctx: &Ctx<'_>,
        m: u32,
        summaries: &[Option<Summary>],
        cut_inst: bool,
        rule: RegReads,
    ) -> Graph {
        let ir = ctx.ir;
        let ops = &ctx.ops_by_module[m as usize];
        let mut vals: Vec<u32> = ops.iter().flat_map(|o| ctx.results_of(*o)).collect();
        vals.sort_unstable();
        vals.dedup();
        let rank = ValueRank::counted(vals, &ir.probes().sparse);
        let node = |v: u32| rank.rank(v);
        // The edges are produced twice, so that no list of pairs and no global sort is needed:
        // the first pass counts the edges of each source, the second places each target in
        // the row of its source. A row is then sorted and deduplicated on its own.
        let edges = |emit: &mut dyn FnMut(u32, u32)| {
            // The node of each result of the op, looked up once and not once per edge.
            let mut dsts: Vec<Option<u32>> = Vec::new();
            for &o in ops {
                let kind = *ir.ops_kind.get(o);
                let Some(args) = ctx.args_of(o) else {
                    continue;
                };
                let res = ctx.results_of(o);
                if kind == OpKind::Inst {
                    if cut_inst {
                        continue;
                    }
                    let callee = ir.ops_attr.get(o)[0];
                    let Some(Some(s)) = summaries.get(callee as usize) else {
                        continue;
                    };
                    if s.len() != args.len() {
                        continue;
                    }
                    dsts.clear();
                    dsts.extend(res.map(node));
                    for (a, outs) in args.iter().zip(s) {
                        let Some(src) = node(*a) else { continue };
                        for j in outs {
                            if let Some(Some(dst)) = dsts.get(*j as usize) {
                                emit(src, *dst);
                            }
                        }
                    }
                    continue;
                }
                dsts.clear();
                dsts.extend(res.map(node));
                // The operands of a register that its result reads in the same step: the last
                // two (reset signal and value) of an asynchronous reset, with that rule.
                let reset_from = match (kind, rule) {
                    (OpKind::Reg, RegReads::AsyncReset)
                        if ir
                            .reg_shape(OpId::new(o))
                            .is_some_and(|s| s.reset == Some(ResetKind::Async)) =>
                    {
                        args.len().saturating_sub(2)
                    }
                    _ => usize::MAX,
                };
                for (i, a) in args.iter().enumerate() {
                    let keep = match kind {
                        OpKind::Reg => i >= reset_from,
                        OpKind::Latch => false,
                        OpKind::ClockGate => i == 0,
                        _ => true,
                    };
                    if !keep {
                        continue;
                    }
                    let Some(src) = node(*a) else { continue };
                    for dst in dsts.iter().flatten() {
                        emit(src, *dst);
                    }
                }
            }
        };
        let mut offsets = vec![0usize; rank.len() + 1];
        edges(&mut |s, _| offsets[s as usize + 1] += 1);
        for i in 0..rank.len() {
            offsets[i + 1] += offsets[i];
        }
        let mut targets = vec![0u32; offsets[rank.len()]];
        let mut fill = offsets.clone();
        edges(&mut |s, d| {
            targets[fill[s as usize]] = d;
            fill[s as usize] += 1;
        });
        // Sort and deduplicate each row, and close the gaps the duplicates leave.
        let mut end = 0usize;
        for n in 0..rank.len() {
            let (lo, hi) = (offsets[n], offsets[n + 1]);
            targets[lo..hi].sort_unstable();
            offsets[n] = end;
            let mut last = None;
            for k in lo..hi {
                let t = targets[k];
                if last != Some(t) {
                    targets[end] = t;
                    end += 1;
                    last = Some(t);
                }
            }
        }
        offsets[rank.len()] = end;
        targets.truncate(end);
        Graph {
            rank,
            offsets,
            targets,
        }
    }

    /// Whether each value lies on a cycle of the word graph.
    fn cyclic_values(&self) -> Vec<bool> {
        let (comp, cyclic) = bitcycle::components(&self.offsets, &self.targets);
        comp.iter().map(|c| cyclic[*c as usize]).collect()
    }

    fn succ(&self, n: u32) -> &[u32] {
        &self.targets[self.offsets[n as usize]..self.offsets[n as usize + 1]]
    }

    /// The nodes of one cycle, or `None`. Iterative depth-first search.
    fn find_cycle(&self) -> Option<Vec<u32>> {
        let mut color = vec![WHITE; self.rank.len()];
        let mut stack: Vec<(u32, usize)> = Vec::new();
        for root in 0..u32::try_from(self.rank.len()).unwrap_or(u32::MAX) {
            if color[root as usize] != WHITE {
                continue;
            }
            color[root as usize] = GREY;
            stack.push((root, 0));
            while let Some(&mut (n, ref mut next)) = stack.last_mut() {
                let Some(&t) = self.succ(n).get(*next) else {
                    color[n as usize] = BLACK;
                    stack.pop();
                    continue;
                };
                *next += 1;
                match color[t as usize] {
                    WHITE => {
                        color[t as usize] = GREY;
                        stack.push((t, 0));
                    }
                    GREY => {
                        let from = stack.iter().position(|s| s.0 == t).unwrap_or(0);
                        return Some(stack[from..].iter().map(|s| s.0).collect());
                    }
                    _ => {}
                }
            }
        }
        None
    }

    /// The outputs each input reaches, by output position.
    ///
    /// Every node gets the set of outputs that it reaches, as a bitset, and a node takes the
    /// union of the sets of its successors. This is the standard dataflow equation of a union
    /// problem; on an acyclic graph one visit in reverse topological order solves it (Aho,
    /// Lam, Sethi and Ullman, "Compilers: Principles, Techniques, and Tools", 2nd ed.,
    /// Pearson, 2006, chapter 9). A module with a combinational cycle is not acyclic and is
    /// still summarised, so the nodes are grouped into strongly connected components first
    /// (R. Tarjan, "Depth-First Search and Linear Graph Algorithms", SIAM J. Comput. 1(2),
    /// 1972). Tarjan's algorithm finishes a component after every component it reaches, so
    /// that order is the reverse topological order of the condensation, and all nodes of one
    /// component share one set.
    ///
    /// Two passes, both from the input nodes. The first numbers the components and counts,
    /// per node, the edges that read it. The second takes the components in order, forms each
    /// set from its own outputs and the sets of its successors, and drops a set after its
    /// last reading edge or input, so only the sets that are still to be read are alive. The
    /// cost is a visit per node and edge plus a union of `outputs / 64` words per edge
    /// between components. The graph is the one of the cycle search: a register or latch has
    /// no edge from its operands, a clock gate has one from its clock only, and an instance
    /// has the edges of the summary of its callee. Its nodes are values, so the granularity
    /// is the word, as before. The value of an output is its driver, or its own result in a
    /// library module.
    fn summary(&self, ctx: &Ctx<'_>, m: u32) -> Summary {
        let words = ctx.outputs[m as usize].len().div_ceil(64);
        // The outputs that sit on a node, sorted by node.
        let mut own: Vec<(u32, u32)> = Vec::new();
        for (j, o) in (0u32..).zip(&ctx.outputs[m as usize]) {
            if let Some(n) = self.output_node(ctx, m, *o) {
                own.push((n, j));
            }
        }
        own.sort_unstable();
        let roots: Vec<Option<u32>> = ctx.inputs[m as usize]
            .iter()
            .map(|inp| {
                let r = ctx.results_of(*inp);
                (!r.is_empty()).then(|| self.node(r.start)).flatten()
            })
            .collect();

        let Components {
            comp,
            readers,
            grouped,
            starts,
        } = self.components(&roots);
        // Per component: the reads that are still to come, and its set while it is needed.
        let mut left = vec![0u32; starts.len() - 1];
        let mut sets: Vec<Vec<u64>> = vec![Vec::new(); starts.len() - 1];
        let mut pool: Vec<Vec<u64>> = Vec::new();
        for c in 0..left.len() {
            let members = &grouped[starts[c]..starts[c + 1]];
            left[c] = members.iter().map(|&x| readers[x as usize]).sum();
            let mut set = pool.pop().unwrap_or_default();
            set.clear();
            set.resize(words, 0);
            for &x in members {
                let lo = own.partition_point(|e| e.0 < x);
                for e in own[lo..].iter().take_while(|e| e.0 == x) {
                    set[e.1 as usize / 64] |= 1 << (e.1 % 64);
                }
                for &t in self.succ(x) {
                    let from = comp[t as usize] as usize;
                    if from != c {
                        for (w, &bits) in set.iter_mut().zip(&sets[from]) {
                            *w |= bits;
                        }
                    }
                    left[from] -= 1;
                    if left[from] == 0 && from != c {
                        pool.push(std::mem::take(&mut sets[from]));
                    }
                }
            }
            sets[c] = set;
        }
        let mut summary = Vec::with_capacity(roots.len());
        for root in &roots {
            let mut reached = Vec::new();
            if let Some(r) = root {
                let c = comp[*r as usize] as usize;
                for (w, &bits) in (0u32..).zip(&sets[c]) {
                    let mut bits = bits;
                    while bits != 0 {
                        reached.push(w * 64 + bits.trailing_zeros());
                        bits &= bits - 1;
                    }
                }
                left[c] -= 1;
                if left[c] == 0 {
                    sets[c] = Vec::new();
                }
            }
            summary.push(reached);
        }
        summary
    }

    /// Numbers the strongly connected components reachable from the input nodes, by Tarjan's
    /// algorithm with an explicit stack, and counts the edges that read each node.
    fn components(&self, roots: &[Option<u32>]) -> Components {
        let n = self.rank.len();
        let mut tindex = vec![0u32; n];
        let mut tlow = vec![0u32; n];
        let mut comp = vec![u32::MAX; n];
        let mut readers = vec![0u32; n];
        // The nodes grouped by component, in component order, and where each group starts.
        let mut grouped: Vec<u32> = Vec::new();
        let mut starts: Vec<usize> = Vec::new();
        let mut counter = 0u32;
        // The nodes that are not yet in a component, in visiting order.
        let mut open: Vec<u32> = Vec::new();
        // A frame: the node and the next successor to visit.
        let mut stack: Vec<(u32, usize)> = Vec::new();
        for &root in roots.iter().flatten() {
            readers[root as usize] += 1;
            if tindex[root as usize] != 0 {
                continue;
            }
            counter += 1;
            tindex[root as usize] = counter;
            tlow[root as usize] = counter;
            open.push(root);
            stack.push((root, 0));
            while let Some(top) = stack.last_mut() {
                let x = top.0;
                if let Some(&t) = self.succ(x).get(top.1) {
                    top.1 += 1;
                    readers[t as usize] += 1;
                    if tindex[t as usize] == 0 {
                        counter += 1;
                        tindex[t as usize] = counter;
                        tlow[t as usize] = counter;
                        open.push(t);
                        stack.push((t, 0));
                    } else if comp[t as usize] == u32::MAX {
                        // On the open stack: part of the component of `x` or below it.
                        tlow[x as usize] = tlow[x as usize].min(tindex[t as usize]);
                    }
                    continue;
                }
                stack.pop();
                if let Some(parent) = stack.last() {
                    let low = tlow[parent.0 as usize].min(tlow[x as usize]);
                    tlow[parent.0 as usize] = low;
                }
                if tlow[x as usize] != tindex[x as usize] {
                    continue;
                }
                // `x` closes a component. Everything it reaches is in a finished one.
                let id = u32::try_from(starts.len()).unwrap_or(u32::MAX);
                starts.push(grouped.len());
                while let Some(y) = open.pop() {
                    comp[y as usize] = id;
                    grouped.push(y);
                    if y == x {
                        break;
                    }
                }
            }
        }
        starts.push(grouped.len());
        Components {
            comp,
            readers,
            grouped,
            starts,
        }
    }

    /// The node of a value, if it is one.
    fn node(&self, v: u32) -> Option<u32> {
        self.rank.rank(v)
    }

    /// The node of the value of an output: its driver, or its own result in a library module.
    fn output_node(&self, ctx: &Ctx<'_>, m: u32, o: u32) -> Option<u32> {
        let value = if ctx.is_library(m) {
            let r = ctx.results_of(o);
            (!r.is_empty()).then_some(r.start)
        } else {
            ctx.args_of(o).and_then(|a| a.first().copied())
        };
        value.and_then(|v| self.node(v))
    }

    /// The summary as it was before the bitset pass: one search per input.
    #[cfg(test)]
    fn reference_summary(&self, ctx: &Ctx<'_>, m: u32) -> Summary {
        let out_nodes: Vec<Option<u32>> = ctx.outputs[m as usize]
            .iter()
            .map(|o| self.output_node(ctx, m, *o))
            .collect();
        let mut seen = vec![0u32; self.rank.len()];
        let mut stack: Vec<u32> = Vec::new();
        let mut summary = Vec::with_capacity(ctx.inputs[m as usize].len());
        for (k, inp) in ctx.inputs[m as usize].iter().enumerate() {
            let stamp = u32::try_from(k).unwrap_or(u32::MAX - 1) + 1;
            let r = ctx.results_of(*inp);
            if let Some(start) = (!r.is_empty()).then(|| self.node(r.start)).flatten() {
                seen[start as usize] = stamp;
                stack.push(start);
            }
            while let Some(n) = stack.pop() {
                for &t in self.succ(n) {
                    if seen[t as usize] != stamp {
                        seen[t as usize] = stamp;
                        stack.push(t);
                    }
                }
            }
            let reached = out_nodes
                .iter()
                .enumerate()
                .filter(|(_, n)| n.is_some_and(|n| seen[n as usize] == stamp))
                .map(|(j, _)| u32::try_from(j).unwrap_or(u32::MAX))
                .collect();
            summary.push(reached);
        }
        summary
    }
}

#[cfg(test)]
#[path = "cycle_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "bitcycle_tests.rs"]
mod bit_tests;

#[cfg(test)]
#[path = "bitrule_tests.rs"]
mod rule_tests;
