//! Extension checkpoint sections: how crates above `sc-db` store their IRs in a design and
//! in a checkpoint.
//!
//! An [`Extension`] is a value that a [`Design`](crate::Design) holds under the name of its
//! [`ExtensionDef`]. The definition lists the checkpoint sections the value owns and loads
//! it back. A [`SectionRegistry`] lists the definitions a build can read; a checkpoint
//! section that no definition owns is an error.

use std::any::Any;
use std::collections::BTreeSet;
use std::sync::Arc;

use bytemuck::Pod;
use sc_api::diag::Diagnostic;
use sc_core::id::DpRegionId;

use crate::checkpoint::error::CheckpointError;
use crate::checkpoint::reader::Reader;
use crate::checkpoint::sections::{
    RawSection, SECTIONS, SectionDoc, bad, load, load_strings, table_len,
};
use crate::column::Column;
use crate::error::DB0301;

/// A value stored in a design under an extension name.
///
/// Values are shared: a design clone holds the same `Arc`. A change makes a new value (over
/// copy-on-write [`Column`]s, so it shares the chunks it did not touch) and replaces the old
/// one with `Txn::set_extension`.
pub trait Extension: Any + Send + Sync + std::fmt::Debug {
    /// The definition this value belongs to.
    fn def(&self) -> &'static ExtensionDef;

    /// Account all allocations owned by this value using the supplied bounded accumulator.
    /// The outer `Arc` and inline value are already charged by the caller. Shared backing must
    /// be charged in full for every reference. Each traversal step must consume a visit.
    ///
    /// The default refuses accounting.
    ///
    /// # Errors
    /// Returns an error when the value cannot be bounded, the work limit is exhausted,
    /// or the byte total overflows.
    fn account_retained(
        &self,
        _accounting: &mut crate::accounting::Accounting,
    ) -> Result<(), crate::accounting::AccountingError> {
        Err(crate::accounting::AccountingError::UnavailableExtension(
            self.def().name,
        ))
    }

    /// Opt in to cached accounting only when every retained allocation stays unchanged
    /// for the lifetime of this value, including through shared references. Changes must
    /// create a replacement value through `Txn::set_extension`.
    ///
    /// The default refuses cached accounting, including for interior-mutable values.
    fn retained_is_immutable(&self) -> bool {
        false
    }

    /// The sections of the value, in `def().sections` order, with names taken from that list.
    ///
    /// # Errors
    /// `Malformed` when the value does not fit the format.
    fn sections(&self) -> Result<Vec<RawSection<'_>>, CheckpointError>;

    /// Whether `other` holds the same values. False when `other` is another type.
    fn content_eq(&self, other: &dyn Extension) -> bool;

    /// The value with every datapath region tag `from` set to `to` (`None` clears it), or
    /// `None` when this value is unchanged (no tag `from`, or a frozen copy that keeps its
    /// tags).
    fn retag(&self, from: DpRegionId, to: Option<DpRegionId>) -> Option<Arc<dyn Extension>>;

    /// The raw IDs of the modules of this value that have a live row tagged `region`, sorted
    /// and without repeats. A value without modules, or a frozen copy whose tags a merge does
    /// not change, returns none. Every extension states this itself.
    fn dp_region_modules(&self, region: DpRegionId) -> Vec<u32>;

    /// One past the largest datapath region tag of any row, live or dead, or 0 when no row has
    /// a tag. The database refuses a value whose tags reach past its region table.
    fn dp_region_tag_end(&self) -> u32;

    /// The transaction hook: called by every commit that did not set or remove this value
    /// itself, with the design before and after and the operations of the commit. A value
    /// that names objects by row returns the value that matches the design after, or
    /// [`Absorbed::Keep`] when the commit leaves it as it is. It runs before the commit is
    /// published, so readers never see a value that does not match its design.
    ///
    /// A replacement keeps the datapath region tags of the value or uses regions of the design
    /// after the commit, so it passes the tag check of `Txn::set_extension`.
    ///
    /// The default keeps the value: an extension that names objects by flat name, or that
    /// nothing in the netlist changes, needs no hook.
    fn absorb(&self, _cx: &CommitCx<'_>) -> Absorbed {
        Absorbed::Keep
    }

    /// Whether [`Extension::absorb`] must run for this value. A commit with no value that
    /// wants its hook does no hook work at all. The default is false; a value that overrides
    /// `absorb` returns true while it has something to keep up to date.
    fn wants_absorb(&self) -> bool {
        false
    }

    /// The value with every row ID renumbered by a compaction, or `None` when it names no row.
    /// A value that names a row the compaction dropped must not keep the reference.
    ///
    /// The default is `None`.
    fn remap(&self, _map: &crate::compact::Remap) -> Option<Arc<dyn Extension>> {
        None
    }
}

/// What a transaction hook ([`Extension::absorb`]) sees of a commit.
#[derive(Debug)]
pub struct CommitCx<'a> {
    /// The design before the commit.
    pub before: &'a crate::Design,
    /// The design after the commit, with the values of the extensions before their hooks.
    pub after: &'a crate::Design,
    /// The operations of the commit, in call order; `None` for a bulk transaction, whose
    /// netlist calls are not listed (treat every object as changed).
    pub ops: Option<&'a [crate::journal::Op]>,
}

/// The answer of a transaction hook.
#[derive(Debug)]
pub enum Absorbed {
    /// The value still matches the design after the commit.
    Keep,
    /// The value is replaced; the notes are returned with the commit
    /// ([`Change::notes`](crate::Change::notes)).
    Replace(Arc<dyn Extension>, Vec<Diagnostic>),
}

impl dyn Extension {
    /// The value as a `T`, or `None` when it is another type.
    #[must_use]
    pub fn downcast_ref<T: Extension>(&self) -> Option<&T> {
        (self as &dyn Any).downcast_ref::<T>()
    }
}

