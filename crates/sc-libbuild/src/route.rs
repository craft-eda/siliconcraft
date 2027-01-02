//! Vias, via rules and layer routing rules from the technology LEF (LEF/DEF 6.0 p88, Via;
//! p99, Via Rule; p101, Via Rule Generate; chapters 2 and 5 for the layer rules).
//!
//! Lengths become DBU (`LB0002` when not whole), names become layer IDs (`LB0063`). A fixed via
//! keeps its rectangles; a polygon is stored as the rectangles that cover it exactly (`LB0066`
//! when it is not rectilinear). A generated via keeps its parameters and the rectangles they
//! give (`LB0068` when they give none).

use craft_core::geom::{Dbu, Point, Rect};
use craft_core::id::LayerId;
use craft_core::units::DbuPerMicron;
use craft_db::library::{
    Direction, Layer, LayerKind, LayerRules, RouteRules, Shape, ViaDef, ViaParams, ViaRule,
    ViaRuleLayer,
};
use craft_format::Span;
use craft_lef::{Lef, Via, ViaGen};

use crate::codes::{
    LB0002, LB0007, LB0016, LB0020, LB0063, LB0064, LB0065, LB0066, LB0067, LB0068, LB0070, LB0071,
    LB0084, LB0085,
};
use crate::ctx::Ctx;

/// The most points of a via polygon.
pub(crate) const MAX_POLYGON_POINTS: usize = 4096;

/// The cuts that the generated vias of a file may make in all, per byte of the file.
const CUTS_PER_BYTE: u64 = 16;

/// The cuts that the generated vias of a file may make in all, whatever its size.
const MIN_CUT_BUDGET: u64 = 1 << 16;

/// Converts microns to DBU; `LB0002` or `LB0007` at `span` gives 0.
fn conv(dbu: DbuPerMicron, v: f64, file: &str, span: Span, what: &str, ctx: &mut Ctx) -> Dbu {
    if !v.is_finite() {
        ctx.emit(
            LB0007,
            format!("{what} is not finite"),
            Some(span.loc(file)),
        );
        return 0;
    }
    match dbu.to_dbu(v) {
        Ok(d) => d,
        Err(e) => {
            ctx.emit(LB0002, format!("{what}: {e}"), Some(span.loc(file)));
            0
        }
    }
}

/// A width or run length of a `PARALLELRUNLENGTH` table, on the DBU grid. A row or column
/// applies when the width or run length is greater than the value (LEF/DEF 6.0 p374 and p377,
/// "Parallel Run Length Spacing Tables"), and every length of the library is a whole number of
/// DBU, so `x > v` is the same test as `x > floor(v)` in DBU: the floor is exact. A value that
/// is already whole, or is not finite (checked later), is kept.
fn threshold(dbu: DbuPerMicron, v: f64) -> f64 {
    on_grid(dbu, v, f64::floor)
}

/// The bounds of a routing layer `LEF58_SPACINGTABLE` table on the DBU grid. Every length of a
/// shape is a whole number of DBU, so a "greater than" bound (a run length, a width, a span
/// length of a row) is exact as its floor, and a "less than" or "at least" bound (`EXCEPTEOL`,
/// both ends of `EXCEPTWITHIN`, which is `[low, high)`, a required spacing, `EOLSPACING`,
/// `SPACINGTOMINSPAN`) as its ceiling. The values compared for equality (the exact spacings
/// and the two span lengths of `EXACTSPANLENGTHSPACING`) have no such form and are left to the
/// rounding of the other property lengths.
fn routing_bounds(dbu: DbuPerMicron, table: &mut craft_lef::RoutingSpacingTable) {
    use craft_lef::{RoutingTableKind, SpanAllowance, SpanRowEol};
    let floor = |v: &mut f64| *v = threshold(dbu, *v);
    let ceil = |v: &mut f64| *v = on_grid(dbu, *v, f64::ceil);
    table.except_eol.iter_mut().for_each(ceil);
    match &mut table.kind {
        RoutingTableKind::ParallelRunLength {
            lengths,
            widths,
            spacing,
            except_within,
        } => {
            lengths.iter_mut().chain(widths).for_each(floor);
            spacing.iter_mut().for_each(ceil);
            for (lo, hi) in except_within.iter_mut().flatten() {
                ceil(lo);
                ceil(hi);
            }
        }
        RoutingTableKind::TwoWidths { rows, .. } => {
            for row in rows {
                floor(&mut row.width);
                row.prl.iter_mut().for_each(floor);
                row.spacing.iter_mut().for_each(ceil);
            }
        }
        RoutingTableKind::DirectionalSpanLength(t) => {
            t.exact_span_lengths
                .iter_mut()
                .flat_map(|e| &mut e.prl)
                .for_each(floor);
            t.prl.iter_mut().for_each(floor);
            for row in &mut t.rows {
                floor(&mut row.span_length);
                row.spacing.iter_mut().for_each(ceil);
                if let Some(SpanAllowance::ToMinSpan(v)) = &mut row.allowance {
                    ceil(v);
                }
                if let Some(SpanRowEol::Spacing(v)) = &mut row.eol {
                    ceil(v);
                }
            }
        }
    }
}

/// `v` moved to the DBU grid by `round` (`floor` or `ceil`), in microns; a value that is
/// already whole or is not finite is kept.
fn on_grid(dbu: DbuPerMicron, v: f64, round: fn(f64) -> f64) -> f64 {
    if !v.is_finite() || dbu.to_dbu(v).is_ok() {
        return v;
    }
    let scale = f64::from(dbu.get());
    round(v * scale) / scale
}

/// The `WIDTH minWidth TO maxWidth` range of a via rule layer on the DBU grid. The rule is for
/// widths `>= minWidth` and `<= maxWidth` (LEF/DEF 6.0 p105, "Via Rule Generate"), and
/// every width is a whole number of DBU, so the ceiling of the minimum and the floor of the
/// maximum give the same widths.
fn width_range(dbu: DbuPerMicron, (lo, hi): (f64, f64)) -> (f64, f64) {
    (on_grid(dbu, lo, f64::ceil), on_grid(dbu, hi, f64::floor))
}

/// Replaces `-0.0` with `0.0`.
fn clean(v: f64) -> f64 {
    if v == 0.0 { 0.0 } else { v }
}

struct Tech<'a> {
    dbu: DbuPerMicron,
    file: &'a str,
    layers: &'a [Layer],
    /// The cuts that generated vias may still make.
    cuts_left: std::cell::Cell<u64>,
}

