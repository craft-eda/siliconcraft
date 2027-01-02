//! The frame of a block in the trial placement of its top: the footprint of one instance and
//! the offsets of its pins from the lower-left corner of the footprint.
//!
//! The frame is plain data. The trial of the top places each instance of the block as a movable
//! macro of this size and gives its pins these offsets (turned with the orientation of the
//! instance); `sc-opt` makes a frame from the trial floorplan of a copy of the block.

use std::collections::BTreeMap;

use craft_core::geom::Point;
use craft_core::id::ModuleId;

/// A pin of the frame: a port of the block module by name and bit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FramePin {
    /// The port name.
    pub name: String,
    /// The bit of a vector port, `None` for a scalar one.
    pub bit: Option<i32>,
    /// The offset from the lower-left corner of the footprint, in the north orientation. The
    /// pin is on the edge of the footprint.
    pub at: Point,
}

/// The footprint and the pin offsets of a block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockFrame {
    /// The width (x) and height (y) of the footprint in DBU: a whole number of sites wide and
    /// of rows tall.
    pub footprint: Point,
    /// The pins, sorted by name and bit.
    pub pins: Vec<FramePin>,
}

impl BlockFrame {
    /// The offset of the pin of port `name` and `bit`, `None` when the frame has none.
    #[must_use]
    pub fn pin(&self, name: &str, bit: Option<i32>) -> Option<Point> {
        self.pins
            .binary_search_by(|p| (p.name.as_str(), p.bit).cmp(&(name, bit)))
            .ok()
            .map(|i| self.pins[i].at)
    }
}

/// The frames of the blocks of a design, by module.
pub type BlockFrames = BTreeMap<ModuleId, BlockFrame>;
