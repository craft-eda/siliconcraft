//! The cone of influence of some bads: the model that a partial certificate is checked
//! against.
//!
//! [`cut_with`] keeps every input, and the latches and gates that the kept bads and `first` read,
//! directly or through the next state of a latch, and the variables of every lemma that touches
//! them; the other latches and gates go. This is the
//! cone of influence reduction \[@clarke99\]: the cut holds every node that a kept bad
//! depends on, with the same gates, next states and initial values, so in every run on the same
//! inputs each kept bad has the same value in the cut as in the whole model. A proof of a kept
//! bad on the cut is therefore a proof of that bad in the whole model. The model's outputs are
//! not properties and are left out. The cut is the only trusted step; the certificate checker
//! decides whether the lemmas that are left are inductive on it.
//!
//! [`lemmas`] keeps the lemmas whose literals and guards all lie in the cut, in the cut's
//! literals. A dropped lemma can only make the witness fail the check, never pass it.
//!
//! Cost: one worklist pass over the model and the lemma variables to mark the cone ([`cone_marks`])
//! and one pass to copy it: `O(size + lemma variables)` time and a few words per variable.

use sc_equiv_aig::aig::Node;
use sc_equiv_aig::{Aig, Lit, RailMap};
use sc_equiv_search::candidate::Candidate;
use sc_equiv_search::witness::Extras;

/// A model cut to a cone, with the variable of each model variable in the cut.
pub(crate) struct Cut {
    /// The cut model: the kept bads, in the order asked for.
    pub aig: Aig,
    /// The extra gates of the witness that the cone reaches, in the cut's variables (they
    /// follow the variables of `aig`; they are not gates of the cut model).
    pub extras: Extras,
    /// Per model variable, its variable in the cut, or 0 when it is outside.
    map: Vec<u32>,
}

impl Cut {
    /// The literal of the cut for a model literal; the constants map to themselves. `None` when
    /// the variable is outside the cut.
    pub fn lit(&self, l: Lit) -> Option<Lit> {
        if l.is_const() {
            return Some(l);
        }
        match self.map.get(l.var() as usize) {
            Some(&v) if v != 0 => Some(Lit::new(v, l.is_negated())),
            _ => None,
        }
    }
}

/// The variables of the lemma `c`: its literals and the x rails of its guards.
fn lemma_vars(c: &Candidate, rails: &RailMap) -> Vec<u32> {
    let mut out = Vec::new();
    for l in c.lits() {
        out.push(l.var());
        if let Some(x) = rails.get(l) {
            out.push(x.var());
        }
    }
    out.retain(|&v| v != 0);
    out
}

/// A compressed list of lists, `rows[r]` for `r < n`, built from `(row, item)` pairs.
struct Csr {
    start: Vec<u32>,
    items: Vec<u32>,
}

impl Csr {
    fn new(n: usize, pairs: &[(u32, u32)]) -> Self {
        let mut start = vec![0u32; n + 1];
        for &(r, _) in pairs {
            start[r as usize + 1] += 1;
        }
        for r in 0..n {
            start[r + 1] += start[r];
        }
        let mut fill = start.clone();
        let mut items = vec![0u32; pairs.len()];
        for &(r, x) in pairs {
            items[fill[r as usize] as usize] = x;
            fill[r as usize] += 1;
        }
        Self { start, items }
    }

    fn row(&self, r: usize) -> &[u32] {
        &self.items[self.start[r] as usize..self.start[r + 1] as usize]
    }
}

