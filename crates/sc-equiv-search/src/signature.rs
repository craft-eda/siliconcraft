//! The signatures of the random simulation of the miter AIG, and the candidates they propose
//! (untrusted).
//!
//! The simulation is the shared one of [`crate::simulate`]: registers start at their reset
//! values (a free register at random values), take their next-state literal each step, and the
//! inputs are random, 64 lanes per word and one word per round. A signature folds the words of a
//! node over every sampled step in a fixed order, so two nodes with the same values in every lane
//! have the same signature however the rounds are batched; the nodes are hashed in parallel in
//! chunks.
//!
//! Candidates are guesses: they only suggest lemmas to the SAT engines and the certificate
//! checks every answer, so a hash collision or a missed pair costs time, never soundness. The
//! two-valued equivalence of `sc_check` is not used here and is not an oracle for this crate.
//!
//! - Step 0 is the reset step, where a lemma is excused by `first`: it is never sampled.
//! - A gold value literal with an x rail is compared only in the lanes where its x literal is 0.
//!
//! Cost. Pass 1 hashes every latch and gate over all samples (64-bit signature, polarity
//! normalised): linear time and memory in the AIG (16 bytes per node), parallel over chunks of
//! nodes, and one hash-map lookup per node (serial, one pass at the end). A gold
//! node whose x rail was ever 1 cannot be hashed (its don't-care lanes differ from any
//! partner's), so nodes are grouped by x rail and one more pass per rail (at most
//! [`MAX_X_GROUPS`]) hashes every leader and the constant under that rail's valid lanes; a node
//! is then found by hash lookup wherever its partner sits in variable order. Linear in the AIG
//! per rail. Rails beyond the cap and nodes with fewer than 64 valid lane samples propose
//! nothing. Name pairs ([`crate::names`]) cover the register bits these nodes
//! mostly are.

#![allow(
    clippy::cast_possible_truncation,
    reason = "variable numbers and lane numbers fit u32, and a u64 below the length of a vector fits usize"
)]

use std::collections::HashMap;

use crate::candidate::Candidate;
use crate::simulate::{RunKind, SimModel, sample_run};
use sc_equiv_aig::aig::Node;
use sc_equiv_aig::{Aig, Lit, RailMap};
use sc_kernel::for_chunks_mut;
use sc_sim::mix;

/// How many distinct x rails get a masked pass; nodes of further rails propose no lemma.
pub const MAX_X_GROUPS: usize = 16;

/// A node with x lanes needs at least this many valid lane samples to propose a lemma.
const MIN_VALID_LANES: u64 = 64;

/// Nodes per task of the parallel passes.
const CHUNK: usize = 2048;

/// Which nodes the simulation candidates relate.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum SimScope {
    /// Latches only: a latch equal to, opposite to another latch, or constant.
    Latches,
    /// Latches and the AND gates in the transitive fan-in of a latch next state or a bad: the
    /// signal correspondence of van Eijk \[@vaneijk00\] and of `scorr` \[@mishchenko08\],
    /// where the internal equivalences carry the induction of the register ones.
    #[default]
    Cones,
    /// Latches and every AND gate.
    Nodes,
}

/// The variables in the transitive fan-in of the latch next states and the bads, by variable.
/// The gates come after their inputs in variable order, so one backward pass marks them.
/// `O(size)`.
fn cone_marks(aig: &Aig) -> Vec<bool> {
    let n = aig.num_vars() as usize + 1;
    let mut mark = vec![false; n];
    for l in aig.latches() {
        mark[l.next.var() as usize] = true;
    }
    for (_, b) in aig.bads() {
        mark[b.var() as usize] = true;
    }
    for v in (1..n).rev() {
        if mark[v]
            && let Some(Node::And(a, b)) = aig.node(v as u32)
        {
            mark[a.var() as usize] = true;
            mark[b.var() as usize] = true;
        }
    }
    mark
}

