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
    sections: &[
        SectionDoc {
            name: "tops.applied",
            kind: ElemKind::U32,
            doc: "The Word IR module of each keep boundary that `synth.lower` applied; the later passes and `synth.check` read this set, not the markers; strictly ascending.",
        },
        SectionDoc {
            name: "tops.kept",
            kind: ElemKind::U32,
            doc: "The Word IR module of each module that `synth.keep_boundary` marked for synthesis only (`db = false`); strictly ascending.",
        },
        SectionDoc {
            name: "tops.module",
            kind: ElemKind::U32,
            doc: "The Word IR module of each top; strictly ascending.",
        },
    ],
    load,
};

/// The top modules of the elaboration (see the module documentation).
#[derive(Clone, Debug, Default)]
pub struct Tops {
    module: Column<u32>,
    kept: Column<u32>,
    applied: Column<u32>,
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

    /// `self` with the modules `kept` (Word IR module IDs, any order) marked as keep boundaries
    /// for synthesis only.
    #[must_use]
    pub fn with_kept(&self, kept: &[u32]) -> Tops {
        let mut sorted = kept.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        let mut s = self.clone();
        s.kept = Column::default();
        for m in sorted {
            s.kept.push(m);
        }
        s
    }

    /// `self` with the keep boundaries that `synth.lower` applied (Word IR module IDs).
    #[must_use]
    pub fn with_applied(&self, applied: &[u32]) -> Tops {
        let mut sorted = applied.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        let mut s = self.clone();
        s.applied = Column::default();
        for m in sorted {
            s.applied.push(m);
        }
        s
    }

    /// The Word IR modules of the keep boundaries `synth.lower` applied, ascending.
    #[must_use]
    pub fn applied(&self) -> Vec<u32> {
        self.applied.iter().copied().collect()
    }

    /// The Word IR modules marked for synthesis only, ascending.
    #[must_use]
    pub fn kept(&self) -> Vec<u32> {
        self.kept.iter().copied().collect()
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
        applied: r.column("tops.applied", Some::<u32>)?,
        kept: r.column("tops.kept", Some::<u32>)?,
    };
    if (1..s.module.len()).any(|k| s.module.get(k - 1) >= s.module.get(k)) {
        return Err(r.malformed("tops.module", "the modules do not ascend strictly"));
    }
    if (1..s.applied.len()).any(|k| s.applied.get(k - 1) >= s.applied.get(k)) {
        return Err(r.malformed("tops.applied", "the modules do not ascend strictly"));
    }
    if (1..s.kept.len()).any(|k| s.kept.get(k - 1) >= s.kept.get(k)) {
        return Err(r.malformed("tops.kept", "the modules do not ascend strictly"));
    }
    Ok(Arc::new(s))
}

impl Extension for Tops {
    fn def(&self) -> &'static ExtensionDef {
        &TOPS
    }

    fn sections(&self) -> Result<Vec<RawSection<'_>>, CheckpointError> {
        Ok(vec![
            RawSection::pod("tops.applied", ElemKind::U32, &self.applied),
            RawSection::pod("tops.kept", ElemKind::U32, &self.kept),
            RawSection::pod("tops.module", ElemKind::U32, &self.module),
        ])
    }

    fn content_eq(&self, other: &dyn Extension) -> bool {
        other.downcast_ref::<Tops>().is_some_and(|o| {
            self.module.len() == o.module.len()
                && self.module.iter().eq(o.module.iter())
                && self.applied.len() == o.applied.len()
                && self.applied.iter().eq(o.applied.iter())
                && self.kept.len() == o.kept.len()
                && self.kept.iter().eq(o.kept.iter())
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

/// The modules of `bit` that are keep boundaries: a module whose definition carries a
/// `design.keep` marker (any kind), and a module that `synth.keep_boundary` marked for
/// synthesis only (`Tops::kept`, Word IR module IDs named through the Word IR of the design).
/// Nothing is marked unless the user asked for it. Sorted by module ID.
#[must_use]
pub fn kept_in(bit: &sc_bit::BitIr, design: &sc_db::Design) -> Vec<sc_bit::BModuleId> {
    let hier = design.ext::<sc_db::HierRecord>(&sc_db::HIER);
    let word = design.ext::<sc_word::WordIr>(&sc_word::WORD);
    let marked: std::collections::BTreeSet<&str> = match (design.ext::<Tops>(&TOPS), word) {
        (Some(t), Some(w)) => {
            let kept = t.kept();
            w.modules()
                .into_iter()
                .filter(|m| kept.contains(&m.raw()))
                .map(|m| w.module_name(m))
                .collect()
        }
        _ => std::collections::BTreeSet::new(),
    };
    bit.modules()
        .into_iter()
        .filter(|&m| {
            let n = bit.module_name(m);
            marked.contains(n) || hier.is_some_and(|h| h.keep_of(n).is_some())
        })
        .collect()
}

/// The modules of `bit` that are the keep boundaries `synth.lower` applied: the Word IR modules
/// of `tops.applied`, found by name in `word`. A later `design.keep` or `synth.keep_boundary`
/// is not in it until `synth.lower` runs again. Without a record there are none.
#[must_use]
pub fn applied_in(
    bit: &sc_bit::BitIr,
    word: &sc_word::WordIr,
    tops: Option<&Tops>,
) -> Vec<sc_bit::BModuleId> {
    let Some(tops) = tops else {
        return Vec::new();
    };
    let wanted = tops.applied();
    let names: std::collections::BTreeSet<&str> = word
        .modules()
        .into_iter()
        .filter(|m| wanted.contains(&m.raw()))
        .map(|m| word.module_name(m))
        .collect();
    bit.modules()
        .into_iter()
        .filter(|&m| names.contains(bit.module_name(m)))
        .collect()
}

/// The Word IR module IDs of the Bit IR modules `kept`, found by name.
#[must_use]
pub fn word_ids_of(
    bit: &sc_bit::BitIr,
    word: &sc_word::WordIr,
    kept: &[sc_bit::BModuleId],
) -> Vec<u32> {
    let names: std::collections::BTreeSet<&str> =
        kept.iter().map(|&m| bit.module_name(m)).collect();
    word.modules()
        .into_iter()
        .filter(|&m| names.contains(word.module_name(m)))
        .map(sc_word::WModuleId::raw)
        .collect()
}
