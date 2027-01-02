//! Anchors and the records of the refinement of undefined values.
//!
//! An [`Anchor`] names an op that makes a choice about undefined bits: the source op of an
//! expansion (`undef`, `array_get`, `read_port`) or a padding op that the expansion made. It is
//! an op attribute (the column `word.ops.anchor`, [`crate::WordIr::op_anchor`]) that the passes
//! carry from the op they rebuild, like the region tag. The key is `(base, leaf)`: the base is
//! a number that is unique in its module and is given in creation order by the frontend, and
//! the leaf is `None` for the source op itself and names one padding op of its mechanical form
//! otherwise.
//!
//! An [`UndefRecord`] says what a pass did with the undefined bits of one anchor: the padding
//! became a constant ([`Value::Const`]), took the value of the other arm of its `mux`
//! ([`Value::OtherArm`]), or the anchor was merged into another ([`Value::Alias`]). The records
//! of a run are the extension [`UNDEF_RECORDS`], in the layout of the relations of the register
//! correspondence: rows appended per run, never replaced, one string (the module) per row. The
//! checker reads them to refine an undefined value exactly where a pass did.

use std::fmt;
use std::sync::Arc;

use craft_core::id::DpRegionId;
use craft_db::checkpoint::{CheckpointError, ElemKind, RawSection, SectionDoc};
use craft_db::{Column, ExtReader, Extension, ExtensionDef};

use crate::bits::Bits;
use crate::ids::NONE;

/// The greatest `d` of a [`Leaf::Pad`]; the stored code of a leaf is `d + 3`.
pub const MAX_PAD: u32 = (1 << 31) - 1;

/// Which undefined value of the mechanical form of an anchored op a record is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Leaf {
    /// The free value number `d` of the form, in its creation order: a padding op, or the copy
    /// of the source `undef` for one row of a split array register (`sroa`). A reader tells the
    /// two apart by the kind of the base op: a padding op belongs to an anchored `array_get`
    /// (or `read_port`), a copy to an anchored `undef`.
    Pad(u32),
    /// The padding of a high index bit that the form does not decode.
    High,
    /// An anchored `undef` op of the source.
    Op,
}

impl Leaf {
    fn code(self) -> u32 {
        match self {
            Leaf::High => 1,
            Leaf::Op => 2,
            Leaf::Pad(d) => 3 + d.min(MAX_PAD),
        }
    }
}

/// The key of an anchored op: `(base, leaf)`. The base is below `u32::MAX` and unique among the
/// ops of a module that the frontend anchored.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Anchor {
    /// The number of the source op in its module.
    pub base: u32,
    /// `None` for the source op, else the padding op of its form.
    pub leaf: Option<Leaf>,
}

impl Anchor {
    /// The anchor of a source op.
    #[must_use]
    pub fn source(base: u32) -> Anchor {
        Anchor { base, leaf: None }
    }

    /// This anchor with the leaf `leaf`.
    #[must_use]
    pub fn with_leaf(self, leaf: Leaf) -> Anchor {
        Anchor {
            leaf: Some(leaf),
            ..self
        }
    }

    /// The stored words: the base and the code of the leaf.
    #[must_use]
    pub fn words(self) -> [u32; 2] {
        [self.base, self.leaf.map_or(0, Leaf::code)]
    }

    /// The anchor of stored words, or `None` for no anchor (`[u32::MAX, 0]`) and for words that
    /// are no canonical anchor.
    #[must_use]
    pub fn from_words([base, code]: [u32; 2]) -> Option<Anchor> {
        if base == NONE {
            return None;
        }
        let leaf = match code {
            0 => None,
            1 => Some(Leaf::High),
            2 => Some(Leaf::Op),
            c if c - 3 <= MAX_PAD => Some(Leaf::Pad(c - 3)),
            _ => return None,
        };
        Some(Anchor { base, leaf })
    }

    /// Whether `words` are a canonical stored anchor or the stored absence of one.
    #[must_use]
    pub fn words_valid(words: [u32; 2]) -> bool {
        words == NONE_WORDS || Anchor::from_words(words).is_some()
    }

    fn key(self) -> (u32, u32) {
        (self.base, self.leaf.map_or(0, Leaf::code))
    }
}

/// The stored words of an op without an anchor.
pub const NONE_WORDS: [u32; 2] = [NONE, 0];

impl PartialOrd for Anchor {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Anchor {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.key().cmp(&other.key())
    }
}

