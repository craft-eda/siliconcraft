//! The power intent record: the extension `power_intent` of a design.
//!
//! The record holds the [`Intent`] that `sc_upf::resolve` made of the UPF files of the design:
//! domains, supplies, states, switches and the strategies as candidates, with rooted names. It
//! names objects by path, not by row, so a compaction does not change it. The transaction hook
//! (`hook.rs`) keeps the names valid through the `uniquify` stage of `synthesize` and `design.flatten`.

use std::sync::Arc;

use craft_core::id::DpRegionId;
use craft_db::checkpoint::{CheckpointError, ElemKind, RawSection, SectionDoc};
use craft_db::{Column, Design, ExtReader, Extension, ExtensionDef};
use sc_upf::Intent;

/// The format byte of the section `power_intent.record`. A change of the layout of an existing
/// field bumps it.
pub const FORMAT: u8 = 1;

/// The extension definition of the power intent record.
pub static POWER_INTENT: ExtensionDef = ExtensionDef {
    name: "power_intent",
    about: "The power intent of the design: the resolved UPF with its domains, supplies, power states, switches and the strategies as candidates.",
    sections: &[SectionDoc {
        name: "power_intent.record",
        kind: ElemKind::U8,
        doc: "A format byte (1), then the canonical postcard encoding of the resolved intent: the top module, the files read, the power domains with their element roots, supply set handles and strategies, the supply ports, nets and sets, the connections as candidates with their class, the power states with their expressions as trees, the switches, the strategies of isolation, level shifting, repeaters and retention as candidates, the cell mappings and definitions, and the attributes of instances, models and ports with their rank. Names are paths from the top of the design as text. The reader checks the format byte, that nothing follows the value, that every name is a path, and that encoding the decoded value gives the same bytes.",
    }],
    load,
};

/// The power intent of a design.
#[derive(Clone, Debug, PartialEq)]
pub struct PowerIntent {
    /// The resolved intent.
    pub intent: Intent,
}

impl PowerIntent {
    /// The record of `design`, if it has one.
    #[must_use]
    pub fn of(design: &Design) -> Option<&PowerIntent> {
        design.ext::<PowerIntent>(&POWER_INTENT)
    }

    /// The bytes of the section: the format byte and the postcard encoding.
    ///
    /// # Errors
    /// The text of the encoding error.
    pub fn to_bytes(&self) -> Result<Vec<u8>, String> {
        let mut out = vec![FORMAT];
        let body = postcard::to_stdvec(&self.intent).map_err(|e| e.to_string())?;
        out.extend_from_slice(&body);
        Ok(out)
    }

    /// The record of the bytes of a section.
    ///
    /// # Errors
    /// What is wrong, in words: the format byte, bytes that do not decode, bytes after the
    /// value, or a value whose encoding is not the same bytes.
    pub fn from_bytes(bytes: &[u8]) -> Result<PowerIntent, String> {
        let (first, body) = bytes.split_first().ok_or("the section is empty")?;
        if *first != FORMAT {
            return Err(format!(
                "format byte {first}, this build reads format {FORMAT}"
            ));
        }
        let (intent, rest): (Intent, &[u8]) =
            postcard::take_from_bytes(body).map_err(|e| format!("does not decode: {e}"))?;
        if !rest.is_empty() {
            return Err(format!("{} bytes follow the record", rest.len()));
        }
        let rec = PowerIntent { intent };
        if rec.to_bytes()? != bytes {
            return Err("the encoding of the record is not canonical".to_owned());
        }
        Ok(rec)
    }
}

fn load(r: &ExtReader<'_>) -> Result<Arc<dyn Extension>, CheckpointError> {
    let col = r.column("power_intent.record", Some::<u8>)?;
    let bytes: Vec<u8> = col.iter().copied().collect();
    let rec =
        PowerIntent::from_bytes(&bytes).map_err(|e| r.malformed("power_intent.record", &e))?;
    Ok(Arc::new(rec))
}

impl Extension for PowerIntent {
    fn def(&self) -> &'static ExtensionDef {
        &POWER_INTENT
    }

    fn sections(&self) -> Result<Vec<RawSection<'_>>, CheckpointError> {
        let bytes = self.to_bytes().map_err(|e| CheckpointError::Malformed {
            what: format!("the power intent record does not encode: {e}"),
        })?;
        let mut col: Column<u8> = Column::new();
        for b in bytes {
            col.push(b);
        }
        Ok(vec![RawSection {
            stored: None,
            name: "power_intent.record",
            kind: ElemKind::U8,
            rows: u64::from(col.len()),
            chunk: Box::new(move |i| col.chunk(i).to_vec()),
        }])
    }

    fn content_eq(&self, other: &dyn Extension) -> bool {
        other
            .downcast_ref::<PowerIntent>()
            .is_some_and(|o| self == o)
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

    fn absorb(&self, cx: &craft_db::CommitCx<'_>) -> craft_db::Absorbed {
        crate::hook::absorb(self, cx)
    }
}
