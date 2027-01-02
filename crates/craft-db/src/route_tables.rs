//! The routing tables: design via definitions, via instances and the gcell grid, and the
//! kinds that route shapes carry. See the design page `design/platform/route-segments.mdx`.
//!
//! Segments and vias are a set of shapes per net; connectivity is derived, not stored.

use std::sync::Arc;

use craft_core::geom::{Dbu, Orient, Point, Rect};
use craft_core::id::{GcellGridId, LayerId, NameId, NetId, ViaDefId, ViaId};

use craft_core::mask::{Mask, ViaMask};

use crate::column::Column;
use crate::error::{DbError, ShapeRule};
use crate::library::Shape;
use crate::tables::TrackDir;

/// Whether a route shape is regular wiring (DEF `NETS`) or special wiring (DEF `SPECIALNETS`).
#[derive(Copy, Clone, Eq, PartialEq, Hash, Debug, Default)]
pub enum RouteKind {
    /// Regular wiring.
    #[default]
    Regular,
    /// Special wiring.
    Special,
}

/// How firmly a route shape is placed (DEF `ROUTED`, `FIXED`, `COVER`, and the 5.8
/// `NOSHIELD` of regular wiring).
#[derive(Copy, Clone, Eq, PartialEq, Hash, Debug, Default)]
pub enum RouteStatus {
    /// May be moved by the tools.
    #[default]
    Routed,
    /// Not moved by automatic tools.
    Fixed,
    /// Not moved by any command.
    Cover,
    /// Regular wiring whose last wide segment is not shielded (DEF 5.8 `NOSHIELD`).
    NoShield,
}

/// The DEF special wiring `SHAPE` of a route shape (LEF/DEF 6.0, Special Wiring Statement;
/// `BLOCKAGEWIRE` from 5.8).
#[derive(Copy, Clone, Eq, PartialEq, Hash, Debug, Default)]
pub enum RouteShape {
    /// No `SHAPE`.
    #[default]
    None,
    /// `RING`.
    Ring,
    /// `PADRING`.
    PadRing,
    /// `BLOCKRING`.
    BlockRing,
    /// `STRIPE`.
    Stripe,
    /// `FOLLOWPIN`.
    FollowPin,
    /// `IOWIRE`.
    IoWire,
    /// `COREWIRE`.
    CoreWire,
    /// `BLOCKWIRE`.
    BlockWire,
    /// `BLOCKAGEWIRE` (DEF 5.8).
    BlockageWire,
    /// `FILLWIRE`.
    FillWire,
    /// `FILLWIREOPC`.
    FillWireOpc,
    /// `DRCFILL`.
    DrcFill,
}

impl RouteShape {
    /// Every shape, in code order.
    pub const ALL: [RouteShape; 13] = [
        Self::None,
        Self::Ring,
        Self::PadRing,
        Self::BlockRing,
        Self::Stripe,
        Self::FollowPin,
        Self::IoWire,
        Self::CoreWire,
        Self::BlockWire,
        Self::BlockageWire,
        Self::FillWire,
        Self::FillWireOpc,
        Self::DrcFill,
    ];

    /// The DEF keyword, or `None` for [`RouteShape::None`].
    #[must_use]
    pub fn keyword(self) -> Option<&'static str> {
        Some(match self {
            Self::None => return None,
            Self::Ring => "RING",
            Self::PadRing => "PADRING",
            Self::BlockRing => "BLOCKRING",
            Self::Stripe => "STRIPE",
            Self::FollowPin => "FOLLOWPIN",
            Self::IoWire => "IOWIRE",
            Self::CoreWire => "COREWIRE",
            Self::BlockWire => "BLOCKWIRE",
            Self::BlockageWire => "BLOCKAGEWIRE",
            Self::FillWire => "FILLWIRE",
            Self::FillWireOpc => "FILLWIREOPC",
            Self::DrcFill => "DRCFILL",
        })
    }

    /// The shape with this DEF keyword.
    #[must_use]
    pub fn from_keyword(kw: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.keyword() == Some(kw))
    }
}

/// What a segment row describes.
#[derive(Copy, Clone, Eq, PartialEq, Hash, Debug, Default)]
pub enum SegForm {
    /// A wire from `a` to `b` of `width`, extended past each end.
    #[default]
    Path,
    /// A rectangle with the corners `a` (lower left) and `b` (upper right): a DEF `RECT`.
    Rect,
    /// A virtual, zero-width connection from `a` to `b`: a DEF `VIRTUAL` point.
    Virtual,
}

