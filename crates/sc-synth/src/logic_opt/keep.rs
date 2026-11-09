//! Wide multiplexers kept out of the logic optimisation.
//!
//! The optimiser rebuilds the gates of a job as it likes, and a four-way multiplexer (two levels
//! of two-way multiplexers, three of them with one select pair) does not survive that: its
//! gates are merged with the logic around them. The mapper can still match the six-input shape
//! to one cell, but only while the shape exists. [`frozen_cones`] finds the shapes in a module
//! before the jobs are cut. The jobs leave their gates out: the data and select sources of a
//! shape are outputs of the jobs that drive them, and the root of a shape is an input of the
//! jobs that read it, so the gates come out of the optimiser as they went in.
//!
//! A shape is a root gate `r` with a cut of three leaves (`s1`, `x`, `y`) in which `r` is a
//! two-way multiplexer, where `x` and `y` are gates that are each a two-way multiplexer (cut of
//! at most three gates and three leaves) with the same select `s0` and two data leaves of their
//! own. The six leaves are distinct and no gate of the shape except the root is read from outside
//! it (a shared interior stays in the jobs). The function of the shape over its six leaves must
//! have a cell in the library, in some input order and phase.
//!
//! The scan is a read of the module in parallel by blocks of gates; the choice among shapes that
//! overlap (none in a design without shared interiors) is a serial pass over the candidates, of
//! the size of the number of shapes.

use std::collections::{BTreeMap, BTreeSet};

use sc_bit::{BModuleId, BitIr, NodeId, NodeKind};
use sc_check::comb_cut;
use sc_kernel::try_map;

use crate::matchlib::MatchLib;

/// The gates of a block of the scan.
const BLOCK: usize = 4096;

/// The most gates and leaves of a two-way multiplexer cone.
const MUX_GATES: usize = 3;
const MUX_LEAVES: usize = 3;

/// The variable masks of up to six leaves, as rows of a 64-row truth table.
const VAR: [u64; 6] = [
    0xAAAA_AAAA_AAAA_AAAA,
    0xCCCC_CCCC_CCCC_CCCC,
    0xF0F0_F0F0_F0F0_F0F0,
    0xFF00_FF00_FF00_FF00,
    0xFFFF_0000_FFFF_0000,
    0xFFFF_FFFF_0000_0000,
];

/// A cone: leaves ascending and the gates between them and the root.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Cone {
    leaves: Vec<u32>,
    gates: Vec<u32>,
}

/// A two-way multiplexer over a cone: the select and the two data leaves.
struct Mux2 {
    sel: u32,
    data: [u32; 2],
    gates: Vec<u32>,
}

/// One shape found in the scan: its gates (the root among them) and its function over its six
/// leaves.
struct Shape {
    gates: Vec<u32>,
    tt: u64,
}

fn is_gate(ir: &BitIr, n: NodeId) -> bool {
    matches!(ir.node_kind(n), NodeKind::And | NodeKind::Xor)
}

/// The cones of `root` of at most `MUX_GATES` gates and `MUX_LEAVES` leaves. The constant is
/// not a leaf.
fn small_cones(ir: &BitIr, root: NodeId) -> BTreeSet<Cone> {
    let mut out = BTreeSet::new();
    let mut seen: BTreeSet<Cone> = BTreeSet::new();
    let mut stack = vec![Cone {
        leaves: vec![root.raw()],
        gates: Vec::new(),
    }];
    while let Some(c) = stack.pop() {
        if !seen.insert(c.clone()) {
            continue;
        }
        if !c.gates.is_empty() {
            out.insert(c.clone());
        }
        if c.gates.len() == MUX_GATES {
            continue;
        }
        for &l in &c.leaves {
            let n = NodeId::new(l);
            if !is_gate(ir, n) {
                continue;
            }
            let mut leaves: BTreeSet<u32> = c.leaves.iter().copied().filter(|&x| x != l).collect();
            for f in ir.fanins(n) {
                // A gate that the cone has expanded already is inside it (a reconvergence).
                if f.node().raw() != 0 && c.gates.binary_search(&f.node().raw()).is_err() {
                    leaves.insert(f.node().raw());
                }
            }
            if leaves.len() > MUX_LEAVES {
                continue;
            }
            let mut gates = c.gates.clone();
            gates.push(l);
            gates.sort_unstable();
            stack.push(Cone {
                leaves: leaves.into_iter().collect(),
                gates,
            });
        }
    }
    out
}

