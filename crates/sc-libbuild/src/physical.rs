//! Layers, sites and cell geometry from LEF.
//!
//! A missing value gives a diagnostic: `LB0018` when the value is required, `LB0020` (note)
//! when the LEF/DEF 5.7 reference publishes a default, `LB0019` (warning) when the reference
//! states none and a value is assumed. A valid value the compiled library has no exact form
//! for is mapped to the closest one with an `LB0037` note.

use std::collections::HashSet;

use craft_api::diag::Diagnostic;
use craft_core::geom::{Dbu, Orient, Point, Rect};
use craft_core::id::{FootprintId, LayerId, SiteId};
use craft_core::units::DbuPerMicron;
use craft_db::library::{
    ClassSub, Direction, Foreign, Layer, LayerKind, Master, MasterClass, MasterFrame, MasterIo,
    MasterPin, PinDirection, PinUse, Shape, Site, SiteClass, Symmetry,
};
use craft_format::Span;
use craft_lef::{Lef, Macro, Pin, Stmts};

use crate::codes::{
    LB0002, LB0005, LB0006, LB0007, LB0011, LB0013, LB0016, LB0018, LB0019, LB0020, LB0037, LB0041,
    LB0060, LB0072, LB0073, LB0088, LB0089, LB0100, LB0105, LB0106, LB0156,
};
use crate::ctx::Ctx;
use crate::techrc::TechRc;

/// Replaces `-0.0` with `0.0`.
fn clean(v: f64) -> f64 {
    if v == 0.0 { 0.0 } else { v }
}

/// The span of the statement `kw` of a block, or the block when the statement is missing.
fn at(file: &str, stmts: &Stmts, kw: &str, block: Span) -> craft_api::diag::Location {
    stmts.get(kw).unwrap_or(block).loc(file)
}

/// Converts microns to DBU; an error is reported at `span` and gives `0`.
fn conv(dbu: DbuPerMicron, v: f64, file: &str, span: Span, what: &str, ctx: &mut Ctx) -> Dbu {
    try_conv(dbu, v, file, span, what, ctx).unwrap_or(0)
}

/// As [`conv`], but `None` after the error.
fn try_conv(
    dbu: DbuPerMicron,
    v: f64,
    file: &str,
    span: Span,
    what: &str,
    ctx: &mut Ctx,
) -> Option<Dbu> {
    if !v.is_finite() {
        ctx.emit(
            LB0007,
            format!("{what} is not finite"),
            Some(span.loc(file)),
        );
        return None;
    }
    match dbu.to_dbu(v) {
        Ok(d) => Some(d),
        Err(e) => {
            ctx.emit(LB0002, format!("{what}: {e}"), Some(span.loc(file)));
            None
        }
    }
}

fn pair(
    dbu: DbuPerMicron,
    v: (f64, f64),
    file: &str,
    span: Span,
    what: &str,
    ctx: &mut Ctx,
) -> Point {
    Point {
        x: conv(dbu, v.0, file, span, what, ctx),
        y: conv(dbu, v.1, file, span, what, ctx),
    }
}

fn symmetry(words: &[String]) -> Symmetry {
    let has = |w: &str| words.iter().any(|x| x.eq_ignore_ascii_case(w));
    Symmetry {
        x: has("X"),
        y: has("Y"),
        r90: has("R90"),
    }
}

/// Reads the DBU, manufacturing grid, layers and sites of a technology LEF.
///
/// Returns `None` when the file has no usable `DATABASE MICRONS` (`LB0006`).
#[cfg(test)]
pub(crate) fn tech(
    tech: &Lef,
    file: &str,
    ctx: &mut Ctx,
) -> Option<(DbuPerMicron, Dbu, Vec<Layer>, Vec<Site>)> {
    tech_with(tech, file, &TechRc::default(), ctx)
}

/// `tech` with the wire RC parameter: a routing layer it covers gets no `LB0011`.
pub(crate) fn tech_with(
    tech: &Lef,
    file: &str,
    rc: &TechRc,
    ctx: &mut Ctx,
) -> Option<(DbuPerMicron, Dbu, Vec<Layer>, Vec<Site>)> {
    let Some(m) = &tech.dbu_per_micron else {
        ctx.emit(
            LB0006,
            "the technology LEF has no `DATABASE MICRONS`",
            Some(Span { start: 0, end: 0 }.loc(file)),
        );
        return None;
    };
    let Ok(dbu) = DbuPerMicron::new(m.value) else {
        ctx.emit(LB0006, "`DATABASE MICRONS` is zero", Some(m.span.loc(file)));
        return None;
    };
    let grid = if let Some(g) = &tech.manufacturing_grid {
        conv(dbu, g.value, file, g.span, "MANUFACTURINGGRID", ctx).max(1)
    } else {
        // LEF/DEF 5.7, p202: the statement is optional and the text states no default. A grid
        // of one DBU is assumed; LB0019 reports it.
        ctx.fold(
            LB0019,
            "MANUFACTURINGGRID",
            "no MANUFACTURINGGRID; using 1 DBU",
            Some(Span { start: 0, end: 0 }.loc(file)),
        );
        1
    };
    // LEF/DEF 5.7, p15: the defaults of the two character statements.
    for (present, kw, default) in [
        (
            tech.busbitchars.is_some(),
            "BUSBITCHARS",
            tech.bus_bit_chars(),
        ),
        (
            tech.dividerchar.is_some(),
            "DIVIDERCHAR",
            tech.divider_char(),
        ),
    ] {
        if !present {
            ctx.fold(
                LB0020,
                kw,
                &format!("no {kw}; using \"{default}\" (LEF/DEF 5.7, p15)"),
                Some(Span { start: 0, end: 0 }.loc(file)),
            );
        }
    }
    let sites = tech.sites.iter().map(|s| site(s, dbu, file, ctx)).collect();
    let layers = tech
        .layers
        .iter()
        .map(|l| layer(l, dbu, file, rc.has_layer(&l.name), ctx))
        .collect();
    Some((dbu, grid, layers, sites))
}

fn site(s: &craft_lef::Site, dbu: DbuPerMicron, file: &str, ctx: &mut Ctx) -> Site {
    let size_span = s.stmts.get("SIZE").unwrap_or(s.span);
    let size = pair(dbu, s.size, file, size_span, "site SIZE", ctx);
    let class = match s.class.as_deref().map(str::to_ascii_uppercase).as_deref() {
        Some("CORE") => SiteClass::Core,
        Some("PAD") => SiteClass::Pad,
        Some(other) => {
            ctx.emit(
                LB0016,
                format!("site {}: unknown CLASS `{other}`", s.name),
                Some(at(file, &s.stmts, "CLASS", s.span)),
            );
            SiteClass::Core
        }
        None => {
            // LEF/DEF 5.7, p209: `CLASS {PAD | CORE}` is not in brackets, so it is required.
            ctx.emit(
                LB0018,
                format!("site {} has no CLASS", s.name),
                Some(s.span.loc(file)),
            );
            SiteClass::Core
        }
    };
    Site {
        name: s.name.clone(),
        class,
        size,
        symmetry: symmetry(&s.symmetry),
    }
}

fn layer(
    l: &craft_lef::Layer,
    dbu: DbuPerMicron,
    file: &str,
    covered: bool,
    ctx: &mut Ctx,
) -> Layer {
    let what = format!("layer {}", l.name);
    let kind = match l.kind.to_ascii_uppercase().as_str() {
        "ROUTING" => LayerKind::Routing,
        "CUT" => LayerKind::Cut,
        "MASTERSLICE" => LayerKind::Masterslice,
        "OVERLAP" => LayerKind::Overlap,
        "IMPLANT" => LayerKind::Implant,
        _ => {
            ctx.emit(
                LB0016,
                format!("{what}: unknown TYPE `{}`", l.kind),
                Some(at(file, &l.stmts, "TYPE", l.span)),
            );
            LayerKind::Masterslice
        }
    };
    let direction = match l
        .direction
        .as_deref()
        .map(str::to_ascii_uppercase)
        .as_deref()
    {
        Some("HORIZONTAL") => Some(Direction::Horizontal),
        Some("VERTICAL") => Some(Direction::Vertical),
        Some("DIAG45") => Some(Direction::Diag45),
        Some("DIAG135") => Some(Direction::Diag135),
        Some(other) => {
            ctx.emit(
                LB0016,
                format!("{what}: unknown DIRECTION `{other}`"),
                Some(at(file, &l.stmts, "DIRECTION", l.span)),
            );
            None
        }
        None => None,
    };
    let routing = kind == LayerKind::Routing;
    let value_span = |kw: &str| l.stmts.get(kw).unwrap_or(l.span);
    let required = |present: bool, kw: &str, ctx: &mut Ctx| {
        if routing && !present {
            ctx.emit(
                LB0018,
                format!("{what}: routing layer has no {kw}"),
                Some(l.span.loc(file)),
            );
        }
    };
    required(l.pitch.is_some(), "PITCH", ctx);
    required(l.width.is_some(), "WIDTH", ctx);
    let pitch = l.pitch.map_or(Point::default(), |p| {
        pair(
            dbu,
            p,
            file,
            value_span("PITCH"),
            &format!("{what} PITCH"),
            ctx,
        )
    });
    let offset = if let Some(o) = l.offset {
        pair(
            dbu,
            o,
            file,
            value_span("OFFSET"),
            &format!("{what} OFFSET"),
            ctx,
        )
    } else if routing && l.pitch.is_some() {
        default_offset(pitch, l.span.loc(file), ctx)
    } else {
        Point::default()
    };
    let width = l.width.map_or(0, |w| {
        conv(
            dbu,
            w,
            file,
            value_span("WIDTH"),
            &format!("{what} WIDTH"),
            ctx,
        )
    });
    let (res, cap, via_res) = unit_rc(l, kind, file, covered, ctx);
    Layer {
        name: l.name.clone(),
        kind,
        direction,
        pitch,
        offset,
        width,
        r_kohm_per_um: res.map(clean),
        c_ff_per_um: cap.map(clean),
        via_r_kohm: via_res.map(clean),
        masks: l.masks,
    }
}

