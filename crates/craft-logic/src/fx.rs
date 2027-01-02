//! Fast extraction of common divisors across the nodes of a network of sums of products.
//!
//! **Method.** Rajski and Vasudevamurthy, "The testability-preserving concurrent decomposition
//! and factorization of Boolean expressions", IEEE TCAD 1992: the divisors are restricted to
//! single cubes of two literals and to cube-free sums of two cubes, so that every candidate is
//! found by looking at one cube or at one pair of cubes of a node, and the best one is extracted
//! greedily with the candidates of the changed cubes updated in place. The value of a divisor is
//! the number of literals its extraction saves, the measure of the algebraic extraction of
//! Brayton, Rudell, Sangiovanni-Vincentelli and Wang, "MIS: a multiple-level logic optimization
//! system", IEEE TCAD 1987.
//!
//! **Divisors.** A cube is a sorted list of literals (`2 * variable + complement`). A pair of
//! cubes `A`, `B` of one node with the common part `b` gives the divisor `(A - b) + (B - b)`;
//! extracting it replaces the two cubes by `b * d`. A pair of literals of one cube gives the
//! divisor `x * y`; extracting it replaces the two literals by one. A sum of two single literals
//! `x + y` is the complement of the cube `!x * !y`, so both are one divisor (the key is the
//! cube) and a use of the sum reads the complement of the new node. The saving of an occurrence
//! is `|b| + |d| - 1` literals for a sum (`|d|` the literals of the divisor) and 1 for a cube;
//! the new node costs `|d|`. The divisor with the largest saving above 0 is taken, the oldest
//! one first among equals; divisors are numbered in the order they are first seen, which is a
//! function of the network alone.
//!
//! **Parallel and serial parts.** The nodes are cut into parts of [`PART_NODES`] nodes in node
//! order (never by the thread count). Each part is extracted on its own, in parallel, with new
//! nodes numbered inside the part; the parts are then joined in part order and the new nodes
//! numbered again, part after part. A divisor is therefore shared inside a part only; two parts
//! that find the same divisor make two nodes with the same function, which the hashed
//! construction of the AIG merges. Inside a part the extraction is serial: every extraction
//! changes the cubes that the next choice reads, which is the method. The join is serial and
//! costs the cubes it copies.
//!
//! **Cost.** A part holds its cubes, one record for each occurrence of a candidate and one for
//! each candidate: for nodes of four inputs at most 28 pairs of cubes and 6 pairs of literals a
//! cube. Nothing is sized by the design.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    reason = "variables, cubes and candidates of one job are counted in u32, literals of a cube in i64"
)]

use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap};

use craft_kernel::map_range;

/// The nodes of one part of the extraction.
pub(crate) const PART_NODES: usize = 1 << 14;

/// The most literals of a sum of two cubes that is a candidate.
const MAX_SUM_LITS: usize = 6;

/// A node: the sum of its cubes, complemented when `compl`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct SopNode {
    /// The cubes; each is a sorted list of literals. No cube is the constant 0; the empty cube
    /// is the constant 1.
    pub cubes: Vec<Vec<u32>>,
    /// The node is the complement of the sum.
    pub compl: bool,
}

/// A network of sums of products. Variable `v` is input `v` below `n_in`, else node `v - n_in`;
/// a literal is `2 * v + complement`. A node reads inputs and other nodes, with no loop.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct SopNet {
    /// The inputs.
    pub n_in: u32,
    /// The nodes.
    pub nodes: Vec<SopNode>,
}

/// What an extraction did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct FxStats {
    /// The divisors extracted (nodes added).
    pub divisors: u64,
    /// The literals of the cubes before.
    pub lits_before: u64,
    /// The literals of the cubes after, the new nodes included.
    pub lits_after: u64,
}

/// A candidate: the cube `x * y`, or the sum of two cubes with no common literal.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Key {
    Cube(u32, u32),
    Sum(Vec<u32>, Vec<u32>),
}

const NONE: u32 = u32::MAX;

struct CubeRec {
    node: u32,
    lits: Vec<u32>,
    alive: bool,
    occs: Vec<u32>,
}

struct Occ {
    div: u32,
    a: u32,
    /// The second cube of a pair, [`NONE`] for a pair of literals of `a`.
    b: u32,
    amount: i64,
    alive: bool,
}

