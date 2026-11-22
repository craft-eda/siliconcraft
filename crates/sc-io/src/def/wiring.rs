//! The routing of DEF: regular and special wiring, `VIAS` and `GCELLGRID` (LEF/DEF 6.0,
//! Regular Wiring Statement, Special Wiring Statement, Vias, gcell grid).

use super::{Bad, Class, Cur, Flow, Reader, bad, dup, group_span, short, split, unescape};
use crate::codes::{DEF0013, DEF0015, DEF0016};
use crate::def::model::{
    DefTrackDir, DefVia, DefViaRule, GcellLine, Pt, SpecialNet, SpecialSupply, Wire, WireItem,
    WireStatus,
};
use crate::def::scan::Tok;
use crate::{Span, Spanned};

/// The keyword of a status, if `w` is one.
pub(super) fn status_of(w: &[u8]) -> Option<WireStatus> {
    Some(match w {
        b"ROUTED" => WireStatus::Routed,
        b"FIXED" => WireStatus::Fixed,
        b"COVER" => WireStatus::Cover,
        b"NOSHIELD" => WireStatus::NoShield,
        _ => return None,
    })
}

/// The orientation keywords that may follow a via name.
const ORIENTS: &[&str] = &["N", "S", "E", "W", "FN", "FS", "FE", "FW"];

