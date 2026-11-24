//! Candidate clauses from facts read off the RTL (an enum register holds one of its values, the
//! selector of a `unique` case matches one of its labels, the labels of a `unique case (1'b1)`
//! are one-hot). A fact is a list of positions and the cubes they may take; its clauses are
//! its implicates of at most three literals ([`template`]), computed once per fact of a module
//! and put on the literals of each instance ([`instantiate`]). The proposer is untrusted: the
//! induction keeps a candidate only if it is inductive with the others, as every candidate of
//! a houdini loop \[@houdini01\].

use crate::aig::Lit;
use crate::candidate::Candidate;

/// The most clauses one fact gives, in enumeration order.
pub const MAX_FACT_CLAUSES: usize = 256;
/// The most positions of a fact; a wider fact gives no clause.
pub const MAX_FACT_LITS: usize = 32;
/// The most cubes of a fact; a fact with more gives no clause.
pub const MAX_FACT_CUBES: usize = 256;

/// One literal of a clause template: the position, and whether it is the complement.
pub type TLit = (usize, bool);

/// A fact too wide for [`template`]: more than [`MAX_FACT_LITS`] positions or
/// [`MAX_FACT_CUBES`] cubes, or a cube of another width.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct TooWide;

/// Bit sets over the cubes of a fact.
type Mask = Vec<u64>;

fn or_full(masks: &[&Mask], full: &Mask) -> bool {
    full.iter()
        .enumerate()
        .all(|(w, f)| masks.iter().fold(0u64, |a, m| a | m[w]) == *f)
}

/// The implicates with at most three literals that no shorter one subsumes of the set of
/// `width` positions that take the values of one of `allowed` (one entry per position:
/// `Some(value)`, or `None` for either value): units, then pairs without a unit literal, then
/// triples without a unit literal or a kept pair, at most [`MAX_FACT_CLAUSES`]. A clause holds
/// on every allowed cube, and every assignment it excludes lies outside them. Per literal a
/// mask over the cubes where it is fixed to 1; a clause holds iff the union of its masks is
/// full. `O(n^3 * m / 64)` word operations for `n` positions and `m` cubes, both bounded.
///
/// # Errors
///
/// [`TooWide`] past the caps.
pub fn template(width: usize, allowed: &[Vec<Option<bool>>]) -> Result<Vec<Vec<TLit>>, TooWide> {
    if width > MAX_FACT_LITS
        || allowed.len() > MAX_FACT_CUBES
        || allowed.iter().any(|c| c.len() != width)
    {
        return Err(TooWide);
    }
    let words = allowed.len().div_ceil(64);
    let mut full = vec![0u64; words];
    for k in 0..allowed.len() {
        full[k / 64] |= 1 << (k % 64);
    }
    // masks[2 * p + neg]: the cubes where position `p` (complemented if `neg`) is fixed to 1.
    let mut masks: Vec<Mask> = vec![vec![0u64; words]; 2 * width];
    for (k, c) in allowed.iter().enumerate() {
        for (p, v) in c.iter().enumerate() {
            match v {
                Some(true) => masks[2 * p][k / 64] |= 1 << (k % 64),
                Some(false) => masks[2 * p + 1][k / 64] |= 1 << (k % 64),
                None => {}
            }
        }
    }
    let tl = |a: usize| -> TLit { (a / 2, a % 2 == 1) };
    let mut out: Vec<Vec<TLit>> = Vec::new();
    let nl = masks.len();
    let mut unit = vec![false; nl];
    for a in 0..nl {
        if or_full(&[&masks[a]], &full) {
            unit[a] = true;
            out.push(vec![tl(a)]);
        }
    }
    let mut pair = std::collections::BTreeSet::new();
    for a in 0..nl {
        for b in (a / 2 + 1) * 2..nl {
            if out.len() >= MAX_FACT_CLAUSES {
                return Ok(out);
            }
            if unit[a] || unit[b] || !or_full(&[&masks[a], &masks[b]], &full) {
                continue;
            }
            pair.insert((a, b));
            out.push(vec![tl(a), tl(b)]);
        }
    }
    for a in 0..nl {
        for b in (a / 2 + 1) * 2..nl {
            for c in (b / 2 + 1) * 2..nl {
                if out.len() >= MAX_FACT_CLAUSES {
                    return Ok(out);
                }
                if unit[a]
                    || unit[b]
                    || unit[c]
                    || pair.contains(&(a, b))
                    || pair.contains(&(a, c))
                    || pair.contains(&(b, c))
                    || !or_full(&[&masks[a], &masks[b], &masks[c]], &full)
                {
                    continue;
                }
                out.push(vec![tl(a), tl(b), tl(c)]);
            }
        }
    }
    Ok(out)
}

