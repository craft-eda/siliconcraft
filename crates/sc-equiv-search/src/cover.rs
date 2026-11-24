//! Implication candidates from counterexamples to induction (untrusted).
//!
//! An x claim (`x == 0` for the x latch of a gold register bit) can hold in every reachable
//! state and still fail the step case, because the counterexample to induction (CTI) is an
//! unreachable state. The houdini loop \[@houdini01\] cannot infer implications of its
//! candidates, so the CTI stays and the claim is dropped, and with it the x lemmas that lean
//! on it. This module proposes the clauses that exclude the CTI, after the covering
//! properties of \[@case07\] and the subclauses of the negated cube of \[@bradley07\]:
//!
//! 1. A CTI is cut down to a cube: the latches on controlling paths of the next state of the
//!    claim ([`cube_of`]; the primary inputs of the step circuit are the frame-0 latches).
//! 2. The clauses of two and three literals that are false in the CTI are the subclauses of
//!    the negated cube. A clause survives only if no sampled valid state of a simulation from
//!    reset falsifies it, x lanes masked \[@case07\] ([`cover_clauses`]). A clause is never
//!    vacuous: the CTI is a state in which it is false.
//! 3. The clauses join the claims in the next batch of the loop (`crate::induct`).
//!
//! Nothing here is trusted: a clause is a candidate that the induction must prove, and the
//! certificate check covers every claim it proves.
//!
//! Cost. `K` cubes of at most `S` literals ([`MAX_CTIS`], [`MAX_CUBE`]): the pairs and
//! triples of a cube are `S^2 / 2 + S^3 / 6` clauses, each checked on the stored words of its
//! literals with an early exit, `O(S^3 * samples / 64)` per cube at worst, a constant that
//! does not grow with the design. Memory is the words of the cube latches and their x
//! literals (`2 * K * S * samples` words), no array of the size of the design, and the
//! surviving clauses. The cubes are handled one after the other, in the order they were
//! recorded, so the result is the same at any thread count.

use std::collections::{HashMap, HashSet};

use sc_equiv_aig::aig::Node;
use sc_equiv_aig::{Aig, Lit, RailMap};

use crate::candidate::Candidate;
use crate::simulate::{SimModel, sample};
use sc_kernel::for_chunks_mut;

/// Latches per task of the sampling of the rows.
const CHUNK: usize = 1024;

/// The most CTIs recorded in one loop of the search.
pub const MAX_CTIS: usize = 16;
/// The most literals of a cube. A longer cube gives no clause and is counted. The CTIs measured
/// on cv32e40p.default have 292 to 339 literals.
pub const MAX_CUBE: usize = 400;
/// The most batches of a run, the first included.
pub const MAX_BATCHES: usize = 5;

/// The latches on controlling paths of a CTI: the literals that are true in it, by variable.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Cube {
    /// The literals true in the CTI.
    pub lits: Vec<Lit>,
}

/// The sampled simulation that filters the clauses: the settings of the other simulation
/// candidates.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Simulation {
    /// The rounds.
    pub rounds: u32,
    /// The steps of a round.
    pub steps: u32,
    /// The seed.
    pub seed: u64,
}

/// The bounds and the simulation of the covering clauses.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct CoverParams {
    /// The most CTIs recorded in a loop.
    pub max_ctis: usize,
    /// The most literals of a cube.
    pub max_cube: usize,
    /// The most batches, the first included.
    pub max_batches: usize,
    /// The simulation that filters the clauses.
    pub sim: Simulation,
}

impl CoverParams {
    /// The default bounds with the simulation `sim`.
    #[must_use]
    pub fn new(sim: Simulation) -> CoverParams {
        CoverParams {
            max_ctis: MAX_CTIS,
            max_cube: MAX_CUBE,
            max_batches: MAX_BATCHES,
            sim,
        }
    }
}

/// What a run of covering clauses did, for the statistics.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct CoverReport {
    /// The batches that ran, the first included.
    pub batches: u32,
    /// The CTIs recorded.
    pub ctis: u32,
    /// The CTIs whose cube was longer than the bound (no clause).
    pub too_long: u32,
    /// The pairs that survived the simulation.
    pub pairs: u64,
    /// The triples that survived the simulation (those with a surviving pair are not listed).
    pub triples: u64,
}

/// The pairs and triples that survive the simulation, in the order of the cubes.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Clauses {
    /// The pairs `Candidate::Or2`.
    pub pairs: Vec<Candidate>,
    /// The triples `Candidate::Or3`.
    pub triples: Vec<Candidate>,
}

