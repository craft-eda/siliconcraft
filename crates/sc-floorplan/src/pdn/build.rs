//! `build`: executes strategies of the plan into special segments and generated vias.
//!
//! Rails run along every row, one per supply pin of the cells that spans the cell width, at the
//! position and width of that pin. Straps repeat every pitch inside the region, in net order.
//! Every crossing of a new horizontal and an existing vertical shape (or the reverse) of one
//! net on different layers gets a via between each pair of adjacent routing layers between
//! them, from a via array of the plan or a generate via rule, centred in the overlap: a stacked
//! via. A plan that lists connections connects only the listed pairs of layers, and there two
//! parallel shapes that overlap get a via along the whole overlap too. Shapes and vias stop at
//! routing blockages, the blockages of the strategy and the shapes of placed macros.
//!
//! The search for what each new shape meets, with the choice of its vias, runs in parallel, one
//! shape per task with work stealing. The vias are then made one at a time in shape order: the
//! definitions and the records are created in that order, a map insert per via, which is
//! inherently ordered and in proportion to what the strategy adds.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use rayon::prelude::*;
use sc_api::diag::Diagnostic;
use sc_api::live::Live;
use sc_core::geom::{Dbu, Orient, Point, Rect, turn_rect};
use sc_core::id::{LayerId, NetId, SegId, ViaDefId, ViaId};
use sc_core::names::NameLookup;
use sc_db::library::{LayerKind, ViaParams, ViaRule};
use sc_db::{Design, LibSet, RouteKind, RouteShape, RouteStatus, Seg, SegForm, Snapshot, ViaRef};
use sc_drc::Tech;
use sc_drc::rules::{Axis as GapAxis, SpacingPair};

use super::core_ring::{Meets, RingNumbers, pad_paths, ring_paths};
use super::data::{Axis, Built, LeftOut, PatternKind, PdnData, SegRec, Strategy, ViaArray, ViaRec};
use super::geom::{
    Index, blocked, cut_interval, grow, layer_blockers, macro_pins, overlap, seg_rect, touch,
};
use super::plan::{generate_rules, next_routing};
use super::remove::{RemovePlan, remove};
use super::supply::{PinSupplies, top_cells, top_net};
use crate::codes;

/// The most strap groups one strategy makes.
pub const MAX_GROUPS: i64 = 1_000_000;

/// The via definition of a via to add.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DefRef {
    /// A via definition of the design.
    Existing(ViaDefId),
    /// An entry of [`BuildPlan::new_defs`].
    New(usize),
}

/// A generated via definition to add to the design.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewViaDef {
    /// The name.
    pub name: String,
    /// The lower routing layer.
    pub bottom: LayerId,
    /// The cut layer.
    pub cut: LayerId,
    /// The upper routing layer.
    pub top: LayerId,
    /// The parameters of a via of a generate rule; `None` for a via array of the plan.
    pub params: Option<ViaParams>,
    /// The rectangles of a via array of the plan; empty for a via of a generate rule.
    pub rects: Vec<(LayerId, Rect)>,
}

/// A via to add.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NewVia {
    /// The net.
    pub net: NetId,
    /// The definition.
    pub def: DefRef,
    /// The origin.
    pub at: Point,
    /// The use.
    pub shape: RouteShape,
}

/// What [`build`] makes.
#[derive(Debug)]
pub struct BuildPlan {
    /// Via definitions to add, before the vias.
    pub new_defs: Vec<NewViaDef>,
    /// Segments to add, in order.
    pub segs: Vec<Seg>,
    /// Vias to add, in order.
    pub vias: Vec<NewVia>,
    /// The new value of the `pdn` extension.
    pub data: PdnData,
    /// Per built strategy: name, segments, vias.
    pub counts: Vec<(String, u32, u32)>,
    /// Notes for the caller to report.
    pub notes: Vec<Diagnostic>,
    /// What a replacing build removes first: the shapes of the built strategies it builds again.
    pub removed: Option<RemovePlan>,
}

/// A special shape of the design or of this run.
#[derive(Clone, Copy, Debug)]
struct Shape {
    net: NetId,
    layer: u32,
    rect: Rect,
    owner: Option<u32>,
    /// A rail (`FOLLOWPIN`).
    rail: bool,
}

/// The name of layer `l`, or its index when the library has no such layer.
fn layer_name(libs: &LibSet, l: u32) -> String {
    libs.layers()
        .get(l as usize)
        .map_or_else(|| format!("#{l}"), |x| x.name.clone())
}

/// Whether a generate rule admits the wire widths at a crossing: for each of its routing layers
/// with a `WIDTH` range and a wire of known width, the width is in the range.
fn admits(rule: &ViaRule, widths: &[(u32, Dbu)]) -> bool {
    rule.layers.iter().all(|l| match l.width {
        Some((lo, hi)) => widths
            .iter()
            .filter(|(layer, _)| *layer == l.layer.raw())
            .all(|&(_, w)| lo <= w && w <= hi),
        None => true,
    })
}

fn strategy_error(msg: String) -> Diagnostic {
    Diagnostic::new(codes::STRATEGY, msg)
}

fn via_error(msg: String) -> Diagnostic {
    Diagnostic::new(codes::VIA, msg)
}

/// The core: the bounding box of the live rows.
#[must_use]
pub fn core(d: &Design, libs: &LibSet) -> Option<Rect> {
    let mut out: Option<Rect> = None;
    for (r, _, _, _) in rows(d, libs) {
        out = Some(out.map_or(r, |o| o.union(&r)));
    }
    out
}

/// The live horizontal rows: their rectangle, orientation, site index and row ID, in ID order.
#[must_use]
pub fn rows(d: &Design, libs: &LibSet) -> Vec<(Rect, Orient, usize, u32)> {
    let t = &d.rows;
    let mut out = Vec::new();
    for i in 0..t.len() {
        if !*t.alive.get(i) {
            continue;
        }
        let Some(site) = libs.site(d.name(*t.site.get(i))) else {
            continue;
        };
        let site_size = libs.sites()[site.index()].size;
        let o = *t.origin.get(i);
        let count = i64::from(*t.count.get(i));
        let step = *t.step.get(i);
        if count > 1 && step.y != 0 {
            continue;
        }
        let w = if count > 1 {
            count * i64::from(step.x)
        } else {
            i64::from(site_size.x)
        };
        let (Ok(x1), Ok(y1)) = (
            Dbu::try_from(i64::from(o.x) + w),
            Dbu::try_from(i64::from(o.y) + i64::from(site_size.y)),
        ) else {
            continue;
        };
        out.push((
            Rect {
                lo: o,
                hi: Point { x: x1, y: y1 },
            },
            *t.orient.get(i),
            site.index(),
            i,
        ));
    }
    out
}

/// The routing layers of a generate rule as `(bottom, cut, top)` with their rule layers.
fn rule_layers<'a>(
    libs: &LibSet,
    rule: &'a ViaRule,
) -> Option<(
    &'a sc_db::library::ViaRuleLayer,
    &'a sc_db::library::ViaRuleLayer,
    &'a sc_db::library::ViaRuleLayer,
)> {
    let kind =
        |l: &sc_db::library::ViaRuleLayer| libs.layers().get(l.layer.index()).map(|x| x.kind);
    let mut routing: Vec<_> = rule
        .layers
        .iter()
        .filter(|l| kind(l) == Some(LayerKind::Routing))
        .collect();
    let cut = rule
        .layers
        .iter()
        .find(|l| kind(l) == Some(LayerKind::Cut))?;
    if routing.len() != 2 {
        return None;
    }
    routing.sort_by_key(|l| l.layer.raw());
    Some((routing[0], cut, routing[1]))
}

/// The number of cuts of size `cut` at centre pitch `pitch` that fit in `avail`, such that the
/// array has an even extent (so it can be centred on the grid).
fn cuts(avail: i64, cut: i64, pitch: i64) -> i64 {
    if avail < cut || pitch <= 0 {
        return 0;
    }
    let mut n = (avail - cut) / pitch + 1;
    while n > 0 && ((n - 1) * pitch + cut) % 2 != 0 {
        n -= 1;
    }
    n
}

