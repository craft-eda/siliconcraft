//! Layers, sites and cell geometry from LEF.

use std::collections::HashSet;

use sc_api::diag::Diagnostic;
use sc_core::geom::{Dbu, Point, Rect};
use sc_core::id::{FootprintId, LayerId, SiteId};
use sc_core::units::DbuPerMicron;
use sc_db::library::{
    Direction, Layer, LayerKind, Master, MasterClass, MasterPin, PinDirection, PinUse, Shape, Site,
    SiteClass, Symmetry,
};
use sc_io::Span;
use sc_io::lef::{Lef, Macro, Pin};

use crate::codes::{LB0002, LB0005, LB0006, LB0007, LB0011, LB0013, LB0016};
use crate::ctx::Ctx;

/// Replaces `-0.0` with `0.0`.
fn clean(v: f64) -> f64 {
    if v == 0.0 { 0.0 } else { v }
}

/// Converts microns to DBU; an error is reported at `span` and gives `0`.
fn conv(dbu: DbuPerMicron, v: f64, file: &str, span: Span, what: &str, ctx: &mut Ctx) -> Dbu {
    if !v.is_finite() {
        ctx.error(
            LB0007,
            format!("{what} is not finite"),
            Some(span.loc(file)),
        );
        return 0;
    }
    match dbu.to_dbu(v) {
        Ok(d) => d,
        Err(e) => {
            ctx.error(LB0002, format!("{what}: {e}"), Some(span.loc(file)));
            0
        }
    }
}

