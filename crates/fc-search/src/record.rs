//! The record of register facts that synthesis writes (`equiv-record`), as entries of the register map.
//!
//! The file is untrusted input. It only proposes relations, like the names of
//! `craft_core::reg_name`: a wrong entry gives a claim that does not hold. The reader never panics on content, allocates by no count read
//! from the file (it holds one entry per line it has read, bounded by the size of the file),
//! and classifies every construct: an unknown kind, a bad name, a bad value and a line of
//! another shape are counted notes, never a failure.
//!
//! Format (the reference page `formats/equiv-record`): the first line is the version header
//! `equiv-record 1`; each further line is blank, a comment that starts with `#`, or one entry:
//! `const <name> <0|1>` or `merge <name> <name> <same|inverted>`. A name is the flat name of a
//! register bit of the golden side (`q[3]`, `u0/q[3]`): a [`HierPath`] in `Form::Flat` whose
//! last segment is the bit. It is read with the path API and paired by exact lookup of its
//! dotted form in the gold keys of [`crate::regpair`]; one that no bit or several bits claim
//! is counted in `unpaired`. `O(entries)` expected, one hash lookup per name.

use std::collections::HashMap;

use craft_core::hier_name::{Form, HierPath};
use craft_core::reg_name::{Key, split};
use craft_model_aig::{Aig, NameTable, Side};

use crate::candidate::Candidate;
use crate::regpair::gold_keys;

/// The first line of the file.
pub const HEADER: &str = "equiv-record 1";

/// What the reader did with the constructs of the file.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub struct RecordNotes {
    /// Entries read: a `const` or a `merge` line that has a valid shape, names and values.
    pub entries: usize,
    /// Lines whose first word is no kind.
    pub unknown_kind: usize,
    /// Entries with a name that is no register bit name (empty, a range selector, no identifier).
    pub bad_name: usize,
    /// Entries with a value that is not `0`, `1`, `same` or `inverted`, or a wrong word count.
    pub bad_value: usize,
    /// Comment lines.
    pub comments: usize,
    /// Whether the first line is not the version header: the whole file is then ignored.
    pub bad_header: bool,
    /// The first line that is ignored, counted from 1 with the header, and why.
    pub first_ignored: Option<(usize, Ignored)>,
}

/// Why a line of the file is ignored.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Ignored {
    /// Counted in [`RecordNotes::unknown_kind`].
    UnknownKind,
    /// Counted in [`RecordNotes::bad_name`].
    BadName,
    /// Counted in [`RecordNotes::bad_value`].
    BadValue,
}

impl std::fmt::Display for Ignored {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::UnknownKind => "an unknown kind",
            Self::BadName => "a bad name",
            Self::BadValue => "a bad value",
        })
    }
}

impl RecordNotes {
    /// Counts line `line` as ignored.
    fn ignore(&mut self, line: usize, why: Ignored) {
        match why {
            Ignored::UnknownKind => self.unknown_kind += 1,
            Ignored::BadName => self.bad_name += 1,
            Ignored::BadValue => self.bad_value += 1,
        }
        self.first_ignored.get_or_insert((line, why));
    }
}

/// One entry of the file.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Entry {
    /// The register bit holds the value.
    Const(String, bool),
    /// The two register bits are equal (`true`) or opposite (`false`).
    Merge(String, String, bool),
}

impl std::fmt::Display for Entry {
    /// The line of the file.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Const(n, v) => write!(f, "const {n} {}", u8::from(*v)),
            Self::Merge(a, b, true) => write!(f, "merge {a} {b} same"),
            Self::Merge(a, b, false) => write!(f, "merge {a} {b} inverted"),
        }
    }
}

/// The entries of a record file and the counts of what was classified.
#[derive(Clone, PartialEq, Eq, Default, Debug)]
pub struct Record {
    /// The entries, in file order.
    pub entries: Vec<Entry>,
    /// The counts.
    pub notes: RecordNotes,
}

