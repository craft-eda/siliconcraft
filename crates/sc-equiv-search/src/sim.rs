//! Random simulation of the miter AIG, and the candidate lemmas it suggests (untrusted).
//!
//! The simulation is sequential: latches start at their reset values (a free latch at random
//! values), take their next-state literal each step, and the inputs are random. It runs 64
//! lanes per `u64` word, one word per variable and step, so a step costs one pass over the
//! AIG and the whole run is linear in `rounds * steps * size`. Random words come from
//! `sc_check::patterns` and the per-round seeds from `sc_kernel::Rng`, so a run depends on the
//! seed only.
//!
//! Candidates are guesses: they only suggest lemmas to the SAT engines and the certificate
//! checks every answer, so a hash collision or a missed pair costs time, never soundness. The
//! two-valued equivalence of `sc_check` is not used here and is not an oracle for this crate.
//!
//! - Step 0 is the reset step, where a lemma is excused by `first`: it is never sampled.
//! - A gold value literal with an x rail is compared only in the lanes where its x literal is 0.
//!
//! Cost. Pass 1 hashes every latch and gate over all samples (64-bit signature, polarity
//! normalised): linear time and memory in the AIG, and one hash-map lookup per node. A gold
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

use sc_check::patterns::{Patterns, patterns};
use sc_equiv_aig::aig::Node;
use sc_equiv_aig::{Aig, Init, Lit, RailMap, Trace};
use sc_kernel::{Rng, TaskKey};

/// How many distinct x rails get a masked pass; nodes of further rails propose no lemma.
pub const MAX_X_GROUPS: usize = 16;

/// A node with x lanes needs at least this many valid lane samples to propose a lemma.
const MIN_VALID_LANES: u64 = 64;

/// A guessed relation between literals of the AIG. Literals are positive variables, except
/// in an [`Candidate::EqualWhen`] that `prune::Reduced::lemma_back` maps to model literals.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum Candidate {
    /// The two literals always have the same value.
    Equal(Lit, Lit),
    /// The two literals always have opposite values.
    Inverse(Lit, Lit),
    /// The literal always has this value.
    Const(Lit, bool),
    /// `EqualWhen(a, b, g)`: `a` and `b` have the same value wherever `g` is 1, the lemma
    /// `!g | a == b` (an equality excused by a register literal, `crate::excused`).
    EqualWhen(Lit, Lit, Lit),
    /// The clause `a | b` (two literals, sorted: build it with [`Candidate::or2`]). It is
    /// proposed from a counterexample to induction (`crate::cover`) and lowered like an
    /// excused relation: the first literals excuse the last.
    Or2(Lit, Lit),
    /// The clause `a | b | c` (three literals, sorted: build it with [`Candidate::or3`]).
    Or3(Lit, Lit, Lit),
}

/// The literals of a guarded lemma. The lemma is the clause
/// `first | guards[0] | guards[1] | .. | relation`: the reset step, an x literal of a gold
/// value literal involved, the excuse `!g` of an [`Candidate::EqualWhen`], or the relation
/// itself.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct LemmaLits {
    /// The literal that is 1 in the reset step.
    pub first: Lit,
    /// The x literals of the gold value literals the candidate involves, then for an
    /// [`Candidate::EqualWhen`] its excuse `!g`; empty when there are none.
    pub guards: Vec<Lit>,
    /// The relation that holds outside the excused cases: `Equal`, `Inverse` or `Const`
    /// (an `EqualWhen` gives `Equal`, its excuse is among the guards).
    pub relation: Candidate,
}

impl Candidate {
    /// The literals the candidate names.
    #[must_use]
    pub fn lits(&self) -> Vec<Lit> {
        match *self {
            Candidate::Equal(a, b) | Candidate::Inverse(a, b) | Candidate::Or2(a, b) => vec![a, b],
            Candidate::Const(a, _) => vec![a],
            Candidate::EqualWhen(a, b, g) | Candidate::Or3(a, b, g) => vec![a, b, g],
        }
    }