/// The values of one route segment row; see [`crate::SegTable`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Seg {
    /// The net.
    pub net: NetId,
    /// The layer.
    pub layer: LayerId,
    /// One end, or the lower left corner of a rectangle.
    pub a: Point,
    /// The other end, or the upper right corner of a rectangle.
    pub b: Point,
    /// The wire width, at least 1 for a path and 0 for a rectangle or virtual connection.
    pub width: Dbu,
    /// The extension past `a`, or `None` for the DEF default (half the width for regular
    /// wiring, 0 for special wiring). Only paths have one.
    pub ext_a: Option<Dbu>,
    /// The extension past `b`, as `ext_a`.
    pub ext_b: Option<Dbu>,
    /// Regular or special wiring.
    pub kind: RouteKind,
    /// The route status.
    pub status: RouteStatus,
    /// The special wiring shape.
    pub shape: RouteShape,
    /// What the row describes.
    pub form: SegForm,
    /// The mask of the shape (DEF `MASK maskNum`); `None` for no mask. A virtual connection has
    /// none.
    pub mask: Mask,
}

impl Seg {
    /// A routed regular wire with the default extensions.
    #[must_use]
    pub fn wire(net: NetId, layer: LayerId, a: Point, b: Point, width: Dbu) -> Self {
        Self {
            net,
            layer,
            a,
            b,
            width,
            ext_a: None,
            ext_b: None,
            kind: RouteKind::Regular,
            status: RouteStatus::Routed,
            shape: RouteShape::None,
            form: SegForm::Path,
            mask: None,
        }
    }
}

/// The metal of a segment: a path is its centre line widened by half the width on each side
/// and lengthened by its extensions (0 for special wiring by default); a rectangle is itself;
/// a virtual connection has none. `None` also when a coordinate leaves the 32-bit range.
#[must_use]
pub fn seg_rect(s: &Seg) -> Option<Rect> {
    match s.form {
        SegForm::Virtual => None,
        SegForm::Rect => Some(Rect { lo: s.a, hi: s.b }),
        SegForm::Path => {
            let half_lo = i64::from(s.width) / 2;
            let half_hi = i64::from(s.width) - half_lo;
            let ea = i64::from(s.ext_a.unwrap_or(0));
            let eb = i64::from(s.ext_b.unwrap_or(0));
            let (a, b) = (s.a, s.b);
            let fit = |v: i64| Dbu::try_from(v).ok();
            if a.y == b.y {
                let (x0, e0, x1, e1) = if a.x <= b.x {
                    (a.x, ea, b.x, eb)
                } else {
                    (b.x, eb, a.x, ea)
                };
                Some(Rect {
                    lo: Point {
                        x: fit(i64::from(x0) - e0)?,
                        y: fit(i64::from(a.y) - half_lo)?,
                    },
                    hi: Point {
                        x: fit(i64::from(x1) + e1)?,
                        y: fit(i64::from(a.y) + half_hi)?,
                    },
                })
            } else {
                let (y0, e0, y1, e1) = if a.y <= b.y {
                    (a.y, ea, b.y, eb)
                } else {
                    (b.y, eb, a.y, ea)
                };
                Some(Rect {
                    lo: Point {
                        x: fit(i64::from(a.x) - half_lo)?,
                        y: fit(i64::from(y0) - e0)?,
                    },
                    hi: Point {
                        x: fit(i64::from(a.x) + half_hi)?,
                        y: fit(i64::from(y1) + e1)?,
                    },
                })
            }
        }
    }
}

/// The via definition a via instance uses.
#[derive(Copy, Clone, Eq, PartialEq, Hash, Debug)]
pub enum ViaRef {
    /// A via of the library set: an index into the vias of its first library.
    Lib(u32),
    /// A via definition of the design.
    Design(ViaDefId),
}

/// The values of one via instance row; see [`ViaTable`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Via {
    /// The net.
    pub net: NetId,
    /// The via definition.
    pub via: ViaRef,
    /// The point of the via origin.
    pub at: Point,
    /// The orientation around the origin.
    pub orient: Orient,
    /// Regular or special wiring.
    pub kind: RouteKind,
    /// The route status.
    pub status: RouteStatus,
    /// The special wiring shape.
    pub shape: RouteShape,
    /// The masks of the shapes on the three layers (DEF `MASK viaMaskNum`). They hold for this
    /// via whatever the masks of its definition are.
    pub mask: ViaMask,
}