/// The key of the gold register bit that the flat name `s` stands for: the path is parsed
/// with the path API and spelled as the gold names are (`HierPath::display`).
fn key_of(s: &str) -> Option<Key> {
    split(&HierPath::parse(Form::Flat, s).ok()?.display())
}

/// A name that can stand for a register bit.
fn name_ok(s: &str) -> bool {
    key_of(s).is_some()
}

/// Reads `bytes`. Never fails: what is wrong is counted in [`Record::notes`].
#[must_use]
pub fn parse(bytes: &[u8]) -> Record {
    let text = String::from_utf8_lossy(bytes);
    let mut rec = Record::default();
    let mut lines = text.lines();
    if lines.next().map(str::trim_end) != Some(HEADER) {
        rec.notes.bad_header = true;
        return rec;
    }
    for (at, line) in (2..).zip(lines) {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('#') {
            rec.notes.comments += 1;
            continue;
        }
        let w: Vec<&str> = line.split_whitespace().collect();
        match w.first().copied() {
            Some("const") => {
                if w.len() != 3 {
                    rec.notes.ignore(at, Ignored::BadValue);
                } else if !name_ok(w[1]) {
                    rec.notes.ignore(at, Ignored::BadName);
                } else {
                    match w[2] {
                        "0" => rec.entries.push(Entry::Const(w[1].to_owned(), false)),
                        "1" => rec.entries.push(Entry::Const(w[1].to_owned(), true)),
                        _ => rec.notes.ignore(at, Ignored::BadValue),
                    }
                }
            }
            Some("merge") => {
                if w.len() != 4 {
                    rec.notes.ignore(at, Ignored::BadValue);
                } else if !name_ok(w[1]) || !name_ok(w[2]) {
                    rec.notes.ignore(at, Ignored::BadName);
                } else {
                    match w[3] {
                        "same" => {
                            rec.entries
                                .push(Entry::Merge(w[1].to_owned(), w[2].to_owned(), true));
                        }
                        "inverted" => {
                            rec.entries
                                .push(Entry::Merge(w[1].to_owned(), w[2].to_owned(), false));
                        }
                        _ => rec.notes.ignore(at, Ignored::BadValue),
                    }
                }
            }
            _ => rec.notes.ignore(at, Ignored::UnknownKind),
        }
    }
    rec.notes.entries = rec.entries.len();
    rec
}

/// The candidates of a record and the counts of its pairing.
#[derive(Clone, PartialEq, Eq, Default, Debug)]
pub struct RecordSeeds {
    /// The constants of the register bits, in file order.
    pub consts: Vec<Candidate>,
    /// The equalities and complements of two register bits, in file order.
    pub merges: Vec<Candidate>,
    /// The position in [`Record::entries`] of each of `consts`, and of each of `merges`.
    pub consts_at: Vec<usize>,
    pub merges_at: Vec<usize>,
    /// Entries whose names no single gold register bit claims.
    pub unpaired: usize,
}

/// The gold register bit that a record name stands for, by exact lookup of its key; a name
/// that more than one bit claims gives none.
fn find(
    gold: &HashMap<Key, (u32, craft_model_aig::LatchId)>,
    name: &str,
) -> Option<craft_model_aig::LatchId> {
    let (n, id) = gold.get(&key_of(name)?).copied()?;
    (n == 1).then_some(id)
}