/// What a build knows about one extension.
#[derive(Copy, Clone)]
pub struct ExtensionDef {
    /// The name: lower-case segments joined by `.`, such as `word.golden`.
    pub name: &'static str,
    /// One sentence, for the format page.
    pub about: &'static str,
    /// The sections the extension owns, sorted by name. Each is named `<name>.<rest>`.
    pub sections: &'static [SectionDoc],
    /// Builds the value from the sections of a checkpoint. All sections are present.
    pub load: fn(&ExtReader<'_>) -> Result<Arc<dyn Extension>, CheckpointError>,
}

impl std::fmt::Debug for ExtensionDef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExtensionDef")
            .field("name", &self.name)
            .field("sections", &self.sections.len())
            .finish_non_exhaustive()
    }
}

/// The extension definitions a build reads.
#[derive(Clone, Debug, Default)]
pub struct SectionRegistry {
    /// Sorted by name.
    defs: Vec<&'static ExtensionDef>,
}

fn invalid(name: &str, rule: &str) -> Diagnostic {
    Diagnostic::new(
        DB0301,
        format!("extension definition \"{name}\" is not valid: {rule}"),
    )
}

/// Lower-case segments `[a-z][a-z0-9_]*` joined by `.`.
fn valid_name(name: &str) -> bool {
    name.split('.').all(|seg| {
        let mut chars = seg.chars();
        chars.next().is_some_and(|c| c.is_ascii_lowercase())
            && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
    })
}

/// The part of each core section name before the first `.`.
fn core_prefixes() -> BTreeSet<&'static str> {
    SECTIONS
        .iter()
        .filter_map(|s| s.name.split('.').next())
        .collect()
}

impl SectionRegistry {
    /// A registry with no extensions: only the core sections.
    #[must_use]
    pub fn core() -> SectionRegistry {
        SectionRegistry::default()
    }

    /// Adds a definition.
    ///
    /// # Errors
    /// `DB0301` when the name is not lower-case segments joined by `.`, is already
    /// registered, or equals a core table prefix; when a section does not start with
    /// `<name>.` or is not lower-case segments, a `.offsets` section has no `.bytes` section of
    /// the same prefix (or the reverse), the sections are unsorted or repeat a name, or a section is a core section
    /// or a section of another registered definition; or when the list of sections is empty.
    /// Nested names (`word` and `word.golden`) are allowed.
    pub fn register(&mut self, def: &'static ExtensionDef) -> Result<(), Diagnostic> {
        let name = def.name;
        if !valid_name(name) {
            return Err(invalid(
                name,
                "the name must be lower-case segments [a-z][a-z0-9_]* joined by '.'",
            ));
        }
        if self.defs.iter().any(|d| d.name == name) {
            return Err(invalid(name, "the name is already registered"));
        }
        if def.sections.is_empty() {
            return Err(invalid(name, "the definition lists no sections"));
        }
        let prefix = format!("{name}.");
        for s in def.sections {
            if !s.name.starts_with(&prefix) {
                return Err(invalid(
                    name,
                    &format!("section {} does not start with {prefix}", s.name),
                ));
            }
            if !valid_name(s.name) {
                return Err(invalid(
                    name,
                    &format!(
                        "section {} must be lower-case segments [a-z][a-z0-9_]* joined by '.'",
                        s.name
                    ),
                ));
            }
        }
        if let Some(w) = def.sections.windows(2).find(|w| w[0].name >= w[1].name) {
            return Err(invalid(
                name,
                &format!(
                    "sections must be sorted and unique, but {} comes before {}",
                    w[0].name, w[1].name
                ),
            ));
        }
        let pools = |suffix: &str| -> BTreeSet<&str> {
            def.sections
                .iter()
                .filter_map(|s| s.name.rsplit_once('.'))
                .filter(|(_, last)| *last == suffix)
                .map(|(p, _)| p)
                .collect()
        };
        if pools("offsets") != pools("bytes") {
            return Err(invalid(
                name,
                "a string pool is <p>.offsets and <p>.bytes with the same prefix <p>",
            ));
        }
        for s in def.sections {
            if SECTIONS.iter().any(|c| c.name == s.name) {
                return Err(invalid(
                    name,
                    &format!("section {} is a core section", s.name),
                ));
            }
            if let Some(other) = self.owner(s.name) {
                return Err(invalid(
                    name,
                    &format!("section {} belongs to extension {}", s.name, other.name),
                ));
            }
        }
        if core_prefixes().contains(name) {
            return Err(invalid(name, "the name is a core table prefix"));
        }
        let at = self.defs.partition_point(|d| d.name < name);
        self.defs.insert(at, def);
        Ok(())
    }

    /// The registered definitions, sorted by name.
    #[must_use]
    pub fn extensions(&self) -> &[&'static ExtensionDef] {
        &self.defs
    }

    /// The definition that lists `section`.
    pub(crate) fn owner(&self, section: &str) -> Option<&'static ExtensionDef> {
        self.defs
            .iter()
            .find(|d| d.sections.binary_search_by(|s| s.name.cmp(section)).is_ok())
            .copied()
    }
}

/// Reads the sections of one extension from an open checkpoint.
///
/// Every read is limited to the sections of the definition, and a column is read whole
/// without allocating by a count from the file, like a core table.
#[derive(Debug)]
pub struct ExtReader<'a> {
    r: &'a Reader,
    def: &'static ExtensionDef,
    dp_regions: u32,
}

impl<'a> ExtReader<'a> {
    pub(crate) fn new(r: &'a Reader, def: &'static ExtensionDef, dp_regions: u32) -> Self {
        ExtReader { r, def, dp_regions }
    }