/// Why a CTI gave no cube.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Cut {
    /// The cube.
    Cube(Cube),
    /// More than the bound of literals.
    TooLong,
    /// The state does not set the claim at the next step (the model is not a CTI of it).
    NotViolated,
}

/// The value of variable `v`, by an explicit stack (no recursion), memoised.
fn eval_var(
    aig: &Aig,
    state: &[bool],
    inputs: &[bool],
    memo: &mut HashMap<u32, bool>,
    var: u32,
) -> bool {
    let mut stack = vec![var];
    while let Some(&top) = stack.last() {
        if memo.contains_key(&top) {
            stack.pop();
            continue;
        }
        let val = match aig.node(top) {
            Some(Node::Input(i)) => Some(inputs.get(i).copied().unwrap_or(false)),
            Some(Node::Latch(id)) => Some(state.get(id.index()).copied().unwrap_or(false)),
            Some(Node::And(lhs, rhs)) => match (memo.get(&lhs.var()), memo.get(&rhs.var())) {
                (Some(&lv), Some(&rv)) => Some((lv ^ lhs.is_negated()) && (rv ^ rhs.is_negated())),
                (lv, rv) => {
                    if lv.is_none() {
                        stack.push(lhs.var());
                    }
                    if rv.is_none() {
                        stack.push(rhs.var());
                    }
                    None
                }
            },
            None => Some(false),
        };
        if let Some(val) = val {
            memo.insert(top, val);
            stack.pop();
        }
    }
    memo[&var]
}

/// The cube of the CTI (`state` per latch, `inputs` per input) of the claim `claim == 0`: the
/// latches on controlling paths of the next state of `claim`, in the sense of \[@case07\]: at
/// an AND gate at 1 both inputs, at an AND gate at 0 an input at 0 (the first one when both
/// are). Left out: `first`, the latch of the claim itself, and a gold value latch whose x
/// literal is 1 in the state (the clause would hold there under its x guard). `O(size)`.
#[must_use]
pub fn cube_of(
    aig: &Aig,
    rails: &RailMap,
    first: Lit,
    claim: Lit,
    state: &[bool],
    inputs: &[bool],
    max_cube: usize,
) -> Cut {
    let Some(Node::Latch(own)) = aig.node(claim.var()) else {
        return Cut::NotViolated;
    };
    // Values on demand, only in the cone of the next state of the claim and of the x literals of
    // its latches: no array of the size of the design.
    let mut memo: HashMap<u32, bool> = HashMap::new();
    let mut val_of = |v: u32| -> bool { eval_var(aig, state, inputs, &mut memo, v) };
    let value_of = |memo_val: bool, l: Lit| memo_val ^ l.is_negated();
    // The claim is violated at the next step when its literal is 1 there.
    let target = aig.latches()[own.index()].next;
    if !(value_of(val_of(target.var()), target) ^ claim.is_negated()) {
        return Cut::NotViolated;
    }
    let mut seen: HashSet<u32> = HashSet::new();
    let mut stack = vec![target.var()];
    let mut leaves: Vec<u32> = Vec::new();
    while let Some(v) = stack.pop() {
        if !seen.insert(v) {
            continue;
        }
        match aig.node(v) {
            Some(Node::Latch(_)) => leaves.push(v),
            Some(Node::And(a, b)) => {
                if val_of(v) {
                    stack.push(a.var());
                    stack.push(b.var());
                } else if !value_of(val_of(a.var()), a) {
                    stack.push(a.var());
                } else {
                    stack.push(b.var());
                }
            }
            Some(Node::Input(_)) | None => {}
        }
    }
    leaves.sort_unstable();
    let mut lits: Vec<Lit> = Vec::new();
    for v in leaves {
        if v == first.var() || v == claim.var() {
            continue;
        }
        if let Some(x) = rails.get(Lit::new(v, false))
            && value_of(val_of(x.var()), x)
        {
            continue;
        }
        lits.push(Lit::new(v, !val_of(v)));
    }
    if lits.len() > max_cube {
        return Cut::TooLong;
    }
    Cut::Cube(Cube { lits })
}

/// The rows of the sampled valid states for the latches of the cubes.
struct Rows {
    /// The index of a variable among the latches of the cubes.
    index: std::collections::HashMap<u32, usize>,
    /// Per latch, the samples (words of 64 lanes): `true_words[k]` has the lanes in which the
    /// latch is 1 and its x literal is known (0), `false_words[k]` those where it is 0.
    true_words: Vec<Vec<u64>>,
    false_words: Vec<Vec<u64>>,
}