impl fmt::Display for Anchor {
    /// The text form: the base, then `high`, `op` or `pad <d>` for a leaf.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.base)?;
        match self.leaf {
            None => Ok(()),
            Some(Leaf::High) => f.write_str(" high"),
            Some(Leaf::Op) => f.write_str(" op"),
            Some(Leaf::Pad(d)) => write!(f, " pad {d}"),
        }
    }
}

/// What a pass did with the undefined value of an anchor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Value {
    /// The value became this constant.
    Const(Bits),
    /// The value became the other arm of the one `mux` that reads it.
    OtherArm,
    /// The anchor was merged into this one (a merge of two equal ops keeps the smaller).
    Alias(Anchor),
}

/// One record of the refinement of an undefined value, by module name and anchor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UndefRecord {
    /// The run of the pass, 0 first.
    pub run: u32,
    /// The name of the module of the anchor.
    pub module: String,
    /// The anchored op or padding op.
    pub anchor: Anchor,
    /// What became of it.
    pub value: Value,
}

impl fmt::Display for UndefRecord {
    /// The line that a pass test prints: `// undef: <module> anchor <anchor> = <value>`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "// undef: {} anchor {} = ", self.module, self.anchor)?;
        match &self.value {
            Value::Const(b) => {
                write!(f, "const 0x")?;
                for (i, w) in b.words().iter().enumerate().rev() {
                    if i + 1 == b.words().len() {
                        write!(f, "{w:x}")?;
                    } else {
                        write!(f, "{w:08x}")?;
                    }
                }
                write!(f, " : i{}", b.width())
            }
            Value::OtherArm => f.write_str("other_arm"),
            Value::Alias(a) => write!(f, "alias {a}"),
        }
    }
}

const fn sd(name: &'static str, kind: ElemKind, doc: &'static str) -> SectionDoc {
    SectionDoc { name, kind, doc }
}

const KIND_CONST: u8 = 0;
const KIND_OTHER_ARM: u8 = 1;
const KIND_ALIAS: u8 = 2;

/// The extension definition of the undef records.
pub static UNDEF_RECORDS: ExtensionDef = ExtensionDef {
    name: "undef_records",
    about: "The refinements of undefined values that the synthesis passes applied, one row each, \
            by module name and anchor, in the order of the runs of the passes.",
    sections: &[
        sd(
            "undef_records.anchor",
            ElemKind::U32x2,
            "The anchor of each row: [base, leaf code]; the code is 0 for the source op, 1 for the high index padding, 2 for an anchored undef op and 3 plus d for the padding op d.",
        ),
        sd(
            "undef_records.kind",
            ElemKind::U8,
            "The value of each row: 0 a constant, 1 the other arm of the select that reads the padding, 2 the anchor of an op that this one was merged into.",
        ),
        sd(
            "undef_records.run",
            ElemKind::U32,
            "The run of the pass that wrote each row, 0 first; never decreasing, and within one run the rows ascend strictly by module and anchor.",
        ),
        sd(
            "undef_records.strings.bytes",
            ElemKind::U8,
            "The text of the module names: one entry for each row.",
        ),
        sd(
            "undef_records.strings.offsets",
            ElemKind::U64,
            "The offsets of the entries of the string pool.",
        ),
        sd(
            "undef_records.value",
            ElemKind::U32x2,
            "The value of each row: for a constant [width, start] of its words in the pool, for an alias the anchor words [base, leaf code], else [0, 0].",
        ),
        sd(
            "undef_records.words",
            ElemKind::U32,
            "The pool of the words of the constants, little-endian.",
        ),
    ],
    load: load_records,
};

/// The records of every run, in run order. Rows are appended per run and never replaced.
#[derive(Clone, Debug, Default)]
pub struct UndefRecords {
    run: Column<u32>,
    anchor: Column<[u32; 2]>,
    kind: Column<u8>,
    value: Column<[u32; 2]>,
    words: Column<u32>,
    module: Column<Arc<str>>,
}

impl UndefRecords {
    /// The number of rows.
    #[must_use]
    pub fn len(&self) -> u32 {
        self.run.len()
    }

