//! `equiv/roots.tsv`: the roots of the drops of the induction loops, one row per root.
//!
//! A root is a dropped item that no earlier drop explains (no parent; see "Drop provenance and
//! roots" of the search design page). What it says depends on its witness, in the column
//! `claim`: `not-inductive` (a model, lane or replayed state that satisfies every item of the
//! loop, so the item is not inductive relative to the others), `violated` (the item fails in
//! the reset state or one step after it) or `no-witness` (the call ran out: no state, no
//! claim; the row only says that nothing explains the drop). The claim is one-directional.
//! The columns are `loop` (named as in `drops.tsv`), `id` (the item id of the loop), `cause`,
//! `witness`, `claim`, `descendants` (the dropped items that descend from the root, not
//! counting it; for a `no-witness` root the drops that no state explains without it), `names`
//! (the relation literals as in `drops.tsv`), `x1` (the registers whose x rail is 1 at frame 1
//! of the stored witness, among the x rails in the sequential support of the item within the
//! step from frame 0 to frame 1, comma separated, `-` for none or no witness) and `made`
//! (those whose rail was 0 at frame 0: an x that the next-state logic made from defined
//! values). The rows are sorted by loop, then id. The file is written when the loops have
//! ended; its size is bounded by the drops. The reading of the roots is one bitset per drop
//! over the roots (`roots x drops` bits, in the search crate).

use std::fmt::Write;

use sc_equiv_aig::{Aig, Lit};
use sc_equiv_search::candidate::Candidate;
use sc_equiv_search::induct::{DropItem, Induction, Witness};
use sc_equiv_search::prune::Reduced;

use crate::drops::Namer;

/// The header line of the table.
pub(crate) const HEADER: &str = "loop\tid\tcause\twitness\tclaim\tdescendants\tnames\tx1\tmade\n";

/// The registers of `lits` (value literals of the search model) by their declared names.
fn registers(namer: &Namer<'_>, red: &Reduced, first: Lit, lits: &[Lit]) -> String {
    let mut regs: Vec<String> = lits
        .iter()
        .filter_map(|&v| {
            let back = red.lemma_back(Candidate::Const(v, false))?;
            match back.lemma(red.back_rails(), first).relation {
                Candidate::Const(a, _) => {
                    let n = namer.name(a);
                    Some(n.strip_prefix('!').unwrap_or(&n).to_owned())
                }
                _ => None,
            }
        })
        .collect();
    regs.sort();
    regs.dedup();
    if regs.is_empty() {
        "-".to_owned()
    } else {
        regs.join(",")
    }
}

/// The table of the roots of `loops` (name and loop, in order).
pub(crate) fn table(
    model: &Aig,
    table_names: &sc_equiv_aig::names::NameTable,
    red: &Reduced,
    first: Lit,
    loops: &[(String, &Induction)],
) -> String {
    let namer = Namer::new(model, table_names, red, first);
    let mut s = String::from(HEADER);
    for (lname, ind) in loops {
        // The x evidence by item id: one map per loop, so a row costs one lookup.
        let x_of: std::collections::BTreeMap<u32, &sc_equiv_search::induct::RootX> =
            ind.root_x.iter().map(|x| (x.id, x)).collect();
        for r in &ind.roots {
            let d = &r.dropped;
            let nm = match d.item {
                DropItem::Cand(c) => namer.lemma(c).2,
                DropItem::Marker | DropItem::Bad(_) => "-".to_owned(),
            };
            let x = x_of.get(&d.id);
            let (x1, made) = x.map_or_else(
                || ("-".to_owned(), "-".to_owned()),
                |x| {
                    (
                        registers(&namer, red, first, &x.x1),
                        registers(&namer, red, first, &x.made),
                    )
                },
            );
            let _ = writeln!(
                s,
                "{lname}\t{}\t{}\t{}\t{}\t{}\t{nm}\t{x1}\t{made}",
                d.id,
                d.cause.name(),
                d.witness.name(),
                d.witness.claim(),
                r.descendants,
            );
        }
    }
    s
}

/// The counts of the roots over `loops`: the roots, the drops whose model state broke a
/// hypothesis of its round (no root, no parents), and the roots without any witness state (a
/// call that ran out of conflicts).
pub(crate) fn counts(loops: &[(String, &Induction)]) -> [(&'static str, u64); 3] {
    let (mut roots, mut invalid, mut none) = (0, 0, 0);
    for (_, ind) in loops {
        roots += ind.roots.len() as u64;
        none += ind
            .roots
            .iter()
            .filter(|r| {
                matches!(
                    r.dropped.witness,
                    Witness::Exhausted | Witness::BaseExhausted
                )
            })
            .count() as u64;
        invalid += ind
            .dropped
            .iter()
            .filter(|d| d.witness == Witness::ModelInvalid)
            .count() as u64;
    }
    [
        ("roots", roots),
        ("roots-model-invalid", invalid),
        ("roots-no-witness", none),
    ]
}
