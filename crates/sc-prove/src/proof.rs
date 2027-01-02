//! What was proved, in order, with what a checker needs to repeat it.

use crate::cone::Lit;
use crate::local::Cut;
use crate::parity::Parity;
use crate::word::WordProof;

/// What proves a [`Step`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Rule {
    /// The two have the same structure over the literals that the steps before make equal: the
    /// same kind and fanins up to order and complement, or a one-level identity. The number is
    /// the gate whose kind and fanins those of `a` are, 0 for an identity.
    Hash(u32),
    /// The two have the same truth table over points that the steps before make equal, by the
    /// entry of [`Proof::cuts`] at this number.
    Table(u32),
    /// A solver call was unsatisfiable, given the steps before.
    Sat,
    /// The two are the same XOR of the same terms, by the entry of [`Proof::parities`] at this
    /// number.
    Parity(u32),
    /// The two are the bits at one position of two words that are one integer, by the entry of
    /// [`Proof::words`] at this number.
    Word(u32),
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
/// Memory: 16 bytes for each step, the nodes of the cuts and the equations of the parities.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Proof {
    /// The equalities.
    pub steps: Vec<Step>,
    /// The points and gates of the steps by [`Rule::Table`].
    pub cuts: Vec<Cut>,
    /// The equations of the steps by [`Rule::Parity`].
    pub parities: Vec<Parity>,
    /// The proofs of the steps by [`Rule::Word`].
    pub words: Vec<WordProof>,
    /// The AND gates that the steps read beside those of the cone, by their operands. They come after the last
    /// node of the cone ([`Cone::with_gates`](crate::Cone::with_gates)). A gate is a definition: no step says what it is.
    pub gates: Vec<[Lit; 2]>,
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

    pub(crate) fn push_table(&mut self, a: Lit, b: Lit, by: Cut) {
        let k = count(&self.cuts);
        self.cuts.push(by);
        self.push(a, b, Rule::Table(k));
    }

    pub(crate) fn push_parity(&mut self, a: Lit, b: Lit, by: Parity) {
        let k = count(&self.parities);
        self.parities.push(by);
        self.push(a, b, Rule::Parity(k));
    }

    /// Adds a step for each pair of bits of two words, from bit `new` on, that is not one literal
    /// yet.
    pub(crate) fn push_word(&mut self, by: WordProof, new: usize) {
        let k = count(&self.words);
        for &[a, b] in by.bits[new..].iter().filter(|[a, b]| a != b) {
            self.push(a, b, Rule::Word(k));
        }
        self.words.push(by);
    }

    /// Puts the steps of `next` after those so far. The gates of `next` have numbers after those of this proof. The words of `next` read nodes through steps
    /// of this proof, so their number stays.
    pub(crate) fn append(&mut self, mut next: Proof) {
        let (cuts, base) = (count(&self.cuts), count(&self.parities));
        let words = count(&self.words);
        for s in &mut next.steps {
            match &mut s.by {
                Rule::Table(k) => *k += cuts,
                Rule::Parity(k) => *k += base,
                Rule::Word(k) => *k += words,
                Rule::Hash(_) | Rule::Sat => {}
            }
        }
        self.steps.append(&mut next.steps);
        self.cuts.append(&mut next.cuts);
        self.parities.append(&mut next.parities);
        self.words.append(&mut next.words);
        self.gates.append(&mut next.gates);
    }

    /// The proof with every node read through `f`.
    pub(crate) fn map(self, f: impl Fn(u32) -> u32) -> Proof {
        let lit = |l: Lit| Lit::new(f(l.node()), l.is_compl());
        Proof {
            steps: self.steps.into_iter().map(|s| s.map(&f)).collect(),
            cuts: self.cuts.into_iter().map(|c| c.map(&f)).collect(),
            parities: self.parities.into_iter().map(|p| p.map(&f)).collect(),
            words: self.words.into_iter().map(|w| w.map(&f)).collect(),
            gates: self.gates.into_iter().map(|g| g.map(lit)).collect(),
        }
    }
}

impl Step {
    /// The step with every node read through `f`. The number of its entry stays.
    pub(crate) fn map(mut self, f: &impl Fn(u32) -> u32) -> Step {
        let lit = |l: Lit| Lit::new(f(l.node()), l.is_compl());
        (self.a, self.b) = (lit(self.a), lit(self.b));
        if let Rule::Hash(g) = &mut self.by {
            *g = f(*g);
        }
        self
    }
}

impl Cut {
    /// The cut with every node read through `f`.
    pub(crate) fn map(mut self, f: &impl Fn(u32) -> u32) -> Cut {
        let [a, b] = &mut self.gates;
        for n in self.points.iter_mut().chain(a).chain(b) {
            *n = f(*n);
        }
        self
    }
}

impl Parity {
    /// The equations and the rest with every node read through `f`.
    pub(crate) fn map(mut self, f: &impl Fn(u32) -> u32) -> Parity {
        for e in &mut self.gates {
            *e = e.map(f);
        }
        for l in self.rest.iter_mut().flatten() {
            *l = Lit::new(f(l.node()), l.is_compl());
        }
        self
    }
}

impl WordProof {
    /// The word with every node read through `f`.
    pub(crate) fn map(mut self, f: &impl Fn(u32) -> u32) -> WordProof {
        let lit = |l: Lit| Lit::new(f(l.node()), l.is_compl());
        for l in self.bits.iter_mut().flatten() {
            *l = lit(*l);
        }
        for a in &mut self.adders {
            a.out = lit(a.out);
            a.of = a.of.map(lit);
            a.gate = f(a.gate);
        }
        self
    }
}