/// [`candidates`] for the nodes of `scope` only.
#[must_use]
pub fn candidates_in(
    aig: &Aig,
    rails: &RailMap,
    rounds: u32,
    steps: u32,
    seed: u64,
    scope: SimScope,
) -> Vec<Candidate> {
    if rounds == 0 || steps < 2 {
        return Vec::new();
    }
    search(
        &SimModel::new(aig),
        aig,
        rails,
        rounds,
        steps,
        seed,
        scope,
        RunKind::Random,
        CHUNK,
    )
}

/// [`candidates_in`] on a model that the caller shares with other simulations of `aig`.
#[must_use]
pub fn candidates_on(
    model: &SimModel,
    aig: &Aig,
    rails: &RailMap,
    rounds: u32,
    steps: u32,
    seed: u64,
    scope: SimScope,
) -> Vec<Candidate> {
    let a = search(
        model,
        aig,
        rails,
        rounds,
        steps,
        seed,
        scope,
        RunKind::Random,
        CHUNK,
    );
    if !model.has_hold() {
        return a;
    }
    // The run with the reset held: a candidate of the first run stays only when the second
    // run has it too (as a relation between the same nodes, in whatever class).
    let b = search(
        model,
        aig,
        rails,
        rounds,
        steps,
        seed,
        scope,
        RunKind::Held,
        CHUNK,
    );
    agree(a, &b)
}

/// The candidates of `a` that the candidates of `b` imply: `Equal`, `Inverse` and `Const` are
/// edges of a graph of the nodes (and the constant, variable 0) with a parity, and a relation of
/// `a` stays when its nodes are connected in `b` with the parity it claims; any other kind stays
/// when `b` has it. The order of `a` is kept.
#[must_use]
pub fn agree(a: Vec<Candidate>, b: &[Candidate]) -> Vec<Candidate> {
    // Union-find with parity to the parent, over the variables that `b` names.
    let mut parent: HashMap<u32, (u32, bool)> = HashMap::new();
    fn find(parent: &mut HashMap<u32, (u32, bool)>, v: u32) -> (u32, bool) {
        let mut path = Vec::new();
        let mut cur = v;
        loop {
            match parent.get(&cur) {
                Some(&(p, _)) if p != cur => {
                    path.push(cur);
                    cur = p;
                }
                _ => break,
            }
        }
        // `cur` is the root; compress with the parity from each node to the root.
        let mut acc = false;
        for &n in path.iter().rev() {
            let (_, par) = parent[&n];
            acc ^= par;
            parent.insert(n, (cur, acc));
        }
        (cur, parent.get(&v).map_or(false, |&(_, p)| p))
    }
    let mut union = |x: u32, y: u32, parity: bool| {
        let (rx, px) = find(&mut parent, x);
        let (ry, py) = find(&mut parent, y);
        if rx != ry {
            let lo = rx.min(ry);
            let hi = rx.max(ry);
            parent.insert(lo, (lo, false));
            parent.insert(hi, (lo, px ^ py ^ parity));
        }
    };
    let mut others: std::collections::HashSet<Candidate> = std::collections::HashSet::new();
    for c in b {
        match *c {
            Candidate::Equal(x, y) => union(x.var(), y.var(), x.is_negated() ^ y.is_negated()),
            Candidate::Inverse(x, y) => {
                union(x.var(), y.var(), !(x.is_negated() ^ y.is_negated()));
            }
            Candidate::Const(x, v) => union(x.var(), 0, v ^ x.is_negated()),
            c => {
                others.insert(c);
            }
        }
    }
    let mut same = |x: u32, y: u32| -> Option<bool> {
        let (rx, px) = find(&mut parent, x);
        let (ry, py) = find(&mut parent, y);
        (rx == ry).then_some(px ^ py)
    };
    a.into_iter()
        .filter(|c| match *c {
            Candidate::Equal(x, y) => {
                same(x.var(), y.var()) == Some(x.is_negated() ^ y.is_negated())
            }
            Candidate::Inverse(x, y) => {
                same(x.var(), y.var()) == Some(!(x.is_negated() ^ y.is_negated()))
            }
            Candidate::Const(x, v) => same(x.var(), 0) == Some(v ^ x.is_negated()),
            c => others.contains(&c),
        })
        .collect()
}

