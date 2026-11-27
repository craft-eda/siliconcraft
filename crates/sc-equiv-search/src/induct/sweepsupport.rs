//! The latch support of the nodes of a swept graph, restricted to a set of words (diagnostics
//! only: nothing here changes what a sweep does).
//!
//! The caller names the words: a map from a latch index to a word number (a register, say).
//! The support of a node is the set of words its cone reads, plus two flags: it reads a latch
//! outside the words (`other`) or an input (`input`). A node whose support has neither flag is
//! closed: all its fanins are closed too, so such a node can be simulated and compared from its
//! words alone.
//!
//! [`Support::new`] is one pass over the nodes in their order (inherently ordered, and cheap:
//! a few machine words a node). Memory: `nodes * 8 * ceil((words + 2) / 64)` bytes, and 4 bytes a node for the fanouts. The rows
//! of [`support_rows`] cover the closed nodes only; each costs its own cone, the rows run in
//! parallel in the order of the nodes, and the output is the same at any thread count.
//!
//! A row carries a signature, the values of the node on [`SIM`] words of random patterns of its
//! latches (the same pattern for the same latch in every row), complemented so that the first
//! pattern is 0. Two rows with the same latches and the same signature are the same function
//! unless the patterns missed a difference: the caller proves them with a solver
//! ([`super::probe_lits`]).

use std::collections::{HashMap, HashSet};

use super::step::{GNode, Leaf};
use super::sweeplog::Dump;

/// The random words per node of a signature (64 patterns each).
pub const SIM: usize = 8;

/// The words of every node of a dump.
pub struct Support {
    words: usize,
    stride: usize,
    bits: Vec<u64>,
}

impl Support {
    /// The support of every node of `dump`; `latch_word[k] = w` puts the latch `k` in word `w`
    /// (`w < words`), the other latches count as `other`.
    #[must_use]
    pub fn new(dump: &Dump, latch_word: &HashMap<u32, u32>, words: usize) -> Support {
        let stride = (words + 2).div_ceil(64);
        let mut bits = vec![0u64; dump.nodes.len() * stride];
        let set = |bits: &mut [u64], n: usize, b: usize| bits[n * stride + b / 64] |= 1 << (b % 64);
        for (n, g) in dump.nodes.iter().enumerate() {
            match *g {
                GNode::Zero => {}
                GNode::Leaf(Leaf::Latch(k)) => match latch_word.get(&k) {
                    Some(&w) if (w as usize) < words => set(&mut bits, n, w as usize),
                    _ => set(&mut bits, n, words),
                },
                GNode::Leaf(_) => set(&mut bits, n, words + 1),
                GNode::And(a, b) => {
                    for c in [(a >> 1) as usize, (b >> 1) as usize] {
                        for i in 0..stride {
                            bits[n * stride + i] |= bits[c * stride + i];
                        }
                    }
                }
            }
        }
        Support {
            words,
            stride,
            bits,
        }
    }

    fn get(&self, n: u32, b: usize) -> bool {
        self.bits
            .get(n as usize * self.stride + b / 64)
            .is_some_and(|w| (w >> (b % 64)) & 1 == 1)
    }

    /// Whether the node reads a latch outside the words.
    #[must_use]
    pub fn other(&self, n: u32) -> bool {
        self.get(n, self.words)
    }

    /// Whether the node reads an input.
    #[must_use]
    pub fn input(&self, n: u32) -> bool {
        self.get(n, self.words + 1)
    }

    /// The words the node reads, ascending.
    #[must_use]
    pub fn words_of(&self, n: u32) -> Vec<u32> {
        (0..self.words)
            .filter(|&w| self.get(n, w))
            .map(|w| u32::try_from(w).unwrap_or(u32::MAX))
            .collect()
    }
}

/// One closed node.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct SupportRow {
    /// The node of the region.
    pub node: u32,
    /// The words it reads, ascending.
    pub words: Vec<u32>,
    /// The latches it reads, ascending.
    pub latches: Vec<u32>,
    /// The inputs it reads as `2 * index` (frame 0) or `2 * index + 1` (frame 1), ascending.
    pub inputs: Vec<u32>,
    /// The AND nodes that read the node (0: a root of the graph, or a node the sweep made and
    /// then replaced by the first node of its class).
    pub fanout: u32,
    /// The AND nodes of its cone.
    pub ands: u32,
    /// The depth of its cone.
    pub depth: u32,
    /// The signature, complemented to start with 0.
    pub sig: [u64; SIM],
    /// Whether the signature is of the complement of the node.
    pub inv: bool,
}

/// The code of an input leaf: `2 * index`, plus 1 for frame 1 (a latch has none).
fn input_code(l: Leaf) -> u32 {
    match l {
        Leaf::In0(k) => 2 * k,
        Leaf::In1(k) => 2 * k + 1,
        Leaf::Latch(_) => 0,
    }
}

