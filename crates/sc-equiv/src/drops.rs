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
//!
//! While the loops run, [`Live`] appends the rows of each round to the file as the round ends
//! (flushed, never buffered beyond the round), with the loop written as `loop<N>`, `N` from 1 in
//! the order the loops start. When the loops have ended, [`table`] writes the whole file again
//! with the names `paired`, `single` and `batch<K>`, and the kept lemmas.

use std::collections::HashMap;
use std::fmt::Write;
use std::io::Write as _;
use std::path::Path;
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};

use sc_equiv_aig::aig::Node;
use sc_equiv_aig::names::NameTable;
use sc_equiv_aig::{Aig, Lit, file_vars};
use sc_equiv_search::induct::{DropItem, DropProgress, Induction};
use sc_equiv_search::prune::Reduced;
use sc_equiv_search::sim::Candidate;

/// The header line of the table.
pub(crate) const HEADER: &str = "loop\tround\tcause\titem\texcuse\trelation\tnames\n";

/// The model, its names and the search model: what turns a candidate into the columns of a row.
struct Namer<'a> {
    model: &'a Aig,
    names: &'a NameTable,
    red: &'a Reduced,
    first: Lit,
    /// The file variable of each model variable. `O(model)`, once.
    fv: Vec<u64>,
    inputs: HashMap<u32, &'a str>,
}

impl<'a> Namer<'a> {
    fn new(model: &'a Aig, names: &'a NameTable, red: &'a Reduced, first: Lit) -> Namer<'a> {
        Namer {
            model,
            names,
            red,
            first,
            fv: file_vars(model),
            inputs: model.inputs().map(|(n, v)| (v, n)).collect(),
        }
    }

    fn lit(&self, l: Lit) -> u64 {
        self.fv[l.var() as usize] << 1 | u64::from(l.is_negated())
    }

    fn name(&self, l: Lit) -> String {
        let v = l.var();
        let anon = || format!("and{}", self.fv[v as usize]);
        // A latch that the table names by the complement of its stored value reads inverted.
        let mut negated = l.is_negated();
        let base = match self.model.node(v) {
            Some(Node::Latch(id)) => {
                negated ^= self.names.is_inverted(id);
                match (self.names.get(id), self.model.latch(id)) {
                    (Some((side, n)), _) => format!("{}:{n}", side.as_str()),
                    (None, Some(x)) => x.name.clone(),
                    (None, None) => format!("latch{}", id.index()),
                }
            }
            Some(Node::Input(_)) => self.inputs.get(&v).map_or_else(anon, |n| (*n).to_owned()),
            _ => anon(),
        };
        if negated { format!("!{base}") } else { base }
    }

    /// The excuse, relation and names columns of a candidate of the search model.
    fn lemma(&self, c: Candidate) -> (String, String, String) {
        let Some(back) = self.red.lemma_back(c) else {
            return dash();
        };
        let lits = back.lemma(self.red.back_rails(), self.first);
        let mut ex = self.lit(lits.first).to_string();
        for g in &lits.guards {
            let _ = write!(ex, ",{}", self.lit(*g));
        }
        let (rel, nm) = match lits.relation {
            Candidate::Equal(a, b) => (
                format!("eq {} {}", self.lit(a), self.lit(b)),
                format!("{} {}", self.name(a), self.name(b)),
            ),
            Candidate::Inverse(a, b) => (
                format!("inv {} {}", self.lit(a), self.lit(b)),
                format!("{} {}", self.name(a), self.name(b)),
            ),
            Candidate::Const(a, v) => {
                let held = if v { a } else { !a };
                (format!("holds {}", self.lit(held)), self.name(held))
            }
            Candidate::EqualWhen(..) | Candidate::Or2(..) | Candidate::Or3(..) => {
                unreachable!("`lemma` gives these as an `Equal` or a `Const` with excuses")
            }
        };
        (ex, rel, nm)
    }

    /// The row of a dropped item (without the newline).
    fn dropped(&self, label: &str, d: &sc_equiv_search::induct::Dropped) -> String {
        let (item, (ex, rel, nm)) = match d.item {
            DropItem::Marker => ("marker".to_owned(), dash()),
            DropItem::Bad(k) => (format!("bad:{k}"), dash()),
            DropItem::Cand(c) => ("cand".to_owned(), self.lemma(c)),
        };
        format!(
            "{label}\t{}\t{}\t{item}\t{ex}\t{rel}\t{nm}",
            d.round,
            d.cause.name()
        )
    }
}

fn dash() -> (String, String, String) {
    ("-".to_owned(), "-".to_owned(), "-".to_owned())
}

/// The table of `loops` (name and loop, in order). `O(rows + model size)`.
pub(crate) fn table(
    model: &Aig,
    names: &NameTable,
    red: &Reduced,
    first: Lit,
    loops: &[(String, &Induction)],
) -> String {
    let cols = Namer::new(model, names, red, first);
    let mut s = String::from(HEADER);
    for (lname, ind) in loops {
        for d in &ind.dropped {
            let _ = writeln!(s, "{}", cols.dropped(lname, d));
        }
        for &c in &ind.lemmas {
            let (ex, rel, nm) = cols.lemma(c);
            let _ = writeln!(s, "{lname}\t{}\tkept\tcand\t{ex}\t{rel}\t{nm}", ind.rounds);
        }
    }
    s
}

/// What the sink of the loops sends to the writer thread of [`Live`].
pub(crate) enum Msg {
    /// One dropped item.
    Drop(DropProgress),
    /// A round ended: the rows so far go to the file.
    Round,
}

/// The sender side of [`Live`], for the sink of the loops.
pub(crate) type Tx = SyncSender<Msg>;

/// The channel of a [`Live`] writer: it holds at most this many rows in flight, so the sink
/// waits for the writer instead of buffering.
const IN_FLIGHT: usize = 4096;

/// A writer of the rows of `drops.tsv` as the rounds end. It runs on a scoped thread (it
/// borrows the model), reads the rows from a bounded channel and appends each to the file,
/// flushing when a round ends. Memory: one row and the channel, not the table.
pub(crate) struct Live<'a> {
    rx: Receiver<Msg>,
    namer: Namer<'a>,
}

