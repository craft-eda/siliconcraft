//! Recursion in the hierarchy and combinational cycles.
//!
//! Both searches are iterative, with an explicit stack. Modules are visited callee first, so
//! the input to output paths of a callee (its summary) exist when its instances are read.

use sc_api::diag::Diagnostic;

use crate::codes::{WRD0104, WRD0114};
use crate::ids::OpId;
use crate::op::OpKind;

use super::{Ctx, Obj, Sink};

const WHITE: u8 = 0;
const GREY: u8 = 1;
const BLACK: u8 = 2;

/// For each input of a module, the outputs it reaches combinationally, by output position.
type Summary = Vec<Vec<u32>>;

pub(super) fn check(ctx: &Ctx<'_>, sink: &mut Sink) {
    let (order, is_callee) = hierarchy(ctx, sink);
    let mut summaries: Vec<Option<Summary>> = vec![None; ctx.mods as usize];
    for m in order {
        let graph = Graph::build(ctx, m, &summaries);
        if let Some(cycle) = graph.find_cycle() {
            let mut ops: Vec<u32> = cycle
                .iter()
                .map(|n| *ctx.ir.values_op.get(graph.vals[*n as usize]))
                .collect();
            ops.sort_unstable();
            ops.dedup();
            let list: Vec<String> = ops.iter().map(|o| OpId::new(*o).to_string()).collect();
            let d = Diagnostic::error(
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
        if is_callee[m as usize] {
            summaries[m as usize] = Some(if ctx.is_library(m) {
                // The paths through a cell of a library are not known: assume that every
                // input reaches every output.
                let all: Vec<u32> =
                    (0..u32::try_from(ctx.outputs[m as usize].len()).unwrap_or(u32::MAX)).collect();
                vec![all; ctx.inputs[m as usize].len()]
            } else {
                graph.summary(ctx, m)
            });
        }
    }
}

/// The modules callee first, and which modules are called. Reports each recursion once at
/// the instance that closes it.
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
                    let d = Diagnostic::error(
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
    /// The values of the live ops of the module, sorted. A node is an index of it.
    vals: Vec<u32>,
    /// CSR offsets and targets.
    offsets: Vec<usize>,
    targets: Vec<u32>,
}

impl Graph {
    fn build(ctx: &Ctx<'_>, m: u32, summaries: &[Option<Summary>]) -> Graph {
        let ir = ctx.ir;
        let ops = &ctx.ops_by_module[m as usize];
        let mut vals: Vec<u32> = ops.iter().flat_map(|o| ctx.results_of(*o)).collect();
        vals.sort_unstable();
        vals.dedup();
        let node = |v: u32| {
            vals.binary_search(&v)
                .ok()
                .and_then(|i| u32::try_from(i).ok())
        };
        let mut edges: Vec<(u32, u32)> = Vec::new();
        for &o in ops {
            let kind = *ir.ops_kind.get(o);
            let Some(args) = ctx.args_of(o) else {
                continue;
            };
            let res = ctx.results_of(o);
            if kind == OpKind::Inst {
                let callee = ir.ops_attr.get(o)[0];
                let Some(Some(s)) = summaries.get(callee as usize) else {
                    continue;
                };
                if s.len() != args.len() {
                    continue;
                }
                for (a, outs) in args.iter().zip(s) {
                    let Some(src) = node(*a) else { continue };
                    for j in outs {
                        let r = res.start.saturating_add(*j);
                        if r < res.end
                            && let Some(dst) = node(r)
                        {
                            edges.push((src, dst));
                        }
                    }
                }
                continue;
            }
            for (i, a) in args.iter().enumerate() {
                let keep = match kind {
                    OpKind::Reg | OpKind::Latch => false,
                    OpKind::ClockGate => i == 0,
                    _ => true,
                };
                if !keep {
                    continue;
                }
                let Some(src) = node(*a) else { continue };
                for r in res.clone() {
                    if let Some(dst) = node(r) {
                        edges.push((src, dst));
                    }
                }
            }
        }
        edges.sort_unstable();
        edges.dedup();
        let mut offsets = vec![0usize; vals.len() + 1];
        for (s, _) in &edges {
            offsets[*s as usize + 1] += 1;
        }
        for i in 0..vals.len() {
            offsets[i + 1] += offsets[i];
        }
        let targets = edges.iter().map(|e| e.1).collect();
        Graph {
            vals,
            offsets,
            targets,
        }
    }

    fn succ(&self, n: u32) -> &[u32] {
        &self.targets[self.offsets[n as usize]..self.offsets[n as usize + 1]]
    }

    /// The nodes of one cycle, or `None`. Iterative depth-first search.
    fn find_cycle(&self) -> Option<Vec<u32>> {
        let mut color = vec![WHITE; self.vals.len()];
        let mut stack: Vec<(u32, usize)> = Vec::new();
        for root in 0..u32::try_from(self.vals.len()).unwrap_or(u32::MAX) {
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

    /// The outputs each input reaches.
    fn summary(&self, ctx: &Ctx<'_>, m: u32) -> Summary {
        let node = |v: u32| {
            self.vals
                .binary_search(&v)
                .ok()
                .and_then(|i| u32::try_from(i).ok())
        };
        let out_nodes: Vec<Option<u32>> = ctx.outputs[m as usize]
            .iter()
            .map(|o| {
                ctx.args_of(*o)
                    .and_then(|a| a.first().copied())
                    .and_then(node)
            })
            .collect();
        let mut seen = vec![0u32; self.vals.len()];
        let mut stack: Vec<u32> = Vec::new();
        let mut summary = Vec::with_capacity(ctx.inputs[m as usize].len());
        for (k, inp) in ctx.inputs[m as usize].iter().enumerate() {
            let stamp = u32::try_from(k).unwrap_or(u32::MAX - 1) + 1;
            let r = ctx.results_of(*inp);
            if let Some(start) = (!r.is_empty()).then(|| node(r.start)).flatten() {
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