/// The parameters of a via of `rule` that fits the overlap `r` with the enclosures of the rule.
/// Each enclosure pair may apply either way round; the choice with most cuts wins, the first
/// in the order (bottom as written, top as written), (as written, turned), (turned, as written),
/// (turned, turned) on a tie.
///
/// # Errors
/// The reason no via fits.
pub fn via_params(
    libs: &LibSet,
    rule: &ViaRule,
    r: &Rect,
) -> Result<(ViaParams, LayerId, LayerId, LayerId), String> {
    let (b, c, t) =
        rule_layers(libs, rule).ok_or("it is not a rule of two routing layers and a cut layer")?;
    let cut = c.rect.ok_or("its cut layer has no RECT")?;
    let spacing = c.spacing.ok_or("its cut layer has no SPACING")?;
    let eb = b.enclosure.ok_or("its lower layer has no ENCLOSURE")?;
    let et = t.enclosure.ok_or("its upper layer has no ENCLOSURE")?;
    let (cw, ch) = (cut.width(), cut.height());
    let (wv, hv) = (r.width() - r.width() % 2, r.height() - r.height() % 2);
    let both = |e: (Dbu, Dbu)| [Point { x: e.0, y: e.1 }, Point { x: e.1, y: e.0 }];
    let mut best: Option<(i64, i64, Point, Point)> = None;
    for pb in both(eb) {
        for pt in both(et) {
            let ex = i64::from(pb.x.max(pt.x));
            let ey = i64::from(pb.y.max(pt.y));
            let cols = cuts(wv - 2 * ex, cw, i64::from(spacing.x));
            let rows = cuts(hv - 2 * ey, ch, i64::from(spacing.y));
            if cols * rows > best.map_or(0, |(c, r, _, _)| c * r) {
                best = Some((cols, rows, pb, pt));
            }
        }
    }
    let (cols, rows, pb, pt) = best.ok_or_else(|| {
        format!(
            "no cut of {cw} by {ch} DBU fits an overlap of {} by {} DBU with the enclosures",
            r.width(),
            r.height()
        )
    })?;
    let fit = |v: i64| Dbu::try_from(v).map_err(|_| "a size leaves the 32-bit range".to_owned());
    let params = ViaParams {
        rule: rule.name.clone(),
        cut_size: Point {
            x: fit(cw)?,
            y: fit(ch)?,
        },
        cut_spacing: Point {
            x: fit(i64::from(spacing.x) - cw)?,
            y: fit(i64::from(spacing.y) - ch)?,
        },
        enc_bottom: pb,
        enc_top: pt,
        rows: u32::try_from(rows).map_err(|_| "too many cut rows".to_owned())?,
        cols: u32::try_from(cols).map_err(|_| "too many cut columns".to_owned())?,
        origin: Point::default(),
        offset_bottom: Point::default(),
        offset_top: Point::default(),
        pattern: None,
    };
    if params.shapes(b.layer, c.layer, t.layer).is_none() {
        return Err("the cut array cannot be centred on the DBU grid".to_owned());
    }
    Ok((params, b.layer, c.layer, t.layer))
}

/// The name of a generated via definition: the rule, the cut array and the enclosures.
fn def_name(p: &ViaParams) -> String {
    format!(
        "{}_{}x{}_{}_{}_{}_{}",
        p.rule, p.cols, p.rows, p.enc_bottom.x, p.enc_bottom.y, p.enc_top.x, p.enc_top.y
    )
}

/// The via between two adjacent layers of a stack.
enum StackVia<'a> {
    /// A via of a generate rule.
    Rule(ViaParams, LayerId, LayerId, LayerId),
    /// A via array of the plan.
    Array(&'a ViaArray),
}

/// The net of the obstacle that is a pin of a macro with no supply net: no shape has it.
const SIGNAL_PIN: NetId = NetId::new(u32::MAX);

/// The spacing a layer asks for between a wire of width `w` and a shape of width `other`, over
/// the longest parallel run; 0 when the rules give none. It is the larger of the rule query of
/// `tech` for the wider of the two widths and of [`unqueried_spacing`].
fn spacing_for(tech: &Tech, libs: &LibSet, layer: usize, w: Dbu, other: Dbu) -> Dbu {
    let wide = w.max(other);
    let w2 = i64::from(wide);
    let mut queried = [GapAxis::X, GapAxis::Y]
        .map(|axis| {
            tech.spacing(layer, &SpacingPair::unknown(axis, w2, w2))
                .largest()
        })
        .into_iter()
        .fold(0, i64::max);
    // A shape is grown in both directions, so a window of a negative run length is in it.
    if queried > 0 {
        queried = queried.max(i64::from(tech.maxxy_reach(layer)));
    }
    let queried = Dbu::try_from(queried).unwrap_or(Dbu::MAX);
    queried.max(unqueried_spacing(libs, layer, wide))
}

/// The part of [`spacing_for`] that the rule query does not give: the largest value of the
/// `SPACING` statements that are not plain or plain `RANGE` (end of line among them: a wire end
/// points at the shape in the worst case), of the `TWOWIDTHS` and `INFLUENCE` tables, and of the
/// `PARALLELRUNLENGTH` row of a width equal to `wide`, which the grid takes and the query, whose
/// widths must be exceeded, does not.
fn unqueried_spacing(libs: &LibSet, layer: usize, wide: Dbu) -> Dbu {
    use sc_db::library::{RangeThen, SpacingRule, SpacingTable};
    let Some(r) = libs.layer_rules().get(layer) else {
        return 0;
    };
    let plain = r.spacing.iter().map(|s| match &s.rule {
        SpacingRule::Range { lo, hi, .. } if wide < *lo || wide > *hi => 0,
        SpacingRule::Plain
        | SpacingRule::Range {
            then: RangeThen::None,
            ..
        }
        | SpacingRule::SameNet { .. }
        | SpacingRule::NotchLength(_)
        | SpacingRule::Cut { .. } => 0,
        _ => s.min,
    });
    // The query reads the first well formed table of this form.
    let mut queried = false;
    let tables = r.spacing_tables.iter().map(|t| match t {
        SpacingTable::ParallelRunLength {
            lengths,
            widths,
            spacing,
        } => {
            let cols = lengths.len().max(1);
            let row = widths.iter().rposition(|&x| x <= wide).unwrap_or(0);
            if !queried && t.well_formed() {
                queried = true;
                if widths.get(row) != Some(&wide) {
                    return 0;
                }
            }
            spacing
                .get(row * cols..(row + 1) * cols)
                .and_then(|r| r.iter().copied().max())
                .unwrap_or(0)
        }
        SpacingTable::TwoWidths { rows } => rows
            .iter()
            .rfind(|x| x.width <= wide)
            .or(rows.first())
            .and_then(|x| x.spacing.iter().copied().max())
            .unwrap_or(0),
        SpacingTable::Influence { rows } => rows
            .iter()
            .filter(|x| x.0 <= wide)
            .map(|x| x.2)
            .max()
            .unwrap_or(0),
        SpacingTable::Orthogonal { .. } => 0,
    });
    plain.chain(tables).max().unwrap_or(0)
}

/// The width of the widest wire a pattern puts on `layer`; 0 when it has no width of its own.
fn pattern_width(kind: &PatternKind, layer: u32) -> Dbu {
    match *kind {
        PatternKind::Straps {
            layer: l, width, ..
        }
        | PatternKind::PadStraps {
            layer: l, width, ..
        } if l == layer => width,
        PatternKind::Ring {
            layer_h,
            layer_v,
            width_h,
            width_v,
            ..
        } => {
            let h = if layer_h == layer { width_h } else { 0 };
            let v = if layer_v == layer { width_v } else { 0 };
            h.max(v)
        }
        _ => 0,
    }
}

/// A shape that the shapes of other nets keep clear of: a special shape or the metal of a via.
#[derive(Clone, Copy, Debug)]
struct Obst {
    net: NetId,
    layer: u32,
    rect: Rect,
    /// The metal of a via, not a wire.
    via: bool,
    /// A pin of a macro: a stack of vias that would touch it is left out, as at a blockage.
    pin: bool,
}

impl Obst {
    fn what(&self) -> &'static str {
        if self.via { "via metal" } else { "a shape" }
    }
}

/// The metal of a stack of vias on the routing layers, centred on `at`: layer and rectangle.
fn stack_metal(vias: &[(u32, u32, StackVia<'_>)], at: Point) -> Vec<(u32, Rect)> {
    let mut out = Vec::new();
    for (b, t, v) in vias {
        let rects: Vec<(LayerId, Rect)> = match v {
            StackVia::Rule(p, bl, c, tl) => p
                .shapes(*bl, *c, *tl)
                .unwrap_or_default()
                .into_iter()
                .map(|s| (s.layer, s.rect))
                .collect(),
            StackVia::Array(a) => a.rects().unwrap_or_default(),
        };
        for (l, r) in rects {
            if l.raw() == *b || l.raw() == *t {
                out.push((l.raw(), shift(r, at)));
            }
        }
    }
    out
}

/// `r` moved by `at`.
fn shift(r: Rect, at: Point) -> Rect {
    Rect {
        lo: Point {
            x: r.lo.x.saturating_add(at.x),
            y: r.lo.y.saturating_add(at.y),
        },
        hi: Point {
            x: r.hi.x.saturating_add(at.x),
            y: r.hi.y.saturating_add(at.y),
        },
    }
}

/// The metal of a via of the plan that is made, on its two routing layers.
#[allow(
    clippy::many_single_char_names,
    reason = "the design, the library, the via, layers"
)]
fn new_via_metal(d: &Design, libs: &LibSet, defs: &[NewViaDef], v: &NewVia) -> Vec<(u32, Rect)> {
    let at = v.at;
    match v.def {
        DefRef::Existing(id) => {
            let Some((b, t)) = via_layers(d, libs, ViaRef::Design(id)) else {
                return Vec::new();
            };
            let m = super::check::def_metal(d, libs, ViaRef::Design(id), b, t);
            vec![(b, shift(m[0], at)), (t, shift(m[1], at))]
        }
        DefRef::New(i) => {
            let def = &defs[i];
            let rects: Vec<(LayerId, Rect)> = match &def.params {
                Some(p) => p
                    .shapes(def.bottom, def.cut, def.top)
                    .unwrap_or_default()
                    .into_iter()
                    .map(|s| (s.layer, s.rect))
                    .collect(),
                None => def.rects.clone(),
            };
            rects
                .into_iter()
                .filter(|(l, _)| *l == def.bottom || *l == def.top)
                .map(|(l, r)| (l.raw(), shift(r, at)))
                .collect()
        }
    }
}

/// The stack of vias at one crossing of two wires, or why none is made.
struct StackPlan<'a> {
    vias: Vec<(u32, u32, StackVia<'a>)>,
    /// No via of a rule fits: the message.
    failed: Option<String>,
    /// A via array of the plan does not fit: the message.
    misfit: Option<String>,
}

