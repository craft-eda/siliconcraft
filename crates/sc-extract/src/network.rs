//! The graph of one net: nodes, resistors and the wires with the pieces between nodes.
//!
//! The database stores no connectivity. The nodes are the coordinates (per layer) of wire ends,
//! via points and the attach points of pins and ports; a wire is split where another node lies
//! on it, so a wire end on a wire is a junction. A wire end on nothing is a node like the
//! others. Everything is sorted, so the node numbering does not depend on the order of any
//! search.
//!
//! Connectivity comes from the real shapes, as in the antenna check of `sc-drc`: the rectangle
//! of a wire (the DEF extension rules, `sc_drc::extract::seg_rect_at`), of the pads of a via and
//! of the shapes of a pin. Touching shapes of one layer are joined (`pairs_within`), the pads of
//! one via and the ends of a virtual connection are joined, and the union-find of `sc-drc`
//! counts the pieces of the net. Where two touching wires do not meet on their centre lines (a
//! via off the centre of a wide wire, a path ending on the edge of a rectangle, a crossing),
//! the nearest points of the two centre lines are nodes and a resistor of 0 joins them.
//!
//! Wires of one net on one line (same layer, direction and coordinate) that overlap are merged
//! before the nodes are made: over the overlap the width is the widest of the wires, so the
//! overlap is one resistor and counts its capacitance once. Wires that only touch end to end
//! keep their own widths.
//!
//! A pin attaches to the wire or via pad of its net that touches one of its shapes on the same
//! layer (the nearest of them to the pin point); a pin that touches none is no node and gets a
//! diagnostic.
//!
//! The working set is the shapes, pins and vias of the one net: `O(n)` for `n` shapes, built
//! and dropped per net.

use std::collections::BTreeMap;

use sc_core::dsu::Dsu;
use sc_core::geom::{Dbu, Point, Rect, place_rect, turn_rect};
use sc_core::id::{LayerId, PinId, SegId, ViaId};
use sc_db::library::PinUse;
use sc_db::route_tables::{SegForm, ViaRef};
use sc_db::{Design, MasterRef, RcNode};
use sc_drc::antenna::union::{pairs_between, pairs_within};
use sc_drc::extract::{ViaShapes, seg_rect_at};

use crate::cap::mask_no;
use crate::model::{BAD_VALUE, ModelRun, Pad, ViaCut, usable};
use crate::{Issue, IssueKind, Tech};

/// A straight piece of metal: its centre line from `lo` to `hi` along its direction, at
/// `fixed` across it. A point (`lo == hi`) carries a via landing, a connection end, a square
/// patch or a path of length 0.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Wire {
    pub layer: LayerId,
    /// Along x (the centre line has a fixed y), else along y.
    pub horiz: bool,
    pub fixed: Dbu,
    pub lo: Dbu,
    pub hi: Dbu,
    /// The width across, in database units; 0 for a landing.
    pub width: Dbu,
    /// The mask, 0 for none.
    pub mask: u8,
    /// The metal of the shape, for the touch tests.
    pub rect: Rect,
}

impl Wire {
    fn ends(&self) -> [(Dbu, Dbu); 2] {
        if self.horiz {
            [(self.lo, self.fixed), (self.hi, self.fixed)]
        } else {
            [(self.fixed, self.lo), (self.fixed, self.hi)]
        }
    }

    /// The extent of the metal along the wire: the centre line reaches `lo..hi`, the metal
    /// reaches past it by the extensions of the path (half the width by default), so the
    /// metal is `width` longer than the centre line.
    pub(crate) fn reach(&self) -> (Dbu, Dbu) {
        let (a, b) = if self.horiz {
            (self.rect.lo.x, self.rect.hi.x)
        } else {
            (self.rect.lo.y, self.rect.hi.y)
        };
        (a.min(self.lo), b.max(self.hi))
    }

    fn is_point(&self) -> bool {
        self.lo == self.hi
    }

    /// The centre line as `(x0, x1, y0, y1)`.
    fn span(&self) -> (Dbu, Dbu, Dbu, Dbu) {
        if self.horiz {
            (self.lo, self.hi, self.fixed, self.fixed)
        } else {
            (self.fixed, self.fixed, self.lo, self.hi)
        }
    }

    /// The point of the centre line where a pin with the shape `r` and the point `c` attaches:
    /// the point nearest to `c` among the points inside `r`, or the end nearest to `r` when the
    /// centre line does not enter it.
    fn attach_point(&self, r: Rect, c: Point) -> Point {
        let along = |lo: Dbu, hi: Dbu, r0: Dbu, r1: Dbu, c: Dbu| {
            let (a, b) = (lo.max(r0), hi.min(r1));
            if a <= b {
                c.clamp(a, b)
            } else if hi < r0 {
                hi
            } else {
                lo
            }
        };
        if self.horiz {
            Point {
                x: along(self.lo, self.hi, r.lo.x, r.hi.x, c.x),
                y: self.fixed,
            }
        } else {
            Point {
                x: self.fixed,
                y: along(self.lo, self.hi, r.lo.y, r.hi.y, c.y),
            }
        }
    }
}

/// The nearest point of an interval `a` to an interval `b` and of `b` to `a`: one common
/// coordinate (the lowest) when they overlap.
fn near(a: (Dbu, Dbu), b: (Dbu, Dbu)) -> (Dbu, Dbu) {
    let (lo, hi) = (a.0.max(b.0), a.1.min(b.1));
    if lo <= hi {
        (lo, lo)
    } else if a.1 < b.0 {
        (a.1, b.0)
    } else {
        (a.0, b.1)
    }
}