impl Tech<'_> {
    fn layer(&self, name: &str) -> Option<LayerId> {
        let i = self.layers.iter().position(|l| l.name == name)?;
        u32::try_from(i).ok().map(LayerId::new)
    }

    /// The layer, or `LB0063` naming `owner`.
    fn need_layer(&self, name: &str, owner: &str, span: Span, ctx: &mut Ctx) -> Option<LayerId> {
        let l = self.layer(name);
        if l.is_none() {
            ctx.emit(
                LB0063,
                format!("{owner}: unknown layer `{name}`"),
                Some(span.loc(self.file)),
            );
        }
        l
    }

    fn d(&self, v: f64, span: Span, what: &str, ctx: &mut Ctx) -> Dbu {
        conv(self.dbu, v, self.file, span, what, ctx)
    }

    fn pt(&self, v: (f64, f64), span: Span, what: &str, ctx: &mut Ctx) -> Point {
        Point {
            x: self.d(v.0, span, what, ctx),
            y: self.d(v.1, span, what, ctx),
        }
    }

    fn rect(&self, r: [f64; 4], span: Span, what: &str, ctx: &mut Ctx) -> Rect {
        Rect::new(
            self.pt((r[0], r[1]), span, what, ctx),
            self.pt((r[2], r[3]), span, what, ctx),
        )
    }

    fn kind(&self, l: LayerId) -> LayerKind {
        self.layers[l.index()].kind
    }

    /// The resistance per cut of a cut layer in kOhm.
    fn cut_r(&self, l: LayerId) -> Option<f64> {
        self.layers[l.index()].via_r_kohm
    }
}

/// Reads the vias, via rules and layer rules of a technology LEF. `layers` are the library
/// layers made from the same file, in the same order.
pub(crate) fn route(
    tech: &Lef,
    file: &str,
    dbu: DbuPerMicron,
    layers: &[Layer],
    ctx: &mut Ctx,
) -> RouteRules {
    let t = Tech {
        dbu,
        file,
        layers,
        cuts_left: std::cell::Cell::new(
            tech.bytes.saturating_mul(CUTS_PER_BYTE).max(MIN_CUT_BUDGET),
        ),
    };
    let layer_rules = tech
        .layers
        .iter()
        .map(|l| layer_rules(&t, l, ctx))
        .collect();
    let mut names = std::collections::BTreeSet::new();
    let mut vias: Vec<ViaDef> = Vec::with_capacity(tech.vias.len());
    for v in &tech.vias {
        if !names.insert(v.name.as_str()) {
            ctx.emit(
                LB0070,
                format!("via {} is defined twice", v.name),
                Some(v.span.loc(file)),
            );
            continue;
        }
        vias.extend(via(&t, tech, v, ctx));
    }
    let via_rules = tech
        .via_rules
        .iter()
        .filter_map(|r| via_rule(&t, r, &vias, ctx))
        .collect();
    let non_default_rules = tech
        .non_default_rules
        .iter()
        .map(|n| non_default(&t, n, ctx))
        .collect();
    RouteRules {
        vias,
        via_rules,
        layers: layer_rules,
        non_default_rules,
    }
}

/// A non-default rule: lengths in DBU, layers by ID. Its `LAYER` blocks name routing layers
/// and its `MINCUTS` cut layers (LEF/DEF 6.0 p76); another kind is `LB0085`.
fn non_default(
    t: &Tech<'_>,
    n: &craft_lef::NonDefault,
    ctx: &mut Ctx,
) -> craft_db::library::NonDefaultRule {
    let owner = format!("non-default rule {}", n.rule.name);
    let wants = n
        .rule
        .layers
        .iter()
        .map(|l| (&l.layer, LayerKind::Routing, "routing"))
        .chain(
            n.rule
                .min_cuts
                .iter()
                .map(|m| (&m.0, LayerKind::Cut, "cut")),
        );
    for (name, kind, word) in wants {
        if let Some(id) = t.need_layer(name, &owner, n.span, ctx)
            && t.kind(id) != kind
        {
            ctx.emit(
                LB0085,
                format!("{owner}: layer `{name}` is not a {word} layer"),
                Some(n.span.loc(t.file)),
            );
        }
    }
    let what = format!("{owner} value");
    crate::lef_rules::non_default(
        &n.rule,
        &mut |v| t.d(v, n.span, &what, ctx),
        &mut |name: &String| t.layer(name).unwrap_or(LayerId::new(0)),
    )
}

/// A `LEF58_*` property length in DBU: exact when it is whole, else the nearest DBU with
/// halves away from zero, the rounding of the reference router's LEF reader
/// (`lefinReader::dbdist`). `rounded` counts the values that were not whole; a value beyond the
/// DBU range sets `overflow` and gives 0.
fn round58(
    dbu: DbuPerMicron,
    v: f64,
    rounded: &std::cell::Cell<u32>,
    overflow: &std::cell::Cell<bool>,
) -> Dbu {
    if let Ok(d) = dbu.to_dbu(v) {
        return d;
    }
    let r = (v * f64::from(dbu.get())).round();
    if !r.is_finite() || r < f64::from(Dbu::MIN) || r > f64::from(Dbu::MAX) {
        overflow.set(true);
        return 0;
    }
    rounded.set(rounded.get() + 1);
    #[allow(clippy::cast_possible_truncation, reason = "range checked above")]
    let d = r as Dbu;
    d
}

fn layer_rules(t: &Tech<'_>, l: &craft_lef::Layer, ctx: &mut Ctx) -> LayerRules {
    let owner = format!("layer {}", l.name);
    for name in l.rules.layer_refs() {
        t.need_layer(name, &owner, l.span, ctx);
    }
    let what = format!("{owner} rule");
    let mut src = l.rules.clone();
    for table in &mut src.spacing_tables {
        if let craft_lef::SpacingTable::ParallelRunLength {
            lengths, widths, ..
        } = table
        {
            for v in lengths.iter_mut().chain(widths.iter_mut()) {
                *v = threshold(t.dbu, *v);
            }
        }
    }
    for table in &mut src.routing_spacing_tables {
        routing_bounds(t.dbu, table);
    }
    let rounded = std::cell::Cell::new(0);
    let overflow = std::cell::Cell::new(false);
    let mut rules = crate::lef_rules::layer_rules(
        &src,
        &mut |v| t.d(v, l.span, &what, ctx),
        &mut |v| round58(t.dbu, v, &rounded, &overflow),
        &mut |name: &String| t.layer(name).unwrap_or(LayerId::new(0)),
    );
    if overflow.get() {
        ctx.emit(
            LB0002,
            format!("{what}: a LEF58 property length is out of the DBU range"),
            Some(l.span.loc(t.file)),
        );
    }
    if rounded.get() > 0 {
        ctx.emit(
            LB0084,
            format!(
                "{owner}: {} LEF58 property length(s) off the DBU grid rounded to the nearest DBU",
                rounded.get()
            ),
            Some(l.span.loc(t.file)),
        );
    }
    rules.area_um2 = rules.area_um2.map(clean);
    for r in &mut rules.area_rules {
        r.area_um2 = clean(r.area_um2);
    }
    rules.thickness_um = rules.thickness_um.map(clean);
    rules.max_density_pct = rules.max_density_pct.map(clean);
    rules.min_density_pct = rules.min_density_pct.map(clean);
    for m in &mut rules.min_enclosed_area {
        m.area_um2 = clean(m.area_um2);
    }
    for a in &mut rules.antenna {
        *a = a.without_negative_zero();
    }
    for (name, v) in rules.reals() {
        if !v.is_finite() {
            ctx.emit(
                LB0007,
                format!("{owner}: {name} is not finite"),
                Some(l.span.loc(t.file)),
            );
            return LayerRules::default();
        }
    }
    rules
}