/// [`candidates_on`] with the nodes per task given (a test makes it larger than the AIG, so that
/// there is one chunk, and compares with the default).
#[cfg(test)]
#[allow(
    clippy::too_many_arguments,
    reason = "the inputs of `candidates_on` and the chunk"
)]
pub(crate) fn candidates_chunked(
    model: &SimModel,
    aig: &Aig,
    rails: &RailMap,
    rounds: u32,
    steps: u32,
    seed: u64,
    scope: SimScope,
    chunk: usize,
) -> Vec<Candidate> {
    search(
        model,
        aig,
        rails,
        rounds,
        steps,
        seed,
        scope,
        RunKind::Random,
        chunk,
    )
}

/// Candidate lemmas from `rounds` runs of `steps` steps each (64 lanes per step), for the
/// latches and gates of `aig` ([`SimScope::Nodes`]). A gold value literal with an x rail in `rails` is compared only
/// where its x literal is 0. Deterministic in `seed`; empty when `rounds` is 0 or `steps` is
/// less than 2.
///
/// Each class of nodes with equal signatures gives one pair per member with the class leader
/// (the lowest variable): linear, never all pairs.
#[must_use]
pub fn candidates(
    aig: &Aig,
    rails: &RailMap,
    rounds: u32,
    steps: u32,
    seed: u64,
) -> Vec<Candidate> {
    candidates_in(aig, rails, rounds, steps, seed, SimScope::Nodes)
}

/// The signature of a node: the hash of its words over the sampled steps, whether its first
/// sample was 1 (the polarity is normalised by it) and whether its x rail was ever 1.
#[derive(Clone, Copy)]
struct Sig {
    hash: u64,
    flip: bool,
    x_lanes: bool,
}

