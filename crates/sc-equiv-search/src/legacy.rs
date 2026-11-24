//! The sequential simulations as they were before they moved onto `sc-sim` (test only,
//! temporary): the old signature search, excused search, cover rows and x rate, kept to compare
//! the whole output with the new ones.

#![allow(
    clippy::cast_possible_truncation,
    clippy::needless_range_loop,
    clippy::too_many_lines,
    clippy::many_single_char_names,
    clippy::pedantic,
    dead_code,
    reason = "a copy of the old code"
)]

use std::collections::{BTreeMap, HashMap, HashSet};

use crate::candidate::Candidate;
use crate::excused::{
    Excused, MAX_CANDIDATES, MAX_FREE_BITS, MAX_GUARD_CANDIDATES, MAX_GUARDS, MIN_GUARD_LANES,
};
use crate::signature::{MAX_X_GROUPS, SimScope};
use sc_check::patterns::{Patterns, patterns};
use sc_equiv_aig::aig::Node;
use sc_equiv_aig::{Aig, Init, Lit, NameTable, RailMap, Trace};
use sc_kernel::{Rng, TaskKey};

const MIN_VALID_LANES: u64 = 64;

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
#[allow(
    clippy::too_many_lines,
    clippy::needless_range_loop,
    reason = "passes over the same per-variable tables"
)]
pub fn search(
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

/// A register value latch: its variable and the x literal of a gold bit.
type Reg = (u32, Option<Lit>);

/// The value word of `reg` with the lanes where its x literal is 1 cleared.
fn known(vals: &[u64], reg: Reg) -> u64 {
    vals[reg.0 as usize] & !reg.1.map_or(0, |x| word(vals, x))
}

/// The x word of `reg`.
fn x_word(vals: &[u64], reg: Reg) -> u64 {
    reg.1.map_or(0, |x| word(vals, x))
}

/// The candidates `EqualWhen(a, b, g)` for `aig` from `rounds` runs of `steps` steps (seed
/// `seed`), in the order of the pairs (leader, then member, in name table order), each pair's
/// guards most often 1 first. Deterministic in its arguments; empty when `rounds` is 0 or
/// `steps` is less than 2.
#[must_use]
#[allow(
    clippy::too_many_lines,
    reason = "the three simulation runs share their tables"
)]
pub fn excused_search(
    aig: &Aig,
    names: &NameTable,
    rails: &RailMap,
    rounds: u32,
    steps: u32,
    seed: u64,
) -> Excused {
    if rounds == 0 || steps < 2 {
        return Excused::default();
    }
    let x_latches: HashSet<u32> = rails.iter().map(|(_, x)| x.var()).collect();
    let mut regs: Vec<Reg> = Vec::new();
    for (id, _, _) in names.iter() {
        let Some(l) = aig.latch(id) else { continue };
        if !x_latches.contains(&l.var) {
            regs.push((l.var, rails.get(Lit::new(l.var, false))));
        }
    }
    // The sampled steps of a round are 1 to steps - 1.
    let per_round = steps as usize - 1;

    // Run 1: the roles. Per register latch the lanes where it is 1, and whether step 1 had a
    // 1 and a 0 in some lane.
    let mut ones = vec![0u64; regs.len()];
    let mut step1_one = vec![false; regs.len()];
    let mut step1_zero = vec![false; regs.len()];
    let mut at = 0usize;
    sample(aig, rounds, steps, seed, |vals| {
        let first = at.is_multiple_of(per_round);
        at += 1;
        for (k, &reg) in regs.iter().enumerate() {
            let w = vals[reg.0 as usize];
            ones[k] += u64::from(known(vals, reg).count_ones());
            if first {
                step1_one[k] |= w != 0;
                step1_zero[k] |= w != !0;
            }
        }
    });
    let mut free: Vec<usize> = (0..regs.len())
        .filter(|&k| step1_one[k] && step1_zero[k])
        .collect();
    let bits_cut = free.len().saturating_sub(MAX_FREE_BITS);
    free.truncate(MAX_FREE_BITS);
    let mut guards: Vec<usize> = (0..regs.len())
        .filter(|&k| !step1_one[k] && ones[k] >= MIN_GUARD_LANES)
        .collect();
    guards.sort_by(|&x, &y| ones[y].cmp(&ones[x]).then(x.cmp(&y)));
    guards.truncate(MAX_GUARD_CANDIDATES);
    if free.len() < 2 || guards.is_empty() {
        return Excused {
            candidates: Vec::new(),
            bits_cut,
        };
    }

    // Run 2: one signature per guard and free-start bit, the signature of a bit that is 0
    // wherever the guard is 1, and one signature per free-start bit over all lanes (indexed by
    // register).
    let nf = free.len();
    let mut all = vec![0u64; regs.len()];
    let mut sig = vec![0u64; guards.len() * nf];
    let mut zero = vec![0u64; guards.len()];
    sample(aig, rounds, steps, seed, |vals| {
        for &k in &free {
            let h = mix(all[k].wrapping_add(known(vals, regs[k])).wrapping_add(1));
            all[k] = mix(h.wrapping_add(x_word(vals, regs[k])));
        }
        for (gi, &g) in guards.iter().enumerate() {
            let mask = known(vals, regs[g]);
            zero[gi] = mix(zero[gi].wrapping_add(1));
            let row = &mut sig[gi * nf..(gi + 1) * nf];
            for (s, &k) in row.iter_mut().zip(&free) {
                *s = mix(s.wrapping_add(known(vals, regs[k]) & mask).wrapping_add(1));
            }
        }
    });
    // (leader, member) -> the guards, as indices into `guards` (most often 1 first). Only the
    // first MAX_CANDIDATES keys are kept: the output takes the pairs in key order.
    let mut pairs: BTreeMap<(usize, usize), Vec<usize>> = BTreeMap::new();
    let mut class: Vec<(u64, usize)> = Vec::with_capacity(nf);
    for gi in 0..guards.len() {
        class.clear();
        class.extend(
            sig[gi * nf..(gi + 1) * nf]
                .iter()
                .zip(&free)
                .filter(|&(&s, _)| s != zero[gi])
                .map(|(&s, &k)| (s, k)),
        );
        class.sort_unstable();
        for group in class.chunk_by(|x, y| x.0 == y.0) {
            let lead = group[0].1;
            for &(_, k) in &group[1..] {
                if all[lead] == all[k] {
                    continue;
                }
                let key = (lead, k);
                if pairs.len() >= MAX_CANDIDATES
                    && !pairs.contains_key(&key)
                    && pairs.last_key_value().is_some_and(|(last, _)| key > *last)
                {
                    continue;
                }
                let gs = pairs.entry(key).or_default();
                if gs.len() < MAX_GUARDS {
                    gs.push(gi);
                }
                if pairs.len() > MAX_CANDIDATES {
                    pairs.pop_last();
                }
            }
        }
    }
    drop(sig);
    let mut cands: Vec<(usize, usize, usize)> = Vec::new();
    for (&(a, b), gs) in &pairs {
        for &gi in gs {
            cands.push((a, b, gi));
        }
        if cands.len() >= MAX_CANDIDATES {
            break;
        }
    }
    cands.truncate(MAX_CANDIDATES);

    // Run 3: the exact check, without hashing.
    let mut wrong = vec![false; cands.len()];
    let mut differ = vec![false; cands.len()];
    sample(aig, rounds, steps, seed, |vals| {
        for (i, &(a, b, gi)) in cands.iter().enumerate() {
            let (ra, rb) = (regs[a], regs[b]);
            let d =
                (vals[ra.0 as usize] ^ vals[rb.0 as usize]) & !x_word(vals, ra) & !x_word(vals, rb);
            if d == 0 {
                continue;
            }
            differ[i] = true;
            if known(vals, regs[guards[gi]]) & d != 0 {
                wrong[i] = true;
            }
        }
    });
    let lit = |k: usize| Lit::new(regs[k].0, false);
    let candidates = cands
        .iter()
        .zip(wrong.iter().zip(&differ))
        .filter(|&(_, (&w, &d))| d && !w)
        .map(|(&(a, b, gi), _)| Candidate::EqualWhen(lit(a), lit(b), lit(guards[gi])))
        .collect();
    Excused {
        candidates,
        bits_cut,
    }
}

