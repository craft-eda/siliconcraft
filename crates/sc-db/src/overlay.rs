//! The placement overlay: die, rows, I/O pins and instance positions that live beside a
//! design and never in it.
//!
//! A trial placement (synthesis timing before placement) plans a floorplan and places the cells
//! without a transaction: the design gets no die, no row, no I/O pin and no `placed` status, and
//! its epoch does not move. Whoever reads positions (the placement model, the timer's Steiner
//! wire model, later the routing estimate behind its `PlacedView`) is given the overlay next to
//! the snapshot and looks a position up here first.
//!
//! The overlay is plain data. Memory: 12 bytes per instance slot of the design
//! (`Option<OverlayPlace>`), about 40 bytes per I/O pin and about 120 bytes per row (two
//! strings); it copies nothing else of the design. See the design page "Slack and wire models".

use sc_core::geom::{Dbu, Orient, Point, Rect};
use sc_core::id::{InstId, PortId};

/// One placement row of the overlay: the fields of a database row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OverlayRow {
    /// The row name.
    pub name: String,
    /// The site name, as the library set names it.
    pub site: String,
    /// The lower-left corner of the first site.
    pub origin: Point,
    /// The orientation of the row.
    pub orient: Orient,
    /// The number of sites.
    pub count: u32,
    /// The distance between sites.
    pub step: Point,
}

/// One I/O pin of the overlay.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OverlayPin {
    /// The top-module port.
    pub port: PortId,
    /// The pin location.
    pub at: Point,
    /// The pin orientation.
    pub orient: Orient,
    /// The pin shape relative to `at`.
    pub shape: Rect,
}

/// The place of one instance: its lower-left corner and orientation, as `Txn::place` takes them.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct OverlayPlace {
    /// The lower-left corner.
    pub at: Point,
    /// The orientation.
    pub orient: Orient,
}

/// Die, rows, I/O pins and instance places held outside the committed design.
#[derive(Clone, Debug)]
pub struct PlacementOverlay {
    /// The die.
    pub die: Rect,
    /// The core: the area the rows cover.
    pub core: Rect,
    /// The rows from the bottom.
    pub rows: Vec<OverlayRow>,
    /// The I/O pins, in port ID order.
    pub io: Vec<OverlayPin>,
    /// The `generation` of the design the overlay was made for. Compaction renumbers
    /// instances and bumps it, so an overlay of an older generation names other instances;
    /// readers refuse it.
    pub generation: u32,
    /// The place of each instance slot of the design (by instance ID); `None` for an instance
    /// that is not in the trial.
    pub inst: Vec<Option<OverlayPlace>>,
}

impl PlacementOverlay {
    /// An overlay with a floorplan and `insts` instance slots, none placed.
    #[must_use]
    pub fn new(
        die: Rect,
        core: Rect,
        rows: Vec<OverlayRow>,
        io: Vec<OverlayPin>,
        insts: usize,
        generation: u32,
    ) -> PlacementOverlay {
        PlacementOverlay {
            die,
            core,
            rows,
            io,
            generation,
            inst: vec![None; insts],
        }
    }

    /// The place of instance `i`, if the trial placed it.
    #[must_use]
    pub fn inst_place(&self, i: InstId) -> Option<OverlayPlace> {
        self.inst.get(i.index()).copied().flatten()
    }

    /// Places instance `i`; the slot table grows when `i` is beyond it.
    pub fn place(&mut self, i: InstId, at: Point, orient: Orient) {
        if i.index() >= self.inst.len() {
            self.inst.resize(i.index() + 1, None);
        }
        self.inst[i.index()] = Some(OverlayPlace { at, orient });
    }

    /// The I/O pin of port `p`. The pins are in port ID order, so the lookup is a binary search.
    #[must_use]
    pub fn io_pin(&self, p: PortId) -> Option<&OverlayPin> {
        self.io
            .binary_search_by_key(&p.raw(), |e| e.port.raw())
            .ok()
            .map(|k| &self.io[k])
    }

    /// The number of instances the trial placed.
    #[must_use]
    pub fn placed(&self) -> usize {
        self.inst.iter().flatten().count()
    }

    /// The width of the row space, `core.hi.x - core.lo.x`, in DBU.
    #[must_use]
    pub fn core_width(&self) -> Dbu {
        self.core.hi.x - self.core.lo.x
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pt(x: i32, y: i32) -> Point {
        Point { x, y }
    }

    fn rect(a: Point, b: Point) -> Rect {
        Rect { lo: a, hi: b }
    }

    fn overlay() -> PlacementOverlay {
        let pin = |p: u32, x: i32| OverlayPin {
            port: PortId::new(p),
            at: pt(x, 0),
            orient: Orient::N,
            shape: rect(pt(-1, -1), pt(1, 1)),
        };
        PlacementOverlay::new(
            rect(pt(0, 0), pt(100, 80)),
            rect(pt(10, 10), pt(90, 70)),
            Vec::new(),
            vec![pin(1, 10), pin(4, 20), pin(9, 30)],
            3,
            0,
        )
    }

    #[test]
    fn a_new_overlay_places_nothing() {
        let o = overlay();
        assert_eq!(o.placed(), 0);
        assert_eq!(o.inst_place(InstId::new(0)), None);
        assert_eq!(o.inst_place(InstId::new(99)), None);
        assert_eq!(o.core_width(), 80);
    }

    #[test]
    fn place_grows_and_reads_back() {
        let mut o = overlay();
        o.place(InstId::new(1), pt(5, 6), Orient::FS);
        o.place(InstId::new(7), pt(8, 9), Orient::N);
        assert_eq!(o.placed(), 2);
        assert_eq!(
            o.inst_place(InstId::new(1)),
            Some(OverlayPlace {
                at: pt(5, 6),
                orient: Orient::FS
            })
        );
        assert_eq!(o.inst_place(InstId::new(7)).unwrap().at, pt(8, 9));
        assert_eq!(o.inst_place(InstId::new(2)), None);
    }

    #[test]
    fn io_pins_are_found_by_port() {
        let o = overlay();
        assert_eq!(o.io_pin(PortId::new(4)).unwrap().at, pt(20, 0));
        assert_eq!(o.io_pin(PortId::new(9)).unwrap().at, pt(30, 0));
        assert!(o.io_pin(PortId::new(2)).is_none());
    }
}
