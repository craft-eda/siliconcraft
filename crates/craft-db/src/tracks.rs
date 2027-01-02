//! Routing tracks: the rule that makes the track patterns of a layer over a die, and the one
//! query for the tracks of a layer that the floorplan, the pin slots, the routing capacity and
//! the router share.
//!
//! The rule is `make_tracks` of the reference floorplanner (`OpenROAD` `ifp`,
//! `InitFloorplan::makeTracks` at commit `6556255d`). A rule gives a layer an offset and a pitch
//! per axis. Per axis, an offset of 0 is taken as one pitch; the first track is the die's lower
//! edge plus the offset and there are `(die side - offset) / pitch + 1` tracks (integer
//! division); the first track moves up one pitch (one track less) when half the layer's width
//! reaches below the die, and the last track is dropped when half the width reaches past the
//! die. An offset past the die side gives the layer no tracks on either axis. A rule makes one
//! pattern per axis, so a layer gets tracks in both directions, as the reference does.
//!
//! The default rule of a routing layer is its pitch and offset from the technology LEF (the
//! reference's `make_tracks` without arguments). The library holds the offset as read or, for a
//! routing layer without one, the published default of half the pitch (LEF/DEF 5.7, p103); the
//! reference reads a missing offset as 0 and its rule then takes one pitch.
//!
//! [`tracks_of`] is the tracks of a layer in one direction: the design's track patterns (DEF
//! `TRACKS`, or those a floorplan step made) in table order, else the default rule over the die.
//!
//! A pattern of a layer with several masks may carry mask data, the `MASK maskNum [SAMEMASK]`
//! of DEF `TRACKS`. [`TrackPattern::mask_of`] and [`TrackPattern::mask_at`] are the one answer
//! to "the mask of this track". A pattern without mask data, and the default rule, give no mask.
//!
//! The track table holds a few patterns per layer; a query reads the table once.

use std::num::NonZeroU8;

use craft_core::geom::{Dbu, Rect};
use craft_core::id::{LayerId, TrackId};
use craft_core::mask::Mask;

use crate::design::Design;
use crate::library::Layer;
use crate::tables::TrackDir;

/// A track pattern: `count` tracks, `step` apart from `start` across the tracks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TrackPattern {
    /// The position of the first track across the tracks.
    pub start: Dbu,
    /// The number of tracks.
    pub count: u32,
    /// The distance between tracks; at least 1 when `count` is above 1.
    pub step: Dbu,
    /// The mask data; `None` for tracks without a mask, which is not mask 1.
    pub mask: Option<TrackMask>,
}

/// The mask data of a track pattern: DEF `MASK maskNum [SAMEMASK]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TrackMask {
    /// The mask of the first track, from 1.
    pub first: NonZeroU8,
    /// `SAMEMASK`: every track has `first`. Without it the tracks cycle through the masks of
    /// the layer from `first` on.
    pub same: bool,
}

impl TrackMask {
    /// The first mask of cycling tracks whose track `k` has the mask `mask`, on a layer of
    /// `masks` masks; `None` when the layer has no mask `mask`.
    #[must_use]
    pub fn first_for(k: i64, mask: u32, masks: u32) -> Option<NonZeroU8> {
        if mask == 0 || mask > masks {
            return None;
        }
        let n = i64::from(masks);
        let first = (i64::from(mask) - 1 - k.rem_euclid(n)).rem_euclid(n) + 1;
        NonZeroU8::new(u8::try_from(first).ok()?)
    }
}

impl TrackPattern {
    /// The mask of track `k`, counted from 0, on a layer of `masks` masks. `None` for a
    /// pattern without mask data, for `k` past the last track and for a first mask the layer
    /// does not have.
    #[must_use]
    pub fn mask_of(&self, k: u32, masks: u32) -> Mask {
        let m = self.mask?;
        let first = u32::from(m.first.get());
        if k >= self.count || first > masks {
            return None;
        }
        if m.same {
            return Some(m.first);
        }
        let mask = (u64::from(first - 1) + u64::from(k)) % u64::from(masks) + 1;
        NonZeroU8::new(u8::try_from(mask).ok()?)
    }

    /// The mask of the track at `position`, as [`TrackPattern::mask_of`]; `None` also when the
    /// pattern has no track there.
    #[must_use]
    pub fn mask_at(&self, position: Dbu, masks: u32) -> Mask {
        let from = i64::from(position) - i64::from(self.start);
        let step = i64::from(self.step);
        let k = if from == 0 {
            0
        } else if step > 0 && from > 0 && from % step == 0 {
            u32::try_from(from / step).ok()?
        } else {
            return None;
        };
        self.mask_of(k, masks)
    }

    /// The position of the last track, `start` for a pattern of at most one track.
    #[must_use]
    pub fn last(&self) -> i64 {
        i64::from(self.start) + i64::from(self.count.saturating_sub(1)) * i64::from(self.step)
    }
}

/// A track rule of one layer: an offset and a pitch per axis, in DBU. The X axis gives the
/// vertical tracks (positions along x), the Y axis the horizontal ones.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TrackRule {
    /// The layer.
    pub layer: LayerId,
    /// The offset of the first vertical track from the die's left edge, 0 or more.
    pub x_offset: Dbu,
    /// The distance between vertical tracks, above 0.
    pub x_pitch: Dbu,
    /// The offset of the first horizontal track from the die's bottom edge, 0 or more.
    pub y_offset: Dbu,
    /// The distance between horizontal tracks, above 0.
    pub y_pitch: Dbu,
}

impl TrackRule {
    /// The default rule of a layer: its LEF pitch and offset.
    #[must_use]
    pub fn of_layer(id: LayerId, l: &Layer) -> TrackRule {
        TrackRule {
            layer: id,
            x_offset: l.offset.x,
            x_pitch: l.pitch.x,
            y_offset: l.offset.y,
            y_pitch: l.pitch.y,
        }
    }