/// The clause `clause` of a [`template`] on the literals `lits` of one instance (`None`: the
/// position has no literal, and a clause that names it gives nothing). A literal that is 1
/// makes the clause true (nothing to say), a literal that is 0 leaves the rest, which still
/// follows from the fact; a repeated literal counts once and a literal with its complement
/// makes the clause true. A clause with no literal left gives nothing.
#[must_use]
pub fn instantiate(clause: &[TLit], lits: &[Option<Lit>]) -> Option<Candidate> {
    let mut out: Vec<Lit> = Vec::with_capacity(3);
    for &(p, neg) in clause {
        let l = (*lits.get(p)?)?;
        let l = if neg { !l } else { l };
        if l == Lit::TRUE || out.contains(&!l) {
            return None;
        }
        if l != Lit::FALSE && !out.contains(&l) {
            out.push(l);
        }
    }
    match out[..] {
        [a] => Some(Candidate::Const(a.positive(), !a.is_negated())),
        [a, b] => Some(Candidate::or2(a, b)),
        [a, b, c] => Some(Candidate::or3(a, b, c)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(i: u32) -> Lit {
        Lit::new(i, false)
    }

    /// The cubes of the values of `width` bits listed, bit 0 first.
    fn values(width: usize, vals: &[u32]) -> Vec<Vec<Option<bool>>> {
        vals.iter()
            .map(|x| (0..width).map(|b| Some(x >> b & 1 == 1)).collect())
            .collect()
    }

    /// The clauses of a fact on the variables 1..=width.
    fn clauses(width: usize, allowed: &[Vec<Option<bool>>]) -> Vec<Candidate> {
        let lits: Vec<Option<Lit>> = (1..=width)
            .map(|i| Some(v(u32::try_from(i).unwrap())))
            .collect();
        template(width, allowed)
            .unwrap()
            .iter()
            .filter_map(|c| instantiate(c, &lits))
            .collect()
    }

    /// Whether `c` holds for the assignment `x` of the variables 1.. (bit `i - 1` is var `i`).
    fn holds(c: &Candidate, x: u32) -> bool {
        let val = |l: Lit| (x >> (l.var() - 1) & 1 == 1) ^ l.is_negated();
        match *c {
            Candidate::Const(l, b) => val(l) == b,
            Candidate::Or2(a, b) => val(a) || val(b),
            Candidate::Or3(a, b, c) => val(a) || val(b) || val(c),
            _ => panic!("unexpected {c:?}"),
        }
    }

    #[test]
    fn sixteen_values_of_five_bits_give_the_top_bit_zero() {
        let got = clauses(5, &values(5, &(0..16).collect::<Vec<_>>()));
        assert_eq!(got, vec![Candidate::Const(v(5), false)]);
    }

    #[test]
    fn a_one_hot_triple_gives_the_three_pairs_and_the_cover() {
        let mut got = clauses(3, &values(3, &[1, 2, 4]));
        got.sort_unstable();
        let mut want = vec![
            Candidate::or2(!v(1), !v(2)),
            Candidate::or2(!v(1), !v(3)),
            Candidate::or2(!v(2), !v(3)),
            Candidate::or3(v(1), v(2), v(3)),
        ];
        want.sort_unstable();
        assert_eq!(got, want);
    }

    #[test]
    fn every_clause_holds_on_the_allowed_values_and_together_they_exclude_the_rest() {
        // Eleven values of four bits: 11 to 15 need `!b3 | !b2` and `!b3 | !b1 | !b0`.
        let allowed: Vec<u32> = (0..11).collect();
        let got = clauses(4, &values(4, &allowed));
        for x in 0..16u32 {
            let all = got.iter().all(|c| holds(c, x));
            assert_eq!(all, allowed.contains(&x), "value {x}: {got:?}");
        }
        assert_eq!(got.len(), 2, "{got:?}");
    }

    #[test]
    fn a_wildcard_bit_takes_both_values() {
        // 1?: b1 is 1, b0 free.
        let got = clauses(2, &[vec![None, Some(true)]]);
        assert_eq!(got, vec![Candidate::Const(v(2), true)]);
    }

    #[test]
    fn instantiation_simplifies_constants_repeats_and_missing_positions() {
        let c = [(0, true), (1, false), (2, true)];
        // !a | b | !c
        assert_eq!(
            instantiate(&c, &[Some(v(1)), Some(v(2)), Some(v(3))]),
            Some(Candidate::or3(!v(1), v(2), !v(3)))
        );
        // A 0 literal goes, a 1 literal makes the clause true.
        assert_eq!(
            instantiate(&c, &[Some(v(1)), Some(Lit::FALSE), Some(v(3))]),
            Some(Candidate::or2(!v(1), !v(3)))
        );
        assert_eq!(
            instantiate(&c, &[Some(v(1)), Some(Lit::TRUE), Some(v(3))]),
            None
        );
        // `!a | a`: true; `!a | !a`: once.
        assert_eq!(
            instantiate(&c, &[Some(v(1)), Some(v(1)), Some(Lit::FALSE)]),
            None
        );
        assert_eq!(
            instantiate(&c, &[Some(v(1)), Some(Lit::FALSE), Some(v(1))]),
            Some(Candidate::Const(v(1), false))
        );
        // A position without a literal gives nothing, and so do only 0 literals.
        assert_eq!(instantiate(&c, &[Some(v(1)), None, Some(v(3))]), None);
        assert_eq!(instantiate(&[(0, false)], &[Some(Lit::FALSE)]), None);
    }

    #[test]
    fn past_the_caps_a_fact_is_too_wide() {
        assert_eq!(template(33, &[]), Err(TooWide));
        assert_eq!(template(2, &[vec![Some(true)]]), Err(TooWide));
        assert_eq!(template(1, &vec![vec![Some(true)]; 257]), Err(TooWide));
    }

    #[test]
    fn the_clause_count_is_capped() {
        // One-hot over 32 bits: 496 pairs and the cover is too long; capped at 256.
        let allowed: Vec<Vec<Option<bool>>> = (0..32)
            .map(|i| (0..32).map(|b| Some(b == i)).collect())
            .collect();
        assert_eq!(template(32, &allowed).unwrap().len(), MAX_FACT_CLAUSES);
    }
}