/// The nearest points of the centre lines of two wires: the first on `a`, the second on `b`.
fn closest(a: &Wire, b: &Wire) -> (Point, Point) {
    let (ax0, ax1, ay0, ay1) = a.span();
    let (bx0, bx1, by0, by1) = b.span();
    let (px, qx) = near((ax0, ax1), (bx0, bx1));
    let (py, qy) = near((ay0, ay1), (by0, by1));
    (Point { x: px, y: py }, Point { x: qx, y: qy })
}

/// The piece of a wire between two neighbouring nodes.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Piece {
    /// The node at `c0`.
    pub a: u32,
    /// The node at `c1`.
    pub b: u32,
    /// The start along the wire.
    pub c0: Dbu,
    /// The end along the wire, above `c0`.
    pub c1: Dbu,
    /// Its resistor in [`Graph::res`].
    pub res: u32,
}

/// The network of one net before the capacitance: nodes, resistors, wires and their pieces.
pub(crate) struct Graph {
    pub nodes: Vec<RcNode>,
    pub res: Vec<(u32, u32, f64)>,
    pub wires: Vec<Wire>,
    /// The pieces of each wire in order along it; none for a point.
    pub pieces: Vec<Vec<Piece>>,
    /// The nodes of the points among the wires that have a width, by the index of the wire. Only
    /// for a wire model, as `pads`.
    pub points: BTreeMap<usize, u32>,
    /// The metal of the vias.
    pub pads: Vec<ViaPad>,
    /// The capacitance to ground in fF that the cuts of the vias add to a node.
    pub cuts: Vec<(u32, f64)>,
}

/// A rectangle of a via on one of its metal layers, with the node of the via there.
pub(crate) struct ViaPad {
    pub layer: LayerId,
    pub rect: Rect,
    pub node: u32,
}

/// A rectangle of a via definition: whether it is on the top layer, the rectangle and its mask.
type DefPad = (bool, Rect, u8);

/// The metal of the via definitions on their two metal layers, by the index of a `ViaRef`.
pub(crate) struct ViaMetal {
    lib: Vec<Vec<DefPad>>,
    design: Vec<Vec<DefPad>>,
}

impl ViaMetal {
    pub(crate) fn new(d: &Design, libs: &sc_db::LibSet) -> Self {
        let pads = |bottom: LayerId, top: LayerId, shapes: &[sc_db::library::Shape]| {
            shapes
                .iter()
                .filter(|s| s.layer == bottom || s.layer == top)
                .map(|s| {
                    let mask = s.mask.map_or(0, |m| u8::try_from(m).unwrap_or(u8::MAX));
                    (s.layer == top, s.rect, mask)
                })
                .collect()
        };
        let t = &d.via_defs;
        Self {
            lib: libs
                .vias()
                .iter()
                .map(|v| pads(v.bottom, v.top, &v.shapes))
                .collect(),
            design: (0..t.len())
                .map(|i| {
                    let shapes = t.shapes_of(i).unwrap_or_default();
                    pads(*t.bottom.get(i), *t.top.get(i), &shapes)
                })
                .collect(),
        }
    }

    /// The placed metal of a via: whether it is on the top layer, the rectangle and the mask. A
    /// mask of the via goes before that of its definition.
    pub(crate) fn of<'a>(
        &'a self,
        via: &sc_db::Via,
    ) -> impl Iterator<Item = (bool, Rect, u8)> + use<'a> {
        let (list, i) = match via.via {
            ViaRef::Lib(i) => (&self.lib, i),
            ViaRef::Design(id) => (&self.design, id.raw()),
        };
        let (orient, at) = (via.orient, via.at);
        let [bottom, top] = [via.mask.bottom(), via.mask.top()].map(mask_no);
        list.get(i as usize)
            .into_iter()
            .flatten()
            .filter_map(move |&(up, rect, mask)| {
                let own = if up { top } else { bottom };
                let rect = turn_rect(rect, orient, at)?;
                Some((up, rect, if own == 0 { mask } else { own }))
            })
    }
}

/// What the graph needs of a wire model: the model for the vias, and their metal.
#[derive(Clone, Copy)]
pub(crate) struct OfModel<'a> {
    pub run: ModelRun<'a>,
    pub metal: &'a ViaMetal,
    /// The via definitions of the library whose resistances stand in for the model.
    pub vias: &'a [sc_db::library::ViaDef],
}

/// The rectangles of the via definitions, by the index of a `ViaRef`.
pub(crate) struct ViaTables {
    pub lib: Vec<ViaShapes>,
    pub design: Vec<ViaShapes>,
}

/// An I/O pin of a net with a point.
pub(crate) struct PortPin {
    pub name: String,
    pub point: Point,
    pub layer: Option<LayerId>,
    pub rect: Rect,
}

/// The shapes and pins of one net.
pub(crate) struct NetShapes<'a> {
    pub design: &'a Design,
    pub tech: &'a Tech,
    pub via_tables: &'a ViaTables,
    pub segs: &'a [SegId],
    pub vias: &'a [ViaId],
    pub pins: &'a [PinId],
    pub ports: &'a [PortPin],
    /// The wire model of the run, `None` for the tables. With a model the wires get a
    /// resistance of 0 here, which `around::net_caps` replaces, and vias take that of the model.
    pub model: Option<OfModel<'a>>,
}

/// A node position: layer and point. Its order is the order of the node numbers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Key {
    layer: u32,
    x: Dbu,
    y: Dbu,
}

