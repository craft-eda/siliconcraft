//! `equiv/drops.tsv`: the items the first loops of the induction dropped, with round and
//! cause, and the lemmas they kept, as literals of `model.aig`.
//!
//! One row per item of each loop over the paired candidates (the loop whose lemmas count and
//! the other loops of the covering clauses); the second loop over all simulation candidates is
//! left out, so the table is bounded by the paired candidates. A candidate is written as its
//! lemma in the model: the excuses (`first`, the x guards, the excuse of an `EqualWhen` and the
//! other literals of a clause) and the relation, each literal as `2 * var + negated` of the file
//! `model.aig` (the writer's numbering, [`sc_equiv_aig::file_vars`]).

use std::fmt::Write;

use sc_equiv_aig::{Aig, Lit, file_vars};
use sc_equiv_search::induct::{DropItem, Induction};
use sc_equiv_search::prune::Reduced;
use sc_equiv_search::sim::Candidate;

/// The header line of the table.
pub(crate) const HEADER: &str = "loop\tround\tcause\titem\texcuse\trelation\n";

/// The table of `loops` (name and loop, in order). `O(rows + model size)`.
pub(crate) fn table(
    model: &Aig,
    red: &Reduced,
    first: Lit,
    loops: &[(String, &Induction)],
) -> String {
    let fv = file_vars(model);
    let lit = |l: Lit| fv[l.var() as usize] << 1 | u64::from(l.is_negated());
    let lemma = |c: Candidate| -> (String, String) {
        let Some(m) = red.lemma_back(c) else {
            return ("-".to_owned(), "-".to_owned());
        };
        let l = m.lemma(red.back_rails(), first);
        let mut ex = lit(l.first).to_string();
        for g in &l.guards {
            let _ = write!(ex, ",{}", lit(*g));
        }
        let rel = match l.relation {
            Candidate::Equal(a, b) => format!("eq {} {}", lit(a), lit(b)),
            Candidate::Inverse(a, b) => format!("inv {} {}", lit(a), lit(b)),
            Candidate::Const(a, v) => format!("holds {}", lit(if v { a } else { !a })),
            Candidate::EqualWhen(..) | Candidate::Or2(..) | Candidate::Or3(..) => {
                unreachable!("`lemma` gives these as an `Equal` or a `Const` with excuses")
            }
        };
        (ex, rel)
    };
    let mut s = String::from(HEADER);
    for (name, ind) in loops {
        for d in &ind.dropped {
            let (item, (ex, rel)) = match d.item {
                DropItem::Marker => ("marker".to_owned(), ("-".to_owned(), "-".to_owned())),
                DropItem::Bad(k) => (format!("bad:{k}"), ("-".to_owned(), "-".to_owned())),
                DropItem::Cand(c) => ("cand".to_owned(), lemma(c)),
            };
            let _ = writeln!(
                s,
                "{name}\t{}\t{}\t{item}\t{ex}\t{rel}",
                d.round,
                d.cause.name()
            );
        }
        for &c in &ind.lemmas {
            let (ex, rel) = lemma(c);
            let _ = writeln!(s, "{name}\t{}\tkept\tcand\t{ex}\t{rel}", ind.rounds);
        }
    }
    s
}