/// Plans the stack of vias between the wires `wires` (layer and rectangle) at the overlap `r`,
/// centred on `at`, every via of the stack first so a stack is made whole or not at all.
///
/// # Errors
/// `FLP0027` when the library has no generate rule for a layer pair of the stack.
#[allow(
    clippy::too_many_arguments,
    clippy::many_single_char_names,
    reason = "one crossing: the strategy, the overlap, the layers"
)]
fn plan_stack<'a>(
    libs: &LibSet,
    data: &'a PdnData,
    s: &Strategy,
    net: &str,
    wires: [(u32, Rect); 2],
    r: Rect,
    at: Point,
    widths: [(u32, Dbu); 2],
) -> Result<StackPlan<'a>, Diagnostic> {
    let (lo, hi) = (wires[0].0.min(wires[1].0), wires[0].0.max(wires[1].0));
    let mut vias = Vec::new();
    let mut cur = lo;
    let mut failed = None;
    let mut misfit = None;
    // A via of the stack on the layer of a wire has its cuts on that wire; a via between two
    // intermediate layers stands on its own metal.
    let wire_on = |l: u32| wires.iter().find(|w| w.0 == l).map(|w| w.1);
    while cur != hi {
        let nxt = next_routing(libs, cur)
            .filter(|&n| n <= hi)
            .ok_or_else(|| {
                via_error(format!(
                    "no routing layer above `{}` on the way to `{}`",
                    layer_name(libs, cur),
                    layer_name(libs, hi)
                ))
            })?;
        let place = |rule: &str, e: String| {
            format!(
                "net `{net}` at ({}, {}), via {rule} between `{}` and `{}`: {e}",
                at.x,
                at.y,
                layer_name(libs, cur),
                layer_name(libs, nxt)
            )
        };
        if let Some(a) = data.via_array(cur, nxt) {
            let too_small = [cur, nxt]
                .into_iter()
                .filter_map(wire_on)
                .find(|w| !array_fits(a, at, w));
            if let Some(w) = too_small {
                misfit = Some(place(
                    &format!("array `{}`", a.name),
                    format!(
                        "its cuts do not fit the wire of {} by {} DBU",
                        w.width(),
                        w.height()
                    ),
                ));
                break;
            }
            vias.push((cur, nxt, StackVia::Array(a)));
        } else {
            let rule = match s.via_rules.iter().find(|c| c.bottom == cur) {
                Some(c) => libs.via_rules().iter().find(|r| r.name == c.rule),
                None => generate_rules(libs, cur, nxt).find(|r| admits(r, &widths)),
            }
            .ok_or_else(|| {
                via_error(format!(
                    "the library has no generate via rule between `{}` and `{}` for wires of {} and {} DBU",
                    layer_name(libs, cur),
                    layer_name(libs, nxt),
                    widths[0].1,
                    widths[1].1
                ))
            })?;
            match via_params(libs, rule, &r) {
                Ok((p, b, c, t)) => {
                    vias.push((cur, nxt, StackVia::Rule(p, b, c, t)));
                }
                Err(e) => {
                    failed = Some(place(&format!("rule `{}`", rule.name), e));
                    break;
                }
            }
        }
        cur = nxt;
    }
    Ok(StackPlan {
        vias,
        failed,
        misfit,
    })
}

/// The widths of the two wires of a crossing across the direction of the new one.
fn crossing_widths(
    rect: &Rect,
    other: &Rect,
    layer: u32,
    other_layer: u32,
    parallel: bool,
) -> [(u32, Dbu); 2] {
    let wide = rect.width() >= rect.height();
    let across = |x: &Rect| if wide { x.height() } else { x.width() };
    [
        (layer, across(rect)),
        (
            other_layer,
            if parallel {
                across(other)
            } else if wide {
                other.width()
            } else {
                other.height()
            },
        ),
    ]
    .map(|(l, w)| (l, Dbu::try_from(w).unwrap_or(Dbu::MAX)))
}

/// What a new shape meets on another layer.
enum Met<'a> {
    /// A stack of vias to make, bottom up: the lower layer, the upper layer and the via.
    Stack {
        at: Point,
        other: Option<u32>,
        vias: Vec<(u32, u32, StackVia<'a>)>,
    },
    /// A blocker covers the stack.
    Blocked,
    /// The metal of the stack would touch a pin of a macro of another net: the stack is left out
    /// and recorded, the crossing at `at` between the layers `bottom` and `top`.
    OnPin { at: Point, bottom: u32, top: u32 },
    /// No via of a rule fits: the first message.
    Skipped(String),
    /// A via array of the plan does not fit: the message.
    ArrayMisfit(String),
}

/// Whether the cut array `a`, centred on `at`, lies inside the wire `wire` across its width.
/// Along the wire it may pass the end: the metal of the via carries the wire on, as in the grid
/// of the reference, whose straps end at the via metal of the last rail.
#[allow(clippy::many_single_char_names, reason = "coordinates")]
fn array_fits(a: &ViaArray, at: Point, wire: &Rect) -> bool {
    a.extent().is_some_and(|(w, h)| {
        let (x, y) = (i64::from(at.x), i64::from(at.y));
        let (w, h) = (i64::from(w), i64::from(h));
        if wire.width() >= wire.height() {
            y - h / 2 >= i64::from(wire.lo.y) && y + h - h / 2 <= i64::from(wire.hi.y)
        } else {
            x - w / 2 >= i64::from(wire.lo.x) && x + w - w / 2 <= i64::from(wire.hi.x)
        }
    })
}

/// Per site index, per net index of a strategy: the y range of the rail pin in the north
/// orientation and the first master that has it.
type RailPins = BTreeMap<usize, BTreeMap<usize, (Dbu, Dbu, String)>>;

/// The rail pins of the masters on each site: per site index, per net index of the strategy,
/// the y range in the north orientation.
fn rail_pins(
    d: &Design,
    libs: &LibSet,
    data: &PdnData,
    s: &Strategy,
    layer: u32,
) -> Result<RailPins, Diagnostic> {
    let Some(top) = d.top else {
        return Ok(BTreeMap::new());
    };
    let mut out: RailPins = BTreeMap::new();
    let mut seen = BTreeSet::new();
    for (_, c) in top_cells(d, top) {
        if !seen.insert(c) {
            continue;
        }
        let m = libs.master(c);
        let Some(site) = m.site else { continue };
        for p in m.pins.iter().filter(|p| {
            matches!(
                p.use_,
                sc_db::library::PinUse::Power | sc_db::library::PinUse::Ground
            )
        }) {
            let Some(net) = data
                .supply_of_pin(&p.name)
                .and_then(|x| s.nets.iter().position(|n| *n == x.net))
            else {
                continue;
            };
            let Some(shape) = p.shapes.iter().find(|sh| {
                sh.layer.raw() == layer && sh.rect.lo.x <= 0 && sh.rect.hi.x >= m.size.x
            }) else {
                continue;
            };
            let y = (shape.rect.lo.y, shape.rect.hi.y);
            let entry = out.entry(site.index()).or_default();
            match entry.get(&net) {
                Some(&(lo, hi, ref first)) if (lo, hi) != y => {
                    return Err(Diagnostic::new(
                        codes::RAIL_PINS,
                        format!(
                            "site `{}`: masters `{first}` and `{}` place the rail of net `{}` at y {lo} to {hi} and {} to {} DBU",
                            libs.sites()[site.index()].name,
                            m.name,
                            s.nets[net],
                            y.0,
                            y.1
                        ),
                    ));
                }
                Some(_) => {}
                None => {
                    if (i64::from(y.0) + i64::from(y.1)) % 2 != 0 {
                        return Err(Diagnostic::new(
                            codes::RAIL_PINS,
                            format!(
                                "master `{}`: the rail pin of net `{}` from y {} to {} DBU has its centre half a DBU off the grid",
                                m.name, s.nets[net], y.0, y.1
                            ),
                        ));
                    }
                    entry.insert(net, (y.0, y.1, m.name.clone()));
                }
            }
        }
    }
    Ok(out)
}

/// A rectangle of special wiring.
fn rect_seg(net: NetId, layer: u32, r: Rect, shape: RouteShape) -> Seg {
    Seg {
        mask: None,
        net,
        layer: LayerId::new(layer),
        a: r.lo,
        b: r.hi,
        width: 0,
        ext_a: None,
        ext_b: None,
        kind: RouteKind::Special,
        status: RouteStatus::Fixed,
        shape,
        form: SegForm::Rect,
    }
}

pub(super) fn path(
    net: NetId,
    layer: u32,
    a: Point,
    b: Point,
    width: Dbu,
    shape: RouteShape,
) -> Seg {
    Seg {
        mask: None,
        net,
        layer: LayerId::new(layer),
        a,
        b,
        width,
        ext_a: None,
        ext_b: None,
        kind: RouteKind::Special,
        status: RouteStatus::Fixed,
        shape,
        form: SegForm::Path,
    }
}

