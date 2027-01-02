//! The room the design has for area forms, as the pass `relax_area` of the stage `logic_opt`
//! measured it in its trial map, stored in the design under the extension `relax_area`.
//!
//! The stage `map` reads it for `map.tied_pins`, so the two stages decide by one fact and no
//! second trial is made. The record is the output of the last run of the stage `logic_opt`:
//! it has no row when the pass made no trial map (the pass is off, it had nothing to apply, the
//! constraints have no clock or the timer has no endpoint), and the stages `elaborate` and
//! `lower` remove it.

use std::sync::Arc;

use craft_core::id::DpRegionId;
use craft_db::checkpoint::{CheckpointError, ElemKind, RawSection, SectionDoc};
use craft_db::{Column, ExtReader, Extension, ExtensionDef};

/// The extension definition of [`RelaxRecord`].
pub static RELAX_AREA: ExtensionDef = ExtensionDef {
    name: "relax_area",
    about: "The room for area forms that the pass `relax_area` of the stage `logic_opt` found in \
            its last trial map: the worst slack against the margins of the pass.",
    sections: &[SectionDoc {
        name: "relax_area.room",
        kind: ElemKind::U8,
        doc: "At most one row: 0 when the worst slack of the trial map is below `logic_opt.relax_area_regions_margin` of the longest clock period, 1 when it is at least that and below `logic_opt.relax_area_margin` of it, 2 when it is at least `logic_opt.relax_area_margin` of it. No row: the pass made no trial map.",
    }],
    load,
};

/// How the worst slack of the trial map of `relax_area` stands to the margins of the pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Room {
    /// Below `logic_opt.relax_area_regions_margin` of the longest clock period.
    None = 0,
    /// At least `logic_opt.relax_area_regions_margin` of the period and below
    /// `logic_opt.relax_area_margin` of it: single regions may have room.
    Regions = 1,
    /// At least `logic_opt.relax_area_margin` of the period: the gate of the pass is met.
    Design = 2,
}

impl Room {
    const ALL: [Room; 3] = [Room::None, Room::Regions, Room::Design];

    /// The room of a trial with the worst slack `worst` ps and the longest period `period` ps,
    /// for the margins `design` (`logic_opt.relax_area_margin`) and `regions`
    /// (`logic_opt.relax_area_regions_margin`), both shares of the period.
    #[must_use]
    pub fn of(worst: f64, period: f64, design: f64, regions: f64) -> Room {
        if worst >= design * period {
            Room::Design
        } else if worst >= regions * period {
            Room::Regions
        } else {
            Room::None
        }
    }
}

/// The room of the last trial map of `relax_area`: one row, or none when no trial ran.
#[derive(Clone, Debug, Default)]
pub struct RelaxRecord {
    room: Column<u8>,
}

impl RelaxRecord {
    /// The record of a trial with the room `room`.
    #[must_use]
    pub fn of(room: Room) -> RelaxRecord {
        let mut s = RelaxRecord::default();
        s.room.push(room as u8);
        s
    }

    /// The room, `None` for a record with no row.
    #[must_use]
    pub fn room(&self) -> Option<Room> {
        self.room
            .iter()
            .next()
            .and_then(|&v| Room::ALL.get(usize::from(v)).copied())
    }
}

fn load(r: &ExtReader<'_>) -> Result<Arc<dyn Extension>, CheckpointError> {
    let s = RelaxRecord {
        room: r.column("relax_area.room", |v: u8| {
            (usize::from(v) < Room::ALL.len()).then_some(v)
        })?,
    };
    if s.room.len() > 1 {
        return Err(r.malformed("relax_area.room", "more than one row"));
    }
    Ok(Arc::new(s))
}

impl Extension for RelaxRecord {
    fn def(&self) -> &'static ExtensionDef {
        &RELAX_AREA
    }

    fn sections(&self) -> Result<Vec<RawSection<'_>>, CheckpointError> {
        Ok(vec![RawSection::pod(
            "relax_area.room",
            ElemKind::U8,
            &self.room,
        )])
    }

    fn content_eq(&self, other: &dyn Extension) -> bool {
        other
            .downcast_ref::<RelaxRecord>()
            .is_some_and(|o| self.room.iter().eq(o.room.iter()))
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
    use super::{RelaxRecord, Room};

    #[test]
    fn the_room_follows_the_two_margins_of_the_period() {
        // Period 1000 ps, the margins 10 % and 2 %.
        let room = |worst: f64| Room::of(worst, 1000.0, 0.10, 0.02);
        assert_eq!(room(100.0), Room::Design);
        assert_eq!(room(99.9), Room::Regions);
        assert_eq!(room(20.0), Room::Regions);
        assert_eq!(room(19.9), Room::None);
        assert_eq!(room(-1.0), Room::None);
    }

    #[test]
    fn a_record_keeps_its_room_and_an_empty_one_has_none() {
        for r in [Room::None, Room::Regions, Room::Design] {
            assert_eq!(RelaxRecord::of(r).room(), Some(r));
        }
        assert_eq!(RelaxRecord::default().room(), None);
    }
}