/// A via as it is used: its two metal layers, the pads on them and its resistance.
struct ViaUse {
    bottom: LayerId,
    top: LayerId,
    at: Point,
    r: f64,
    /// The capacitance of its cuts in fF, from a wire model.
    cut_ff: f64,
    /// The pad on the bottom and on the top layer.
    pads: [Rect; 2],
    /// The metal on both layers; empty for the tables.
    metal: Vec<(bool, Rect)>,
}

fn at_layer(layer: LayerId, p: Point) -> Key {
    Key {
        layer: layer.raw(),
        x: p.x,
        y: p.y,
    }
}

fn point_rect(p: Point) -> Rect {
    Rect { lo: p, hi: p }
}

fn wire_rect(horiz: bool, fixed: Dbu, width: Dbu, lo: Dbu, hi: Dbu) -> Rect {
    let half_lo = width / 2;
    let half_hi = width - half_lo;
    let (a, b) = (fixed.saturating_sub(half_lo), fixed.saturating_add(half_hi));
    if horiz {
        Rect {
            lo: Point { x: lo, y: a },
            hi: Point { x: hi, y: b },
        }
    } else {
        Rect {
            lo: Point { x: a, y: lo },
            hi: Point { x: b, y: hi },
        }
    }
}

/// The wire of a route segment, or `None` for a virtual connection and a segment that cannot
/// be used.
#[allow(
    clippy::many_single_char_names,
    reason = "the corners and sides of a rectangle"
)]
pub(crate) fn wire_of(d: &Design, seg: SegId) -> Result<Option<Wire>, ()> {
    let s = d.segs.row(seg);
    let (a, b) = (s.a, s.b);
    let layer = s.layer;
    let make = |horiz: bool, fixed: Dbu, lo: Dbu, hi: Dbu, width: Dbu| {
        let rect =
            seg_rect_at(d, seg.raw()).unwrap_or_else(|| wire_rect(horiz, fixed, width, lo, hi));
        Wire {
            layer,
            horiz,
            fixed,
            lo,
            hi,
            width,
            mask: mask_no(s.mask),
            rect,
        }
    };
    match s.form {
        SegForm::Virtual => Ok(None),
        SegForm::Path => {
            if a.y == b.y {
                Ok(Some(make(true, a.y, a.x.min(b.x), a.x.max(b.x), s.width)))
            } else if a.x == b.x {
                Ok(Some(make(false, a.x, a.y.min(b.y), a.y.max(b.y), s.width)))
            } else {
                Err(())
            }
        }
        SegForm::Rect => {
            // The centre line of the long side, shortened by half the short side at each end
            // (the ends of a path of that width reach as far as the rectangle).
            let (w, h) = (
                i64::from(b.x) - i64::from(a.x),
                i64::from(b.y) - i64::from(a.y),
            );
            if w < 0 || h < 0 {
                return Err(());
            }
            let mid =
                |l: Dbu, u: Dbu| Dbu::try_from(i64::midpoint(i64::from(l), i64::from(u))).ok();
            let half = |v: i64| Dbu::try_from(v / 2).ok();
            let wide = w >= h;
            if wide {
                let (Some(fixed), Some(e), Some(width)) =
                    (mid(a.y, b.y), half(h), Dbu::try_from(h).ok())
                else {
                    return Err(());
                };
                let (lo, hi) = (a.x + e, (b.x - e).max(a.x + e));
                Ok(Some(make(true, fixed, lo, hi, width)))
            } else {
                let (Some(fixed), Some(e), Some(width)) =
                    (mid(a.x, b.x), half(w), Dbu::try_from(w).ok())
                else {
                    return Err(());
                };
                let (lo, hi) = (a.y + e, (b.y - e).max(a.y + e));
                Ok(Some(make(false, fixed, lo, hi, width)))
            }
        }
    }
}

fn point_wire(layer: LayerId, p: Point, rect: Rect) -> Wire {
    Wire {
        layer,
        horiz: true,
        fixed: p.y,
        lo: p.x,
        hi: p.x,
        width: 0,
        mask: 0,
        rect,
    }
}

/// The cuts among the rectangles of a via definition, placed by `place`.
fn placed_cuts(
    d: &Design,
    via: ViaRef,
    shapes: Option<&Vec<(u16, Rect)>>,
    place: impl Fn(Rect) -> Option<Rect>,
) -> Vec<Rect> {
    let cut = match via {
        ViaRef::Lib(i) => d
            .libs
            .as_ref()
            .and_then(|l| l.vias().get(i as usize))
            .map(|v| v.cut),
        ViaRef::Design(id) => Some(d.via_defs.row(id).cut),
    };
    shapes
        .into_iter()
        .flatten()
        .filter(|s| cut.is_some_and(|c| c.raw() == u32::from(s.0)))
        .filter_map(|s| place(s.1))
        .collect()
}

/// The question about a via: its first cut. `cuts` and `pads` are placed shapes. A definition without cut
/// shapes is asked for without a size and counts as one cut at the via point `at`.
fn via_cut(tech: &Tech, below: u8, at: Point, cuts: &[Rect], pads: [Rect; 2]) -> ViaCut {
    let first = cuts.first();
    // Twice the centre, to stay in whole units.
    let centre = first.map_or((2 * i64::from(at.x), 2 * i64::from(at.y)), |c| {
        (
            i64::from(c.lo.x) + i64::from(c.hi.x),
            i64::from(c.lo.y) + i64::from(c.hi.y),
        )
    });
    let ends = |a: Dbu, b: Dbu, c: i64| [a, b].map(|v| tech.um(2 * i64::from(v) - c) / 2.0);
    ViaCut {
        below,
        size_um: first.map(|c| {
            [(c.lo.x, c.hi.x), (c.lo.y, c.hi.y)].map(|(a, b)| tech.um(i64::from(b) - i64::from(a)))
        }),
        pads: pads.map(|p| Pad {
            x: ends(p.lo.x, p.hi.x, centre.0),
            y: ends(p.lo.y, p.hi.y, centre.1),
        }),
    }
}