/// The routing layer `OFFSET` when the LEF has none: half the pitch (LEF/DEF 5.7, p103).
fn default_offset(pitch: Point, at: craft_api::diag::Location, ctx: &mut Ctx) -> Point {
    ctx.fold(
        LB0020,
        "layer OFFSET",
        "routing layer without OFFSET; using half the pitch (LEF/DEF 5.7, p103)",
        Some(at.clone()),
    );
    if pitch.x % 2 != 0 || pitch.y % 2 != 0 {
        ctx.fold(
            LB0037,
            "layer OFFSET odd pitch",
            "half an odd pitch is rounded down by half a DBU",
            Some(at),
        );
    }
    Point {
        x: pitch.x / 2,
        y: pitch.y / 2,
    }
}

/// Wire resistance, wire capacitance and via resistance of a layer.
fn unit_rc(
    lef: &craft_lef::Layer,
    kind: LayerKind,
    file: &str,
    covered: bool,
    ctx: &mut Ctx,
) -> (Option<f64>, Option<f64>, Option<f64>) {
    let what = format!("layer {}", lef.name);
    let (mut res, mut cap, mut via) = (None, None, None);
    let loc = Some(lef.span.loc(file));
    if kind == LayerKind::Routing {
        // Unit R = RPERSQ / WIDTH ohm/um, stored as kOhm/um.
        res = lef
            .rpersq
            .zip(lef.width)
            .map(|(rsq, wid)| rsq / wid / 1000.0);
        // Unit C = CPERSQDIST * WIDTH + 2 * EDGECAPACITANCE pF/um, stored as fF/um.
        cap = match (lef.cpersqdist, lef.edge_capacitance, lef.width) {
            (Some(csq), Some(edge), Some(wid)) => Some((csq * wid + 2.0 * edge) * 1000.0),
            _ => None,
        };
        if !covered && (res.is_none() || cap.is_none()) {
            ctx.fold(
                LB0011,
                "routing layer",
                "routing layer without resistance or capacitance values",
                loc.clone(),
            );
        }
        for (val, name) in [(&mut res, "resistance"), (&mut cap, "capacitance")] {
            if val.is_some_and(|x| !x.is_finite()) {
                ctx.emit(LB0007, format!("{what}: {name} is not finite"), loc.clone());
                *val = None;
            }
        }
    } else if kind == LayerKind::Cut {
        via = lef.cut_resistance.map(|ohm| ohm / 1000.0);
        if via.is_some_and(|x| !x.is_finite()) {
            ctx.emit(LB0007, format!("{what}: RESISTANCE is not finite"), loc);
            via = None;
        }
    }
    (res, cap, via)
}

fn class(m: &Macro, file: &str, ctx: &mut Ctx) -> (MasterClass, Option<ClassSub>) {
    let Some(words) = m.class.as_deref() else {
        // LEF/DEF 5.7, p173: a macro without CLASS is a CORE macro.
        ctx.fold(
            LB0020,
            "macro CLASS",
            "macro without CLASS; using CORE (LEF/DEF 5.7, p173)",
            Some(m.span.loc(file)),
        );
        return (MasterClass::Core, None);
    };
    let words = words.to_ascii_uppercase();
    // The classes and subclasses of LEF/DEF 5.7, p172. The pad subclasses, `COVER BUMP` and the
    // corner subclasses of `ENDCAP` are kept as `ClassSub`; where another subclass does not
    // matter downstream, it is dropped with an LB0037 note.
    let (class, exact, sub) = match words.as_str() {
        "CORE" => (MasterClass::Core, true, None),
        "CORE SPACER" => (MasterClass::CoreSpacer, true, None),
        "CORE WELLTAP" => (MasterClass::CoreWelltap, true, None),
        "CORE ANTENNACELL" => (MasterClass::CoreAntenna, true, None),
        "CORE TIEHIGH" => (MasterClass::CoreTieHigh, true, None),
        "CORE TIELOW" => (MasterClass::CoreTieLow, true, None),
        "CORE FEEDTHRU" => (MasterClass::CoreFeedthru, true, None),
        "BLOCK" => (MasterClass::Block, true, None),
        "BLOCK BLACKBOX" | "BLOCK SOFT" => (MasterClass::Block, false, None),
        "COVER" => (MasterClass::Cover, true, None),
        "COVER BUMP" => (MasterClass::Cover, true, Some(ClassSub::CoverBump)),
        "RING" => (MasterClass::Ring, true, None),
        "PAD" => (MasterClass::Pad, true, None),
        "PAD INPUT" => (MasterClass::Pad, true, Some(ClassSub::PadInput)),
        "PAD OUTPUT" => (MasterClass::Pad, true, Some(ClassSub::PadOutput)),
        "PAD INOUT" => (MasterClass::Pad, true, Some(ClassSub::PadInout)),
        "PAD POWER" => (MasterClass::Pad, true, Some(ClassSub::PadPower)),
        "PAD SPACER" => (MasterClass::Pad, true, Some(ClassSub::PadSpacer)),
        "PAD AREAIO" => (MasterClass::Pad, true, Some(ClassSub::PadAreaIo)),
        "ENDCAP" => (MasterClass::Endcap, true, None),
        "ENDCAP TOPLEFT" => (MasterClass::Endcap, true, Some(ClassSub::EndcapTopLeft)),
        "ENDCAP TOPRIGHT" => (MasterClass::Endcap, true, Some(ClassSub::EndcapTopRight)),
        "ENDCAP BOTTOMLEFT" => (MasterClass::Endcap, true, Some(ClassSub::EndcapBottomLeft)),
        "ENDCAP BOTTOMRIGHT" => (MasterClass::Endcap, true, Some(ClassSub::EndcapBottomRight)),
        "ENDCAP PRE" | "ENDCAP POST" => (MasterClass::Endcap, false, None),
        _ => {
            ctx.emit(
                LB0016,
                format!("macro {}: unknown CLASS `{words}`", m.name),
                Some(at(file, &m.stmts, "CLASS", m.span)),
            );
            return (MasterClass::Core, None);
        }
    };
    if !exact {
        ctx.fold(
            LB0037,
            &format!("macro CLASS {words}"),
            &format!("macro CLASS {words} is stored as {class:?}"),
            Some(at(file, &m.stmts, "CLASS", m.span)),
        );
    }
    (class, sub)
}

/// The edges of a closed polygon as `(dx, dy)` in DBU.
fn edges(pts: &[Point]) -> impl Iterator<Item = (i64, i64)> + '_ {
    (0..pts.len()).map(move |i| {
        let (a, b) = (pts[i], pts[(i + 1) % pts.len()]);
        (
            i64::from(b.x) - i64::from(a.x),
            i64::from(b.y) - i64::from(a.y),
        )
    })
}

struct Geo<'a> {
    dbu: DbuPerMicron,
    layers: &'a [Layer],
    file: &'a str,
    origin: (f64, f64),
}

impl Geo<'_> {
    /// Whether `layer` is the reserved overlap layer name and the technology defines no layer
    /// of that name. The shape is then the overlap area of the macro and is not stored (note
    /// `LB0156`); a technology that defines the layer keeps it like any other layer.
    fn undefined_overlap(&self, layer: &str, span: Span, ctx: &mut Ctx) -> bool {
        if layer != "OVERLAP" || self.layers.iter().any(|l| l.name == layer) {
            return false;
        }
        ctx.fold(
            LB0156,
            "OVERLAP",
            "shapes on the layer OVERLAP, which the technology does not define, are not stored",
            Some(span.loc(self.file)),
        );
        true
    }

    fn coord(&self, v: f64, origin: f64, span: Span, what: &str, ctx: &mut Ctx) -> Dbu {
        conv(self.dbu, v + origin, self.file, span, what, ctx)
    }

    /// The rectangles that cover `poly` exactly. A polygon that is not rectilinear (or has too
    /// many points) gives none and `LB0072` for a pin; for an obstruction it gives its
    /// bounding rectangle, which blocks at least what the polygon blocks, and the note
    /// `LB0088`.
    fn polygon(
        &self,
        poly: &craft_lef::PolygonShape,
        owner: &str,
        obstruction: bool,
        ctx: &mut Ctx,
    ) -> Vec<Shape> {
        if self.undefined_overlap(&poly.layer, poly.span, ctx) {
            return Vec::new();
        }
        let Some(idx) = self.layers.iter().position(|l| l.name == poly.layer) else {
            ctx.emit(
                LB0013,
                format!("unknown layer `{}`", poly.layer),
                Some(poly.span.loc(self.file)),
            );
            return Vec::new();
        };
        let Some(layer) = u32::try_from(idx).ok().map(LayerId::new) else {
            return Vec::new();
        };
        let at = poly.span.loc(self.file);
        crate::masks::check(poly.mask, &self.layers[idx], owner, at, ctx);
        let mask = poly.mask;
        let (ox, oy) = self.origin;
        // A coordinate that does not convert has its error; the polygon is then not decomposed.
        let mut pts: Vec<Point> = Vec::with_capacity(poly.points.len());
        let mut ok = true;
        for &(x, y) in &poly.points {
            let x = try_conv(self.dbu, x + ox, self.file, poly.span, "POLYGON", ctx);
            let y = try_conv(self.dbu, y + oy, self.file, poly.span, "POLYGON", ctx);
            if let (Some(x), Some(y)) = (x, y) {
                pts.push(Point { x, y });
            } else {
                ok = false;
            }
        }
        if !ok {
            return Vec::new();
        }
        if let Some(rs) = crate::route::rects_of_polygon(&pts) {
            rs.into_iter()
                .map(|rect| Shape { layer, rect, mask })
                .collect()
        } else if obstruction && self.malformed(&pts, poly, owner, ctx) {
            Vec::new()
        } else if obstruction && !edges(&pts).all(|(dx, dy)| dx == 0 || dy == 0) {
            let (mut lo, mut hi) = (pts[0], pts[0]);
            for q in &pts {
                lo = Point {
                    x: lo.x.min(q.x),
                    y: lo.y.min(q.y),
                };
                hi = Point {
                    x: hi.x.max(q.x),
                    y: hi.y.max(q.y),
                };
            }
            ctx.fold(
                LB0088,
                "obstruction polygon",
                "an obstruction POLYGON with edges at 45 degrees is stored as its bounding rectangle",
                Some(poly.span.loc(self.file)),
            );
            vec![Shape {
                layer,
                rect: Rect::new(lo, hi),
                mask,
            }]
        } else {
            ctx.emit(
                LB0072,
                format!(
                    "{owner}: a POLYGON on layer {} is not rectilinear or has more than {} points",
                    poly.layer,
                    crate::route::MAX_POLYGON_POINTS
                ),
                Some(poly.span.loc(self.file)),
            );
            Vec::new()
        }
    }

    /// Reports `LB0100` and returns true for a polygon with fewer than three points or an
    /// edge that is not horizontal, vertical or at 45 degrees.
    fn malformed(
        &self,
        pts: &[Point],
        poly: &craft_lef::PolygonShape,
        owner: &str,
        ctx: &mut Ctx,
    ) -> bool {
        let why = if pts.len() < 3 {
            "has fewer than 3 points"
        } else if edges(pts).any(|(dx, dy)| dx != 0 && dy != 0 && dx.abs() != dy.abs()) {
            "has an edge that is not horizontal, vertical or at 45 degrees"
        } else {
            return false;
        };
        ctx.emit(
            LB0100,
            format!("{owner}: a POLYGON on layer {} {why}", poly.layer),
            Some(poly.span.loc(self.file)),
        );
        true
    }

    /// The antenna data of a pin with layers by ID. An unknown layer is `LB0013` and takes
    /// layer 0 (the library is not built after an error).
    fn antenna(&self, pin: &Pin, ctx: &mut Ctx) -> craft_db::library::PinAntenna {
        crate::lef_rules::pin_antenna(&pin.antenna, &mut |name: &String| {
            if let Some(i) = self.layers.iter().position(|l| &l.name == name) {
                LayerId::new(u32::try_from(i).unwrap_or(0))
            } else {
                ctx.emit(
                    LB0013,
                    format!(
                        "pin {}: unknown layer `{name}` in an antenna statement",
                        pin.name
                    ),
                    Some(pin.span.loc(self.file)),
                );
                LayerId::new(0)
            }
        })
        .without_negative_zero()
    }

    fn shape(&self, shape: &craft_lef::Shape, owner: &str, ctx: &mut Ctx) -> Option<Shape> {
        if self.undefined_overlap(&shape.layer, shape.span, ctx) {
            return None;
        }
        let Some(idx) = self.layers.iter().position(|l| l.name == shape.layer) else {
            ctx.emit(
                LB0013,
                format!("unknown layer `{}`", shape.layer),
                Some(shape.span.loc(self.file)),
            );
            return None;
        };
        let at = shape.span.loc(self.file);
        crate::masks::check(shape.mask, &self.layers[idx], owner, at, ctx);
        let [x1, y1, x2, y2] = shape.rect;
        let (ox, oy) = self.origin;
        let sp = shape.span;
        let lo = Point {
            x: self.coord(x1, ox, sp, "RECT", ctx),
            y: self.coord(y1, oy, sp, "RECT", ctx),
        };
        let hi = Point {
            x: self.coord(x2, ox, sp, "RECT", ctx),
            y: self.coord(y2, oy, sp, "RECT", ctx),
        };
        Some(Shape {
            layer: LayerId::new(u32::try_from(idx).ok()?),
            rect: Rect::new(lo, hi),
            mask: shape.mask,
        })
    }
}

