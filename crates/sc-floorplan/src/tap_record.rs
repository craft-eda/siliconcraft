//! The tap distance and tap master of `floorplan.tapcells`, stored in the design under the
//! extension `tap`, so that `place.check` judges the taps by the distance they were placed with
//! and counts the cells of the recorded master as taps whatever the class of the master.

use std::sync::Arc;

use craft_core::geom::Dbu;
use craft_core::id::DpRegionId;
use craft_db::checkpoint::{CheckpointError, ElemKind, RawSection, SectionDoc};
use craft_db::{Column, ExtReader, Extension, ExtensionDef};

/// The extension definition of [`TapRecord`].
pub static TAP: ExtensionDef = ExtensionDef {
    name: "tap",
    about: "The tap distance of `floorplan.tapcells` in database units and the name of the \
            tap master, the ones the tap cells were placed with.",
    sections: &[
        SectionDoc {
            name: "tap.distance",
            kind: ElemKind::U32,
            doc: "The tap distance in DBU: one positive value.",
        },
        SectionDoc {
            name: "tap.master.bytes",
            kind: ElemKind::U8,
            doc: "The text of the tap master name.",
        },
        SectionDoc {
            name: "tap.master.offsets",
            kind: ElemKind::U64,
            doc: "The running byte offsets of the tap master name: one name.",
        },
    ],
    load,
};

/// The tap distance used for the tap cells of the design.
#[derive(Clone, Debug, Default)]
pub struct TapRecord {
    distance: Column<u32>,
    master: Column<Arc<str>>,
}

impl TapRecord {
    /// The record of the distance `dist` in DBU and the tap master `master`, `None` when the
    /// distance is not positive or the name is empty.
    #[must_use]
    pub fn new(dist: Dbu, master: &str) -> Option<TapRecord> {
        let d = u32::try_from(dist).ok().filter(|&d| d > 0)?;
        if master.is_empty() {
            return None;
        }
        let mut s = TapRecord::default();
        s.distance.push(d);
        s.master.push(Arc::from(master));
        Some(s)
    }

    /// The name of the tap master the taps were placed with.
    #[must_use]
    pub fn master(&self) -> &str {
        self.master.iter().next().map_or("", |m| &**m)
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
        master: r.strings("tap.master.offsets", "tap.master.bytes")?,
    };
    if s.distance.len() != 1
        || s.distance
            .iter()
            .any(|&d| d == 0 || Dbu::try_from(d).is_err())
    {
        return Err(r.malformed("tap.distance", "not one positive distance"));
    }
    if s.master.len() != 1 || s.master.iter().any(|m| m.is_empty()) {
        return Err(r.malformed("tap.master.offsets", "not one master name"));
    }
    Ok(Arc::new(s))
}

impl Extension for TapRecord {
    fn def(&self) -> &'static ExtensionDef {
        &TAP
    }

    fn sections(&self) -> Result<Vec<RawSection<'_>>, CheckpointError> {
        let (offsets, bytes) =
            RawSection::strings("tap.master.offsets", "tap.master.bytes", &self.master)?;
        Ok(vec![
            RawSection::pod("tap.distance", ElemKind::U32, &self.distance),
            bytes,
            offsets,
        ])
    }

    fn content_eq(&self, other: &dyn Extension) -> bool {
        other
            .downcast_ref::<TapRecord>()
            .is_some_and(|o| self.distance() == o.distance() && self.master() == o.master())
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
        assert_eq!(TapRecord::new(14_000, "t").unwrap().distance(), 14_000);
        assert_eq!(TapRecord::new(14_000, "t").unwrap().master(), "t");
        assert!(TapRecord::new(0, "t").is_none());
        assert!(TapRecord::new(-5, "t").is_none());
        assert!(TapRecord::new(5, "").is_none());
    }
}
