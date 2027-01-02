//! Writes the routing: `VIAS`, `GCELLGRID`, regular wiring in `NETS` and special wiring in
//! `SPECIALNETS`.
//!
//! Every row is its own wiring statement with its status, so the reader makes the same rows in
//! the same order within a net. A regular path writes `WIDTH` (DEF 6.0) only when its width is
//! not the default width of its layer, and an extension only when the row has one.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use craft_core::geom::{Orient, Point};
use craft_core::id::{NetId, SegId, ViaId};
use craft_core::mask::{Mask, ViaMask};
use craft_core::names::NameLookup;
use craft_db::{RouteKind, RouteStatus, SegForm, TrackDir, ViaRef};

use super::{Pos, R, SpecialViaForm, Writer, corner, escape, fail, orient, rect_text};
use crate::codes::{DEF0206, DEF0210, DEF0217, DEF0218, DEF0219, DEF0226};
use crate::def::load_route::same_shapes;

/// The rows of each net: segments and vias, each in ID order.
pub(super) struct NetRows {
    segs: Vec<Vec<SegId>>,
    vias: Vec<Vec<ViaId>>,
}

fn status(s: RouteStatus) -> &'static str {
    match s {
        RouteStatus::Routed => "ROUTED",
        RouteStatus::Fixed => "FIXED",
        RouteStatus::Cover => "COVER",
        RouteStatus::NoShield => "NOSHIELD",
    }
}

/// A point with its extension: `( x y [ext] )`.
fn point(p: Point, ext: Option<i32>) -> String {
    match ext {
        Some(e) => format!("( {} {} {e} )", p.x, p.y),
        None => corner(p),
    }
}

/// `MASK n ` before the shape or point it is for, or nothing.
fn mask(m: Mask) -> String {
    m.map_or(String::new(), |m| format!("MASK {m} "))
}

/// `MASK viaMaskNum ` before the via name, or nothing.
fn via_mask(m: ViaMask) -> String {
    if m.is_none() {
        String::new()
    } else {
        format!("MASK {m} ")
    }
}

