//! The witness circuit for the certificate check (untrusted).
//!
//! The form is the one the checker reads [@certifaiger-repo]: a circuit whose inputs and
//! latches are the model's, in the same order (the checker maps the first inputs and latches
//! of the witness to those of the model when the symbol table holds no mapping), with the
//! model's circuit, and bad outputs. The checker shows that the model's bad properties are
//! implied by the witness's (the simulation obligations) and that the witness's bad outputs
//! are never set (base case in the reset state, one induction step). The bad outputs are:
//!
//! 1. the model's bads, in order (the model's outputs when it has no bad), so index `k` is
//!    the same property;
//! 2. one per lemma: the negated guarded lemma, `!first & !gx & (g != other)`;
//! 3. one per latch with a constant reset value: `first & latch != reset value`, the markers
//!    that [`crate::induct`] assumes.
//!
//! This function accepts nothing: the run sends the witness to the check. Cost: linear in the
//! model plus a constant number of gates per lemma.

use sc_equiv_aig::{Aig, Init, Lit, RailMap};

use crate::sim::Candidate;

/// The witness of `lemmas` for `model`, see the module description.
#[must_use]
pub fn witness(model: &Aig, lemmas: &[Candidate], rails: &RailMap, first: Lit) -> Aig {
    let mut b = Aig::builder();
    let mut map = vec![Lit::FALSE; model.num_vars() as usize + 1];
    for (name, var) in model.inputs() {
        map[var as usize] = b.input(name);
    }
    let mut ids = Vec::with_capacity(model.latches().len());
    for l in model.latches() {
        let id = b.latch(l.name.clone(), l.init);
        map[l.var as usize] = b.latch_lit(id);
        ids.push(id);
    }
    for (var, x, y) in model.ands() {
        map[var as usize] = b.and(mapped(&map, x), mapped(&map, y));
    }
    for (id, l) in ids.iter().zip(model.latches()) {
        b.set_next(*id, mapped(&map, l.next));
    }

    let model_bads = if model.bads().is_empty() {
        model.outputs()
    } else {
        model.bads()
    };
    for (name, lit) in model_bads {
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
