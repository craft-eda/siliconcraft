//! `equiv/drops.tsv`: the items the first loops of the induction dropped, with round and
//! cause, and the lemmas they kept, as literals of `model.aig`.
//!
//! One row per item of each loop over the paired candidates (the loop whose lemmas count and
//! the other loops of the covering clauses); the second loop over all simulation candidates is
//! left out, so the table is bounded by the paired candidates. A candidate is written as its
//! lemma in the model: the excuses (`first`, the x guards, the excuse of an `EqualWhen` and the
//! other literals of a clause) and the relation, each literal as `2 * var + negated` of the file
//! `model.aig` (the writer's numbering, [`sc_equiv_aig::file_vars`]). The last column names the
//! literals of the relation: a latch by its declared register bit (`gold:` or `impl:` and the
//! name of the [`NameTable`], else the name of the latch in the model), an input by its name,
//! any other node as `and<var>` of the file; `!` marks a negated literal.

use std::collections::HashMap;
use std::fmt::Write;

use sc_equiv_aig::names::{NameTable, Side};
use sc_equiv_aig::aig::Node;
use sc_equiv_aig::{Aig, Lit, file_vars};
use sc_equiv_search::induct::{DropItem, Induction};
use sc_equiv_search::prune::Reduced;
use sc_equiv_search::sim::Candidate;

/// The header line of the table.
pub(crate) const HEADER: &str = "loop\tround\tcause\titem\texcuse\trelation\tnames\n";

/// The table of `loops` (name and loop, in order). `O(rows + model size)`.
pub(crate) fn table(
    model: &Aig,
    names: &NameTable,
    red: &Reduced,
    first: Lit,
    loops: &[(String, &Induction)],
) -> String {
    let fv = file_vars(model);
    let lit = |l: Lit| fv[l.var() as usize] << 1 | u64::from(l.is_negated());
    let input_names: HashMap<u32, &str> = model.inputs().map(|(n, v)| (v, n)).collect();
    let name = |l: Lit| -> String {
        let v = l.var();
        let base = match model.node(v) {
            Some(Node::Latch(id)) => match (names.get(id), model.latch(id)) {
                (Some((side, n)), _) => {
                    let side = if side == Side::Gold { "gold" } else { "impl" };
                    format!("{side}:{n}")
                }
                (None, Some(x)) => x.name.clone(),
                (None, None) => format!("and{}", fv[v as usize]),
            },
            Some(Node::Input(_)) => input_names
                .get(&v)
                .map_or_else(|| format!("and{}", fv[v as usize]), |n| (*n).to_owned()),
            _ => format!("and{}", fv[v as usize]),
        };
        if l.is_negated() {
            format!("!{base}")
        } else {
            base
        }
    };
    let dash = || ("-".to_owned(), "-".to_owned(), "-".to_owned());
    let lemma = |c: Candidate| -> (String, String, String) {
        let Some(m) = red.lemma_back(c) else {
            return dash();
        };
        let l = m.lemma(red.back_rails(), first);
        let mut ex = lit(l.first).to_string();
        for g in &l.guards {
            let _ = write!(ex, ",{}", lit(*g));
        }
        let (rel, nm) = match l.relation {
            Candidate::Equal(a, b) => (
                format!("eq {} {}", lit(a), lit(b)),
                format!("{} {}", name(a), name(b)),
            ),
            Candidate::Inverse(a, b) => (
                format!("inv {} {}", lit(a), lit(b)),
                format!("{} {}", name(a), name(b)),
            ),
            Candidate::Const(a, v) => {
                let x = if v { a } else { !a };
                (format!("holds {}", lit(x)), name(x))
            }
            Candidate::EqualWhen(..) | Candidate::Or2(..) | Candidate::Or3(..) => {
                unreachable!("`lemma` gives these as an `Equal` or a `Const` with excuses")
            }
        };
        (ex, rel, nm)
    };
    let mut s = String::from(HEADER);
    for (lname, ind) in loops {
        for d in &ind.dropped {
            let (item, (ex, rel, nm)) = match d.item {
                DropItem::Marker => ("marker".to_owned(), dash()),
                DropItem::Bad(k) => (format!("bad:{k}"), dash()),
                DropItem::Cand(c) => ("cand".to_owned(), lemma(c)),
            };
            let _ = writeln!(
                s,
                "{lname}\t{}\t{}\t{item}\t{ex}\t{rel}\t{nm}",
                d.round,
                d.cause.name()
            );
        }
        for &c in &ind.lemmas {
            let (ex, rel, nm) = lemma(c);
            let _ = writeln!(
                s,
                "{lname}\t{}\tkept\tcand\t{ex}\t{rel}\t{nm}",
                ind.rounds
            );
        }
    }
    s
}