impl Writer<'_> {
    /// The live rows of each net, in ID order. A live row on a net that is not live is
    /// `DEF0210`.
    pub(super) fn net_rows(&self) -> R<NetRows> {
        let d = self.d;
        let n = d.nets.len() as usize;
        let mut rows = NetRows {
            segs: vec![Vec::new(); n],
            vias: vec![Vec::new(); n],
        };
        let live = |net: NetId| net.raw() < d.nets.len() && d.nets.is_alive(net);
        for i in (0..d.segs.len()).filter(|&i| *d.segs.alive.get(i)) {
            let net = *d.segs.net.get(i);
            if !live(net) {
                return fail(
                    DEF0210,
                    format!(
                        "route segment {i} is on net {}, which is not live",
                        net.raw()
                    ),
                );
            }
            rows.segs[net.index()].push(SegId::new(i));
        }
        for i in (0..d.vias.len()).filter(|&i| *d.vias.alive.get(i)) {
            let net = *d.vias.net.get(i);
            if !live(net) {
                return fail(
                    DEF0210,
                    format!("via {i} is on net {}, which is not live", net.raw()),
                );
            }
            rows.vias[net.index()].push(ViaId::new(i));
        }
        Ok(rows)
    }

    /// `DEF0219` for a path of zero length, which DEF forbids.
    fn check_length(net: &str, r: &craft_db::Seg) -> R<()> {
        if r.form == SegForm::Path && r.a == r.b {
            return fail(
                DEF0219,
                format!(
                    "net `{net}` has a path of zero length at ( {} {} ), which DEF forbids",
                    r.a.x, r.a.y
                ),
            );
        }
        Ok(())
    }

    /// The name, bottom layer and top layer of a via definition.
    fn via_of(&self, v: ViaRef) -> R<(String, u32)> {
        match v {
            ViaRef::Lib(i) => match self.libs.vias().get(i as usize) {
                Some(def) => Ok((escape(&def.name, "via", Pos::Wire)?, def.bottom.raw())),
                None => fail(
                    DEF0210,
                    format!("library via {i} is not in the library set"),
                ),
            },
            ViaRef::Design(id) => {
                let t = &self.d.via_defs;
                if id.raw() >= t.len() || !t.is_alive(id) {
                    return fail(DEF0210, format!("via definition {} is not live", id.raw()));
                }
                let name = self.d.name(*t.name.get(id.raw()));
                Ok((
                    escape(name, "via", Pos::Wire)?,
                    t.bottom.get(id.raw()).raw(),
                ))
            }
        }
    }

    fn orient_suffix(o: Orient) -> String {
        if o == Orient::N {
            String::new()
        } else {
            format!(" {}", orient(o))
        }
    }

    /// The regular wiring of net `n`: one `+ STATUS ...` statement per row.
    pub(super) fn regular_wiring(&self, n: NetId, rows: &NetRows) -> R<String> {
        let d = self.d;
        let net = d.net_name(n);
        let mut out = String::new();
        for &s in &rows.segs[n.index()] {
            let r = d.segs.row(s);
            if r.kind != RouteKind::Regular {
                continue;
            }
            Self::check_length(&net, &r)?;
            if r.status == RouteStatus::NoShield && self.six {
                return fail(
                    DEF0218,
                    format!("net `{net}` has NOSHIELD wiring, which DEF 6.0 removes"),
                );
            }
            let layer = self.layer_name(r.layer.raw(), "a route segment", Pos::Wire)?;
            let st = status(r.status);
            match r.form {
                SegForm::Path => {
                    // What the reader gives a wire without a width.
                    let default = self.libs.wire_width(r.layer, r.a.y == r.b.y);
                    let width = if r.width == default {
                        String::new()
                    } else if self.six {
                        format!(" WIDTH {}", r.width)
                    } else {
                        return fail(
                            DEF0217,
                            format!(
                                "net `{net}` has a wire {} wide on a layer {default} wide, which DEF 5.8 cannot write",
                                r.width
                            ),
                        );
                    };
                    let _ = write!(
                        out,
                        "\n   + {st} {layer} {}{width} {}{}",
                        point(r.a, r.ext_a),
                        mask(r.mask),
                        point(r.b, r.ext_b)
                    );
                }
                SegForm::Rect => {
                    let _ = write!(
                        out,
                        "\n   + {st} {layer} {} {}RECT ( 0 0 {} {} )",
                        corner(r.a),
                        mask(r.mask),
                        i64::from(r.b.x) - i64::from(r.a.x),
                        i64::from(r.b.y) - i64::from(r.a.y)
                    );
                }
                SegForm::Virtual => {
                    let _ = write!(
                        out,
                        "\n   + {st} {layer} {} VIRTUAL {}",
                        corner(r.a),
                        corner(r.b)
                    );
                }
            }
        }
        for &v in &rows.vias[n.index()] {
            let r = d.vias.row(v);
            if r.kind != RouteKind::Regular {
                continue;
            }
            if r.status == RouteStatus::NoShield && self.six {
                return fail(
                    DEF0218,
                    format!("net `{net}` has NOSHIELD wiring, which DEF 6.0 removes"),
                );
            }
            let (name, bottom) = self.via_of(r.via)?;
            let layer = self.layer_name(bottom, "a via", Pos::Wire)?;
            let _ = write!(
                out,
                "\n   + {} {layer} {} {}{name}{}",
                status(r.status),
                corner(r.at),
                via_mask(r.mask),
                Self::orient_suffix(r.orient)
            );
        }
        Ok(out)
    }

    /// Appends one special via to `line` in the chosen form. `open_path` is the status of the
    /// path before it, if the last item is a path; the result is the same for the next item.
    fn special_via(
        &self,
        line: &mut String,
        r: &craft_db::Via,
        open_path: Option<RouteStatus>,
    ) -> R<Option<RouteStatus>> {
        let (name, bottom) = self.via_of(r.via)?;
        let shape = r
            .shape
            .keyword()
            .map_or(String::new(), |k| format!(" + SHAPE {k}"));
        if self.special_via_form == SpecialViaForm::Path {
            // A via is a point of a routed path, on its bottom layer.
            let layer = self.layer_name(bottom, "a via", Pos::Wire)?;
            let width = self.libs.layers()[bottom as usize].width;
            let start = if open_path == Some(r.status) {
                "\n     NEW".to_owned()
            } else {
                format!("\n   + {}", status(r.status))
            };
            let _ = write!(
                line,
                "{start} {layer} {width}{shape} {} {}{name}{}",
                corner(r.at),
                via_mask(r.mask),
                Self::orient_suffix(r.orient)
            );
            return Ok(Some(r.status));
        }
        let _ = write!(
            line,
            "\n   + {}{shape} + {}VIA {name}{} {}",
            status(r.status),
            if r.mask.is_none() {
                String::new()
            } else {
                format!("MASK {} + ", r.mask)
            },
            Self::orient_suffix(r.orient),
            corner(r.at)
        );
        Ok(None)
    }

    /// The `SPECIALNETS` entries: nets with special wiring, in net ID order.
    #[allow(
        clippy::too_many_lines,
        reason = "the wires and vias of a net, then the ring nets"
    )]
    pub(super) fn special_nets(&self, rows: &NetRows) -> R<Vec<String>> {
        let d = self.d;
        let mut out = Vec::new();
        let mut matched: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        for n in (0..d.nets.len()).filter(|&n| d.nets.is_alive(NetId::new(n))) {
            let id = NetId::new(n);
            let special_seg = rows.segs[id.index()]
                .iter()
                .any(|&s| *d.segs.kind.get(s.raw()) == RouteKind::Special);
            let special_via = rows.vias[id.index()]
                .iter()
                .any(|&v| *d.vias.kind.get(v.raw()) == RouteKind::Special);
            let supply = self.supplies.get(&n).copied();
            let net = d.net_name(n);
            let ring = self.rings.get(&*net).copied();
            if ring.is_some() {
                matched.insert(net.to_string());
            }
            if !special_seg && !special_via && supply.is_none() && ring.is_none() {
                continue;
            }
            let mut line = format!(" - {}", self.net_name(id)?);
            if let Some(s) = supply {
                for p in &s.pins {
                    let _ = write!(line, " ( * {} )", escape(p, "pin", Pos::Plain)?);
                }
            }
            if let Some(r) = ring {
                for (c, p) in &r.conns {
                    let _ = write!(
                        line,
                        " ( {} {} )",
                        escape(c, "component", Pos::Comp)?,
                        escape(p, "pin", Pos::Plain)?
                    );
                }
            }
            if let Some(u) = supply.map(|s| s.use_).or_else(|| ring.map(|r| r.use_)) {
                line.push_str(match u {
                    super::SupplyUse::Power => " + USE POWER",
                    super::SupplyUse::Ground => " + USE GROUND",
                    super::SupplyUse::Signal => " + USE SIGNAL",
                });
            }
            // The status of the path that a `NEW` continues, while the last item is a path.
            let mut open_path: Option<RouteStatus> = None;
            for &s in &rows.segs[id.index()] {
                let r = d.segs.row(s);
                if r.kind != RouteKind::Special {
                    continue;
                }
                open_path = (r.form == SegForm::Path).then_some(r.status);
                Self::check_length(&net, &r)?;
                if matches!(r.status, RouteStatus::NoShield) || r.form == SegForm::Virtual {
                    return fail(
                        DEF0218,
                        format!(
                            "net `{net}` has special wiring with NOSHIELD or a virtual connection, which DEF does not have"
                        ),
                    );
                }
                let layer = self.layer_name(r.layer.raw(), "a route segment", Pos::Wire)?;
                let shape = r
                    .shape
                    .keyword()
                    .map_or(String::new(), |k| format!(" + SHAPE {k}"));
                let st = status(r.status);
                match r.form {
                    SegForm::Path => {
                        let _ = write!(
                            line,
                            "\n   + {st} {layer} {}{shape} {} {}{}",
                            r.width,
                            point(r.a, r.ext_a),
                            mask(r.mask),
                            point(r.b, r.ext_b)
                        );
                    }
                    _ => {
                        let _ = write!(
                            line,
                            "\n   + {st}{shape}{} + RECT {layer} {}",
                            r.mask.map_or(String::new(), |m| format!(" + MASK {m}")),
                            rect_text(craft_core::geom::Rect { lo: r.a, hi: r.b })
                        );
                    }
                }
            }
            for &v in &rows.vias[id.index()] {
                let r = d.vias.row(v);
                if r.kind != RouteKind::Special {
                    continue;
                }
                if r.status == RouteStatus::NoShield {
                    return fail(
                        DEF0218,
                        format!(
                            "net `{net}` has a special via with NOSHIELD, which DEF does not have"
                        ),
                    );
                }
                open_path = self.special_via(&mut line, &r, open_path)?;
            }
            line.push_str(" ;");
            out.push(line);
        }
        // The ring nets that are no net of the design.
        for r in self
            .rings
            .values()
            .filter(|r| !matched.contains(r.name.as_str()))
        {
            let mut line = format!(" - {}", escape(&r.name, "net", Pos::Plain)?);
            for (c, p) in &r.conns {
                let _ = write!(
                    line,
                    " ( {} {} )",
                    escape(c, "component", Pos::Comp)?,
                    escape(p, "pin", Pos::Plain)?
                );
            }
            line.push_str(match r.use_ {
                super::SupplyUse::Power => " + USE POWER",
                super::SupplyUse::Ground => " + USE GROUND",
                super::SupplyUse::Signal => " + USE SIGNAL",
            });
            line.push_str(" ;");
            out.push(line);
        }
        Ok(out)
    }

    /// The `VIAS` entries: the live via definitions of the design.
    #[allow(clippy::single_match_else, reason = "the two kinds of via")]
    pub(super) fn vias(&self) -> R<Vec<String>> {
        let d = self.d;
        let t = &d.via_defs;
        let v = &d.vias;
        let mut out = Vec::new();
        // The library vias that the routing uses, by name.
        let used: BTreeMap<&str, &craft_db::library::ViaDef> = (0..v.len())
            .filter(|&i| *v.alive.get(i))
            .filter_map(|i| match *v.via.get(i) {
                ViaRef::Lib(l) => self.libs.vias().get(l as usize),
                ViaRef::Design(_) => None,
            })
            .map(|l| (l.name.as_str(), l))
            .collect();
        for i in (0..t.len()).filter(|&i| *t.alive.get(i)) {
            let def = t.row(craft_core::id::ViaDefId::new(i));
            if let Some(l) = used.get(d.name(def.name))
                && !same_shapes(&l.shapes, &t.shapes_of(i).unwrap_or_default())
            {
                return fail(
                    DEF0226,
                    format!(
                        "the routing uses the library via `{}`, and the design has a via definition of that name with other shapes",
                        l.name
                    ),
                );
            }
            let mut line = format!(" - {}", escape(d.name(def.name), "via", Pos::Plain)?);
            match def.params {
                Some(p) => {
                    let layers = [def.bottom, def.cut, def.top]
                        .into_iter()
                        .map(|l| self.layer_name(l.raw(), "a via definition", Pos::Plain))
                        .collect::<R<Vec<_>>>()?;
                    let _ = write!(
                        line,
                        "\n   + VIARULE {}\n   + CUTSIZE {} {}\n   + LAYERS {}\n   + CUTSPACING {} {}\n   + ENCLOSURE {} {} {} {}\n   + ROWCOL {} {}\n   + ORIGIN {} {}\n   + OFFSET {} {} {} {}",
                        escape(d.name(p.rule), "via rule", Pos::Plain)?,
                        p.cut_size.x,
                        p.cut_size.y,
                        layers.join(" "),
                        p.cut_spacing.x,
                        p.cut_spacing.y,
                        p.enc_bottom.x,
                        p.enc_bottom.y,
                        p.enc_top.x,
                        p.enc_top.y,
                        p.rows,
                        p.cols,
                        p.origin.x,
                        p.origin.y,
                        p.offset_bottom.x,
                        p.offset_bottom.y,
                        p.offset_top.x,
                        p.offset_top.y,
                    );
                    if let Some(pat) = p.pattern {
                        let _ = write!(
                            line,
                            "\n   + PATTERN {}",
                            escape(d.name(pat), "cut pattern", Pos::Plain)?
                        );
                    }
                }
                None => {
                    if def.rects.is_empty() {
                        return fail(
                            DEF0206,
                            format!("via `{}` has no rectangle", d.name(def.name)),
                        );
                    }
                    for s in def.rects.iter() {
                        let layer =
                            self.layer_name(s.layer.raw(), "a via definition", Pos::Plain)?;
                        let mask = s.mask.map_or(String::new(), |m| format!("+ MASK {m} "));
                        let _ = write!(line, "\n   + RECT {layer} {mask}{}", rect_text(s.rect));
                    }
                }
            }
            line.push_str(" ;");
            out.push(line);
        }
        Ok(out)
    }

    /// The `GCELLGRID` statements.
    pub(super) fn gcell_grid(&self) -> String {
        let t = &self.d.gcell_grid;
        let mut out = String::new();
        for i in (0..t.len()).filter(|&i| *t.alive.get(i)) {
            let axis = match t.axis.get(i) {
                TrackDir::X => "X",
                TrackDir::Y => "Y",
            };
            let _ = writeln!(
                out,
                "GCELLGRID {axis} {} DO {} STEP {} ;",
                t.start.get(i),
                t.count.get(i),
                t.step.get(i)
            );
        }
        out
    }
}