/// The function of `root` over `leaves` (ascending, at most six), row `r` giving the leaf `i`
/// the value of bit `i` of `r`; only the low `2^len` rows are meaningful.
fn eval(ir: &BitIr, root: u32, leaves: &[u32], gates: &[u32]) -> u64 {
    let mut val: BTreeMap<u32, u64> = BTreeMap::new();
    for (i, &l) in leaves.iter().enumerate() {
        val.insert(l, VAR[i]);
    }
    val.insert(0, 0);
    // From the root, fanins first, whatever the order of the node IDs; a cone has at most nine
    // gates. A source that is neither a leaf nor a gate of the cone does not occur (the caller
    // built the cone from them) and reads as 0.
    let mut stack = vec![root];
    while let Some(&g) = stack.last() {
        if val.contains_key(&g) {
            stack.pop();
            continue;
        }
        let n = NodeId::new(g);
        let fan = ir.fanins(n);
        let mut ready = true;
        for f in fan {
            let k = f.node().raw();
            if !val.contains_key(&k) && gates.contains(&k) {
                ready = false;
                stack.push(k);
            } else {
                val.entry(k).or_insert(0);
            }
        }
        if ready {
            let lit = |l: sc_bit::Lit| {
                let v = val.get(&l.node().raw()).copied().unwrap_or(0);
                if l.is_compl() { !v } else { v }
            };
            let r = match ir.node_kind(n) {
                NodeKind::And => lit(fan[0]) & lit(fan[1]),
                _ => lit(fan[0]) ^ lit(fan[1]),
            };
            val.insert(g, r);
            stack.pop();
        }
    }
    let v = val.get(&root).copied().unwrap_or(0);
    if leaves.len() >= 6 {
        v
    } else {
        v & ((1u64 << (1u32 << leaves.len())) - 1)
    }
}

/// The two-way multiplexers that a cone makes of its root: the cone has three leaves, and for
/// some leaf `i` one cofactor is a literal of one other leaf and the other cofactor a literal
/// of the third.
fn as_mux2(ir: &BitIr, root: u32, c: &Cone) -> Option<Mux2> {
    if c.leaves.len() != 3 {
        return None;
    }
    let tt = eval(ir, root, &c.leaves, &c.gates);
    for i in 0..3usize {
        let (j, k) = match i {
            0 => (1, 2),
            1 => (0, 2),
            _ => (0, 1),
        };
        // The cofactor of `i` at `v` as a table over (j, k): bit `a + 2 b`.
        let cof = |v: usize| -> u8 {
            let mut f = 0u8;
            for b in 0..2usize {
                for a in 0..2usize {
                    let mut row = 0usize;
                    row |= v << i;
                    row |= a << j;
                    row |= b << k;
                    f |= (((tt >> row) & 1) as u8) << (a + 2 * b);
                }
            }
            f
        };
        let (c0, c1) = (cof(0), cof(1));
        // A literal of j is 0b1010 or 0b0101, of k 0b1100 or 0b0011.
        let which = |f: u8| match f {
            0b1010 | 0b0101 => Some(j),
            0b1100 | 0b0011 => Some(k),
            _ => None,
        };
        if let (Some(w0), Some(w1)) = (which(c0), which(c1))
            && w0 != w1
        {
            return Some(Mux2 {
                sel: c.leaves[i],
                data: [c.leaves[w0], c.leaves[w1]],
                gates: c.gates.clone(),
            });
        }
    }
    None
}