/// Via instances: one row per via of the routing.
#[derive(Clone, Debug, Default)]
pub struct ViaTable {
    /// The net.
    pub net: Column<NetId>,
    /// The via definition.
    pub via: Column<ViaRef>,
    /// The origin of the via.
    pub at: Column<Point>,
    /// The orientation.
    pub orient: Column<Orient>,
    /// Regular or special wiring.
    pub kind: Column<RouteKind>,
    /// The route status.
    pub status: Column<RouteStatus>,
    /// The special wiring shape.
    pub shape: Column<RouteShape>,
    /// The masks on the three layers.
    pub mask: Column<ViaMask>,
    /// False for deleted rows.
    pub alive: Column<bool>,
}

impl ViaTable {
    /// The number of rows, including dead ones.
    #[must_use]
    pub fn len(&self) -> u32 {
        self.net.len()
    }

    /// True when there are no rows.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.net.is_empty()
    }

    pub(crate) fn push(&mut self, v: &Via) -> ViaId {
        let id = ViaId::new(self.net.push(v.net));
        self.via.push(v.via);
        self.at.push(v.at);
        self.orient.push(v.orient);
        self.kind.push(v.kind);
        self.status.push(v.status);
        self.shape.push(v.shape);
        self.mask.push(v.mask);
        self.alive.push(true);
        id
    }

    /// Appends vias, as [`ViaTable::push`] does one at a time.
    pub(crate) fn extend(&mut self, vias: &[Via]) {
        self.net.extend(vias.iter().map(|v| v.net));
        self.via.extend(vias.iter().map(|v| v.via));
        self.at.extend(vias.iter().map(|v| v.at));
        self.orient.extend(vias.iter().map(|v| v.orient));
        self.kind.extend(vias.iter().map(|v| v.kind));
        self.status.extend(vias.iter().map(|v| v.status));
        self.shape.extend(vias.iter().map(|v| v.shape));
        self.mask.extend(vias.iter().map(|v| v.mask));
        self.alive.extend(std::iter::repeat_n(true, vias.len()));
    }

    pub(crate) fn push_tombstone(&mut self) -> ViaId {
        let id = self.push(&Via {
            net: NetId::new(0),
            via: ViaRef::Lib(0),
            at: Point::default(),
            orient: Orient::N,
            kind: RouteKind::Regular,
            status: RouteStatus::Routed,
            shape: RouteShape::None,
            mask: ViaMask::NONE,
        });
        self.kill(id);
        id
    }

    pub(crate) fn kill(&mut self, id: ViaId) {
        self.alive.set(id.raw(), false);
    }

    /// True when the via is live.
    #[must_use]
    pub fn is_alive(&self, id: ViaId) -> bool {
        *self.alive.get(id.raw())
    }

    /// Calls `f` with each live row, chunks in parallel; the error is the first in ID order. Chunks that are not in memory are read for
    /// the call only (see [`Column::cold_chunk`]).
    ///
    /// # Errors
    /// The first error of `f`.
    pub fn try_each_live<E: Send>(
        &self,
        f: impl Fn(u32, Via) -> Result<(), E> + Sync + Send,
    ) -> Result<(), E> {
        crate::checkpoint::sections::each_chunk(self.alive.chunk_count(), |k| {
            let alive = self.alive.cold_chunk(k);
            let (net, via, at, orient) = (
                self.net.cold_chunk(k),
                self.via.cold_chunk(k),
                self.at.cold_chunk(k),
                self.orient.cold_chunk(k),
            );
            let (kind, status, shape, mask) = (
                self.kind.cold_chunk(k),
                self.status.cold_chunk(k),
                self.shape.cold_chunk(k),
                self.mask.cold_chunk(k),
            );
            for j in (0..alive.len()).filter(|&j| alive[j]) {
                let row = Via {
                    net: net[j],
                    via: via[j],
                    at: at[j],
                    orient: orient[j],
                    kind: kind[j],
                    status: status[j],
                    shape: shape[j],
                    mask: mask[j],
                };
                f(Column::<bool>::row_of(k, j), row)?;
            }
            Ok(())
        })
    }

    /// The values of a row.
    #[must_use]
    pub fn row(&self, id: ViaId) -> Via {
        let i = id.raw();
        Via {
            net: *self.net.get(i),
            via: *self.via.get(i),
            at: *self.at.get(i),
            orient: *self.orient.get(i),
            kind: *self.kind.get(i),
            status: *self.status.get(i),
            shape: *self.shape.get(i),
            mask: *self.mask.get(i),
        }
    }
}