/// The old x rate.
pub fn x_rate(cover: &Aig, rounds: u32, steps: u32, seed: u64) -> Vec<(u64, u64)> {
    let targets: Vec<_> = cover.bads().iter().map(|(_, l)| *l).collect();
    let mut zeros = vec![0u64; targets.len()];
    let mut total = 0u64;
    sample(cover, rounds, steps, seed, |vals| {
        total += 64;
        for (z, l) in zeros.iter_mut().zip(&targets) {
            *z += u64::from((!word(vals, *l)).count_ones());
        }
    });
    zeros.into_iter().map(|z| (z, total)).collect()
}

/// The old cover rows, per variable: (true words, false words).
pub fn cover_rows(
    aig: &Aig,
    rails: &RailMap,
    vars: &[u32],
    rounds: u32,
    steps: u32,
    seed: u64,
) -> Vec<(Vec<u64>, Vec<u64>)> {
    let x_of: Vec<Option<Lit>> = vars
        .iter()
        .map(|&v| rails.get(Lit::new(v, false)))
        .collect();
    let mut true_words = vec![Vec::new(); vars.len()];
    let mut false_words = vec![Vec::new(); vars.len()];
    sample(aig, rounds, steps, seed, |vals| {
        for (k, &v) in vars.iter().enumerate() {
            let w = vals[v as usize];
            let known = x_of[k].map_or(!0, |x| !word(vals, x));
            true_words[k].push(w & known);
            false_words[k].push(!w & known);
        }
    });
    true_words.into_iter().zip(false_words).collect()
}