/// The bottom, cut and top layer of three layers, by kind and layer order.
fn stack(t: &Tech<'_>, ls: &[LayerId]) -> Option<(LayerId, LayerId, LayerId)> {
    let mut ls = ls.to_vec();
    ls.sort_unstable();
    ls.dedup();
    let [a, b, c] = ls[..] else {
        return None;
    };
    let cuts: Vec<LayerId> = [a, b, c]
        .into_iter()
        .filter(|&l| t.kind(l) == LayerKind::Cut)
        .collect();
    let [cut] = cuts[..] else {
        return None;
    };
    let metal = |l: LayerId| matches!(t.kind(l), LayerKind::Routing | LayerKind::Masterslice);
    let mut others = [a, b, c].into_iter().filter(|&l| l != cut);
    let (bottom, top) = (others.next()?, others.next()?);
    (metal(bottom) && metal(top)).then_some((bottom, cut, top))
}

fn via(t: &Tech<'_>, tech: &Lef, v: &Via, ctx: &mut Ctx) -> Option<ViaDef> {
    let owner = format!("via {}", v.name);
    if let Some(g) = &v.generated {
        return generated(t, tech, v, g, &owner, ctx);
    }
    let mut ids = Vec::with_capacity(v.layers.len());
    let mut shapes = Vec::new();
    let mut bad = false;
    for l in &v.layers {
        let Some(id) = t.need_layer(&l.name, &owner, l.span, ctx) else {
            bad = true;
            continue;
        };
        ids.push(id);
        let layer = &t.layers[id.index()];
        for r in &l.rects {
            let at = l.span.loc(t.file);
            crate::masks::check(r.mask, layer, &owner, at, ctx);
            shapes.push(Shape {
                layer: id,
                rect: t.rect(r.rect, l.span, &format!("{owner} RECT"), ctx),
                mask: r.mask,
            });
        }
        for p in &l.polygons {
            let what = format!("{owner} POLYGON");
            let at = l.span.loc(t.file);
            crate::masks::check(p.mask, layer, &owner, at, ctx);
            let pts: Vec<Point> = p
                .points
                .iter()
                .map(|&q| t.pt(q, l.span, &what, ctx))
                .collect();
            if let Some(rs) = rects_of_polygon(&pts) {
                shapes.extend(rs.into_iter().map(|rect| Shape {
                    layer: id,
                    rect,
                    mask: p.mask,
                }));
            } else {
                ctx.emit(
                    LB0066,
                    format!(
                        "{owner}: a POLYGON on layer {} is not rectilinear or has more than {MAX_POLYGON_POINTS} points",
                        l.name
                    ),
                    Some(l.span.loc(t.file)),
                );
                bad = true;
            }
        }
    }
    if bad {
        return None;
    }
    let Some((bottom, cut, top)) = stack(t, &ids) else {
        let names: Vec<&str> = v.layers.iter().map(|l| l.name.as_str()).collect();
        ctx.emit(
            LB0064,
            format!(
                "{owner}: layers {} are not one cut layer between two routing or masterslice layers",
                names.join(", ")
            ),
            Some(v.span.loc(t.file)),
        );
        return None;
    };
    let cuts = shapes.iter().filter(|s| s.layer == cut).count();
    let r_kohm = if let Some(r) = v.resistance {
        Some(clean(r / 1000.0))
    } else {
        per_cut(t, ctx, v.span, t.cut_r(cut), cuts)
    };
    let def = ViaDef {
        name: v.name.clone(),
        default: v.default,
        bottom,
        cut,
        top,
        shapes,
        r_kohm,
        generated: None,
    };
    crate::masks::via_cuts(&def, v.span.loc(t.file), ctx);
    Some(def)
}

/// The resistance of `cuts` cuts in parallel, each of `r` kOhm; the reference gives the via
/// resistance from the cut layer when the via has none (LEF/DEF 6.0 p88).
fn per_cut(t: &Tech<'_>, ctx: &mut Ctx, span: Span, r: Option<f64>, cuts: usize) -> Option<f64> {
    let r = r?;
    let n = u32::try_from(cuts).ok().filter(|&n| n > 0)?;
    ctx.fold(
        LB0020,
        "via RESISTANCE",
        "via without RESISTANCE; using the cut layer resistance divided by the number of cuts (LEF/DEF 6.0, p88)",
        Some(span.loc(t.file)),
    );
    Some(clean(r / f64::from(n)))
}