/// The segments of a rails pattern.
#[allow(clippy::too_many_arguments, reason = "the inputs of one pattern")]
fn rails(
    d: &Design,
    libs: &LibSet,
    data: &PdnData,
    s: &Strategy,
    layer: u32,
    pin_layer: u32,
    region: Rect,
    nets: &[NetId],
    blockers: &[Rect],
    covers: &[Rect],
) -> Result<Vec<(usize, Seg)>, Diagnostic> {
    let pins = rail_pins(d, libs, data, s, pin_layer)?;
    if pins.values().all(BTreeMap::is_empty) {
        return Err(Diagnostic::new(
            codes::RAIL_PINS,
            format!(
                "strategy `{}`: no cell of the design has a pin of nets {} on layer `{}` that spans its width",
                s.name,
                s.nets.join(", "),
                layer_name(libs, pin_layer)
            ),
        ));
    }
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for (row, o, site, _) in rows(d, libs) {
        let Some(by_net) = pins.get(&site) else {
            continue;
        };
        let h = row.hi.y - row.lo.y;
        let site_w = libs.sites()[site].size.x;
        for (&net, &(lo, hi, _)) in by_net {
            let (lo, hi) = match o {
                Orient::N | Orient::FN => (lo, hi),
                Orient::S | Orient::FS => (h - hi, h - lo),
                _ => continue,
            };
            let yc = row.lo.y + i32::midpoint(lo, hi);
            let width = hi - lo;
            if yc < region.lo.y || yc > region.hi.y {
                continue;
            }
            let x0 = row.lo.x.max(region.lo.x);
            let x1 = row.hi.x.min(region.hi.x);
            if x0 >= x1 || !seen.insert((net, yc, x0, x1, width)) {
                continue;
            }
            let rect = Rect {
                lo: Point {
                    x: x0,
                    y: yc - width / 2,
                },
                hi: Point {
                    x: x1,
                    y: yc - width / 2 + width,
                },
            };
            let cuts: Vec<_> = blockers
                .iter()
                .filter(|b| touch(b, &rect))
                .map(|b| (b.lo.x, b.hi.x))
                .collect();
            // The hard placement blockages (the halos of macros among them) that cover the rows
            // on both sides of the rail: there are no sites there.
            let covered: Vec<_> = covers
                .iter()
                .filter(|c| c.lo.y < rect.lo.y && c.hi.y > rect.hi.y)
                .map(|c| (c.lo.x, c.hi.x))
                .collect();
            for (a, b) in cut_interval(x0, x1, cuts) {
                // A piece whose part outside the blockages is shorter than a site serves no
                // cell, and no strap fits to connect it: the strip between the edge of a macro
                // and the start of its obstruction is one. A longer piece stays whole: a strap
                // can stand over a halo and meet the rail there.
                let free: Dbu = cut_interval(a, b, covered.clone())
                    .iter()
                    .map(|(l, h)| h - l)
                    .sum();
                if free < site_w {
                    continue;
                }
                out.push((
                    net,
                    path(
                        nets[net],
                        layer,
                        Point { x: a, y: yc },
                        Point { x: b, y: yc },
                        width,
                        RouteShape::FollowPin,
                    ),
                ));
            }
        }
    }
    Ok(out)
}

/// The segments of a straps pattern.
#[allow(
    clippy::too_many_arguments,
    clippy::many_single_char_names,
    reason = "the fields of the pattern; coordinates"
)]
fn straps(
    s: &Strategy,
    layer: u32,
    axis: Axis,
    width: Dbu,
    spacing: Dbu,
    pitch: Dbu,
    offset: Dbu,
    region: Rect,
    extents: &[Rect],
    nets: &[NetId],
    blockers: &[Rect],
) -> Result<Vec<(usize, Seg)>, Diagnostic> {
    // `a_*` is the axis the straps repeat along (positions from `region`), `l_*` the one
    // they run along (ends from the extent of the net).
    let (a_lo, a_hi) = match axis {
        Axis::Vertical => (region.lo.x, region.hi.x),
        Axis::Horizontal => (region.lo.y, region.hi.y),
    };
    let span = i64::from(a_hi) - i64::from(a_lo);
    let groups = if i64::from(offset) > span {
        0
    } else {
        (span - i64::from(offset)) / i64::from(pitch) + 1
    };
    if groups > MAX_GROUPS {
        return Err(strategy_error(format!(
            "strategy `{}` makes {groups} groups of straps, more than the cap of {MAX_GROUPS}",
            s.name
        )));
    }
    let half = i64::from(width) / 2;
    let mut out = Vec::new();
    for k in 0..groups {
        let base = i64::from(a_lo) + i64::from(offset) + k * i64::from(pitch);
        for (i, &net) in nets.iter().enumerate() {
            let i = i64::try_from(i).unwrap_or(i64::MAX);
            let c = base + i * (i64::from(width) + i64::from(spacing));
            if c - half < i64::from(a_lo) || c + half > i64::from(a_hi) {
                continue;
            }
            let Ok(c) = Dbu::try_from(c) else { continue };
            let extent = extents[usize::try_from(i).unwrap_or(0)];
            let (l_lo, l_hi) = match axis {
                Axis::Vertical => (extent.lo.y, extent.hi.y),
                Axis::Horizontal => (extent.lo.x, extent.hi.x),
            };
            let rect = match axis {
                Axis::Vertical => Rect {
                    lo: Point {
                        x: c - width / 2,
                        y: l_lo,
                    },
                    hi: Point {
                        x: c + width / 2,
                        y: l_hi,
                    },
                },
                Axis::Horizontal => Rect {
                    lo: Point {
                        x: l_lo,
                        y: c - width / 2,
                    },
                    hi: Point {
                        x: l_hi,
                        y: c + width / 2,
                    },
                },
            };
            let cuts: Vec<_> = blockers
                .iter()
                .filter(|b| touch(b, &rect))
                .map(|b| match axis {
                    Axis::Vertical => (b.lo.y, b.hi.y),
                    Axis::Horizontal => (b.lo.x, b.hi.x),
                })
                .collect();
            let idx = usize::try_from(i).unwrap_or(usize::MAX);
            for (p, q) in cut_interval(l_lo, l_hi, cuts) {
                let (a, b) = match axis {
                    Axis::Vertical => (Point { x: c, y: p }, Point { x: c, y: q }),
                    Axis::Horizontal => (Point { x: p, y: c }, Point { x: q, y: c }),
                };
                out.push((idx, path(net, layer, a, b, width, RouteShape::Stripe)));
            }
        }
    }
    Ok(out)
}

/// The lines of the straps of one pattern, one rectangle per strap over the whole region, with its
/// net (the positions of `straps`, without the cuts).
fn strap_lines(
    nets: &[NetId],
    (axis, width, spacing, pitch, offset): (Axis, Dbu, Dbu, Dbu, Dbu),
    region: Rect,
) -> Vec<(NetId, Rect)> {
    let (a_lo, a_hi) = match axis {
        Axis::Vertical => (region.lo.x, region.hi.x),
        Axis::Horizontal => (region.lo.y, region.hi.y),
    };
    let span = i64::from(a_hi) - i64::from(a_lo);
    if i64::from(offset) > span || pitch <= 0 {
        return Vec::new();
    }
    let groups = ((span - i64::from(offset)) / i64::from(pitch) + 1).min(MAX_GROUPS);
    let half = i64::from(width) / 2;
    let mut out = Vec::new();
    for k in 0..groups {
        let base = i64::from(a_lo) + i64::from(offset) + k * i64::from(pitch);
        for (i, &net) in nets.iter().enumerate() {
            let i = i64::try_from(i).unwrap_or(i64::MAX);
            let c = base + i * (i64::from(width) + i64::from(spacing));
            if c - half < i64::from(a_lo) || c + half > i64::from(a_hi) {
                continue;
            }
            let (Ok(lo), Ok(hi)) = (Dbu::try_from(c - half), Dbu::try_from(c + half)) else {
                continue;
            };
            out.push((
                net,
                match axis {
                    Axis::Vertical => Rect {
                        lo: Point {
                            x: lo,
                            y: region.lo.y,
                        },
                        hi: Point {
                            x: hi,
                            y: region.hi.y,
                        },
                    },
                    Axis::Horizontal => Rect {
                        lo: Point {
                            x: region.lo.x,
                            y: lo,
                        },
                        hi: Point {
                            x: region.hi.x,
                            y: hi,
                        },
                    },
                },
            ));
        }
    }
    out
}

/// The straps `made` along `axis` with each end that lies inside a crossing shape of the net
/// moved out of it: the far end back to the near edge of the shape, the near end on to its far
/// edge. A strap that nothing is left of is dropped.
fn fit_strap_ends(
    made: Vec<(usize, Seg)>,
    crossing: &[(NetId, Rect)],
    axis: Axis,
) -> Vec<(usize, Seg)> {
    // Along the strap: the lo and hi ends; across it: the span that must overlap.
    let along = |r: &Rect| match axis {
        Axis::Vertical => (r.lo.y, r.hi.y),
        Axis::Horizontal => (r.lo.x, r.hi.x),
    };
    let across = |r: &Rect| match axis {
        Axis::Vertical => (r.lo.x, r.hi.x),
        Axis::Horizontal => (r.lo.y, r.hi.y),
    };
    made.into_iter()
        .filter_map(|(i, mut seg)| {
            let Some(r) = seg_rect(&seg) else {
                return Some((i, seg));
            };
            let (mut lo, mut hi) = along(&r);
            let (c0, c1) = across(&r);
            let near: Vec<(Dbu, Dbu)> = crossing
                .iter()
                .filter(|(n, q)| {
                    let (q0, q1) = across(q);
                    let perpendicular = match axis {
                        Axis::Vertical => q.width() >= q.height(),
                        Axis::Horizontal => q.width() < q.height(),
                    };
                    *n == seg.net && perpendicular && q0 < c1 && c0 < q1
                })
                .map(|(_, q)| along(q))
                .collect();
            // Moving one end out of a shape can put it in the next one: until nothing moves.
            loop {
                let mut moved = false;
                for &(q0, q1) in &near {
                    if q0 < hi && hi < q1 {
                        hi = q0;
                        moved = true;
                    }
                    if q0 < lo && lo < q1 {
                        lo = q1;
                        moved = true;
                    }
                }
                if !moved || lo >= hi {
                    break;
                }
            }
            if lo >= hi {
                return None;
            }
            match axis {
                Axis::Vertical => {
                    seg.a.y = lo;
                    seg.b.y = hi;
                }
                Axis::Horizontal => {
                    seg.a.x = lo;
                    seg.b.x = hi;
                }
            }
            Some((i, seg))
        })
        .collect()
}

