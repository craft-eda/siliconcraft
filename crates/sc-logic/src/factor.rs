//! Algebraic factoring of a cover into a graph of AND nodes, ported from ABC `Kit_SopFactor`.
//!
//! Source: ABC `src/bool/kit/kitFactor.c` (`Kit_SopFactor`, `Kit_SopFactor_rec`,
//! `Kit_SopFactorLF_rec`, `Kit_SopFactorTrivial*`), `kitSop.c` (division, the quick divisor by
//! a level-zero kernel, the literal counts), `kitGraph.c` (`Kit_GraphAddNodeAnd`,
//! `Kit_GraphAddNodeOr`, `Kit_TruthToGraph`), all of `berkeley-abc/abc` at
//! `bd23a971519f70b1a8dbb8d0a2c0574eeb69af69`. The recursion is the quick factoring of
//! Brayton, Rudell, Sangiovanni-Vincentelli and Wang, "MIS: a multiple-level logic optimization
//! system", IEEE TCAD 1987, in the pseudo code of Hachtel and Somenzi, "Logic synthesis and
//! verification algorithms", Kluwer 1996, p. 432. Kitty `isop.hpp` and mockturtle
//! `node_resynthesis/sop_factoring.hpp` factor with the same method on other data; this is the
//! one copy.
//!
//! The graph is the decomposition graph of ABC (`Kit_Graph_t`, the `Dec_Graph_t` of the
//! rewriting passes): leaves first, then AND nodes in creation order. An OR is an AND of the
//! complemented edges whose edge is complemented. A cover is a list of cubes of
//! [`crate::isop`] with the positive and negative bits exchanged (as `Kit_SopCreateInverse`
//! does) so that bit `2k` is the positive literal of variable `k` and bit `2k + 1` the
//! negative one; bit 31 marks a cube in the division and is why 15 variables is the limit.
//!
//! Invariant the source relies on and that holds for a cover from ISOP: no cube is empty in a
//! cover with more than one cube (no cube contains another).

use crate::dec::DecShape;
use crate::isop::{Cube, isop};
use crate::tt::Tt;

/// An edge of the graph: a node (the leaves first) and a complement bit.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct DecEdge {
    /// The node: below `num_leaves` a leaf, else an AND node.
    pub node: u32,
    /// Whether the edge is complemented.
    pub compl: bool,
}

/// A decomposition graph (`Kit_Graph_t`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecGraph {
    /// The number of leaves.
    pub leaves: u32,
    /// The AND nodes in creation order; node `leaves + k` is `nodes[k]`.
    pub nodes: Vec<[DecEdge; 2]>,
    /// The root edge.
    pub root: DecEdge,
    /// The graph is a constant (the root complement says which: 1 is the constant 1).
    pub konst: bool,
}

impl DecGraph {
    fn new(leaves: u32) -> DecGraph {
        DecGraph {
            leaves,
            nodes: Vec::new(),
            root: DecEdge {
                node: 0,
                compl: false,
            },
            konst: false,
        }
    }

    /// The constant 0 (`Kit_GraphCreateConst0`).
    #[must_use]
    pub fn const0() -> DecGraph {
        DecGraph {
            konst: true,
            root: DecEdge {
                node: 0,
                compl: true,
            },
            ..DecGraph::new(0)
        }
    }

    /// The constant 1 (`Kit_GraphCreateConst1`).
    #[must_use]
    pub fn const1() -> DecGraph {
        DecGraph {
            konst: true,
            ..DecGraph::new(0)
        }
    }

    fn add_and(&mut self, a: DecEdge, b: DecEdge) -> DecEdge {
        self.nodes.push([a, b]);
        DecEdge {
            node: self.leaves + u32::try_from(self.nodes.len()).unwrap_or(u32::MAX) - 1,
            compl: false,
        }
    }

    /// `Kit_GraphAddNodeOr`: an AND of the complemented edges, complemented.
    fn add_or(&mut self, a: DecEdge, b: DecEdge) -> DecEdge {
        let n = self.add_and(
            DecEdge {
                node: a.node,
                compl: !a.compl,
            },
            DecEdge {
                node: b.node,
                compl: !b.compl,
            },
        );
        DecEdge {
            node: n.node,
            compl: true,
        }
    }