    /// Whether there is no row.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.run.len() == 0
    }

    /// The number of the next run: one more than the last, 0 for none.
    #[must_use]
    pub fn next_run(&self) -> u32 {
        if self.run.is_empty() {
            0
        } else {
            self.run.get(self.run.len() - 1) + 1
        }
    }

    /// This value with the rows of one more run. The rows are sorted here by module and anchor
    /// and a repeated key keeps its first row; they must all carry the run `next_run()`.
    #[must_use]
    pub fn appended(&self, rows: &[UndefRecord]) -> UndefRecords {
        let mut sorted: Vec<&UndefRecord> = rows.iter().collect();
        sorted.sort_by(|a, b| (&a.module, a.anchor).cmp(&(&b.module, b.anchor)));
        sorted.dedup_by(|b, a| a.module == b.module && a.anchor == b.anchor);
        let mut out = self.clone();
        for r in sorted {
            out.run.push(r.run);
            out.anchor.push(r.anchor.words());
            out.module.push(Arc::from(r.module.as_str()));
            match &r.value {
                Value::Const(b) => {
                    out.kind.push(KIND_CONST);
                    out.value.push([b.width(), out.words.len()]);
                    for w in b.words() {
                        out.words.push(*w);
                    }
                }
                Value::OtherArm => {
                    out.kind.push(KIND_OTHER_ARM);
                    out.value.push([0, 0]);
                }
                Value::Alias(a) => {
                    out.kind.push(KIND_ALIAS);
                    out.value.push(a.words());
                }
            }
        }
        out
    }

    /// The rows, in order.
    #[must_use]
    pub fn rows(&self) -> Vec<UndefRecord> {
        (0..self.run.len())
            .filter_map(|i| {
                let anchor = Anchor::from_words(*self.anchor.get(i))?;
                let [a, b] = *self.value.get(i);
                let value = match *self.kind.get(i) {
                    KIND_CONST => {
                        let n = (a as usize).div_ceil(32);
                        let pool: Vec<u32> = (b..b
                            .saturating_add(u32::try_from(n).unwrap_or(u32::MAX)))
                            .map(|j| *self.words.get(j))
                            .collect();
                        Value::Const(Bits::from_words(a, &pool).ok()?)
                    }
                    KIND_OTHER_ARM => Value::OtherArm,
                    _ => Value::Alias(Anchor::from_words([a, b])?),
                };
                Some(UndefRecord {
                    run: *self.run.get(i),
                    module: self.module.get(i).to_string(),
                    anchor,
                    value,
                })
            })
            .collect()
    }
}

fn load_records(r: &ExtReader<'_>) -> Result<Arc<dyn Extension>, CheckpointError> {
    let s = UndefRecords {
        run: r.column("undef_records.run", Some::<u32>)?,
        anchor: r.column("undef_records.anchor", |w: [u32; 2]| {
            Anchor::from_words(w).map(|_| w)
        })?,
        kind: r.column("undef_records.kind", |v: u8| (v <= KIND_ALIAS).then_some(v))?,
        value: r.column("undef_records.value", Some::<[u32; 2]>)?,
        words: r.column("undef_records.words", Some::<u32>)?,
        module: r.strings(
            "undef_records.strings.offsets",
            "undef_records.strings.bytes",
        )?,
    };
    r.same_len(&[
        ("undef_records.run", s.run.len()),
        ("undef_records.anchor", s.anchor.len()),
        ("undef_records.kind", s.kind.len()),
        ("undef_records.value", s.value.len()),
        ("undef_records.strings.offsets", s.module.len()),
    ])?;
    for i in 0..s.run.len() {
        let [a, b] = *s.value.get(i);
        match *s.kind.get(i) {
            KIND_CONST => {
                let words = u64::from(a).div_ceil(32);
                if a == 0 || u64::from(b) + words > u64::from(s.words.len()) {
                    return Err(r.malformed(
                        "undef_records.value",
                        "a constant is empty or reaches past the pool of words",
                    ));
                }
                let pool: Vec<u32> = (b..b + u32::try_from(words).unwrap_or(0))
                    .map(|j| *s.words.get(j))
                    .collect();
                if Bits::from_words(a, &pool).is_err() {
                    return Err(r.malformed(
                        "undef_records.words",
                        "a constant has a bit set above its width",
                    ));
                }
            }
            KIND_OTHER_ARM => {
                if [a, b] != [0, 0] {
                    return Err(
                        r.malformed("undef_records.value", "a row of the other arm has a value")
                    );
                }
            }
            _ => {
                if Anchor::from_words([a, b]).is_none() {
                    return Err(r.malformed(
                        "undef_records.value",
                        "an alias row names no canonical anchor",
                    ));
                }
            }
        }
        if i == 0 {
            continue;
        }
        if s.run.get(i - 1) > s.run.get(i) {
            return Err(r.malformed("undef_records.run", "the runs decrease"));
        }
        if s.run.get(i - 1) == s.run.get(i) {
            let key = |j: u32| {
                (
                    s.module.get(j).clone(),
                    Anchor::from_words(*s.anchor.get(j)).map(Anchor::key),
                )
            };
            if key(i - 1) >= key(i) {
                return Err(r.malformed(
                    "undef_records.anchor",
                    "the rows of a run do not ascend strictly by module and anchor",
                ));
            }
        }
    }
    Ok(Arc::new(s))
}