/// The resistance of a via from the model: that of its first cut, over the number of cuts.
fn model_via(run: ModelRun<'_>, cut: &ViaCut, cuts: usize) -> Result<f64, &'static str> {
    #[allow(clippy::cast_precision_loss, reason = "a cut count is small")]
    match run.model.via_res(cut, run.temp_c) {
        Ok(r) if usable(r) => Ok(r / cuts.max(1) as f64),
        Ok(_) => Err(BAD_VALUE),
        Err(e) => Err(e.reason),
    }
}

/// The capacitance of the cuts of the via `name` from the model: 0 for one that says nothing about cuts, and
/// with an issue where it has no answer.
fn cut_walls(run: ModelRun<'_>, cut: &ViaCut, name: &str, issues: &mut Vec<Issue>) -> f64 {
    let why = match run.model.cut_cap(cut) {
        Ok(None) => return 0.0,
        Ok(Some(c)) if usable(c) => return c,
        Ok(Some(_)) => BAD_VALUE,
        Err(e) => e.reason,
    };
    let what = format!("via {name}: {why}");
    issues.push(Issue::new(IssueKind::ModelNoCut, what));
    0.0
}

/// The definition of a via: its layers, its resistance from the library, its
/// name and its shapes.
struct ViaParts<'a> {
    bottom: LayerId,
    top: LayerId,
    r: Option<f64>,
    name: String,
    shapes: Option<&'a Vec<(u16, Rect)>>,
}

/// What the definition of a via says, or `None` when it is not there.
fn via_parts<'a>(input: &NetShapes<'a>, via: ViaRef) -> Option<ViaParts<'a>> {
    let d = input.design;
    let tech = input.tech;
    let (bottom, top, r, name, shapes) = match via {
        ViaRef::Lib(i) => {
            let def = d.libs.as_ref()?.vias().get(i as usize)?;
            let of_corner = input.model.and_then(|m| m.vias.get(i as usize));
            let of_corner = of_corner.filter(|v| v.name == def.name);
            (
                def.bottom,
                def.top,
                of_corner.map_or(def.r_kohm, |v| v.r_kohm),
                def.name.clone(),
                input
                    .via_tables
                    .lib
                    .get(i as usize)
                    .and_then(Option::as_ref),
            )
        }
        ViaRef::Design(id) => {
            if id.raw() >= d.via_defs.len() || !d.via_defs.is_alive(id) {
                return None;
            }
            let def = d.via_defs.row(id);
            let cuts = d
                .via_defs
                .shapes_of(id.raw())
                .map(|s| s.iter().filter(|s| s.layer == def.cut).count())
                .filter(|&n| n > 0)
                .or_else(|| {
                    def.params.map(|p| {
                        usize::try_from(u64::from(p.rows) * u64::from(p.cols)).unwrap_or(1)
                    })
                })
                .unwrap_or(1);
            let per_cut = tech.layers.get(def.cut.index()).and_then(|l| l.via_r);
            #[allow(clippy::cast_precision_loss, reason = "a cut count is small")]
            let r = per_cut.map(|r| r / cuts.max(1) as f64);
            (
                def.bottom,
                def.top,
                r,
                d.names.get(def.name.raw()).to_string(),
                input
                    .via_tables
                    .design
                    .get(id.raw() as usize)
                    .and_then(Option::as_ref),
            )
        }
    };
    Some(ViaParts {
        bottom,
        top,
        r,
        name,
        shapes,
    })
}

/// The two layers, the pads, the point and the resistance of a via, or `None` when its
/// definition is not there.
fn via_use(input: &NetShapes<'_>, via: ViaId, issues: &mut Vec<Issue>) -> Option<ViaUse> {
    let d = input.design;
    let tech = input.tech;
    let v = d.vias.row(via);
    let ViaParts {
        bottom,
        top,
        r: own_r,
        name,
        shapes,
    } = via_parts(input, v.via)?;
    if bottom.index() >= tech.layers.len() || top.index() >= tech.layers.len() {
        return None;
    }
    // The pad of a layer: the box of the via rectangles on it, turned to the via, and the via
    // point. A via definition without rectangles has the point only.
    let pad = |layer: LayerId| -> Rect {
        let mut r = point_rect(v.at);
        for &(l, rect) in shapes.into_iter().flatten() {
            if u32::from(l) == layer.raw()
                && let Some(q) = turn_rect(rect, v.orient, v.at)
            {
                r = r.union(&q);
            }
        }
        r
    };
    let pads = [pad(bottom), pad(top)];
    let cuts = placed_cuts(d, v.via, shapes, |r| turn_rect(r, v.orient, v.at));
    let below = tech.layers[bottom.index()].metal;
    let of_model = input.model.map(|m| {
        let cut = via_cut(tech, below.unwrap_or(0), v.at, &cuts, pads);
        let r = below.ok_or("the layer below has no metal number");
        let r = r.and_then(|_| model_via(m.run, &cut, cuts.len()));
        (r, cut_walls(m.run, &cut, &name, issues))
    });
    let (of_model, cut_ff) = of_model.map_or((None, 0.0), |(r, c)| (Some(r), c));
    let own_r = match of_model {
        None => own_r,
        Some(Ok(r)) => Some(r),
        Some(Err(why)) => {
            let what = format!("via {name}: {why}");
            issues.push(Issue::new(IssueKind::ModelNoVia, what));
            own_r
        }
    };
    let r = own_r.unwrap_or_else(|| {
        issues.push(Issue::new(IssueKind::NoViaR, format!("via {name}")));
        0.0
    });
    Some(ViaUse {
        bottom,
        top,
        at: v.at,
        r,
        cut_ff,
        pads,
        metal: input
            .model
            .map(|m| m.metal.of(&v).map(|(up, rect, _)| (up, rect)).collect())
            .unwrap_or_default(),
    })
}