    /// The number of AND nodes.
    #[must_use]
    pub fn num_nodes(&self) -> usize {
        self.nodes.len()
    }

    /// The function over the leaves (`Kit_GraphToTruth` for any number of leaves).
    #[must_use]
    pub fn truth(&self) -> Tt {
        let n = u8::try_from(self.leaves).unwrap_or(u8::MAX);
        if self.konst {
            return if self.root.compl {
                Tt::zero(n)
            } else {
                Tt::one(n)
            };
        }
        let mut t: Vec<Tt> = (0..n).map(|i| Tt::var(n, i)).collect();
        for [a, b] in &self.nodes {
            let ta = if a.compl {
                !t[a.node as usize].clone()
            } else {
                t[a.node as usize].clone()
            };
            let tb = if b.compl {
                !t[b.node as usize].clone()
            } else {
                t[b.node as usize].clone()
            };
            t.push(&ta & &tb);
        }
        let r = t[self.root.node as usize].clone();
        if self.root.compl { !r } else { r }
    }
}

impl DecShape for DecGraph {
    fn num_leaves(&self) -> usize {
        self.leaves as usize
    }
    fn is_const(&self) -> bool {
        self.konst
    }
    fn root(&self) -> (usize, bool) {
        (self.root.node as usize, self.root.compl)
    }
    fn num_and(&self) -> usize {
        self.nodes.len()
    }
    fn and_edges(&self, k: usize) -> [(usize, bool); 2] {
        let [a, b] = self.nodes[k];
        [(a.node as usize, a.compl), (b.node as usize, b.compl)]
    }
}

fn has(c: Cube, i: u32) -> bool {
    c & (1 << i) != 0
}
fn contains(large: Cube, small: Cube) -> bool {
    large & small == small
}
fn sharp(c: Cube, mask: Cube) -> Cube {
    c & !mask
}
const MARK: Cube = 1 << 31;

/// `Kit_SopCreateInverse`: positive and negative literal bits exchanged for the variables a cube
/// reads.
fn inverse(c: Cube) -> Cube {
    let mut m = (c | (c >> 1)) & 0x5555_5555;
    m |= m << 1;
    c ^ m
}

/// `Kit_SopDivideByCube`.
fn divide_by_cube(sop: &[Cube], div: Cube) -> (Vec<Cube>, Vec<Cube>) {
    let (mut quo, mut rem) = (Vec::new(), Vec::new());
    for &c in sop {
        if contains(c, div) {
            quo.push(sharp(c, div));
        } else {
            rem.push(c);
        }
    }
    (quo, rem)
}

/// `Kit_SopDivideInternal`: the quotient and the remainder of `sop` by the cover `div`. The
/// cubes of the cover are marked while they are taken and unmarked at the end.
fn divide(sop: &mut [Cube], div: &[Cube]) -> (Vec<Cube>, Vec<Cube>) {
    debug_assert!(sop.len() >= div.len());
    if div.len() == 1 {
        return divide_by_cube(sop, div[0]);
    }
    let mut quo = Vec::new();
    let find = |sop: &[Cube], d: Cube, q: Cube| {
        sop.iter()
            .position(|&c| c & MARK == 0 && contains(c, d) && q == sharp(c, d))
    };
    for i in 0..sop.len() {
        let c = sop[i];
        if c & MARK != 0 {
            continue;
        }
        let Some(k) = div.iter().position(|&d| contains(c, d)) else {
            continue;
        };
        let q = sharp(c, div[k]);
        let all = div
            .iter()
            .enumerate()
            .all(|(k2, &d2)| k2 == k || find(sop, d2, q).is_some());
        if !all {
            continue;
        }
        quo.push(q);
        sop[i] = c | MARK;
        for (k2, &d2) in div.iter().enumerate() {
            if k2 == k {
                continue;
            }
            if let Some(i2) = find(sop, d2, q) {
                sop[i2] |= MARK;
            }
        }
    }
    let mut rem = Vec::new();
    for c in sop.iter_mut() {
        if *c & MARK == 0 {
            rem.push(*c);
        } else {
            *c &= !MARK;
        }
    }
    (quo, rem)
}