/// The parameters of a generated design via (DEF `VIAS` with `+ VIARULE`). The fields follow
/// [`crate::library::ViaParams`], with the rule and pattern names interned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ViaDefParams {
    /// The name of the via rule.
    pub rule: NameId,
    /// The cut width and height.
    pub cut_size: Point,
    /// The x and y spacing between cut edges.
    pub cut_spacing: Point,
    /// The enclosure of the cut array by the bottom layer.
    pub enc_bottom: Point,
    /// The enclosure of the cut array by the top layer.
    pub enc_top: Point,
    /// The number of cut rows, at least 1.
    pub rows: u32,
    /// The number of cut columns, at least 1.
    pub cols: u32,
    /// The offset of all shapes.
    pub origin: Point,
    /// The extra offset of the bottom layer shape.
    pub offset_bottom: Point,
    /// The extra offset of the top layer shape.
    pub offset_top: Point,
    /// The cut pattern, when some cuts are missing.
    pub pattern: Option<NameId>,
}

/// The values of one via definition row; see [`ViaDefTable`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ViaDef {
    /// The via name.
    pub name: NameId,
    /// The lower layer.
    pub bottom: LayerId,
    /// The cut layer.
    pub cut: LayerId,
    /// The upper layer.
    pub top: LayerId,
    /// The rectangles of a fixed via with their masks; empty for a generated one.
    pub rects: Arc<[Shape]>,
    /// The parameters of a generated via; `None` for a fixed one.
    pub params: Option<ViaDefParams>,
}

/// The parameters a fixed via stores in the parameter columns.
pub(crate) const NO_PARAMS: ViaDefParams = ViaDefParams {
    rule: NameId::new(0),
    cut_size: Point { x: 0, y: 0 },
    cut_spacing: Point { x: 0, y: 0 },
    enc_bottom: Point { x: 0, y: 0 },
    enc_top: Point { x: 0, y: 0 },
    rows: 0,
    cols: 0,
    origin: Point { x: 0, y: 0 },
    offset_bottom: Point { x: 0, y: 0 },
    offset_top: Point { x: 0, y: 0 },
    pattern: None,
};

/// Design via definitions: DEF `VIAS` and vias that tools make from via rules. Library vias
/// are referenced by [`ViaRef::Lib`], not copied.
#[derive(Clone, Debug, Default)]
pub struct ViaDefTable {
    /// The via name.
    pub name: Column<NameId>,
    /// The lower layer.
    pub bottom: Column<LayerId>,
    /// The cut layer.
    pub cut: Column<LayerId>,
    /// The upper layer.
    pub top: Column<LayerId>,
    /// The rectangles of a fixed via, relative to its origin.
    pub rects: Column<Arc<[Shape]>>,
    /// True for a generated via, whose parameters are in the parameter columns.
    pub generated: Column<bool>,
    /// The parameters; zero values (the canonical `NO_PARAMS`) for a fixed via.
    pub params: Column<ViaDefParams>,
    /// False for deleted rows.
    pub alive: Column<bool>,
}

impl ViaDefTable {
    /// The rectangles of definition `i`, relative to its origin: those of a fixed via, or those
    /// the parameters of a generated via give. `None` for a dead row or a definition without
    /// rectangles (a cut pattern, an odd cut array).
    #[must_use]
    pub fn shapes_of(&self, i: u32) -> Option<Vec<Shape>> {
        if !*self.alive.get(i) {
            return None;
        }
        if !*self.generated.get(i) {
            let r = self.rects.get(i).to_vec();
            return (!r.is_empty()).then_some(r);
        }
        let p = *self.params.get(i);
        let params = crate::library::ViaParams {
            rule: String::new(),
            cut_size: p.cut_size,
            cut_spacing: p.cut_spacing,
            enc_bottom: p.enc_bottom,
            enc_top: p.enc_top,
            rows: p.rows,
            cols: p.cols,
            origin: p.origin,
            offset_bottom: p.offset_bottom,
            offset_top: p.offset_top,
            pattern: p.pattern.map(|_| String::new()),
        };
        params.shapes(*self.bottom.get(i), *self.cut.get(i), *self.top.get(i))
    }

    /// The number of rows, including dead ones.
    #[must_use]
    pub fn len(&self) -> u32 {
        self.name.len()
    }