fn f(v: Dbu) -> f64 {
    f64::from(v)
}

/// The wires, connection ends and vias of the net.
struct Collected {
    wires: Vec<Wire>,
    links: Vec<(LayerId, Point, Point)>,
    via_uses: Vec<ViaUse>,
}

fn collect(input: &NetShapes<'_>, issues: &mut Vec<Issue>) -> Collected {
    let d = input.design;
    let tech = input.tech;
    let mut wires: Vec<Wire> = Vec::new();
    let mut links: Vec<(LayerId, Point, Point)> = Vec::new();
    for &seg in input.segs {
        let layer = *d.segs.layer.get(seg.raw());
        if layer.index() >= tech.layers.len() {
            issues.push(Issue::new(IssueKind::SkippedSeg, String::new()));
            continue;
        }
        match wire_of(d, seg) {
            Ok(Some(w)) => wires.push(w),
            Ok(None) => {
                let s = d.segs.row(seg);
                links.push((layer, s.a, s.b));
            }
            Err(()) => issues.push(Issue::new(IssueKind::SkippedSeg, String::new())),
        }
    }
    let mut via_uses = Vec::new();
    for &via in input.vias {
        match via_use(input, via, issues) {
            Some(u) => via_uses.push(u),
            None => issues.push(Issue::new(IssueKind::SkippedSeg, String::new())),
        }
    }
    Collected {
        wires,
        links,
        via_uses,
    }
}

/// The overlapping wires of one cluster on one line as pieces of the widest width, with the
/// lowest mask of the wires of that width. `by_mask` also cuts where only the mask changes.
fn merge_cluster(c: &[Wire], by_mask: bool, out: &mut Vec<Wire>) {
    let first = c[0];
    let mut cuts: Vec<Dbu> = c.iter().flat_map(|w| [w.lo, w.hi]).collect();
    cuts.sort_unstable();
    cuts.dedup();
    let along = |w: &Wire| {
        if w.horiz {
            (w.rect.lo.x, w.rect.hi.x)
        } else {
            (w.rect.lo.y, w.rect.hi.y)
        }
    };
    let reach_lo = c.iter().map(|w| along(w).0).min().unwrap_or(first.lo);
    let reach_hi = c.iter().map(|w| along(w).1).max().unwrap_or(first.hi);
    // (lo, hi, width, mask), equal neighbours joined.
    let mut pieces: Vec<(Dbu, Dbu, Dbu, u8)> = Vec::new();
    for p in cuts.windows(2) {
        let Some((width, std::cmp::Reverse(mask))) = c
            .iter()
            .filter(|w| w.lo <= p[0] && p[1] <= w.hi)
            .map(|w| (w.width, std::cmp::Reverse(w.mask)))
            .max()
        else {
            continue;
        };
        match pieces.last_mut() {
            Some(last) if last.1 == p[0] && last.2 == width && (last.3 == mask || !by_mask) => {
                last.1 = p[1];
            }
            _ => pieces.push((p[0], p[1], width, mask)),
        }
    }
    let n = pieces.len();
    for (k, &(lo, hi, width, mask)) in pieces.iter().enumerate() {
        let r0 = if k == 0 { reach_lo.min(lo) } else { lo };
        let r1 = if k + 1 == n { reach_hi.max(hi) } else { hi };
        out.push(Wire {
            layer: first.layer,
            horiz: first.horiz,
            fixed: first.fixed,
            lo,
            hi,
            width,
            mask,
            rect: wire_rect(first.horiz, first.fixed, width, r0, r1),
        });
    }
}

/// Merges the overlapping wires on one line. The result is sorted by value, so it does not
/// depend on the order of the segments.
fn merge_collinear(wires: Vec<Wire>, by_mask: bool) -> Vec<Wire> {
    let (mut segs, points): (Vec<Wire>, Vec<Wire>) = wires.into_iter().partition(|w| w.lo < w.hi);
    segs.sort_by_key(|w| (w.layer.raw(), w.horiz, w.fixed, w.lo, w.hi, w.width));
    let mut out = Vec::with_capacity(segs.len() + points.len());
    let mut i = 0;
    while i < segs.len() {
        let w = segs[i];
        let mut j = i + 1;
        let mut hi = w.hi;
        while j < segs.len()
            && (segs[j].layer, segs[j].horiz, segs[j].fixed) == (w.layer, w.horiz, w.fixed)
            && segs[j].lo < hi
        {
            hi = hi.max(segs[j].hi);
            j += 1;
        }
        if j == i + 1 {
            out.push(w);
        } else {
            merge_cluster(&segs[i..j], by_mask, &mut out);
        }
        i = j;
    }
    out.extend(points);
    out
}