/// The variables of the cut: the cone of the kept bads and of `first`, closed under the
/// lemmas. A lemma touches the cone when one of its variables (or the x rail of a guard) is a
/// function of a latch of the cone, directly or through gates; it is taken, its variables
/// come into the cone with their fan-in and the next states of their latches, and the new
/// latches may make further lemmas touch it, until no lemma touches the cone that is not in
/// it. Inputs do not count: a lemma holds for every input.
///
/// Why: the lemmas hold together, and a lemma inside the cone can be inductive only through a
/// lemma that relates a latch of the cone to a latch outside it (two registers of the cone are
/// equal because each equals a register outside it) or that constrains a gate which no bad
/// reads but which is a function of latches of the cone. The lemmas that stay outside are
/// functions of latches outside the cone and of the inputs, which the cone does not read.
/// With `first` 0, any state of the cone extends by the outside part of any state one step
/// after reset: all lemmas hold there for every input (Base and Inductive on the model), and
/// the cone does not read that part. With `first` 1 the lemmas hold vacuously. So the lemmas
/// inside the cut are inductive on the cut when all lemmas are on the model.
///
/// Cost: one worklist pass. Each variable is marked once, is made a function of the cone once,
/// and each gate operand edge, each lemma variable and each lemma is visited once:
/// `O(size + lemma variables)` time, and a few words per variable and per lemma variable.
///
/// The extra gates of the witness are nodes of the same graph: a lemma over one takes the
/// gate, its definition and the model cone under it into the cone, and an extra gate is a
/// function of every latch under it, so a lemma on it touches the cone through them.
fn cone_marks(
    aig: &Aig,
    extras: &Extras,
    keep: &[u32],
    first: Lit,
    lemmas: &[Candidate],
    rails: &RailMap,
) -> Vec<bool> {
    let n = aig.num_vars() as usize + 1 + extras.len();
    // Fan-out of every variable into the gates that read it, and the lemmas of every variable.
    let mut reads = Vec::with_capacity(2 * (aig.num_ands() + extras.len()));
    for (g, lhs, rhs) in aig.ands() {
        reads.extend([(lhs.var(), g), (rhs.var(), g)]);
    }
    for (k, &(lhs, rhs)) in extras.gates().iter().enumerate() {
        let g = extras.var(k);
        reads.extend([(lhs.var(), g), (rhs.var(), g)]);
    }
    let fanout = Csr::new(n, &reads);
    let vars: Vec<Vec<u32>> = lemmas.iter().map(|c| lemma_vars(c, rails)).collect();
    let mut tied = Vec::new();
    for (k, vs) in vars.iter().enumerate() {
        let k = u32::try_from(k).unwrap_or(u32::MAX);
        tied.extend(vs.iter().map(|&v| (v, k)));
    }
    let of_var = Csr::new(n, &tied);

    let mut taken = vec![false; lemmas.len()];
    let mut inside = vec![false; n];
    // `reach[v]`: `v` is a function of a latch of the cone. `fresh` holds those not yet spread.
    let mut reach = vec![false; n];
    let mut fresh: Vec<u32> = Vec::new();
    let mut stack: Vec<u32> = keep
        .iter()
        .filter_map(|&k| aig.bads().get(k as usize).map(|(_, l)| l.var()))
        .chain([first.var()])
        .collect();
    loop {
        while let Some(v) = stack.pop() {
            if v == 0 || inside[v as usize] {
                continue;
            }
            inside[v as usize] = true;
            if let Some((lhs, rhs)) = extras.node(v) {
                stack.extend([lhs.var(), rhs.var()]);
                continue;
            }
            match aig.node(v) {
                Some(Node::And(lhs, rhs)) => stack.extend([lhs.var(), rhs.var()]),
                Some(Node::Latch(id)) => {
                    stack.push(aig.latches()[id.index()].next.var());
                    reach[v as usize] = true;
                    fresh.push(v);
                }
                Some(Node::Input(_)) | None => {}
            }
        }
        let Some(v) = fresh.pop() else { break };
        for &g in fanout.row(v as usize) {
            if !std::mem::replace(&mut reach[g as usize], true) {
                fresh.push(g);
            }
        }
        for &k in of_var.row(v as usize) {
            if !std::mem::replace(&mut taken[k as usize], true) {
                stack.extend(&vars[k as usize]);
            }
        }
    }
    inside
}

/// `aig` cut to the cone of the bads `keep` (indices, in that order) and of `first`, closed
/// under `lemmas` (see [`cone_marks`]); see the module description.
#[cfg(test)]
pub(crate) fn cut(
    aig: &Aig,
    keep: &[u32],
    first: Lit,
    lemmas: &[Candidate],
    rails: &RailMap,
) -> Cut {
    cut_with(
        aig,
        &Extras::none(aig.num_vars()),
        keep,
        first,
        lemmas,
        rails,
    )
}