    /// True when there are no rows.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.name.is_empty()
    }

    pub(crate) fn push(&mut self, v: &ViaDef) -> ViaDefId {
        let id = ViaDefId::new(self.name.push(v.name));
        self.bottom.push(v.bottom);
        self.cut.push(v.cut);
        self.top.push(v.top);
        self.rects.push(Arc::clone(&v.rects));
        self.generated.push(v.params.is_some());
        self.params.push(v.params.unwrap_or(NO_PARAMS));
        self.alive.push(true);
        id
    }

    pub(crate) fn push_tombstone(&mut self) -> ViaDefId {
        let id = self.push(&ViaDef {
            name: crate::tables::PAD_NAME,
            bottom: LayerId::new(0),
            cut: LayerId::new(0),
            top: LayerId::new(0),
            rects: Arc::from([]),
            params: None,
        });
        self.kill(id);
        id
    }

    pub(crate) fn kill(&mut self, id: ViaDefId) {
        self.alive.set(id.raw(), false);
    }

    /// True when the definition is live.
    #[must_use]
    pub fn is_alive(&self, id: ViaDefId) -> bool {
        *self.alive.get(id.raw())
    }

    /// The values of a row.
    #[must_use]
    pub fn row(&self, id: ViaDefId) -> ViaDef {
        let i = id.raw();
        ViaDef {
            name: *self.name.get(i),
            bottom: *self.bottom.get(i),
            cut: *self.cut.get(i),
            top: *self.top.get(i),
            rects: Arc::clone(self.rects.get(i)),
            params: self.generated.get(i).then(|| *self.params.get(i)),
        }
    }
}

/// gcell grid patterns: DEF `GCELLGRID` statements, in file order.
#[derive(Clone, Debug, Default)]
pub struct GcellGridTable {
    /// `X` for vertical grid lines at X positions, `Y` for horizontal ones.
    pub axis: Column<TrackDir>,
    /// The position of the first line.
    pub start: Column<Dbu>,
    /// The number of lines (DEF `DO`), at least 1.
    pub count: Column<u32>,
    /// The distance between lines, at least 1.
    pub step: Column<Dbu>,
    /// False for deleted rows.
    pub alive: Column<bool>,
}

impl GcellGridTable {
    /// The number of rows, including dead ones.
    #[must_use]
    pub fn len(&self) -> u32 {
        self.axis.len()
    }

    /// True when there are no rows.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.axis.is_empty()
    }

    pub(crate) fn push(
        &mut self,
        axis: TrackDir,
        start: Dbu,
        count: u32,
        step: Dbu,
    ) -> GcellGridId {
        let id = GcellGridId::new(self.axis.push(axis));
        self.start.push(start);
        self.count.push(count);
        self.step.push(step);
        self.alive.push(true);
        id
    }

    pub(crate) fn push_tombstone(&mut self) -> GcellGridId {
        let id = self.push(TrackDir::X, 0, 1, 1);
        self.kill(id);
        id
    }

    pub(crate) fn kill(&mut self, id: GcellGridId) {
        self.alive.set(id.raw(), false);
    }

    /// True when the pattern is live.
    #[must_use]
    pub fn is_alive(&self, id: GcellGridId) -> bool {
        *self.alive.get(id.raw())
    }
}

/// The checkpoint codes of the route enums. Explicit tables, so enum order can change.
pub(crate) mod codes {
    use super::{RouteKind, RouteShape, RouteStatus, SegForm};

    pub(crate) fn kind(k: RouteKind) -> u8 {
        match k {
            RouteKind::Regular => 0,
            RouteKind::Special => 1,
        }
    }

    pub(crate) fn kind_from(c: u8) -> Option<RouteKind> {
        [RouteKind::Regular, RouteKind::Special]
            .into_iter()
            .find(|k| kind(*k) == c)
    }

    pub(crate) fn status(s: RouteStatus) -> u8 {
        match s {
            RouteStatus::Routed => 0,
            RouteStatus::Fixed => 1,
            RouteStatus::Cover => 2,
            RouteStatus::NoShield => 3,
        }
    }

    pub(crate) fn status_from(c: u8) -> Option<RouteStatus> {
        [
            RouteStatus::Routed,
            RouteStatus::Fixed,
            RouteStatus::Cover,
            RouteStatus::NoShield,
        ]
        .into_iter()
        .find(|s| status(*s) == c)
    }

    pub(crate) fn shape(s: RouteShape) -> u8 {
        match s {
            RouteShape::None => 0,
            RouteShape::Ring => 1,
            RouteShape::PadRing => 2,
            RouteShape::BlockRing => 3,
            RouteShape::Stripe => 4,
            RouteShape::FollowPin => 5,
            RouteShape::IoWire => 6,
            RouteShape::CoreWire => 7,
            RouteShape::BlockWire => 8,
            RouteShape::BlockageWire => 9,
            RouteShape::FillWire => 10,
            RouteShape::FillWireOpc => 11,
            RouteShape::DrcFill => 12,
        }
    }

    pub(crate) fn shape_from(c: u8) -> Option<RouteShape> {
        RouteShape::ALL.into_iter().find(|s| shape(*s) == c)
    }