/// The name of a pin for a diagnostic.
fn pin_name(d: &Design, pin: PinId) -> String {
    let inst = d.pins.inst.get(pin.raw()).raw();
    format!(
        "pin {}",
        sc_core::hier_name::object(
            &d.inst_name(inst),
            d.names.get(d.pins.port.get(pin.raw()).raw())
        )
    )
}

/// The library pin of an instance pin: the master and the index of the pin in it.
fn master_pin(d: &Design, pin: PinId) -> Option<(&sc_db::library::Master, usize)> {
    let raw = pin.raw();
    let inst = d.pins.inst.get(raw).raw();
    let MasterRef::LibCell(cell) = *d.insts.master.get(inst) else {
        return None;
    };
    let libs = d.libs.as_ref()?;
    if cell.raw() >= libs.cell_count() {
        return None;
    }
    let master = libs.master(cell);
    let name: &str = d.names.get(d.pins.port.get(raw).raw());
    let ix = master.pins.iter().position(|p| p.name == name)?;
    Some((master, ix))
}

/// The placed shapes of an instance pin on their layers.
fn pin_rects(d: &Design, pin: PinId) -> Vec<(LayerId, Rect)> {
    let Some((master, ix)) = master_pin(d, pin) else {
        return Vec::new();
    };
    let inst = d.pins.inst.get(pin.raw()).raw();
    let at = Point {
        x: *d.insts.x.get(inst),
        y: *d.insts.y.get(inst),
    };
    let orient = *d.insts.orient.get(inst);
    master.pins[ix]
        .shapes
        .iter()
        .filter_map(|s| Some((s.layer, place_rect(s.rect, master.size, orient, at)?)))
        .collect()
}

/// True when a pin of the net is a power or ground pin of its cell.
pub(crate) fn is_supply(d: &Design, pins: &[PinId]) -> bool {
    pins.iter().any(|&p| {
        master_pin(d, p)
            .is_some_and(|(m, ix)| matches!(m.pins[ix].use_, PinUse::Power | PinUse::Ground))
    })
}

/// A pin or I/O pin to attach: its point and its shapes.
struct PinAt {
    pin: Option<PinId>,
    point: Point,
    rects: Vec<(LayerId, Rect)>,
    /// The name for a diagnostic.
    name: String,
}