fn common_cube(sop: &[Cube]) -> Cube {
    sop.iter().fold(!0, |m, &c| m & c)
}

/// `Kit_SopMakeCubeFree`.
fn make_cube_free(sop: &mut [Cube]) {
    let m = common_cube(sop);
    if m == 0 {
        return;
    }
    for c in sop.iter_mut() {
        *c = sharp(*c, m);
    }
}

/// How many cubes read each literal, in one pass (the literals of `n_lits <= 30` bits).
fn lit_counts(sop: &[Cube]) -> [u32; 32] {
    let mut n = [0u32; 32];
    for &c in sop {
        let mut m = c & !MARK;
        while m != 0 {
            n[m.trailing_zeros() as usize] += 1;
            m &= m - 1;
        }
    }
    n
}

/// `Kit_SopAnyLiteral`: whether a literal occurs more than once.
fn any_literal(sop: &[Cube], n_lits: u32) -> bool {
    lit_counts(sop)[..n_lits as usize].iter().any(|&n| n > 1)
}

/// `Kit_SopWorstLiteral`: the first of the least often occurring literals among those that
/// occur more than once.
fn worst_literal(sop: &[Cube], n_lits: u32) -> Option<u32> {
    let counts = lit_counts(sop);
    let mut best: Option<(u32, u32)> = None;
    for i in 0..n_lits {
        let n = counts[i as usize];
        if n < 2 {
            continue;
        }
        if best.is_none_or(|(m, _)| m > n) {
            best = Some((n, i));
        }
    }
    best.map(|(_, i)| i)
}

/// `Kit_SopBestLiteral`: the first of the most often occurring literals of `mask` among those
/// that occur more than once.
fn best_literal(sop: &[Cube], n_lits: u32, mask: Cube) -> Option<u32> {
    let counts = lit_counts(sop);
    let mut best: Option<(u32, u32)> = None;
    for i in 0..n_lits {
        if !has(mask, i) {
            continue;
        }
        let n = counts[i as usize];
        if n < 2 {
            continue;
        }
        if best.is_none_or(|(m, _)| m < n) {
            best = Some((n, i));
        }
    }
    best.map(|(_, i)| i)
}

/// `Kit_SopDivisorZeroKernel_rec`: reduces `sop` to a level-zero kernel.
fn zero_kernel(sop: &mut Vec<Cube>, n_lits: u32) {
    while let Some(l) = worst_literal(sop, n_lits) {
        // `Kit_SopDivideByLiteralQuo`
        let kept: Vec<Cube> = sop
            .iter()
            .filter(|&&c| has(c, l))
            .map(|&c| c & !(1 << l))
            .collect();
        *sop = kept;
        make_cube_free(sop);
    }
}

/// `Kit_SopDivisor`: the quick divisor, `None` when there is no divisor but the trivial ones.
fn divisor(sop: &[Cube], n_lits: u32) -> Option<Vec<Cube>> {
    if sop.len() <= 1 || !any_literal(sop, n_lits) {
        return None;
    }
    let mut d = sop.to_vec();
    zero_kernel(&mut d, n_lits);
    Some(d)
}

/// `Kit_SopFactorTrivialCube_rec`: the AND tree of the literals of `cube` in `[start, end)`,
/// split in halves (the smaller half first).
fn trivial_cube(g: &mut DecGraph, cube: Cube, start: u32, end: u32) -> DecEdge {
    // The literals of the cube in `[start, end)` are the set bits of `m`, in order.
    let range = if end >= 32 { !0u32 } else { (1u32 << end) - 1 } & (!0u32 << start);
    let m = cube & range;
    let n = m.count_ones();
    if n == 1 {
        let l = m.trailing_zeros();
        return DecEdge {
            node: l / 2,
            compl: l % 2 == 1,
        };
    }
    // The literal at place `n / 2` splits the range.
    let mut t = m;
    for _ in 0..n / 2 {
        t &= t - 1;
    }
    let split = t.trailing_zeros();
    let e1 = trivial_cube(g, cube, start, split);
    let e2 = trivial_cube(g, cube, split, end);
    g.add_and(e1, e2)
}

