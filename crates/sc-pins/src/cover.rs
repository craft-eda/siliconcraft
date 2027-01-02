//! Slots behind macros: the slots whose way into the core a placed macro closes on their layer.
//!
//! The reference pin placer blocks, for every layer, the part of the die edge that a placed
//! block touches (`IOPlacer::getBlockedRegionsFromMacros` and `findBlockedIntervals`), and a
//! blocked slot takes no pin (`IOPlacer::checkBlocked`; `OpenROAD` at commit `6556255d`). That
//! rule sees only a block on the die edge. A block at the core edge, with the core margin
//! between it and the die edge, closes the way just as well: a pin there reaches the core only
//! along the margin. Our rule, which holds the reference's as the case of no margin:
//!
//! - A cover is a placed block grown by its halo (the outline of its halo blockage), with the
//!   layers it occupies (those of its obstruction and pin shapes; a block with none occupies
//!   every layer).
//! - A cover closes the edge part it spans (the open interval along the edge, as the
//!   reference's) when no standard cell fits between it and the core edge on that side: the gap
//!   from the core edge to the cover is below one site across the edge (the site height on the
//!   bottom and top edges, the site width on the left and right edges). A cover past the core
//!   edge has a gap below 0.
//! - A slot is behind a macro when a cover closes its position on its edge and occupies its
//!   layer. Such a slot takes no pin (it is removed, as in the reference); a layer the block
//!   does not occupy routes over it, and its slots stay.
//!
//! The covers are few (one per block); the test of a slot looks at the covers of its edge.

use craft_core::geom::Rect;
use craft_core::id::LayerId;

use crate::slots::{Edge, Slot, SlotGrid};

/// A placed block as it closes the edges: its outline grown by its halo and the layers it
/// occupies.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cover {
    /// The outline grown by the halo, in DBU.
    pub rect: Rect,
    /// The layers the block occupies, sorted; `None` for every layer.
    pub layers: Option<Vec<LayerId>>,
}

/// The core and the site that decide when a cover closes an edge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Core {
    /// The core (the box of the rows).
    pub rect: Rect,
    /// The narrowest site width of the rows, DBU: the reach on the left and right edges.
    pub site_width: i64,
    /// The lowest site height of the rows, DBU: the reach on the bottom and top edges.
    pub site_height: i64,
}

/// One closed part of an edge.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Closed {
    /// The open interval along the edge.
    from: i64,
    to: i64,
    /// The layers, `None` for every layer.
    layers: Option<Vec<LayerId>>,
}

/// The closed parts of the four edges.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Covers {
    edges: [Vec<Closed>; 4],
}

impl Covers {
    /// The closed parts of the edges of the pin boundary that `covers` give against `core`.
    /// Without a core (no rows) a cover closes an edge only where it reaches the pin boundary,
    /// as in the reference.
    #[must_use]
    pub fn new(boundary: Rect, core: Option<Core>, covers: &[Cover]) -> Covers {
        let (line, reach_x, reach_y) = match core {
            Some(c) => (c.rect, c.site_width.max(0), c.site_height.max(0)),
            None => (boundary, 1, 1),
        };
        let mut out = Covers::default();
        for c in covers {
            let r = c.rect;
            let gaps = [
                (
                    Edge::Bottom,
                    i64::from(r.lo.y) - i64::from(line.lo.y),
                    reach_y,
                ),
                (
                    Edge::Right,
                    i64::from(line.hi.x) - i64::from(r.hi.x),
                    reach_x,
                ),
                (Edge::Top, i64::from(line.hi.y) - i64::from(r.hi.y), reach_y),
                (
                    Edge::Left,
                    i64::from(r.lo.x) - i64::from(line.lo.x),
                    reach_x,
                ),
            ];
            for (edge, gap, reach) in gaps {
                if gap >= reach {
                    continue;
                }
                let (from, to) = if edge.along_x() {
                    (i64::from(r.lo.x), i64::from(r.hi.x))
                } else {
                    (i64::from(r.lo.y), i64::from(r.hi.y))
                };
                out.edges[edge as usize].push(Closed {
                    from,
                    to,
                    layers: c.layers.clone(),
                });
            }
        }
        out
    }