/// Pairs the entries of `rec` with the gold register bits of `names` and turns them into
/// candidates. `O(names + entries)`.
#[must_use]
pub fn seeds_of(rec: &Record, aig: &Aig, names: &NameTable) -> RecordSeeds {
    let mut gold: HashMap<Key, (u32, craft_model_aig::LatchId)> = HashMap::new();
    for (id, side, name) in names.iter() {
        if side != Side::Gold {
            continue;
        }
        for k in gold_keys(aig, names, id, name) {
            gold.entry(k).or_insert((0, id)).0 += 1;
        }
    }
    let mut out = RecordSeeds::default();
    for (at, e) in rec.entries.iter().enumerate() {
        match e {
            Entry::Const(n, v) => match find(&gold, n).and_then(|id| aig.latch_lit(id)) {
                Some(l) => {
                    out.consts.push(Candidate::Const(l, *v));
                    out.consts_at.push(at);
                }
                None => out.unpaired += 1,
            },
            Entry::Merge(a, b, same) => {
                let la = find(&gold, a).and_then(|id| aig.latch_lit(id));
                let lb = find(&gold, b).and_then(|id| aig.latch_lit(id));
                match (la, lb) {
                    (Some(x), Some(y)) if x != y => {
                        out.merges.push(if *same {
                            Candidate::Equal(x, y)
                        } else {
                            Candidate::Inverse(x, y)
                        });
                        out.merges_at.push(at);
                    }
                    _ => out.unpaired += 1,
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(body: &str) -> Record {
        parse(format!("{HEADER}\n{body}").as_bytes())
    }

    #[test]
    fn a_good_file_gives_its_entries_in_order() {
        let r = rec("const q[3] 1\nmerge u/a u/b inverted\n# c\n\nmerge a b same\n");
        assert_eq!(
            r.entries,
            vec![
                Entry::Const("q[3]".into(), true),
                Entry::Merge("u/a".into(), "u/b".into(), false),
                Entry::Merge("a".into(), "b".into(), true),
            ]
        );
        let lines: Vec<String> = r.entries.iter().map(ToString::to_string).collect();
        assert_eq!(
            lines,
            ["const q[3] 1", "merge u/a u/b inverted", "merge a b same"]
        );
        assert_eq!(r.notes.entries, 3);
        assert_eq!(r.notes.comments, 1);
    }

    #[test]
    fn a_wrong_header_ignores_the_file() {
        for text in ["", "equiv-record 2\nconst q 1\n", "const q 1\n"] {
            let r = parse(text.as_bytes());
            assert!(r.notes.bad_header, "{text:?}");
            assert_eq!(r.entries.len(), 0);
        }
    }

    #[test]
    fn each_malformed_construct_is_one_counted_note() {
        let r = rec(
            "frob q 1\nconst q 2\nconst [3] 1\nmerge a b maybe\nmerge a\nconst q\nmerge a//b c same\nconst ok 0\n",
        );
        assert_eq!(r.notes.unknown_kind, 1);
        // `const q 2`, `merge a b maybe`, `merge a`, `const q`.
        assert_eq!(r.notes.bad_value, 4);
        // `const [3] 1` and `merge a//b c same`.
        assert_eq!(r.notes.bad_name, 2);
        assert_eq!(r.entries, vec![Entry::Const("ok".into(), false)]);
    }

    #[test]
    fn the_first_ignored_line_has_its_number_and_reason() {
        for (body, want) in [
            (
                "# c\n\nconst q 1\nfrob\nconst q 2\n",
                (5, Ignored::UnknownKind),
            ),
            ("const [3] 1\nfrob\n", (2, Ignored::BadName)),
            (
                "merge a b same\nmerge a b maybe\nconst [3] 1\n",
                (3, Ignored::BadValue),
            ),
        ] {
            assert_eq!(rec(body).notes.first_ignored, Some(want), "{body:?}");
        }
        assert_eq!(rec("# c\nconst q 1\n").notes.first_ignored, None);
    }

    #[test]
    fn bytes_that_are_no_text_do_not_panic() {
        let mut b = HEADER.as_bytes().to_vec();
        b.extend_from_slice(b"\nconst \xff\xfe 1\n\x00\x01\n");
        let r = parse(&b);
        assert!(r.entries.len() <= 1);
        assert!(!r.notes.bad_header);
    }
}