impl Reader<'_> {
    /// The paths of one wiring statement, after its status (or after `+ SHAPE x` of special
    /// wiring when `cont` continues the last path of `wires`). Pushes the paths to `wires`.
    #[allow(
        clippy::too_many_lines,
        reason = "one arm per item of the routing points"
    )]
    pub(super) fn paths(
        &mut self,
        c: &mut Cur<'_>,
        ctx: &'static str,
        status: WireStatus,
        shape: Option<String>,
        wires: &mut Vec<Wire>,
        cont: bool,
    ) -> Result<(), Bad> {
        let special = ctx == "SPECIALNETS wiring";
        // The paths this call makes or continues, for the check of one-point paths.
        let from = wires.len().saturating_sub(usize::from(cont));
        if !cont {
            let layer = c.name("a layer name")?;
            let width = if special {
                Some(c.int("the route width")?)
            } else {
                None
            };
            wires.push(Wire::Path {
                status,
                layer,
                width,
                shape,
                items: Vec::new(),
            });
        }
        // The last point of the current path, for `*`.
        let mut last: Option<Pt> = match wires.last() {
            Some(Wire::Path { items, .. }) => items.iter().rev().find_map(|i| match i {
                WireItem::Point { at, .. } | WireItem::Virtual(at, _) => Some(*at),
                _ => None,
            }),
            _ => None,
        };
        while let Some(t) = c.peek() {
            let w = c.text(t).to_vec();
            let item = match w.as_slice() {
                b"(" => {
                    let (at, ext, span) = Self::wire_point(c, last, true)?;
                    // Only a point after a via may repeat the last point (an extension).
                    let after_via = matches!(
                        wires.last(),
                        Some(Wire::Path { items, .. }) if matches!(items.last(), Some(WireItem::Via { .. }))
                    );
                    if last == Some(at) && !after_via {
                        return Err(Bad {
                            code: DEF0016,
                            why: "a route path has zero length: the point repeats the one before"
                                .into(),
                            span,
                        });
                    }
                    if let Some(p) = last
                        && p.x != at.x
                        && p.y != at.y
                    {
                        return Err(Bad {
                            code: DEF0015,
                            why: "a route path is neither horizontal nor vertical".into(),
                            span,
                        });
                    }
                    last = Some(at);
                    WireItem::Point { at, ext, span }
                }
                b"NEW" => {
                    c.next();
                    self.classify(ctx, "NEW", t.span());
                    let layer = c.name("a layer name")?;
                    let width = if special {
                        Some(c.int("the route width")?)
                    } else {
                        None
                    };
                    wires.push(Wire::Path {
                        status,
                        layer,
                        width,
                        shape: None,
                        items: Vec::new(),
                    });
                    last = None;
                    continue;
                }
                b"WIDTH" | b"RECT" | b"VIRTUAL" | b"MASK" | b"STYLE" | b"TAPER" | b"TAPERRULE"
                | b"SHIELD" | b"PROPERTY" => {
                    c.next();
                    let kw = String::from_utf8_lossy(&w).into_owned();
                    match self.classify(ctx, &kw, t.span()) {
                        Class::Supported => match w.as_slice() {
                            b"WIDTH" => WireItem::Width(c.int("the wire width")?),
                            b"TAPER" => WireItem::Taper(None),
                            b"TAPERRULE" => WireItem::Taper(Some(c.name("a rule name")?)),
                            b"RECT" => {
                                let open = c.expect("(")?;
                                let x1 = c.int("a coordinate")?;
                                let y1 = c.int("a coordinate")?;
                                let x2 = c.int("a coordinate")?;
                                let y2 = c.int("a coordinate")?;
                                let close = c.expect(")")?;
                                if last.is_none() {
                                    return Err(bad("`RECT` needs a point before it", t.span()));
                                }
                                WireItem::Rect(
                                    Pt { x: x1, y: y1 },
                                    Pt { x: x2, y: y2 },
                                    Span::from_range(open.start, close.end),
                                )
                            }
                            _ => {
                                if last.is_none() {
                                    return Err(bad("`VIRTUAL` needs a point before it", t.span()));
                                }
                                let (at, _, span) = Self::wire_point(c, last, false)?;
                                if last == Some(at) {
                                    return Err(Bad {
                                        code: DEF0016,
                                        why: "a VIRTUAL point repeats the point before it".into(),
                                        span,
                                    });
                                }
                                last = Some(at);
                                WireItem::Virtual(at, span)
                            }
                        },
                        Class::Error => return Err(skip_rest(c)),
                        _ => {
                            if w.as_slice() == b"PROPERTY" {
                                c.word("a property name")?;
                                c.next();
                            }
                            continue;
                        }
                    }
                }
                _ => {
                    // A via at the last point.
                    let name = c.name("a via name")?;
                    if last.is_none() {
                        return Err(bad("a via needs a point before it", name.span));
                    }
                    let orient = match c.peek() {
                        Some(o) if ORIENTS.iter().any(|k| c.is(o, k)) => Some(c.orient()?),
                        _ => None,
                    };
                    let array = if c.at("DO") {
                        let d = c.next().map_or(name.span, Tok::span);
                        if !special {
                            return Err(bad("a via array is special wiring only", d));
                        }
                        self.classify(ctx, "DO", d);
                        let nx = c.uint("the via count in x")?;
                        let by = c.expect("BY")?;
                        self.classify(ctx, "BY", by.span());
                        let ny = c.uint("the via count in y")?;
                        let st = c.expect("STEP")?;
                        self.classify(ctx, "STEP", st.span());
                        let sx = c.int("the via step in x")?;
                        let sy = c.int("the via step in y")?;
                        if nx == 0 || ny == 0 {
                            return Err(bad("a via array needs at least one via", d));
                        }
                        Some((nx, ny, sx, sy))
                    } else {
                        None
                    };
                    WireItem::Via {
                        name,
                        orient,
                        array,
                    }
                }
            };
            if let Some(Wire::Path { items, .. }) = wires.last_mut() {
                items.push(item);
            }
        }
        // A path of one point and nothing else has zero length.
        for w in wires.get(from..).unwrap_or_default() {
            if let Wire::Path { items, .. } = w
                && let [WireItem::Point { span, .. }] = items.as_slice()
            {
                return Err(Bad {
                    code: DEF0016,
                    why: "a route path has one point and no wire, via or rectangle".into(),
                    span: *span,
                });
            }
        }
        Ok(())
    }

    /// `( x y [ext] )`, with `*` taken from `last`. `ext` is false for a `VIRTUAL` point.
    fn wire_point(
        c: &mut Cur<'_>,
        last: Option<Pt>,
        ext: bool,
    ) -> Result<(Pt, Option<i32>, Span), Bad> {
        let open = c.expect("(")?;
        let coord = |c: &mut Cur<'_>, prev: Option<i32>| -> Result<i32, Bad> {
            if c.at("*") {
                let t = c.next().map_or(open.span(), Tok::span);
                return prev.ok_or_else(|| bad("`*` needs a point before it", t));
            }
            c.int("a coordinate")
        };
        let x = coord(c, last.map(|p| p.x))?;
        let y = coord(c, last.map(|p| p.y))?;
        let e = if ext && !c.at(")") {
            let e = c.int("an extension")?;
            if e < 0 {
                return Err(bad("an extension must be 0 or more", open.span()));
            }
            Some(e)
        } else {
            None
        };
        let close = c.expect(")")?;
        Ok((Pt { x, y }, e, Span::from_range(open.start, close.end)))
    }

    /// The regular wiring of a `NETS` option group that starts with a status keyword.
    pub(super) fn regular_wiring(
        &mut self,
        toks: &[Tok],
        span: Span,
        wires: &mut Vec<Wire>,
    ) -> Result<(), Bad> {
        let mut c = Cur::new(self.src, toks, span);
        let k = c.word("a status")?;
        let status = status_of(c.text(k)).ok_or_else(|| bad("expected a status", k.span()))?;
        self.paths(&mut c, "NETS wiring", status, None, wires, false)
    }

    /// An entry of `SPECIALNETS`: the name is recorded; the wiring is read.
    #[allow(
        clippy::too_many_lines,
        reason = "one arm per option of special wiring"
    )]
    pub(super) fn special_net(&mut self, dash: Tok) -> Flow {
        let (toks, semi) = self.collect(dash)?;
        let span = Span::from_range(dash.start, semi.end);
        let src = self.src;
        let (head, groups) = match split(src, &toks, &[]) {
            Ok(x) => x,
            Err(b) => {
                self.report(b);
                return Ok(());
            }
        };
        let mut c = Cur::new(src, &toks[..head], span);
        let name = match c.word("a net name") {
            Ok(t) => self.name_bit_of(t.span(), c.text(t)),
            Err(b) => Err(b),
        };
        let Some(name) = self.entry(name) else {
            return Ok(());
        };
        self.special
            .insert((name.value.name.clone(), name.value.bit));
        // The `( * pin )` connections bind the supply pins of the cells; the others are noted.
        let mut supply_pins: Vec<Spanned<String>> = Vec::new();
        let mut use_ = None;
        let mut wires = Vec::new();
        let mut failed = false;
        while c.peek().is_some() {
            match self.special_conn(&mut c) {
                Ok(Some(p)) => supply_pins.push(p),
                Ok(None) => {}
                Err(b) => {
                    self.report(b);
                    failed = true;
                    break;
                }
            }
        }
        let mut path_status = WireStatus::Routed;
        let mut once: Option<WireStatus> = None;
        let mut shape: Option<String> = None;
        // True while the last wire is a path that a `+ SHAPE` group may continue.
        let mut open = false;
        for g in &groups {
            let kw = self.kw(toks[g.start]);
            let gspan = group_span(&toks, g);
            let wiring = matches!(
                kw.as_str(),
                "SHAPE" | "RECT" | "VIA" | "POLYGON" | "MASK" | "PROPERTY" | "STYLE"
            );
            let ctx = if wiring {
                "SPECIALNETS wiring"
            } else {
                "SPECIALNETS"
            };
            let class = self.classify(ctx, &kw, gspan);
            if class == Class::Error {
                failed = true;
                continue;
            }
            if class != Class::Supported {
                continue;
            }
            let mut gc = Cur::new(src, &toks[g.range()], gspan);
            if kw == "USE" {
                let r = Self::use_value(&mut gc, "NETS USE");
                match self.entry(r) {
                    Some(u) if use_.is_none() => use_ = Some(u),
                    Some(_) => {
                        self.report(dup("a special net has one USE", gspan));
                        failed = true;
                    }
                    None => failed = true,
                }
                continue;
            }
            let r = self.special_group(
                &kw,
                &mut gc,
                (&mut path_status, &mut once, &mut shape, &mut open),
                &mut wires,
            );
            failed |= !self.taken(r);
        }
        if !failed && !supply_pins.is_empty() {
            self.special_supplies.push(SpecialSupply {
                name: name.clone(),
                use_,
                pins: supply_pins,
            });
        }
        if !failed && !wires.is_empty() {
            self.special_wiring.push(SpecialNet {
                name,
                wiring: wires,
            });
        }
        Ok(())
    }

    /// `( * pin )` gives the pin name; `( comp pin )` and `( PIN pin )` are noted and give
    /// `None`.
    fn special_conn(&mut self, c: &mut Cur<'_>) -> Result<Option<Spanned<String>>, Bad> {
        let open = c.expect("(")?;
        let first = c.word("a component name")?;
        let second = c.word("a pin name")?;
        let close = match c.next() {
            Some(t) if c.is(t, ")") => t,
            Some(t) => {
                Self::skip_to_close(c);
                return Err(bad(
                    format!("unexpected `{}` in a connection", short(c.text(t))),
                    t.span(),
                ));
            }
            None => return Err(bad("a connection is missing its `)`", open.span())),
        };
        let span = Span::from_range(open.start, close.end);
        if c.is(first, "*") {
            self.classify("SPECIALNETS", "(* pin)", span);
            return Ok(Some(Spanned {
                value: String::from_utf8_lossy(c.text(second)).into_owned(),
                span: second.span(),
            }));
        }
        self.classify("SPECIALNETS", "(compName pinName)", span);
        Ok(None)
    }

    /// One supported option group of special wiring.
    fn special_group(
        &mut self,
        kw: &str,
        c: &mut Cur<'_>,
        state: (
            &mut WireStatus,
            &mut Option<WireStatus>,
            &mut Option<String>,
            &mut bool,
        ),
        wires: &mut Vec<Wire>,
    ) -> Result<(), Bad> {
        const CTX: &str = "SPECIALNETS wiring";
        let (path_status, once, shape, open) = state;
        match kw {
            "COVER" | "FIXED" | "ROUTED" => {
                let st = status_of(kw.as_bytes()).unwrap_or(WireStatus::Routed);
                if c.peek().is_none() {
                    // The status of the next `RECT`, `POLYGON` or `VIA` only.
                    *once = Some(st);
                    *open = false;
                    return Ok(());
                }
                *path_status = st;
                let s = shape.take();
                self.paths(c, CTX, st, s, wires, false)?;
                *open = true;
            }
            "SHAPE" => {
                let t = c.word("a shape")?;
                let s = String::from_utf8_lossy(c.text(t)).into_owned();
                if self.classify("SPECIALNETS SHAPE", &s, t.span()) != Class::Supported {
                    return Err(bad(format!("`{s}` is not a shape"), t.span()));
                }
                let continues = *open
                    && matches!(wires.last(), Some(Wire::Path { items, shape: None, .. }) if items.is_empty());
                if continues {
                    if let Some(Wire::Path { shape: ps, .. }) = wires.last_mut() {
                        *ps = Some(s);
                    }
                    let st = *path_status;
                    self.paths(c, CTX, st, None, wires, true)?;
                } else {
                    c.finish()?;
                    *shape = Some(s);
                    *open = false;
                }
            }
            "RECT" => {
                let layer = c.name("a layer name")?;
                let a = c.point()?;
                let b = c.point()?;
                c.finish()?;
                let status = self.default_status(once.take(), "RECT", layer.span);
                wires.push(Wire::Rect {
                    status,
                    layer,
                    corners: (a, b),
                    shape: shape.take(),
                });
                *open = false;
            }
            _ => {
                // `VIA viaName [orient] pt ...`.
                let name = c.name("a via name")?;
                let orient = match c.peek() {
                    Some(o) if ORIENTS.iter().any(|k| c.is(o, k)) => Some(c.orient()?),
                    _ => None,
                };
                let mut at = Vec::new();
                let mut last = None;
                while c.peek().is_some() {
                    let (p, _, _) = Self::wire_point(c, last, false)?;
                    last = Some(p);
                    at.push(p);
                }
                if at.is_empty() {
                    return Err(bad("`VIA` needs a point", name.span));
                }
                let status = self.default_status(once.take(), "VIA", name.span);
                wires.push(Wire::Vias {
                    status,
                    name,
                    orient,
                    at,
                    shape: shape.take(),
                });
                *open = false;
            }
        }
        Ok(())
    }

    /// An entry of `VIAS`.
    pub(super) fn via_entry(&mut self, dash: Tok) -> Flow {
        let (toks, semi) = self.collect(dash)?;
        let span = Span::from_range(dash.start, semi.end);
        let src = self.src;
        let (head, groups) = match split(src, &toks, &[]) {
            Ok(x) => x,
            Err(b) => {
                self.report(b);
                return Ok(());
            }
        };
        let mut c = Cur::new(src, &toks[..head], span);
        let name = c.name("a via name").and_then(|n| c.finish().map(|()| n));
        let Some(name) = self.entry(name) else {
            return Ok(());
        };
        let mut via = DefVia {
            name,
            rects: Vec::new(),
            rule: None,
        };
        let mut failed = false;
        for g in &groups {
            let kw = self.kw(toks[g.start]);
            let gspan = group_span(&toks, g);
            match self.classify("VIAS", &kw, gspan) {
                Class::Supported => {
                    let mut gc = Cur::new(src, &toks[g.range()], gspan);
                    let r = Self::via_option(&kw, &mut gc, &mut via);
                    failed |= self.entry(r).is_none();
                }
                Class::Error => failed = true,
                _ => {}
            }
        }
        if let Some(r) = &via.rule {
            let missing: Vec<&str> = [
                ("CUTSIZE", r.cut_size.is_none()),
                ("LAYERS", r.layers.is_none()),
                ("CUTSPACING", r.cut_spacing.is_none()),
                ("ENCLOSURE", r.enclosure.is_none()),
            ]
            .into_iter()
            .filter_map(|(k, m)| m.then_some(k))
            .collect();
            if !missing.is_empty() {
                self.report(bad(
                    format!("a via with `VIARULE` has no {}", missing.join(", ")),
                    span,
                ));
                failed = true;
            }
            if !via.rects.is_empty() {
                self.report(bad("a via with `VIARULE` has no `RECT`", span));
                failed = true;
            }
        } else if via.rects.is_empty() && !failed {
            self.report(bad("a via has no `RECT` and no `VIARULE`", span));
            failed = true;
        }
        if !failed {
            self.vias.push(via);
        }
        Ok(())
    }

    /// One supported option of a `VIAS` entry.
    fn via_option(kw: &str, c: &mut Cur<'_>, via: &mut DefVia) -> Result<(), Bad> {
        let pt = |c: &mut Cur<'_>| -> Result<Pt, Bad> {
            Ok(Pt {
                x: c.int("a value")?,
                y: c.int("a value")?,
            })
        };
        if kw == "RECT" {
            let layer = c.name("a layer name")?;
            let a = c.point()?;
            let b = c.point()?;
            c.finish()?;
            via.rects.push((layer, a, b));
            return Ok(());
        }
        if kw == "VIARULE" {
            let rule = c.name("a via rule name")?;
            c.finish()?;
            via.rule = Some(DefViaRule {
                rule: rule.value,
                cut_size: None,
                layers: None,
                cut_spacing: None,
                enclosure: None,
                rowcol: None,
                origin: None,
                offset: None,
                pattern: None,
            });
            return Ok(());
        }
        let span = c.end_span();
        let Some(r) = via.rule.as_mut() else {
            return Err(bad(format!("`{kw}` needs `+ VIARULE` before it"), span));
        };
        match kw {
            "CUTSIZE" => r.cut_size = Some(pt(c)?),
            "CUTSPACING" => r.cut_spacing = Some(pt(c)?),
            "ORIGIN" => r.origin = Some(pt(c)?),
            "ENCLOSURE" => r.enclosure = Some((pt(c)?, pt(c)?)),
            "OFFSET" => r.offset = Some((pt(c)?, pt(c)?)),
            "LAYERS" => {
                r.layers = Some([
                    c.name("a layer name")?,
                    c.name("a layer name")?,
                    c.name("a layer name")?,
                ]);
            }
            "ROWCOL" => {
                let rows = c.uint("the cut rows")?;
                let cols = c.uint("the cut columns")?;
                if rows == 0 || cols == 0 {
                    return Err(bad("`ROWCOL` needs at least one row and column", span));
                }
                r.rowcol = Some((rows, cols));
            }
            _ => {
                let t = c.word("a cut pattern")?;
                r.pattern = Some(unescape(c.text(t)));
            }
        }
        c.finish()
    }

    /// `GCELLGRID {X | Y} start DO n STEP space ;`.
    /// `- ruleName {+ LAYER layer WIDTH width ...} ... ;` of the `NONDEFAULTRULES` section. The
    /// wire widths are read; everything else of a rule is classified and skipped.
    pub(super) fn nondefault_rule(&mut self, dash: Tok) -> Flow {
        let (toks, semi) = self.collect(dash)?;
        let span = Span::from_range(dash.start, semi.end);
        let src = self.src;
        let (head, groups) = match split(src, &toks, &[]) {
            Ok(x) => x,
            Err(b) => {
                self.report(b);
                return Ok(());
            }
        };
        let mut c = Cur::new(src, &toks[..head], span);
        let name = c.name("a rule name").and_then(|n| c.finish().map(|()| n));
        let Some(name) = self.entry(name) else {
            return Ok(());
        };
        let mut layers = Vec::new();
        for g in &groups {
            let kw = self.kw(toks[g.start]);
            let gspan = group_span(&toks, g);
            if self.classify("NONDEFAULTRULES", &kw, gspan) != Class::Supported {
                continue;
            }
            let mut gc = Cur::new(src, &toks[g.range()], gspan);
            let r = (|| {
                let layer = gc.name("a layer name")?;
                let mut width = None;
                while let Some(t) = gc.next() {
                    let word = gc.text(t).to_ascii_uppercase();
                    let word = String::from_utf8_lossy(&word).into_owned();
                    match self.classify("NONDEFAULTRULES LAYER", &word, t.span()) {
                        Class::Supported => width = Some(gc.int("the wire width")?),
                        _ => {
                            gc.next();
                        }
                    }
                }
                match width {
                    Some(v) => Ok((layer, v)),
                    None => Err(bad("a layer of a non-default rule needs `WIDTH`", gspan)),
                }
            })();
            if let Some(l) = self.entry(r) {
                layers.push(l);
            }
        }
        self.nondefault_rules
            .push(crate::def::model::NonDefaultRule { name, layers });
        Ok(())
    }

    pub(super) fn gcellgrid(&mut self, k: Tok) -> Flow {
        let (toks, semi) = self.collect(k)?;
        let span = Span::from_range(k.start, semi.end);
        let r = self.parse_gcell(&toks, span);
        if let Some(line) = self.entry(r) {
            self.gcell_grid.push(Spanned { value: line, span });
        }
        Ok(())
    }

    fn parse_gcell(&mut self, toks: &[Tok], span: Span) -> Result<GcellLine, Bad> {
        let mut c = Cur::new(self.src, toks, span);
        let d = c.word("`X` or `Y`")?;
        let axis = match c.text(d) {
            b"X" => DefTrackDir::X,
            b"Y" => DefTrackDir::Y,
            other => {
                return Err(bad(
                    format!("expected `X` or `Y`, found `{}`", short(other)),
                    d.span(),
                ));
            }
        };
        self.meet("GCELLGRID", if axis == DefTrackDir::X { "X" } else { "Y" });
        let start = c.int("a coordinate")?;
        c.expect("DO")?;
        let count = c.uint("the line count")?;
        c.expect("STEP")?;
        let step = c.int("the line step")?;
        c.finish()?;
        self.meet("GCELLGRID", "DO");
        self.meet("GCELLGRID", "STEP");
        if count == 0 || step < 1 {
            return Err(bad(
                "a GCELLGRID needs at least one line and a step of at least 1",
                span,
            ));
        }
        Ok(GcellLine {
            axis,
            start,
            count,
            step,
        })
    }
}

