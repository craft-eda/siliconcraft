//! The overlay of a selected net: the boxes of the instances it touches.

use std::collections::BTreeSet;

use crate::client::Endpoint;

/// A net to draw on the canvas.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Highlight {
    /// The net row.
    pub net: u32,
    /// The boxes `[x0, y0, x1, y1]` (DBU) of the placed instances that have a pin on it.
    pub rects: Vec<[i32; 4]>,
    /// `instance/pin` of every end, for the list.
    pub ends: Vec<String>,
}

/// The overlay of the net `net` from its endpoints.
#[must_use]
pub fn from_endpoints(net: u32, endpoints: &[Endpoint]) -> Highlight {
    let rects: BTreeSet<[i32; 4]> = endpoints.iter().filter_map(|e| e.rect).collect();
    Highlight {
        net,
        rects: rects.into_iter().collect(),
        ends: endpoints
            .iter()
            .map(|e| craft_core::hier_name::object(&e.owner.name, &e.name))
            .collect(),
    }
}
