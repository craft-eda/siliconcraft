//! The witness circuit for the certificate check (untrusted).
//!
//! The form is the one the checker reads \[@certifaiger-repo\]: a circuit whose inputs and
//! latches are the model's, in the same order (the checker maps the first inputs and latches
//! of the witness to those of the model when the symbol table holds no mapping), with the
//! model's circuit, and bad outputs. The checker shows that the model's bad properties are
//! implied by the witness's (the simulation obligations) and that the witness's bad outputs
//! are never set (base case in the reset state, one induction step). The bad outputs are:
//!
//! 1. the model's bads, in order, so index `k` is
//!    the same property;
//! 2. one per lemma: the negated guarded lemma, `!first & !gx & (g != other)`;
//! 3. one per latch with a constant reset value: `first & latch != reset value`, the markers
//!    that [`crate::induct`] assumes.
//!
//! Names. The checker reads `=<n>` anywhere in the name of an input or latch of the witness
//! as a mapping to the model literal `n`, so the witness does not copy the model's names:
//! inputs are `i<k>` and latches `l<k>`, in the model's order.
//!
//! The witness is valid only if every model bad is proved: the checker requires all the
//! witness's bads to hold. [`witness`] refuses a model with an unproved bad, and a model
//! without bads (outputs are not properties here, as in [`crate::induct`]); the caller
//! restricts the model to the proved bads first.
//!
//! Extra gates. A witness may hold gates that the model does not have ([`Extras`]): AND gates
//! over model literals and earlier extra gates, defined before use. They only add signals to
//! the witness, which the checker reads as a circuit of its own over the shared inputs and
//! latches; a lemma over such a gate (`extra == model node`) is a bad of the witness like any
//! other and is proved by the base and induction obligations. A wrong definition gives a
//! lemma that fails; no extra gate reaches the model.
//!
//! This function accepts nothing: the run sends the witness to the check. Cost: linear in the
//! model plus a constant number of gates per lemma.

use sc_equiv_aig::{Aig, Init, Lit, RailMap};

use crate::sim::Candidate;

/// Why no witness can be made.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum WitnessError {
    /// The model has no bad property.
    NoBads,
    /// This bad of the model is not in the proved list.
    Unproved(u32),
    /// The extra gates follow another model.
    Extras,
}

/// Why a list of extra gates is refused.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ExtraError {
    /// This gate reads itself or a later extra gate (a cycle always has one such read).
    UseBeforeDefinition(usize),
    /// This gate reads a variable that is neither a model variable nor an extra gate.
    Undefined(usize),
}

impl std::fmt::Display for ExtraError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UseBeforeDefinition(g) => {
                write!(f, "extra gate {g} reads itself or a later extra gate")
            }
            Self::Undefined(g) => write!(f, "extra gate {g} reads a variable that does not exist"),
        }
    }
}

/// Gates of the witness that are not gates of the model: gate `k` has the variable
/// `base + 1 + k`, with `base` the variable count of the model. A gate reads model literals
/// and the literals of earlier extra gates only.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Extras {
    base: u32,
    gates: Vec<(Lit, Lit)>,
}

impl Extras {
    /// No extra gate for a model with `base` variables.
    #[must_use]
    pub fn none(base: u32) -> Self {
        Self {
            base,
            gates: Vec::new(),
        }
    }

    /// The extra gates `gates` for a model with `base` variables.
    ///
    /// # Errors
    ///
    /// [`ExtraError`] for a gate that reads itself, a later gate or a variable past the last
    /// extra gate.
    pub fn new(base: u32, gates: Vec<(Lit, Lit)>) -> Result<Self, ExtraError> {
        let last = u64::from(base) + gates.len() as u64;
        for (k, &(x, y)) in gates.iter().enumerate() {
            let own = u64::from(base) + 1 + k as u64;
            for l in [x, y] {
                let v = u64::from(l.var());
                if v > last {
                    return Err(ExtraError::Undefined(k));
                }
                if v >= own {
                    return Err(ExtraError::UseBeforeDefinition(k));
                }
            }
        }
        Ok(Self { base, gates })
    }

    /// The variable count of the model the extras follow.
    #[must_use]
    pub fn base(&self) -> u32 {
        self.base
    }

    /// The number of extra gates.
    #[must_use]
    pub fn len(&self) -> usize {
        self.gates.len()
    }