/// Moves `c` to its end and gives the marker of an error that was already reported (an empty
/// message), which [`Reader::taken`] does not report again.
fn skip_rest(c: &mut Cur<'_>) -> Bad {
    while c.next().is_some() {}
    Bad {
        code: crate::codes::DEF0002,
        why: String::new(),
        span: c.end_span(),
    }
}

impl Reader<'_> {
    /// The status of a special `RECT` or `VIA`: the one given, else `ROUTED` with a note
    /// (LEF/DEF 6.0, Special Wiring Statement: "If the route status is not specified, it is
    /// considered as + ROUTED").
    fn default_status(&mut self, given: Option<WireStatus>, kw: &str, span: Span) -> WireStatus {
        given.unwrap_or_else(|| {
            self.folds
                .add(DEF0013, "SPECIALNETS wiring", kw, span, || {
                    format!(
                        "a special `{kw}` without a status is ROUTED (LEF/DEF 6.0, Special Wiring Statement)"
                    )
                });
            WireStatus::Routed
        })
    }

    /// Reports the error of `r` unless it was reported already; true when `r` is `Ok`.
    pub(super) fn taken(&mut self, r: Result<(), Bad>) -> bool {
        match r {
            Ok(()) => true,
            Err(b) if b.why.is_empty() => false,
            Err(b) => {
                self.report(b);
                false
            }
        }
    }
}