#[allow(
    clippy::too_many_lines,
    clippy::many_single_char_names,
    reason = "one pass over the parameters of the via"
)]
fn generated(
    t: &Tech<'_>,
    tech: &Lef,
    v: &Via,
    g: &ViaGen,
    owner: &str,
    ctx: &mut Ctx,
) -> Option<ViaDef> {
    let at = Some(v.span.loc(t.file));
    // The reader checked that these are present.
    let (Some(names), Some(cut_size), Some(cut_spacing), Some(enc)) =
        (&g.layers, g.cut_size, g.cut_spacing, g.enclosure)
    else {
        return None;
    };
    let ids: Vec<Option<LayerId>> = names
        .iter()
        .map(|n| t.need_layer(n, owner, v.span, ctx))
        .collect();
    let [Some(b), Some(c), Some(tp)] = ids[..] else {
        return None;
    };
    if stack(t, &[b, c, tp]) != Some((b, c, tp)) {
        ctx.emit(
            LB0064,
            format!(
                "{owner}: LAYERS {} are not a bottom routing layer, a cut layer and a top routing layer",
                names.join(" ")
            ),
            at,
        );
        return None;
    }
    // The rule: by name, or the default generate rule of the layers (LEF/DEF 6.0 p88).
    let rule = if g.rule == "DEFAULT" {
        tech.via_rules.iter().find(|r| {
            r.generate
                && r.default
                && r.layers.len() == 3
                && names.iter().all(|n| r.layers.iter().any(|l| &l.name == n))
        })
    } else {
        tech.via_rules
            .iter()
            .find(|r| r.generate && r.name == g.rule)
    };
    let Some(rule) = rule else {
        ctx.emit(
            LB0065,
            format!(
                "{owner}: VIARULE {} is not a VIARULE GENERATE of the technology LEF",
                g.rule
            ),
            at,
        );
        return None;
    };
    if v.resistance.is_some() {
        ctx.fold(
            LB0067,
            "generated via RESISTANCE",
            "RESISTANCE of a generated via is ignored (LEF/DEF 6.0, p88)",
            at.clone(),
        );
    }
    let what = format!("{owner} parameter");
    let defaults = |ctx: &mut Ctx, kw: &str, value: &str| {
        ctx.fold(
            LB0020,
            &format!("via {kw}"),
            &format!("generated via without {kw}; using {value} (LEF/DEF 6.0, p88)"),
            at.clone(),
        );
    };
    let (rows, cols) = g.rowcol.unwrap_or_else(|| {
        defaults(ctx, "ROWCOL", "1 1");
        (1, 1)
    });
    let origin = g.origin.unwrap_or_else(|| {
        defaults(ctx, "ORIGIN", "0 0");
        (0.0, 0.0)
    });
    let offset = g.offset.unwrap_or_else(|| {
        defaults(ctx, "OFFSET", "0 0 0 0");
        [0.0; 4]
    });
    let span = v.span;
    let cuts = u64::from(rows) * u64::from(cols);
    let left = t.cuts_left.get();
    if cuts > left {
        ctx.emit(
            LB0071,
            format!(
                "{owner}: its {cuts} cuts pass the limit of the generated vias of the file ({left} left)"
            ),
            at,
        );
        return None;
    }
    t.cuts_left.set(left - cuts);
    let params = ViaParams {
        rule: g.rule.clone(),
        cut_size: t.pt(cut_size, span, &what, ctx),
        cut_spacing: t.pt(cut_spacing, span, &what, ctx),
        enc_bottom: t.pt((enc[0], enc[1]), span, &what, ctx),
        enc_top: t.pt((enc[2], enc[3]), span, &what, ctx),
        rows,
        cols,
        origin: t.pt(origin, span, &what, ctx),
        offset_bottom: t.pt((offset[0], offset[1]), span, &what, ctx),
        offset_top: t.pt((offset[2], offset[3]), span, &what, ctx),
        pattern: g.pattern.clone(),
    };
    let shapes = params.shapes(b, c, tp).unwrap_or_else(|| {
        let why = if params.pattern.is_some() {
            "a cut PATTERN"
        } else {
            "an odd cut array size or too many cuts"
        };
        ctx.fold(
            LB0068,
            why,
            &format!("generated via with {why}: no rectangles stored"),
            at.clone(),
        );
        Vec::new()
    });
    // The resistance per cut: the rule's cut layer, else the cut layer (LEF/DEF 6.0 p101).
    let rule_r = rule
        .layers
        .iter()
        .find(|l| l.name == names[1])
        .and_then(|l| l.resistance)
        .map(|r| r / 1000.0);
    let cuts = if params.pattern.is_some() {
        0
    } else {
        usize::try_from(u64::from(rows) * u64::from(cols)).unwrap_or(0)
    };
    let r_kohm = per_cut(t, ctx, span, rule_r.or(t.cut_r(c)), cuts);
    Some(ViaDef {
        name: v.name.clone(),
        default: v.default,
        bottom: b,
        cut: c,
        top: tp,
        shapes,
        r_kohm,
        generated: Some(params),
    })
}

fn via_rule(
    t: &Tech<'_>,
    r: &craft_lef::ViaRule,
    vias: &[ViaDef],
    ctx: &mut Ctx,
) -> Option<ViaRule> {
    let owner = format!("via rule {}", r.name);
    let mut layers = Vec::with_capacity(r.layers.len());
    for l in &r.layers {
        let id = t.need_layer(&l.name, &owner, l.span, ctx)?;
        let what = format!("{owner} layer {}", l.name);
        let direction = match l.direction.as_deref() {
            None => None,
            Some("HORIZONTAL") => Some(Direction::Horizontal),
            Some("VERTICAL") => Some(Direction::Vertical),
            Some(other) => {
                ctx.emit(
                    LB0016,
                    format!("{what}: unknown DIRECTION `{other}`"),
                    Some(l.span.loc(t.file)),
                );
                None
            }
        };
        layers.push(ViaRuleLayer {
            layer: id,
            direction,
            width: l
                .width
                .map(|w| width_range(t.dbu, w))
                .map(|(a, b)| (t.d(a, l.span, &what, ctx), t.d(b, l.span, &what, ctx))),
            enclosure: l
                .enclosure
                .map(|(a, b)| (t.d(a, l.span, &what, ctx), t.d(b, l.span, &what, ctx))),
            rect: l.rect.map(|q| t.rect(q, l.span, &what, ctx)),
            spacing: l.spacing.map(|q| t.pt(q, l.span, &what, ctx)),
            r_kohm: l.resistance.map(|v| clean(v / 1000.0)),
        });
    }
    let mut list = Vec::with_capacity(r.vias.len());
    for (name, span) in &r.vias {
        let Some(i) = vias.iter().position(|v| &v.name == name) else {
            ctx.emit(
                LB0065,
                format!("{owner}: VIA {name} is not a via of the technology LEF"),
                Some(span.loc(t.file)),
            );
            return None;
        };
        list.push(u32::try_from(i).ok()?);
    }
    Some(ViaRule {
        name: r.name.clone(),
        generate: r.generate,
        default: r.default,
        layers,
        vias: list,
    })
}

