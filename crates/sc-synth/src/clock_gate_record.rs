//! What the stage `clock_gating` made of each register bit, stored in the design under the
//! extension `clock_gating`: the bits of each class of each module, as [`GateReport`] counts them.
//!
//! `synth.report_clock_gating` reads it for the reason a register bit has no gate, which the
//! netlist after `map` no longer shows. The record is the output of the last run of the stage
//! (with the knob off it has no row); later edits of the design do not update it.

use std::sync::Arc;

use craft_core::id::DpRegionId;
use craft_db::checkpoint::{CheckpointError, ElemKind, RawSection, SectionDoc};
use craft_db::{Column, ExtReader, Extension, ExtensionDef};

use crate::clock_gating::{GateClass, GateReport};

/// The extension definition of [`ClockGateRecord`].
pub static CLOCK_GATING: ExtensionDef = ExtensionDef {
    name: "clock_gating",
    about: "The register bits of each class (gated, no enable, below the width, falling edge, \
            ...) of each module, as the stage `clock_gating` counted them in its last run.",
    sections: &[
        SectionDoc {
            name: "clock_gating.bits",
            kind: ElemKind::U64,
            doc: "The register bits of each row.",
        },
        SectionDoc {
            name: "clock_gating.class",
            kind: ElemKind::U8,
            doc: "The class of each row, from 0 to 13 in the order of the class list of the stage `clock_gating`.",
        },
        SectionDoc {
            name: "clock_gating.strings.bytes",
            kind: ElemKind::U8,
            doc: "The text of the module names: one entry for each row.",
        },
        SectionDoc {
            name: "clock_gating.strings.offsets",
            kind: ElemKind::U64,
            doc: "The offsets of the entries of the string pool.",
        },
    ],
    load,
};

fn code(c: GateClass) -> u8 {
    GateClass::ALL
        .iter()
        .position(|&x| x == c)
        .and_then(|p| u8::try_from(p).ok())
        .unwrap_or(0)
}

/// The register bits of each class of each module of the last run of the stage.
#[derive(Clone, Debug, Default)]
pub struct ClockGateRecord {
    bits: Column<u64>,
    class: Column<u8>,
    module: Column<Arc<str>>,
}

impl ClockGateRecord {
    /// The record of `report`: one row for each module and class with bits, in module order.
    #[must_use]
    pub fn of_report(report: &GateReport) -> ClockGateRecord {
        let mut s = ClockGateRecord::default();
        for (module, classes) in &report.classes {
            for (c, n) in classes {
                if n.bits > 0 {
                    s.bits.push(n.bits);
                    s.class.push(code(*c));
                    s.module.push(Arc::from(module.as_str()));
                }
            }
        }
        s
    }

    /// Whether the record has no row (the stage did not run, or nothing was counted).
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.bits.len() == 0
    }

    /// The rows as (module, class, bits), in module order and class order.
    #[must_use]
    pub fn rows(&self) -> Vec<(String, GateClass, u64)> {
        (0..self.bits.len())
            .filter_map(|i| {
                // The loader keeps the codes valid; a bad one has no row.
                let c = *GateClass::ALL.get(usize::from(*self.class.get(i)))?;
                Some((self.module.get(i).to_string(), c, *self.bits.get(i)))
            })
            .collect()
    }

    /// The register bits of class `c` over all modules.
    #[must_use]
    pub fn total(&self, c: GateClass) -> u64 {
        let want = code(c);
        (0..self.bits.len())
            .filter(|&i| *self.class.get(i) == want)
            .map(|i| *self.bits.get(i))
            .sum()
    }
}

fn load(r: &ExtReader<'_>) -> Result<Arc<dyn Extension>, CheckpointError> {
    let s = ClockGateRecord {
        bits: r.column("clock_gating.bits", Some::<u64>)?,
        class: r.column("clock_gating.class", |v: u8| {
            (usize::from(v) < GateClass::ALL.len()).then_some(v)
        })?,
        module: r.strings("clock_gating.strings.offsets", "clock_gating.strings.bytes")?,
    };
    if s.bits.len() != s.class.len() || s.bits.len() != s.module.len() {
        return Err(r.malformed(
            "clock_gating.class",
            "the columns do not have the same number of rows",
        ));
    }
    Ok(Arc::new(s))
}

impl Extension for ClockGateRecord {
    fn def(&self) -> &'static ExtensionDef {
        &CLOCK_GATING
    }

    fn sections(&self) -> Result<Vec<RawSection<'_>>, CheckpointError> {
        let (offsets, bytes) = RawSection::strings(
            "clock_gating.strings.offsets",
            "clock_gating.strings.bytes",
            &self.module,
        )?;
        Ok(vec![
            RawSection::pod("clock_gating.bits", ElemKind::U64, &self.bits),
            RawSection::pod("clock_gating.class", ElemKind::U8, &self.class),
            bytes,
            offsets,
        ])
    }

    fn content_eq(&self, other: &dyn Extension) -> bool {
        other.downcast_ref::<ClockGateRecord>().is_some_and(|o| {
            self.bits.iter().eq(o.bits.iter())
                && self.class.iter().eq(o.class.iter())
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