/// `cut` for lemmas that may name the extra gates `extras` of the witness. The cut keeps
/// the extra gates in the cone (renumbered after the variables of the cut model) in
/// [`Cut::extras`], and [`Cut::lit`] maps their literals.
pub(crate) fn cut_with(
    aig: &Aig,
    extras: &Extras,
    keep: &[u32],
    first: Lit,
    lemmas: &[Candidate],
    rails: &RailMap,
) -> Cut {
    // Extras built against another model would alias its gates (see `witness_with`).
    assert_eq!(
        extras.base(),
        aig.num_vars(),
        "the extra gates follow another model"
    );
    let vars = aig.num_vars() as usize;
    let inside = cone_marks(aig, extras, keep, first, lemmas, rails);
    let names: Vec<&str> = aig.inputs().map(|(name, _)| name).collect();
    let mut out = Aig::builder();
    let mut map = vec![0u32; vars + 1 + extras.len()];
    let mut latches = Vec::new();
    for var in 1..=aig.num_vars() {
        let lit = match aig.node(var) {
            Some(Node::Input(k)) => out.input(names.get(k).copied().unwrap_or("")),
            Some(Node::Latch(id)) if inside[var as usize] => {
                let l = &aig.latches()[id.index()];
                let new = out.latch(l.name.clone(), l.init);
                latches.push((new, l.next));
                out.latch_lit(new)
            }
            Some(Node::And(lhs, rhs)) if inside[var as usize] => {
                // Operands of a gate in the cone are in the cone, and come first.
                let mapped = |l: Lit| Lit::new(map[l.var() as usize], l.is_negated());
                out.and(mapped(lhs), mapped(rhs))
            }
            _ => continue,
        };
        map[var as usize] = lit.var();
    }
    let mapped = |l: Lit| Lit::new(map[l.var() as usize], l.is_negated());
    for (id, next) in latches {
        out.set_next(id, mapped(next));
    }
    for &k in keep {
        if let Some((name, l)) = aig.bads().get(k as usize) {
            out.bad(name.clone(), mapped(*l));
        }
    }
    // The extra gates of the cone follow the variables of the cut model. Operands of a kept
    // gate are kept, and come first.
    let base = out.num_vars();
    let mut kept = Vec::new();
    for (k, &(lhs, rhs)) in extras.gates().iter().enumerate() {
        let var = extras.var(k);
        if !inside[var as usize] {
            continue;
        }
        let m = |l: Lit| Lit::new(map[l.var() as usize], l.is_negated());
        kept.push((m(lhs), m(rhs)));
        map[var as usize] = base + u32::try_from(kept.len()).unwrap_or(u32::MAX - base);
    }
    let extras = match Extras::new(base, kept) {
        Ok(e) => e,
        Err(e) => unreachable!("the extra gates of a cone follow their operands: {e}"),
    };
    match out.finish() {
        Ok(aig) => Cut { aig, extras, map },
        Err(e) => unreachable!("a cone of a valid graph: {e}"),
    }
}

/// The lemmas (with the rails of their gold literals) that lie in `cut`, in its literals: a
/// lemma is kept only when its literals and the x rails of its guards are all in the cut.
pub(crate) fn lemmas(
    cut: &Cut,
    lemmas: &[Candidate],
    rails: &RailMap,
) -> (Vec<Candidate>, RailMap) {
    let mut out = Vec::new();
    let mut new_rails = RailMap::new();
    for c in lemmas {
        let lits = c.lits();
        let all_in = lits
            .iter()
            .all(|&l| cut.lit(l).is_some() && rails.get(l).is_none_or(|x| cut.lit(x).is_some()));
        if !all_in {
            continue;
        }
        for &l in &lits {
            if let (Some(x), Some(nl)) = (rails.get(l), cut.lit(l))
                && let Some(nx) = cut.lit(x)
            {
                new_rails.insert(nl, nx);
            }
        }
        let m = |l: Lit| cut.lit(l).unwrap_or(Lit::FALSE);
        out.push(match *c {
            Candidate::Equal(a, b) => Candidate::Equal(m(a), m(b)),
            Candidate::Inverse(a, b) => Candidate::Inverse(m(a), m(b)),
            Candidate::Const(a, v) => Candidate::Const(m(a), v),
            Candidate::EqualWhen(a, b, g) => Candidate::EqualWhen(m(a), m(b), m(g)),
            Candidate::Or2(a, b) => Candidate::or2(m(a), m(b)),
            Candidate::Or3(a, b, c) => Candidate::or3(m(a), m(b), m(c)),
        });
    }
    (out, new_rails)
}

#[cfg(test)]
#[allow(
    clippy::many_single_char_names,
    reason = "the signals of a small hand-made graph"
)]
mod tests {
    use std::collections::BTreeMap;