struct Div {
    key: Key,
    cost: i64,
    sum: i64,
    occs: Vec<u32>,
}

/// The extraction of one part.
struct Part {
    cubes: Vec<CubeRec>,
    /// The live cubes of each node of the part, then of each new node.
    node_cubes: Vec<Vec<u32>>,
    divs: Vec<Div>,
    index: BTreeMap<Key, u32>,
    occs: Vec<Occ>,
    heap: BinaryHeap<(i64, Reverse<u32>, i64)>,
    least: bool,
    /// The occurrences of a cube that is being added: key, cost, cubes and saving.
    pending: Vec<(Key, i64, u32, u32, i64)>,
}

/// The common literals of two sorted cubes and what each has beyond them.
fn split(a: &[u32], b: &[u32]) -> (usize, Vec<u32>, Vec<u32>) {
    let (mut i, mut j, mut common) = (0, 0, 0);
    let (mut ra, mut rb) = (Vec::new(), Vec::new());
    while i < a.len() || j < b.len() {
        match (a.get(i), b.get(j)) {
            (Some(&x), Some(&y)) if x == y => {
                common += 1;
                i += 1;
                j += 1;
            }
            (Some(&x), Some(&y)) if x < y => {
                ra.push(x);
                i += 1;
            }
            (Some(&x), None) => {
                ra.push(x);
                i += 1;
            }
            (_, Some(&y)) => {
                rb.push(y);
                j += 1;
            }
            (None, None) => break,
        }
    }
    (common, ra, rb)
}

impl Part {
    fn weight(&self, d: u32) -> i64 {
        let d = &self.divs[d as usize];
        d.sum - d.cost
    }

    fn push(&mut self, d: u32) {
        let w = self.weight(d);
        let score = if !self.least {
            w
        } else if w > 0 {
            -w
        } else {
            i64::MIN
        };
        self.heap.push((score, Reverse(d), w));
    }

    fn occurrence(&mut self, key: Key, cost: i64, a: u32, b: u32, amount: i64) {
        let next = self.divs.len() as u32;
        let d = *self.index.entry(key.clone()).or_insert(next);
        if d == next {
            self.divs.push(Div {
                key,
                cost,
                sum: 0,
                occs: Vec::new(),
            });
        }
        let o = self.occs.len() as u32;
        self.occs.push(Occ {
            div: d,
            a,
            b,
            amount,
            alive: true,
        });
        self.divs[d as usize].occs.push(o);
        self.divs[d as usize].sum += amount;
        self.cubes[a as usize].occs.push(o);
        if b != NONE {
            self.cubes[b as usize].occs.push(o);
        }
        self.push(d);
    }

    /// Adds the cube `lits` to `node` and counts its candidates. A cube the node has is not
    /// added twice.
    fn add_cube(&mut self, node: u32, lits: Vec<u32>) {
        let others = self.node_cubes[node as usize].clone();
        if others.iter().any(|&c| self.cubes[c as usize].lits == lits) {
            return;
        }
        let id = self.cubes.len() as u32;
        for i in 0..lits.len() {
            for j in i + 1..lits.len() {
                self.pending
                    .push((Key::Cube(lits[i], lits[j]), 2, id, NONE, 1));
            }
        }
        for &c in &others {
            let (common, mine, theirs) = split(&lits, &self.cubes[c as usize].lits);
            if mine.is_empty() || theirs.is_empty() || mine.len() + theirs.len() > MAX_SUM_LITS {
                continue;
            }
            let common = common as i64;
            if mine.len() == 1 && theirs.len() == 1 {
                let (x, y) = (mine[0] ^ 1, theirs[0] ^ 1);
                if x == y ^ 1 {
                    continue;
                }
                self.pending
                    .push((Key::Cube(x.min(y), x.max(y)), 2, id, c, common + 1));
            } else {
                let size = (mine.len() + theirs.len()) as i64;
                let (lo, hi) = if mine <= theirs {
                    (mine, theirs)
                } else {
                    (theirs, mine)
                };
                self.pending
                    .push((Key::Sum(lo, hi), size, id, c, common + size - 1));
            }
        }
        self.cubes.push(CubeRec {
            node,
            lits,
            alive: true,
            occs: Vec::new(),
        });
        self.node_cubes[node as usize].push(id);
        for (key, cost, a, b, amount) in std::mem::take(&mut self.pending) {
            self.occurrence(key, cost, a, b, amount);
        }
    }