/// `Kit_SopFactorTrivial_rec`: the OR tree of the cubes, split in halves.
fn trivial(g: &mut DecGraph, cubes: &[Cube], n_lits: u32) -> DecEdge {
    if cubes.len() == 1 {
        return trivial_cube(g, cubes[0], 0, n_lits);
    }
    let h = cubes.len() / 2;
    let e1 = trivial(g, &cubes[..h], n_lits);
    let e2 = trivial(g, &cubes[h..], n_lits);
    g.add_or(e1, e2)
}

/// `Kit_SopFactorLF_rec`: factors by the best literal of the simple cube.
fn factor_lf(g: &mut DecGraph, sop: &mut [Cube], simple: Cube, n_lits: u32) -> DecEdge {
    let Some(l) = best_literal(sop, n_lits, simple) else {
        // The source takes literal -1 here. A cover without a repeated literal in the cube
        // does not reach this point (the quotient cube comes from a repeated literal).
        debug_assert!(false, "no literal occurs twice");
        return trivial(g, sop, n_lits);
    };
    let (mut quo, rem) = divide_by_cube(sop, 1 << l);
    let e_div = trivial_cube(g, 1 << l, 0, n_lits);
    let e_quo = factor_rec(g, &mut quo, n_lits);
    let e_and = g.add_and(e_div, e_quo);
    if rem.is_empty() {
        return e_and;
    }
    let mut rem = rem;
    let e_rem = factor_rec(g, &mut rem, n_lits);
    g.add_or(e_and, e_rem)
}

/// `Kit_SopFactor_rec`.
fn factor_rec(g: &mut DecGraph, sop: &mut [Cube], n_lits: u32) -> DecEdge {
    let Some(div) = divisor(sop, n_lits) else {
        return trivial(g, sop, n_lits);
    };
    let (mut quo, _) = divide(sop, &div);
    if quo.len() == 1 {
        let q = quo[0];
        return factor_lf(g, sop, q, n_lits);
    }
    make_cube_free(&mut quo);
    let (mut div2, mut rem) = divide(sop, &quo);
    if common_cube(&div2) == 0 {
        let e_div = factor_rec(g, &mut div2, n_lits);
        let e_quo = factor_rec(g, &mut quo, n_lits);
        let e_and = g.add_and(e_div, e_quo);
        if rem.is_empty() {
            return e_and;
        }
        let e_rem = factor_rec(g, &mut rem, n_lits);
        return g.add_or(e_and, e_rem);
    }
    let com = common_cube(&div2);
    factor_lf(g, sop, com, n_lits)
}

/// `Kit_SopFactor`: the factored form of a cover (cubes as of [`crate::isop`]) of `n` variables;
/// `complemented` complements the root.
///
/// # Panics
/// With 16 or more variables.
#[must_use]
pub fn factor(cover: &[Cube], complemented: bool, n: u8) -> DecGraph {
    assert!(
        n < 16,
        "{n} variables: the division marks cubes with bit 31"
    );
    if cover.is_empty() {
        return DecGraph {
            leaves: u32::from(n),
            ..DecGraph::const0()
        };
    }
    if cover.len() == 1 && cover[0] == 0 {
        return DecGraph {
            leaves: u32::from(n),
            ..DecGraph::const1()
        };
    }
    let mut sop: Vec<Cube> = cover.iter().map(|&c| inverse(c)).collect();
    let mut g = DecGraph::new(u32::from(n));
    let root = factor_rec(&mut g, &mut sop, 2 * u32::from(n));
    g.root = DecEdge {
        node: root.node,
        compl: root.compl ^ complemented,
    };
    g
}

/// `Kit_TruthToGraph`: the ISOP of `f` (and of its complement, the smaller taken), factored.
/// `None` when the ISOP runs out of its memory or has more than 65536 cubes, as in the source.
///
/// # Panics
/// With 16 or more variables.
#[must_use]
pub fn truth_to_graph(f: &Tt) -> Option<DecGraph> {
    let r = isop(f, true)?;
    if r.cubes.len() > 1 << 16 {
        return None;
    }
    Some(factor(&r.cubes, r.complemented, f.num_vars()))
}