fn pin_direction(p: &Pin, macro_name: &str, file: &str, ctx: &mut Ctx) -> PinDirection {
    let Some(d) = p.direction.as_deref() else {
        // LEF/DEF 5.7, p196: the default is INPUT.
        ctx.fold(
            LB0020,
            "pin DIRECTION",
            "pin without DIRECTION; using INPUT (LEF/DEF 5.7, p196)",
            Some(p.span.loc(file)),
        );
        return PinDirection::Input;
    };
    match d.to_ascii_uppercase().as_str() {
        "INPUT" => PinDirection::Input,
        "OUTPUT" | "OUTPUT TRISTATE" => PinDirection::Output,
        "INOUT" => PinDirection::Inout,
        "FEEDTHRU" => {
            ctx.fold(
                LB0037,
                "pin DIRECTION FEEDTHRU",
                "pin DIRECTION FEEDTHRU is stored as INOUT",
                Some(at(file, &p.stmts, "DIRECTION", p.span)),
            );
            PinDirection::Inout
        }
        other => {
            ctx.emit(
                LB0016,
                format!(
                    "macro {macro_name} pin {}: unknown DIRECTION `{other}`",
                    p.name
                ),
                Some(at(file, &p.stmts, "DIRECTION", p.span)),
            );
            PinDirection::Inout
        }
    }
}

fn pin_use(p: &Pin, macro_name: &str, file: &str, ctx: &mut Ctx) -> PinUse {
    let Some(u) = p.use_.as_deref() else {
        // LEF/DEF 5.7, p202: the default is SIGNAL.
        ctx.fold(
            LB0020,
            "pin USE",
            "pin USE missing; using SIGNAL (LEF/DEF 5.7, p202)",
            Some(p.span.loc(file)),
        );
        return PinUse::Signal;
    };
    match u.to_ascii_uppercase().as_str() {
        "SIGNAL" => PinUse::Signal,
        "ANALOG" => PinUse::Analog,
        "CLOCK" => PinUse::Clock,
        "POWER" => PinUse::Power,
        "GROUND" => PinUse::Ground,
        other => {
            ctx.emit(
                LB0016,
                format!("macro {macro_name} pin {}: unknown USE `{other}`", p.name),
                Some(at(file, &p.stmts, "USE", p.span)),
            );
            PinUse::Signal
        }
    }
}

/// Adds the sites of the cell LEF files after those of the technology LEF, in file order. A
/// cell LEF may define the site its macros use (the ASAP7 cell LEF does). A name that is defined
/// again with the same class, size and symmetry is the same site and is kept once (the cell LEF
/// files of the three ASAP7 Vt flavours each define it); one defined again with another class,
/// size or symmetry is `LB0073`.
pub(crate) fn cell_sites(
    lefs: &[(&str, &Lef)],
    dbu: DbuPerMicron,
    sites: &mut Vec<Site>,
    ctx: &mut Ctx,
) {
    for &(file, lef) in lefs {
        for s in &lef.sites {
            if let Some(old) = sites.iter().find(|t| t.name == s.name) {
                // The comparison builds the site again; its own diagnostics belong to the
                // first definition.
                if *old == site(s, dbu, file, &mut Ctx::new()) {
                    continue;
                }
                ctx.emit(
                    LB0073,
                    format!("site `{}` is defined twice", s.name),
                    Some(s.span.loc(file)),
                );
                continue;
            }
            sites.push(site(s, dbu, file, ctx));
        }
    }
}