    fn kill(&mut self, c: u32) {
        let rec = &mut self.cubes[c as usize];
        rec.alive = false;
        let node = rec.node;
        let occs = std::mem::take(&mut rec.occs);
        self.node_cubes[node as usize].retain(|&x| x != c);
        for o in occs {
            let occ = &mut self.occs[o as usize];
            if occ.alive {
                occ.alive = false;
                let d = occ.div;
                self.divs[d as usize].sum -= occ.amount;
                self.push(d);
            }
        }
    }

    /// Extracts divisor `d` as the new variable `var`.
    fn extract(&mut self, d: u32, var: u32) {
        let key = self.divs[d as usize].key.clone();
        let occs = self.divs[d as usize].occs.clone();
        let new_node = self.node_cubes.len() as u32;
        self.node_cubes.push(Vec::new());
        for o in occs {
            let (alive, a, b) = {
                let occ = &self.occs[o as usize];
                (occ.alive, occ.a, occ.b)
            };
            if !alive {
                continue;
            }
            let node = self.cubes[a as usize].node;
            let cube = &self.cubes[a as usize].lits;
            let mut lits: Vec<u32> = if b == NONE {
                // a pair of literals of the cube: the cube without them
                let (x, y) = match key {
                    Key::Cube(x, y) => (x, y),
                    Key::Sum(..) => (NONE, NONE),
                };
                cube.iter().copied().filter(|&l| l != x && l != y).collect()
            } else {
                // a pair of cubes: what they have in common
                let other = &self.cubes[b as usize].lits;
                cube.iter()
                    .copied()
                    .filter(|l| other.binary_search(l).is_ok())
                    .collect()
            };
            // a use of the sum of two literals reads the complement of the cube
            let compl = matches!(key, Key::Cube(..)) && b != NONE;
            lits.push(2 * var + u32::from(compl));
            lits.sort_unstable();
            self.kill(a);
            if b != NONE {
                self.kill(b);
            }
            self.add_cube(node, lits);
        }
        match key {
            Key::Cube(x, y) => self.add_cube(new_node, vec![x, y]),
            Key::Sum(lo, hi) => {
                self.add_cube(new_node, lo);
                self.add_cube(new_node, hi);
            }
        }
    }
}

/// The result of one part: the cubes of its nodes and the new nodes, whose variables count from
/// the base of the call.
struct PartOut {
    nodes: Vec<Vec<Vec<u32>>>,
    made: Vec<Vec<Vec<u32>>>,
}

fn run_part(nodes: &[SopNode], base: u32, least: bool) -> PartOut {
    let mut part = Part {
        cubes: Vec::new(),
        node_cubes: vec![Vec::new(); nodes.len()],
        divs: Vec::new(),
        index: BTreeMap::new(),
        occs: Vec::new(),
        heap: BinaryHeap::new(),
        least,
        pending: Vec::new(),
    };
    let p = &mut part;
    let mut budget = 0_usize;
    for (k, n) in nodes.iter().enumerate() {
        for c in &n.cubes {
            budget += c.len();
            p.add_cube(k as u32, c.clone());
        }
    }
    let mut made = 0_u32;
    // every extraction saves a literal, so the literals of the part bound the loop
    while (made as usize) < budget {
        let Some((_, Reverse(d), w)) = p.heap.pop() else {
            break;
        };
        if w != p.weight(d) {
            continue;
        }
        if w <= 0 {
            if p.least {
                continue;
            }
            break;
        }
        p.extract(d, base + made);
        made += 1;
    }
    let cubes_of = |p: &Part, k: usize| -> Vec<Vec<u32>> {
        p.node_cubes[k]
            .iter()
            .map(|&c| p.cubes[c as usize].lits.clone())
            .collect()
    };
    PartOut {
        nodes: (0..nodes.len()).map(|k| cubes_of(p, k)).collect(),
        made: (nodes.len()..p.node_cubes.len())
            .map(|k| cubes_of(p, k))
            .collect(),
    }
}