/// Builds the graph of a net, or `None` when it has no usable shape.
#[allow(
    clippy::too_many_lines,
    reason = "the steps of one construction, in order"
)]
pub(crate) fn build(input: &NetShapes<'_>, issues: &mut Vec<Issue>) -> Option<Graph> {
    let Collected {
        wires: seg_wires,
        links,
        via_uses,
    } = collect(input, issues);
    let design = input.design;
    let tech = input.tech;
    let mut wires = merge_collinear(seg_wires, input.model.is_some());
    let n_wires = wires.len();
    // Landings and connection ends are points, so every node lies on a wire.
    for u in &via_uses {
        wires.push(point_wire(u.bottom, u.at, u.pads[0]));
        wires.push(point_wire(u.top, u.at, u.pads[1]));
    }
    for &(layer, a, b) in &links {
        wires.push(point_wire(layer, a, point_rect(a)));
        wires.push(point_wire(layer, b, point_rect(b)));
    }
    if wires.is_empty() {
        return None;
    }

    let mut keys: Vec<Key> = wires
        .iter()
        .flat_map(|w| w.ends().map(|(x, y)| at_layer(w.layer, Point { x, y })))
        .collect();

    // The pieces of the net: shapes that touch on a layer are joined, the pads of a via and the
    // ends of a connection are joined.
    let mut parent: Dsu = Dsu::new(wires.len());
    let mut order: Vec<usize> = (0..wires.len()).collect();
    order.sort_by_key(|&i| (wires[i].layer.raw(), i));
    let rects: Vec<Rect> = order.iter().map(|&i| wires[i].rect).collect();
    // The positions of `order` of each layer.
    let mut layer_runs: Vec<(LayerId, usize, usize)> = Vec::new();
    for (k, &i) in order.iter().enumerate() {
        match layer_runs.last_mut() {
            Some(run) if run.0 == wires[i].layer => run.2 = k + 1,
            _ => layer_runs.push((wires[i].layer, k, k + 1)),
        }
    }
    // Joins of 0 ohm between nodes of touching shapes that do not meet on their centre lines.
    let mut overlap_links: Vec<(Key, Key)> = Vec::new();
    let id = |i: usize| u32::try_from(i).unwrap_or(0);
    // The touching pairs, in a fixed order.
    let mut touching: Vec<(usize, usize)> = Vec::new();
    for &(_, run_lo, run_hi) in &layer_runs {
        pairs_within(&rects[run_lo..run_hi], |ia, ib| {
            let (wa, wb) = (order[run_lo + ia], order[run_lo + ib]);
            touching.push((wa.min(wb), wa.max(wb)));
        });
    }
    touching.sort_unstable();
    touching.dedup();
    // Vias and connections join first, so that a touching pair is a link only where the rest
    // of the wiring does not join the two already (a resistor loop is not a tree).
    for k in 0..via_uses.len() {
        parent.union(id(n_wires + 2 * k), id(n_wires + 2 * k + 1));
    }
    for k in 0..links.len() {
        let base = n_wires + 2 * via_uses.len() + 2 * k;
        parent.union(id(base), id(base + 1));
    }
    // First the pairs that share a node (no resistor needed), then the pairs that do not, in
    // order: a pair is a link only where nothing joined the two before.
    let mut apart: Vec<(usize, usize, Point, Point)> = Vec::new();
    for &(wa, wb) in &touching {
        let layer = wires[wa].layer;
        let (pa, pb) = closest(&wires[wa], &wires[wb]);
        keys.push(at_layer(layer, pa));
        keys.push(at_layer(layer, pb));
        if pa == pb {
            parent.union(id(wa), id(wb));
        } else {
            apart.push((wa, wb, pa, pb));
        }
    }
    for (wa, wb, pa, pb) in apart {
        let layer = wires[wa].layer;
        let (ra, rb) = (parent.find(id(wa)), parent.find(id(wb)));
        if ra != rb {
            parent.union(ra, rb);
            overlap_links.push((at_layer(layer, pa), at_layer(layer, pb)));
        }
    }

    // Pins and ports attach to a wire or pad of the net that touches one of their shapes on its
    // layer.
    let mut targets: Vec<PinAt> = Vec::new();
    for &pin in input.pins {
        match design.pin_point(pin) {
            Ok(point) => targets.push(PinAt {
                pin: Some(pin),
                point,
                rects: pin_rects(design, pin),
                name: pin_name(design, pin),
            }),
            Err(_) => issues.push(
                Issue::new(IssueKind::NoPoint, String::new()).with_detail(pin_name(design, pin)),
            ),
        }
    }
    for p in input.ports {
        targets.push(PinAt {
            pin: None,
            point: p.point,
            rects: p.layer.map(|l| (l, p.rect)).into_iter().collect(),
            name: format!("I/O pin of port {}", p.name),
        });
    }
    // The shapes of the pins by layer, against the shapes of the wires of that layer.
    let mut shapes: Vec<(u32, usize, Rect)> = targets
        .iter()
        .enumerate()
        .flat_map(|(t, p)| p.rects.iter().map(move |&(l, r)| (l.raw(), t, r)))
        .collect();
    shapes.sort_by_key(|s| (s.0, s.1));
    // The wires and pads that touch a shape of each target: squared distance from the point,
    // layer, wire, attach point.
    let mut cands: Vec<Vec<(i64, u32, usize, Point)>> = vec![Vec::new(); targets.len()];
    let mut s0 = 0;
    while s0 < shapes.len() {
        let layer = shapes[s0].0;
        let s1 = s0 + shapes[s0..].iter().take_while(|s| s.0 == layer).count();
        if let Some(&(run_layer, run_lo, run_hi)) = layer_runs.iter().find(|r| r.0.raw() == layer) {
            let pr: Vec<Rect> = shapes[s0..s1].iter().map(|s| s.2).collect();
            pairs_between(&pr, &rects[run_lo..run_hi], |ip, iw| {
                let (t, r) = (shapes[s0 + ip].1, shapes[s0 + ip].2);
                let wi = order[run_lo + iw];
                let at = wires[wi].attach_point(r, targets[t].point);
                let (dx, dy) = (
                    i64::from(at.x) - i64::from(targets[t].point.x),
                    i64::from(at.y) - i64::from(targets[t].point.y),
                );
                cands[t].push((dx * dx + dy * dy, run_layer.raw(), wi, at));
            });
        }
        s0 = s1;
    }
    // The pin takes the nearest of them. The metal of the pin also joins the others: where
    // that joins pieces that are not joined yet, a resistor of 0 is the join (so the network
    // stays a tree where the wires already join them).
    let mut attached: Vec<(Option<PinId>, Key)> = Vec::new();
    for (t, c) in targets.iter().zip(&mut cands) {
        c.sort_unstable_by_key(|c| (c.0, c.1, c.2));
        let key_of = |c: &(i64, u32, usize, Point)| Key {
            layer: c.1,
            x: c.3.x,
            y: c.3.y,
        };
        let Some(first) = c.first() else {
            if t.rects.is_empty() {
                issues.push(
                    Issue::new(IssueKind::NoShape, String::new()).with_detail(t.name.clone()),
                );
                continue;
            }
            issues
                .push(Issue::new(IssueKind::PinOffWire, String::new()).with_detail(t.name.clone()));
            continue;
        };
        let key = key_of(first);
        keys.push(key);
        attached.push((t.pin, key));
        // An I/O pin has a node at its own point, which a reader (the timer, a SPEF file) looks
        // for; where the wire does not reach it, the node is joined to the wire by a resistor
        // of 0.
        if t.pin.is_none() {
            let at = Key {
                layer: key.layer,
                x: t.point.x,
                y: t.point.y,
            };
            if at != key {
                keys.push(at);
                overlap_links.push((key, at));
            }
        }
        for other in &c[1..] {
            let (ra, rb) = (parent.find(id(first.2)), parent.find(id(other.2)));
            if ra != rb {
                parent.union(ra, rb);
                keys.push(key_of(other));
                overlap_links.push((key, key_of(other)));
            }
        }
    }

    keys.sort_unstable();
    keys.dedup();
    let index_of = |k: Key| {
        keys.binary_search(&k)
            .ok()
            .and_then(|i| u32::try_from(i).ok())
    };

    let mut nodes: Vec<RcNode> = keys
        .iter()
        .map(|k| RcNode {
            pin: None,
            at: Point { x: k.x, y: k.y },
            layer: Some(LayerId::new(k.layer)),
        })
        .collect();
    let mut res: Vec<(u32, u32, f64)> = Vec::new();
    // A pin takes the node at its point; a second pin there gets a node of its own, joined by
    // a resistor of 0.
    for &(pin, key) in &attached {
        let (Some(pin), Some(i)) = (pin, index_of(key)) else {
            continue;
        };
        if nodes[i as usize].pin.is_none() {
            nodes[i as usize].pin = Some(pin);
        } else {
            let extra = u32::try_from(nodes.len()).ok()?;
            let base = nodes[i as usize];
            nodes.push(RcNode {
                pin: Some(pin),
                ..base
            });
            res.push((i, extra, 0.0));
        }
    }

    // The keys of each wire: by (layer, x, y) for a vertical one and by (layer, y, x) for a
    // horizontal one.
    let mut by_y: Vec<(u32, Dbu, Dbu, u32)> = keys
        .iter()
        .enumerate()
        .filter_map(|(i, k)| Some((k.layer, k.y, k.x, u32::try_from(i).ok()?)))
        .collect();
    by_y.sort_unstable();
    let mut pieces: Vec<Vec<Piece>> = vec![Vec::new(); wires.len()];
    for (wi, w) in wires.iter().enumerate().take(n_wires) {
        if w.is_point() {
            continue;
        }
        let on: Vec<(Dbu, u32)> = if w.horiz {
            let from = by_y.partition_point(|e| (e.0, e.1, e.2) < (w.layer.raw(), w.fixed, w.lo));
            by_y[from..]
                .iter()
                .take_while(|e| (e.0, e.1, e.2) <= (w.layer.raw(), w.fixed, w.hi))
                .map(|e| (e.2, e.3))
                .collect()
        } else {
            let from =
                keys.partition_point(|k| (k.layer, k.x, k.y) < (w.layer.raw(), w.fixed, w.lo));
            keys[from..]
                .iter()
                .enumerate()
                .take_while(|(_, k)| (k.layer, k.x, k.y) <= (w.layer.raw(), w.fixed, w.hi))
                .filter_map(|(j, k)| Some((k.y, u32::try_from(from + j).ok()?)))
                .collect()
        };
        let layer = &tech.layers[w.layer.index()];
        // The rules give one value per um for the layer (no width term); a wire wider than the
        // default width has the resistance of the default width times the width ratio. Without
        // a rules value the library gives the resistance for every width.
        let (r_per_um, scale) = if input.model.is_some() {
            (0.0, 1.0)
        } else if let Some(r) = layer.res_rules {
            let wider = w.width > layer.width && layer.width > 0;
            (
                r,
                if wider {
                    f(layer.width) / f(w.width)
                } else {
                    1.0
                },
            )
        } else {
            let r = layer.r_per_um.unwrap_or_else(|| {
                issues.push(Issue::new(IssueKind::NoLayerR, layer.name.clone()));
                0.0
            });
            let scale = if w.width > 0 && layer.width > 0 {
                f(layer.width) / f(w.width)
            } else {
                1.0
            };
            (r, scale)
        };
        // The end pieces carry the extensions of the wire: its metal is `reach` long.
        let (reach_lo, reach_hi) = w.reach();
        let last = on.len().saturating_sub(2);
        for (k, pair) in on.windows(2).enumerate() {
            let ((c0, a), (c1, b)) = (pair[0], pair[1]);
            let mut len = c1 - c0;
            if k == 0 {
                len += w.lo - reach_lo;
            }
            if k == last {
                len += reach_hi - w.hi;
            }
            let um = f(len) / 1000.0;
            let at = u32::try_from(res.len()).ok()?;
            res.push((a, b, um * r_per_um * scale));
            pieces[wi].push(Piece {
                a,
                b,
                c0,
                c1,
                res: at,
            });
        }
    }
    let mut cuts = Vec::new();
    for u in &via_uses {
        let (Some(a), Some(b)) = (
            index_of(at_layer(u.bottom, u.at)),
            index_of(at_layer(u.top, u.at)),
        ) else {
            continue;
        };
        if a != b {
            res.push((a, b, u.r));
        }
        if u.cut_ff > 0.0 {
            cuts.extend([a, b].map(|n| (n, u.cut_ff / 2.0)));
        }
    }
    let link_keys = links
        .iter()
        .map(|&(layer, p, q)| (at_layer(layer, p), at_layer(layer, q)));
    for (ka, kb) in link_keys.chain(overlap_links.iter().copied()) {
        if let (Some(a), Some(b)) = (index_of(ka), index_of(kb))
            && a != b
        {
            res.push((a, b, 0.0));
        }
    }

    // One piece or more: the roots of the union-find over the shapes.
    let mut roots: Vec<u32> = (0..wires.len()).map(|i| parent.find(id(i))).collect();
    roots.sort_unstable();
    roots.dedup();
    if roots.len() > 1 {
        issues.push(
            Issue::new(IssueKind::Split, String::new())
                .with_detail(format!("{} pieces", roots.len())),
        );
    }
    let (mut points, mut pads) = (BTreeMap::new(), Vec::new());
    if input.model.is_some() {
        for (i, w) in wires.iter().enumerate().take(n_wires) {
            if w.is_point()
                && let (x, y) = w.ends()[0]
                && let Some(node) = index_of(at_layer(w.layer, Point { x, y }))
            {
                points.insert(i, node);
            }
        }
        for u in &via_uses {
            for &(up, rect) in &u.metal {
                let layer = if up { u.top } else { u.bottom };
                if tech.layers[layer.index()].metal.is_some()
                    && let Some(node) = index_of(at_layer(layer, u.at))
                {
                    pads.push(ViaPad { layer, rect, node });
                }
            }
        }
    }
    Some(Graph {
        nodes,
        res,
        wires,
        pieces,
        points,
        pads,
        cuts,
    })
}