impl Extension for UndefRecords {
    fn def(&self) -> &'static ExtensionDef {
        &UNDEF_RECORDS
    }

    fn sections(&self) -> Result<Vec<RawSection<'_>>, CheckpointError> {
        let (offsets, bytes) = RawSection::strings(
            "undef_records.strings.offsets",
            "undef_records.strings.bytes",
            &self.module,
        )?;
        Ok(vec![
            RawSection::pod("undef_records.anchor", ElemKind::U32x2, &self.anchor),
            RawSection::pod("undef_records.kind", ElemKind::U8, &self.kind),
            RawSection::pod("undef_records.run", ElemKind::U32, &self.run),
            bytes,
            offsets,
            RawSection::pod("undef_records.value", ElemKind::U32x2, &self.value),
            RawSection::pod("undef_records.words", ElemKind::U32, &self.words),
        ])
    }

    fn content_eq(&self, other: &dyn Extension) -> bool {
        other.downcast_ref::<UndefRecords>().is_some_and(|o| {
            self.run.iter().eq(o.run.iter())
                && self.anchor.iter().eq(o.anchor.iter())
                && self.kind.iter().eq(o.kind.iter())
                && self.value.iter().eq(o.value.iter())
                && self.words.iter().eq(o.words.iter())
                && self.module.iter().eq(o.module.iter())
        })
    }

    fn retag(&self, _: DpRegionId, _: Option<DpRegionId>) -> Option<Arc<dyn Extension>> {
        None
    }

    fn dp_region_modules(&self, _: DpRegionId) -> Vec<u32> {
        Vec::new()
    }

    fn dp_region_tag_end(&self) -> u32 {
        0
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use craft_db::SectionRegistry;
    use craft_db::checkpoint::read_owned;

    use super::*;
    use crate::tests::{db_with, write_db};

    fn registry() -> SectionRegistry {
        let mut r = SectionRegistry::core();
        r.register(&UNDEF_RECORDS).unwrap();
        r
    }

    fn row(run: u32, module: &str, anchor: Anchor, value: Value) -> UndefRecord {
        UndefRecord {
            run,
            module: module.to_owned(),
            anchor,
            value,
        }
    }

    fn rows() -> Vec<UndefRecord> {
        vec![
            row(0, "top", Anchor::source(9), Value::Alias(Anchor::source(3))),
            row(
                0,
                "top",
                Anchor::source(2).with_leaf(Leaf::Pad(1)),
                Value::Const(Bits::from_words(40, &[0x55, 0x3]).unwrap()),
            ),
            row(
                0,
                "alu",
                Anchor::source(2).with_leaf(Leaf::High),
                Value::OtherArm,
            ),
            // A repeat of a key keeps the first row.
            row(
                0,
                "alu",
                Anchor::source(2).with_leaf(Leaf::High),
                Value::OtherArm,
            ),
        ]
    }

    #[test]
    fn rows_are_sorted_by_module_and_anchor_and_a_repeated_key_is_dropped() {
        let r = UndefRecords::default().appended(&rows());
        let got = r.rows();
        assert_eq!(got.len(), 3);
        assert_eq!(got[0].module, "alu");
        assert_eq!(got[1].anchor, Anchor::source(2).with_leaf(Leaf::Pad(1)));
        assert_eq!(got[2].anchor, Anchor::source(9));
        assert_eq!(r.next_run(), 1);
        assert_eq!(UndefRecords::default().next_run(), 0);
        assert!(UndefRecords::default().is_empty());
    }

    #[test]
    fn a_later_run_is_appended_and_the_first_is_kept() {
        let first = UndefRecords::default().appended(&rows());
        let more = [row(1, "alu", Anchor::source(1), Value::OtherArm)];
        let both = first.appended(&more);
        assert_eq!(both.len(), 4);
        assert_eq!(both.rows()[3].run, 1);
        assert_eq!(first.len(), 3);
    }

    #[test]
    fn the_printed_line_names_the_module_the_anchor_and_the_value() {
        let lines: Vec<String> = UndefRecords::default()
            .appended(&rows())
            .rows()
            .iter()
            .map(ToString::to_string)
            .collect();
        assert_eq!(
            lines,
            [
                "// undef: alu anchor 2 high = other_arm",
                "// undef: top anchor 2 pad 1 = const 0x300000055 : i40",
                "// undef: top anchor 9 = alias 3",
            ]
        );
    }

    #[test]
    fn the_records_round_trip_through_a_checkpoint() {
        let r = UndefRecords::default().appended(&rows()).appended(&[row(
            1,
            "top",
            Anchor::source(1),
            Value::OtherArm,
        )]);
        let db = db_with(vec![Arc::new(r.clone())], 0);
        let dir = tempfile::tempdir().unwrap();
        let w = write_db(&db, &dir.path().join("a"));
        let (loaded, _) = read_owned(&w.file, &registry()).unwrap();
        let snap = loaded.snapshot();
        let got = snap.design.ext::<UndefRecords>(&UNDEF_RECORDS).unwrap();
        assert_eq!(got.rows(), r.rows());
        assert!(got.content_eq(&r));
        let w2 = write_db(&loaded, &dir.path().join("b"));
        assert_eq!(w.manifest_hash, w2.manifest_hash);
    }

    /// The records with one section replaced by hand.
    #[derive(Debug)]
    struct Crafted {
        inner: UndefRecords,
        section: &'static str,
        kind: ElemKind,
        bytes: Vec<u8>,
    }

    impl Extension for Crafted {
        fn def(&self) -> &'static ExtensionDef {
            self.inner.def()
        }

        fn sections(&self) -> Result<Vec<RawSection<'_>>, CheckpointError> {
            let mut secs = self.inner.sections()?;
            for s in &mut secs {
                if s.name == self.section {
                    assert_eq!(s.kind, self.kind);
                    s.rows = (self.bytes.len() / self.kind.size()) as u64;
                    let bytes = self.bytes.clone();
                    s.chunk = Box::new(move |i| if i == 0 { bytes.clone() } else { Vec::new() });
                }
            }
            Ok(secs)
        }

        fn content_eq(&self, _other: &dyn Extension) -> bool {
            false
        }

        fn dp_region_modules(&self, _: DpRegionId) -> Vec<u32> {
            Vec::new()
        }

        fn dp_region_tag_end(&self) -> u32 {
            0
        }

        fn retag(&self, _: DpRegionId, _: Option<DpRegionId>) -> Option<Arc<dyn Extension>> {
            None
        }
    }

    fn u32s(v: &[u32]) -> Vec<u8> {
        v.iter().flat_map(|x| x.to_le_bytes()).collect()
    }

    fn load_error(section: &'static str, kind: ElemKind, bytes: Vec<u8>) -> String {
        let inner = UndefRecords::default().appended(&[
            row(0, "a", Anchor::source(1), Value::OtherArm),
            row(0, "a", Anchor::source(2), Value::OtherArm),
        ]);
        let c = Crafted {
            inner,
            section,
            kind,
            bytes,
        };
        let db = db_with(vec![Arc::new(c)], 0);
        let dir = tempfile::tempdir().unwrap();
        let w = write_db(&db, &dir.path().join("a"));
        let e = read_owned(&w.file, &registry()).unwrap_err();
        let d = craft_api::diag::Diagnostic::from(e);
        assert_eq!(d.code().as_str(), "DB0106", "{section}");
        d.message
    }

    #[test]
    fn the_loader_rejects_what_the_writer_never_makes() {
        let none = u32::MAX;
        for (section, kind, bytes, why) in [
            ("undef_records.kind", ElemKind::U8, vec![0u8, 9], "kind"),
            (
                "undef_records.anchor",
                ElemKind::U32x2,
                u32s(&[none, 0, 2, 0]),
                "anchor",
            ),
            (
                // Two rows of one run that do not ascend.
                "undef_records.anchor",
                ElemKind::U32x2,
                u32s(&[2, 0, 1, 0]),
                "ascend",
            ),
            (
                "undef_records.run",
                ElemKind::U32,
                u32s(&[1, 0]),
                "decrease",
            ),
            (
                // A row of the other arm that holds a value.
                "undef_records.value",
                ElemKind::U32x2,
                u32s(&[0, 0, 4, 4]),
                "other arm",
            ),
            // A column of another length than the others.
            ("undef_records.run", ElemKind::U32, u32s(&[0]), "run"),
        ] {
            let m = load_error(section, kind, bytes);
            assert!(m.contains(why), "{section}: {m}");
        }
    }
}