    /// The clause `a | b`, literals sorted so that equal clauses are equal values.
    #[must_use]
    pub fn or2(a: Lit, b: Lit) -> Candidate {
        let mut l = [a, b];
        l.sort_unstable();
        Candidate::Or2(l[0], l[1])
    }

    /// The clause `a | b | c`, literals sorted so that equal clauses are equal values.
    #[must_use]
    pub fn or3(a: Lit, b: Lit, c: Lit) -> Candidate {
        let mut l = [a, b, c];
        l.sort_unstable();
        Candidate::Or3(l[0], l[1], l[2])
    }

    /// The guarded lemma of this candidate: the x literal of every literal with an entry in
    /// `rails` becomes a guard, and the excuse `!g` of an `EqualWhen` follows them.
    #[must_use]
    pub fn lemma(&self, rails: &RailMap, first: Lit) -> LemmaLits {
        let mut guards = Vec::new();
        for l in self.lits() {
            if let Some(x) = rails.get(l)
                && !guards.contains(&x)
            {
                guards.push(x);
            }
        }
        let relation = match *self {
            Candidate::EqualWhen(a, b, g) => {
                guards.push(!g);
                Candidate::Equal(a, b)
            }
            // The last literal is the relation, the others excuse it (the clause).
            Candidate::Or2(..) | Candidate::Or3(..) => {
                let lits = self.lits();
                let (rest, last) = lits.split_at(lits.len() - 1);
                guards.extend_from_slice(rest);
                Candidate::Const(last[0], true)
            }
            c => c,
        };
        LemmaLits {
            first,
            guards,
            relation,
        }
    }
}

/// The `SplitMix64` finaliser (Steele, Lea and Flood, OOPSLA 2014), used as a hash step.
const fn mix(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

const INIT_SALT: u64 = 0x5EED_1417_C0FF_EE01;

/// The random inputs of one run: one word per input and step, one word per latch for the
/// values of free latches.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Stimulus {
    steps: usize,
    inputs: Patterns,
    init: Patterns,
}

impl Stimulus {
    /// The stimulus of `steps` steps for `aig`. The same arguments give the same words.
    #[must_use]
    pub fn new(aig: &Aig, seed: u64, steps: usize) -> Stimulus {
        let ni = u32::try_from(aig.num_inputs()).unwrap_or(u32::MAX);
        let nl = u32::try_from(aig.latches().len()).unwrap_or(u32::MAX);
        let words = u32::try_from(steps).unwrap_or(u32::MAX);
        Stimulus {
            steps,
            inputs: patterns(seed, ni, words),
            init: patterns(seed ^ INIT_SALT, nl, 1),
        }
    }

    /// The trace of lane `lane` (0 to 63): the same values as one lane of the simulation, in
    /// the form the trace evaluation of `sc-equiv-aig` reads.
    #[must_use]
    pub fn lane_trace(&self, aig: &Aig, lane: u32) -> Trace {
        let bit = |w: u64| w >> lane & 1 == 1;
        Trace {
            init: (0..aig.latches().len() as u32)
                .map(|i| bit(self.init.row(i)[0]))
                .collect(),
            steps: (0..self.steps)
                .map(|t| {
                    (0..aig.num_inputs() as u32)
                        .map(|i| bit(self.inputs.row(i)[t]))
                        .collect()
                })
                .collect(),
        }
    }
}

pub(crate) fn word(vals: &[u64], l: Lit) -> u64 {
    vals[l.var() as usize] ^ if l.is_negated() { !0 } else { 0 }
}

/// Simulates `aig` on `stim`, 64 lanes at once. `sink(step, values)` sees the values of all
/// variables after each step (variable 0 is 0). Linear in `steps * aig.num_vars()`.
pub fn simulate(aig: &Aig, stim: &Stimulus, mut sink: impl FnMut(usize, &[u64])) {
    let n = aig.num_vars() as usize + 1;
    let mut vals = vec![0u64; n];
    let mut state: Vec<u64> = aig
        .latches()
        .iter()
        .enumerate()
        .map(|(i, l)| match l.init {
            Init::Zero => 0,
            Init::One => !0,
            Init::Free => stim.init.row(i as u32)[0],
        })
        .collect();
    for t in 0..stim.steps {
        for v in 1..n {
            vals[v] = match aig.node(v as u32) {
                Some(Node::Input(i)) => stim.inputs.row(i as u32)[t],
                Some(Node::Latch(id)) => state[id.index()],
                Some(Node::And(a, b)) => word(&vals, a) & word(&vals, b),
                None => 0,
            };
        }
        sink(t, &vals);
        for (s, l) in state.iter_mut().zip(aig.latches()) {
            *s = word(&vals, l.next);
        }
    }
}