/// The `w`-th random word of the latch `k` (splitmix64, fixed seed).
fn rand_word(k: u32, w: usize) -> u64 {
    let mut z = (u64::from(k) << 8 | w as u64).wrapping_add(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

/// The rows of the closed nodes of `dump` that read between 1 and `max_words` words and have at
/// least `min_ands` AND nodes in their cone, in node order. With `allow_inputs` a node that
/// reads inputs is closed too (the inputs get random patterns like the latches, and the row
/// lists them in `inputs`).
#[must_use]
#[allow(
    clippy::many_single_char_names,
    clippy::too_many_lines,
    clippy::implicit_hasher
)]
pub fn support_rows(
    dump: &Dump,
    latch_word: &HashMap<u32, u32>,
    words: usize,
    max_words: usize,
    min_ands: u32,
    allow_inputs: bool,
) -> Vec<SupportRow> {
    let sup = Support::new(dump, latch_word, words);
    let n = dump.nodes.len();
    let mut fanout = vec![0u32; n];
    for g in &dump.nodes {
        if let GNode::And(a, b) = *g {
            fanout[(a >> 1) as usize] += 1;
            fanout[(b >> 1) as usize] += 1;
        }
    }
    // Signatures and depths of the closed nodes only (their fanins are closed too).
    let mut sig: HashMap<u32, [u64; SIM]> = HashMap::new();
    let mut depth: HashMap<u32, u32> = HashMap::new();
    let mut closed = Vec::new();
    for i in 0..n {
        let id = u32::try_from(i).unwrap_or(u32::MAX);
        if sup.other(id) || (sup.input(id) && !allow_inputs) {
            continue;
        }
        match dump.nodes[i] {
            GNode::Zero => {
                sig.insert(id, [0; SIM]);
            }
            GNode::Leaf(Leaf::Latch(k)) => {
                let mut s = [0; SIM];
                for (w, v) in s.iter_mut().enumerate() {
                    *v = rand_word(k, w);
                }
                sig.insert(id, s);
            }
            GNode::Leaf(l) => {
                let code = input_code(l);
                let mut s = [0; SIM];
                for (w, v) in s.iter_mut().enumerate() {
                    *v = rand_word(code | 0x8000_0000, w);
                }
                sig.insert(id, s);
            }
            GNode::And(a, b) => {
                let get = |l: u32| {
                    let s = sig.get(&(l >> 1)).copied().unwrap_or([0; SIM]);
                    let m = if l & 1 == 1 { u64::MAX } else { 0 };
                    s.map(|v| v ^ m)
                };
                let (sa, sb) = (get(a), get(b));
                let mut s = [0; SIM];
                for w in 0..SIM {
                    s[w] = sa[w] & sb[w];
                }
                sig.insert(id, s);
                let d = |l: u32| depth.get(&(l >> 1)).copied().unwrap_or(0);
                depth.insert(id, 1 + d(a).max(d(b)));
                let nw = sup.words_of(id).len();
                if (1..=max_words).contains(&nw) {
                    closed.push(id);
                }
            }
        }
    }
    let rows = sc_kernel::try_map_costed(
        &closed,
        |_| 1,
        |_, &id| {
            let mut seen: HashSet<u32> = HashSet::new();
            let mut stack = vec![id];
            let mut ands = 0u32;
            let mut latches = Vec::new();
            let mut inputs = Vec::new();
            while let Some(c) = stack.pop() {
                if !seen.insert(c) {
                    continue;
                }
                match dump.nodes[c as usize] {
                    GNode::And(a, b) => {
                        ands += 1;
                        stack.push(a >> 1);
                        stack.push(b >> 1);
                    }
                    GNode::Leaf(Leaf::Latch(k)) => latches.push(k),
                    GNode::Leaf(l) => inputs.push(input_code(l)),
                    GNode::Zero => {}
                }
            }
            latches.sort_unstable();
            inputs.sort_unstable();
            let mut s = sig.get(&id).copied().unwrap_or([0; SIM]);
            let inv = s[0] & 1 == 1;
            if inv {
                s = s.map(|v| !v);
            }
            Ok((ands >= min_ands).then(|| SupportRow {
                node: id,
                words: sup.words_of(id),
                latches,
                inputs,
                fanout: fanout[id as usize],
                ands,
                depth: depth.get(&id).copied().unwrap_or(0),
                sig: s,
                inv,
            }))
        },
    );
    rows.unwrap_or_default().into_iter().flatten().collect()
}

