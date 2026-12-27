//! The kernel model of one module: the Bit IR as a `sc_sim::Seq`.
//!
//! [`model`] is the dense model of a module (local numbers, gates in topological order, flops
//! with the literals of their next state). [`seq_in`] and [`seq_of`] turn it into the sequential
//! model of the shared simulation kernel: the free sources are inputs keyed by their local
//! number, the flops are registers, the next state is the asynchronous control over the
//! synchronous control over the enable over the data. The register correspondence (`scorr`) builds
//! its runs on it.
//!
//! A [`Scope`] limits the model to the cones of the next states of some registers, so a model
//! costs its cones and not the module. [`seq_edges`] gives, with the model, the kernel edge of
//! every node of the scope, so a caller can read the row of an interior node.

#![allow(
    clippy::many_single_char_names,
    clippy::cast_possible_truncation,
    reason = "short names for the nodes of the formulas; the node count of a design is below 2^32 (`MAX_NODES`), so a local number fits a `u32`"
)]

use sc_logic::window::Marks;
use sc_sim::{Edge, Init, Input, Role, SeqBuilder};

pub(crate) mod model;

use model::{Kind, Ll, Model, roots_of};

/// The key bit of the input that stands for the output of a cut flop.
pub(crate) const CUT_KEY: u64 = 1 << 40;

fn negated(e: Edge) -> Edge {
    Edge::new(e.id(), !e.inv())
}

fn force_ctrl(b: &mut SeqBuilder, ctrl: Edge, sets: bool, cur: Edge) -> Edge {
    if sets {
        let t = b
            .and(negated(ctrl), negated(cur))
            .unwrap_or_else(|e| panic!("{e}"));
        negated(t)
    } else {
        b.and(negated(ctrl), cur).unwrap_or_else(|e| panic!("{e}"))
    }
}

/// What a kernel model covers: the whole module, or the cones of the next states of some of its
/// registers, with local numbers for the nodes and the registers they read, so a model costs its
/// cones and not the module.
pub(crate) struct Scope {
    /// The nodes in the model, ascending (`None`: all nodes of the module).
    nodes: Option<Vec<u32>>,
    /// The gates and flops with an asynchronous control of the model, each after what it reads.
    order: Vec<u32>,
    /// The registers of the model, ascending: the members and the registers their cones read.
    regs: Vec<u32>,
    /// Whether the next state of each register is modelled (else it holds).
    nexts: Vec<bool>,
}

impl Scope {
    pub(crate) fn all(m: &Model) -> Scope {
        Scope {
            nodes: None,
            order: m.order.clone(),
            regs: (0..m.regs.len() as u32).collect(),
            nexts: vec![true; m.regs.len()],
        }
    }

    /// The model of the next states of `members` (register indexes) and what their cones read.
    /// Cost: the cones, shared gates once.
    pub(crate) fn of(m: &Model, members: &[u32]) -> Scope {
        let mut seen = Marks::new();
        seen.next();
        let mut nodes: Vec<u32> = Vec::new();
        let mut order: Vec<u32> = Vec::new();
        let mut sorted: Vec<u32> = members.to_vec();
        sorted.sort_unstable();
        let mut regs: Vec<u32> = sorted.clone();
        let mut stack: Vec<usize> = Vec::new();
        for &r in members {
            nodes.push(m.regs[r as usize].node as u32);
            stack.extend(roots_of(m, r as usize));
        }
        while let Some(k) = stack.pop() {
            let k32 = u32::try_from(k).unwrap_or(u32::MAX);
            if seen.is_set(k32) {
                continue;
            }
            seen.set(k32);
            match m.kind[k] {
                Kind::And | Kind::Xor => {
                    let [a, b] = m.fan[k];
                    stack.push(a.node());
                    stack.push(b.node());
                    nodes.push(k32);
                    order.push(k32);
                }
                Kind::Free => nodes.push(k32),
                Kind::Reg => {
                    nodes.push(k32);
                    regs.push(m.reg_of[k]);
                    if let Some(c) = m.regs[m.reg_of[k] as usize].asynch {
                        stack.push(c.0.node());
                    }
                    if m.is_item(k) {
                        order.push(k32);
                    }
                }
                Kind::Const => {}
            }
        }
        order.sort_unstable_by_key(|&k| m.pos[k as usize]);
        nodes.sort_unstable();
        nodes.dedup();
        regs.sort_unstable();
        regs.dedup();
        let nexts = regs
            .iter()
            .map(|r| sorted.binary_search(r).is_ok())
            .collect::<Vec<bool>>();
        Scope {
            nodes: Some(nodes),
            order,
            regs,
            nexts,
        }
    }