/// The rectangles that cover a rectilinear polygon exactly: one per horizontal slab between
/// two neighbouring vertex y values and per run inside the outline (even-odd rule), with runs
/// of equal x merged across slabs. `None` for an edge that is neither horizontal nor
/// vertical, fewer than three or more than [`MAX_POLYGON_POINTS`] points. A polygon without
/// area (all points on one line) gives its bounding box, as a `RECT` without area stays a
/// rectangle without area.
pub(crate) fn rects_of_polygon(pts: &[Point]) -> Option<Vec<Rect>> {
    let n = pts.len();
    if !(3..=MAX_POLYGON_POINTS).contains(&n) {
        return None;
    }
    // Vertical edges as (x, y low, y high); every edge must be axis-parallel.
    let mut verticals = Vec::new();
    for i in 0..n {
        let (a, b) = (pts[i], pts[(i + 1) % n]);
        if a.x == b.x {
            if a.y != b.y {
                verticals.push((a.x, a.y.min(b.y), a.y.max(b.y)));
            }
        } else if a.y != b.y {
            return None;
        }
    }
    let mut ys: Vec<Dbu> = pts.iter().map(|p| p.y).collect();
    ys.sort_unstable();
    ys.dedup();
    // Open rectangles by x run: (x0, x1) -> y start.
    let mut open: Vec<(Dbu, Dbu, Dbu)> = Vec::new();
    let mut out = Vec::new();
    for w in ys.windows(2) {
        let (y0, y1) = (w[0], w[1]);
        let mut xs: Vec<Dbu> = verticals
            .iter()
            .filter(|&&(_, lo, hi)| lo <= y0 && hi >= y1)
            .map(|&(x, _, _)| x)
            .collect();
        xs.sort_unstable();
        let runs: Vec<(Dbu, Dbu)> = xs
            .chunks(2)
            .filter_map(|c| match c {
                [a, b] if a < b => Some((*a, *b)),
                _ => None,
            })
            .collect();
        let mut next = Vec::with_capacity(runs.len());
        for &(x0, x1, ys0) in &open {
            if runs.contains(&(x0, x1)) {
                next.push((x0, x1, ys0));
            } else {
                out.push(Rect {
                    lo: Point { x: x0, y: ys0 },
                    hi: Point { x: x1, y: y0 },
                });
            }
        }
        for &(x0, x1) in &runs {
            if !open.iter().any(|&(a, b, _)| (a, b) == (x0, x1)) {
                next.push((x0, x1, y0));
            }
        }
        open = next;
    }
    let top = *ys.last()?;
    for (x0, x1, y0) in open {
        out.push(Rect {
            lo: Point { x: x0, y: y0 },
            hi: Point { x: x1, y: top },
        });
    }
    if out.is_empty() {
        let lo = Point {
            x: pts.iter().map(|p| p.x).min()?,
            y: pts.iter().map(|p| p.y).min()?,
        };
        let hi = Point {
            x: pts.iter().map(|p| p.x).max()?,
            y: pts.iter().map(|p| p.y).max()?,
        };
        return Some(vec![Rect { lo, hi }]);
    }
    out.sort_unstable_by_key(|r| (r.lo.y, r.lo.x, r.hi.y, r.hi.x));
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(x: Dbu, y: Dbu) -> Point {
        Point { x, y }
    }

    fn r(x0: Dbu, y0: Dbu, x1: Dbu, y1: Dbu) -> Rect {
        Rect {
            lo: p(x0, y0),
            hi: p(x1, y1),
        }
    }

    const TECH: &str = "\
VERSION 5.8 ;
UNITS DATABASE MICRONS 1000 ; END UNITS
LAYER m1 TYPE ROUTING ; DIRECTION HORIZONTAL ; PITCH 1 ; WIDTH 0.2 ;
  SPACING 0.2 ; AREA 0.05 ; END m1
LAYER v1 TYPE CUT ; RESISTANCE 6 ; SPACING 0.2 LAYER m1 ; END v1
LAYER m2 TYPE ROUTING ; DIRECTION VERTICAL ; PITCH 1 ; WIDTH 0.2 ; END m2
VIARULE g GENERATE
  LAYER m1 ; ENCLOSURE 0.01 0.02 ;
  LAYER m2 ; ENCLOSURE 0.03 0.04 ;
  LAYER v1 ; RECT -0.05 -0.05 0.05 0.05 ; SPACING 0.2 BY 0.2 ;
END g
VIA fixed
  LAYER v1 ; RECT -0.05 -0.05 0.05 0.05 ; RECT 0.15 -0.05 0.25 0.05 ;
  LAYER m1 ; POLYGON -0.1 -0.1 0.3 -0.1 0.3 0.1 -0.1 0.1 ;
  LAYER m2 ; RECT -0.1 -0.1 0.3 0.1 ;
END fixed
VIA made
  VIARULE g ;
  CUTSIZE 0.1 0.1 ;
  LAYERS m1 v1 m2 ;
  CUTSPACING 0.1 0.1 ;
  ENCLOSURE 0.01 0.02 0.03 0.04 ;
  ROWCOL 1 2 ;
END made
VIARULE list
  LAYER m1 ; DIRECTION HORIZONTAL ;
  LAYER m2 ; DIRECTION VERTICAL ;
  VIA fixed ;
END list
END LIBRARY
";

    fn run(src: &str) -> (RouteRules, Vec<craft_api::diag::Diagnostic>) {
        let (lef, _) = craft_lef::read(src.as_bytes(), "t.tlef").unwrap();
        let mut ctx = Ctx::new();
        let (dbu, _, layers, _) = crate::physical::tech(&lef, "t.tlef", &mut ctx).unwrap();
        let r = route(&lef, "t.tlef", dbu, &layers, &mut ctx);
        (r, ctx.finish())
    }

    fn has(d: &[craft_api::diag::Diagnostic], code: &str, msg: &str) -> bool {
        d.iter()
            .any(|d| d.code().as_str() == code && d.message.contains(msg))
    }

    #[test]
    fn vias_rules_and_resistance_are_built() {
        let (rr, d) = run(TECH);
        assert!(
            d.iter()
                .all(|d| d.severity() != craft_api::diag::Severity::Error),
            "{d:?}"
        );
        let (m1, v1, m2) = (LayerId::new(0), LayerId::new(1), LayerId::new(2));
        let fixed = &rr.vias[0];
        assert_eq!((fixed.bottom, fixed.cut, fixed.top), (m1, v1, m2));
        // Two cuts of 6 ohm in parallel.
        assert_eq!(fixed.r_kohm, Some(0.003));
        assert!(fixed.shapes.contains(&Shape {
            mask: None,
            layer: m1,
            rect: r(-100, -100, 300, 100)
        }));
        let made = &rr.vias[1];
        let p = made.generated.as_ref().unwrap();
        assert_eq!((p.rows, p.cols), (1, 2));
        assert_eq!(p.origin, Point::default());
        // The cut array is 300 x 100; the bottom metal encloses it by 10 and 20.
        assert_eq!(
            made.shapes[0],
            Shape {
                mask: None,
                layer: m1,
                rect: r(-160, -70, 160, 70)
            }
        );
        assert_eq!(made.shapes.len(), 4);
        assert_eq!(made.r_kohm, Some(0.003));
        assert!(has(&d, "LB0020", "ORIGIN"));
        assert_eq!(rr.via_rules[1].vias, vec![0]);
        assert_eq!(
            rr.via_rules[1].layers[1].direction,
            Some(Direction::Vertical)
        );
        assert_eq!(rr.layers[0].spacing[0].min, 200);
        assert_eq!(rr.layers[0].area_um2, Some(0.05));
    }

    #[test]
    fn parallel_run_length_thresholds_take_the_floor() {
        // The form of the ASAP7 tech LEF: thresholds just below a grid point.
        let src = TECH.replace(
            "SPACING 0.2 ; AREA 0.05 ;",
            "SPACINGTABLE PARALLELRUNLENGTH 0.0 0.39975\n  WIDTH 0.0 0.2 0.2\n  \
             WIDTH 0.05975 0.2 0.3 ; AREA 0.05 ;",
        );
        let (rr, d) = run(&src);
        assert!(!has(&d, "LB0002", ""), "{d:?}");
        let [
            craft_db::library::SpacingTable::ParallelRunLength {
                lengths,
                widths,
                spacing,
            },
        ] = &rr.layers[0].spacing_tables[..]
        else {
            panic!("{:?}", rr.layers[0].spacing_tables);
        };
        assert_eq!(lengths, &[0, 399]);
        assert_eq!(widths, &[0, 59]);
        assert_eq!(spacing, &[200, 200, 200, 300]);
        // The width range of a via rule layer, both ends included: ceiling and floor.
        let ranged = TECH.replace(
            "LAYER m1 ; ENCLOSURE 0.01 0.02 ;",
            "LAYER m1 ; ENCLOSURE 0.01 0.02 ; WIDTH 0.2335 TO 0.2345 ;",
        );
        let (rr, d) = run(&ranged);
        assert!(!has(&d, "LB0002", ""), "{d:?}");
        assert_eq!(rr.via_rules[0].layers[0].width, Some((234, 234)));
        // A spacing is not a threshold: off the grid it is still LB0002.
        let bad = src.replace("0.2 0.3 ;", "0.2 0.3005 ;");
        let (_, d) = run(&bad);
        assert!(has(&d, "LB0002", "layer m1 rule"), "{d:?}");
    }

    #[test]
    fn bad_routing_data_gives_its_code() {
        let cases = [
            (
                "LAYERS m1 v1 m2",
                "LAYERS m1 v9 m2",
                "LB0063",
                "via made: unknown layer `v9`",
            ),
            (
                "SPACING 0.2 LAYER m1",
                "SPACING 0.2 LAYER m7",
                "LB0063",
                "layer v1: unknown layer `m7`",
            ),
            (
                "LAYERS m1 v1 m2",
                "LAYERS m1 m2 v1",
                "LB0064",
                "via made: LAYERS m1 m2 v1",
            ),
            (
                "  LAYER m2 ; RECT -0.1 -0.1 0.3 0.1 ;\n",
                "",
                "LB0064",
                "via fixed: layers v1, m1",
            ),
            (
                "VIARULE g ;",
                "VIARULE h ;",
                "LB0065",
                "VIARULE h is not a VIARULE GENERATE",
            ),
            (
                "VIA fixed ;",
                "VIA nothing ;",
                "LB0065",
                "VIA nothing is not a via",
            ),
            (
                "POLYGON -0.1 -0.1 0.3 -0.1 0.3 0.1 -0.1 0.1",
                "POLYGON -0.1 -0.1 0.3 -0.1 0.3 0.1 -0.1 0.2",
                "LB0066",
                "via fixed: a POLYGON on layer m1",
            ),
            (
                "ROWCOL 1 2 ;",
                "ROWCOL 1 2 ;\n  PATTERN 1_8 ;",
                "LB0068",
                "a cut PATTERN",
            ),
            (
                "CUTSPACING 0.1 0.1",
                "CUTSPACING 0.101 0.1",
                "LB0068",
                "odd cut array size",
            ),
            (
                "ROWCOL 1 2 ;",
                "ROWCOL 1 2 ;\n  RESISTANCE 9 ;",
                "LB0067",
                "RESISTANCE of a generated via",
            ),
            (
                "CUTSPACING 0.1 0.1",
                "CUTSPACING 0.1005 0.1",
                "LB0002",
                "via made parameter",
            ),
            (
                "END fixed\n",
                "END fixed\nVIA fixed\n  LAYER m1 ; RECT 0 0 1 1 ;\nEND fixed\n",
                "LB0070",
                "via fixed is defined twice",
            ),
            (
                "ROWCOL 1 2 ;",
                "ROWCOL 1000 1000 ;",
                "LB0071",
                "via made: its 1000000 cuts",
            ),
        ];
        for (from, to, code, msg) in cases {
            assert!(TECH.contains(from), "{from}");
            let (_, d) = run(&TECH.replacen(from, to, 1));
            assert!(has(&d, code, msg), "{to}: {d:?}");
        }
    }

    #[test]
    fn rectangle_polygon_is_one_rectangle() {
        let pts = [p(0, 0), p(4, 0), p(4, 2), p(0, 2)];
        assert_eq!(rects_of_polygon(&pts), Some(vec![r(0, 0, 4, 2)]));
    }

    #[test]
    fn l_shape_is_two_rectangles() {
        // An L: a 4 x 1 foot and a 1 x 3 post.
        let pts = [p(0, 0), p(4, 0), p(4, 1), p(1, 1), p(1, 3), p(0, 3)];
        assert_eq!(
            rects_of_polygon(&pts),
            Some(vec![r(0, 0, 4, 1), r(0, 1, 1, 3)])
        );
    }

    #[test]
    fn u_shape_keeps_its_hole() {
        let pts = [
            p(0, 0),
            p(3, 0),
            p(3, 2),
            p(2, 2),
            p(2, 1),
            p(1, 1),
            p(1, 2),
            p(0, 2),
        ];
        assert_eq!(
            rects_of_polygon(&pts),
            Some(vec![r(0, 0, 3, 1), r(0, 1, 1, 2), r(2, 1, 3, 2)])
        );
    }

    #[test]
    fn diagonal_or_tiny_polygons_are_refused() {
        assert_eq!(rects_of_polygon(&[p(0, 0), p(2, 0), p(1, 1)]), None);
        assert_eq!(
            rects_of_polygon(&[p(0, 0), p(2, 0), p(2, 2), p(1, 3)]),
            None
        );
    }

    const PROPS: &str = "\
VERSION 5.8 ;
UNITS DATABASE MICRONS 1000 ; END UNITS
LAYER m1 TYPE ROUTING ; DIRECTION HORIZONTAL ; PITCH 1 ; WIDTH 0.2 ;
  PROPERTY LEF58_EOLKEEPOUT \"EOLKEEPOUT 0.01825 EXTENSION 0.0125 -0.0125 0.031 ;\" ;
  THICKNESS 0.3625 ;
  MINSIZE 0.037 0.018 ;
END m1
LAYER v1 TYPE CUT ;
  PROPERTY LEF58_CUTCLASS \"CUTCLASS a WIDTH 0.024 ;\" ;
  PROPERTY LEF58_SPACINGTABLE \"SPACINGTABLE LAYER v1 EXCEPTENCLOSURE 0.013 BELOW CUTCLASS a a 0.034 - ;\" ;
  PROPERTY LEF58_SPACING \"SPACING 0.034 ADJACENTCUTS 2 WITHIN 0.041 ENCLOSURE BELOW 0.013 METALWIDTH 0.05 CUTCLASS a PRL -0.002 ;\" ;
END v1
LAYER m2 TYPE ROUTING ; DIRECTION VERTICAL ; PITCH 1 ; WIDTH 0.2 ; END m2
NONDEFAULTRULE clk
  LAYER m1 WIDTH 0.4 ; SPACING 0.3 ; END m1
  LAYER v1 WIDTH 0.4 ; END v1
  MINCUTS m2 2 ;
END clk
END LIBRARY
";

    /// The `LEF58_AREA` rules are stored beside `AREA`, the lengths in DBU as every property
    /// length (rounded to the nearest DBU with `LB0084`), a `-0` area as 0.
    #[test]
    fn area_rules_are_stored_in_dbu() {
        let (rr, d) = run("\
VERSION 5.8 ;
UNITS DATABASE MICRONS 1000 ; END UNITS
LAYER m1 TYPE ROUTING ; DIRECTION HORIZONTAL ; PITCH 1 ; WIDTH 0.2 ;
  AREA 0.01 ;
  PROPERTY LEF58_AREA \"AREA -0 ; AREA 0.05 MASK 2 EXCEPTMINWIDTH 0.0304 ;
    AREA 0.06 EXCEPTEDGELENGTH 0.04 0.09 EXCEPTMINSIZE 0.02 0.05 EXCEPTSTEP 0.06 0.01 ;
    AREA 0.07 RECTWIDTH 0.025 ; AREA 0.08 EXCEPTRECTANGLE ;\" ;
END m1
END LIBRARY
");
        let l = &rr.layers[0];
        assert_eq!(l.area_um2, Some(0.01));
        let a = &l.area_rules;
        assert_eq!(a.len(), 5);
        assert_eq!(a[0].area_um2.to_bits(), 0.0_f64.to_bits());
        assert_eq!(
            (a[1].area_um2, a[1].mask, a[1].except_min_width),
            (0.05, Some(2), Some(30))
        );
        assert_eq!(
            a[2].except_edge_length,
            Some(craft_db::library::AreaEdgeLength {
                min: Some(40),
                max: 90
            })
        );
        assert_eq!(
            (
                a[2].except_min_size[0].width,
                a[2].except_min_size[0].length
            ),
            (20, 50)
        );
        assert_eq!(a[2].except_step, Some((60, 10)));
        assert_eq!(a[3].rect_width, Some(25));
        assert!(a[4].except_rectangle);
        assert!(
            has(&d, "LB0084", "layer m1: 1 LEF58 property length(s)"),
            "{d:?}"
        );
    }

    /// The `LEF58_ENCLOSUREWITHEOL` rules are stored, the lengths in DBU as every property
    /// length, the cut class by name.
    #[test]
    fn line_end_enclosures_are_stored_in_dbu() {
        let (rr, d) = run("\
VERSION 5.8 ;
UNITS DATABASE MICRONS 1000 ; END UNITS
LAYER m1 TYPE ROUTING ; DIRECTION HORIZONTAL ; PITCH 1 ; WIDTH 0.2 ;
  PROPERTY LEF58_ENCLOSUREWITHEOL \"ENCLOSUREWITHEOL 0.3 CUTWITHIN 0.0304
    EXCEPTNOCUTINOTHERMETALLENGTH 0.4 0.5 CUTCLASS a ENCLOSURESPACING 0.1 0.05 ;
    ENCLOSUREWITHEOL 0.25 FROMABOVE ENCLOSURE 0.02 EXCEPTLINEENDSPACING 0.12 ;\" ;
END m1
LAYER v1 TYPE CUT ; PROPERTY LEF58_CUTCLASS \"CUTCLASS a WIDTH 0.1 ;\" ; END v1
END LIBRARY
");
        let e = &rr.layers[0].eol_enclosures;
        assert_eq!(e.len(), 2, "{d:?}");
        // The rule with a class of the layer above waits for it and comes after the other.
        assert_eq!(
            e[0].need,
            craft_db::library::EolEnclosureNeed::ExceptSpacing {
                enclosure: 20,
                spacing: 120
            }
        );
        assert_eq!(
            (e[1].eol_width, e[1].cut_within, e[1].except_no_cut),
            (300, Some(30), Some((400, 500)))
        );
        assert_eq!(e[1].cut_class.as_deref(), Some("a"));
        assert!(
            has(&d, "LB0084", "layer m1: 1 LEF58 property length(s)"),
            "{d:?}"
        );
    }

    /// A bound of a routing spacing table moves to the grid like a classic threshold: a
    /// "greater than" bound to its floor, a "less than" or "at least" bound to its ceiling,
    /// without a note. Only a value compared for equality is rounded to the nearest DBU, halves
    /// away from zero, and counted. Each value here is off the grid such that another of the
    /// three rules gives another number.
    #[test]
    fn routing_spacing_tables_are_stored_in_dbu() {
        use craft_db::library::{
            RoutingSpacingTable, RoutingTableKind, SpanAllowance, SpanLengthRow, SpanRowEol,
            TwoWidthsRow,
        };
        let src = "\
VERSION 5.8 ;
UNITS DATABASE MICRONS 1000 ; END UNITS
LAYER m1 TYPE ROUTING ; DIRECTION HORIZONTAL ; PITCH 1 ; WIDTH 0.2 ;
  PROPERTY LEF58_SPACINGTABLE \"SPACINGTABLE PARALLELRUNLENGTH EXCEPTEOL 0.0702 -0.0402 0 0.3107
    WIDTH 0 0.0502 0.0602 0.0602 WIDTH 0.1107 EXCEPTWITHIN 0.0702 0.1302 0.0502 0.0802 0.1402 ;
    SPACINGTABLE TWOWIDTHS WIDTH 0 0.0402 0.0602 WIDTH 0.1207 PRL -0.0202 0.0602 0.3102 ;
    SPACINGTABLE DIRECTIONALSPANLENGTH EXACTSPANLENGTHSPACING 0.0502 TO 0.0908 PRL -0.0012
    0.0522 0.0548 PRL -0.0502 SPANLENGTH 0.0407 EXACTSPACING 0.0548 0.0702
    SPANLENGTH 0.0907 SPACINGTOMINSPAN 0.0602 EXACTSELFSPACING 0.0558 EOLSPACING 0.0752
    0.0802 ;\" ;
END m1
END LIBRARY
";
        let (rr, d) = run(src);
        let [by_length, by_widths, by_span] = &rr.layers[0].routing_spacing_tables[..] else {
            panic!("{d:?}")
        };
        assert_eq!(
            *by_length,
            RoutingSpacingTable {
                wrong_direction: false,
                same_mask: false,
                except_eol: Some(71),
                kind: RoutingTableKind::ParallelRunLength {
                    lengths: vec![-41, 0, 310],
                    widths: vec![0, 110],
                    spacing: vec![51, 61, 61, 51, 81, 141],
                    except_within: vec![None, Some((71, 131))],
                },
            }
        );
        let RoutingTableKind::TwoWidths { rows, .. } = &by_widths.kind else {
            panic!("{by_widths:?}")
        };
        let row = |width, prl, spacing: [Dbu; 2]| TwoWidthsRow {
            width,
            prl,
            spacing: spacing.to_vec(),
        };
        assert_eq!(
            *rows,
            [row(0, None, [41, 61]), row(120, Some(-21), [61, 311])]
        );
        let RoutingTableKind::DirectionalSpanLength(s) = &by_span.kind else {
            panic!("{by_span:?}")
        };
        assert_eq!(s.prl, [-51]);
        let exact = &s.exact_span_lengths[0];
        assert_eq!(
            (exact.from, exact.to, exact.prl, &exact.spacing[..]),
            (50, 91, Some(-2), &[52, 55][..])
        );
        assert_eq!(
            s.rows,
            [
                SpanLengthRow {
                    span_length: 40,
                    allowance: Some(SpanAllowance::Exact(55)),
                    exact_self: None,
                    eol: None,
                    spacing: vec![71],
                },
                SpanLengthRow {
                    span_length: 90,
                    allowance: Some(SpanAllowance::ToMinSpan(61)),
                    exact_self: Some(56),
                    eol: Some(SpanRowEol::Spacing(76)),
                    spacing: vec![81],
                },
            ]
        );
        assert_eq!(rr.layers[0].spacing_tables, []);
        assert!(!has(&d, "LB0002", ""), "{d:?}");
        // The two span lengths and the two spacings of the exact clause, EXACTSPACING and
        // EXACTSELFSPACING.
        assert!(
            has(&d, "LB0084", "layer m1: 6 LEF58 property length(s)"),
            "{d:?}"
        );
    }

    /// Every clause of a keep-out rule and the line end gaps reach the library, in DBU.
    #[test]
    fn keep_out_clauses_and_line_end_gaps_are_in_dbu() {
        use craft_db::library::{
            EnclosureSide, KeepOutClauses, KeepOutCut, KeepOutEdge, KeepOutLineEnd,
            KeepOutOtherEol, KeepOutWay,
        };
        let src = PROPS.replace(
            "EOLKEEPOUT 0.01825 EXTENSION 0.0125 -0.0125 0.031 ;\" ;",
            "EOLKEEPOUT 0.01 0.02 WRONGWAYONLY EXTENSION 0.011 0.012 0.013 CORNERONLY \
             EXCEPTFROM BACKEDGE EXACTALIGNED 0.014 OTHEREOL 0.015 0.016 EXCEPTSAMESIDEMETAL \
             0.001 0.002 0.003 EXCEPTNOOPPSIDEMETAL 0.004 0.005 0.006 EXCEPTLINEENDSPACING \
             0.007 EOLWITHINCUT 0.008 FROMBELOW EXCEPTEOLSPACING 0.009 EXCEPTSAMEMETAL ; \
             EOLKEEPOUT 0.02 EXTENSION 0 0 0.01 CORNERONLY EXCEPTFROM FRONTEDGE \
             EXCEPTLINEENDGAP ;\" ;
  PROPERTY LEF58_LINEENDGAP \"LINEENDGAP 0.017 WIDTH 0.018 ; LINEENDGAP 0.019 WIDTH 0.021 \
             MASK 1 ;\" ;",
        );
        let (rr, _) = run(&src);
        let [k, gap] = &rr.layers[0].eol_keepout[..] else {
            panic!("{:?}", rr.layers[0].eol_keepout)
        };
        assert_eq!(k.eol_width, 20);
        assert_eq!(
            k.clauses,
            KeepOutClauses {
                lower_width: Some(10),
                way: Some(KeepOutWay::WrongWayOnly),
                except_from: Some(KeepOutEdge::Back),
                exact_aligned: Some(14),
                other_eol: Some(KeepOutOtherEol {
                    widths: Some((15, 16))
                }),
                except_same_side: Some((1, 2, 3)),
                except_no_opposite_side: Some((4, 5, 6)),
                line_end: Some(KeepOutLineEnd::Spacing(7)),
                within_cut: Some(KeepOutCut {
                    within: 8,
                    side: Some(EnclosureSide::Below)
                }),
                except_eol_spacing: Some(9),
                except_same_metal: true,
            }
        );
        assert_eq!(gap.clauses.except_from, Some(KeepOutEdge::Front));
        assert_eq!(gap.clauses.line_end, Some(KeepOutLineEnd::Gap));
        let gaps: Vec<_> = rr.layers[0]
            .line_end_gaps
            .iter()
            .map(|g| (g.gap, g.width, g.mask))
            .collect();
        assert_eq!(gaps, [(17, 18, None), (19, 21, Some(1))]);
    }

    /// A property length off the grid is rounded to the nearest DBU, halves away from zero,
    /// with one note per layer; a whole one is exact; a classic statement is not rounded.
    #[test]
    fn property_lengths_are_rounded_and_non_default_rules_resolved() {
        let (rr, d) = run(PROPS);
        assert_eq!(rr.layers[0].thickness_um, Some(0.3625));
        assert_eq!(rr.layers[1].thickness_um, None);
        let k = &rr.layers[0].eol_keepout[0];
        assert_eq!(
            (k.eol_width, k.backward, k.side, k.forward),
            (18, 13, -13, 31)
        );
        assert_eq!(
            (
                rr.layers[0].min_size[0].width,
                rr.layers[0].min_size[0].length
            ),
            (37, 18)
        );
        assert!(
            has(&d, "LB0084", "layer m1: 3 LEF58 property length(s)"),
            "{d:?}"
        );
        assert!(!has(&d, "LB0084", "layer v1"), "{d:?}");
        let t = &rr.layers[1].cut_spacing_tables[0];
        assert_eq!(t.layer.as_ref().unwrap().layer, LayerId::new(1));
        assert_eq!(t.entries[0].spacing1, Some(34));
        let except = t.layer.as_ref().unwrap().except_enclosure.unwrap();
        assert_eq!(
            (except.enclosure, except.side),
            (13, Some(craft_db::library::EnclosureSide::Below))
        );
        let adjacent = &rr.layers[1].adjacent_cuts[0];
        let enclosed = adjacent.enclosure.unwrap();
        assert_eq!(
            (
                adjacent.spacing,
                adjacent.cuts,
                adjacent.within,
                adjacent.cut_class
            ),
            (34, 2, 41, Some(0))
        );
        assert_eq!(
            (
                enclosed.side,
                enclosed.enclosure,
                enclosed.width,
                adjacent.prl.map(|p| p.prl)
            ),
            (
                Some(craft_db::library::EnclosureSide::Below),
                13,
                Some(50),
                Some(-2)
            )
        );
        let n = &rr.non_default_rules[0];
        assert_eq!(
            (n.layers[0].layer, n.layers[0].width, n.layers[0].spacing),
            (LayerId::new(0), 400, Some(300))
        );
        assert_eq!(n.min_cuts, [(LayerId::new(2), 2)]);
        assert!(
            has(
                &d,
                "LB0085",
                "non-default rule clk: layer `v1` is not a routing layer"
            ),
            "{d:?}"
        );
        assert!(
            has(
                &d,
                "LB0085",
                "non-default rule clk: layer `m2` is not a cut layer"
            ),
            "{d:?}"
        );
    }
}