/// The key of a segment record: net, layer, ends and width.
pub(crate) type SegKey = (u32, u32, Point, Point, Dbu);

/// The strategy that built each recorded segment, by key: one entry per record of a built
/// strategy, looked up per segment of the design.
pub(crate) fn seg_owners(d: &Design, data: &PdnData) -> HashMap<SegKey, u32> {
    let mut owners: HashMap<SegKey, u32> = HashMap::new();
    let Some(top) = d.top else { return owners };
    for (si, (s, b)) in data.strategies.iter().zip(&data.built).enumerate() {
        let Some(b) = b else { continue };
        let nets: Vec<Option<NetId>> = s.nets.iter().map(|n| top_net(d, top, n)).collect();
        for r in &b.segs {
            if let Some(Some(n)) = nets.get(r.net as usize) {
                owners.insert(
                    (n.raw(), r.layer, r.a, r.b, r.width),
                    u32::try_from(si).unwrap_or(u32::MAX),
                );
            }
        }
    }
    owners
}

/// The vias the built strategies record, by net, origin and definition name.
fn recorded_vias(d: &Design, data: &PdnData) -> BTreeSet<(u32, Point, String)> {
    let mut out = BTreeSet::new();
    let Some(top) = d.top else { return out };
    for (s, b) in data.strategies.iter().zip(&data.built) {
        let Some(b) = b else { continue };
        let nets: Vec<Option<NetId>> = s.nets.iter().map(|n| top_net(d, top, n)).collect();
        for r in &b.vias {
            if let (Some(Some(n)), Some(name)) =
                (nets.get(r.net as usize), b.via_defs.get(r.def as usize))
            {
                out.insert((n.raw(), r.at, name.clone()));
            }
        }
    }
    out
}

/// The special shapes of the design, live and with a live net. A shape that a built strategy
/// recorded has that strategy as its owner.
fn design_shapes(d: &Design, data: &PdnData, skip: &HashSet<SegId>) -> Vec<Shape> {
    let owners = seg_owners(d, data);
    let t = &d.segs;
    let mut out = Vec::new();
    for i in 0..t.len() {
        if !*t.alive.get(i) || *t.kind.get(i) != RouteKind::Special || skip.contains(&SegId::new(i))
        {
            continue;
        }
        let s = t.row(sc_core::id::SegId::new(i));
        if s.net.raw() >= d.nets.len() || !d.nets.is_alive(s.net) {
            continue;
        }
        if let Some(rect) = seg_rect(&s) {
            out.push(Shape {
                net: s.net,
                layer: s.layer.raw(),
                rect,
                owner: owners
                    .get(&(s.net.raw(), s.layer.raw(), s.a, s.b, s.width))
                    .copied(),
                rail: s.shape == RouteShape::FollowPin,
            });
        }
    }
    out
}

/// The layers of a design via definition, or of a library via.
pub(crate) fn via_layers(d: &Design, libs: &LibSet, v: ViaRef) -> Option<(u32, u32)> {
    match v {
        ViaRef::Lib(i) => libs
            .vias()
            .get(i as usize)
            .map(|x| (x.bottom.raw(), x.top.raw())),
        ViaRef::Design(id) => (id.raw() < d.via_defs.len() && d.via_defs.is_alive(id)).then(|| {
            (
                d.via_defs.bottom.get(id.raw()).raw(),
                d.via_defs.top.get(id.raw()).raw(),
            )
        }),
    }
}

/// Plans the strategies named in `names` (all that are not built when empty). Nothing changes
/// the design.
///
/// # Errors
/// `FLP0009`, `FLP0010`, `FLP0023` without a plan, `FLP0025` for a strategy that cannot be
/// built, `FLP0036` without rows, `FLP0026` for rails the cells do not define, `FLP0027` for a
/// crossing without a via.
pub fn build(snap: &Snapshot, names: &[String]) -> Result<BuildPlan, Diagnostic> {
    build_with(snap, names, &Live::none())
}

/// [`build`] that opens the phases `plan` (the checks and the shapes of the design), then per
/// strategy `straps` (its wires) and `vias` (the crossings and their vias) on `live`.
///
/// # Errors
/// As [`build`].
#[allow(
    clippy::too_many_lines,
    clippy::many_single_char_names,
    reason = "the steps of one strategy; coordinates"
)]
pub fn build_with(snap: &Snapshot, names: &[String], live: &Live) -> Result<BuildPlan, Diagnostic> {
    build_replace(snap, names, false, live)
}