/// Builds the geometry of every macro of the cell LEF files, sorted by name.
///
/// Electrical fields keep their defaults. Each cell LEF's own `DATABASE MICRONS` must divide
/// `dbu` (`LB0006`).
pub(crate) fn masters_of(
    lefs: &[(&str, &Lef)],
    dbu: DbuPerMicron,
    layers: &[Layer],
    sites: &[Site],
    ctx: &mut Ctx,
) -> Masters {
    let mut out: Vec<Master> = Vec::new();
    let mut router_only = Vec::new();
    let mut seen: HashSet<&str> = HashSet::new();
    for &(file, lef) in lefs {
        if let Some(m) = lef
            .dbu_per_micron
            .as_ref()
            .filter(|m| m.value == 0 || !dbu.get().is_multiple_of(m.value))
        {
            ctx.emit(
                LB0006,
                format!(
                    "`DATABASE MICRONS {}` does not divide the technology's {}",
                    m.value,
                    dbu.get()
                ),
                Some(m.span.loc(file)),
            );
        }
        for m in &lef.macros {
            if !seen.insert(m.name.as_str()) {
                ctx.push(
                    Diagnostic::new(LB0005, format!("duplicate macro `{}`", m.name))
                        .at(m.span.loc(file)),
                );
                continue;
            }
            let (master, none) = master(m, file, dbu, layers, sites, ctx);
            if !none.is_empty() {
                router_only.push((master.name.clone(), none));
            }
            out.push(master);
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    (out, router_only)
}

/// The widths of `LEF58_MINWIDTH ... WRONGDIRECTION` that are more than the width of their layer.
pub(crate) fn wrong_way_widths(
    tech: &Lef,
    file: &str,
    dbu: DbuPerMicron,
    layers: &[Layer],
    ctx: &mut Ctx,
) -> Vec<(LayerId, Dbu)> {
    let mut out = Vec::new();
    for (i, l) in layers.iter().enumerate() {
        let src = tech.layers.iter().find(|s| s.name == l.name);
        let Some((src, width)) = src.and_then(|s| Some((s, s.rules.wrong_way_min_width?))) else {
            continue;
        };
        let width = conv(dbu, width, file, src.span, "LEF58_MINWIDTH", ctx);
        if width > l.width
            && let Ok(i) = u32::try_from(i)
        {
            out.push((LayerId::new(i), width));
        }
    }
    out
}

/// The cells of [`masters_of`] alone.
#[cfg(test)]
pub(crate) fn masters(
    lefs: &[(&str, &Lef)],
    dbu: DbuPerMicron,
    layers: &[Layer],
    sites: &[Site],
    ctx: &mut Ctx,
) -> Vec<Master> {
    masters_of(lefs, dbu, layers, sites, ctx).0
}

/// The cells by name, and for those that have any the places in their obstructions of the ones with
/// the spacing 0.
pub(crate) type Masters = (Vec<Master>, Vec<(String, Vec<u32>)>);

/// The origin and the structure of a macro (LEF/DEF 6.0 p23, Macro): `ORIGIN` shifts the
/// geometry, which `Geo` already did, and the first `FOREIGN` gives the structure name, the
/// offset of the macro origin from the foreign origin and the orientation of the foreign cell.
fn frame(m: &Macro, file: &str, dbu: DbuPerMicron, ctx: &mut Ctx) -> MasterFrame {
    let span = m.stmts.get("ORIGIN").unwrap_or(m.span);
    let origin = pair(dbu, m.origin, file, span, "ORIGIN", ctx);
    let mut foreign = None;
    if let Some(f) = m.foreign.first() {
        if m.foreign.len() > 1 {
            ctx.emit(
                LB0105,
                format!(
                    "macro {} has {} FOREIGN statements; the first (`{}`) names the structure",
                    m.name,
                    m.foreign.len(),
                    f.name
                ),
                Some(f.span.loc(file)),
            );
        }
        let orient = match f.orient.as_deref() {
            None | Some("N") => Orient::N,
            Some("S") => Orient::S,
            Some("E") => Orient::E,
            Some("W") => Orient::W,
            Some("FN") => Orient::FN,
            Some("FS") => Orient::FS,
            Some("FE") => Orient::FE,
            Some("FW") => Orient::FW,
            Some(other) => {
                ctx.emit(
                    LB0106,
                    format!(
                        "macro {}: unknown FOREIGN orientation `{other}`; N is used",
                        m.name
                    ),
                    Some(f.span.loc(file)),
                );
                Orient::N
            }
        };
        foreign = Some(Foreign {
            name: f.name.clone(),
            offset: pair(dbu, f.offset, file, f.span, "FOREIGN", ctx),
            orient,
        });
    }
    MasterFrame { origin, foreign }
}

/// The layers of the layer mask shift property of a macro, ascending and each once.
fn mask_shift(m: &Macro, file: &str, layers: &[Layer], ctx: &mut Ctx) -> Vec<LayerId> {
    let owner = format!("macro {} LAYERMASKSHIFT", m.name);
    let mut out: Vec<LayerId> = m
        .mask_shift
        .iter()
        .filter_map(|n| {
            let at = n.span.loc(file);
            crate::masks::layer_id(&n.value, layers, &owner, at, ctx)
        })
        .collect();
    out.sort_unstable();
    out.dedup();
    out
}

#[allow(
    clippy::too_many_lines,
    reason = "one pass over the size, the site, the pins and the obstructions of a macro"
)]
fn master(
    m: &Macro,
    file: &str,
    dbu: DbuPerMicron,
    layers: &[Layer],
    sites: &[Site],
    ctx: &mut Ctx,
) -> (Master, Vec<u32>) {
    let geo = Geo {
        dbu,
        layers,
        file,
        origin: m.origin,
    };
    let (class, sub) = class(m, file, ctx);
    if let Some(model) = m.property(craft_lef::ABSTRACT_PROPERTY) {
        ctx.emit(
            LB0060,
            format!("macro {} is an abstract estimated view: {model}", m.name),
            Some(m.span.loc(file)),
        );
    }
    let size = if let Some(s) = m.size {
        let span = m.stmts.get("SIZE").unwrap_or(m.span);
        pair(dbu, s, file, span, "SIZE", ctx)
    } else {
        ctx.emit(
            LB0018,
            format!("macro {} has no SIZE", m.name),
            Some(m.span.loc(file)),
        );
        Point::default()
    };
    let site_id = m.site.as_ref().and_then(|n| {
        let found = sites.iter().position(|s| &s.name == n);
        if found.is_none() {
            ctx.emit(
                LB0013,
                format!("macro {}: unknown site `{n}`", m.name),
                Some(at(file, &m.stmts, "SITE", m.span)),
            );
        }
        found.and_then(|i| u32::try_from(i).ok()).map(SiteId::new)
    });
    let mut pins: Vec<MasterPin> = Vec::new();
    // Per entry of `pins`: whether its ports must be joined, and its shapes port by port.
    let mut ports: Vec<(bool, Vec<Vec<Shape>>)> = Vec::new();
    for p in &m.pins {
        let owner = format!("macro {} pin {}", m.name, p.name);
        let rects: Vec<Option<Shape>> =
            p.shapes.iter().map(|s| geo.shape(s, &owner, ctx)).collect();
        let polys: Vec<Vec<Shape>> = p
            .polygons
            .iter()
            .map(|poly| geo.polygon(poly, &owner, false, ctx))
            .collect();
        let shapes: Vec<Shape> = rects
            .iter()
            .flatten()
            .chain(polys.iter().flatten())
            .copied()
            .collect();
        let mut start = (0, 0);
        let groups: Vec<Vec<Shape>> = p
            .ports
            .iter()
            .map(|end| {
                let group = rects[start.0..end.shapes]
                    .iter()
                    .flatten()
                    .chain(polys[start.1..end.polygons].iter().flatten())
                    .copied()
                    .collect();
                start = (end.shapes, end.polygons);
                group
            })
            .collect();
        let antenna = geo.antenna(p, ctx);
        if let Some(first) = pins.iter().position(|q| q.name == p.name) {
            // A pin given again has the ports of the first one when it says the same about
            // the direction and the use; anything else is two different pins of one name.
            let lef_first = m.pins.iter().find(|q| q.name == p.name);
            // The LEF defaults apply before the compare: `INPUT` and `SIGNAL`.
            let key = |q: &Pin| {
                (
                    q.direction
                        .as_deref()
                        .unwrap_or("INPUT")
                        .to_ascii_uppercase(),
                    q.use_.as_deref().unwrap_or("SIGNAL").to_ascii_uppercase(),
                )
            };
            let same = lef_first.is_some_and(|q| key(q) == key(p));
            if same {
                pins[first].shapes.extend(shapes);
                ports[first].0 |= p.must_join;
                pins[first].via_in_pin_only |= p.via_in_pin_only;
                ports[first].1.extend(groups);
                pins[first].antenna.merge(antenna);
                ctx.fold(
                    LB0089,
                    "pin given twice",
                    "a pin given twice with the same direction and use keeps the ports of both",
                    Some(p.span.loc(file)),
                );
            } else {
                ctx.push(
                    Diagnostic::new(
                        LB0041,
                        format!("macro {}: duplicate pin `{}`", m.name, p.name),
                    )
                    .at(p.span.loc(file)),
                );
            }
            continue;
        }
        ports.push((p.must_join, groups));
        pins.push(MasterPin {
            must_join_ports: Vec::new(),
            via_in_pin_only: p.via_in_pin_only,
            name: p.name.clone(),
            direction: pin_direction(p, &m.name, file, ctx),
            use_: pin_use(p, &m.name, file, ctx),
            cap_ff: 0.0,
            rise_cap_ff: None,
            fall_cap_ff: None,
            max_transition_ps: None,
            max_cap_ff: None,
            max_fanout: None,
            fanout_load: None,
            function: None,
            three_state: None,
            thresholds: craft_db::library::PinThresholds::default(),
            shapes,
            pad: None,
            antenna,
            internal: Vec::new(),
            supply: None,
            related: craft_db::library::RelatedPins::default(),
            power_down: None,
            low_power: craft_db::library::PinLowPower::default(),
            pulse: craft_db::library::PinPulse::default(),
        });
    }
    // A pin that must be joined and has several ports lists its shapes port by port.
    for (pin, (must_join, groups)) in pins.iter_mut().zip(ports) {
        if must_join && groups.len() > 1 {
            let mut end = 0;
            pin.must_join_ports = groups
                .iter()
                .map(|g| {
                    end += u32::try_from(g.len()).unwrap_or(u32::MAX);
                    end
                })
                .collect();
            pin.shapes = groups.concat();
        }
    }
    pins.sort_by(|a, b| a.name.cmp(&b.name));
    let owner = format!("macro {} OBS", m.name);
    let mut obstructions: Vec<Shape> = Vec::with_capacity(m.obs.len());
    let mut router_only = Vec::new();
    let mut add = |shapes: &mut dyn Iterator<Item = Shape>, spacing: Option<f64>| {
        let from = obstructions.len();
        obstructions.extend(shapes);
        // A shape that others may touch is no metal: it keeps the router out.
        if spacing == Some(0.0) {
            router_only.extend((from..obstructions.len()).filter_map(|i| u32::try_from(i).ok()));
        }
    };
    for s in &m.obs {
        add(&mut geo.shape(s, &owner, ctx).into_iter(), s.spacing);
    }
    for poly in &m.obs_polygons {
        add(
            &mut geo.polygon(poly, &owner, true, ctx).into_iter(),
            poly.spacing,
        );
    }
    let master = Master {
        name: m.name.clone(),
        class,
        size,
        site: site_id,
        symmetry: symmetry(&m.symmetry),
        area_um2: None,
        dont_use: false,
        special: Vec::new(),
        has_liberty: false,
        liberty_footprint: None,
        vt_class: None,
        estimated: m.is_abstract(),
        buses: Vec::new(),
        pins,
        obstructions,
        seq: None,
        arcs: Vec::new(),
        family: None,
        footprint: FootprintId::new(0),
        io: sub.map(|s| MasterIo {
            sub: Some(s),
            ..MasterIo::default()
        }),
        frame: frame(m, file, dbu, ctx),
        leakage_nw: None,
        leakage_states: Vec::new(),
        low_power: craft_db::library::MasterLowPower::default(),
        fixed_mask: m.fixed_mask,
        mask_shift: mask_shift(m, file, layers, ctx),
    };
    (master, router_only)
}

#[cfg(test)]
pub(crate) mod tests {
    use craft_api::diag::{Diagnostic, Location};
    use craft_core::geom::Point;

    use super::*;
    use crate::codes::{LB0002, LB0006};
    use craft_db::library::PinUse::{Analog, Clock, Power, Signal};

    pub(crate) const TECH: &str = r#"
VERSION 5.7 ;
BUSBITCHARS "[]" ;
DIVIDERCHAR "/" ;
UNITS
  DATABASE MICRONS 1000 ;
END UNITS
MANUFACTURINGGRID 0.005 ;
SITE unit
  CLASS CORE ;
  SYMMETRY Y ;
  SIZE 0.46 BY 2.72 ;
END unit
LAYER li1
  TYPE ROUTING ;
  DIRECTION VERTICAL ;
  PITCH 0.46 0.34 ;
  OFFSET 0.23 0.17 ;
  WIDTH 0.17 ;
  RESISTANCE RPERSQ 12.8 ;
  CAPACITANCE CPERSQDIST 36.9866E-6 ;
  EDGECAPACITANCE 40.697E-6 ;
END li1
LAYER mcon
  TYPE CUT ;
  RESISTANCE 152.0 ;
END mcon
LAYER met1
  TYPE ROUTING ;
  DIRECTION HORIZONTAL ;
  PITCH 0.34 ;
  OFFSET 0.17 ;
  WIDTH 0.14 ;
  RESISTANCE RPERSQ 0.125 ;
  CAPACITANCE CPERSQDIST 25.7784E-6 ;
  EDGECAPACITANCE 40.567E-6 ;
END met1
LAYER met2
  TYPE ROUTING ;
  DIRECTION VERTICAL ;
  PITCH 0.46 ;
  WIDTH 0.14 ;
  OFFSET 0.23 ;
  RESISTANCE RPERSQ 0.125 ;
  CAPACITANCE CPERSQDIST 25.7784E-6 ;
  EDGECAPACITANCE 40.567E-6 ;
END met2
"#;

