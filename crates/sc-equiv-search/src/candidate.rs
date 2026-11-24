//! The candidate lemmas the search proposes (untrusted): relations between literals of the
//! miter AIG, and the guarded lemma each one lowers to.
//!
//! Candidates are guesses: they only suggest lemmas to the SAT engines and the certificate
//! checks every answer, so a wrong candidate costs time, never soundness.

use sc_equiv_aig::{Lit, RailMap};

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

#[cfg(test)]
#[allow(
    clippy::many_single_char_names,
    reason = "literals a, b, c of a small example"
)]
mod tests {
    use super::*;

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
}