/// [`build_with`] that, with `replace`, builds the strategies named in `names` (all of the plan
/// when empty) again: a built one is removed first, in the same plan, and the new shapes are
/// made against the design without the removed ones. The removal is in [`BuildPlan::removed`].
///
/// # Errors
/// As [`build`]; with `replace` a strategy that is built is not an error.
#[allow(
    clippy::too_many_lines,
    clippy::many_single_char_names,
    reason = "the steps of one strategy; coordinates"
)]
pub fn build_replace(
    snap: &Snapshot,
    names: &[String],
    replace: bool,
    live: &Live,
) -> Result<BuildPlan, Diagnostic> {
    let plan_phase = live.phase("plan");
    let (d, libs, top) = super::context(snap)?;
    // The notes of the technology are about rules the checker does not check; the grid reads
    // those statements itself (`unqueried_spacing`).
    let (tech, _) = Tech::new(
        libs.layers(),
        libs.layer_rules(),
        libs.dbu_per_micron(),
        libs.manufacturing_grid(),
    );
    let mut data = super::data_of(d)
        .filter(|x| !x.strategies.is_empty())
        .cloned()
        .ok_or_else(|| {
            Diagnostic::new(
                codes::NO_PLAN,
                "the design has no power grid plan; run `floorplan.supply_nets` and `floorplan.pdn_plan` first",
            )
        })?;
    let mut removed: Option<RemovePlan> = None;
    let selected: Vec<usize> = if replace {
        let mut v = Vec::new();
        if names.is_empty() {
            v.extend(0..data.strategies.len());
        }
        for n in names {
            let i = data
                .strategy(n)
                .ok_or_else(|| strategy_error(format!("the plan has no strategy `{n}`")))?;
            if !v.contains(&i) {
                v.push(i);
            }
        }
        v.sort_unstable();
        let built: Vec<String> = v
            .iter()
            .filter(|&&i| data.built[i].is_some())
            .map(|&i| data.strategies[i].name.clone())
            .collect();
        if !built.is_empty() {
            let rp = remove(snap, &built, None)?;
            data = rp.data.clone();
            removed = Some(rp);
        }
        v
    } else if names.is_empty() {
        let v: Vec<usize> = (0..data.strategies.len())
            .filter(|&i| data.built[i].is_none())
            .collect();
        if v.is_empty() {
            return Err(strategy_error(
                "every strategy of the plan is built; remove one with `floorplan.pdn_remove` to build it again".into(),
            ));
        }
        v
    } else {
        let mut v = Vec::new();
        for n in names {
            let i = data
                .strategy(n)
                .ok_or_else(|| strategy_error(format!("the plan has no strategy `{n}`")))?;
            if data.built[i].is_some() {
                return Err(strategy_error(format!("strategy `{n}` is built already")));
            }
            if !v.contains(&i) {
                v.push(i);
            }
        }
        // Build in plan order.
        v.sort_unstable();
        v
    };
    let core = core(d, libs).ok_or_else(|| {
        Diagnostic::new(
            codes::NO_ROWS,
            "the design has no rows; run `floorplan.init` first",
        )
    })?;
    let base_blockers = layer_blockers(d, libs);
    let covers = super::geom::placement_covers(d);

    let skip_segs: HashSet<SegId> = removed
        .as_ref()
        .map(|r| r.segs.iter().copied().collect())
        .unwrap_or_default();
    let skip_vias: HashSet<ViaId> = removed
        .as_ref()
        .map(|r| r.vias.iter().copied().collect())
        .unwrap_or_default();
    let skip_defs: HashSet<ViaDefId> = removed
        .as_ref()
        .map(|r| r.defs.iter().copied().collect())
        .unwrap_or_default();
    let mut store = design_shapes(d, &data, &skip_segs);
    // The obstacles of other nets: the special shapes and the metal of the vias of the design
    // (not of what a rebuild removes), and later what the strategies built before add.
    let mut obst: Vec<Obst> = store
        .iter()
        .map(|sh| Obst {
            net: sh.net,
            layer: sh.layer,
            rect: sh.rect,
            via: false,
            pin: false,
        })
        .collect();
    for i in 0..d.vias.len() {
        if !*d.vias.alive.get(i) || skip_vias.contains(&ViaId::new(i)) {
            continue;
        }
        let v = d.vias.row(ViaId::new(i));
        let Some((b, t)) = via_layers(d, libs, v.via) else {
            continue;
        };
        let m = super::check::def_metal(d, libs, v.via, b, t);
        for (l, r) in [(b, m[0]), (t, m[1])] {
            if let Some(q) = turn_rect(r, v.orient, v.at)
                && q.width() > 0
                && q.height() > 0
            {
                obst.push(Obst {
                    net: v.net,
                    layer: l,
                    rect: q,
                    via: true,
                    pin: false,
                });
            }
        }
    }
    // The pins of the placed macros are obstacles of their net: a pin of a supply net has the net,
    // any other pin has none (`SIGNAL_PIN`), so a shape of any net that touches it is refused.
    let pins = macro_pins(d, libs);
    {
        let mut rule = PinSupplies::new(&data);
        for p in &pins {
            let net = rule
                .of(libs, p.cell)
                .get(p.pin)
                .copied()
                .flatten()
                .and_then(|k| top_net(d, top, &data.supplies[k].net))
                .unwrap_or(SIGNAL_PIN);
            obst.push(Obst {
                net,
                layer: p.layer,
                rect: p.rect,
                via: false,
                pin: true,
            });
        }
    }
    // The vias of the design by net, origin and layer pair, with the definition name when a
    // built strategy records the via: a later stack that needs it records it too, so it stays
    // until the last strategy that needs it is removed. A via no strategy records (read from a
    // file, say) is used but not recorded, so removing a strategy never deletes it.
    let recorded = recorded_vias(d, &data);
    let mut have_via: BTreeMap<(u32, Point, u32, u32), Option<String>> = BTreeMap::new();
    for i in 0..d.vias.len() {
        if !*d.vias.alive.get(i) || skip_vias.contains(&ViaId::new(i)) {
            continue;
        }
        let v = d.vias.row(sc_core::id::ViaId::new(i));
        if let Some((b, t)) = via_layers(d, libs, v.via) {
            let name = match v.via {
                ViaRef::Design(id) => Some(d.name(*d.via_defs.name.get(id.raw())).to_owned()),
                ViaRef::Lib(_) => None,
            }
            .filter(|n| recorded.contains(&(v.net.raw(), v.at, n.clone())));
            have_via.entry((v.net.raw(), v.at, b, t)).or_insert(name);
        }
    }
    let mut defs_by_name: HashMap<String, DefRef> = HashMap::new();
    for i in 0..d.via_defs.len() {
        if *d.via_defs.alive.get(i) && !skip_defs.contains(&ViaDefId::new(i)) {
            defs_by_name.insert(
                d.name(*d.via_defs.name.get(i)).to_owned(),
                DefRef::Existing(ViaDefId::new(i)),
            );
        }
    }
    let mut plan = BuildPlan {
        new_defs: Vec::new(),
        segs: Vec::new(),
        vias: Vec::new(),
        data: PdnData::default(),
        counts: Vec::new(),
        notes: Vec::new(),
        removed: None,
    };
    if let Some(n) = removed.as_mut().and_then(|r| r.note.take()) {
        plan.notes.push(n);
    }
    let mut blocked_count = 0u64;
    let mut pin_count = 0u64;
    let mut skipped_count = 0u64;
    let mut skipped: Option<String> = None;
    let mut misfit_count = 0u64;
    let mut misfit: Option<String> = None;

    drop(plan_phase);
    for si in selected {
        let straps_phase = live.phase("straps");
        let s = data.strategies[si].clone();
        let Some(pattern) = data.pattern_of(&s).cloned() else {
            return Err(strategy_error(format!(
                "strategy `{}` names an unknown pattern",
                s.name
            )));
        };
        let mut nets = Vec::new();
        for n in &s.nets {
            nets.push(top_net(d, top, n).ok_or_else(|| {
                Diagnostic::new(
                    codes::SUPPLY_NET_MISSING,
                    format!("supply net `{n}` is not a net of the top module; run `floorplan.supply_nets`"),
                )
            })?);
        }
        let region = s.region.unwrap_or(core);
        // Straps run over the rails of their nets that cross the region edge (the rails on the
        // core edge are half outside), so those rails get a full overlap.
        let extent = store
            .iter()
            .filter(|sh| sh.rail && nets.contains(&sh.net) && overlap(&sh.rect, &region).is_some())
            .fold(region, |a, sh| a.union(&sh.rect));
        let layers = PdnData::layers_of(&pattern.kind);
        // Per net, the ends of its straps: the rails across the region edge, and the bands of the
        // core ring of the net, which the straps run to.
        let extents: Vec<Rect> = nets
            .iter()
            .map(|&n| {
                store
                    .iter()
                    .filter(|sh| sh.net == n && sh.owner.is_some_and(|o| data.is_ring(o as usize)))
                    .fold(extent, |a, sh| a.union(&sh.rect))
            })
            .collect();
        for &l in &layers {
            if libs.layers().get(l as usize).map(|x| x.kind) != Some(LayerKind::Routing) {
                return Err(via_error(format!(
                    "strategy `{}`: the layer index {l} of its pattern is not a routing layer of the library",
                    s.name
                )));
            }
        }
        let blockers: Vec<Vec<Rect>> = (0..libs.layers().len())
            .map(|l| {
                base_blockers
                    .get(l)
                    .into_iter()
                    .flatten()
                    .chain(&s.blockages)
                    .copied()
                    .collect()
            })
            .collect();
        let empty: Vec<Rect> = Vec::new();
        let blockers_of = |l: usize| blockers.get(l).unwrap_or(&empty);
        // Where a shape is cut: the blockages and macro obstructions of the design and the pins
        // of the macros, each grown by the spacing of its layer for the widths of the wire and of the
        // shape, so that a shape stops a spacing away from a macro; the blockages of the strategy as they are.
        let cut_blockers: Vec<Vec<Rect>> = (0..libs.layers().len())
            .map(|l| {
                let layer = u32::try_from(l).unwrap_or(u32::MAX);
                let w = pattern_width(&pattern.kind, layer);
                // The spacing of the width of the wire and of the blocker.
                let grown = |r: Rect| {
                    let other = Dbu::try_from(r.width().min(r.height())).unwrap_or(Dbu::MAX);
                    grow(r, spacing_for(&tech, libs, l, w, other))
                };
                base_blockers
                    .get(l)
                    .into_iter()
                    .flatten()
                    .copied()
                    .chain(pins.iter().filter(|p| p.layer == layer).map(|p| p.rect))
                    .map(grown)
                    .chain(s.blockages.iter().copied())
                    .collect()
            })
            .collect();
        let cuts_of = |l: usize| cut_blockers.get(l).unwrap_or(&empty);
        // The obstacles by layer: a new shape must not touch one of another net on its layer, and
        // a stack must not have metal on one on a layer it passes.
        let mut by_layer: BTreeMap<u32, Vec<(Rect, usize)>> = BTreeMap::new();
        for (k, o) in obst.iter().enumerate() {
            by_layer.entry(o.layer).or_default().push((o.rect, k));
        }
        let all_ix: BTreeMap<u32, Index> = by_layer
            .into_iter()
            .map(|(k, v)| (k, Index::new(v)))
            .collect();
        let net_name = |n: NetId| {
            if n == SIGNAL_PIN {
                "a pin that is no supply".to_owned()
            } else {
                d.net_name(n).into_owned()
            }
        };
        // The first obstacle of another net than `net` that touches `r` on `l`.
        let hit = |l: u32, r: &Rect, net: NetId| -> Option<Obst> {
            all_ix
                .get(&l)?
                .query(r, touch)
                .into_iter()
                .filter(|&k| obst[k].net != net)
                .min()
                .map(|k| obst[k])
        };
        let mut made = match pattern.kind {
            PatternKind::Rails { layer, pin_layer } => rails(
                d,
                libs,
                &data,
                &s,
                layer,
                pin_layer.unwrap_or(layer),
                region,
                &nets,
                cuts_of(layer as usize),
                &covers,
            )?,
            PatternKind::Straps {
                layer,
                axis,
                width,
                spacing,
                pitch,
                offset,
            } => straps(
                &s,
                layer,
                axis,
                width,
                spacing,
                pitch,
                offset,
                region,
                &extents,
                &nets,
                cuts_of(layer as usize),
            )?,
            PatternKind::Ring {
                layer_h,
                layer_v,
                width_h,
                width_v,
                spacing,
                offset,
            } => ring_paths(
                d,
                libs,
                &s,
                RingNumbers {
                    layer_v,
                    layer_h,
                    width_v,
                    width_h,
                    spacing,
                    offset,
                },
                region,
                &nets,
                (cuts_of(layer_v as usize), cuts_of(layer_h as usize)),
            )?,
            PatternKind::MacroPins => {
                let mut rule = PinSupplies::new(&data);
                let mut out = Vec::new();
                for p in &pins {
                    let Some(k) = rule.of(libs, p.cell).get(p.pin).copied().flatten() else {
                        continue;
                    };
                    let Some(i) = s.nets.iter().position(|n| *n == data.supplies[k].net) else {
                        continue;
                    };
                    if overlap(&p.rect, &region).is_none() {
                        continue;
                    }
                    out.push((i, rect_seg(nets[i], p.layer, p.rect, RouteShape::Stripe)));
                }
                out
            }
            PatternKind::PadStraps { layer, width } => {
                let rings: Vec<(NetId, u32, Rect)> = store
                    .iter()
                    .filter(|sh| {
                        nets.contains(&sh.net) && sh.owner.is_some_and(|o| data.is_ring(o as usize))
                    })
                    .map(|sh| (sh.net, sh.layer, sh.rect))
                    .collect();
                // A strap is free where it and the stack of vias to the band touch nothing of
                // another net on any layer.
                let free = |net: NetId, strap: &Rect, band_layer: u32, band: &Rect| -> bool {
                    if hit(layer, strap, net).is_some() {
                        return false;
                    }
                    if layer == band_layer {
                        return true;
                    }
                    let Some(r) = overlap(strap, band) else {
                        return true;
                    };
                    let at = Point {
                        x: r.lo.x + Dbu::try_from(r.width() / 2).unwrap_or(0),
                        y: r.lo.y + Dbu::try_from(r.height() / 2).unwrap_or(0),
                    };
                    let widths = crossing_widths(strap, band, layer, band_layer, false);
                    let Ok(stack) = plan_stack(
                        libs,
                        &data,
                        &s,
                        "",
                        [(layer, *strap), (band_layer, *band)],
                        r,
                        at,
                        widths,
                    ) else {
                        return true;
                    };
                    if stack.failed.is_some()
                        || stack.misfit.is_some()
                        || ((layer.min(band_layer))..=layer.max(band_layer))
                            .any(|l| blocked(&r, blockers_of(l as usize)))
                    {
                        return true;
                    }
                    stack_metal(&stack.vias, at)
                        .into_iter()
                        .all(|(l, m)| hit(l, &m, net).is_none())
                };
                let (paths, pad_notes) = pad_paths(
                    d,
                    libs,
                    &s,
                    layer,
                    width,
                    region,
                    &nets,
                    &Meets {
                        blockers: cuts_of(layer as usize),
                        rings: &rings,
                        free: &free,
                    },
                )?;
                plan.notes.extend(pad_notes);
                paths
            }
        };
        let strap_axis = match pattern.kind {
            PatternKind::Straps { axis, .. } => Some(Some(axis)),
            PatternKind::MacroPins => Some(None),
            _ => None,
        };
        if let Some(strap_axis) = strap_axis {
            // A strap that ends inside a shape of its net that crosses it, a rail or a strap of
            // the other direction (built already, or of a strategy still to come), overlaps it
            // too little for a via: its end moves out of the shape, to the edge of it.
            let mut crossing: Vec<(NetId, Rect)> = store
                .iter()
                .filter(|sh| sh.rail && nets.contains(&sh.net))
                .map(|sh| (sh.net, sh.rect))
                .collect();
            for (sj, other) in data.strategies.iter().enumerate() {
                let Some(PatternKind::Straps {
                    axis: oaxis,
                    width,
                    spacing,
                    pitch,
                    offset,
                    ..
                }) = data.pattern_of(other).map(|p| p.kind.clone())
                else {
                    continue;
                };
                if sj == si || strap_axis == Some(oaxis) {
                    continue;
                }
                let onets: Vec<NetId> = other
                    .nets
                    .iter()
                    .filter_map(|n| top_net(d, top, n))
                    .collect();
                let lines = strap_lines(
                    &onets,
                    (oaxis, width, spacing, pitch, offset),
                    other.region.unwrap_or(core),
                );
                crossing.extend(lines.into_iter().filter(|(n, _)| nets.contains(n)));
            }
            made = if let Some(axis) = strap_axis {
                fit_strap_ends(made, &crossing, axis)
            } else {
                // The shapes of the pins of macros: the tall ones as vertical straps, the others
                // as horizontal ones.
                let (tall, wide): (Vec<_>, Vec<_>) = made
                    .into_iter()
                    .partition(|(_, g)| seg_rect(g).is_some_and(|r| r.width() < r.height()));
                let mut v = fit_strap_ends(tall, &crossing, Axis::Vertical);
                v.extend(fit_strap_ends(wide, &crossing, Axis::Horizontal));
                v
            };
        }
        if made.is_empty() {
            return Err(strategy_error(format!(
                "strategy `{}` makes no shape in its region",
                s.name
            )));
        }
        // The new shapes touch no obstacle of another net on their layer, and the shapes of
        // this strategy of different nets touch one another nowhere.
        let rects: Vec<(usize, NetId, Rect, u32)> = made
            .iter()
            .filter_map(|(i, seg)| seg_rect(seg).map(|r| (*i, seg.net, r, seg.layer.raw())))
            .collect();
        let hits: Vec<Option<(usize, u32, Obst)>> = rects
            .par_iter()
            .map(|&(i, net, r, l)| hit(l, &r, net).map(|o| (i, l, o)))
            .collect();
        if let Some((i, layer, o)) = hits.into_iter().flatten().next() {
            return Err(Diagnostic::new(
                codes::SHAPE_ON_OTHER_NET,
                format!(
                    "strategy `{}`: a shape of net `{}` on `{}` touches {} of net `{}` at ({}, {}) to ({}, {})",
                    s.name,
                    s.nets[i],
                    layer_name(libs, layer),
                    o.what(),
                    net_name(o.net),
                    o.rect.lo.x,
                    o.rect.lo.y,
                    o.rect.hi.x,
                    o.rect.hi.y
                ),
            ));
        }
        let own = Index::new(rects.iter().enumerate().map(|(k, x)| (x.2, k)));
        for (k, &(i, net, r, layer)) in rects.iter().enumerate() {
            let other = own
                .query(&r, touch)
                .into_iter()
                .filter(|&j| j > k && rects[j].1 != net && rects[j].3 == layer)
                .min();
            if let Some(j) = other {
                return Err(Diagnostic::new(
                    codes::SHAPE_ON_OTHER_NET,
                    format!(
                        "strategy `{}`: a shape of net `{}` on `{}` at ({}, {}) touches a shape of net `{}` of the same strategy; give the nets a gap",
                        s.name,
                        s.nets[i],
                        layer_name(libs, layer),
                        r.lo.x,
                        r.lo.y,
                        net_name(rects[j].1)
                    ),
                ));
            }
        }
        drop(straps_phase);
        let vias_phase = live.phase("vias");
        let vias_before = plan.vias.len();
        let use_ = match pattern.kind {
            PatternKind::Rails { .. } => RouteShape::FollowPin,
            PatternKind::Straps { .. } | PatternKind::MacroPins => RouteShape::Stripe,
            PatternKind::Ring { .. } => RouteShape::Ring,
            PatternKind::PadStraps { .. } => RouteShape::IoWire,
        };
        let mut built = Built::default();
        let mut def_index: HashMap<String, u32> = HashMap::new();
        // The vias this strategy recorded, so a via is recorded once per strategy.
        let mut mine: BTreeSet<(u32, Point, u32, u32)> = BTreeSet::new();

        // The shapes of the strategy's nets on other layers, by net and layer.
        // The shapes of this strategy on its other layers are among them (the corners of a ring
        // meet the sides of the other direction); a pair of them is found once, by the later.
        let own_shapes: Vec<Shape> = made
            .iter()
            .filter_map(|(_, seg)| {
                seg_rect(seg).map(|rect| Shape {
                    net: seg.net,
                    layer: seg.layer.raw(),
                    rect,
                    owner: Some(u32::try_from(si).unwrap_or(u32::MAX)),
                    rail: false,
                })
            })
            .collect();
        let shape_at = |k: usize| -> Shape {
            if k < store.len() {
                store[k]
            } else {
                own_shapes[k - store.len()]
            }
        };
        let mut by: BTreeMap<(u32, u32), Vec<(Rect, usize)>> = BTreeMap::new();
        for (k, sh) in store.iter().chain(own_shapes.iter()).enumerate() {
            if nets.contains(&sh.net) {
                by.entry((sh.net.raw(), sh.layer))
                    .or_default()
                    .push((sh.rect, k));
            }
        }
        let index: BTreeMap<(u32, u32), Index> =
            by.into_iter().map(|(k, v)| (k, Index::new(v))).collect();

        // What each new shape meets, one shape per task; made in shape order below.
        let own_of: Vec<Option<usize>> = {
            let mut n = 0;
            made.iter()
                .map(|(_, seg)| {
                    seg_rect(seg).map(|_| {
                        n += 1;
                        n - 1
                    })
                })
                .collect()
        };
        let found: Vec<Vec<Met<'_>>> = made
            .par_iter()
            .enumerate()
            .map(|(mi, (net_ix, seg))| -> Result<Vec<Met<'_>>, Diagnostic> {
                let Some(rect) = seg_rect(seg) else {
                    return Ok(Vec::new());
                };
                let layer = seg.layer.raw();
                let mine_ix = own_of[mi].unwrap_or(0);
                let wide = rect.width() >= rect.height();
                let mut out = Vec::new();
                for (&(_, other_layer), ix) in
                    index.range((seg.net.raw(), 0)..=(seg.net.raw(), u32::MAX))
                {
                    let (lo, hi) = (layer.min(other_layer), layer.max(other_layer));
                    if !data.connected(lo, hi) {
                        continue;
                    }
                    if other_layer == layer {
                        continue;
                    }
                    for k in ix.query(&rect, |a, b| overlap(a, b).is_some()) {
                        // Of two shapes of this strategy the later one makes the vias.
                        if k >= store.len() && k - store.len() >= mine_ix {
                            continue;
                        }
                        let other = shape_at(k);
                        let parallel = (other.rect.width() >= other.rect.height()) == wide;
                        // Parallel shapes connect only where the plan lists their layers.
                        if parallel && data.connects.is_empty() {
                            continue;
                        }
                        let Some(r) = overlap(&rect, &other.rect) else {
                            continue;
                        };
                        if (lo..=hi).any(|l| blocked(&r, blockers_of(l as usize))) {
                            out.push(Met::Blocked);
                            continue;
                        }
                        let at = Point {
                            x: r.lo.x + Dbu::try_from(r.width() / 2).unwrap_or(0),
                            y: r.lo.y + Dbu::try_from(r.height() / 2).unwrap_or(0),
                        };
                        let widths = crossing_widths(&rect, &other.rect, layer, other_layer, parallel);
                        let stack = plan_stack(
                            libs,
                            &data,
                            &s,
                            &s.nets[*net_ix],
                            [(layer, rect), (other_layer, other.rect)],
                            r,
                            at,
                            widths,
                        )?;
                        // The metal of the stack on every layer it uses touches nothing of
                        // another net.
                        if stack.failed.is_none()
                            && stack.misfit.is_none()
                            && stack_metal(&stack.vias, at)
                                .into_iter()
                                .any(|(l, m)| hit(l, &m, seg.net).is_some_and(|o| o.pin))
                        {
                            out.push(Met::OnPin {
                                at,
                                bottom: lo,
                                top: hi,
                            });
                            continue;
                        }
                        if stack.failed.is_none() && stack.misfit.is_none() {
                            for (l, m) in stack_metal(&stack.vias, at) {
                                if let Some(o) = hit(l, &m, seg.net) {
                                    return Err(Diagnostic::new(
                                        codes::STACK_ON_OTHER_NET,
                                        format!(
                                            "strategy `{}`: the via stack of net `{}` at ({}, {}) has metal on `{}` that touches {} of net `{}` at ({}, {}) to ({}, {})",
                                            s.name,
                                            s.nets[*net_ix],
                                            at.x,
                                            at.y,
                                            layer_name(libs, l),
                                            o.what(),
                                            net_name(o.net),
                                            o.rect.lo.x,
                                            o.rect.lo.y,
                                            o.rect.hi.x,
                                            o.rect.hi.y
                                        ),
                                    ));
                                }
                            }
                        }
                        let (vias, failed, misfit) = (stack.vias, stack.failed, stack.misfit);
                        out.push(match (failed, misfit) {
                            (Some(m), _) => Met::Skipped(m),
                            (None, Some(m)) => Met::ArrayMisfit(m),
                            (None, None) => Met::Stack {
                                at,
                                other: other.owner.filter(|&o| o as usize != si),
                                vias,
                            },
                        });
                    }
                }
                Ok(out)
            })
            .collect::<Vec<Result<_, Diagnostic>>>()
            .into_iter()
            // The first error in shape order, at any thread count.
            .collect::<Result<_, Diagnostic>>()?;

        for ((net_ix, seg), mets) in made.iter().zip(found) {
            for met in mets {
                let (at, other, vias) = match met {
                    Met::Blocked => {
                        blocked_count += 1;
                        continue;
                    }
                    Met::OnPin { at, bottom, top } => {
                        pin_count += 1;
                        built.left_out.push(LeftOut {
                            net: u32::try_from(*net_ix).unwrap_or(u32::MAX),
                            at,
                            bottom,
                            top,
                        });
                        continue;
                    }
                    Met::Skipped(m) => {
                        skipped_count += 1;
                        skipped.get_or_insert(m);
                        continue;
                    }
                    Met::ArrayMisfit(m) => {
                        misfit_count += 1;
                        misfit.get_or_insert(m);
                        continue;
                    }
                    Met::Stack { at, other, vias } => (at, other, vias),
                };
                for (cur, nxt, via) in vias {
                    let vk = (seg.net.raw(), at, cur, nxt);
                    if !mine.insert(vk) {
                        continue;
                    }
                    let mut record = |name: String, built: &mut Built| {
                        let fresh = u32::try_from(built.via_defs.len()).unwrap_or(u32::MAX);
                        let di = *def_index.entry(name.clone()).or_insert_with(|| {
                            built.via_defs.push(name);
                            fresh
                        });
                        built.vias.push(ViaRec {
                            net: u32::try_from(*net_ix).unwrap_or(u32::MAX),
                            at,
                            def: di,
                            other,
                        });
                    };
                    match have_via.get(&vk) {
                        // Made by a strategy: shared, recorded here too.
                        Some(Some(name)) => record(name.clone(), &mut built),
                        // Not made by a strategy: used, not recorded.
                        Some(None) => {}
                        None => {
                            let want = match via {
                                StackVia::Rule(params, bottom, cut, top) => NewViaDef {
                                    name: def_name(&params),
                                    bottom,
                                    cut,
                                    top,
                                    params: Some(params),
                                    rects: Vec::new(),
                                },
                                StackVia::Array(a) => NewViaDef {
                                    name: a.name.clone(),
                                    bottom: LayerId::new(a.bottom),
                                    cut: LayerId::new(a.cut),
                                    top: LayerId::new(a.top),
                                    params: None,
                                    rects: a.rects().unwrap_or_default(),
                                },
                            };
                            let def = resolve_def(d, &mut defs_by_name, &mut plan.new_defs, want);
                            let name = match def {
                                DefRef::Existing(id) => {
                                    d.name(*d.via_defs.name.get(id.raw())).to_owned()
                                }
                                DefRef::New(i) => plan.new_defs[i].name.clone(),
                            };
                            plan.vias.push(NewVia {
                                net: seg.net,
                                def,
                                at,
                                shape: use_,
                            });
                            have_via.insert(vk, Some(name.clone()));
                            record(name, &mut built);
                        }
                    }
                }
            }
        }
        drop(vias_phase);
        for (net_ix, seg) in &made {
            if let Some(rect) = seg_rect(seg) {
                store.push(Shape {
                    net: seg.net,
                    layer: seg.layer.raw(),
                    rect,
                    owner: Some(u32::try_from(si).unwrap_or(u32::MAX)),
                    rail: use_ == RouteShape::FollowPin,
                });
            }
            built.segs.push(SegRec {
                net: u32::try_from(*net_ix).unwrap_or(u32::MAX),
                layer: seg.layer.raw(),
                a: seg.a,
                b: seg.b,
                width: seg.width,
            });
            plan.segs.push(*seg);
        }
        // What this strategy built is an obstacle for the strategies after it.
        for (_, seg) in &made {
            if let Some(rect) = seg_rect(seg) {
                obst.push(Obst {
                    net: seg.net,
                    layer: seg.layer.raw(),
                    rect,
                    via: false,
                    pin: false,
                });
            }
        }
        for v in &plan.vias[vias_before..] {
            for (l, rect) in new_via_metal(d, libs, &plan.new_defs, v) {
                obst.push(Obst {
                    net: v.net,
                    layer: l,
                    rect,
                    via: true,
                    pin: false,
                });
            }
        }
        plan.counts.push((
            s.name.clone(),
            u32::try_from(built.segs.len()).unwrap_or(u32::MAX),
            u32::try_from(built.vias.len()).unwrap_or(u32::MAX),
        ));
        data.built[si] = Some(built);
    }
    if pin_count > 0 {
        plan.notes.push(Diagnostic::new(
            codes::PIN_STACKS,
            format!("{pin_count} crossings get no stack of vias because its metal would touch a pin of a macro of another net"),
        ));
    }
    if blocked_count > 0 {
        plan.notes.push(Diagnostic::new(
            codes::BLOCKED,
            format!("{blocked_count} crossings have a blockage or a macro shape on a layer of their via stack and get no via"),
        ));
    }
    if let Some(first) = skipped {
        plan.notes.push(Diagnostic::new(
            codes::VIA_SKIPPED,
            format!("{skipped_count} crossings overlap too little for a via and get none, the first: {first}"),
        ));
    }
    if let Some(first) = misfit {
        plan.notes.push(Diagnostic::new(
            codes::VIA_ARRAY_MISFIT,
            format!("{misfit_count} crossings get no via because a via array of the plan does not fit, the first: {first}"),
        ));
    }
    plan.data = data;
    plan.removed = removed;
    Ok(plan)
}

