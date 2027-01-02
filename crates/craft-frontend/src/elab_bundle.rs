//! The request bundle of an elaboration, kept next to the frozen Word IR.
//!
//! The bytes are the exact `bundle.json` of the elaboration: the sources, the tops, the
//! parameter overrides and the slang options. A later check of the frozen Word IR against its
//! RTL runs the worker on these bytes, so it checks the RTL that the Word IR came from and not a
//! request rebuilt from other settings. For a design of VHDL alone they are all that the library
//! `downto` read, from which it gives the same Word IR again. The value is stored as the extension [`ELAB_BUNDLE`].

use std::sync::Arc;

use craft_core::id::DpRegionId;
use craft_db::checkpoint::{CheckpointError, ElemKind, RawSection, SectionDoc};
use craft_db::{Column, ExtReader, Extension, ExtensionDef};

const SECTIONS: &[SectionDoc] = &[SectionDoc {
    name: "slang.bundle.text",
    kind: ElemKind::U8,
    doc: "The bytes of the request bundle of the elaboration that made the frozen Word IR.",
}];

/// The recorded request bundle of the elaboration.
pub static ELAB_BUNDLE: ExtensionDef = ExtensionDef {
    name: "slang.bundle",
    about: "The request bundle of the elaboration that made the frozen Word IR.",
    sections: SECTIONS,
    load,
};

/// The bytes of one request bundle.
#[derive(Debug, Clone)]
pub struct ElabBundle {
    bytes: Column<u8>,
}

impl ElabBundle {
    /// A record of `bytes`.
    #[must_use]
    pub fn new(bytes: &[u8]) -> ElabBundle {
        let mut c = Column::new();
        for b in bytes {
            c.push(*b);
        }
        ElabBundle { bytes: c }
    }

    /// The recorded bytes.
    #[must_use]
    pub fn bytes(&self) -> Vec<u8> {
        self.bytes.iter().copied().collect()
    }
}

fn load(r: &ExtReader<'_>) -> Result<Arc<dyn Extension>, CheckpointError> {
    let bytes = r.column(SECTIONS[0].name, Some::<u8>)?;
    Ok(Arc::new(ElabBundle { bytes }))
}

impl Extension for ElabBundle {
    fn def(&self) -> &'static ExtensionDef {
        &ELAB_BUNDLE
    }

    fn sections(&self) -> Result<Vec<RawSection<'_>>, CheckpointError> {
        Ok(vec![RawSection::pod(
            SECTIONS[0].name,
            ElemKind::U8,
            &self.bytes,
        )])
    }

    fn content_eq(&self, other: &dyn Extension) -> bool {
        other
            .downcast_ref::<ElabBundle>()
            .is_some_and(|o| self.bytes() == o.bytes())
    }

    fn retag(&self, _from: DpRegionId, _to: Option<DpRegionId>) -> Option<Arc<dyn Extension>> {
        None
    }

    fn dp_region_modules(&self, _region: DpRegionId) -> Vec<u32> {
        Vec::new()
    }

    fn dp_region_tag_end(&self) -> u32 {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_round_trip_unchanged() {
        let b: Vec<u8> = (0..=255).chain(0..=255).collect();
        assert_eq!(ElabBundle::new(&b).bytes(), b);
        assert_eq!(ElabBundle::new(&[]).bytes(), Vec::<u8>::new());
    }

    #[test]
    fn content_eq_compares_bytes() {
        let a = ElabBundle::new(b"abc");
        assert!(a.content_eq(&ElabBundle::new(b"abc")));
        assert!(!a.content_eq(&ElabBundle::new(b"abd")));
    }
}