    pub(crate) fn lef(src: &str) -> Lef {
        craft_lef::read(src.as_bytes(), "t.lef").unwrap().0
    }

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() <= 1e-12 * b.abs()
    }

    fn codes(d: &[Diagnostic]) -> Vec<&str> {
        d.iter().map(|d| d.code().as_str()).collect()
    }

    fn tech_parts() -> (DbuPerMicron, Vec<Layer>, Vec<Site>) {
        let mut ctx = Ctx::new();
        let (dbu, grid, layers, sites) = tech(&lef(TECH), "t.tlef", &mut ctx).unwrap();
        assert_eq!(grid, 5);
        (dbu, layers, sites)
    }

    fn macro_lef(rest: &str) -> String {
        format!("MACRO m\n CLASS CORE ;\n SIZE 1 BY 2 ;\n SITE unit ;\n{rest}\nEND m\n")
    }

    fn build(src: &str) -> (Vec<Master>, Vec<Diagnostic>) {
        let (dbu, layers, sites) = tech_parts();
        let l = lef(src);
        let mut ctx = Ctx::new();
        let m = masters(&[("c.lef", &l)], dbu, &layers, &sites, &mut ctx);
        (m, ctx.finish())
    }

    #[test]
    fn layer_rc_from_lef() {
        let (_, layers, sites) = tech_parts();
        let li1 = &layers[0];
        assert!(close(li1.r_kohm_per_um.unwrap(), 12.8 / 0.17 / 1000.0));
        assert!(close(
            li1.c_ff_per_um.unwrap(),
            (36.9866e-6 * 0.17 + 2.0 * 40.697e-6) * 1000.0
        ));
        assert_eq!(li1.pitch, Point { x: 460, y: 340 });
        let met1 = &layers[2];
        assert!(close(met1.r_kohm_per_um.unwrap(), 0.125 / 0.14 / 1000.0));
        assert!(close(
            met1.c_ff_per_um.unwrap(),
            (25.7784e-6 * 0.14 + 2.0 * 40.567e-6) * 1000.0
        ));
        assert_eq!(layers[1].via_r_kohm, Some(0.152));
        assert_eq!(sites[0].size, Point { x: 460, y: 2720 });
    }

    #[test]
    fn missing_rc_is_one_folded_warning() {
        let mut ctx = Ctx::new();
        let src = format!(
            "{TECH}LAYER met3\n TYPE ROUTING ;\n PITCH 0.68 ;\n OFFSET 0.34 ;\n WIDTH 0.3 ;\nEND met3\n"
        );
        tech(&lef(&src), "t.tlef", &mut ctx).unwrap();
        let d = ctx.finish();
        assert_eq!(codes(&d), ["LB0011"]);
        assert_eq!(d[0].payload["count"], 1);
    }

    #[test]
    fn missing_microns_is_error() {
        let mut ctx = Ctx::new();
        assert!(tech(&lef("MANUFACTURINGGRID 0.005 ;"), "t.tlef", &mut ctx).is_none());
        assert_eq!(codes(&ctx.finish()), ["LB0006"]);
    }

    #[test]
    fn off_grid_coordinate_is_error() {
        let src = macro_lef(
            " PIN A\n DIRECTION INPUT ;\n USE SIGNAL ;\n PORT\n LAYER met1 ;\n RECT 0 0 0.0005 1 ;\n END\n END A",
        );
        let (_, d) = build(&src);
        assert_eq!(codes(&d), [LB0002.as_str()]);
        let at = src.find("0.0005").unwrap();
        let Location::Span { file, start, end } = &d[0].locations[0] else {
            panic!("not a span");
        };
        assert_eq!(file, "c.lef");
        assert!(
            craft_api::diag::text_index(*start) <= at
                && at + 6 <= craft_api::diag::text_index(*end)
        );
    }

    #[test]
    fn cell_lef_units_must_divide() {
        let (dbu, layers, sites) = tech_parts();
        for (n, ok) in [(3000, false), (500, true)] {
            let src = format!(
                "UNITS\n DATABASE MICRONS {n} ;\nEND UNITS\n{}",
                macro_lef("")
            );
            let l = lef(&src);
            let mut ctx = Ctx::new();
            masters(&[("c.lef", &l)], dbu, &layers, &sites, &mut ctx);
            let d = ctx.finish();
            if ok {
                assert_eq!(d.len(), 0);
            } else {
                assert_eq!(codes(&d), [LB0006.as_str()]);
            }
        }
    }

    #[test]
    fn origin_is_applied() {
        let src = "MACRO m\n CLASS CORE ;\n ORIGIN 0.1 0.2 ;\n SIZE 1 BY 2 ;\n SITE unit ;\n PIN A\n DIRECTION INPUT ;\n USE SIGNAL ;\n PORT\n LAYER met1 ;\n RECT 0.1 0.2 0.3 0.4 ;\n END\n END A\nEND m\n";
        let (m, d) = build(src);
        assert!(d.is_empty(), "{d:?}");
        let r = m[0].pins[0].shapes[0].rect;
        // The macro is shifted by the ORIGIN values (LEF/DEF 6.0 p23): with `ORIGIN 0 -1`,
        // geometry at (0, 1) is at (0, 0), so with `ORIGIN 0.1 0.2` the rectangle at
        // (0.1, 0.2) is at (0.2, 0.4).
        assert_eq!((r.lo.x, r.lo.y, r.hi.x, r.hi.y), (200, 400, 400, 600));
        assert_eq!(m[0].frame.origin, Point { x: 100, y: 200 });
        assert_eq!(m[0].size, Point { x: 1000, y: 2000 });
        assert!(m[0].site.is_some());
    }

    #[test]
    fn a_negative_origin_moves_the_geometry_down_as_the_reference_example_says() {
        // The reference: with ORIGIN 0, -1 the geometry at 0, 1 is shifted to 0, 0.
        let src = "MACRO m\n CLASS CORE ;\n ORIGIN 0 -0.001 ;\n SIZE 1 BY 2 ;\n PIN A\n DIRECTION INPUT ;\n USE SIGNAL ;\n PORT\n LAYER met1 ;\n RECT 0 0.001 0.1 0.002 ;\n END\n END A\nEND m\n";
        let (m, d) = build(src);
        assert!(d.is_empty(), "{d:?}");
        let r = m[0].pins[0].shapes[0].rect;
        assert_eq!((r.lo.x, r.lo.y, r.hi.x, r.hi.y), (0, 0, 100, 1));
        assert_eq!(m[0].frame.origin, Point { x: 0, y: -1 });
    }

    #[test]
    fn foreign_keeps_the_structure_name_the_offset_and_the_orientation() {
        let src = "MACRO m\n CLASS CORE ;\n FOREIGN abc -0.002 0.003 FS ;\n ORIGIN 0.001 0 ;\n SIZE 1 BY 2 ;\nEND m\nMACRO n\n CLASS CORE ;\n FOREIGN only ;\n FOREIGN second ;\n SIZE 1 BY 2 ;\nEND n\nMACRO o\n CLASS CORE ;\n FOREIGN x 0 0 Q ;\n SIZE 1 BY 2 ;\nEND o\nMACRO p\n CLASS CORE ;\n SIZE 1 BY 2 ;\nEND p\n";
        let (m, d) = build(src);
        assert_eq!(codes(&d), ["LB0105", "LB0106"]);
        let f = m[0].frame.foreign.as_ref().unwrap();
        assert_eq!(f.name, "abc");
        assert_eq!(f.offset, Point { x: -2, y: 3 });
        assert_eq!(f.orient, craft_core::geom::Orient::FS);
        assert_eq!(m[0].frame.origin, Point { x: 1, y: 0 });
        let n = m[1].frame.foreign.as_ref().unwrap();
        assert_eq!((n.name.as_str(), n.offset), ("only", Point { x: 0, y: 0 }));
        assert_eq!(
            m[2].frame.foreign.as_ref().unwrap().orient,
            craft_core::geom::Orient::N
        );
        assert_eq!(m[3].frame.foreign, None);
    }

    #[test]
    fn overlap_shapes_without_an_overlap_layer_are_a_note_not_an_error() {
        let (m, d) = build(&macro_lef(
            " OBS\n LAYER met1 ;\n RECT 0 0 1 1 ;\n LAYER OVERLAP ;\n RECT 0 0 1 2 ;\n POLYGON 0 0 1 0 1 2 ;\n END\n",
        ));
        assert_eq!(codes(&d), ["LB0156"], "{d:?}");
        assert!(d[0].message.contains("2 occurrences"), "{}", d[0].message);
        assert_eq!(m[0].obstructions.len(), 1);
        // Another unknown layer stays an error.
        let (_, d) = build(&macro_lef(" OBS\n LAYER nope ;\n RECT 0 0 1 1 ;\n END\n"));
        assert_eq!(codes(&d), ["LB0013"]);
    }

    #[test]
    fn classes_pins_and_order() {
        let src = "MACRO z\n CLASS CORE SPACER ;\n SIZE 1 BY 2 ;\nEND z\nMACRO a\n CLASS BLOCK ;\n SIZE 1 BY 2 ;\n PIN VPWR\n DIRECTION INOUT ;\n USE POWER ;\n END VPWR\n PIN CLK\n DIRECTION INPUT ;\n USE CLOCK ;\n END CLK\n PIN B\n DIRECTION OUTPUT TRISTATE ;\n USE ANALOG ;\n END B\n OBS\n LAYER met1 ;\n RECT 0 0 1 1 ;\n END\nEND a\nMACRO q\n CLASS WEIRD ;\n SIZE 1 BY 2 ;\nEND q\n";
        let (m, d) = build(src);
        assert_eq!(codes(&d), ["LB0016"]);
        assert!(d[0].message.contains("WEIRD"));
        let names: Vec<_> = m.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(names, ["a", "q", "z"]);
        assert_eq!(m[0].class, craft_db::library::MasterClass::Block);
        assert_eq!(m[2].class, craft_db::library::MasterClass::CoreSpacer);
        let pins: Vec<_> = m[0]
            .pins
            .iter()
            .map(|p| (p.name.as_str(), p.use_))
            .collect();
        assert_eq!(pins, [("B", Analog), ("CLK", Clock), ("VPWR", Power)]);
        assert_eq!(
            m[0].pins[0].direction,
            craft_db::library::PinDirection::Output
        );
        assert_eq!(m[0].obstructions.len(), 1);
    }

    #[test]
    fn pin_and_obstruction_polygons_become_rectangles() {
        // An L shape on a pin (two rectangles) and a rectangle written as a polygon.
        let src = macro_lef(
            " PIN A\n DIRECTION INPUT ;\n USE SIGNAL ;\n PORT\n LAYER met1 ;\n \
             RECT 0 0 0.1 0.1 ;\n POLYGON 0 0.2 0.2 0.2 0.2 0.3 0.1 0.3 0.1 0.4 0 0.4 ;\n \
             END\n END A\n OBS\n LAYER met1 ;\n POLYGON 0.5 0.5 0.7 0.5 0.7 0.9 0.5 0.9 ;\n END",
        );
        let (m, d) = build(&src);
        assert!(d.is_empty(), "{d:?}");
        let pin = &m[0].pins[0];
        let r =
            |a: i32, b: i32, c: i32, e: i32| Rect::new(Point { x: a, y: b }, Point { x: c, y: e });
        assert_eq!(
            pin.shapes.iter().map(|s| s.rect).collect::<Vec<_>>(),
            [r(0, 0, 100, 100), r(0, 200, 200, 300), r(0, 300, 100, 400)]
        );
        assert_eq!(m[0].obstructions.len(), 1);
        assert_eq!(m[0].obstructions[0].rect, r(500, 500, 700, 900));
    }

    #[test]
    fn diagonal_pin_polygon_is_lb0072() {
        let src = macro_lef(
            " PIN A\n DIRECTION INPUT ;\n USE SIGNAL ;\n PORT\n LAYER met1 ;\n \
             POLYGON 0 0 0.2 0 0.1 0.3 ;\n END\n END A",
        );
        let (_, d) = build(&src);
        assert_eq!(codes(&d), ["LB0072"]);
        assert!(
            d[0].message.contains("macro m pin A") && d[0].message.contains("met1"),
            "{}",
            d[0].message
        );
    }

    #[test]
    fn a_diagonal_obstruction_polygon_is_stored_as_its_bounding_rectangle() {
        let src = macro_lef(" OBS\n LAYER met1 ;\n POLYGON 0.1 0.2 0.5 0.2 0.5 0.6 ;\n END");
        let (m, d) = build(&src);
        assert_eq!(codes(&d), ["LB0088"]);
        assert_eq!(d[0].severity(), craft_api::diag::Severity::Note);
        assert!(d[0].message.contains("45 degrees"), "{}", d[0].message);
        assert_eq!(m[0].obstructions.len(), 1);
        let r = m[0].obstructions[0].rect;
        assert_eq!((r.lo.x, r.lo.y, r.hi.x, r.hi.y), (100, 200, 500, 600));
    }

    #[test]
    fn an_obstruction_polygon_with_another_angle_is_lb0100() {
        let src = macro_lef(" OBS\n LAYER met1 ;\n POLYGON 0.1 0.2 0.5 0.2 0.3 0.9 ;\n END");
        let (m, d) = build(&src);
        assert_eq!(codes(&d), ["LB0100"]);
        assert_eq!(d[0].severity(), craft_api::diag::Severity::Error);
        assert!(
            d[0].message.contains("macro m OBS")
                && d[0].message.contains("met1")
                && d[0].message.contains("45 degrees"),
            "{}",
            d[0].message
        );
        assert_eq!(m[0].obstructions.len(), 0);
    }

    #[test]
    fn a_rectilinear_obstruction_polygon_over_the_point_limit_is_lb0072() {
        use std::fmt::Write as _;
        // A staircase of 2 * 2100 + 2 points, closed by two straight edges.
        let n = 2100;
        let mut pts = String::from("0 0");
        for k in 1..=n {
            let (a, b) = (f64::from(k) * 0.01, f64::from(k - 1) * 0.01);
            let _ = write!(pts, " {a:.2} {b:.2} {a:.2} {a:.2}");
        }
        let _ = write!(pts, " 0 {:.2}", f64::from(n) * 0.01);
        let src = macro_lef(&format!(" OBS\n LAYER met1 ;\n POLYGON {pts} ;\n END"));
        let (_, d) = build(&src);
        assert_eq!(codes(&d), ["LB0072"]);
        assert!(d[0].message.contains("met1"), "{}", d[0].message);
    }

    fn pin_polygon(points: &str) -> String {
        macro_lef(&format!(
            " PIN A\n DIRECTION INPUT ;\n USE SIGNAL ;\n PORT\n LAYER met1 ;\n POLYGON {points} ;\n END\n END A"
        ))
    }

    #[test]
    fn bad_polygon_coordinate_is_one_error_named_polygon() {
        let (m, d) = build(&pin_polygon("0 0 0.0005 0 0.2 0.1 0 0.1"));
        assert_eq!(codes(&d), [LB0002.as_str()]);
        assert!(d[0].message.starts_with("POLYGON:"), "{}", d[0].message);
        assert_eq!(m[0].pins[0].shapes, Vec::new());
    }

    #[test]
    fn polygon_without_area_is_kept_like_a_rect_without_area() {
        // Three points on one line, and a four point polygon with a repeated line.
        for pts in ["0 0.1 0.2 0.1 0.4 0.1", "0 0.1 0.2 0.1 0.2 0.1 0 0.1"] {
            let (m, d) = build(&pin_polygon(pts));
            assert!(d.is_empty(), "{pts}: {d:?}");
            let rects: Vec<_> = m[0].pins[0].shapes.iter().map(|s| s.rect).collect();
            assert_eq!(rects.len(), 1, "{pts}");
            assert_eq!(rects[0].lo.y, 100);
            assert_eq!(rects[0].hi.y, 100);
        }
        // A polygon with area is not affected.
        let (m, d) = build(&pin_polygon("0 0 0.2 0 0.2 0.1 0 0.1"));
        assert!(d.is_empty(), "{d:?}");
        assert_eq!(m[0].pins[0].shapes.len(), 1);
        assert_eq!(m[0].pins[0].shapes[0].rect.hi.y, 100);
    }

    #[test]
    fn the_ports_of_a_pin_that_must_be_joined_are_kept() {
        let pin = |name: &str, property: &str| {
            format!(
                " PIN {name}\n DIRECTION OUTPUT ;\n USE SIGNAL ;\n {property}\n PORT\n LAYER met1 ;\n \
                 POLYGON 0 0 0.1 0 0.1 0.2 0 0.2 ;\n END\n PORT\n LAYER met1 ;\n RECT 0.4 0 0.5 0.2 ;\n \
                 END\n END {name}\n"
            )
        };
        let property = "PROPERTY LEF58_MUSTJOINALLPORTS \"MUSTJOINALLPORTS ;\" ;";
        let src = macro_lef(&format!("{}{}", pin("A", ""), pin("Y", property)));
        let (masters, diags) = build(&src);
        assert!(codes(&diags).iter().all(|c| *c != "LB0041"), "{diags:?}");
        let [a, y] = masters[0].pins.as_slice() else {
            panic!("two pins");
        };
        // Without the property the rectangles come before the polygons and no port is kept.
        assert_eq!(a.must_join_ports, [0u32; 0]);
        assert_eq!(a.shapes[0].rect.lo.x, 400);
        assert_eq!(a.ports().count(), 1);
        // With it the shapes are listed port by port.
        assert_eq!(y.must_join_ports, [1, 2]);
        assert_eq!(y.shapes[0].rect.lo.x, 0);
        let got: Vec<i32> = y.ports().map(|p| p[0].rect.lo.x).collect();
        assert_eq!(got, [0, 400]);
    }

    #[test]
    fn via_in_pin_only_is_kept_and_a_pin_given_again_keeps_it() {
        let pin = |name: &str, property: &str, x: &str| {
            format!(
                " PIN {name}\n DIRECTION OUTPUT ;\n USE SIGNAL ;\n {property}\n PORT\n LAYER met1 ;\n \
                 RECT {x} 0 0.9 0.2 ;\n END\n END {name}\n"
            )
        };
        let property = "PROPERTY LEF58_VIAINPINONLY \"VIAINPINONLY ;\" ;";
        let src = macro_lef(&format!(
            "{}{}{}",
            pin("A", "", "0"),
            pin("Y", "", "0.4"),
            pin("Y", property, "0.6")
        ));
        let (masters, _) = build(&src);
        let [a, y] = masters[0].pins.as_slice() else {
            panic!("two pins");
        };
        assert!(!a.via_in_pin_only);
        assert!(y.via_in_pin_only);
        assert_eq!(y.shapes.len(), 2);
    }

    #[test]
    fn a_single_port_of_a_pin_that_must_be_joined_changes_nothing() {
        let pin = " PIN Y\n DIRECTION OUTPUT ;\n USE SIGNAL ;\n \
                   PROPERTY LEF58_MUSTJOINALLPORTS \"MUSTJOINALLPORTS ;\" ;\n PORT\n LAYER met1 ;\n \
                   RECT 0 0 0.1 0.2 ;\n RECT 0.4 0 0.5 0.2 ;\n END\n END Y\n";
        let (masters, _) = build(&macro_lef(pin));
        assert_eq!(masters[0].pins[0].must_join_ports, [0u32; 0]);
        assert_eq!(masters[0].pins[0].shapes.len(), 2);
    }

    #[test]
    fn duplicate_macro_is_error() {
        let src = format!("{}{}", macro_lef(""), macro_lef(""));
        let (m, d) = build(&src);
        assert_eq!(codes(&d), ["LB0005"]);
        assert_eq!(m.len(), 1);
    }

    #[test]
    fn unknown_layer_and_site_are_errors() {
        let src = "MACRO m\n CLASS CORE ;\n SIZE 1 BY 2 ;\n SITE nope ;\n PIN A\n DIRECTION INPUT ;\n USE SIGNAL ;\n PORT\n LAYER nolayer ;\n RECT 0 0 1 1 ;\n END\n END A\nEND m\n";
        let (_, d) = build(src);
        assert_eq!(codes(&d), ["LB0013", "LB0013"]);
    }

    #[test]
    fn a_cell_lef_may_define_its_site() {
        let (dbu, layers, mut sites) = tech_parts();
        let n = sites.len();
        let src = format!(
            "SITE cellsite\n CLASS CORE ;\n SIZE 0.054 BY 0.27 ;\nEND cellsite\n{}",
            macro_lef("").replace("SITE unit", "SITE cellsite")
        );
        let l = lef(&src);
        let mut ctx = Ctx::new();
        cell_sites(&[("c.lef", &l)], dbu, &mut sites, &mut ctx);
        let m = masters(&[("c.lef", &l)], dbu, &layers, &sites, &mut ctx);
        assert_eq!(ctx.finish(), Vec::new());
        assert_eq!(sites.len(), n + 1);
        assert_eq!(sites[n].name, "cellsite");
        assert_eq!(sites[n].size, Point { x: 54, y: 270 });
        assert_eq!(m[0].site, Some(SiteId::new(u32::try_from(n).unwrap())));
        // The name of a site of the technology LEF again is LB0073.
        let again = lef("SITE unit\n CLASS CORE ;\n SIZE 1 BY 1 ;\nEND unit\n");
        let mut ctx = Ctx::new();
        cell_sites(&[("c.lef", &again)], dbu, &mut sites, &mut ctx);
        let d = ctx.finish();
        assert_eq!(codes(&d), ["LB0073"]);
        assert!(d[0].message.contains("site `unit`"), "{}", d[0].message);
        assert_eq!(sites.len(), n + 1);
        // The same site again, with the same class, size and symmetry, is kept once.
        let same = lef(&src);
        let mut ctx = Ctx::new();
        cell_sites(&[("d.lef", &same)], dbu, &mut sites, &mut ctx);
        assert_eq!(ctx.finish(), Vec::new());
        assert_eq!(sites.len(), n + 1);
        // The name again with another size is LB0073.
        let other = lef(&src.replace("0.054 BY 0.27", "0.054 BY 0.54"));
        let mut ctx = Ctx::new();
        cell_sites(&[("e.lef", &other)], dbu, &mut sites, &mut ctx);
        let d = ctx.finish();
        assert_eq!(codes(&d), ["LB0073"]);
        assert!(d[0].message.contains("site `cellsite`"), "{}", d[0].message);
        assert_eq!(sites.len(), n + 1);
    }

    fn span_text<'a>(d: &Diagnostic, src: &'a str) -> &'a str {
        let Location::Span { start, end, .. } = &d.locations[0] else {
            panic!("not a span");
        };
        &src[craft_api::diag::text_index(*start)..craft_api::diag::text_index(*end)]
    }

    fn tech_diags(src: &str) -> Vec<Diagnostic> {
        let mut ctx = Ctx::new();
        tech(&lef(src), "t.tlef", &mut ctx).unwrap();
        ctx.finish()
    }

    #[test]
    fn missing_class_is_a_note() {
        let src = "MACRO m\n SIZE 1 BY 2 ;\nEND m\n";
        let (m, d) = build(src);
        assert_eq!(codes(&d), ["LB0020"]);
        assert_eq!(d[0].severity(), craft_api::diag::Severity::Note);
        assert!(d[0].message.contains("CORE") && d[0].message.contains("p173"));
        assert_eq!(m[0].class, craft_db::library::MasterClass::Core);
    }

    #[test]
    fn missing_size_is_error() {
        let src = "MACRO m\n CLASS CORE ;\nEND m\n";
        let (_, d) = build(src);
        assert_eq!(codes(&d), ["LB0018"]);
        assert_eq!(span_text(&d[0], src), src.trim_end());
    }

    #[test]
    fn duplicate_pin_is_error() {
        let pin = " PIN A\n DIRECTION INPUT ;\n USE SIGNAL ;\n END A\n";
        let other = " PIN A\n DIRECTION OUTPUT ;\n USE SIGNAL ;\n END A\n";
        let (m, d) = build(&macro_lef(&format!("{pin}{other}")));
        assert_eq!(codes(&d), ["LB0041"]);
        assert!(
            d[0].message.contains("duplicate pin `A`"),
            "{}",
            d[0].message
        );
        assert_eq!(m[0].pins.len(), 1);
    }

    #[test]
    fn a_pin_given_twice_with_the_same_direction_and_use_joins_its_ports() {
        let one = " PIN A\n DIRECTION INPUT ;\n USE SIGNAL ;\n PORT\n LAYER met1 ;\n RECT 0 0 1 1 ;\n END\n END A\n";
        let two = one.replace("RECT 0 0 1 1", "RECT 2 2 3 3");
        let (m, d) = build(&macro_lef(&format!("{one}{two}")));
        assert_eq!(codes(&d), ["LB0089"]);
        assert_eq!(d[0].severity(), craft_api::diag::Severity::Note);
        assert_eq!(m[0].pins.len(), 1);
        assert_eq!(m[0].pins[0].shapes.len(), 2);
    }

    #[test]
    fn pin_antenna_layers_become_ids() {
        use craft_db::library::{LayerArea, LayerRatio};
        let pin = " PIN A\n DIRECTION INPUT ;\n USE SIGNAL ;\n ANTENNADIFFAREA 0.5 LAYER met1 ;\n \
                   ANTENNAPARTIALMETALAREA 1.5 ;\n ANTENNAMODEL OXIDE2 ;\n ANTENNAGATEAREA 0.25 ;\n \
                   ANTENNAMAXAREACAR 40 LAYER met2 ;\n PORT\n LAYER met1 ;\n RECT 0 0 1 1 ;\n END\n END A";
        let (m, d) = build(&macro_lef(pin));
        assert_eq!(codes(&d), Vec::<&str>::new(), "{d:?}");
        let a = &m[0].pins[0].antenna;
        // Layers in order of the tech file: li1, mcon, met1, met2.
        let met1 = LayerId::new(2);
        let met2 = LayerId::new(3);
        assert_eq!(
            a.diff_area,
            [LayerArea {
                layer: Some(met1),
                area_um2: 0.5
            }]
        );
        assert_eq!(
            a.partial_metal_area,
            [LayerArea {
                layer: None,
                area_um2: 1.5
            }]
        );
        let [m2] = &a.models[..] else {
            panic!("{:?}", a.models)
        };
        assert_eq!(m2.oxide, 2);
        assert_eq!(m2.gate_area[0].area_um2, 0.25);
        assert_eq!(
            m2.max_area_car,
            [LayerRatio {
                layer: met2,
                ratio: 40.0
            }]
        );
    }

    #[test]
    fn pin_antenna_on_an_unknown_layer_is_lb0013() {
        let pin =
            " PIN A\n DIRECTION INPUT ;\n USE SIGNAL ;\n ANTENNADIFFAREA 0.5 LAYER nope ;\n END A";
        let (_, d) = build(&macro_lef(pin));
        assert_eq!(codes(&d), ["LB0013"]);
        assert!(d[0].message.contains("pin A") && d[0].message.contains("`nope`"));
    }

    #[test]
    fn a_pin_given_twice_joins_its_antenna_data() {
        let one = " PIN A\n DIRECTION INPUT ;\n USE SIGNAL ;\n ANTENNADIFFAREA 0.5 ;\n ANTENNAMODEL OXIDE1 ;\n ANTENNAGATEAREA 1 ;\n END A\n";
        let two = " PIN A\n DIRECTION INPUT ;\n USE SIGNAL ;\n ANTENNADIFFAREA 0.75 ;\n ANTENNAMODEL OXIDE1 ;\n ANTENNAGATEAREA 2 ;\n ANTENNAMODEL OXIDE2 ;\n ANTENNAGATEAREA 3 ;\n END A\n";
        let (m, d) = build(&macro_lef(&format!("{one}{two}")));
        assert_eq!(codes(&d), ["LB0089"]);
        let a = &m[0].pins[0].antenna;
        // The later value for the same layer (here none) wins; a new model is added.
        assert_eq!(a.diff_area.len(), 1);
        assert_eq!(a.diff_area[0].area_um2, 0.75);
        let areas: Vec<(u8, f64)> = a
            .models
            .iter()
            .map(|m| (m.oxide, m.gate_area[0].area_um2))
            .collect();
        assert_eq!(areas, [(1, 2.0), (2, 3.0)]);
    }
    #[test]
    fn a_second_pin_statement_is_compared_after_the_lef_defaults() {
        let bare = " PIN A\n END A\n";
        let explicit = " PIN A\n DIRECTION INPUT ;\n USE SIGNAL ;\n END A\n";
        let (m, d) = build(&macro_lef(&format!("{bare}{explicit}")));
        assert!(codes(&d).contains(&"LB0089"), "{d:?}");
        assert!(!codes(&d).contains(&"LB0041"), "{d:?}");
        assert_eq!(m[0].pins.len(), 1);
        let power = " PIN A\n USE POWER ;\n END A\n";
        let (_, d) = build(&macro_lef(&format!("{bare}{power}")));
        assert!(codes(&d).contains(&"LB0041"), "{d:?}");
    }

    #[test]
    fn non_finite_values_are_errors() {
        let mut ctx = Ctx::new();
        let mut t = lef(TECH);
        t.layers[0].width = Some(0.0);
        tech(&t, "t.tlef", &mut ctx).unwrap();
        assert_eq!(codes(&ctx.finish()), ["LB0007"]);
        let (dbu, layers, sites) = tech_parts();
        let mut l = lef(&macro_lef(
            " PIN A\n DIRECTION INPUT ;\n USE SIGNAL ;\n PORT\n LAYER met1 ;\n RECT 0 0 1 1 ;\n END\n END A",
        ));
        l.macros[0].pins[0].shapes[0].rect[2] = f64::NAN;
        let mut ctx = Ctx::new();
        masters(&[("c.lef", &l)], dbu, &layers, &sites, &mut ctx);
        assert_eq!(codes(&ctx.finish()), ["LB0007"]);
    }

    #[test]
    fn missing_edge_capacitance_is_unknown() {
        let src = TECH.replace("  EDGECAPACITANCE 40.567E-6 ;\nEND met1", "END met1");
        let mut ctx = Ctx::new();
        let (_, _, layers, _) = tech(&lef(&src), "t.tlef", &mut ctx).unwrap();
        assert_eq!(codes(&ctx.finish()), ["LB0011"]);
        assert!(layers[2].c_ff_per_um.is_none());
        assert!(layers[2].r_kohm_per_um.is_some());
    }

    #[test]
    fn routing_layer_without_pitch_is_error() {
        let src = TECH.replace("  PITCH 0.34 ;\n", "");
        let d = tech_diags(&src);
        assert_eq!(codes(&d), ["LB0018"]);
        assert!(span_text(&d[0], &src).starts_with("LAYER met1"));
    }

    #[test]
    fn missing_offset_is_half_the_pitch() {
        // met1 has PITCH 0.34 (one value, so both axes) and OFFSET 0.17.
        let src = TECH.replace("  OFFSET 0.17 ;\n", "");
        let mut ctx = Ctx::new();
        let (_, _, layers, _) = tech(&lef(&src), "t.tlef", &mut ctx).unwrap();
        let d = ctx.finish();
        assert_eq!(codes(&d), ["LB0020"]);
        assert!(d[0].message.contains("half the pitch") && d[0].message.contains("p103"));
        assert_eq!(layers[2].offset, Point { x: 170, y: 170 });
        // li1 has a two-value pitch, 0.46 0.34.
        let src = TECH.replace("  OFFSET 0.23 0.17 ;\n", "");
        let mut ctx = Ctx::new();
        let (_, _, layers, _) = tech(&lef(&src), "t.tlef", &mut ctx).unwrap();
        assert_eq!(layers[0].offset, Point { x: 230, y: 170 });
        // An odd pitch is rounded down and says so.
        let src = TECH
            .replace("PITCH 0.34 ;", "PITCH 0.341 ;")
            .replace("  OFFSET 0.17 ;\n", "");
        let mut ctx = Ctx::new();
        let (_, _, layers, _) = tech(&lef(&src), "t.tlef", &mut ctx).unwrap();
        assert_eq!(codes(&ctx.finish()), ["LB0020", "LB0037"]);
        assert_eq!(layers[2].offset, Point { x: 170, y: 170 });
    }

    #[test]
    fn unknown_values_are_errors() {
        let pin = |extra: &str| macro_lef(&format!(" PIN A\n {extra}\n END A"));
        let (_, d) = build(&pin("DIRECTION INPUT ;\n USE TIEOFF ;"));
        assert_eq!(codes(&d), ["LB0016"]);
        assert!(d[0].message.contains("TIEOFF"));
        let (_, d) = build(&pin("DIRECTION SIDEWAYS ;\n USE SIGNAL ;"));
        assert_eq!(codes(&d), ["LB0016"]);
        let d = tech_diags(&TECH.replace("DIRECTION HORIZONTAL", "DIRECTION SIDEWAYS"));
        assert_eq!(codes(&d), ["LB0016"]);
        let d = tech_diags(&TECH.replace("CLASS CORE ;", "CLASS WEIRD ;"));
        assert_eq!(codes(&d), ["LB0016"]);
        let src = TECH.replace("  CLASS CORE ;\n", "");
        let d = tech_diags(&src);
        assert_eq!(codes(&d), ["LB0018"]);
        assert!(span_text(&d[0], &src).starts_with("SITE unit"));
        let d = tech_diags(&TECH.replace("MANUFACTURINGGRID 0.005 ;", ""));
        assert_eq!(codes(&d), ["LB0019"]);
    }

    #[test]
    fn published_pin_defaults_are_notes() {
        let pin = |extra: &str| macro_lef(&format!(" PIN A\n {extra}\n END A"));
        let (m, d) = build(&pin("USE SIGNAL ;"));
        assert_eq!(codes(&d), ["LB0020"]);
        assert_eq!(d[0].severity(), craft_api::diag::Severity::Note);
        assert!(d[0].message.contains("INPUT") && d[0].message.contains("p196"));
        assert_eq!(
            m[0].pins[0].direction,
            craft_db::library::PinDirection::Input
        );
        let (m, d) = build(&pin("DIRECTION INPUT ;"));
        assert_eq!(codes(&d), ["LB0020"]);
        assert!(d[0].message.contains("SIGNAL") && d[0].message.contains("p202"));
        assert_eq!(m[0].pins[0].use_, Signal);
    }

    #[test]
    fn pin_directions_and_uses_of_the_reference() {
        use craft_db::library::PinDirection as D;
        for (dir, want) in [
            ("INPUT", D::Input),
            ("OUTPUT", D::Output),
            ("OUTPUT TRISTATE", D::Output),
            ("INOUT", D::Inout),
        ] {
            let src = macro_lef(&format!(
                " PIN A\n DIRECTION {dir} ;\n USE SIGNAL ;\n END A"
            ));
            let (m, d) = build(&src);
            assert!(d.is_empty(), "{dir}: {d:?}");
            assert_eq!(m[0].pins[0].direction, want);
        }
        let src = macro_lef(" PIN A\n DIRECTION FEEDTHRU ;\n USE SIGNAL ;\n END A");
        let (m, d) = build(&src);
        assert_eq!(codes(&d), ["LB0037"]);
        assert_eq!(m[0].pins[0].direction, D::Inout);
        for (u, want) in [
            ("SIGNAL", Signal),
            ("ANALOG", Analog),
            ("CLOCK", Clock),
            ("POWER", Power),
            ("GROUND", craft_db::library::PinUse::Ground),
        ] {
            let src = macro_lef(&format!(" PIN A\n DIRECTION INPUT ;\n USE {u} ;\n END A"));
            let (m, d) = build(&src);
            assert!(d.is_empty(), "{u}: {d:?}");
            assert_eq!(m[0].pins[0].use_, want);
        }
    }

    #[test]
    fn every_published_macro_class_is_accepted() {
        use craft_db::library::ClassSub as S;
        use craft_db::library::MasterClass as C;
        let exact = [
            ("CORE", C::Core),
            ("CORE SPACER", C::CoreSpacer),
            ("CORE WELLTAP", C::CoreWelltap),
            ("CORE ANTENNACELL", C::CoreAntenna),
            ("CORE TIEHIGH", C::CoreTieHigh),
            ("CORE TIELOW", C::CoreTieLow),
            ("CORE FEEDTHRU", C::CoreFeedthru),
            ("BLOCK", C::Block),
            ("COVER", C::Cover),
            ("RING", C::Ring),
            ("PAD", C::Pad),
            ("ENDCAP", C::Endcap),
        ];
        let mapped = [
            ("BLOCK BLACKBOX", C::Block),
            ("BLOCK SOFT", C::Block),
            ("ENDCAP PRE", C::Endcap),
            ("ENDCAP POST", C::Endcap),
        ];
        let kept = [
            ("COVER BUMP", C::Cover, S::CoverBump),
            ("PAD INPUT", C::Pad, S::PadInput),
            ("PAD OUTPUT", C::Pad, S::PadOutput),
            ("PAD INOUT", C::Pad, S::PadInout),
            ("PAD POWER", C::Pad, S::PadPower),
            ("PAD SPACER", C::Pad, S::PadSpacer),
            ("PAD AREAIO", C::Pad, S::PadAreaIo),
            ("ENDCAP TOPLEFT", C::Endcap, S::EndcapTopLeft),
            ("ENDCAP TOPRIGHT", C::Endcap, S::EndcapTopRight),
            ("ENDCAP BOTTOMLEFT", C::Endcap, S::EndcapBottomLeft),
            ("ENDCAP BOTTOMRIGHT", C::Endcap, S::EndcapBottomRight),
        ];
        let lef = |class: &str| format!("MACRO m\n CLASS {class} ;\n SIZE 1 BY 2 ;\nEND m\n");
        for (class, want) in exact {
            let (m, d) = build(&lef(class));
            assert!(d.is_empty(), "{class}: {d:?}");
            assert_eq!(m[0].class, want, "{class}");
        }
        for (class, want, sub) in kept {
            let (m, d) = build(&lef(class));
            assert!(d.is_empty(), "{class}: {d:?}");
            assert_eq!(m[0].class, want, "{class}");
            assert_eq!(m[0].io.as_ref().and_then(|i| i.sub), Some(sub), "{class}");
            assert_eq!(sub.lef_words(), class);
        }
        for (class, want) in mapped {
            let (m, d) = build(&lef(class));
            assert_eq!(codes(&d), ["LB0037"], "{class}");
            assert_eq!(d[0].severity(), craft_api::diag::Severity::Note);
            assert!(d[0].message.contains(class), "{}", d[0].message);
            assert_eq!(m[0].class, want, "{class}");
        }
    }

    #[test]
    fn diagonal_layer_directions_are_kept() {
        use craft_db::library::Direction as D;
        let mut ctx = Ctx::new();
        let src = TECH
            .replace("DIRECTION HORIZONTAL", "DIRECTION DIAG45")
            .replace(
                "DIRECTION VERTICAL ;\n  PITCH 0.46 0.34",
                "DIRECTION DIAG135 ;\n  PITCH 0.46 0.34",
            );
        let (_, _, layers, _) = tech(&lef(&src), "t.tlef", &mut ctx).unwrap();
        assert_eq!(ctx.finish(), vec![]);
        assert_eq!(layers[0].direction, Some(D::Diag135));
        assert_eq!(layers[2].direction, Some(D::Diag45));
    }

    #[test]
    fn missing_character_statements_use_the_published_defaults() {
        let src = TECH.replace("BUSBITCHARS \"[]\" ;\nDIVIDERCHAR \"/\" ;\n", "");
        let d = tech_diags(&src);
        assert_eq!(codes(&d), ["LB0020", "LB0020"]);
        assert!(d[0].message.contains("BUSBITCHARS") && d[0].message.contains("[]"));
        assert!(d[1].message.contains("DIVIDERCHAR") && d[1].message.contains('/'));
        assert!(d.iter().all(|x| x.message.contains("p15")));
        assert_eq!(tech_diags(TECH), vec![]);
    }

    #[test]
    fn value_spans_point_at_the_statement() {
        let src = TECH.replace("PITCH 0.46 0.34", "PITCH 0.4600001 0.34");
        let d = tech_diags(&src);
        assert_eq!(codes(&d), ["LB0002"]);
        assert_eq!(span_text(&d[0], &src), "PITCH 0.4600001 0.34 ;");
        let src = macro_lef("").replace("SIZE 1 BY 2", "SIZE 1.0001 BY 2");
        let (_, d) = build(&src);
        assert_eq!(codes(&d), ["LB0002"]);
        assert_eq!(span_text(&d[0], &src), "SIZE 1.0001 BY 2 ;");
    }
}
