//! The tap distance of `floorplan.tapcells`, stored in the design under the extension `tap`, so
//! that `place.check` judges the taps by the distance they were placed with.

use std::sync::Arc;

use sc_core::geom::Dbu;
use sc_core::id::DpRegionId;
use sc_db::checkpoint::{CheckpointError, ElemKind, RawSection, SectionDoc};
use sc_db::{Column, ExtReader, Extension, ExtensionDef};

/// The extension definition of [`TapRecord`].
pub static TAP: ExtensionDef = ExtensionDef {
    name: "tap",
    about: "The tap distance of `floorplan.tapcells` in database units, the one the tap cells \
            were placed with.",
    sections: &[SectionDoc {
        name: "tap.distance",
        kind: ElemKind::U32,
        doc: "The tap distance in DBU: one positive value.",
    }],
    load,
};

/// The tap distance used for the tap cells of the design.
#[derive(Clone, Debug, Default)]
pub struct TapRecord {
    distance: Column<u32>,
}

impl TapRecord {
    /// The record of the distance `dist` in DBU, `None` when it is not positive.
    #[must_use]
    pub fn new(dist: Dbu) -> Option<TapRecord> {
        let d = u32::try_from(dist).ok().filter(|&d| d > 0)?;
        let mut s = TapRecord::default();
        s.distance.push(d);
        Some(s)
    }

    /// The tap distance in DBU.
    #[must_use]
    pub fn distance(&self) -> Dbu {
        self.distance
            .iter()
            .next()
            .and_then(|&d| Dbu::try_from(d).ok())
            .unwrap_or(0)
    }
}

fn load(r: &ExtReader<'_>) -> Result<Arc<dyn Extension>, CheckpointError> {
    let s = TapRecord {
        distance: r.column("tap.distance", Some::<u32>)?,
    };
    if s.distance.len() != 1
        || s.distance
            .iter()
            .any(|&d| d == 0 || Dbu::try_from(d).is_err())
    {
        return Err(r.malformed("tap.distance", "not one positive distance"));
    }
    Ok(Arc::new(s))
}

impl Extension for TapRecord {
    fn def(&self) -> &'static ExtensionDef {
        &TAP
    }

    fn sections(&self) -> Result<Vec<RawSection<'_>>, CheckpointError> {
        Ok(vec![RawSection::pod(
            "tap.distance",
            ElemKind::U32,
            &self.distance,
        )])
    }

    fn content_eq(&self, other: &dyn Extension) -> bool {
        other
            .downcast_ref::<TapRecord>()
            .is_some_and(|o| self.distance() == o.distance())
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
    use super::*;

    #[test]
    fn the_record_keeps_a_positive_distance_only() {
        assert_eq!(TapRecord::new(14_000).unwrap().distance(), 14_000);
        assert!(TapRecord::new(0).is_none());
        assert!(TapRecord::new(-5).is_none());
    }
}