    fn own(&self, section: &str) -> Result<(), CheckpointError> {
        if self.def.sections.iter().any(|s| s.name == section) {
            Ok(())
        } else {
            Err(bad(
                section,
                &format!("is not a section of extension {}", self.def.name),
            ))
        }
    }

    /// Reads a whole section of `P` elements, converting each one. `None` from `f` means the
    /// value is not allowed.
    ///
    /// # Errors
    /// `Malformed` when `section` is not in the definition or a value is not allowed,
    /// `Corrupt` when a chunk does not match its hash.
    pub fn column<P: Pod, T: Clone>(
        &self,
        section: &str,
        f: impl Fn(P) -> Option<T>,
    ) -> Result<Column<T>, CheckpointError> {
        self.own(section)?;
        load(self.r, section, f)
    }

    /// Reads a string pool: an offsets section and a bytes section, named like
    /// `<name>.strings.offsets` and `<name>.strings.bytes`.
    ///
    /// # Errors
    /// `Malformed` when a section is not in the definition or the pool is not valid text,
    /// `Corrupt` when a chunk does not match its hash.
    pub fn strings(&self, offsets: &str, bytes: &str) -> Result<Column<Arc<str>>, CheckpointError> {
        self.own(offsets)?;
        self.own(bytes)?;
        load_strings(self.r, offsets, bytes)
    }

    /// The common length of the named columns, which must all agree.
    ///
    /// # Errors
    /// `Malformed` when two lengths differ.
    ///
    /// # Panics
    /// Panics when `cols` is empty.
    pub fn same_len(&self, cols: &[(&str, u32)]) -> Result<u32, CheckpointError> {
        table_len(cols)
    }

    /// Reads a section of datapath region tags: one `u32` per row, `u32::MAX` for no tag.
    /// A tag must be below [`ExtReader::dp_region_count`]; a dead region is allowed, because
    /// a frozen copy may name a dissolved one.
    ///
    /// # Errors
    /// `Malformed` (naming `section`) when `section` is not in the definition or a tag is at
    /// or above the region count, `Corrupt` when a chunk does not match its hash.
    pub fn dp_region_tags(
        &self,
        section: &str,
    ) -> Result<Column<Option<DpRegionId>>, CheckpointError> {
        let count = self.dp_regions;
        self.column(section, |v: u32| match v {
            u32::MAX => Some(None),
            v if v < count => Some(Some(DpRegionId::new(v))),
            _ => None,
        })
    }

    /// The number of rows of the core region table, live and dead.
    #[must_use]
    pub fn dp_region_count(&self) -> u32 {
        self.dp_regions
    }

    /// A `Malformed` error that names `section`.
    #[must_use]
    pub fn malformed(&self, section: &str, what: &str) -> CheckpointError {
        bad(section, what)
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use sc_api::fact::FactSet;
    use sc_core::id::DpRegionId;

    use super::*;
    use crate::checkpoint::sections::design_sections;
    use crate::checkpoint::writer::write_sections;
    use crate::checkpoint::{
        CHUNK_ROWS, CheckpointHash, ElemKind, Reader, SectionDoc, read, read_owned, write,
    };
    use crate::db::{Db, HighWater};
    use crate::tables::MasterRef;

    const fn doc(name: &'static str, kind: ElemKind) -> SectionDoc {
        SectionDoc {
            name,
            kind,
            doc: "test",
        }
    }

    /// Rows `a`, a region tag per row in `tag`, and a string pool.
    static TEST: ExtensionDef = ExtensionDef {
        name: "test",
        about: "A test extension.",
        sections: &[
            doc("test.a", ElemKind::U32),
            doc("test.strings.bytes", ElemKind::U8),
            doc("test.strings.offsets", ElemKind::U64),
            doc("test.tag", ElemKind::U32),
        ],
        load: load_test,
    };

    /// The same shape as `TEST` under another name, so a note can list two extensions.
    static TEST2: ExtensionDef = ExtensionDef {
        name: "test2",
        about: "A second test extension.",
        sections: &[
            doc("test2.a", ElemKind::U32),
            doc("test2.strings.bytes", ElemKind::U8),
            doc("test2.strings.offsets", ElemKind::U64),
            doc("test2.tag", ElemKind::U32),
        ],
        load: load_test2,
    };

    /// The same shape under a nested name. Its values are frozen: `retag` keeps the tags.
    static GOLDEN: ExtensionDef = ExtensionDef {
        name: "test.golden",
        about: "A frozen test extension.",
        sections: &[
            doc("test.golden.a", ElemKind::U32),
            doc("test.golden.strings.bytes", ElemKind::U8),
            doc("test.golden.strings.offsets", ElemKind::U64),
            doc("test.golden.tag", ElemKind::U32),
        ],
        load: load_golden,
    };

    #[derive(Clone, Debug)]
    struct TestExt {
        def: &'static ExtensionDef,
        a: Column<u32>,
        tag: Column<Option<DpRegionId>>,
        strings: Column<Arc<str>>,
    }

    fn load_with(
        r: &ExtReader<'_>,
        def: &'static ExtensionDef,
    ) -> Result<Arc<dyn Extension>, CheckpointError> {
        let [a, bytes, offsets, tag] = [0, 1, 2, 3].map(|i| def.sections[i].name);
        let a_col = r.column(a, Some::<u32>)?;
        let tag_col = r.dp_region_tags(tag)?;
        let strings = r.strings(offsets, bytes)?;
        r.same_len(&[(a, a_col.len()), (tag, tag_col.len())])?;
        Ok(Arc::new(TestExt {
            def,
            a: a_col,
            tag: tag_col,
            strings,
        }))
    }

    fn load_test(r: &ExtReader<'_>) -> Result<Arc<dyn Extension>, CheckpointError> {
        load_with(r, &TEST)
    }

    fn load_test2(r: &ExtReader<'_>) -> Result<Arc<dyn Extension>, CheckpointError> {
        load_with(r, &TEST2)
    }

    fn load_golden(r: &ExtReader<'_>) -> Result<Arc<dyn Extension>, CheckpointError> {
        load_with(r, &GOLDEN)
    }

    impl Extension for TestExt {
        fn def(&self) -> &'static ExtensionDef {
            self.def
        }

        fn sections(&self) -> Result<Vec<RawSection<'_>>, CheckpointError> {
            let s = self.def.sections;
            let (offsets, bytes) = RawSection::strings(s[2].name, s[1].name, &self.strings)?;
            Ok(vec![
                RawSection::pod(s[0].name, ElemKind::U32, &self.a),
                bytes,
                offsets,
                RawSection::dp_region_tags(s[3].name, &self.tag),
            ])
        }