pub(crate) fn round_seed(seed: u64, round: u32) -> u64 {
    Rng::new(seed, "equiv-search.sim", TaskKey(u64::from(round))).next_u64()
}

/// Runs all rounds and calls `sink` on every sampled step (step 1 and later).
pub(crate) fn sample(aig: &Aig, rounds: u32, steps: u32, seed: u64, mut sink: impl FnMut(&[u64])) {
    for r in 0..rounds {
        let stim = Stimulus::new(aig, round_seed(seed, r), steps as usize);
        simulate(aig, &stim, |t, vals| {
            if t >= 1 {
                sink(vals);
            }
        });
    }
}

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
    search(aig, rails, rounds, steps, seed, scope)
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
    search(aig, rails, rounds, steps, seed, SimScope::Nodes)
}

#[allow(
    clippy::too_many_lines,
    clippy::needless_range_loop,
    reason = "passes over the same per-variable tables"
)]
fn search(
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

    // Pass 1: signatures of the nodes without x lanes.
    let mut hash = vec![0u64; n];
    let mut flip = vec![false; n];
    let mut x_lanes = vec![false; n];
    let mut first = true;
    sample(aig, rounds, steps, seed, |vals| {
        for v in 0..n {
            if v != 0 && !in_scope(v) {
                continue;
            }
            if let Some(x) = x_of[v]
                && word(vals, x) != 0
            {
                x_lanes[v] = true;
            }
            if first {
                flip[v] = vals[v] & 1 == 1;
            }
            let w = vals[v] ^ if flip[v] { !0 } else { 0 };
            hash[v] = mix(hash[v].wrapping_add(w).wrapping_add(1));
        }
        first = false;
    });

    let mut out = Vec::new();
    let mut leaders: Vec<usize> = vec![0];
    let mut by_hash: HashMap<u64, usize> = HashMap::new();
    by_hash.insert(hash[0], 0);
    for v in 1..n {
        if !in_scope(v) || x_lanes[v] {
            continue;
        }
        match by_hash.get(&hash[v]) {
            None => {
                by_hash.insert(hash[v], v);
                leaders.push(v);
            }
            Some(&l) => out.push(relation(l, v, flip[l] != flip[v], flip[v])),
        }
    }

    // Pass 2: nodes with x lanes. Nodes that share an x rail share their valid lanes, so one
    // pass per rail hashes every leader under that mask (both polarities) and the nodes are
    // looked up by hash, wherever their partner sits in variable order.
    let mut groups: Vec<(Lit, Vec<usize>)> = Vec::new();
    for v in 1..n {
        let (true, Some(x)) = (x_lanes[v], x_of[v]) else {
            continue;
        };
        if let Some(at) = groups.iter().position(|(r, _)| *r == x) {
            groups[at].1.push(v);
        } else if groups.len() < MAX_X_GROUPS {
            groups.push((x, vec![v]));
        }
    }
    for (rail, members) in &groups {
        let mut heq = vec![0u64; n];
        let mut hinv = vec![0u64; n];
        let mut valid_lanes = 0u64;
        sample(aig, rounds, steps, seed, |vals| {
            let valid = !word(vals, *rail);
            valid_lanes += u64::from(valid.count_ones());
            for &l in &leaders {
                heq[l] = mix(heq[l].wrapping_add(vals[l] & valid).wrapping_add(1));
                hinv[l] = mix(hinv[l].wrapping_add(!vals[l] & valid).wrapping_add(1));
            }
            for &v in members {
                heq[v] = mix(heq[v].wrapping_add(vals[v] & valid).wrapping_add(1));
            }
        });
        if valid_lanes < MIN_VALID_LANES {
            continue;
        }
        let mut same: HashMap<u64, usize> = HashMap::new();
        let mut opposite: HashMap<u64, usize> = HashMap::new();
        for &l in &leaders {
            same.entry(heq[l]).or_insert(l);
            opposite.entry(hinv[l]).or_insert(l);
        }
        for &v in members {
            if let Some(&l) = same.get(&heq[v]) {
                out.push(relation(l, v, false, false));
            } else if let Some(&l) = opposite.get(&heq[v]) {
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
    use sc_equiv_aig::{AigBuilder, Init, eval};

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
    fn simulation_matches_trace_eval_on_random_aigs() {
        for case in 0..20u64 {
            let mut rng = Rng::new(99, "sim-test", TaskKey(case));
            let mut b = Aig::builder();
            let mut lits = vec![Lit::TRUE];
            for i in 0..3 {
                lits.push(b.input(format!("i{i}")));
            }
            let mut ids = Vec::new();
            for i in 0..4 {
                let init = [Init::Zero, Init::One, Init::Free][rng.below(3) as usize];
                let id = b.latch(format!("l{i}"), init);
                lits.push(b.latch_lit(id));
                ids.push(id);
            }
            let pick = |rng: &mut Rng, lits: &[Lit]| {
                let l = lits[rng.below(lits.len() as u64) as usize];
                if rng.below(2) == 1 { !l } else { l }
            };
            for _ in 0..30 {
                let (x, y) = (pick(&mut rng, &lits), pick(&mut rng, &lits));
                lits.push(b.and(x, y));
            }
            for id in ids {
                let nx = pick(&mut rng, &lits);
                b.set_next(id, nx);
            }
            let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
            let stim = Stimulus::new(&aig, case, 6);
            let mut rows: Vec<Vec<u64>> = Vec::new();
            simulate(&aig, &stim, |_, v| rows.push(v.to_vec()));
            for lane in [0u32, 1, 17, 63] {
                let ev = eval(&aig, &stim.lane_trace(&aig, lane));
                for (t, row) in rows.iter().enumerate() {
                    for v in 0..=aig.num_vars() {
                        let got = row[v as usize] >> lane & 1 == 1;
                        assert_eq!(
                            got,
                            ev.value(t, Lit::new(v, false)),
                            "case {case} v{v} t{t}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn stimulus_depends_on_the_seed() {
        let mut b = Aig::builder();
        let i = b.input("i");
        let l = b.latch("l", Init::Free);
        b.set_next(l, i);
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(Stimulus::new(&aig, 1, 4), Stimulus::new(&aig, 1, 4));
        assert_ne!(Stimulus::new(&aig, 1, 4), Stimulus::new(&aig, 2, 4));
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
    fn clauses_are_sorted_and_lower_to_guards_then_excuses() {
        let (a, b, c) = (Lit::new(1, false), Lit::new(2, true), Lit::new(3, false));
        let (x, first) = (Lit::new(7, false), Lit::new(9, false));
        assert_eq!(Candidate::or2(b, a), Candidate::Or2(a, b));
        assert_eq!(Candidate::or3(c, a, b), Candidate::Or3(a, b, c));
        assert_eq!(Candidate::or3(c, a, b).lits(), vec![a, b, c]);
        // Without rails: the first literals excuse the last.
        let l = Candidate::or3(c, a, b).lemma(&RailMap::new(), first);
        assert_eq!(l.first, first);
        assert_eq!(l.guards, vec![a, b]);
        assert_eq!(l.relation, Candidate::Const(c, true));
        let l = Candidate::or2(b, a).lemma(&RailMap::new(), first);
        assert_eq!(l.guards, vec![a]);
        assert_eq!(l.relation, Candidate::Const(b, true));
        // The x literal of a gold literal comes first, whatever the polarity of the literal.
        let mut rails = RailMap::new();
        rails.insert(b, x);
        let l = Candidate::or3(c, a, b).lemma(&rails, first);
        assert_eq!(l.guards, vec![x, a, b]);
        assert_eq!(l.relation, Candidate::Const(c, true));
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
}