    /// The row of register `r` of the model (it must be one: a member or read by one).
    pub(crate) fn slot(&self, r: u32) -> usize {
        self.regs.partition_point(|&x| x < r)
    }

    /// The registers of the model, ascending: the row of `regs()[i]` is register `i`.
    pub(crate) fn regs(&self) -> &[u32] {
        &self.regs
    }

    pub(crate) fn at(&self, k: usize) -> Option<usize> {
        match &self.nodes {
            None => Some(k),
            Some(v) => v.binary_search(&(k as u32)).ok(),
        }
    }
}

/// The kernel model of `m`: the free sources are inputs keyed by their local number, the flops
/// are registers started at `Init::Free` when `free_init` or at their set or reset value, else 0.
pub(crate) fn seq_of(m: &Model, forced: &[(u32, bool)], free_init: bool) -> sc_sim::Seq {
    seq_in(m, &Scope::all(m), forced, free_init)
}

/// The free sources of a scope (nodes) and the cut registers (nodes), each ascending. The output
/// of a flop whose control loops through it is a free value (`Reg::cut`): one more input, keyed
/// apart from the free sources.
fn sources(m: &Model, scope: &Scope) -> (Vec<usize>, Vec<usize>) {
    let free: Vec<usize> = match &scope.nodes {
        None => (0..m.kind.len())
            .filter(|&k| m.kind[k] == Kind::Free)
            .collect(),
        Some(v) => v
            .iter()
            .map(|&k| k as usize)
            .filter(|&k| m.kind[k] == Kind::Free)
            .collect(),
    };
    let cut: Vec<usize> = scope
        .regs
        .iter()
        .map(|&r| &m.regs[r as usize])
        .filter(|r| r.cut)
        .map(|r| r.node)
        .collect();
    (free, cut)
}

/// The kernel model of `scope`; the flops start at 0 or their set or reset value.
pub(crate) fn seq_in(
    m: &Model,
    scope: &Scope,
    forced: &[(u32, bool)],
    free_init: bool,
) -> sc_sim::Seq {
    seq_edges(m, scope, forced, free_init).0
}