impl Rows {
    /// The lanes in which `l` is true and not x.
    fn of(&self, l: Lit) -> &[u64] {
        let k = self.index[&l.var()];
        if l.is_negated() {
            &self.false_words[k]
        } else {
            &self.true_words[k]
        }
    }
}

/// Per variable of `vars`, the words (lanes of every sampled round and step) where it is 1 and
/// known, and where it is 0 and known. The words of a step come in the same order for every
/// variable, so index `i` is the same lanes of the same round and step in every row.
pub(crate) fn sample_rows(
    model: &SimModel,
    rails: &RailMap,
    vars: &[u32],
    sim: &Simulation,
) -> Vec<(Vec<u64>, Vec<u64>)> {
    let x_of: Vec<Option<Lit>> = vars
        .iter()
        .map(|&v| rails.get(Lit::new(v, false)))
        .collect();
    let mut both: Vec<(Vec<u64>, Vec<u64>)> = vec![(Vec::new(), Vec::new()); vars.len()];
    sample(model, sim.rounds, sim.steps, sim.seed, |st| {
        for_chunks_mut(&mut both, CHUNK, |start, chunk| {
            for (j, (t, f)) in chunk.iter_mut().enumerate() {
                let k = start + j;
                for (w, &x) in st.row(vars[k]).iter().enumerate() {
                    let known = x_of[k].map_or(!0, |xl| !st.word(xl, w));
                    t.push(x & known);
                    f.push(!x & known);
                }
            }
        });
    });
    both
}

fn rows(model: &SimModel, rails: &RailMap, cubes: &[Cube], sim: &Simulation) -> Rows {
    let mut index = std::collections::HashMap::new();
    let mut vars: Vec<u32> = Vec::new();
    for c in cubes {
        for l in &c.lits {
            index.entry(l.var()).or_insert_with(|| {
                vars.push(l.var());
                vars.len() - 1
            });
        }
    }
    let both = sample_rows(model, rails, &vars, sim);
    let (true_words, false_words) = both.into_iter().unzip();
    Rows {
        index,
        true_words,
        false_words,
    }
}

/// Whether some sampled lane has every row at 1.
fn seen(rows: &[&[u64]]) -> bool {
    let n = rows[0].len();
    (0..n).any(|w| rows.iter().fold(!0u64, |acc, r| acc & r[w]) != 0)
}

/// The clauses of two and three literals that the cubes' CTIs falsify and no sampled valid
/// state does. A triple that contains a surviving pair is implied by it and not listed. Equal
/// clauses of different cubes are listed once, at their first place. Deterministic.
#[must_use]
pub fn cover_clauses(aig: &Aig, rails: &RailMap, cubes: &[Cube], sim: &Simulation) -> Clauses {
    if cubes.is_empty() {
        return Clauses::default();
    }
    cover_clauses_on(&SimModel::new(aig), rails, cubes, sim)
}

