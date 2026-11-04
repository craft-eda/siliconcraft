//! The top modules of the elaboration, stored in the design under the extension `tops`.
//!
//! `synth.elaborate` records the Word IR modules it was asked for. A top may also be
//! instantiated by another top; the Bit IR cannot tell it from a module that only others use,
//! so the passes that treat instantiated modules differently from tops read this record.

use std::sync::Arc;

use sc_core::id::DpRegionId;
use sc_db::checkpoint::{CheckpointError, ElemKind, RawSection, SectionDoc};
use sc_db::{Column, ExtReader, Extension, ExtensionDef};

/// The extension definition of [`Tops`].
pub static TOPS: ExtensionDef = ExtensionDef {
    name: "tops",
    about: "The top modules of the elaboration, as Word IR module IDs. A top that is also \
            instantiated keeps its own logic: constants of its instances are not propagated \
            into it.",
    sections: &[SectionDoc {
        name: "tops.module",
        kind: ElemKind::U32,
        doc: "The Word IR module of each top; strictly ascending.",
    }],
    load,
};

/// The top modules of the elaboration (see the module documentation).
#[derive(Clone, Debug, Default)]
pub struct Tops {
    module: Column<u32>,
}

impl Tops {
    /// The tops with Word IR module IDs `modules`, in any order.
    #[must_use]
    pub fn new(modules: &[u32]) -> Tops {
        let mut sorted = modules.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        let mut s = Tops::default();
        for m in sorted {
            s.module.push(m);
        }
        s
    }

    /// The Word IR module IDs, ascending.
    #[must_use]
    pub fn modules(&self) -> Vec<u32> {
        self.module.iter().copied().collect()
    }
}

fn load(r: &ExtReader<'_>) -> Result<Arc<dyn Extension>, CheckpointError> {
    let s = Tops {
        module: r.column("tops.module", Some::<u32>)?,
    };
    if (1..s.module.len()).any(|k| s.module.get(k - 1) >= s.module.get(k)) {
        return Err(r.malformed("tops.module", "the modules do not ascend strictly"));
    }
    Ok(Arc::new(s))
}

impl Extension for Tops {
    fn def(&self) -> &'static ExtensionDef {
        &TOPS
    }

    fn sections(&self) -> Result<Vec<RawSection<'_>>, CheckpointError> {
        Ok(vec![RawSection::pod(
            "tops.module",
            ElemKind::U32,
            &self.module,
        )])
    }

    fn content_eq(&self, other: &dyn Extension) -> bool {
        other.downcast_ref::<Tops>().is_some_and(|o| {
            self.module.len() == o.module.len() && self.module.iter().eq(o.module.iter())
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