#[allow(
    clippy::too_many_lines,
    clippy::too_many_arguments,
    clippy::needless_range_loop,
    reason = "passes over the same per-variable tables"
)]
fn search(
    model: &SimModel,
    aig: &Aig,
    rails: &RailMap,
    rounds: u32,
    steps: u32,
    seed: u64,
    scope: SimScope,
    kind: RunKind,
    chunk_nodes: usize,
) -> Vec<Candidate> {
    if rounds == 0 || steps < 2 {
        return Vec::new();
    }
    let n = aig.num_vars() as usize + 1;
    let x_of: Vec<Option<Lit>> = (0..n)
        .map(|v| rails.get(Lit::new(v as u32, false)))
        .collect();
    let cone = if scope == SimScope::Cones {
        cone_marks(aig)
    } else {
        Vec::new()
    };
    let in_scope = |v: usize| match aig.node(v as u32) {
        Some(Node::Latch(_)) => true,
        Some(Node::And(..)) => match scope {
            SimScope::Latches => false,
            SimScope::Cones => cone[v],
            SimScope::Nodes => true,
        },
        _ => false,
    };
    let hashed: Vec<bool> = (0..n).map(|v| v == 0 || in_scope(v)).collect();

    // Pass 1: signatures of the nodes without x lanes, in parallel over chunks of nodes.
    let mut sig = vec![
        Sig {
            hash: 0,
            flip: false,
            x_lanes: false,
        };
        n
    ];
    sample_run(model, rounds, steps, seed, kind, |st| {
        let first = st.first_round == 0 && st.step == 1;
        for_chunks_mut(&mut sig, chunk_nodes, |start, chunk| {
            for (k, s) in chunk.iter_mut().enumerate() {
                let v = start + k;
                if !hashed[v] {
                    continue;
                }
                if !s.x_lanes
                    && let Some(x) = x_of[v]
                    && (0..st.words()).any(|w| st.word(x, w) != 0)
                {
                    s.x_lanes = true;
                }
                let row = st.row(v as u32);
                if first {
                    s.flip = row[0] & 1 == 1;
                }
                let inv = if s.flip { !0 } else { 0 };
                for &w in row {
                    s.hash = mix(s.hash.wrapping_add(w ^ inv).wrapping_add(1));
                }
            }
        });
    });

    let mut out = Vec::new();
    let mut leaders: Vec<usize> = vec![0];
    let mut by_hash: HashMap<u64, usize> = HashMap::new();
    by_hash.insert(sig[0].hash, 0);
    for v in 1..n {
        if !in_scope(v) || sig[v].x_lanes {
            continue;
        }
        match by_hash.get(&sig[v].hash) {
            None => {
                by_hash.insert(sig[v].hash, v);
                leaders.push(v);
            }
            Some(&l) => out.push(relation(l, v, sig[l].flip != sig[v].flip, sig[v].flip)),
        }
    }

    // Pass 2: nodes with x lanes. Nodes that share an x rail share their valid lanes, so one
    // pass per rail hashes every leader under that mask (both polarities) and the nodes are
    // looked up by hash, wherever their partner sits in variable order.
    let mut groups: Vec<(Lit, Vec<usize>)> = Vec::new();
    for v in 1..n {
        let (true, Some(x)) = (sig[v].x_lanes, x_of[v]) else {
            continue;
        };
        if let Some(at) = groups.iter().position(|(r, _)| *r == x) {
            groups[at].1.push(v);
        } else if groups.len() < MAX_X_GROUPS {
            groups.push((x, vec![v]));
        }
    }
    for (rail, members) in &groups {
        // The leaders first, then the members; `h[k]` is (equal hash, inverse hash).
        let part: Vec<usize> = leaders.iter().chain(members).copied().collect();
        let nl = leaders.len();
        let mut h = vec![(0u64, 0u64); part.len()];
        let mut valid_lanes = 0u64;
        sample_run(model, rounds, steps, seed, kind, |st| {
            let valid: Vec<u64> = (0..st.words()).map(|w| !st.word(*rail, w)).collect();
            valid_lanes += valid.iter().map(|m| u64::from(m.count_ones())).sum::<u64>();
            for_chunks_mut(&mut h, chunk_nodes, |start, chunk| {
                for (k, hk) in chunk.iter_mut().enumerate() {
                    let at = start + k;
                    let row = st.row(part[at] as u32);
                    for (&w, &m) in row.iter().zip(&valid) {
                        hk.0 = mix(hk.0.wrapping_add(w & m).wrapping_add(1));
                        if at < nl {
                            hk.1 = mix(hk.1.wrapping_add(!w & m).wrapping_add(1));
                        }
                    }
                }
            });
        });
        if valid_lanes < MIN_VALID_LANES {
            continue;
        }
        let mut same: HashMap<u64, usize> = HashMap::new();
        let mut opposite: HashMap<u64, usize> = HashMap::new();
        for (k, &l) in leaders.iter().enumerate() {
            same.entry(h[k].0).or_insert(l);
            opposite.entry(h[k].1).or_insert(l);
        }
        for (k, &v) in members.iter().enumerate() {
            let hv = h[nl + k].0;
            if let Some(&l) = same.get(&hv) {
                out.push(relation(l, v, false, false));
            } else if let Some(&l) = opposite.get(&hv) {
                out.push(relation(l, v, true, true));
            }
        }
    }
    out
}

/// The candidate for node `v` against leader `l`. `inverse`: the values are opposite. For the
/// constant leader (variable 0) `value` is the constant of `v`.
fn relation(l: usize, v: usize, inverse: bool, value: bool) -> Candidate {
    let vl = Lit::new(v as u32, false);
    if l == 0 {
        Candidate::Const(vl, value)
    } else if inverse {
        Candidate::Inverse(Lit::new(l as u32, false), vl)
    } else {
        Candidate::Equal(Lit::new(l as u32, false), vl)
    }
}

#[cfg(test)]
#[allow(
    clippy::many_single_char_names,
    clippy::needless_range_loop,
    reason = "small test designs"
)]
mod tests {
    use super::*;
    use sc_equiv_aig::{AigBuilder, Init};

    fn xor(b: &mut AigBuilder, x: Lit, y: Lit) -> Lit {
        let p = b.and(x, !y);
        let q = b.and(!x, y);
        !b.and(!p, !q)
    }