fn pair(
    dbu: DbuPerMicron,
    v: Option<(f64, f64)>,
    file: &str,
    span: Span,
    what: &str,
    ctx: &mut Ctx,
) -> Point {
    let (x, y) = v.unwrap_or((0.0, 0.0));
    Point {
        x: conv(dbu, x, file, span, what, ctx),
        y: conv(dbu, y, file, span, what, ctx),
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
pub(crate) fn tech(
    tech: &Lef,
    file: &str,
    ctx: &mut Ctx,
) -> Option<(DbuPerMicron, Dbu, Vec<Layer>, Vec<Site>)> {
    let Some(m) = &tech.dbu_per_micron else {
        ctx.error(
            LB0006,
            "the technology LEF has no `DATABASE MICRONS`",
            Some(Span { start: 0, end: 0 }.loc(file)),
        );
        return None;
    };
    let Ok(dbu) = DbuPerMicron::new(m.value) else {
        ctx.error(LB0006, "`DATABASE MICRONS` is zero", Some(m.span.loc(file)));
        return None;
    };
    let grid = match &tech.manufacturing_grid {
        Some(g) => conv(dbu, g.value, file, g.span, "MANUFACTURINGGRID", ctx).max(1),
        None => 1,
    };
    let sites = tech
        .sites
        .iter()
        .map(|s| {
            let size = pair(dbu, Some(s.size), file, s.span, "site SIZE", ctx);
            let class = match &s.class {
                Some(c) if c.to_ascii_uppercase().starts_with("PAD") => SiteClass::Pad,
                _ => SiteClass::Core,
            };
            Site {
                name: s.name.clone(),
                class,
                size,
                symmetry: symmetry(&s.symmetry),
            }
        })
        .collect();
    let layers = tech
        .layers
        .iter()
        .map(|l| layer(l, dbu, file, ctx))
        .collect();
    Some((dbu, grid, layers, sites))
}

fn layer(l: &sc_io::lef::Layer, dbu: DbuPerMicron, file: &str, ctx: &mut Ctx) -> Layer {
    let at = Some(l.span.loc(file));
    let kind = match l.kind.to_ascii_uppercase().as_str() {
        "ROUTING" => LayerKind::Routing,
        "CUT" => LayerKind::Cut,
        "MASTERSLICE" => LayerKind::Masterslice,
        "OVERLAP" => LayerKind::Overlap,
        "IMPLANT" => LayerKind::Implant,
        _ => {
            ctx.error(
                LB0016,
                format!("layer {}: unknown TYPE `{}`", l.name, l.kind),
                at.clone(),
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
        _ => None,
    };
    let what = format!("layer {}", l.name);
    let pitch = pair(dbu, l.pitch, file, l.span, &format!("{what} PITCH"), ctx);
    let offset = pair(dbu, l.offset, file, l.span, &format!("{what} OFFSET"), ctx);
    let width = l.width.map_or(0, |w| {
        conv(dbu, w, file, l.span, &format!("{what} WIDTH"), ctx)
    });
    let (mut r, mut c, mut via_r) = (None, None, None);
    if kind == LayerKind::Routing {
        // Unit R = RPERSQ / WIDTH ohm/um, stored as kOhm/um.
        r = l.rpersq.zip(l.width).map(|(rs, w)| rs / w / 1000.0);
        // Unit C = CPERSQDIST * WIDTH + 2 * EDGECAPACITANCE pF/um, stored as fF/um.
        c = l
            .cpersqdist
            .zip(l.width)
            .map(|(cs, w)| (cs * w + 2.0 * l.edge_capacitance.unwrap_or(0.0)) * 1000.0);
        if r.is_none() || c.is_none() {
            ctx.fold(
                LB0011,
                "routing layer",
                "routing layer without resistance or capacitance",
                at.clone(),
            );
        }
        for (v, n) in [(&mut r, "resistance"), (&mut c, "capacitance")] {
            if v.is_some_and(|x| !x.is_finite()) {
                ctx.error(LB0007, format!("{what}: {n} is not finite"), at.clone());
                *v = None;
            }
        }
    } else if kind == LayerKind::Cut {
        via_r = l.cut_resistance.map(|v| v / 1000.0);
        if via_r.is_some_and(|x| !x.is_finite()) {
            ctx.error(LB0007, format!("{what}: RESISTANCE is not finite"), at);
            via_r = None;
        }
    }
    Layer {
        name: l.name.clone(),
        kind,
        direction,
        pitch,
        offset,
        width,
        r_kohm_per_um: r.map(clean),
        c_ff_per_um: c.map(clean),
        via_r_kohm: via_r.map(clean),
    }
}

fn class(m: &Macro, file: &str, ctx: &mut Ctx) -> MasterClass {
    let words = m.class.as_deref().unwrap_or("CORE").to_ascii_uppercase();
    match words.as_str() {
        "CORE" => MasterClass::Core,
        "CORE SPACER" => MasterClass::CoreSpacer,
        "CORE WELLTAP" => MasterClass::CoreWelltap,
        "CORE ANTENNACELL" => MasterClass::CoreAntenna,
        "BLOCK" => MasterClass::Block,
        w if w.starts_with("PAD") => MasterClass::Pad,
        w if w.starts_with("ENDCAP") => MasterClass::Endcap,
        _ => {
            ctx.error(
                LB0016,
                format!("macro {}: unknown CLASS `{words}`", m.name),
                Some(m.span.loc(file)),
            );
            MasterClass::Core
        }
    }
}

struct Geo<'a> {
    dbu: DbuPerMicron,
    layers: &'a [Layer],
    file: &'a str,
    origin: (f64, f64),
}

impl Geo<'_> {
    fn coord(&self, v: f64, origin: f64, span: Span, ctx: &mut Ctx) -> Dbu {
        conv(self.dbu, v - origin, self.file, span, "RECT", ctx)
    }

    fn shape(&self, shape: &sc_io::lef::Shape, ctx: &mut Ctx) -> Option<Shape> {
        let Some(idx) = self.layers.iter().position(|l| l.name == shape.layer) else {
            ctx.error(
                LB0013,
                format!("unknown layer `{}`", shape.layer),
                Some(shape.span.loc(self.file)),
            );
            return None;
        };
        let [x1, y1, x2, y2] = shape.rect;
        let (ox, oy) = self.origin;
        let sp = shape.span;
        let lo = Point {
            x: self.coord(x1, ox, sp, ctx),
            y: self.coord(y1, oy, sp, ctx),
        };
        let hi = Point {
            x: self.coord(x2, ox, sp, ctx),
            y: self.coord(y2, oy, sp, ctx),
        };
        Some(Shape {
            layer: LayerId::new(u32::try_from(idx).ok()?),
            rect: Rect::new(lo, hi),
        })
    }
}

fn pin_direction(p: &Pin) -> PinDirection {
    let d = p.direction.as_deref().unwrap_or("").to_ascii_uppercase();
    if d.starts_with("INPUT") {
        PinDirection::Input
    } else if d.starts_with("OUTPUT") {
        PinDirection::Output
    } else {
        PinDirection::Inout
    }
}

fn pin_use(p: &Pin) -> PinUse {
    match p.use_.as_deref().map(str::to_ascii_uppercase).as_deref() {
        Some("CLOCK") => PinUse::Clock,
        Some("POWER") => PinUse::Power,
        Some("GROUND") => PinUse::Ground,
        _ => PinUse::Signal,
    }
}

/// Builds the geometry of every macro of the cell LEF files, sorted by name.
///
/// Electrical fields keep their defaults. Each cell LEF's own `DATABASE MICRONS` must divide
/// `dbu` (`LB0006`).
pub(crate) fn masters(
    lefs: &[(&str, &Lef)],
    dbu: DbuPerMicron,
    layers: &[Layer],
    sites: &[Site],
    ctx: &mut Ctx,
) -> Vec<Master> {
    let mut out: Vec<Master> = Vec::new();
    let mut seen: HashSet<&str> = HashSet::new();
    for &(file, lef) in lefs {
        if let Some(m) = lef
            .dbu_per_micron
            .as_ref()
            .filter(|m| m.value == 0 || !dbu.get().is_multiple_of(m.value))
        {
            ctx.error(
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
                    Diagnostic::error(LB0005, format!("duplicate macro `{}`", m.name))
                        .at(m.span.loc(file)),
                );
                continue;
            }
            out.push(master(m, file, dbu, layers, sites, ctx));
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

fn master(
    m: &Macro,
    file: &str,
    dbu: DbuPerMicron,
    layers: &[Layer],
    sites: &[Site],
    ctx: &mut Ctx,
) -> Master {
    let geo = Geo {
        dbu,
        layers,
        file,
        origin: m.origin,
    };
    let class = class(m, file, ctx);
    if m.size.is_none() {
        ctx.error(
            LB0002,
            format!("macro {} has no SIZE", m.name),
            Some(m.span.loc(file)),
        );
    }
    let size = pair(dbu, m.size, file, m.span, "SIZE", ctx);
    let site_id = m.site.as_ref().and_then(|n| {
        let found = sites.iter().position(|s| &s.name == n);
        if found.is_none() {
            ctx.error(
                LB0013,
                format!("macro {}: unknown site `{n}`", m.name),
                Some(m.span.loc(file)),
            );
        }
        found.and_then(|i| u32::try_from(i).ok()).map(SiteId::new)
    });
    let mut pins: Vec<MasterPin> = Vec::new();
    for p in &m.pins {
        if pins.iter().any(|q| q.name == p.name) {
            ctx.push(
                Diagnostic::error(
                    LB0005,
                    format!("macro {}: duplicate pin `{}`", m.name, p.name),
                )
                .at(p.span.loc(file)),
            );
            continue;
        }
        let shapes = p.shapes.iter().filter_map(|s| geo.shape(s, ctx)).collect();
        pins.push(MasterPin {
            name: p.name.clone(),
            direction: pin_direction(p),
            use_: pin_use(p),
            cap_ff: 0.0,
            rise_cap_ff: None,
            fall_cap_ff: None,
            max_transition_ps: None,
            max_cap_ff: None,
            function: None,
            three_state: None,
            shapes,
        });
    }
    pins.sort_by(|a, b| a.name.cmp(&b.name));
    let obstructions = m.obs.iter().filter_map(|s| geo.shape(s, ctx)).collect();
    Master {
        name: m.name.clone(),
        class,
        size,
        site: site_id,
        symmetry: symmetry(&m.symmetry),
        area_um2: None,
        dont_use: false,
        liberty_footprint: None,
        pins,
        obstructions,
        seq: None,
        arcs: Vec::new(),
        family: None,
        footprint: FootprintId::new(0),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use sc_api::diag::{Code, Diagnostic, Location};
    use sc_core::geom::Point;

    use super::*;
    use crate::codes::{LB0002, LB0006};
    use sc_db::library::PinUse::{Clock, Power, Signal};

    pub(crate) const TECH: &str = r"
VERSION 5.7 ;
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
  RESISTANCE RPERSQ 0.125 ;
  CAPACITANCE CPERSQDIST 25.7784E-6 ;
END met2
";

    pub(crate) fn lef(src: &str) -> Lef {
        sc_io::lef::read(src.as_bytes(), "t.lef").unwrap().0
    }

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() <= 1e-12 * b.abs()
    }

    fn codes(d: &[Diagnostic]) -> Vec<&str> {
        d.iter().map(|d| d.code.as_str()).collect()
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
        let src = format!("{TECH}LAYER met3\n TYPE ROUTING ;\n WIDTH 0.3 ;\nEND met3\n");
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
            " PIN A\n DIRECTION INPUT ;\n PORT\n LAYER met1 ;\n RECT 0 0 0.0005 1 ;\n END\n END A",
        );
        let (_, d) = build(&src);
        assert_eq!(codes(&d), [LB0002.as_str()]);
        let at = src.find("0.0005").unwrap();
        let Location::Span { file, start, end } = &d[0].locations[0] else {
            panic!("not a span");
        };
        assert_eq!(file, "c.lef");
        assert!(*start as usize <= at && at + 6 <= *end as usize);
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
        assert_eq!((r.lo.x, r.lo.y, r.hi.x, r.hi.y), (0, 0, 200, 200));
        assert_eq!(m[0].size, Point { x: 1000, y: 2000 });
        assert!(m[0].site.is_some());
    }

    #[test]
    fn classes_pins_and_order() {
        let src = "MACRO z\n CLASS CORE SPACER ;\n SIZE 1 BY 2 ;\nEND z\nMACRO a\n CLASS BLOCK ;\n SIZE 1 BY 2 ;\n PIN VPWR\n DIRECTION INOUT ;\n USE POWER ;\n END VPWR\n PIN CLK\n DIRECTION INPUT ;\n USE CLOCK ;\n END CLK\n PIN B\n DIRECTION OUTPUT TRISTATE ;\n USE ANALOG ;\n END B\n OBS\n LAYER met1 ;\n RECT 0 0 1 1 ;\n END\nEND a\nMACRO q\n CLASS WEIRD ;\n SIZE 1 BY 2 ;\nEND q\n";
        let (m, d) = build(src);
        assert_eq!(codes(&d), ["LB0016"]);
        let names: Vec<_> = m.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(names, ["a", "q", "z"]);
        assert_eq!(m[0].class, sc_db::library::MasterClass::Block);
        assert_eq!(m[2].class, sc_db::library::MasterClass::CoreSpacer);
        let pins: Vec<_> = m[0]
            .pins
            .iter()
            .map(|p| (p.name.as_str(), p.use_))
            .collect();
        assert_eq!(pins, [("B", Signal), ("CLK", Clock), ("VPWR", Power)]);
        assert_eq!(m[0].pins[0].direction, sc_db::library::PinDirection::Output);
        assert_eq!(m[0].obstructions.len(), 1);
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
        let src = "MACRO m\n CLASS CORE ;\n SIZE 1 BY 2 ;\n SITE nope ;\n PIN A\n DIRECTION INPUT ;\n PORT\n LAYER nolayer ;\n RECT 0 0 1 1 ;\n END\n END A\nEND m\n";
        let (_, d) = build(src);
        assert_eq!(codes(&d), ["LB0013", "LB0013"]);
        let _ = Code::new("LB0013");
    }
}
