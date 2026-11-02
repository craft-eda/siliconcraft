//! The cone of influence of some bads: the model that a partial certificate is checked
//! against.
//!
//! [`cut`] keeps every input, and the latches and gates that the kept bads and `first` read,
//! directly or through the next state of a latch; the other latches and gates go. This is the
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
//! Cost: one pass over the model to mark the cone (each node once) and one to copy it, `O(size)`
//! time and one word per variable.

use sc_equiv_aig::aig::Node;
use sc_equiv_aig::{Aig, Lit, RailMap};
use sc_equiv_search::sim::Candidate;

/// A model cut to a cone, with the variable of each model variable in the cut.
pub(crate) struct Cut {
    /// The cut model: the kept bads, in the order asked for.
    pub aig: Aig,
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

/// `aig` cut to the cone of the bads `keep` (indices, in that order) and of `first`; see the
/// module description.
pub(crate) fn cut(aig: &Aig, keep: &[u32], first: Lit) -> Cut {
    let vars = aig.num_vars() as usize;
    let mut inside = vec![false; vars + 1];
    let mut stack: Vec<u32> = keep
        .iter()
        .filter_map(|&k| aig.bads().get(k as usize).map(|(_, l)| l.var()))
        .chain([first.var()])
        .collect();
    while let Some(v) = stack.pop() {
        if v == 0 || inside[v as usize] {
            continue;
        }
        inside[v as usize] = true;
        match aig.node(v) {
            Some(Node::And(lhs, rhs)) => stack.extend([lhs.var(), rhs.var()]),
            Some(Node::Latch(id)) => stack.push(aig.latches()[id.index()].next.var()),
            Some(Node::Input(_)) | None => {}
        }
    }
    let names: Vec<&str> = aig.inputs().map(|(name, _)| name).collect();
    let mut out = Aig::builder();
    let mut map = vec![0u32; vars + 1];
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
    match out.finish() {
        Ok(aig) => Cut { aig, map },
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
        let lits: &[Lit] = match c {
            Candidate::Equal(a, b) | Candidate::Inverse(a, b) => &[*a, *b],
            Candidate::Const(a, _) => &[*a],
        };
        let all_in = lits
            .iter()
            .all(|&l| cut.lit(l).is_some() && rails.get(l).is_none_or(|x| cut.lit(x).is_some()));
        if !all_in {
            continue;
        }
        for &l in lits {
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
    use sc_equiv_aig::{Aig, Init, Lit, RailMap};
    use sc_equiv_search::sim::Candidate;

    use super::{cut, lemmas};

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
        let c = cut(&m, &[0], f);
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
        let c = cut(&m, &[1], f);
        let names: Vec<&str> = c.aig.latches().iter().map(|l| l.name.as_str()).collect();
        assert_eq!(names, ["first", "b"]);
        assert_eq!(c.aig.ands().count(), 1);
        assert_eq!(c.lit(a), None);
    }

    #[test]
    fn only_lemmas_inside_the_cut_are_kept() {
        let (m, [i, f, a, b, _, _]) = model();
        let c = cut(&m, &[0], f);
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
        // A guard outside the cut drops the lemma.
        let mut rails = RailMap::new();
        rails.insert(a, b);
        let (kept, _) = lemmas(&c, &[Candidate::Const(a, false)], &rails);
        assert_eq!(kept, []);
    }
}