    /// A 3-bit counter with enable `en` and a different gate shape per `variant`.
    fn counter(b: &mut AigBuilder, en: Lit, tag: &str, variant: bool) -> Vec<Lit> {
        let ids: Vec<_> = (0..3)
            .map(|i| b.latch(format!("{tag}{i}"), Init::Zero))
            .collect();
        let q: Vec<Lit> = ids.iter().map(|&i| b.latch_lit(i)).collect();
        let mut carry = en;
        for (i, &id) in ids.iter().enumerate() {
            let next = if variant {
                // (q | c) & !(q & c)
                let both = b.and(q[i], carry);
                let or = !b.and(!q[i], !carry);
                b.and(or, !both)
            } else {
                xor(b, q[i], carry)
            };
            b.set_next(id, next);
            carry = b.and(carry, q[i]);
        }
        q
    }

    fn has(c: &[Candidate], a: Lit, b: Lit) -> bool {
        c.iter().any(|k| match k {
            Candidate::Equal(x, y) | Candidate::Inverse(x, y) => {
                (*x, *y) == (a, b) || (*x, *y) == (b, a)
            }
            Candidate::Const(..)
            | Candidate::EqualWhen(..)
            | Candidate::Or2(..)
            | Candidate::Or3(..) => false,
        })
    }

    #[test]
    fn sim_classes_on_two_equal_counters() {
        let mut b = Aig::builder();
        let en = b.input("en");
        let qa = counter(&mut b, en, "a", false);
        let qb = counter(&mut b, en, "b", true);
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        let c = candidates(&aig, &RailMap::new(), 2, 8, 5);
        for i in 0..3 {
            assert!(has(&c, qa[i], qb[i]), "bit {i}: {c:?}");
        }
        // The bits of one counter are not equal to each other.
        assert!(!has(&c, qa[0], qa[1]));
        assert!(!has(&c, qa[1], qa[2]));
    }

