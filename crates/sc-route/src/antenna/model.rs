//! The geometry of one net for the repair: wires with the data to write them back, the shapes
//! of its vias, its pins, and the cut of a wire by a hop.

use craft_core::geom::{Dbu, Point, Rect};
use craft_core::id::{LayerId, NetId};
use craft_db::{RouteKind, RouteShape, RouteStatus, Seg, SegForm, seg_rect};
use sc_drc::antenna::net::PinRef;

/// A wire of the net: a path segment with a centre line along one axis.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Wire {
    /// The row of the segment in the design; `None` for a wire a hop made.
    pub row: Option<u32>,
    /// The library layer.
    pub layer: u16,
    /// One end of the centre line.
    pub a: Point,
    /// The other end.
    pub b: Point,
    /// The width.
    pub width: Dbu,
    /// The extension past `a` and past `b`.
    pub ext: (Dbu, Dbu),
    /// True when a hop may replace a piece of it: a regular routed path with a length.
    pub movable: bool,
    /// The metal.
    pub rect: Rect,
    /// False once a hop replaced it.
    pub alive: bool,
    /// True for the wire of a hop and for the pieces a later hop left of it.
    pub hop: bool,
}

/// The metal of a path: the centre line widened by half the width and lengthened by the
/// extensions, the form of the design (`craft_db::seg_rect`).
#[must_use]
pub fn path_rect(a: Point, b: Point, width: Dbu, ext: (Dbu, Dbu)) -> Option<Rect> {
    seg_rect(&Seg {
        mask: None,
        net: NetId::new(0),
        layer: LayerId::new(0),
        a,
        b,
        width,
        ext_a: Some(ext.0),
        ext_b: Some(ext.1),
        kind: RouteKind::Regular,
        status: RouteStatus::Routed,
        shape: RouteShape::None,
        form: SegForm::Path,
    })
}

impl Wire {
    /// A wire of a design segment.
    #[must_use]
    pub fn of_seg(
        row: u32,
        layer: u16,
        ends: (Point, Point),
        width: Dbu,
        ext: (Dbu, Dbu),
        movable: bool,
        rect: Rect,
    ) -> Wire {
        let (a, b) = ends;
        Wire {
            row: Some(row),
            layer,
            a,
            b,
            width,
            ext,
            movable: movable && (a.x == b.x) != (a.y == b.y),
            rect,
            alive: true,
            hop: false,
        }
    }

    /// True for a wire along x.
    #[must_use]
    pub fn horizontal(&self) -> bool {
        self.a.y == self.b.y
    }

    /// The coordinates of the ends along the axis (low, high) and the extension at each.
    #[must_use]
    pub fn span(&self) -> (Dbu, Dbu, Dbu, Dbu) {
        if self.horizontal() {
            if self.a.x <= self.b.x {
                (self.a.x, self.b.x, self.ext.0, self.ext.1)
            } else {
                (self.b.x, self.a.x, self.ext.1, self.ext.0)
            }
        } else if self.a.y <= self.b.y {
            (self.a.y, self.b.y, self.ext.0, self.ext.1)
        } else {
            (self.b.y, self.a.y, self.ext.1, self.ext.0)
        }
    }

    /// The coordinate of the centre line across the axis.
    #[must_use]
    pub fn across(&self) -> Dbu {
        if self.horizontal() {
            self.a.y
        } else {
            self.a.x
        }
    }

    /// The point at `u` along the axis.
    #[must_use]
    pub fn at(&self, u: Dbu) -> Point {
        if self.horizontal() {
            Point { x: u, y: self.a.y }
        } else {
            Point { x: self.a.x, y: u }
        }
    }
}

/// A wire to write: the segment of a hop or of the part of a wire a hop left.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NewWire {
    /// The library layer.
    pub layer: u16,
    /// One end.
    pub a: Point,
    /// The other end.
    pub b: Point,
    /// The width.
    pub width: Dbu,
    /// The extension past `a`, `None` for the default of the format.
    pub ext_a: Option<Dbu>,
    /// The extension past `b`.
    pub ext_b: Option<Dbu>,
    /// The metal.
    pub rect: Rect,
    /// True for the wire of a hop (and the pieces a later hop left of it): metal the ECO holds.
    pub hop: bool,
}

/// A via to write.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewVia {
    /// The index of the via in the library.
    pub lib: u32,
    /// The origin.
    pub at: Point,
    /// The placed shapes by library layer.
    pub shapes: Vec<(u16, Rect)>,
}

/// A via of the design: the placed shapes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ViaEl {
    /// The row of the via.
    pub row: u32,
    /// The placed shapes by library layer.
    pub shapes: Vec<(u16, Rect)>,
}

/// What a source fills for a net.
#[derive(Default)]
pub struct NetBuf<'a> {
    /// The wires.
    pub wires: Vec<Wire>,
    /// The vias.
    pub vias: Vec<ViaEl>,
    /// The cell pins.
    pub pins: Vec<PinRef<'a>>,
    /// The placed shapes of the pins.
    pub pin_shapes: Vec<(u16, Rect)>,
}

/// One hop, for the report.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HopRecord {
    /// The layer of the wire that was cut.
    pub layer: u16,
    /// The layer of the hop.
    pub top: u16,
    /// The two vias.
    pub at: [Point; 2],
    /// True when the hop was found in the search that allows conflicts with other nets.
    pub forced: bool,
}

/// `r` moved by `p`.
#[must_use]
pub fn moved(r: Rect, p: Point) -> Rect {
    Rect {
        lo: Point {
            x: r.lo.x + p.x,
            y: r.lo.y + p.y,
        },
        hi: Point {
            x: r.hi.x + p.x,
            y: r.hi.y + p.y,
        },
    }
}

/// The union of the rectangles.
#[must_use]
pub fn hull(rs: impl IntoIterator<Item = Rect>) -> Option<Rect> {
    rs.into_iter().reduce(|a, b| a.union(&b))
}