    pub(crate) fn form(f: SegForm) -> u8 {
        match f {
            SegForm::Path => 0,
            SegForm::Rect => 1,
            SegForm::Virtual => 2,
        }
    }

    pub(crate) fn form_from(c: u8) -> Option<SegForm> {
        [SegForm::Path, SegForm::Rect, SegForm::Virtual]
            .into_iter()
            .find(|f| form(*f) == c)
    }
}

/// The rule a route value broke (`DB0035`).
#[derive(thiserror::Error, Debug, Clone, PartialEq, Eq)]
pub enum RouteRule {
    /// A rectangle or virtual connection has a width.
    #[error("route rectangle or virtual connection has a width other than 0")]
    ShapeWidth,
    /// An extension is negative, or set on a rectangle or virtual connection.
    #[error("route extension is negative or set on a shape that is not a path")]
    Extension,
    /// A rectangle has its lower-left corner above or right of its upper-right corner.
    #[error("route rectangle is not normalised")]
    InvertedRect,
    /// A generated via definition has no cut rows or columns, or a fixed one has no rectangle.
    #[error("via definition has no cuts or no rectangles")]
    EmptyViaDef,
    /// A via definition name is used by a live definition already.
    #[error("via definition name is used already")]
    DuplicateViaDef,
    /// Regular wiring has a special wiring shape.
    #[error("regular wiring has a special wiring shape")]
    RegularShape,
    /// A virtual connection has a mask.
    #[error("virtual connection has a mask")]
    VirtualMask,
    /// A rectangle of a via definition has the mask number 0, or some of its cuts have a mask
    /// and others have none.
    #[error("via definition has the mask 0, or masks on some of its cuts only")]
    ViaDefMask,
    /// A gcell grid pattern has no line or a step below 1.
    #[error("gcell grid pattern has a count below 1 or a step below 1")]
    GcellGrid,
}

/// The checks of a segment row that both [`crate::Txn`] and the checkpoint reader run. The
/// rules of the older columns keep their shape errors (`DB0011`); the new ones are `DB0035`.
pub(crate) fn check_seg(s: &Seg) -> Result<(), DbError> {
    use crate::tables::NO_LAYER;
    let route = |r| Err(DbError::BadRoute(r));
    if s.layer.raw() == NO_LAYER {
        return Err(DbError::BadShape(ShapeRule::ReservedLayer));
    }
    if s.kind == RouteKind::Regular && s.shape != RouteShape::None {
        return route(RouteRule::RegularShape);
    }
    match s.form {
        SegForm::Path => {
            if s.a.x != s.b.x && s.a.y != s.b.y {
                return Err(DbError::BadShape(ShapeRule::DiagonalSeg));
            }
            if s.width < 1 {
                return Err(DbError::BadShape(ShapeRule::WidthBelowOne));
            }
            if s.ext_a.is_some_and(|e| e < 0) || s.ext_b.is_some_and(|e| e < 0) {
                return route(RouteRule::Extension);
            }
        }
        SegForm::Rect | SegForm::Virtual => {
            if s.width != 0 {
                return route(RouteRule::ShapeWidth);
            }
            if s.ext_a.is_some() || s.ext_b.is_some() {
                return route(RouteRule::Extension);
            }
            if s.form == SegForm::Rect && (s.a.x > s.b.x || s.a.y > s.b.y) {
                return route(RouteRule::InvertedRect);
            }
            if s.form == SegForm::Virtual && s.mask.is_some() {
                return route(RouteRule::VirtualMask);
            }
        }
    }
    Ok(())
}

/// The checks of a via row that do not need the other rows.
pub(crate) fn check_via(v: &Via) -> Result<(), DbError> {
    if v.kind == RouteKind::Regular && v.shape != RouteShape::None {
        return Err(DbError::BadRoute(RouteRule::RegularShape));
    }
    Ok(())
}

/// True when some of the `shapes` of a fixed via on its layer `cut` have a mask and others have
/// none. The reference has the cuts of a fixed via all with a mask or all without one (LEF/DEF
/// 6.0, Vias).
#[must_use]
pub fn part_masked(cut: LayerId, shapes: &[Shape]) -> bool {
    let mut cuts = shapes.iter().filter(|s| s.layer == cut);
    let first = cuts.next().map(|s| s.mask.is_some());
    cuts.any(|s| Some(s.mask.is_some()) != first)
}