/// [`seq_in`] and the kernel edge of every node of the scope, so a caller reads the row of an
/// interior node (through `Graph::slot` of the edge, in the values of a run). The edges are
/// indexed by [`Scope::at`] of the node: its local number for a whole module, else its place
/// among the nodes of the scope; a node a partial scope does not hold has no entry. The edge of
/// a flop with an asynchronous control is the output that its readers see, `mux(control, value,
/// stored)`, not the register row (`Seq::reg_slot`); a constant node has the zero edge.
pub(crate) fn seq_edges(
    m: &Model,
    scope: &Scope,
    forced: &[(u32, bool)],
    free_init: bool,
) -> (sc_sim::Seq, Vec<Edge>) {
    let (free, cut) = sources(m, scope);
    let inputs: Vec<Input> = free
        .iter()
        .map(|&k| (k as u64, true))
        .chain(cut.iter().map(|&k| (k as u64 | CUT_KEY, false)))
        .map(|(key, free)| Input {
            key,
            role: forced
                .iter()
                .find(|f| free && u64::from(f.0) == key)
                .map_or(Role::Free, |f| Role::Reset { active: f.1 }),
        })
        .collect();
    let regs: Vec<(u64, Init)> = scope
        .regs
        .iter()
        .map(|&r| {
            let r = &m.regs[r as usize];
            (
                r.node as u64,
                if free_init {
                    Init::Free
                } else if r.start() {
                    Init::One
                } else {
                    Init::Zero
                },
            )
        })
        .collect();
    let len = scope.nodes.as_ref().map_or(m.kind.len(), Vec::len);
    let mut b = SeqBuilder::new(inputs, regs, len + 1).unwrap_or_else(|e| panic!("{e}"));
    let zero = b.zero();
    let mut edge: Vec<Edge> = vec![zero; len];
    for (i, &k) in free.iter().enumerate() {
        if let Some(a) = scope.at(k) {
            edge[a] = b.input(i);
        }
    }
    for (i, &r) in scope.regs.iter().enumerate() {
        if let Some(a) = scope.at(m.regs[r as usize].node) {
            edge[a] = b.reg(i);
        }
    }
    for (i, &k) in cut.iter().enumerate() {
        if let Some(a) = scope.at(k) {
            edge[a] = b.input(free.len() + i);
        }
    }
    // A node that the scope does not hold is a constant (zero, complemented by the literal).
    let lit = |edge: &[Edge], l: Ll| {
        let e = scope.at(l.node()).map_or(zero, |a| edge[a]);
        Edge::new(e.id(), e.inv() ^ l.neg())
    };
    for &g in &scope.order {
        let g = g as usize;
        let Some(at) = scope.at(g) else { continue };
        if m.kind[g] == Kind::Reg {
            // An asynchronous control acts on the output in the step it is active: the readers
            // see `mux(control, value, stored)`, the stored value stays the register row.
            let reg = &m.regs[m.reg_of[g] as usize];
            if let Some((a, sets)) = reg.asynch {
                edge[at] = force_ctrl(&mut b, lit(&edge, a), sets, edge[at]);
            }
            continue;
        }
        let [x, y] = m.fan[g];
        let (x, y) = (lit(&edge, x), lit(&edge, y));
        edge[at] = if m.kind[g] == Kind::And {
            b.and(x, y)
        } else {
            b.xor(x, y)
        }
        .unwrap_or_else(|e| panic!("{e}"));
    }
    // The next state of a flop: asynchronous control, then synchronous control, then enable,
    // over the data.
    let next: Vec<Edge> = scope
        .regs
        .iter()
        .enumerate()
        .map(|(i, &r)| {
            let reg = &m.regs[r as usize];
            if !scope.nexts[i] {
                return b.reg(i);
            }
            let mut next = lit(&edge, reg.d);
            if let Some(e) = reg.en {
                let q = b.reg(i);
                next = b
                    .mux(lit(&edge, e), next, q)
                    .unwrap_or_else(|e| panic!("{e}"));
            }
            for (a, sets) in [reg.sync, reg.asynch].into_iter().flatten() {
                next = force_ctrl(&mut b, lit(&edge, a), sets, next);
            }
            next
        })
        .collect();
    (b.finish(&next), edge)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod tests {
    use sc_bit::{BModuleId, BitIr, DffSpec, Lit};
    use sc_sim::Values;

    use super::*;

    /// `g = a & b`, `h = g ^ b`, a flop `q` with data `h`.
    fn module() -> (BitIr, BModuleId, [Lit; 2]) {
        let mut ir = BitIr::new();
        let m = ir.add_module("top");
        let a = ir.add_input(m, "a", 0).unwrap();
        let b = ir.add_input(m, "b", 0).unwrap();
        let g = ir.and(m, a, b, None).unwrap();
        let h = ir.xor(m, g, b, None).unwrap();
        let spec = DffSpec {
            clk: a,
            d: h,
            en: None,
            async_ctrl: None,
            sync_ctrl: None,
        };
        ir.dff(m, spec, "q", None).unwrap();
        (ir, m, [g, h])
    }

    /// The value of the interior node `l` after one step with a = 0b1100 and b = 0b1010.
    fn value_of(model: &Model, scope: &Scope, l: Lit) -> u64 {
        let (seq, edges) = seq_edges(model, scope, &[], false);
        let mut values = Values::new(seq.graph(), 1).unwrap();
        let mut state = vec![0u64; seq.regs().len()];
        // The free sources are the inputs in ascending local number: a, then b.
        seq.step(&mut values, &mut state, |i, row| {
            row[0] = if i == 0 { 0b1100 } else { 0b1010 };
        });
        let k = model.ids.iter().position(|&n| n == l.node()).unwrap();
        let e = edges[scope.at(k).unwrap()];
        let row = values.row(seq.graph().slot(e.id()))[0];
        (if e.inv() { !row } else { row }) & 0b1_1111
    }

    #[test]
    fn the_edge_of_an_interior_node_reads_its_row_in_a_whole_and_a_partial_scope() {
        let (ir, m, [g, h]) = module();
        let model = Model::new(&ir, m).unwrap();
        for scope in [Scope::all(&model), Scope::of(&model, &[0])] {
            assert_eq!(value_of(&model, &scope, g), 0b1000, "g = a & b");
            assert_eq!(value_of(&model, &scope, h), 0b0010, "h = g ^ b");
        }
    }
}