    /// The first value out of range: a negative offset or a pitch of 0 or less, with its axis.
    #[must_use]
    pub fn bad_value(&self) -> Option<BadValue> {
        [
            ("x_offset", self.x_offset, true),
            ("x_pitch", self.x_pitch, false),
            ("y_offset", self.y_offset, true),
            ("y_pitch", self.y_pitch, false),
        ]
        .into_iter()
        .find(|&(_, v, offset)| if offset { v < 0 } else { v <= 0 })
        .map(|(name, value, _)| BadValue { name, value })
    }
}

/// A value of a [`TrackRule`] out of range.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BadValue {
    /// `x_offset`, `x_pitch`, `y_offset` or `y_pitch`.
    pub name: &'static str,
    /// The value in DBU.
    pub value: Dbu,
}

/// What a rule makes on a die.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Made {
    /// The vertical (X) and the horizontal (Y) pattern; `None` for an axis whose edge checks
    /// leave no track.
    Tracks {
        /// The vertical tracks.
        x: Option<TrackPattern>,
        /// The horizontal tracks.
        y: Option<TrackPattern>,
    },
    /// A value of the rule is out of range; no tracks.
    Bad(BadValue),
    /// The offset of an axis (after an offset of 0 became one pitch) is past the die side; the
    /// layer gets no tracks on either axis.
    OffsetPastDie {
        /// `x_offset` or `y_offset`.
        name: &'static str,
        /// The offset in DBU.
        offset: Dbu,
        /// The die side along that axis in DBU.
        side: i64,
    },
}

/// The pattern of one axis from `lo` to `hi`; `offset` is above 0 and at most `hi - lo`.
fn axis(lo: i64, hi: i64, offset: i64, pitch: i64, half: i64) -> Option<TrackPattern> {
    let mut count = (hi - lo - offset) / pitch + 1;
    let mut origin = lo + offset;
    if origin - half < lo {
        origin += pitch;
        count -= 1;
    }
    let last = origin + (count - 1) * pitch;
    if last + half > hi {
        count -= 1;
    }
    if count < 1 {
        return None;
    }
    Some(TrackPattern {
        start: Dbu::try_from(origin).ok()?,
        count: u32::try_from(count).ok()?,
        step: Dbu::try_from(pitch).ok()?,
        mask: None,
    })
}

/// The tracks of `rule` over `die` for a layer of width `width` (the reference uses the
/// layer's minimum width, which is the LEF `WIDTH` when the LEF has no `MINWIDTH`). See the
/// module docs.
#[must_use]
pub fn make_tracks(die: Rect, rule: &TrackRule, width: Dbu) -> Made {
    if let Some(b) = rule.bad_value() {
        return Made::Bad(b);
    }
    let one = |offset: Dbu, pitch: Dbu| if offset == 0 { pitch } else { offset };
    let (xo, yo) = (
        one(rule.x_offset, rule.x_pitch),
        one(rule.y_offset, rule.y_pitch),
    );
    let (dx, dy) = (
        i64::from(die.hi.x) - i64::from(die.lo.x),
        i64::from(die.hi.y) - i64::from(die.lo.y),
    );
    for (name, offset, side) in [("x_offset", xo, dx), ("y_offset", yo, dy)] {
        if i64::from(offset) > side {
            return Made::OffsetPastDie { name, offset, side };
        }
    }
    let half = i64::from(width.max(0)) / 2;
    Made::Tracks {
        x: axis(
            i64::from(die.lo.x),
            i64::from(die.hi.x),
            i64::from(xo),
            i64::from(rule.x_pitch),
            half,
        ),
        y: axis(
            i64::from(die.lo.y),
            i64::from(die.hi.y),
            i64::from(yo),
            i64::from(rule.y_pitch),
            half,
        ),
    }
}

/// The live track patterns of `layer` in direction `dir` in the design, in table order.
#[must_use]
pub fn design_tracks(d: &Design, layer: LayerId, dir: TrackDir) -> Vec<TrackPattern> {
    let t = &d.tracks;
    (0..t.len())
        .filter(|&r| t.is_alive(TrackId::new(r)))
        .filter(|&r| *t.layer.get(r) == layer && *t.dir.get(r) == dir)
        .map(|r| TrackPattern {
            start: *t.start.get(r),
            count: *t.count.get(r),
            step: *t.step.get(r),
            mask: *t.mask.get(r),
        })
        .collect()
}

/// Where the tracks of [`tracks_of`] come from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Tracks {
    /// The design's patterns, in table order (never empty).
    Design(Vec<TrackPattern>),
    /// The design has none: the default rule (LEF pitch and offset) over the die made these
    /// (at most one).
    Default(Vec<TrackPattern>),
    /// The design has none and the default rule makes none: a value out of range or an offset
    /// past the die (see [`Made`]).
    NoDefault(Made),
}

/// The tracks of `layer` (`l` its library layer) in direction `dir` over `die`: the design's
/// patterns, else those of the default rule. The one query for the tracks of a layer.
#[must_use]
pub fn tracks_of(d: &Design, layer: LayerId, l: &Layer, dir: TrackDir, die: Rect) -> Tracks {
    let own = design_tracks(d, layer, dir);
    if !own.is_empty() {
        return Tracks::Design(own);
    }
    match make_tracks(die, &TrackRule::of_layer(layer, l), l.width) {
        Made::Tracks { x, y } => Tracks::Default(
            match dir {
                TrackDir::X => x,
                TrackDir::Y => y,
            }
            .into_iter()
            .collect(),
        ),
        other => Tracks::NoDefault(other),
    }
}

#[cfg(test)]
mod tests;