/// The shape rooted at `root`, if any: the first one in cone order.
fn shape_at(ir: &BitIr, root: NodeId, reads: &dyn Fn(u32) -> u32) -> Option<Shape> {
    let cones = small_cones(ir, root);
    for top in &cones {
        let Some(t) = as_mux2(ir, root.raw(), top) else {
            continue;
        };
        let [x, y] = t.data;
        if t.sel == x || t.sel == y || x == y {
            continue;
        }
        if !is_gate(ir, NodeId::new(x)) || !is_gate(ir, NodeId::new(y)) {
            continue;
        }
        let lower = |n: u32| -> Vec<Mux2> {
            small_cones(ir, NodeId::new(n))
                .iter()
                .filter_map(|c| as_mux2(ir, n, c))
                .collect()
        };
        let (mx, my) = (lower(x), lower(y));
        for a in &mx {
            for b in &my {
                if a.sel != b.sel {
                    continue;
                }
                let mut leaves: Vec<u32> =
                    vec![t.sel, a.sel, a.data[0], a.data[1], b.data[0], b.data[1]];
                leaves.sort_unstable();
                leaves.dedup();
                if leaves.len() != 6 {
                    continue;
                }
                let mut gates: Vec<u32> = t
                    .gates
                    .iter()
                    .chain(&a.gates)
                    .chain(&b.gates)
                    .copied()
                    .collect();
                gates.sort_unstable();
                gates.dedup();
                // Every leaf is a source of the shape, never one of its gates.
                if leaves.iter().any(|l| gates.binary_search(l).is_ok()) {
                    continue;
                }
                // No gate but the root is read from outside the shape.
                let mut inside: BTreeMap<u32, u32> = BTreeMap::new();
                for &g in &gates {
                    for f in ir.fanins(NodeId::new(g)) {
                        *inside.entry(f.node().raw()).or_default() += 1;
                    }
                }
                let closed = gates
                    .iter()
                    .filter(|&&g| g != root.raw())
                    .all(|&g| inside.get(&g).copied().unwrap_or(0) == reads(g));
                if !closed {
                    continue;
                }
                let tt = eval(ir, root.raw(), &leaves, &gates);
                return Some(Shape { gates, tt });
            }
        }
    }
    None
}

/// The gates (node IDs) of the four-way multiplexer shapes of module `m` that `lib` has a cell
/// for. See the module documentation.
///
/// # Errors
/// The error of a parallel step (none in practice).
pub fn frozen_cones(
    ir: &BitIr,
    m: BModuleId,
    lib: &MatchLib,
) -> Result<BTreeSet<u32>, sc_api::diag::Diagnostic> {
    let gates: Vec<NodeId> = ir
        .nodes_of(m)
        .into_iter()
        .filter(|&n| is_gate(ir, n))
        .collect();
    // The reads of each gate: its uses as a fanin and as an output of the cut.
    let mut reads: Vec<u32> = vec![0; gates.len()];
    let index = |n: NodeId| gates.binary_search_by_key(&n.raw(), |g| g.raw()).ok();
    for &g in &gates {
        for f in ir.fanins(g) {
            if let Some(i) = index(f.node()) {
                reads[i] += 1;
            }
        }
    }
    for (_, l) in comb_cut(ir, m).outputs {
        if let Some(i) = index(l.node()) {
            reads[i] += 1;
        }
    }
    let reads_of = |n: u32| index(NodeId::new(n)).map_or(0, |i| reads[i]);
    let blocks: Vec<&[NodeId]> = gates.chunks(BLOCK).collect();
    let found: Vec<Vec<Shape>> = try_map(&blocks, |_, block| {
        Ok(block
            .iter()
            .filter_map(|&g| shape_at(ir, g, &reads_of))
            .collect())
    })?;
    // Serial and small: one entry per shape. Shapes that overlap give way to the lower root.
    let mut has_cell: BTreeMap<u64, bool> = BTreeMap::new();
    let mut taken: BTreeSet<u32> = BTreeSet::new();
    for s in found.into_iter().flatten() {
        let ok = *has_cell
            .entry(s.tt)
            .or_insert_with(|| !lib.matches(s.tt, 6).is_empty());
        if ok && s.gates.iter().all(|g| !taken.contains(g)) {
            taken.extend(s.gates);
        }
    }
    Ok(taken)
}