/// The checks of a via definition row that do not need the other rows.
pub(crate) fn check_via_def(v: &ViaDef) -> Result<(), DbError> {
    use crate::tables::NO_LAYER;
    let layers = [v.bottom, v.cut, v.top]
        .into_iter()
        .chain(v.rects.iter().map(|s| s.layer));
    for l in layers {
        if l.raw() == NO_LAYER {
            return Err(DbError::BadShape(ShapeRule::ReservedLayer));
        }
    }
    if v.rects
        .iter()
        .any(|s| s.rect.lo.x > s.rect.hi.x || s.rect.lo.y > s.rect.hi.y)
    {
        return Err(DbError::BadRoute(RouteRule::InvertedRect));
    }
    if v.rects.iter().any(|s| s.mask == Some(0)) || part_masked(v.cut, &v.rects) {
        return Err(DbError::BadRoute(RouteRule::ViaDefMask));
    }
    match &v.params {
        Some(p) if p.rows == 0 || p.cols == 0 || !v.rects.is_empty() => {
            Err(DbError::BadRoute(RouteRule::EmptyViaDef))
        }
        None if v.rects.is_empty() => Err(DbError::BadRoute(RouteRule::EmptyViaDef)),
        _ => Ok(()),
    }
}

/// The checks of a gcell grid pattern.
pub(crate) fn check_gcell(count: u32, step: Dbu) -> Result<(), DbError> {
    if count < 1 || step < 1 {
        return Err(DbError::BadRoute(RouteRule::GcellGrid));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(x: Dbu, y: Dbu) -> Point {
        Point { x, y }
    }

    fn fixed_rect() -> Vec<Shape> {
        vec![Shape::unmasked(
            LayerId::new(1),
            Rect::new(p(-1, -1), p(1, 1)),
        )]
    }

    fn via(net: NetId, via: ViaRef) -> Via {
        Via {
            mask: craft_core::mask::ViaMask::NONE,
            net,
            via,
            at: p(5, 5),
            orient: Orient::N,
            kind: RouteKind::Regular,
            status: RouteStatus::Routed,
            shape: RouteShape::None,
        }
    }

    #[test]
    #[allow(clippy::many_single_char_names, reason = "short names of a test")]
    fn txn_route_calls_check_and_undo() {
        use crate::db::Db;
        let l = LayerId::new;
        let mut db = Db::new();
        let mut t = db.begin();
        let top = t.add_module("top");
        let n = t.add_net(crate::ROOT_SCOPE, "n", top).unwrap();
        let a = t
            .add_via_def("a", l(0), l(1), l(2), fixed_rect(), None)
            .unwrap();
        assert_eq!(
            t.add_via_def("a", l(0), l(1), l(2), fixed_rect(), None),
            Err(DbError::BadRoute(RouteRule::DuplicateViaDef))
        );
        assert_eq!(
            t.add_via_def("b", l(0), l(1), l(2), Vec::new(), None),
            Err(DbError::BadRoute(RouteRule::EmptyViaDef))
        );
        let v = t.add_via(via(n, ViaRef::Design(a))).unwrap();
        assert_eq!(
            t.delete_via_def(a),
            Err(DbError::ViaDefInUse { def: a, via: v })
        );
        // Regular wiring has no special wiring shape.
        assert_eq!(
            t.add_via(Via {
                shape: RouteShape::Ring,
                ..via(n, ViaRef::Design(a))
            }),
            Err(DbError::BadRoute(RouteRule::RegularShape))
        );
        // No library set: no library via exists.
        assert_eq!(
            t.add_via(via(n, ViaRef::Lib(0))),
            Err(DbError::UnknownLibVia(0))
        );
        assert_eq!(
            t.add_gcell_grid(TrackDir::X, 0, 0, 10),
            Err(DbError::BadRoute(RouteRule::GcellGrid))
        );
        assert_eq!(
            t.add_gcell_grid(TrackDir::Y, 0, 3, 0),
            Err(DbError::BadRoute(RouteRule::GcellGrid))
        );
        t.add_gcell_grid(TrackDir::Y, 0, 3, 7).unwrap();
        let e = t.add_seg(Seg {
            form: SegForm::Rect,
            width: 0,
            ..Seg::wire(n, l(1), p(4, 4), p(3, 9), 0)
        });
        assert_eq!(e, Err(DbError::BadRoute(RouteRule::InvertedRect)));
        let _ = t.commit("route");
        let d = db.snapshot().design;
        assert_eq!(
            (d.vias.len(), d.via_defs.len(), d.gcell_grid.len()),
            (1, 1, 1)
        );
        db.undo().unwrap();
        let d = db.snapshot().design;
        assert_eq!(
            (d.vias.len(), d.via_defs.len(), d.gcell_grid.len()),
            (0, 0, 0)
        );
    }

    /// Compaction drops dead via definitions, vias and grid patterns and remaps the
    /// definition each via names.
    #[test]
    #[allow(clippy::many_single_char_names, reason = "short names of a test")]
    fn compact_remaps_route_tables() {
        use crate::db::Db;
        let l = LayerId::new;
        let mut db = Db::new();
        let mut t = db.begin();
        let top = t.add_module("top");
        let n0 = t.add_net(crate::ROOT_SCOPE, "n0", top).unwrap();
        let n1 = t.add_net(crate::ROOT_SCOPE, "n1", top).unwrap();
        let gone = t
            .add_via_def("gone", l(0), l(1), l(2), fixed_rect(), None)
            .unwrap();
        let keep = t
            .add_via_def("keep", l(0), l(1), l(2), fixed_rect(), None)
            .unwrap();
        let v0 = t.add_via(via(n0, ViaRef::Design(keep))).unwrap();
        let v1 = t.add_via(via(n1, ViaRef::Design(keep))).unwrap();
        t.delete_via(v0).unwrap();
        t.delete_via_def(gone).unwrap();
        let g0 = t.add_gcell_grid(TrackDir::X, 0, 3, 7).unwrap();
        t.add_gcell_grid(TrackDir::Y, 1, 4, 8).unwrap();
        t.delete_gcell_grid(g0).unwrap();
        let _ = t.commit("route");
        let remap = db.compact().unwrap();
        assert_eq!(remap.via_defs, vec![None, Some(ViaDefId::new(0))]);
        assert_eq!(remap.vias, vec![None, Some(ViaId::new(0))]);
        assert_eq!(remap.gcell_grid, vec![None, Some(GcellGridId::new(0))]);
        let d = db.snapshot().design;
        let v = d.vias.row(ViaId::new(0));
        assert_eq!(v.via, ViaRef::Design(ViaDefId::new(0)));
        assert_eq!(v.net, n1);
        assert_eq!(*d.gcell_grid.start.get(0), 1);
        assert_eq!(v1.raw(), 1);
        let h = db.high_water();
        assert_eq!((h.vias, h.via_defs, h.gcell_grid), (1, 1, 1));
    }

    #[test]
    fn codes_round_trip() {
        for s in RouteShape::ALL {
            assert_eq!(codes::shape_from(codes::shape(s)), Some(s));
            if let Some(k) = s.keyword() {
                assert_eq!(RouteShape::from_keyword(k), Some(s));
            }
        }
        assert_eq!(codes::shape_from(13), None);
        assert_eq!(codes::kind_from(2), None);
        assert_eq!(codes::status_from(3), Some(RouteStatus::NoShield));
        assert_eq!(codes::status_from(4), None);
        assert_eq!(codes::form_from(3), None);
    }

    #[test]
    fn seg_rules() {
        let p = |x, y| Point { x, y };
        let base = Seg::wire(NetId::new(0), LayerId::new(0), p(0, 0), p(0, 9), 2);
        assert_eq!(check_seg(&base), Ok(()));
        let shape = DbError::BadShape;
        let route = DbError::BadRoute;
        let cases = [
            (
                Seg {
                    shape: RouteShape::Stripe,
                    ..base
                },
                route(RouteRule::RegularShape),
            ),
            (Seg { b: p(3, 9), ..base }, shape(ShapeRule::DiagonalSeg)),
            (Seg { width: 0, ..base }, shape(ShapeRule::WidthBelowOne)),
            (
                Seg {
                    ext_b: Some(-1),
                    ..base
                },
                route(RouteRule::Extension),
            ),
            (
                Seg {
                    form: SegForm::Rect,
                    ..base
                },
                route(RouteRule::ShapeWidth),
            ),
            (
                Seg {
                    form: SegForm::Virtual,
                    width: 0,
                    ext_a: Some(0),
                    ..base
                },
                route(RouteRule::Extension),
            ),
            (
                Seg {
                    form: SegForm::Rect,
                    width: 0,
                    a: p(5, 5),
                    b: p(4, 9),
                    ..base
                },
                route(RouteRule::InvertedRect),
            ),
            (
                Seg {
                    layer: LayerId::new(u32::MAX),
                    ..base
                },
                shape(ShapeRule::ReservedLayer),
            ),
        ];
        for (s, want) in cases {
            assert_eq!(check_seg(&s), Err(want));
        }
        let v = Seg {
            form: SegForm::Virtual,
            width: 0,
            b: p(7, 3),
            ..base
        };
        assert_eq!(check_seg(&v), Ok(()));
    }
}