    /// Whether no edge is closed.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.edges.iter().all(Vec::is_empty)
    }

    /// Whether `slot` is behind a macro: a cover closes its position on its layer.
    #[must_use]
    pub fn blocks(&self, slot: &Slot) -> bool {
        let pos = SlotGrid::along(slot);
        self.edges[slot.edge as usize].iter().any(|c| {
            pos > c.from
                && pos < c.to
                && c.layers
                    .as_ref()
                    .is_none_or(|l| l.binary_search(&slot.layer).is_ok())
        })
    }
}

#[cfg(test)]
mod tests {
    use craft_core::geom::Point;

    use super::*;

    fn r(x0: i32, y0: i32, x1: i32, y1: i32) -> Rect {
        Rect {
            lo: Point { x: x0, y: y0 },
            hi: Point { x: x1, y: y1 },
        }
    }

    fn slot(edge: Edge, x: i32, y: i32, layer: u32) -> Slot {
        Slot {
            index: 0,
            at: Point { x, y },
            edge,
            layer: LayerId::new(layer),
        }
    }

    const CORE: Core = Core {
        rect: Rect {
            lo: Point { x: 100, y: 100 },
            hi: Point { x: 900, y: 900 },
        },
        site_width: 10,
        site_height: 50,
    };

    #[test]
    fn a_block_at_the_core_edge_closes_the_die_edge_on_its_layers() {
        let layers = Some(vec![LayerId::new(1), LayerId::new(2)]);
        let c = Covers::new(
            r(0, 0, 1000, 1000),
            Some(CORE),
            &[Cover {
                rect: r(95, 300, 400, 500),
                layers,
            }],
        );
        assert!(c.blocks(&slot(Edge::Left, 0, 400, 1)));
        assert!(c.blocks(&slot(Edge::Left, 0, 400, 2)));
        // Another layer routes over the block.
        assert!(!c.blocks(&slot(Edge::Left, 0, 400, 3)));
        // The ends of the span are open, as in the reference.
        assert!(!c.blocks(&slot(Edge::Left, 0, 300, 1)));
        assert!(!c.blocks(&slot(Edge::Left, 0, 500, 1)));
        // The other edges are far from it.
        assert!(!c.blocks(&slot(Edge::Bottom, 350, 0, 1)));
    }

    #[test]
    fn a_gap_of_one_site_leaves_the_edge_open() {
        let cover = |x0: i32, y0: i32| Cover {
            rect: r(x0, y0, x0 + 200, y0 + 200),
            layers: None,
        };
        let at = |c: &Covers, e: Edge, x: i32, y: i32| c.blocks(&slot(e, x, y, 1));
        // Left: one site width (10) from the core edge is open, 9 is closed.
        let open = Covers::new(r(0, 0, 1000, 1000), Some(CORE), &[cover(110, 400)]);
        assert!(!at(&open, Edge::Left, 0, 500));
        let closed = Covers::new(r(0, 0, 1000, 1000), Some(CORE), &[cover(109, 400)]);
        assert!(at(&closed, Edge::Left, 0, 500));
        // Bottom: one site height (50).
        let open = Covers::new(r(0, 0, 1000, 1000), Some(CORE), &[cover(400, 150)]);
        assert!(!at(&open, Edge::Bottom, 500, 0));
        let closed = Covers::new(r(0, 0, 1000, 1000), Some(CORE), &[cover(400, 149)]);
        assert!(at(&closed, Edge::Bottom, 500, 0));
        // Top and right.
        let c = Covers::new(r(0, 0, 1000, 1000), Some(CORE), &[cover(695, 691)]);
        assert!(at(&c, Edge::Right, 1000, 800));
        assert!(at(&c, Edge::Top, 800, 1000));
    }

    #[test]
    fn without_a_core_only_a_block_on_the_boundary_closes_it() {
        let c = Covers::new(
            r(0, 0, 1000, 1000),
            None,
            &[
                Cover {
                    rect: r(0, 100, 50, 200),
                    layers: None,
                },
                Cover {
                    rect: r(1, 300, 50, 400),
                    layers: None,
                },
            ],
        );
        assert!(c.blocks(&slot(Edge::Left, 0, 150, 1)));
        assert!(!c.blocks(&slot(Edge::Left, 0, 350, 1)));
    }
}