/// The latches read by the cone of `node`, ascending.
#[must_use]
pub fn cone_latches(dump: &Dump, node: u32) -> Vec<u32> {
    let mut seen: HashSet<u32> = HashSet::new();
    let mut stack = vec![node];
    let mut out = Vec::new();
    while let Some(c) = stack.pop() {
        if !seen.insert(c) {
            continue;
        }
        match dump.nodes.get(c as usize) {
            Some(GNode::And(a, b)) => {
                stack.push(a >> 1);
                stack.push(b >> 1);
            }
            Some(GNode::Leaf(Leaf::Latch(k))) => out.push(*k),
            _ => {}
        }
    }
    out.sort_unstable();
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;
    use crate::induct::{SweepEnd, parse_dump, write_dump};

    /// Latches 0, 1 (word 0), 2 (word 1), 3 (outside) are nodes 1 to 4, the input node 5; node
    /// 6 = l0 & l1, 7 = l0 & l2, 8 = l0 & l3, 9 = l0 & in, 10 = l0 & !l1, 11 = !l0 & l1 and
    /// 12 = their nor (an xnor of l0 and l1).
    fn dump() -> Dump {
        let nodes = vec![
            GNode::Zero,
            GNode::Leaf(Leaf::Latch(0)),
            GNode::Leaf(Leaf::Latch(1)),
            GNode::Leaf(Leaf::Latch(2)),
            GNode::Leaf(Leaf::Latch(3)),
            GNode::Leaf(Leaf::In0(0)),
            GNode::And(2, 4),
            GNode::And(2, 6),
            GNode::And(2, 8),
            GNode::And(2, 10),
            GNode::And(2, 5),
            GNode::And(3, 4),
            GNode::And(21, 23),
        ];
        let end = SweepEnd {
            loop_no: 1,
            round: 1,
            reset: false,
            complete: true,
            limit: 100,
            item_conflicts: 1000,
            nodes: &nodes,
            pairs: &[],
        };
        let mut v = Vec::new();
        write_dump(&end, &mut v).unwrap();
        parse_dump(&v).unwrap()
    }

    fn words() -> HashMap<u32, u32> {
        HashMap::from([(0, 0), (1, 0), (2, 1)])
    }

    #[test]
    fn the_support_has_the_words_and_the_two_flags() {
        let d = dump();
        let s = Support::new(&d, &words(), 2);
        assert_eq!(s.words_of(6), vec![0]);
        assert!(!s.other(6) && !s.input(6));
        assert_eq!(s.words_of(7), vec![0, 1]);
        assert!(s.other(8) && !s.input(8));
        assert!(s.input(9));
        // The flags reach the nodes above.
        assert!(!s.other(12));
        assert_eq!(s.words_of(12), vec![0]);
    }

    #[test]
    fn the_rows_are_the_closed_nodes_and_equal_functions_share_a_signature() {
        let d = dump();
        let rows = support_rows(&d, &words(), 2, 2, 1, false);
        let ids: Vec<u32> = rows.iter().map(|r| r.node).collect();
        // 8 reads an outside latch and 9 an input, so they are not rows.
        assert_eq!(ids, vec![6, 7, 10, 11, 12]);
        let r6 = &rows[0];
        assert_eq!(r6.latches, vec![0, 1]);
        assert_eq!((r6.ands, r6.depth), (1, 1));
        assert_eq!(rows[1].words, vec![0, 1]);
        // Node 10 is read by the xnor, node 6 by nothing.
        assert_eq!((r6.fanout, rows[2].fanout, rows[4].fanout), (0, 1, 0));
        // With inputs allowed, node 9 (l0 & input) is a row too, listing the input.
        let with = support_rows(&d, &words(), 2, 2, 1, true);
        let r9 = with.iter().find(|r| r.node == 9).unwrap();
        assert_eq!((r9.latches.clone(), r9.inputs.clone()), (vec![0], vec![0]));
        assert!(with.iter().all(|r| r.node != 8));
        // The xnor: a different signature from the and, with the same latches.
        assert_eq!(rows[4].latches, vec![0, 1]);
        assert_ne!(rows[4].sig, rows[0].sig);
        // min_ands filters the one-gate nodes.
        let big = support_rows(&d, &words(), 2, 2, 3, false);
        assert_eq!(big.iter().map(|r| r.node).collect::<Vec<_>>(), vec![12]);
        // max_words filters the two-word node.
        let one = support_rows(&d, &words(), 2, 1, 1, false);
        assert!(one.iter().all(|r| r.words.len() == 1));
    }

    #[test]
    fn the_solver_separates_equal_functions_from_different_ones() {
        let d = dump();
        // Node 12 is the xnor; its complement differs everywhere, and the node against its own
        // literal is the same.
        let r = crate::induct::probe_lits(&d, &[(24, 25), (24, 24), (12, 14)], &[100]);
        assert_eq!(r[0][0].0, "sat");
        assert_eq!(r[1][0].0, "unsat");
        // l0 & l1 against l0 & l2.
        assert_eq!(r[2][0].0, "sat");
    }

    #[test]
    fn cone_latches_lists_the_latch_leaves() {
        let d = dump();
        assert_eq!(cone_latches(&d, 7), vec![0, 2]);
        assert_eq!(cone_latches(&d, 8), vec![0, 3]);
    }
}
