//! What was proved, in order, with what a checker needs to repeat it.

use crate::cone::Lit;
use crate::parity::Parity;

/// What proves a [`Step`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Rule {
    /// The two have the same structure over the literals that the steps before make equal: the
    /// same kind and fanins up to order and complement, or a one-level identity.
    Hash,
    /// The two have the same truth table over points that the steps before make equal.
    Table,
    /// A solver call was unsatisfiable, given the steps before.
    Sat,
    /// The two are the same XOR of the same terms, by the entry of [`Proof::parities`] at this
    /// number.
    Parity(u32),
}

/// One proved equality: `a` equals `b` for every value of the leaves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Step {
    /// The literal that was merged (or one that the steps before make equal to it), or the first
    /// literal of a goal.
    pub a: Lit,
    /// The literal it equals.
    pub b: Lit,
    /// Why.
    pub by: Rule,
}

/// The proved equalities in the order they were found: each rests on the steps before it only. A
/// checker that repeats them has repeated the proof.
///
/// Memory: 16 bytes for each step, and the equations of the parities.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Proof {
    /// The equalities.
    pub steps: Vec<Step>,
    /// The equations of the steps by [`Rule::Parity`].
    pub parities: Vec<Parity>,
}

/// A length as the number of the next entry. A proof has fewer steps than its cone has nodes, and
/// those fit.
fn count<T>(v: &[T]) -> u32 {
    u32::try_from(v.len()).unwrap_or(u32::MAX)
}

impl Proof {
    /// The number of steps.
    pub(crate) fn len(&self) -> u32 {
        count(&self.steps)
    }

    pub(crate) fn push(&mut self, a: Lit, b: Lit, by: Rule) {
        self.steps.push(Step { a, b, by });
    }

    pub(crate) fn push_parity(&mut self, a: Lit, b: Lit, by: Parity) {
        let k = count(&self.parities);
        self.parities.push(by);
        self.push(a, b, Rule::Parity(k));
    }

    /// Puts the steps of `next` after those so far.
    pub(crate) fn append(&mut self, mut next: Proof) {
        let base = count(&self.parities);
        for s in &mut next.steps {
            if let Rule::Parity(k) = &mut s.by {
                *k += base;
            }
        }
        self.steps.append(&mut next.steps);
        self.parities.append(&mut next.parities);
    }

    /// The proof with every node read through `f`.
    pub(crate) fn map(mut self, f: impl Fn(u32) -> u32) -> Proof {
        let lit = |l: Lit| Lit::new(f(l.node()), l.is_compl());
        for s in &mut self.steps {
            (s.a, s.b) = (lit(s.a), lit(s.b));
        }
        for p in &mut self.parities {
            for e in &mut p.gates {
                *e = e.map(&f);
            }
            for l in p.rest.iter_mut().flatten() {
                *l = lit(*l);
            }
        }
        self
    }
}
