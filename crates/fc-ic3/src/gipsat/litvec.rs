//! Operations on a clause as a sorted vector of literals.
//!
//! Source: `deps/logicrs/src/litvec.rs` (`ordered_simp`) and `deps/logicrs/src/litordvec.rs`
//! (`subsume_execpt_one`) of rIC3 (BSD-3-Clause, see `LICENSE-RIC3`).

use super::lbool::VarAssign;
use super::lit::Lit;

/// Takes out of the sorted clause the literals that are false, and keeps one of a repeated
/// literal. `None` for a clause that a literal satisfies or that holds a literal and its
/// negation; an empty result for a falsified clause.
pub(crate) fn ordered_simp(mut lits: Vec<Lit>, v: &VarAssign) -> Option<Vec<Lit>> {
    debug_assert!(lits.is_sorted());
    let mut len = 0;
    for i in 0..lits.len() {
        let lit = lits[i];
        let lv = v.v(lit);
        if lv.is_true() {
            return None;
        } else if lv.is_false() {
            continue;
        }
        if len > 0 {
            let last = lits[len - 1];
            if lit == last {
                continue;
            } else if lit == !last {
                return None;
            }
        }
        lits[len] = lit;
        len += 1;
    }
    lits.truncate(len);
    Some(lits)
}

/// Whether the sorted clause `a` subsumes the sorted clause `b`, or subsumes it except for one
/// literal that `b` has negated (the literal of `a`). Walks both by variable.
pub(crate) fn ordered_subsume_except_one(a: &[Lit], b: &[Lit]) -> (bool, Option<Lit>) {
    debug_assert!(a.is_sorted());
    debug_assert!(b.is_sorted());
    if a.len() > b.len() {
        return (false, None);
    }
    let mut diff = None;
    let mut j = 0;
    for &lit in a {
        while j < b.len() && lit.var() > b[j].var() {
            j += 1;
        }
        if j == b.len() {
            return (false, None);
        }
        if lit != b[j] {
            if diff.is_none() && lit.var() == b[j].var() {
                diff = Some(lit);
            } else {
                return (false, None);
            }
        }
    }
    (diff.is_none(), diff)
}

/// The signature of the variables of a clause: one bit for each literal code modulo 128,
/// the two bits of a variable joined, so that two clauses that share no variable are told
/// apart early.
pub(crate) fn var_sign(lits: &[Lit]) -> u128 {
    let sign = lits
        .iter()
        .fold(0u128, |s, l| s | 1 << (l.code() % u128::BITS));
    ((sign >> 1) | sign) & 0x5555_5555_5555_5555_5555_5555_5555_5555_u128
}
