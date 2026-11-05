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
    Ok(build(model, lemmas, rails, first))
}

/// The witness without the check that the model's bads are proved.
pub(crate) fn build(model: &Aig, lemmas: &[Candidate], rails: &RailMap, first: Lit) -> Aig {
    let mut b = Aig::builder();
    let mut map = vec![Lit::FALSE; model.num_vars() as usize + 1];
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
        Ok(w) => w,
        Err(e) => unreachable!("the witness copies a valid graph: {e}"),
    }
}

fn mapped(map: &[Lit], l: Lit) -> Lit {
    let m = map[l.var() as usize];
    if l.is_negated() { !m } else { m }
}