    use sc_equiv_aig::{Aig, Form, Init, Lit, RailMap, write};
    use sc_equiv_cert::aiger::Aig as CertAig;
    use sc_equiv_cert::check::{Kind, Options, check};
    use sc_equiv_cert::solver::{Answer, Cnf, SolveError, Solver};
    use sc_equiv_search::candidate::Candidate;
    use sc_equiv_search::witness::{Extras, witness, witness_with};

    use super::{cut, cut_with, lemmas};

    /// Inputs `i`, `j`; latch `first` (starts 1, next 0); latch `b` (next `j`); gate
    /// `nb = j & b`; latch `a` (next `na = i & !a`); bads `p = a & i` and `q = nb`. `b` and `nb`
    /// come before the cone of `p`, so cutting them moves every variable of that cone.
    fn model() -> (Aig, [Lit; 6]) {
        let mut g = Aig::builder();
        let i = g.input("i");
        let j = g.input("j");
        let f = g.latch("first", Init::One);
        let b = g.latch("b", Init::Free);
        let bl = g.latch_lit(b);
        let nb = g.and(j, bl);
        let a = g.latch("a", Init::Zero);
        let (fl, al) = (g.latch_lit(f), g.latch_lit(a));
        let na = g.and(i, !al);
        let p = g.and(al, i);
        g.set_next(f, Lit::FALSE);
        g.set_next(a, na);
        g.set_next(b, j);
        g.bad("p", p);
        g.bad("q", nb);
        (g.finish().unwrap(), [i, fl, al, bl, p, na])
    }

    #[test]
    fn the_cut_keeps_the_cone_of_the_kept_bads_and_first() {
        let (m, [i, f, a, b, p, na]) = model();
        let c = cut(&m, &[0], f, &[], &RailMap::new());
        // Both inputs; latches first and a, not b; the gates of a's next state and of p.
        assert_eq!(c.aig.inputs().count(), 2);
        let names: Vec<&str> = c.aig.latches().iter().map(|l| l.name.as_str()).collect();
        assert_eq!(names, ["first", "a"]);
        assert_eq!(c.aig.bads().len(), 1);
        assert_eq!(c.aig.bads()[0].0, "p");
        assert_eq!(c.lit(b), None);
        assert_eq!(c.lit(i), Some(i));
        // Every variable of the cone moved; the gates read the cut's literals with their
        // polarity, the latch keeps its next state and its initial value, the bad its gate.
        let (ca, cna, cp) = (c.lit(a).unwrap(), c.lit(na).unwrap(), c.lit(p).unwrap());
        assert_ne!(ca, a);
        let gates: Vec<(u32, Lit, Lit)> = c.aig.ands().collect();
        assert_eq!(gates, [(cna.var(), i, !ca), (cp.var(), ca, i)]);
        let la = &c.aig.latches()[1];
        assert_eq!((la.init, la.next), (Init::Zero, cna));
        assert_eq!(Lit::new(la.var, false), ca);
        assert_eq!(c.aig.latches()[0].next, Lit::FALSE);
        assert_eq!(c.aig.bads()[0].1, cp);
        // The cone of q: first, b and its gate.
        let c = cut(&m, &[1], f, &[], &RailMap::new());
        let names: Vec<&str> = c.aig.latches().iter().map(|l| l.name.as_str()).collect();
        assert_eq!(names, ["first", "b"]);
        assert_eq!(c.aig.ands().count(), 1);
        assert_eq!(c.lit(a), None);
    }

    #[test]
    fn only_lemmas_inside_the_cut_are_kept() {
        let (m, [i, f, a, b, _, _]) = model();
        let c = cut(&m, &[0], f, &[], &RailMap::new());
        let mut rails = RailMap::new();
        rails.insert(a, i);
        let (kept, r) = lemmas(
            &c,
            &[
                Candidate::Const(a, false),
                Candidate::Equal(a, b),
                Candidate::Inverse(i, a),
            ],
            &rails,
        );
        let (na, ni) = (c.lit(a).unwrap(), c.lit(i).unwrap());
        assert_eq!(
            kept,
            vec![Candidate::Const(na, false), Candidate::Inverse(ni, na)]
        );
        assert_eq!(r.get(na), Some(ni));
        // A clause keeps the polarity of its literals; one with a literal outside the cut goes.
        let (kept, _) = lemmas(
            &c,
            &[
                Candidate::or2(!a, i),
                Candidate::or3(a, !i, b),
                Candidate::or2(a, b),
            ],
            &RailMap::new(),
        );
        assert_eq!(kept, vec![Candidate::or2(!na, ni)]);
        // A guard outside the cut drops the lemma.
        let mut rails = RailMap::new();
        rails.insert(a, b);
        let (kept, _) = lemmas(&c, &[Candidate::Const(a, false)], &rails);
        assert_eq!(kept, []);
    }