    #[test]
    fn the_latch_scope_relates_latches_only() {
        let mut b = Aig::builder();
        let en = b.input("en");
        let qa = counter(&mut b, en, "a", false);
        let qb = counter(&mut b, en, "b", true);
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        let is_latch = |l: Lit| matches!(aig.node(l.var()), Some(Node::Latch(_)));
        let lits = Candidate::lits;
        let all = candidates_in(&aig, &RailMap::new(), 2, 8, 5, SimScope::Nodes);
        let latches = candidates_in(&aig, &RailMap::new(), 2, 8, 5, SimScope::Latches);
        assert_eq!(all, candidates(&aig, &RailMap::new(), 2, 8, 5));
        // The counters have equal gates too, which only the node scope relates.
        assert!(
            all.iter().any(|c| !lits(c).into_iter().all(is_latch)),
            "{all:?}"
        );
        assert!(
            latches.iter().all(|c| lits(c).into_iter().all(is_latch)),
            "{latches:?}"
        );
        for i in 0..3 {
            assert!(has(&latches, qa[i], qb[i]), "bit {i}: {latches:?}");
        }
        assert_eq!(
            latches,
            all.iter()
                .copied()
                .filter(|c| lits(c).into_iter().all(is_latch))
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn the_cone_scope_leaves_out_gates_no_next_state_or_bad_reads() {
        // `i & j` built twice (`i & !(i & !j)` is the second) feeds the next state of two
        // latches; `i & !j` built twice (`i & !(i & j)`) feeds nothing. The cone scope relates
        // the first pair, not the second.
        let mut b = Aig::builder();
        let (i, j) = (b.input("i"), b.input("j"));
        let g1 = b.and(i, j);
        let d1 = b.and(i, !j);
        let g2 = b.and(i, !d1);
        let d2 = b.and(i, !g1);
        let la = b.latch("a", Init::Zero);
        let lb = b.latch("b", Init::Zero);
        b.set_next(la, g1);
        b.set_next(lb, g2);
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        let lits = |c: &Candidate| c.lits().iter().map(|l| l.var()).collect::<Vec<_>>();
        let touches = |cs: &[Candidate], v: u32| cs.iter().any(|c| lits(c).contains(&v));
        let all = candidates_in(&aig, &RailMap::new(), 2, 8, 5, SimScope::Nodes);
        let cones = candidates_in(&aig, &RailMap::new(), 2, 8, 5, SimScope::Cones);
        assert!(touches(&all, d2.var()), "{all:?}");
        assert!(!touches(&cones, d2.var()), "{cones:?}");
        assert!(
            cones
                .iter()
                .any(|c| lits(c) == [g1.var(), g2.var()] || lits(c) == [g2.var(), g1.var()]),
            "{cones:?}"
        );
        let marks = cone_marks(&aig);
        assert!(marks[g1.var() as usize] && marks[g2.var() as usize]);
        // `d1` is read by `g2`, so it is in a cone; `d2` is read by nothing.
        assert!(marks[d1.var() as usize] && !marks[d2.var() as usize]);
    }

    #[test]
    fn sim_finds_nothing_between_different_counters() {
        let mut b = Aig::builder();
        let en = b.input("en");
        let qa = counter(&mut b, en, "a", false);
        let qb = counter(&mut b, !en, "b", false);
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        let c = candidates(&aig, &RailMap::new(), 2, 8, 5);
        for i in 0..3 {
            for j in 0..3 {
                assert!(!has(&c, qa[i], qb[j]), "{i} {j}: {c:?}");
            }
        }
    }

    #[test]
    fn sim_is_deterministic() {
        let mut b = Aig::builder();
        let en = b.input("en");
        counter(&mut b, en, "a", false);
        counter(&mut b, en, "b", true);
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        let r = RailMap::new();
        assert_eq!(candidates(&aig, &r, 3, 6, 9), candidates(&aig, &r, 3, 6, 9));
        assert_ne!(candidates(&aig, &r, 3, 6, 9), Vec::new());
    }

    #[test]
    fn sim_finds_inverse_and_const() {
        let mut b = Aig::builder();
        let a = b.input("a");
        let p = b.latch("p", Init::Zero);
        let r = b.latch("r", Init::One);
        b.set_next(p, a);
        b.set_next(r, !a);
        let (pl, rl) = (b.latch_lit(p), b.latch_lit(r));
        let zero = b.and(a, !a);
        let one = !b.and(pl, !pl);
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        let c = candidates(&aig, &RailMap::new(), 2, 6, 1);
        assert!(c.contains(&Candidate::Inverse(pl, rl)), "{c:?}");
        assert!(c.contains(&Candidate::Const(zero, false)), "{c:?}");
        // `one` is a negated gate: the constant is that of its positive variable.
        assert!(
            c.contains(&Candidate::Const(one.positive(), false)),
            "{c:?}"
        );
    }

    #[test]
    fn sim_skips_step0() {
        // p and r differ at step 0 only (reset 0 and 1), then both follow the input.
        let mut b = Aig::builder();
        let a = b.input("a");
        let p = b.latch("p", Init::Zero);
        let r = b.latch("r", Init::One);
        b.set_next(p, a);
        b.set_next(r, a);
        let (pl, rl) = (b.latch_lit(p), b.latch_lit(r));
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        let c = candidates(&aig, &RailMap::new(), 1, 2, 3);
        assert!(c.contains(&Candidate::Equal(pl, rl)), "{c:?}");
    }

    /// `o` follows `a`; `g` follows `a ^ xin`, and its x rail `gx` follows `xin`: `g` differs
    /// from `o` exactly in the lanes where `gx` is 1.
    fn x_design() -> (Aig, Lit, Lit, Lit) {
        let mut b = Aig::builder();
        let a = b.input("a");
        let xin = b.input("xin");
        let o = b.latch("o", Init::Zero);
        let g = b.latch("g", Init::Zero);
        let gx = b.latch("gx", Init::Zero);
        b.set_next(o, a);
        let d = xor(&mut b, a, xin);
        b.set_next(g, d);
        b.set_next(gx, xin);
        let (ol, gl, gxl) = (b.latch_lit(o), b.latch_lit(g), b.latch_lit(gx));
        (b.finish().unwrap_or_else(|e| panic!("{e}")), ol, gl, gxl)
    }

    #[test]
    fn sim_ignores_gold_x_lanes() {
        let (aig, ol, gl, gxl) = x_design();
        let mut rails = RailMap::new();
        rails.insert(gl, gxl);
        let c = candidates(&aig, &rails, 2, 6, 4);
        assert!(has(&c, ol, gl), "{c:?}");
        // Without the rail the lanes count and the pair is refuted.
        let c = candidates(&aig, &RailMap::new(), 2, 6, 4);
        assert!(!has(&c, ol, gl), "{c:?}");
    }

    #[test]
    fn gold_lemma_has_x_guard_and_first() {
        let (_, ol, gl, gxl) = x_design();
        let mut rails = RailMap::new();
        rails.insert(gl, gxl);
        let first = Lit::new(40, false);
        let k = Candidate::Equal(ol, gl);
        let l = k.lemma(&rails, first);
        assert_eq!(l.first, first);
        assert_eq!(l.guards, vec![gxl]);
        assert_eq!(l.relation, k);
        // Impl literals only: no guard.
        assert_eq!(
            Candidate::Inverse(ol, ol).lemma(&rails, first).guards,
            Vec::new()
        );
        // A constant on a gold literal is guarded too.
        assert_eq!(
            Candidate::Const(!gl, true).lemma(&rails, first).guards,
            vec![gxl]
        );
    }

    #[test]
    fn x_partner_found_far_in_variable_order() {
        // The gold node `g` (x rail `gx`) comes first, 45 unrelated leaders follow, and its
        // partner `o` is the last variable: far outside any window of nearby leaders.
        let mut b = Aig::builder();
        let a = b.input("a");
        let xin = b.input("xin");
        let g = b.latch("g", Init::Zero);
        let gx = b.latch("gx", Init::Zero);
        let d = xor(&mut b, a, xin);
        b.set_next(g, d);
        b.set_next(gx, xin);
        for i in 0..45 {
            let fi = b.input(format!("f{i}"));
            let f = b.latch(format!("fl{i}"), Init::Zero);
            b.set_next(f, fi);
        }
        let o = b.latch("o", Init::Zero);
        b.set_next(o, a);
        let (ol, gl, gxl) = (b.latch_lit(o), b.latch_lit(g), b.latch_lit(gx));
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        let mut rails = RailMap::new();
        rails.insert(gl, gxl);
        let c = candidates(&aig, &rails, 2, 6, 4);
        assert!(has(&c, ol, gl), "{c:?}");
    }

    /// `agree` keeps the relations of the first run that the second implies, through chains of
    /// equal and inverse nodes and the constant, with the parity each claims.
    #[test]
    fn agree_keeps_the_relations_the_second_run_implies_with_their_parity() {
        let l = |v: u32| Lit::new(v, false);
        let b = vec![
            Candidate::Equal(l(1), l(2)),
            Candidate::Equal(l(2), l(3)),
            Candidate::Inverse(l(2), l(4)),
            Candidate::Const(l(5), true),
            Candidate::Equal(l(5), l(9)),
        ];
        let a = vec![
            Candidate::Equal(l(1), l(3)),   // by the chain
            Candidate::Equal(l(1), l(4)),   // wrong parity: dropped
            Candidate::Inverse(l(1), l(4)), // through 2: kept
            Candidate::Inverse(l(3), l(4)), // kept
            Candidate::Const(l(5), true),   // kept
            Candidate::Const(l(5), false),  // wrong value: dropped
            Candidate::Const(l(9), true),   // through the class of 5: kept
            Candidate::Const(l(6), false),  // not in the second run: dropped
            Candidate::Equal(l(7), l(8)),   // not in the second run: dropped
            Candidate::Equal(l(1), l(9)),   // different classes: dropped
        ];
        let got = agree(a, &b);
        assert_eq!(
            got,
            vec![
                Candidate::Equal(l(1), l(3)),
                Candidate::Inverse(l(1), l(4)),
                Candidate::Inverse(l(3), l(4)),
                Candidate::Const(l(5), true),
                Candidate::Const(l(9), true),
            ]
        );
        // No second run candidates: nothing stays; the same list: everything stays.
        assert!(agree(vec![Candidate::Equal(l(1), l(2))], &[]).is_empty());
        let same = vec![Candidate::Equal(l(1), l(2)), Candidate::Const(l(3), false)];
        assert_eq!(agree(same.clone(), &same), same);
    }
}