    /// There is no extra gate.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.gates.is_empty()
    }

    /// The variable of extra gate `k`.
    #[must_use]
    pub fn var(&self, k: usize) -> u32 {
        self.base + 1 + u32::try_from(k).unwrap_or(0)
    }

    /// The operands of the extra gate with variable `v`, `None` for a model variable.
    #[must_use]
    pub fn node(&self, v: u32) -> Option<(Lit, Lit)> {
        let k = v.checked_sub(self.base + 1)?;
        self.gates.get(k as usize).copied()
    }

    /// The gates, in definition order.
    #[must_use]
    pub fn gates(&self) -> &[(Lit, Lit)] {
        &self.gates
    }
}

/// The witness of `lemmas` for `model`, see the module description. `proves` is
/// [`crate::induct::Induction::proves`] (increasing).
///
/// # Errors
///
/// [`WitnessError`] when the model has no bad or a bad of the model is not in `proves`.
pub fn witness(
    model: &Aig,
    lemmas: &[Candidate],
    rails: &RailMap,
    first: Lit,
    proves: &[u32],
) -> Result<Aig, WitnessError> {
    witness_with(
        model,
        &Extras::none(model.num_vars()),
        lemmas,
        rails,
        first,
        proves,
    )
    .map(|(w, _)| w)
}

/// [`witness`] with extra gates, and the witness literal of every model variable and extra
/// gate (index: the variable; the lemmas may name extra gates).
///
/// # Errors
///
/// [`WitnessError`] as [`witness`], and [`WitnessError::Extras`] when `extras` does not
/// follow this model.
pub fn witness_with(
    model: &Aig,
    extras: &Extras,
    lemmas: &[Candidate],
    rails: &RailMap,
    first: Lit,
    proves: &[u32],
) -> Result<(Aig, Vec<Lit>), WitnessError> {
    if extras.base() != model.num_vars() {
        return Err(WitnessError::Extras);
    }
    if model.bads().is_empty() {
        return Err(WitnessError::NoBads);
    }
    // `proves` is increasing (as `Induction::proves` is): one walk, O(B + P).
    let mut rest = proves.iter().copied().peekable();
    for k in 0..model.bads().len() {
        let k = u32::try_from(k).unwrap_or(u32::MAX);
        while rest.next_if(|&p| p < k).is_some() {}
        if rest.next_if_eq(&k).is_none() {
            return Err(WitnessError::Unproved(k));
        }
    }
    Ok(build_with(model, extras, lemmas, rails, first))
}

/// The witness literals `pairs` (model or extra literals) as AIGER literals of the written
/// witness `w`, for `sc_equiv_cert::check::Options::points`. `map` is the second result of
/// [`witness_with`]. A pair with a literal outside `map` is dropped (a point only ever helps).
#[must_use]
pub fn points(w: &Aig, map: &[Lit], pairs: &[(Lit, Lit)]) -> Vec<(u32, u32)> {
    let files = sc_equiv_aig::write::file_vars(w);
    let conv = |l: Lit| -> Option<u32> {
        let m = *map.get(l.var() as usize)?;
        let v = u32::try_from(*files.get(m.var() as usize)?).ok()?;
        Some(2 * v + u32::from(m.is_negated() ^ l.is_negated()))
    };
    pairs
        .iter()
        .filter_map(|&(a, b)| Some((conv(a)?, conv(b)?)))
        .collect()
}

/// The witness without the check that the model's bads are proved.
#[cfg(test)]
pub(crate) fn build(model: &Aig, lemmas: &[Candidate], rails: &RailMap, first: Lit) -> Aig {
    build_with(model, &Extras::none(model.num_vars()), lemmas, rails, first).0
}