        fn dp_region_modules(&self, _: DpRegionId) -> Vec<u32> {
            Vec::new()
        }

        /// Always 0, on purpose: the tests write files with a bad tag through this type, so it
        /// must get past the range check of `Txn::set_extension`.
        fn dp_region_tag_end(&self) -> u32 {
            0
        }

        fn content_eq(&self, other: &dyn Extension) -> bool {
            other.downcast_ref::<TestExt>().is_some_and(|o| {
                self.def.name == o.def.name
                    && self.a.iter().eq(o.a.iter())
                    && self.tag.iter().eq(o.tag.iter())
                    && self.strings.iter().eq(o.strings.iter())
            })
        }

        fn retag(&self, from: DpRegionId, to: Option<DpRegionId>) -> Option<Arc<dyn Extension>> {
            if self.def.name == GOLDEN.name {
                return None;
            }
            let mut out = self.clone();
            let mut changed = false;
            for i in 0..self.tag.len() {
                if *self.tag.get(i) == Some(from) {
                    out.tag.set(i, to);
                    changed = true;
                }
            }
            changed.then(|| Arc::new(out) as Arc<dyn Extension>)
        }
    }

    fn strings() -> Column<Arc<str>> {
        let mut c = Column::new();
        for s in ["x", "", "yy"] {
            c.push(Arc::<str>::from(s));
        }
        c
    }

    /// A value with `rows` rows, `a[i] == i` and no tags.
    fn value(def: &'static ExtensionDef, rows: u32) -> Arc<TestExt> {
        let mut a = Column::new();
        let mut tag = Column::new();
        for i in 0..rows {
            a.push(i);
            tag.push(None);
        }
        Arc::new(TestExt {
            def,
            a,
            tag,
            strings: strings(),
        })
    }

    fn reg() -> SectionRegistry {
        let mut r = SectionRegistry::core();
        r.register(&TEST).unwrap();
        r
    }

    fn db_with(values: &[Arc<TestExt>]) -> Db {
        let mut db = Db::new();
        let mut t = db.begin();
        for v in values {
            t.set_extension(Arc::clone(v) as Arc<dyn Extension>)
                .unwrap();
        }
        let _ = t.commit("ext");
        db
    }

    fn write_to(db: &Db, path: &Path) -> crate::checkpoint::Written {
        write(db, CheckpointHash::root(b"ext"), "t", FactSet::new(), path).unwrap()
    }

    fn ext_of(db: &Db, def: &ExtensionDef) -> Arc<dyn Extension> {
        Arc::clone(&db.snapshot().design.extensions[def.name])
    }

    fn same(db: &Db, def: &ExtensionDef, want: &TestExt) -> bool {
        ext_of(db, def).content_eq(want)
    }

    fn leak(name: &'static str, sections: Vec<&'static str>) -> &'static ExtensionDef {
        let docs: Vec<SectionDoc> = sections
            .into_iter()
            .map(|s| doc(s, ElemKind::U32))
            .collect();
        Box::leak(Box::new(ExtensionDef {
            name,
            about: "",
            sections: Box::leak(docs.into_boxed_slice()),
            load: load_test,
        }))
    }

    fn rejected(reg: &mut SectionRegistry, def: &'static ExtensionDef, rule: &str) {
        let d = reg.register(def).unwrap_err();
        assert_eq!(d.code().as_str(), "DB0301", "{}", def.name);
        assert!(d.message.contains(rule), "{} not in {}", rule, d.message);
    }

    #[test]
    fn register_rejects_bad_defs() {
        let mut r = SectionRegistry::core();
        for name in ["Test", "1x", "a..b", "", "a.", ".a", "a-b", "a b", "a.B"] {
            rejected(&mut r, leak(name, vec!["x.a"]), "lower-case segments");
        }
        let prefixes = core_prefixes();
        assert!(prefixes.contains("insts") && prefixes.contains("dp_regions"));
        for p in prefixes {
            let sec: &'static str = Box::leak(format!("{p}.zzz").into_boxed_str());
            rejected(&mut r, leak(p, vec![sec]), "core table prefix");
        }
        rejected(&mut r, leak("t", vec!["u.a"]), "does not start with t.");
        rejected(&mut r, leak("t", vec!["t.b", "t.a"]), "sorted and unique");
        rejected(&mut r, leak("t", vec!["t.a", "t.a"]), "sorted and unique");
        rejected(&mut r, leak("t", vec![]), "no sections");
        for bad in ["t.", "t..x", "t.A B"] {
            rejected(&mut r, leak("t", vec![bad]), "lower-case segments");
        }
        rejected(
            &mut r,
            leak("t", vec!["t.a.offsets", "t.b.bytes"]),
            "same prefix",
        );
        rejected(&mut r, leak("t", vec!["t.a.offsets"]), "same prefix");
        rejected(&mut r, leak("t", vec!["t.a.bytes"]), "same prefix");
        // The core section check comes before the name check, so it names the section.
        rejected(
            &mut r,
            leak("insts", vec!["insts.name"]),
            "is a core section",
        );
        assert!(r.extensions().is_empty());

        r.register(&GOLDEN).unwrap();
        rejected(
            &mut r,
            leak("test", vec!["test.golden.a"]),
            "belongs to extension test.golden",
        );
        rejected(&mut r, &GOLDEN, "already registered");
        r.register(&TEST).unwrap();
        let names: Vec<&str> = r.extensions().iter().map(|d| d.name).collect();
        assert_eq!(names, ["test", "test.golden"]);
        assert_eq!(
            r.owner("test.golden.tag").map(|d| d.name),
            Some("test.golden")
        );
        assert_eq!(r.owner("test.tag").map(|d| d.name), Some("test"));
        assert!(r.owner("test.zzz").is_none());
    }

    #[test]
    fn accountable_extension_charges_owned_capacity() {
        #[derive(Debug)]
        struct Accounted(Vec<u8>);
        impl Extension for Accounted {
            fn def(&self) -> &'static ExtensionDef {
                &TEST
            }
            fn sections(&self) -> Result<Vec<RawSection<'_>>, CheckpointError> {
                unreachable!()
            }
            fn content_eq(&self, _: &dyn Extension) -> bool {
                false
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
            fn account_retained(
                &self,
                a: &mut crate::accounting::Accounting,
            ) -> Result<(), crate::accounting::AccountingError> {
                a.vec(&self.0)
            }
        }
        let mut design = crate::Design::new();
        let before = design.retained_size(10_000).unwrap().core;
        let bytes = Vec::with_capacity(1000);
        design
            .extensions
            .insert(TEST.name, Arc::new(Accounted(bytes)));
        let after = design.retained_size(10_000).unwrap().core;
        assert!(after >= before + 1000 + std::mem::size_of::<Accounted>());
        assert_eq!(after, design.clone().retained_size(10_000).unwrap().core);
    }

    #[test]
    fn interior_mutable_extension_cannot_use_a_cached_certificate() {
        #[derive(Debug)]
        struct Mutable(std::sync::Mutex<Vec<u8>>);
        impl Extension for Mutable {
            fn def(&self) -> &'static ExtensionDef {
                &TEST
            }
            fn sections(&self) -> Result<Vec<RawSection<'_>>, CheckpointError> {
                unreachable!()
            }
            fn content_eq(&self, _: &dyn Extension) -> bool {
                false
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
            fn account_retained(
                &self,
                a: &mut crate::accounting::Accounting,
            ) -> Result<(), crate::accounting::AccountingError> {
                a.vec(&self.0.lock().unwrap())
            }
        }
        let value = Arc::new(Mutable(std::sync::Mutex::new(Vec::new())));
        let mut db = crate::Db::new();
        db.configure_view_accounting(10_000);
        let mut t = db.begin();
        t.set_extension(value.clone()).unwrap();
        let _ = t.commit("mutable");
        assert_eq!(
            db.view_bound(),
            Err(crate::accounting::AccountingError::UnavailableExtension(
                "test"
            ))
        );
        value.0.lock().unwrap().reserve(4096);
        assert_eq!(
            db.view_bound(),
            Err(crate::accounting::AccountingError::UnavailableExtension(
                "test"
            ))
        );
    }

    #[test]
    fn unsupported_extension_names_itself_in_accounting_error() {
        let mut db = db_with(&[value(&TEST, 1)]);
        db.configure_view_accounting(100_000);
        assert_eq!(
            db.view_bound(),
            Err(crate::accounting::AccountingError::UnavailableExtension(
                "test"
            ))
        );
        let error = db.snapshot().design.retained_size(10_000).unwrap_err();
        assert_eq!(
            error,
            crate::accounting::AccountingError::UnavailableExtension("test")
        );
        let mut txn = db.begin();
        txn.remove_extension(&TEST);
        let _ = txn.commit("remove");
        assert!(db.view_bound().is_ok());
        db.undo().unwrap();
        assert_eq!(
            db.view_bound(),
            Err(crate::accounting::AccountingError::UnavailableExtension(
                "test"
            ))
        );
        db.redo().unwrap();
        assert!(db.view_bound().is_ok());
    }

    #[test]
    fn extension_round_trips() {
        let v = value(&TEST, 70_000);
        let db = db_with(&[Arc::clone(&v)]);
        let dir = tempfile::tempdir().unwrap();
        let w = write_to(&db, &dir.path().join("a"));
        let (loaded, _) = read_owned(&w.file, &reg()).unwrap();
        assert!(same(&loaded, &TEST, &v));
        assert!(db.snapshot().design.content_eq(&loaded.snapshot().design));
        let got = loaded.snapshot().design;
        assert_eq!(got.ext::<TestExt>(&TEST).unwrap().a.len(), 70_000);
        assert!(got.ext::<TestExt>(&GOLDEN).is_none());

        let w2 = write_to(&loaded, &dir.path().join("b"));
        assert_eq!(w.manifest_hash, w2.manifest_hash);
        assert_eq!(
            std::fs::read(dir.path().join("a")).unwrap(),
            std::fs::read(dir.path().join("b")).unwrap()
        );
        let r = Reader::open_owned(&w.file).unwrap();
        let names: Vec<&str> = r
            .manifest()
            .sections
            .iter()
            .map(|s| s.name.as_str())
            .collect();
        assert!(names.is_sorted());
        for s in TEST.sections {
            assert!(names.contains(&s.name), "{}", s.name);
        }
        let a = r.manifest().sections.iter().find(|s| s.name == "test.a");
        assert_eq!(a.map(|s| s.chunks.len()), Some(2));
    }

    #[test]
    fn absent_extension_reads_as_none() {
        let dir = tempfile::tempdir().unwrap();
        let w = write_to(&Db::new(), &dir.path().join("a"));
        let (db, _) = read_owned(&w.file, &reg()).unwrap();
        assert!(db.snapshot().design.extensions.is_empty());
    }

    #[test]
    fn unregistered_extension_section_is_db0108() {
        let dir = tempfile::tempdir().unwrap();
        let w = write_to(&db_with(&[value(&TEST, 3)]), &dir.path().join("a"));
        let e = read_owned(&w.file, &SectionRegistry::core()).unwrap_err();
        assert_eq!(
            e,
            CheckpointError::UnknownSection {
                section: "test.a".into()
            }
        );
        assert_eq!(Diagnostic::from(e).code().as_str(), "DB0108");
    }

    /// Writes the core sections of an empty design and `extra`, sorted.
    fn craft(path: &Path, extra: Vec<RawSection<'_>>) -> crate::checkpoint::Written {
        let d = crate::design::Design::new();
        let names = Column::new();
        let mut secs = design_sections(&d, &names).unwrap();
        secs.extend(extra);
        secs.sort_by(|a, b| a.name.cmp(b.name));
        write_sections(
            &secs,
            CheckpointHash::root(b"craft"),
            "t",
            FactSet::new(),
            HighWater::default(),
            path,
        )
        .unwrap()
    }

    #[test]
    fn incomplete_extension_is_malformed() {
        let v = value(&TEST, 3);
        let only_a = RawSection::pod("test.a", ElemKind::U32, &v.a);
        let dir = tempfile::tempdir().unwrap();
        let w = craft(&dir.path().join("a"), vec![only_a]);
        let e = read_owned(&w.file, &reg()).unwrap_err();
        let d = Diagnostic::from(e);
        assert_eq!(d.code().as_str(), "DB0106");
        assert!(d.message.contains("test.strings.bytes"), "{}", d.message);
    }

    #[test]
    fn extension_wrong_kind_is_malformed() {
        let v = value(&TEST, 3);
        let wide: Column<u64> = [0u64, 1, 2].iter().fold(Column::new(), |mut c, x| {
            c.push(*x);
            c
        });
        let mut secs: Vec<_> = v
            .sections()
            .unwrap()
            .into_iter()
            .filter(|s| s.name != "test.a")
            .collect();
        secs.push(RawSection::pod("test.a", ElemKind::U64, &wide));
        let dir = tempfile::tempdir().unwrap();
        let w = craft(&dir.path().join("a"), secs);
        let d = Diagnostic::from(read_owned(&w.file, &reg()).unwrap_err());
        assert_eq!(d.code().as_str(), "DB0106");
        assert!(d.message.contains("test.a"), "{}", d.message);
        assert!(d.message.contains("wrong kind"), "{}", d.message);
    }

    #[test]
    fn extension_chunk_corruption_detected() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a");
        let w = write_to(&db_with(&[value(&TEST, 70_000)]), &path);
        let at = {
            let r = Reader::open_owned(&w.file).unwrap();
            let s = r
                .manifest()
                .sections
                .iter()
                .find(|s| s.name == "test.a")
                .unwrap();
            usize::try_from(s.offset).unwrap() + CHUNK_ROWS as usize * 4 + 1
        };
        let mut bytes = std::fs::read(&path).unwrap();
        bytes[at] ^= 0xff;
        std::fs::write(&path, bytes).unwrap();
        let scratch = tempfile::tempdir().unwrap();
        assert_eq!(
            read(&path, scratch.path(), &reg()).err(),
            Some(CheckpointError::Corrupt {
                section: "test.a".into(),
                chunk: 1
            })
        );
    }

    #[test]
    fn extension_region_out_of_range_is_malformed() {
        let mut val = (*value(&TEST, 2)).clone();
        val.tag.set(1, Some(DpRegionId::new(9)));
        let mut db = Db::new();
        let mut txn = db.begin();
        txn.add_dp_region("only");
        txn.set_extension(Arc::new(val)).unwrap();
        let _ = txn.commit("x");
        let dir = tempfile::tempdir().unwrap();
        let written = write_to(&db, &dir.path().join("a"));
        let diag = Diagnostic::from(read_owned(&written.file, &reg()).unwrap_err());
        assert_eq!(diag.code().as_str(), "DB0106");
        assert!(diag.message.contains("not allowed"), "{}", diag.message);
        // A tag below the row count loads, even when the region is dead.
        let mut val = (*value(&TEST, 2)).clone();
        val.tag.set(1, Some(DpRegionId::new(0)));
        let mut db = Db::new();
        let mut txn = db.begin();
        let region = txn.add_dp_region("only");
        txn.dissolve_dp_region(region).unwrap();
        txn.set_extension(Arc::new(val.clone())).unwrap();
        let _ = txn.commit("x");
        let written = write_to(&db, &dir.path().join("b"));
        let (loaded, _) = read_owned(&written.file, &reg()).unwrap();
        assert!(same(&loaded, &TEST, &val));
    }

    #[test]
    fn extension_undo_redo() {
        let (v1, v2) = (value(&TEST, 2), value(&TEST, 5));
        let mut db = Db::new();
        let mut t = db.begin();
        t.set_extension(v1.clone()).unwrap();
        let c = t.commit("v1");
        assert_eq!(c.dirty.extensions, ["test"]);
        let mut t = db.begin();
        t.set_extension(v2.clone()).unwrap();
        let c = t.commit("v2");
        assert_eq!(c.dirty.extensions, ["test"]);
        assert!(same(&db, &TEST, &v2));
        let c = db.undo().unwrap();
        assert_eq!(c.dirty.extensions, ["test"]);
        assert!(same(&db, &TEST, &v1));
        let c = db.redo().unwrap();
        assert_eq!(c.dirty.extensions, ["test"]);
        assert!(same(&db, &TEST, &v2));

        let mut t = db.begin();
        t.remove_extension(&TEST);
        t.remove_extension(&TEST);
        let c = t.commit("rm");
        assert_eq!(c.dirty.extensions, ["test"]);
        assert!(db.snapshot().design.extensions.is_empty());
        db.undo().unwrap();
        assert!(same(&db, &TEST, &v2));
    }

    #[test]
    fn extension_edit_shares_chunks() {
        let old = value(&TEST, 70_000);
        let mut db = db_with(&[Arc::clone(&old)]);
        let mut new = (*old).clone();
        new.a.set(69_999, 7);
        let mut t = db.begin();
        t.set_extension(Arc::new(new)).unwrap();
        let _ = t.commit("edit");
        let now = ext_of(&db, &TEST);
        let now = now.downcast_ref::<TestExt>().unwrap();
        assert!(now.a.shares_chunk_with(&old.a, 0));
        assert!(!now.a.shares_chunk_with(&old.a, 1));
        assert_eq!(*now.a.get(69_999), 7);
    }

    #[test]
    fn compaction_keeps_extensions() {
        let v = value(&TEST, 4);
        let mut db = Db::new();
        let mut t = db.begin();
        let top = t.add_module("top");
        let u0 = t.add_inst("u0", top, MasterRef::Module(top)).unwrap();
        t.add_inst("u1", top, MasterRef::Module(top)).unwrap();
        t.add_dp_region("r0");
        t.add_dp_region("r1");
        t.set_extension(v.clone()).unwrap();
        let _ = t.commit("x");
        let mut t = db.begin();
        t.delete_inst(u0).unwrap();
        let _ = t.commit("del");
        let hw = db.high_water();
        db.compact().unwrap();
        assert!(same(&db, &TEST, &v));
        assert_eq!(db.high_water().dp_regions, hw.dp_regions);
        assert_eq!(db.high_water().dp_regions, 2);
        assert_eq!(db.high_water().insts, 1);
    }

    #[test]
    fn dissolve_retags_extensions() {
        let mut db = Db::new();
        let mut txn = db.begin();
        let top = txn.add_module("top");
        let u0 = txn.add_inst("u0", top, MasterRef::Module(top)).unwrap();
        let r0 = txn.add_dp_region("r");
        let r1 = txn.add_dp_region("s");
        txn.set_inst_dp_region(u0, Some(r0)).unwrap();
        let tagged = |def| {
            let mut val = (*value(def, 3)).clone();
            val.tag.set(0, Some(r0));
            val.tag.set(2, Some(r0));
            Arc::new(val)
        };
        let all = [tagged(&TEST), tagged(&TEST2), tagged(&GOLDEN)];
        let defs = [&TEST, &TEST2, &GOLDEN];
        for v in &all {
            txn.set_extension(Arc::clone(v) as Arc<dyn Extension>)
                .unwrap();
        }
        let _ = txn.commit("tags");
        let tags = |db: &Db, def: &ExtensionDef| -> Vec<Option<DpRegionId>> {
            let ext = ext_of(db, def);
            ext.downcast_ref::<TestExt>()
                .unwrap()
                .tag
                .iter()
                .copied()
                .collect()
        };
        let inst_tag = |db: &Db| db.snapshot().design.insts.dp_region_of(u0);
        let all_same = |db: &Db| defs.iter().zip(&all).all(|(d, v)| same(db, d, v));
        let (r0t, r1t) = (
            |t| if t { Some(r0) } else { None },
            |t| if t { Some(r1) } else { None },
        );
        let pattern = |f: &dyn Fn(bool) -> Option<DpRegionId>| vec![f(true), None, f(true)];
        let before = |db: &Db| {
            assert_eq!(inst_tag(db), Some(r0));
            assert!(all_same(db));
        };

        // The note names the netlist first, then the extensions that changed in name order.
        // The frozen copy keeps its tags and is not named.
        let mut txn = db.begin();
        let note = txn.dissolve_dp_region(r0).unwrap();
        let chg = txn.commit("dissolve");
        assert!(
            note.message
                .ends_with("dissolved in the netlist, test and test2"),
            "{}",
            note.message
        );
        assert_eq!(chg.dirty.extensions, ["test", "test2"]);
        assert_eq!(inst_tag(&db), None);
        assert_eq!(tags(&db, &TEST), vec![None; 3]);
        assert_eq!(tags(&db, &TEST2), vec![None; 3]);
        assert_eq!(tags(&db, &GOLDEN), pattern(&r0t));
        let dissolved: Vec<_> = defs.iter().map(|d| ext_of(&db, d)).collect();
        db.undo().unwrap();
        before(&db);
        db.redo().unwrap();
        assert_eq!(inst_tag(&db), None);
        for (d, want) in defs.iter().zip(&dissolved) {
            assert!(ext_of(&db, d).content_eq(&**want));
        }
        db.undo().unwrap();

        let mut txn = db.begin();
        let note = txn.merge_dp_regions(r1, r0).unwrap();
        let _ = txn.commit("merge");
        assert!(
            note.message.ends_with("in the netlist, test and test2"),
            "{}",
            note.message
        );
        assert_eq!(inst_tag(&db), Some(r1));
        assert_eq!(tags(&db, &TEST), pattern(&r1t));
        assert_eq!(tags(&db, &TEST2), pattern(&r1t));
        assert_eq!(tags(&db, &GOLDEN), pattern(&r0t));
        let merged: Vec<_> = defs.iter().map(|d| ext_of(&db, d)).collect();
        db.undo().unwrap();
        before(&db);
        db.redo().unwrap();
        assert_eq!(inst_tag(&db), Some(r1));
        for (d, want) in defs.iter().zip(&merged) {
            assert!(ext_of(&db, d).content_eq(&**want));
        }
        db.undo().unwrap();
        before(&db);

        // Nothing to retag: the note names only the netlist.
        let mut txn = db.begin();
        let u = txn.add_dp_region("unused");
        let note = txn.dissolve_dp_region(u).unwrap();
        assert!(
            note.message.ends_with("dissolved in the netlist"),
            "{}",
            note.message
        );
    }

    #[test]
    fn region_tags_round_trip() {
        let mut db = Db::new();
        let mut txn = db.begin();
        let r0 = txn.add_dp_region("a");
        let r1 = txn.add_dp_region("b");
        let mut val = (*value(&TEST, 3)).clone();
        val.tag.set(0, Some(r1));
        val.tag.set(2, Some(r0));
        let val = Arc::new(val);
        txn.set_extension(val.clone()).unwrap();
        let _ = txn.commit("x");
        let dir = tempfile::tempdir().unwrap();
        let written = write_to(&db, &dir.path().join("a"));
        let (loaded, _) = read_owned(&written.file, &reg()).unwrap();
        assert!(same(&loaded, &TEST, &val));
        let r = Reader::open_owned(&written.file).unwrap();
        assert_eq!(ExtReader::new(&r, &TEST, 2).dp_region_count(), 2);
    }

    #[test]
    fn reader_refuses_sections_outside_the_def() {
        let dir = tempfile::tempdir().unwrap();
        let written = write_to(&db_with(&[value(&TEST, 3)]), &dir.path().join("a"));
        let r = Reader::open_owned(&written.file).unwrap();
        let er = ExtReader::new(&r, &TEST, 0);
        let errs = [
            er.column("insts.x", Some::<u32>).err(),
            er.column("test.golden.a", Some::<u32>).err(),
            er.strings("names.offsets", "names.bytes").err(),
            er.dp_region_tags("insts.dp_region").err(),
        ];
        for e in errs {
            match e {
                Some(CheckpointError::Malformed { what }) => {
                    assert!(
                        what.contains("is not a section of extension test"),
                        "{what}"
                    );
                }
                other => panic!("{other:?}"),
            }
        }
        // A section of the definition reads.
        assert!(er.column("test.a", Some::<u32>).is_ok());
    }

    /// An extension that counts the commits its hook saw and names an instance row, so a
    /// compaction renumbers it.
    #[derive(Debug, Clone, PartialEq)]
    struct Hooked {
        seen: u32,
        inst: u32,
    }

    impl Extension for Hooked {
        fn def(&self) -> &'static ExtensionDef {
            &TEST
        }
        fn sections(&self) -> Result<Vec<RawSection<'_>>, CheckpointError> {
            Ok(Vec::new())
        }
        fn content_eq(&self, o: &dyn Extension) -> bool {
            o.downcast_ref::<Hooked>().is_some_and(|o| o == self)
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
        fn wants_absorb(&self) -> bool {
            true
        }
        fn absorb(&self, cx: &CommitCx<'_>) -> Absorbed {
            let n = cx.ops.map_or(u32::MAX, |o| u32::try_from(o.len()).unwrap());
            let note = Diagnostic::new(crate::error::DB0033, format!("saw {n} ops"));
            Absorbed::Replace(
                Arc::new(Hooked {
                    seen: self.seen + 1,
                    inst: self.inst,
                }),
                vec![note],
            )
        }
        fn remap(&self, map: &crate::compact::Remap) -> Option<Arc<dyn Extension>> {
            let inst = map.insts.get(self.inst as usize).copied().flatten()?.raw();
            Some(Arc::new(Hooked {
                seen: self.seen,
                inst,
            }))
        }
    }

    fn hooked(db: &Db) -> Hooked {
        ext_of(db, &TEST).downcast_ref::<Hooked>().unwrap().clone()
    }

    #[test]
    fn commit_runs_the_hook_of_every_value_it_did_not_set_and_returns_its_notes() {
        let mut db = Db::new();
        let mut t = db.begin();
        let top = t.add_module("top");
        let u0 = t.add_inst("u0", top, MasterRef::Module(top)).unwrap();
        let u1 = t.add_inst("u1", top, MasterRef::Module(top)).unwrap();
        t.set_extension(Arc::new(Hooked {
            seen: 0,
            inst: u1.raw(),
        }))
        .unwrap();
        // The transaction that sets the value does not run its hook.
        let ch = t.commit("set");
        assert_eq!(ch.notes.len(), 0);
        assert_eq!(hooked(&db).seen, 0);
        let mut t = db.begin();
        t.delete_inst(u0).unwrap();
        let ch = t.commit("del");
        assert_eq!(hooked(&db).seen, 1);
        assert_eq!(ch.notes.len(), 1);
        assert_eq!(ch.notes[0].message, "saw 1 ops");
        // The replacement is an operation of the group: undo gives the value before.
        assert!(ch.dirty.extensions.contains(&"test"));
        db.undo().unwrap();
        assert_eq!(hooked(&db).seen, 0);
        db.redo().unwrap();
        assert_eq!(hooked(&db).seen, 1);
        // A bulk transaction hands no operations.
        let mut t = db.begin();
        t.bulk();
        t.add_module("m");
        let ch = t.commit("bulk");
        assert_eq!(ch.notes[0].message, format!("saw {} ops", u32::MAX));
        // A transaction with no operations runs no hook.
        let t = db.begin();
        let ch = t.commit("empty");
        assert_eq!(ch.notes.len(), 0);
        assert_eq!(hooked(&db).seen, 2);
        // Compaction renumbers the row the value names.
        db.compact().unwrap();
        assert_eq!(hooked(&db).inst, 0);
        assert_eq!(db.snapshot().design.insts.len(), 1);
    }
}
