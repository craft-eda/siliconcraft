//! The facts that synthesis knows about registers and that sign-off may use as candidates,
//! stored in the design: [`EquivRecord`] under the extension `equiv_record`.
//!
//! Every entry names registers of the golden side by their flat name (the path of the
//! occurrence and the register name of the module), already expanded over the occurrences of
//! the module that held them. `io.write_equiv_record` writes them as they are to the file
//! `equiv-record`. The record is untrusted: a
//! reader takes an entry as a guess, and the loader checks the shape only.

use std::sync::Arc;

use craft_core::id::DpRegionId;
use craft_db::checkpoint::{CheckpointError, ElemKind, RawSection, SectionDoc};
use craft_db::{Column, ExtReader, Extension, ExtensionDef};

const fn sd(name: &'static str, kind: ElemKind, doc: &'static str) -> SectionDoc {
    SectionDoc { name, kind, doc }
}

/// The extension definition of the register facts for sign-off.
pub static EQUIV_RECORD: ExtensionDef = ExtensionDef {
    name: "equiv_record",
    about: "The register facts that synthesis applied (a register that holds a constant, a \
            register equal to another or to its complement), by flat register name, as \
            candidates for sign-off.",
    sections: &[
        sd(
            "equiv_record.kind",
            ElemKind::U8,
            "The fact of each entry: 0 constant 0, 1 constant 1, 2 equal to the second register, 3 the complement of it.",
        ),
        sd(
            "equiv_record.strings.bytes",
            ElemKind::U8,
            "The text of the names: two entries for each row, the register and the second register (empty for a constant).",
        ),
        sd(
            "equiv_record.strings.offsets",
            ElemKind::U64,
            "The offsets of the entries of the string pool.",
        ),
    ],
    load: load_record,
};

/// What an entry says.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum RecordKind {
    /// The register is the constant 0.
    Zero,
    /// The register is the constant 1.
    One,
    /// The register equals the second register.
    Same,
    /// The register is the complement of the second register.
    Inverted,
}

impl RecordKind {
    fn code(self) -> u8 {
        match self {
            RecordKind::Zero => 0,
            RecordKind::One => 1,
            RecordKind::Same => 2,
            RecordKind::Inverted => 3,
        }
    }

    fn from_code(c: u8) -> Option<RecordKind> {
        match c {
            0 => Some(RecordKind::Zero),
            1 => Some(RecordKind::One),
            2 => Some(RecordKind::Same),
            3 => Some(RecordKind::Inverted),
            _ => None,
        }
    }
}

/// One entry: a fact about the register `a` (and `b` for a relation, else empty).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordRow {
    /// What it says.
    pub kind: RecordKind,
    /// The flat register name.
    pub a: String,
    /// The flat name of the other register for `Same` and `Inverted`, else empty.
    pub b: String,
}

/// The entries of every sweep, in order.
#[derive(Clone, Debug, Default)]
pub struct EquivRecord {
    kind: Column<u8>,
    text: Column<Arc<str>>,
}

impl EquivRecord {
    /// The number of entries.
    #[must_use]
    pub fn len(&self) -> u32 {
        self.kind.len()
    }

    /// Whether there is no entry.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.kind.len() == 0
    }

    /// This value with `rows` appended.
    #[must_use]
    pub fn appended(&self, rows: &[RecordRow]) -> EquivRecord {
        let mut out = self.clone();
        for r in rows {
            out.kind.push(r.kind.code());
            out.text.push(Arc::from(r.a.as_str()));
            out.text.push(Arc::from(r.b.as_str()));
        }
        out
    }

    /// The entries, in order.
    #[must_use]
    pub fn rows(&self) -> Vec<RecordRow> {
        (0..self.kind.len())
            .filter_map(|i| {
                // The loader and `appended` keep the codes valid; a bad one has no entry.
                Some(RecordRow {
                    kind: RecordKind::from_code(*self.kind.get(i))?,
                    a: self.text.get(2 * i).to_string(),
                    b: self.text.get(2 * i + 1).to_string(),
                })
            })
            .collect()
    }
}

fn load_record(r: &ExtReader<'_>) -> Result<Arc<dyn Extension>, CheckpointError> {
    let s = EquivRecord {
        kind: r.column("equiv_record.kind", |v: u8| (v <= 3).then_some(v))?,
        text: r.strings("equiv_record.strings.offsets", "equiv_record.strings.bytes")?,
    };
    if u64::from(s.text.len()) != 2 * u64::from(s.kind.len()) {
        return Err(r.malformed(
            "equiv_record.strings.offsets",
            "the text does not have two entries for each row",
        ));
    }
    for i in 0..s.kind.len() {
        let rel = *s.kind.get(i) >= 2;
        if s.text.get(2 * i + 1).is_empty() == rel {
            return Err(r.malformed(
                "equiv_record.kind",
                "a second register is present exactly for an equal or complement row",
            ));
        }
    }
    Ok(Arc::new(s))
}

impl Extension for EquivRecord {
    fn def(&self) -> &'static ExtensionDef {
        &EQUIV_RECORD
    }

    fn sections(&self) -> Result<Vec<RawSection<'_>>, CheckpointError> {
        let (offsets, bytes) = RawSection::strings(
            "equiv_record.strings.offsets",
            "equiv_record.strings.bytes",
            &self.text,
        )?;
        Ok(vec![
            RawSection::pod("equiv_record.kind", ElemKind::U8, &self.kind),
            bytes,
            offsets,
        ])
    }

    fn content_eq(&self, other: &dyn Extension) -> bool {
        other.downcast_ref::<EquivRecord>().is_some_and(|o| {
            self.kind.iter().eq(o.kind.iter()) && self.text.iter().eq(o.text.iter())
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