fn build_with(
    model: &Aig,
    extras: &Extras,
    lemmas: &[Candidate],
    rails: &RailMap,
    first: Lit,
) -> (Aig, Vec<Lit>) {
    let mut b = Aig::builder();
    let mut map = vec![Lit::FALSE; model.num_vars() as usize + 1 + extras.len()];
    for (k, (_, var)) in model.inputs().enumerate() {
        map[var as usize] = b.input(format!("i{k}"));
    }
    let mut ids = Vec::with_capacity(model.latches().len());
    for (k, l) in model.latches().iter().enumerate() {
        let id = b.latch(format!("l{k}"), l.init);
        map[l.var as usize] = b.latch_lit(id);
        ids.push(id);
    }
    for (var, x, y) in model.ands() {
        map[var as usize] = b.and(mapped(&map, x), mapped(&map, y));
    }
    for (id, l) in ids.iter().zip(model.latches()) {
        b.set_next(*id, mapped(&map, l.next));
    }
    for (k, &(x, y)) in extras.gates().iter().enumerate() {
        map[extras.var(k) as usize] = b.and(mapped(&map, x), mapped(&map, y));
    }

    for (name, lit) in model.bads() {
        b.bad(name.clone(), mapped(&map, *lit));
    }
    let first = mapped(&map, first);
    for (i, c) in lemmas.iter().enumerate() {
        let lemma = c.lemma(rails, Lit::TRUE);
        let ne = |b: &mut sc_equiv_aig::AigBuilder, x: Lit, y: Lit| {
            let p = b.and(x, !y);
            let q = b.and(!x, y);
            !b.and(!p, !q)
        };
        let violated = match lemma.relation {
            Candidate::Equal(x, y) => ne(&mut b, mapped(&map, x), mapped(&map, y)),
            Candidate::EqualWhen(..) | Candidate::Or2(..) | Candidate::Or3(..) => {
                unreachable!(
                    "`lemma` gives these as an `Equal` or a `Const` with excuses as guards"
                )
            }
            Candidate::Inverse(x, y) => !ne(&mut b, mapped(&map, x), mapped(&map, y)),
            Candidate::Const(x, v) => {
                let x = mapped(&map, x);
                if v { !x } else { x }
            }
        };
        let mut bad = b.and(!first, violated);
        for g in lemma.guards {
            bad = b.and(bad, !mapped(&map, g));
        }
        b.bad(format!("lemma{i}"), bad);
    }
    for (i, l) in model.latches().iter().enumerate() {
        let lit = mapped(&map, Lit::new(l.var, false));
        let differs = match l.init {
            Init::Zero => lit,
            Init::One => !lit,
            Init::Free => continue,
        };
        let bad = b.and(first, differs);
        b.bad(format!("reset{i}"), bad);
    }
    match b.finish() {
        Ok(w) => (w, map),
        Err(e) => unreachable!("the witness copies a valid graph: {e}"),
    }
}

fn mapped(map: &[Lit], l: Lit) -> Lit {
    let m = map[l.var() as usize];
    if l.is_negated() { !m } else { m }
}

#[cfg(test)]
mod tests {
    use sc_equiv_aig::Lit;

    use super::{ExtraError, Extras};

    fn v(var: u32) -> Lit {
        Lit::new(var, false)
    }

    /// Extra gates are over model literals (variables up to the base, 3 here) and earlier
    /// extra gates (4, 5, ...), defined before use.
    #[test]
    fn extras_accept_definitions_over_the_model_and_earlier_gates() {
        let e = Extras::new(3, vec![(v(1), !v(2)), (v(4), v(3)), (!v(5 - 1), v(0))]).unwrap();
        assert_eq!((e.len(), e.var(0), e.var(2)), (3, 4, 6));
        assert_eq!(e.node(5), Some((v(4), v(3))));
        assert_eq!(e.node(3), None);
        assert!(Extras::new(3, Vec::new()).unwrap().is_empty());
    }

    #[test]
    fn extras_refuse_a_use_before_definition_a_cycle_and_an_undefined_variable() {
        // Gate 0 (variable 4) reads gate 1 (variable 5): use before definition.
        assert_eq!(
            Extras::new(3, vec![(v(5), v(1)), (v(4), v(1))]),
            Err(ExtraError::UseBeforeDefinition(0))
        );
        // A cycle: gate 0 reads gate 1, gate 1 reads gate 0.
        assert_eq!(
            Extras::new(3, vec![(v(1), v(5)), (v(4), v(1))]),
            Err(ExtraError::UseBeforeDefinition(0))
        );
        // A gate that reads itself.
        assert_eq!(
            Extras::new(3, vec![(v(1), v(2)), (v(5), v(1))]),
            Err(ExtraError::UseBeforeDefinition(1))
        );
        // Variable 9 is neither a model variable (up to 3) nor an extra gate (4 and 5).
        assert_eq!(
            Extras::new(3, vec![(v(1), v(2)), (v(4), !v(9))]),
            Err(ExtraError::Undefined(1))
        );
        assert_eq!(
            ExtraError::Undefined(1).to_string(),
            "extra gate 1 reads a variable that does not exist"
        );
    }
}