    /// A small DPLL with unit propagation, enough for the CNFs of a model of a few latches.
    struct Dpll;

    fn dpll(clauses: &[Vec<i32>], assign: &mut Vec<i8>) -> bool {
        let mut trail = Vec::new();
        loop {
            let mut changed = false;
            for c in clauses {
                let (mut sat, mut free, mut n_free) = (false, 0, 0);
                for &l in c {
                    let v = assign[l.unsigned_abs() as usize];
                    if v == 0 {
                        n_free += 1;
                        free = l;
                    } else if (v > 0) == (l > 0) {
                        sat = true;
                        break;
                    }
                }
                if sat {
                    continue;
                }
                if n_free == 0 {
                    for v in trail {
                        assign[v] = 0;
                    }
                    return false;
                }
                if n_free == 1 {
                    assign[free.unsigned_abs() as usize] = if free > 0 { 1 } else { -1 };
                    trail.push(free.unsigned_abs() as usize);
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        let Some(v) = (1..assign.len()).find(|&v| assign[v] == 0) else {
            return true;
        };
        for val in [1, -1] {
            assign[v] = val;
            if dpll(clauses, assign) {
                return true;
            }
        }
        assign[v] = 0;
        for v in trail {
            assign[v] = 0;
        }
        false
    }

    impl Solver for Dpll {
        fn solve(&self, cnf: &Cnf, _slot: usize) -> Result<Answer, SolveError> {
            let clauses: Vec<Vec<i32>> = cnf
                .lits
                .split(|&l| l == 0)
                .take(cnf.clauses as usize)
                .map(<[i32]>::to_vec)
                .collect();
            let mut assign = vec![0i8; cnf.vars as usize + 1];
            Ok(if dpll(&clauses, &mut assign) {
                Answer::Sat
            } else {
                Answer::Unsat
            })
        }
    }

    fn read(g: &Aig) -> CertAig {
        let mut bytes = Vec::new();
        write(g, &mut bytes, Form::Binary).unwrap();
        sc_equiv_cert::aiger::read(bytes.as_slice()).unwrap()
    }

    /// Input `i`; latches `first`, `c`, `e`, `a`, `b`, `d`, `u`, `w` (all reset 0 but `first`);
    /// `c`, `e`, `a`, `b`, `u`, `w` take `i`, `d` takes `a & !b`; the bad is `d`. The cone of the
    /// bad is `first`, `a`, `b`, `d`. `x` is `a & !b` built a second time, a gate that no bad
    /// reads. `a` and `b` are always equal, which the cone alone cannot see.
    struct Fixture {
        m: Aig,
        first: Lit,
        l: BTreeMap<&'static str, Lit>,
        x: Lit,
    }

    fn fixture() -> Fixture {
        let mut g = Aig::builder();
        let i = g.input("i");
        let f = g.latch("first", Init::One);
        let mut ids = Vec::new();
        for name in ["c", "e", "a", "b", "d", "u", "w"] {
            ids.push((name, g.latch(name, Init::Zero)));
        }
        let l: BTreeMap<&'static str, Lit> =
            ids.iter().map(|&(n, id)| (n, g.latch_lit(id))).collect();
        let nd = g.and(l["a"], !l["b"]);
        let x = g.and(l["a"], !l["b"]);
        g.set_next(f, Lit::FALSE);
        for &(name, id) in &ids {
            g.set_next(id, if name == "d" { nd } else { i });
        }
        g.bad("p", l["d"]);
        let m = g.finish().unwrap();
        let first = Lit::new(m.latches()[0].var, false);
        Fixture { m, first, l, x }
    }

    /// The cut of the fixture (closed under `lemma_set`, or the cone alone) with the witness of
    /// the lemmas that lie in it.
    fn cut_and_witness(
        fx: &Fixture,
        lemma_set: &[Candidate],
        rails: &RailMap,
        closed: bool,
    ) -> (Aig, Aig, usize) {
        let given: &[Candidate] = if closed { lemma_set } else { &[] };
        let cutm = cut(&fx.m, &[0], fx.first, given, rails);
        let (kept, kr) = lemmas(&cutm, lemma_set, rails);
        let w = witness(&cutm.aig, &kept, &kr, cutm.lit(fx.first).unwrap(), &[0]).unwrap();
        (cutm.aig, w, kept.len())
    }

    /// The latch names of the cut, the number of lemmas it keeps and the failed obligations of
    /// the checker on it.
    fn run(
        fx: &Fixture,
        lemma_set: &[Candidate],
        rails: &RailMap,
        closed: bool,
    ) -> (Vec<String>, usize, Vec<Kind>) {
        let (m, w, kept) = cut_and_witness(fx, lemma_set, rails, closed);
        let r = check(&read(&m), &read(&w), &Dpll, &Options::default()).unwrap();
        let names = m.latches().iter().map(|l| l.name.clone()).collect();
        (names, kept, r.failed_kinds())
    }

    fn names(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| (*s).to_owned()).collect()
    }

    fn class_lemmas(fx: &Fixture) -> Vec<Candidate> {
        let l = &fx.l;
        vec![
            Candidate::Equal(l["c"], l["a"]),
            Candidate::Equal(l["c"], l["b"]),
            Candidate::Const(l["d"], false),
        ]
    }

    fn gate_lemmas(fx: &Fixture) -> Vec<Candidate> {
        vec![
            Candidate::Const(fx.x, false),
            Candidate::Const(fx.l["d"], false),
        ]
    }

    /// Registers `a` and `b` of the cone are equal because each equals `c`, a register
    /// outside the cone (the representative of their class). Cutting to the cone alone drops
    /// the two equalities and `d = 0` is not inductive on the cut; the closed cut keeps them
    /// and the checker accepts.
    #[test]
    fn a_register_class_with_its_representative_outside_the_cone_is_cut_whole() {
        let fx = fixture();
        let set = class_lemmas(&fx);
        let rails = RailMap::new();
        assert_eq!(
            run(&fx, &set, &rails, false),
            (names(&["first", "a", "b", "d"]), 1, vec![Kind::Inductive])
        );
        assert_eq!(
            run(&fx, &set, &rails, true),
            (names(&["first", "c", "a", "b", "d"]), 3, vec![])
        );
    }

    /// A lemma on a gate that no bad reads, but that is a function of latches of the cone
    /// (`x = a & !b`, `x = 0`), is what `d = 0` needs. It shares no variable with the cone, so
    /// only the latches in its fan-in tie it to the cut.
    #[test]
    fn a_lemma_on_a_gate_outside_the_cone_that_reads_the_cone_is_kept() {
        let fx = fixture();
        let set = gate_lemmas(&fx);
        let rails = RailMap::new();
        assert_eq!(
            run(&fx, &set, &rails, false),
            (names(&["first", "a", "b", "d"]), 1, vec![Kind::Inductive])
        );
        assert_eq!(
            run(&fx, &set, &rails, true),
            (names(&["first", "a", "b", "d"]), 2, vec![])
        );
    }

    /// `c = a` brings `c` into the cut, which makes `e = c` touch it, which brings `e`, and so
    /// on: the closure runs to a fixed point.
    #[test]
    fn the_closure_follows_a_chain_of_lemmas() {
        let fx = fixture();
        let l = &fx.l;
        let set = [
            Candidate::Equal(l["c"], l["a"]),
            Candidate::Equal(l["e"], l["c"]),
            Candidate::Equal(l["u"], l["e"]),
            Candidate::Const(l["d"], false),
        ];
        let (latches, kept, _) = run(&fx, &set, &RailMap::new(), true);
        assert_eq!(latches, names(&["first", "c", "e", "a", "b", "d", "u"]));
        assert_eq!(kept, 4);
    }

    /// A lemma between latches that the cone does not touch stays out, with its latches.
    #[test]
    fn a_lemma_outside_the_cone_stays_out() {
        let fx = fixture();
        let l = &fx.l;
        let set = [
            Candidate::Equal(l["u"], l["w"]),
            Candidate::Equal(l["c"], l["a"]),
        ];
        let (latches, kept, _) = run(&fx, &set, &RailMap::new(), true);
        assert_eq!(latches, names(&["first", "c", "a", "b", "d"]));
        assert_eq!(kept, 1);
    }

    /// A lemma between latches outside the cone is tied to it only through the x rail of a
    /// guard that is a latch of the cone: it comes in with its latches and its rail.
    #[test]
    fn a_lemma_tied_to_the_cone_only_through_its_x_rail_is_kept() {
        let fx = fixture();
        let l = &fx.l;
        let set = [Candidate::Equal(l["u"], l["w"])];
        let mut rails = RailMap::new();
        rails.insert(l["u"], l["a"]);
        let (latches, kept, _) = run(&fx, &set, &rails, true);
        assert_eq!(latches, names(&["first", "a", "b", "d", "u", "w"]));
        assert_eq!(kept, 1);
        let (latches, kept, _) = run(&fx, &set, &RailMap::new(), true);
        assert_eq!(latches, names(&["first", "a", "b", "d"]));
        assert_eq!(kept, 0);
    }

    /// The fixture with one extra gate `g = !a & !c` (`wrong`: `!a & c`), so that `e = !g` is
    /// `a | c` (`wrong`: `a | !c`), and the lemmas `a == c`, `b == c`, `d == 0` and `e == a`.
    /// The lemma holds only because of `a == c`, and no model gate is `e`, so a dropped or
    /// constant extra gate fails it. The cut model, the witness and the number of lemmas and
    /// of extra gates the cut keeps.
    fn extra_cert(wrong: bool) -> (Aig, Aig, usize, usize) {
        let fx = fixture();
        let l = &fx.l;
        let rails = RailMap::new();
        let base = fx.m.num_vars();
        let def = (!l["a"], if wrong { l["c"] } else { !l["c"] });
        let extras = Extras::new(base, vec![def]).unwrap();
        let e = Lit::new(extras.var(0), true);
        let mut set = class_lemmas(&fx);
        set.push(Candidate::Equal(e, l["a"]));
        let c = cut_with(&fx.m, &extras, &[0], fx.first, &set, &rails);
        let (kept, kr) = lemmas(&c, &set, &rails);
        let first = c.lit(fx.first).unwrap();
        let (w, map) = witness_with(&c.aig, &c.extras, &kept, &kr, first, &[0]).unwrap();
        // The extra gate is a gate of the witness that the cut model does not have.
        assert_eq!(map.len(), c.aig.num_vars() as usize + 1 + c.extras.len());
        (c.aig, w, kept.len(), c.extras.len())
    }

    /// An extra gate that defines a sum bit is a gate of the witness and not of the model; the
    /// lemma "extra gate == model node" is proved by the checker, and the model stays the cut.
    #[test]
    fn a_lemma_over_an_extra_gate_is_proved() {
        let (m, w, kept, extras) = extra_cert(false);
        assert_eq!((kept, extras), (4, 1));
        // The cut model has no gate for `e`: it is a gate of the witness only.
        assert_eq!(m.num_ands(), 1);
        let r = check(&read(&m), &read(&w), &Dpll, &Options::default()).unwrap();
        assert_eq!(r.failed_kinds(), vec![]);
    }

    /// A wrong definition of the extra gate gives a lemma that is not inductive: the checker
    /// rejects it, and no gate of the model changed.
    #[test]
    fn a_wrong_extra_gate_definition_is_rejected() {
        let (m, w, kept, extras) = extra_cert(true);
        assert_eq!((kept, extras), (4, 1));
        let r = check(&read(&m), &read(&w), &Dpll, &Options::default()).unwrap();
        assert_eq!(r.failed_kinds(), vec![Kind::Inductive]);
    }

    /// A lemma over an extra gate pulls in the definition and the model cone under it: the gate
    /// reads a latch of the cone, so the lemma touches the cone, and its other latch comes in.
    /// A lemma over an extra gate that reads no latch of the cone stays out.
    #[test]
    fn the_closure_follows_a_lemma_through_an_extra_gate() {
        let (m, [i, f, a, b, ..]) = model();
        let base = m.num_vars();
        let rails = RailMap::new();
        let names = |c: &super::Cut| -> Vec<String> {
            c.aig.latches().iter().map(|l| l.name.clone()).collect()
        };
        let touching = Extras::new(base, vec![(a, b)]).unwrap();
        let e = Lit::new(touching.var(0), false);
        let set = [Candidate::Const(e, false)];
        let c = cut_with(&m, &touching, &[0], f, &set, &rails);
        assert_eq!(names(&c), ["first", "b", "a"]);
        assert_eq!(c.extras.len(), 1);
        assert_eq!(
            c.extras.node(c.extras.var(0)),
            Some((c.lit(a).unwrap(), c.lit(b).unwrap()))
        );
        assert_eq!(c.lit(e), Some(Lit::new(c.extras.var(0), false)));
        let (kept, _) = lemmas(&c, &set, &rails);
        assert_eq!(kept, [Candidate::Const(c.lit(e).unwrap(), false)]);
        // Without the lemma the cone alone is cut, and the extra gate is not in it.
        let c = cut_with(&m, &touching, &[0], f, &[], &rails);
        assert_eq!(names(&c), ["first", "a"]);
        assert_eq!((c.extras.len(), c.lit(e)), (0, None));
        // An extra gate over the latch `b` and the input `i` only: no latch of the cone.
        let apart = Extras::new(base, vec![(b, i)]).unwrap();
        let e = Lit::new(apart.var(0), false);
        let set = [Candidate::Const(e, false)];
        let c = cut_with(&m, &apart, &[0], f, &set, &rails);
        assert_eq!(names(&c), ["first", "a"]);
        assert_eq!(c.extras.len(), 0);
        assert_eq!(lemmas(&c, &set, &rails).0, []);
    }

    /// Extra gates built against a smaller model would alias gates of this one: refused.
    #[test]
    #[should_panic(expected = "the extra gates follow another model")]
    fn extras_of_another_model_are_refused_by_the_cut() {
        let (m, [_, f, a, b, ..]) = model();
        let ex = Extras::new(m.num_vars() - 1, vec![(a, b)]).unwrap();
        let _ = cut_with(&m, &ex, &[0], f, &[], &RailMap::new());
    }

    /// The extra gate is no gate of the cut model, but it is one of the witness, and the cut
    /// keeps a chain of them in order with their operands renumbered.
    #[test]
    fn a_chain_of_extra_gates_keeps_its_order() {
        let (m, [_, f, a, b, ..]) = model();
        let base = m.num_vars();
        let e0 = Lit::new(base + 1, false);
        let e1 = Lit::new(base + 2, false);
        let ex = Extras::new(base, vec![(a, b), (e0, !a)]).unwrap();
        let set = [Candidate::Const(e1, false)];
        let c = cut_with(&m, &ex, &[0], f, &set, &RailMap::new());
        assert_eq!(c.extras.len(), 2);
        let (n0, n1) = (c.extras.var(0), c.extras.var(1));
        assert_eq!(
            c.extras.gates()[1],
            (Lit::new(n0, false), !c.lit(a).unwrap())
        );
        assert_eq!(c.lit(e1), Some(Lit::new(n1, false)));
    }

    /// The files `tests/fixtures/cone-*.aag` of `sc-equiv-cert` (the cut models and witnesses
    /// of the two lemma sets above, cut to the cone alone and closed) are what this code
    /// writes: certifaiger and the own checker are compared on them by the `agree` tests. With
    /// `SC_UPDATE_FIXTURES=1` the test rewrites them: `cargo xtask equiv witness-fixtures`.
    #[test]
    fn cone_cert_fixtures_are_current() {
        // Read at run time: `env!` keeps the path of the worktree whose build was cloned.
        let manifest = std::env::var("CARGO_MANIFEST_DIR")
            .unwrap_or_else(|_| panic!("run the tests with cargo test or nextest"));
        let dir = std::path::Path::new(&manifest).join("../sc-equiv-cert/tests/fixtures");
        let update = std::env::var_os("SC_UPDATE_FIXTURES").is_some();
        let fx = fixture();
        let rails = RailMap::new();
        let mut certs: Vec<(String, Aig, Aig)> = Vec::new();
        for (tag, set) in [("class", class_lemmas(&fx)), ("gate", gate_lemmas(&fx))] {
            for (form, closed) in [("old", false), ("new", true)] {
                let (m, w, _) = cut_and_witness(&fx, &set, &rails, closed);
                certs.push((format!("cone-{tag}-{form}"), m, w));
            }
        }
        // A witness with an extra gate: the lemmas hold, or the gate is defined wrongly.
        for (tag, wrong) in [("extra-ok", false), ("extra-wrong", true)] {
            let (m, w, ..) = extra_cert(wrong);
            certs.push((format!("cone-{tag}"), m, w));
        }
        for (name, m, w) in certs {
            for (kind, aig) in [("model", &m), ("witness", &w)] {
                let mut bytes = Vec::new();
                write(aig, &mut bytes, Form::Ascii).unwrap();
                let path = dir.join(format!("{name}.{kind}.aag"));
                if update {
                    std::fs::write(&path, &bytes).unwrap();
                }
                let held =
                    std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
                assert!(
                    held == bytes,
                    "{} differs from what the code writes",
                    path.display()
                );
            }
        }
    }
}