/// [`cover_clauses`] on a model that the caller shares with other simulations of the AIG.
#[must_use]
pub fn cover_clauses_on(
    model: &SimModel,
    rails: &RailMap,
    cubes: &[Cube],
    sim: &Simulation,
) -> Clauses {
    let mut out = Clauses::default();
    if cubes.is_empty() {
        return out;
    }
    let rows = rows(model, rails, cubes, sim);
    let mut listed: HashSet<Candidate> = HashSet::new();
    for cube in cubes {
        let l = &cube.lits;
        let n = l.len();
        let r: Vec<&[u64]> = l.iter().map(|&x| rows.of(x)).collect();
        // `kept[i * n + j]`: the pair `i < j` is never seen.
        let mut kept = vec![false; n * n];
        for i in 0..n {
            for j in i + 1..n {
                if !seen(&[r[i], r[j]]) {
                    kept[i * n + j] = true;
                    let c = Candidate::or2(!l[i], !l[j]);
                    if listed.insert(c) {
                        out.pairs.push(c);
                    }
                }
            }
        }
        for i in 0..n {
            for j in i + 1..n {
                if kept[i * n + j] {
                    continue;
                }
                for k in j + 1..n {
                    if kept[i * n + k] || kept[j * n + k] || seen(&[r[i], r[j], r[k]]) {
                        continue;
                    }
                    let c = Candidate::or3(!l[i], !l[j], !l[k]);
                    if listed.insert(c) {
                        out.triples.push(c);
                    }
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use sc_equiv_aig::Init;

    use super::*;

    const SIM: Simulation = Simulation {
        rounds: 8,
        steps: 16,
        seed: 7,
    };

    /// Latches `u`, `v`, `w` load the inputs, `first` is the reset marker, `xg` is the x latch of
    /// the gold bit `g` and loads `u & v & w` (an x claim that fails in the state `u = v = w = 1`),
    /// `z` is a latch the cone does not read.
    struct Design {
        aig: Aig,
        first: Lit,
        rails: RailMap,
        u: Lit,
        v: Lit,
        w: Lit,
        xg: Lit,
        z: Lit,
    }

    fn design(sel: impl Fn(&mut sc_equiv_aig::AigBuilder, [Lit; 3]) -> Lit) -> Design {
        let mut b = Aig::builder();
        let i = [b.input("i1"), b.input("i2"), b.input("i3")];
        let f = b.latch("first", Init::One);
        b.set_next(f, Lit::FALSE);
        let first = b.latch_lit(f);
        let ids: Vec<_> = ["u", "v", "w", "xg", "g", "z"]
            .iter()
            .map(|n| b.latch(*n, Init::Zero))
            .collect();
        let l: Vec<Lit> = ids.iter().map(|&id| b.latch_lit(id)).collect();
        b.set_next(ids[0], i[0]);
        b.set_next(ids[1], i[1]);
        let nw = sel(&mut b, i);
        b.set_next(ids[2], nw);
        let uv = b.and(l[0], l[1]);
        let uvw = b.and(uv, l[2]);
        b.set_next(ids[3], uvw);
        b.set_next(ids[4], i[2]);
        b.set_next(ids[5], i[2]);
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        let mut rails = RailMap::new();
        rails.insert(l[4], l[3]);
        Design {
            aig,
            first,
            rails,
            u: l[0],
            v: l[1],
            w: l[2],
            xg: l[3],
            z: l[5],
        }
    }

    fn state_of(d: &Design, ones: &[Lit]) -> Vec<bool> {
        d.aig
            .latches()
            .iter()
            .map(|l| ones.iter().any(|o| o.var() == l.var && !o.is_negated()))
            .collect()
    }

    #[test]
    fn the_cube_holds_the_latches_on_controlling_paths_of_the_claim() {
        let d = design(|_, i| i[2]);
        // u = v = w = 1 and z = 1: the next state of xg is 1 through both inputs of the
        // gates; z and g are not read, first and xg itself are left out.
        let st = state_of(&d, &[d.u, d.v, d.w, d.z]);
        let Cut::Cube(c) = cube_of(&d.aig, &d.rails, d.first, d.xg, &st, &[false; 3], 400) else {
            panic!("a cube");
        };
        assert_eq!(c.lits, vec![d.u, d.v, d.w]);
    }

    #[test]
    fn a_zero_gate_follows_its_first_input_at_zero() {
        // xc loads `!(p & q)`: with p = q = 0 the gate is 0 through both inputs, the cube
        // takes the first input of the gate; with p = 1, q = 0 only through q.
        let mut b = Aig::builder();
        let f = b.latch("first", Init::One);
        b.set_next(f, Lit::FALSE);
        let first = b.latch_lit(f);
        let ids: Vec<_> = ["p", "q", "xc"]
            .iter()
            .map(|n| b.latch(*n, Init::Zero))
            .collect();
        let l: Vec<Lit> = ids.iter().map(|&id| b.latch_lit(id)).collect();
        b.set_next(ids[0], Lit::FALSE);
        b.set_next(ids[1], Lit::FALSE);
        let pq = b.and(l[0], l[1]);
        b.set_next(ids[2], !pq);
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        let Some(Node::And(ga, _)) = aig.node(pq.var()) else {
            panic!("a gate");
        };
        let rails = RailMap::new();
        let Cut::Cube(c) = cube_of(&aig, &rails, first, l[2], &[false; 4], &[], 400) else {
            panic!("a cube");
        };
        assert_eq!(c.lits, vec![Lit::new(ga.var(), true)]);
        let st = [false, true, false, false];
        let Cut::Cube(c) = cube_of(&aig, &rails, first, l[2], &st, &[], 400) else {
            panic!("a cube");
        };
        assert_eq!(c.lits, vec![!l[1]]);
    }

    #[test]
    fn a_state_that_does_not_set_the_claim_gives_no_cube() {
        let d = design(|_, i| i[2]);
        let st = state_of(&d, &[d.u, d.v]);
        assert_eq!(
            cube_of(&d.aig, &d.rails, d.first, d.xg, &st, &[false; 3], 400),
            Cut::NotViolated
        );
    }

    #[test]
    fn a_longer_cube_than_the_bound_is_counted_not_cut() {
        let d = design(|_, i| i[2]);
        let st = state_of(&d, &[d.u, d.v, d.w]);
        assert_eq!(
            cube_of(&d.aig, &d.rails, d.first, d.xg, &st, &[false; 3], 2),
            Cut::TooLong
        );
    }

    #[test]
    fn a_gold_latch_with_its_x_literal_set_is_left_out() {
        // The claim reads `g` (a gold value latch with the rail `xg`) when `xg` is 1.
        let mut b = Aig::builder();
        let f = b.latch("first", Init::One);
        b.set_next(f, Lit::FALSE);
        let first = b.latch_lit(f);
        let ids: Vec<_> = ["g", "gx", "h", "hx", "xc"]
            .iter()
            .map(|n| b.latch(*n, Init::Zero))
            .collect();
        let l: Vec<Lit> = ids.iter().map(|&id| b.latch_lit(id)).collect();
        for &id in &ids[..4] {
            b.set_next(id, Lit::FALSE);
        }
        let gh = b.and(l[0], l[2]);
        b.set_next(ids[4], gh);
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        let mut rails = RailMap::new();
        rails.insert(l[0], l[1]);
        rails.insert(l[2], l[3]);
        // State order: first, g, gx, h, hx, xc. g = h = 1 with both x literals 0.
        let st = [false, true, false, true, false, false];
        let Cut::Cube(c) = cube_of(&aig, &rails, first, l[4], &st, &[], 400) else {
            panic!("a cube");
        };
        assert_eq!(c.lits, vec![l[0], l[2]]);
        // gx = 1: g is x, left out.
        let st = [false, true, true, true, false, false];
        let Cut::Cube(c) = cube_of(&aig, &rails, first, l[4], &st, &[], 400) else {
            panic!("a cube");
        };
        assert_eq!(c.lits, vec![l[2]], "g is left out: its x literal is 1");
    }

    #[test]
    fn a_pair_that_a_sampled_state_shows_is_not_proposed() {
        // u and v load independent inputs: every combination is sampled.
        let d = design(|_, i| i[2]);
        let cube = Cube {
            lits: vec![d.u, d.v],
        };
        let c = cover_clauses(&d.aig, &d.rails, &[cube], &SIM);
        assert_eq!(c.pairs, Vec::new());
        assert_eq!(c.triples, Vec::new());
    }

    #[test]
    fn a_pair_never_sampled_is_proposed_sorted_and_negated() {
        // w loads `!i1`, u loads `i1`: u and w are never 1 together.
        let d = design(|_, i| !i[0]);
        let cube = Cube {
            lits: vec![d.u, d.w],
        };
        let c = cover_clauses(&d.aig, &d.rails, &[cube.clone(), cube], &SIM);
        assert_eq!(c.pairs, vec![Candidate::or2(!d.u, !d.w)]);
        assert_eq!(Candidate::or2(!d.w, !d.u), Candidate::or2(!d.u, !d.w));
        assert_eq!(c.triples, Vec::new());
    }

    #[test]
    fn an_x_lane_does_not_kill_a_clause() {
        // g = 1 and u = 1 are sampled together only when g is x: the clause survives, as its
        // lemma holds there under the x guard of g.
        let mut b = Aig::builder();
        let i = b.input("i");
        let ids: Vec<_> = ["g", "gx", "u"]
            .iter()
            .map(|n| b.latch(*n, Init::Zero))
            .collect();
        let l: Vec<Lit> = ids.iter().map(|&id| b.latch_lit(id)).collect();
        b.set_next(ids[0], i);
        b.set_next(ids[1], i);
        b.set_next(ids[2], i);
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        let mut rails = RailMap::new();
        rails.insert(l[0], l[1]);
        let cube = Cube {
            lits: vec![l[0], l[2]],
        };
        let c = cover_clauses(&aig, &rails, std::slice::from_ref(&cube), &SIM);
        assert_eq!(c.pairs, vec![Candidate::or2(!l[0], !l[2])]);
        // Without the rail the same states kill it.
        let c = cover_clauses(&aig, &RailMap::new(), &[cube], &SIM);
        assert_eq!(c.pairs, Vec::new());
    }

    #[test]
    fn a_triple_with_no_surviving_pair_is_proposed() {
        // w loads `i3 & !(i1 & i2)`: u, v and w are never 1 together, each pair is.
        let d = design(|b, i| {
            let both = b.and(i[0], i[1]);
            b.and(i[2], !both)
        });
        let cube = Cube {
            lits: vec![d.u, d.v, d.w],
        };
        let c = cover_clauses(&d.aig, &d.rails, &[cube], &SIM);
        assert_eq!(c.pairs, Vec::new());
        assert_eq!(c.triples, vec![Candidate::or3(!d.u, !d.v, !d.w)]);
    }
}