/// The definition for `want`: an equal one of the design or of this run, else a new one, named
/// as wanted with `_<k>` added when the name is taken by another via.
fn resolve_def(
    d: &Design,
    by_name: &mut HashMap<String, DefRef>,
    new_defs: &mut Vec<NewViaDef>,
    want: NewViaDef,
) -> DefRef {
    let base = want.name.clone();
    let mut k = 0u32;
    loop {
        let name = if k == 0 {
            base.clone()
        } else {
            format!("{base}_{k}")
        };
        match by_name.get(&name) {
            None => {
                let r = DefRef::New(new_defs.len());
                by_name.insert(name.clone(), r);
                new_defs.push(NewViaDef { name, ..want });
                return r;
            }
            Some(&DefRef::New(i)) => {
                let n = &new_defs[i];
                if n.params == want.params
                    && n.rects == want.rects
                    && (n.bottom, n.cut, n.top) == (want.bottom, want.cut, want.top)
                {
                    return DefRef::New(i);
                }
            }
            Some(&DefRef::Existing(id)) => {
                let row = d.via_defs.row(id);
                let same_params = match (row.params, &want.params) {
                    (Some(p), Some(q)) => {
                        d.name(p.rule) == q.rule
                            && p.cut_size == q.cut_size
                            && p.cut_spacing == q.cut_spacing
                            && p.enc_bottom == q.enc_bottom
                            && p.enc_top == q.enc_top
                            && p.rows == q.rows
                            && p.cols == q.cols
                            && p.origin == q.origin
                            && p.offset_bottom == q.offset_bottom
                            && p.offset_top == q.offset_top
                            && p.pattern.is_none()
                    }
                    (None, None) => row.rects.iter().copied().eq(want
                        .rects
                        .iter()
                        .map(|&(l, r)| sc_db::library::Shape::unmasked(l, r))),
                    _ => false,
                };
                if same_params
                    && (row.bottom, row.cut, row.top) == (want.bottom, want.cut, want.top)
                {
                    return DefRef::Existing(id);
                }
            }
        }
        k += 1;
    }
}
