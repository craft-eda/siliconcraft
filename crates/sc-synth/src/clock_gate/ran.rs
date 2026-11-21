//! The record that `synth.clock_gate` ran, stored in the design under the extension
//! `clock_gate_run`.
//!
//! The step takes the RTL clock gates in latch form and reports the notes of the latches it
//! refuses (`SYN0419` to `SYN0422`). `synth.map` takes gates too, so that flows without the step
//! keep working; when this record is in the design the map takes them without raising those
//! notes a second time. `synth.lower` removes the record with the Bit IR it describes.

use std::sync::Arc;

use sc_core::id::DpRegionId;
use sc_db::checkpoint::{CheckpointError, ElemKind, RawSection, SectionDoc};
use sc_db::{Column, ExtReader, Extension, ExtensionDef};

/// The extension definition of [`GateRun`].
pub static CLOCK_GATE_RUN: ExtensionDef = ExtensionDef {
    name: "clock_gate_run",
    about: "That `synth.clock_gate` ran on the Bit IR of the design and reported the notes of the \
            latches in clock-gate form that it refused; `synth.map` then raises none of them again.",
    sections: &[SectionDoc {
        name: "clock_gate_run.reported",
        kind: ElemKind::U32,
        doc: "One value: the number of take notes (`SYN0419` to `SYN0422`) that the step reported.",
    }],
    load,
};

/// The record that the step ran (see the module documentation).
#[derive(Clone, Debug, Default)]
pub struct GateRun {
    reported: Column<u32>,
}

impl GateRun {
    /// A record of a run that reported `notes` take notes.
    #[must_use]
    pub fn new(notes: u32) -> GateRun {
        let mut reported = Column::default();
        reported.push(notes);
        GateRun { reported }
    }

    /// The take notes the step reported.
    #[must_use]
    pub fn reported(&self) -> u32 {
        self.reported.iter().copied().next().unwrap_or(0)
    }
}

fn load(r: &ExtReader<'_>) -> Result<Arc<dyn Extension>, CheckpointError> {
    let s = GateRun {
        reported: r.column("clock_gate_run.reported", Some::<u32>)?,
    };
    if s.reported.len() != 1 {
        return Err(r.malformed("clock_gate_run.reported", "not exactly one value"));
    }
    Ok(Arc::new(s))
}

impl Extension for GateRun {
    fn def(&self) -> &'static ExtensionDef {
        &CLOCK_GATE_RUN
    }

    fn sections(&self) -> Result<Vec<RawSection<'_>>, CheckpointError> {
        Ok(vec![RawSection::pod(
            "clock_gate_run.reported",
            ElemKind::U32,
            &self.reported,
        )])
    }

    fn content_eq(&self, other: &dyn Extension) -> bool {
        other
            .downcast_ref::<GateRun>()
            .is_some_and(|o| o.reported() == self.reported())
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
