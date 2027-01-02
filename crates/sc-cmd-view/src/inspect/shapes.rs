//! The wires and vias of one net as rectangles, as the tiles draw them.

use craft_db::Design;
use sc_tiles::Kind as TileKind;

use super::{Error, Limits, NetIndex, invalid, net_live, not_found};

/// One rectangle of the wiring of a net.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetShapeRow {
    /// The technology layer index (that of the cut for a via part).
    pub layer: u16,
    /// The name of the layer, `L<index>` when the library does not list it.
    pub layer_name: String,
    /// `wire`, `via_cut`, `via_below` or `via_above`; for special wiring the tile kind name (`special_wires`, `special_vias`, `special_via_below`, `special_via_above`).
    pub kind: &'static str,
    /// True for special wiring.
    pub special: bool,
    /// `[x0, y0, x1, y1]` in DBU.
    pub rect: [i32; 4],
}

/// The rectangles of a net.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetShapes {
    pub items: Vec<NetShapeRow>,
    /// True when more rectangles matched than `limit`.
    pub cut: bool,
}

/// The wires and vias of raw net `net` that touch `bbox` (`[x0, y0, x1, y1]`; all when `None`),
/// at most `limit`, in segment order then via order. The expansion is that of the tile builder
/// ([`sc_tiles::net_shapes_rows`], on the rows of the index), so the rectangles are those of the tiles.
///
/// # Errors
/// `NotFound` for a dead net; `InvalidParams` for a `limit` of zero or above `max_shapes`, or a
/// box with a corner out of order.
pub fn net_shapes(
    d: &Design,
    index: &NetIndex,
    net: u32,
    bbox: Option<[i32; 4]>,
    limit: usize,
    limits: &Limits,
) -> Result<NetShapes, Error> {
    if limit == 0 || limit > limits.max_shapes {
        return Err(invalid("the limit is zero or above the limit of shapes"));
    }
    if bbox.is_some_and(|b| b[0] > b[2] || b[1] > b[3]) {
        return Err(invalid("the box has its corners out of order"));
    }
    if !net_live(d, net) {
        return Err(not_found("the net is not a live row with a live module"));
    }
    let (shapes, cut) =
        sc_tiles::net_shapes_rows(d, index.segs_of(net), index.vias_of(net), bbox, limit);
    let names = sc_tiles::tech_names(d);
    let items = shapes
        .into_iter()
        .map(|s| NetShapeRow {
            layer: s.layer.tech,
            layer_name: names
                .get(usize::from(s.layer.tech))
                .cloned()
                .unwrap_or_else(|| format!("L{}", s.layer.tech)),
            kind: match s.layer.kind {
                TileKind::Vias => "via_cut",
                TileKind::ViaBelow => "via_below",
                TileKind::ViaAbove => "via_above",
                TileKind::Wires => "wire",
                other => other.name(),
            },
            special: s.special,
            rect: s.rect,
        })
        .collect();
    Ok(NetShapes { items, cut })
}
