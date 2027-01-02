//! Candidate pairs from the name tables.
//!
//! A gold latch and an impl latch with the same absolute declared bit name are a candidate
//! pair. The match is exact (the frontend mode gives the same names on both sides), so
//! `q[7:0]` and `q[3:0]` never pair. A name that appears more than once on a side is
//! ambiguous and gives no pair. One hash lookup per entry: linear in the table, never a
//! comparison of all names.

use std::borrow::Cow;
use std::collections::HashMap;

use craft_core::hier_name;
use craft_model_aig::{Aig, NameTable, Side};

use crate::candidate::Candidate;

/// The absolute name `name` with `.` between the instances of its path: one side can have them as
/// modules and the other as a part of a declared name.
#[must_use]
pub fn dotted(name: &str) -> String {
    name.replace(hier_name::SEP, ".")
}

/// The label `label` of a latch as the name of its bit, with `.` between the instances of its path. The
/// label of a register of one bit is its declared name with the range: `q[3:3]` is `q[3]`.
#[must_use]
pub fn label_name(label: &str) -> String {
    let range = label.strip_suffix(']').and_then(|n| n.rsplit_once('['));
    let range = range.and_then(|(stem, r)| Some((stem, r.split_once(':')?)));
    let bit = match range {
        Some((stem, (high, low))) if high == low => Cow::Owned(format!("{stem}[{low}]")),
        _ => Cow::Borrowed(label),
    };
    dotted(&bit)
}

/// The candidate `Equal(gold, impl)` for each name that has exactly one latch on each side.
/// The order is the creation order of the gold latches.
#[must_use]
pub fn name_pairs(aig: &Aig, names: &NameTable) -> Vec<Candidate> {
    // name -> (gold latches, impl latches), counted; the first latch is kept.
    let mut by_name: HashMap<&str, [(Option<usize>, u32); 2]> = HashMap::new();
    for (id, side, name) in names.iter() {
        let e = by_name.entry(name).or_default();
        let s = &mut e[usize::from(side == Side::Impl)];
        s.0.get_or_insert(id.index());
        s.1 += 1;
    }
    let mut out = Vec::new();
    for (id, side, name) in names.iter() {
        if side != Side::Gold {
            continue;
        }
        let [(g, gn), (i, inn)] = by_name[name];
        if gn != 1 || inn != 1 || g != Some(id.index()) {
            continue;
        }
        let Some(i) = i else { continue };
        let lit = |ix: usize| {
            aig.latches()
                .get(ix)
                .map(|l| craft_model_aig::Lit::new(l.var, false))
        };
        if let (Some(a), Some(b)) = (lit(id.index()), lit(i)) {
            out.push(Candidate::Equal(a, b));
        }
    }
    out
}

#[cfg(test)]
#[allow(clippy::many_single_char_names, reason = "small test designs")]
mod tests {
    use super::*;
    use craft_model_aig::Init;

    fn design() -> (Aig, Vec<craft_model_aig::LatchId>) {
        let mut b = Aig::builder();
        let ids: Vec<_> = (0..6)
            .map(|i| b.latch(format!("l{i}"), Init::Zero))
            .collect();
        for &id in &ids {
            let l = b.latch_lit(id);
            b.set_next(id, l);
        }
        (b.finish().unwrap_or_else(|e| panic!("{e}")), ids)
    }

    #[test]
    fn name_pairs_exact_bits() {
        let (aig, id) = design();
        let mut t = NameTable::new();
        t.insert(id[0], Side::Gold, "top.q[0]");
        t.insert(id[1], Side::Gold, "top.q[1]");
        t.insert(id[2], Side::Impl, "top.q[1]");
        t.insert(id[3], Side::Impl, "top.q[0]");
        t.insert(id[4], Side::Gold, "top.only_gold");
        let lit = |i: usize| aig.latch_lit(id[i]).unwrap_or_else(|| panic!("latch"));
        assert_eq!(
            name_pairs(&aig, &t),
            vec![
                Candidate::Equal(lit(0), lit(3)),
                Candidate::Equal(lit(1), lit(2))
            ]
        );
    }

    #[test]
    fn name_pairs_skip_different_ranges() {
        let (aig, id) = design();
        let mut t = NameTable::new();
        // Same register, different declared bit: not the same name.
        t.insert(id[0], Side::Gold, "top.q[7:0]");
        t.insert(id[1], Side::Impl, "top.q[3:0]");
        t.insert(id[2], Side::Gold, "top.q[7]");
        t.insert(id[3], Side::Impl, "top.q[07]");
        assert_eq!(name_pairs(&aig, &t), Vec::new());
    }

    #[test]
    fn name_pairs_skip_ambiguous_names() {
        let (aig, id) = design();
        let mut t = NameTable::new();
        t.insert(id[0], Side::Gold, "top.q");
        t.insert(id[1], Side::Gold, "top.q");
        t.insert(id[2], Side::Impl, "top.q");
        t.insert(id[3], Side::Gold, "top.r");
        t.insert(id[4], Side::Impl, "top.r");
        t.insert(id[5], Side::Impl, "top.r");
        assert_eq!(name_pairs(&aig, &t), Vec::new());
    }
}