/// Extracts the common divisors of `net` in place: the nodes keep their numbers and the new
/// nodes follow them. With `least` (a fault of the tests) the divisor with the smallest saving
/// above 0 is taken each time, not the one with the largest. `part_nodes` is the size of a part
/// ([`PART_NODES`]; a test sets it small).
pub(crate) fn fast_extract(net: &mut SopNet, least: bool, part_nodes: usize) -> FxStats {
    let lits = |nodes: &[SopNode]| -> u64 {
        nodes
            .iter()
            .flat_map(|n| n.cubes.iter())
            .map(|c| c.len() as u64)
            .sum()
    };
    let mut stats = FxStats {
        lits_before: lits(&net.nodes),
        ..FxStats::default()
    };
    let n = net.nodes.len();
    let base = net.n_in + n as u32;
    let part_nodes = part_nodes.max(1);
    let parts = n.div_ceil(part_nodes);
    let outs: Vec<PartOut> = {
        let nodes = &net.nodes;
        map_range(parts, |p| {
            run_part(
                &nodes[p * part_nodes..((p + 1) * part_nodes).min(n)],
                base,
                least,
            )
        })
    };
    // the join, in part order: the new nodes of a part get the numbers after those of the parts
    // before it
    let mut offset = 0_u32;
    let mut k = 0;
    for out in outs {
        let shift = |c: Vec<u32>| -> Vec<u32> {
            c.into_iter()
                .map(|l| if l >= 2 * base { l + 2 * offset } else { l })
                .collect()
        };
        for cubes in out.nodes {
            net.nodes[k].cubes = cubes.into_iter().map(&shift).collect();
            k += 1;
        }
        let made = out.made.len() as u32;
        for cubes in out.made {
            net.nodes.push(SopNode {
                cubes: cubes.into_iter().map(&shift).collect(),
                compl: false,
            });
        }
        offset += made;
    }
    stats.divisors = u64::from(offset);
    stats.lits_after = lits(&net.nodes);
    stats
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The value of every node on every row of the inputs (at most 6), as one word each.
    fn values(net: &SopNet) -> Vec<u64> {
        fn go(net: &SopNet, v: u32, memo: &mut Vec<Option<u64>>) -> u64 {
            if let Some(x) = memo[v as usize] {
                return x;
            }
            let node = &net.nodes[(v - net.n_in) as usize];
            let mut sum = 0;
            for c in &node.cubes {
                let mut t = u64::MAX;
                for &l in c {
                    let x = go(net, l >> 1, memo);
                    t &= if l & 1 == 0 { x } else { !x };
                }
                sum |= t;
            }
            let x = if node.compl { !sum } else { sum };
            memo[v as usize] = Some(x);
            x
        }
        let mut memo: Vec<Option<u64>> = (0..net.n_in)
            .map(|i| Some((0..64_u64).fold(0, |a, r| a | (((r >> i) & 1) << r))))
            .collect();
        memo.resize(net.n_in as usize + net.nodes.len(), None);
        (net.n_in..net.n_in + net.nodes.len() as u32)
            .map(|v| go(net, v, &mut memo))
            .collect()
    }

    fn net(n_in: u32, nodes: &[&[&[u32]]]) -> SopNet {
        SopNet {
            n_in,
            nodes: nodes
                .iter()
                .map(|n| SopNode {
                    cubes: n.iter().map(|c| c.to_vec()).collect(),
                    compl: false,
                })
                .collect(),
        }
    }

    /// The extraction keeps the function of every node it started with.
    fn extract(mut n: SopNet, least: bool, part: usize) -> (SopNet, FxStats) {
        let before = values(&n);
        let st = fast_extract(&mut n, least, part);
        assert_eq!(values(&n)[..before.len()], before[..]);
        assert_eq!(st.divisors as usize, n.nodes.len() - before.len());
        (n, st)
    }

    // literals of the inputs 0..6: positive 2i, negative 2i + 1
    const A: u32 = 0;
    const B: u32 = 2;
    const C: u32 = 4;
    const D: u32 = 6;
    const E: u32 = 8;
    const F: u32 = 10;

    #[test]
    fn the_cube_with_the_largest_saving_is_extracted_first() {
        // `a b` is in four cubes (saves 2), `c d` in three (saves 1)
        let n = net(
            6,
            &[
                &[&[A, B, E], &[C, D, E + 1]],
                &[&[A, B, F], &[C, D, F + 1]],
                &[&[A, B, E + 1, F + 1], &[A, B, C + 1], &[C, D, A + 1]],
            ],
        );
        let v = 2 * (6 + 3);
        let (best, st) = extract(n.clone(), false, PART_NODES);
        assert_eq!(best.nodes[3].cubes, vec![vec![A, B]]);
        assert_eq!(best.nodes[4].cubes, vec![vec![C, D]]);
        assert_eq!(best.nodes[0].cubes, vec![vec![E, v], vec![E + 1, v + 2]]);
        assert_eq!((st.divisors, st.lits_before, st.lits_after), (2, 22, 19));
        // the fault takes the smaller saving first
        let (least, _) = extract(n, true, PART_NODES);
        assert_eq!(least.nodes[3].cubes, vec![vec![C, D]]);
    }

    #[test]
    fn a_sum_of_two_literals_is_the_complement_of_a_cube() {
        // `a b (c + d)` and `!c !d e`: the node `!c * !d` serves both, complemented in the first
        let n = net(5, &[&[&[A, B, C], &[A, B, D]], &[&[C + 1, D + 1, E]]]);
        let (out, st) = extract(n, false, PART_NODES);
        let v = 2 * (5 + 2);
        assert_eq!(out.nodes[2].cubes, vec![vec![C + 1, D + 1]]);
        assert_eq!(out.nodes[0].cubes, vec![vec![A, B, v + 1]]);
        assert_eq!(out.nodes[1].cubes, vec![vec![E, v]]);
        assert_eq!(st.divisors, 1);
    }

    #[test]
    fn a_sum_of_two_cubes_is_shared_by_two_nodes() {
        // `(a b + c d) e` and `(a b + c d) f`
        let n = net(6, &[&[&[A, B, E], &[C, D, E]], &[&[A, B, F], &[C, D, F]]]);
        let (out, st) = extract(n, false, PART_NODES);
        let v = 2 * (6 + 2);
        assert_eq!(out.nodes[2].cubes, vec![vec![A, B], vec![C, D]]);
        assert_eq!(out.nodes[0].cubes, vec![vec![E, v]]);
        assert_eq!(out.nodes[1].cubes, vec![vec![F, v]]);
        assert_eq!((st.lits_before, st.lits_after), (12, 8));
    }

    #[test]
    fn nothing_is_extracted_when_no_divisor_saves_a_literal() {
        let n = net(4, &[&[&[A, B]], &[&[C, D]], &[&[A, C + 1], &[B + 1, D]]]);
        let (out, st) = extract(n.clone(), false, PART_NODES);
        assert_eq!(out, n);
        assert_eq!(st.divisors, 0);
    }

    #[test]
    fn the_parts_are_extracted_alone_and_joined_in_part_order() {
        // three nodes that share `a b`: one part finds it, three parts of one node do not
        let first: [&[&[u32]]; 3] = [&[&[A, B, C]], &[&[A, B, D]], &[&[A, B, E]]];
        let (one, _) = extract(net(5, &first), false, 3);
        assert_eq!(one.nodes.len(), 4);
        let (alone, _) = extract(net(5, &first), false, 1);
        assert_eq!(alone.nodes.len(), 3);
        // two parts of three nodes: each finds its own divisor with the first new number, and
        // the join numbers them part after part (the variables 11 and 12)
        let six: [&[&[u32]]; 6] = [
            first[0],
            first[1],
            first[2],
            &[&[C, D, A]],
            &[&[C, D, B]],
            &[&[C, D, E]],
        ];
        let (two, st) = extract(net(5, &six), false, 3);
        assert_eq!(st.divisors, 2);
        assert_eq!(two.nodes[6].cubes, vec![vec![A, B]]);
        assert_eq!(two.nodes[7].cubes, vec![vec![C, D]]);
        assert_eq!(two.nodes[0].cubes, vec![vec![C, 2 * 11]]);
        assert_eq!(two.nodes[3].cubes, vec![vec![A, 2 * 12]]);
        // one part of six finds both as well, in the order of their first cube
        let (whole, _) = extract(net(5, &six), false, 6);
        assert_eq!(whole.nodes[6..], two.nodes[6..]);
    }
}