impl<'a> Live<'a> {
    /// The writer and the sender for the sink.
    pub(crate) fn new(
        model: &'a Aig,
        names: &'a NameTable,
        red: &'a Reduced,
        first: Lit,
    ) -> (Live<'a>, Tx) {
        let (tx, rx) = sync_channel(IN_FLIGHT);
        (
            Live {
                rx,
                namer: Namer::new(model, names, red, first),
            },
            tx,
        )
    }

    /// Writes the header to `path` (replacing the file) and then the rows, until every sender
    /// is dropped. A failed write ends the writing: the end of the run writes the whole file
    /// and reports the error.
    pub(crate) fn run(self, path: &Path) {
        let Ok(file) = std::fs::File::create(path) else {
            return;
        };
        let mut out = std::io::BufWriter::new(file);
        if out
            .write_all(HEADER.as_bytes())
            .and_then(|()| out.flush())
            .is_err()
        {
            return;
        }
        while let Ok(msg) = self.rx.recv() {
            let ok = match msg {
                Msg::Drop(d) => {
                    let label = format!("loop{}", d.loop_no);
                    writeln!(out, "{}", self.namer.dropped(&label, &d.dropped))
                }
                Msg::Round => out.flush(),
            };
            if ok.is_err() {
                return;
            }
        }
        let _ = out.flush();
    }
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    reason = "test code: a failed unwrap is the failure"
)]
mod tests {
    use std::time::Duration;

    use sc_equiv_aig::names::{NameTable, RailMap, Side};
    use sc_equiv_aig::{Aig, Init, Lit};
    use sc_equiv_search::induct::{DropCause, Dropped};
    use sc_equiv_search::prune::Reduced;

    use super::*;

    /// A model of two free latches `a` (named `gold:a[0]`) and `b` (named as the complement,
    /// `impl:b_reg[0]`), neither a zero latch.
    fn model() -> (Aig, NameTable, Lit) {
        let mut bld = Aig::builder();
        let f = bld.latch("first", Init::One);
        bld.set_next(f, Lit::FALSE);
        let first = bld.latch_lit(f);
        let inp = bld.input("din");
        let a = bld.latch("a", Init::Free);
        let b = bld.latch("b", Init::Free);
        bld.set_next(a, inp);
        bld.set_next(b, !inp);
        let (al, bl) = (bld.latch_lit(a), bld.latch_lit(b));
        let bad = bld.and(al, bl);
        bld.bad("out", bad);
        let aig = bld.finish().unwrap_or_else(|e| panic!("{e}"));
        let mut names = NameTable::new();
        names.insert(a, Side::Gold, "a[0]");
        names.insert(b, Side::Impl, "b_reg[0]");
        names.mark_inverted(b);
        (aig, names, first)
    }

    fn wait_for(path: &Path, text: &str) -> String {
        // At most 4,000 polls of 5 ms: the writer is another thread and flushes at a round.
        let mut got = String::new();
        for _ in 0..4000 {
            got = std::fs::read_to_string(path).unwrap_or_default();
            if got.contains(text) {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        got
    }

    #[test]
    fn a_round_reaches_the_file_when_it_ends_and_names_an_inverted_bit() {
        let (aig, names, first) = model();
        let red = Reduced::new(&aig, &RailMap::new(), &names, first);
        let lat = |name: &str| {
            let l = aig.latches().iter().find(|l| l.name == name).unwrap();
            red.latch_lit(Lit::new(l.var, false)).unwrap()
        };
        let (a, b) = (lat("a"), lat("b"));
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("drops.tsv");
        let (live, tx) = Live::new(&aig, &names, &red, first);
        #[allow(
            clippy::disallowed_methods,
            reason = "the writer thread of the test borrows the model; it decides nothing"
        )]
        std::thread::scope(|scope| {
            let p = path.clone();
            scope.spawn(move || live.run(&p));
            let drop_of = |round, c| {
                Msg::Drop(DropProgress {
                    loop_no: 3,
                    dropped: Dropped {
                        round,
                        cause: DropCause::Cti,
                        item: DropItem::Cand(c),
                    },
                })
            };
            tx.send(drop_of(1, Candidate::Const(a, false))).unwrap();
            tx.send(drop_of(1, Candidate::Equal(a, b))).unwrap();
            tx.send(Msg::Round).unwrap();
            // Round 1 is in the file while the loops still run (the sender is alive).
            let got = wait_for(&path, "gold:a[0] !impl:b_reg[0]");
            let rows: Vec<&str> = got.lines().collect();
            assert_eq!(rows[0], HEADER.trim_end(), "{got}");
            assert_eq!(rows.len(), 3, "{got}");
            let cols: Vec<Vec<&str>> = rows[1..].iter().map(|r| r.split('\t').collect()).collect();
            assert_eq!(&cols[0][..4], ["loop3", "1", "cti", "cand"], "{got}");
            assert!(cols[0][5].starts_with("holds "), "{got}");
            // `a` is stored as itself, so the lemma `a == 0` holds `!a`.
            assert_eq!(cols[0][6], "!gold:a[0]", "{got}");
            assert!(cols[1][5].starts_with("eq "), "{got}");
            // `b` is named by the complement of its value: its positive literal reads `!b`.
            assert_eq!(cols[1][6], "gold:a[0] !impl:b_reg[0]", "{got}");
            // Round 2 follows after round 1, never before it.
            tx.send(drop_of(2, Candidate::Const(b, true))).unwrap();
            tx.send(Msg::Round).unwrap();
            let got = wait_for(&path, "loop3\t2\t");
            assert_eq!(got.lines().count(), 4, "{got}");
            // The positive latch `b == 1` holds `b`, read through its complement name.
            assert!(
                got.lines().nth(3).unwrap().ends_with("\t!impl:b_reg[0]"),
                "{got}"
            );
            drop(tx);
        });
    }
}
