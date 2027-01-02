//! Loads the routing of a DEF model: `VIAS` into the via definition table, regular and special
//! wiring into the segment and via tables, and `GCELLGRID` into the gcell grid table.
//!
//! The checks and the geometry run before the first database call. Rows are created net by
//! net in net ID order, the special wiring of a net before its regular wiring, each in file
//! order, so that reading the written file gives the same rows.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use craft_core::geom::{Orient, Point, Rect};
use craft_core::id::{LayerId, NetId, ViaDefId};
use craft_core::mask::{Mask, ViaMask};
use craft_db::library::{LayerKind, Shape, ViaParams};
use craft_db::{
    DbError, Design, RouteKind, RouteShape, RouteStatus, Seg, SegForm, TrackDir, Txn, Via, ViaRef,
};

use crate::Span;
use crate::codes::{
    DEF0134, DEF0135, DEF0136, DEF0137, DEF0138, DEF0139, DEF0140, DEF0141, DEF0142, DEF0151,
    DEF0152, DEF0153,
};
use crate::def::fit;
use crate::def::load::{Bail, Loader, NetKey, Plan, Step, key};
use crate::def::model::{
    Def, DefOrient, DefTrackDir, Name, NameBit, Pt, Wire, WireItem, WireStatus,
};
use craft_format::Spanned;
use sc_def::codes::DEF0013;
use sc_def::{WireIter, Wires};

/// The vias the wiring of a file may make in all, arrays expanded, per byte of the file.
const VIAS_PER_BYTE: u64 = 16;

/// The vias the wiring of a file may make in all, whatever its size.
const MIN_VIA_BUDGET: u64 = 1 << 16;

/// The planned rows of a net that go in at once: a net with more is added a part at a time,
/// so a plan never holds the rows of all the wiring of a supply.
///
/// The tests add a few at a time, so they add the wiring of most nets in parts.
const ROWS_AT_ONCE: usize = if cfg!(test) { 2 } else { 1 << 16 };

/// The bytes of wiring planned on threads at once, about: a piece of a large net is about a
/// megabyte ([`Wires::pieces`]).
const AHEAD_BYTES: usize = if cfg!(test) { 200 } else { 16 << 20 };

/// The pieces of wiring planned on threads at once, at most.
const AHEAD_PIECES: usize = if cfg!(test) { 5 } else { 1 << 14 };

/// The threads that plan the wiring.
const AHEAD_THREADS: usize = if cfg!(test) { 3 } else { 16 };

#[cfg(test)]
thread_local! {
    /// The tests set it to plan the wiring of each entry in one piece.
    static WHOLE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// The pieces of wiring planned.
    static PIECES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The pieces of `wires`, which a thread each can plan.
fn pieces_of<'w>(wires: &'w Wires, names: &'w [Name]) -> Vec<WireIter<'w>> {
    #[cfg(test)]
    if WHOLE.with(std::cell::Cell::get) {
        return vec![wires.iter(names)];
    }
    wires.pieces(names)
}

/// The rows of a piece of the wiring of an entry, planned on a thread: the segments and the
/// vias, the number of each of every wire, and the vias they make, arrays expanded.
#[derive(Default)]
struct Piece {
    segs: Vec<(Seg, Span)>,
    vias: Vec<PlanRow>,
    wires: Vec<(usize, usize)>,
    via_count: u64,
}

/// The pieces planned ahead of the reader, in the order of the entries and of their pieces,
/// each `None` when a check of its wiring fails; and the entry of `order` and the piece of it
/// to plan next.
#[derive(Default)]
struct Ahead {
    planned: std::collections::VecDeque<Option<Piece>>,
    next: (usize, usize),
}

/// The via definition a via names, before the design definitions have IDs.
#[derive(Clone, Copy, Debug)]
enum PlanVia {
    /// A via of the library set.
    Lib(u32),
    /// The `n`th via of `VIAS`.
    Def(usize),
}

/// A design via definition to add.
struct PlanDef {
    name: String,
    layers: [LayerId; 3],
    rects: Vec<Shape>,
    params: Option<ViaParams>,
}

/// One via or via array of the wiring.
struct PlanRow {
    /// The definition; the net and the definition of `row` are set when the rows are added.
    via: PlanVia,
    /// The via at the start of the array.
    row: Via,
    /// `DO numX BY numY STEP stepX stepY`; one via is 1 by 1. Every via of it fits 32 bits.
    array: (u32, u32, i32, i32),
    span: Span,
}

/// The routing of the file in library units, checked.
#[derive(Default)]
pub(super) struct RoutePlan {
    defs: Vec<PlanDef>,
    /// Segments; the net of the `Seg` is set when the rows are added.
    segs: Vec<(Seg, Span)>,
    vias: Vec<PlanRow>,
    /// The vias of `vias`, arrays expanded.
    via_count: u64,
    gcells: Vec<(TrackDir, i32, u32, i32, Span)>,
}

/// A net entry of a file with wiring: the name, the wiring, true for a special net, the
/// non-default rule, and in build mode the net of the plan of a regular net.
type Entry<'w> = (
    &'w Spanned<NameBit>,
    &'w Wires,
    bool,
    Option<&'w Spanned<String>>,
    Option<usize>,
);

/// The via definitions and the gcell grid of a file, checked, and the rows of the net entry
/// that is being added.
pub(super) struct RouteDefs {
    plan: RoutePlan,
    vias: HashMap<String, ViaInfo>,
}

/// A via definition by name, with its layers.
#[derive(Clone, Copy)]
struct ViaInfo {
    via: PlanVia,
    bottom: LayerId,
    cut: LayerId,
    top: LayerId,
}

fn status(s: WireStatus) -> RouteStatus {
    match s {
        WireStatus::Routed => RouteStatus::Routed,
        WireStatus::Fixed => RouteStatus::Fixed,
        WireStatus::Cover => RouteStatus::Cover,
        WireStatus::NoShield => RouteStatus::NoShield,
    }
}

fn orient(o: Option<DefOrient>) -> Orient {
    match o.unwrap_or(DefOrient::N) {
        DefOrient::N => Orient::N,
        DefOrient::S => Orient::S,
        DefOrient::E => Orient::E,
        DefOrient::W => Orient::W,
        DefOrient::Fn => Orient::FN,
        DefOrient::Fs => Orient::FS,
        DefOrient::Fe => Orient::FE,
        DefOrient::Fw => Orient::FW,
    }
}

fn shape(s: Option<&str>) -> RouteShape {
    s.and_then(RouteShape::from_keyword)
        .unwrap_or(RouteShape::None)
}

/// True when two vias have the same rectangles, in any order. The masks may differ: those of
/// the metal shapes of a definition have no effect, and a reader may give masks to shapes that
/// have none (LEF/DEF 6.0, Vias).
pub(super) fn same_shapes(a: &[Shape], b: &[Shape]) -> bool {
    let sorted = |s: &[Shape]| {
        let mut v: Vec<(LayerId, Rect)> = s.iter().map(|s| (s.layer, s.rect)).collect();
        v.sort_unstable();
        v
    };
    sorted(a) == sorted(b)
}

/// The point of via `(ix, iy)` of an array from `at` with `step`, or `None` outside 32 bits.
fn array_at(at: Point, step: (i32, i32), (ix, iy): (u32, u32)) -> Option<Point> {
    let on =
        |p: i32, n: u32, s: i32| i32::try_from(i64::from(p) + i64::from(n) * i64::from(s)).ok();
    Some(Point {
        x: on(at.x, ix, step.0)?,
        y: on(at.y, iy, step.1)?,
    })
}

/// The walk state of one path.
struct Walk {
    layer: LayerId,
    /// The last point in library units and its extension.
    last: Option<(Point, Option<i32>)>,
    width_next: Option<i32>,
    /// `MASK maskNum` for the next wire.
    mask_next: Mask,
}

/// The wiring of the nets of a file, moved out of it, by net in the order of the file. The rows
/// of a net are planned from it just before they are added.
pub(super) struct Wiring {
    special: Vec<Wires>,
    /// The regular nets that have wiring.
    pub(super) regular: Vec<Routed>,
}

/// A regular net of the file with wiring.
pub(super) struct Routed {
    pub(super) name: Spanned<NameBit>,
    pub(super) ndr: Option<Spanned<String>>,
    pub(super) wires: Wires,
    /// Build mode: the net of the plan.
    pub(super) net: Option<usize>,
}

impl Wiring {
    /// Moves the wiring of every net out of `def`, which keeps the rest.
    pub(super) fn take(def: &mut Def) -> Wiring {
        Wiring {
            special: def
                .special_wiring
                .iter_mut()
                .map(|n| std::mem::take(&mut n.wiring))
                .collect(),
            regular: def
                .nets
                .iter_mut()
                .flatten()
                .filter(|n| !n.wiring.is_empty())
                .map(|n| Routed {
                    name: n.name.clone(),
                    ndr: n.ndr.clone(),
                    wires: std::mem::take(&mut n.wiring),
                    net: None,
                })
                .collect(),
        }
    }
}

impl<'a> Loader<'a> {
    /// The live nets of the top module of `d` by name and bit.
    pub(super) fn net_ids(d: &Design) -> HashMap<NetKey, NetId> {
        let Some(top) = d.top else {
            return HashMap::new();
        };
        let t = &d.nets;
        (0..t.len())
            .filter(|&i| *t.alive.get(i) && *t.parent.get(i) == top)
            .map(|i| {
                let id = NetId::new(i);
                ((d.net_name(i).into_owned(), t.bit_of(id)), id)
            })
            .collect()
    }

    fn route_layer(&mut self, name: &str, span: Span) -> Step<LayerId> {
        match self.libs.layer(name) {
            Some(l) => Ok(l),
            None => self.fail(
                DEF0134,
                span,
                format!("layer `{name}` of the wiring is not in the library set"),
            ),
        }
    }

    /// Scales a value of the wiring; an overflow is `DEF0140`.
    fn route_scale(&mut self, v: i32, span: Span) -> Step<i32> {
        match v.checked_mul(self.factor) {
            Some(x) => Ok(x),
            None => self.fail(
                DEF0140,
                span,
                format!("value {v} does not fit 32 bits in library units"),
            ),
        }
    }

    fn route_pt(&mut self, p: Pt, span: Span) -> Step<Point> {
        Ok(Point {
            x: self.route_scale(p.x, span)?,
            y: self.route_scale(p.y, span)?,
        })
    }

    /// The mask `mask` of a shape on `layer`; `DEF0152` above the mask count of the layer.
    fn route_mask(&mut self, layer: LayerId, mask: Mask, what: &str, span: Span) -> Step<Mask> {
        let l = &self.libs.layers()[layer.index()];
        match mask {
            Some(m) if u32::from(m.get()) > l.mask_count() => {
                let msg = format!(
                    "{what}mask {m} on layer `{}`, which has {} mask(s)",
                    l.name,
                    l.mask_count()
                );
                self.fail(DEF0152, span, msg)
            }
            _ => Ok(mask),
        }
    }

    /// The masks `mask` of the via `name`, each checked against its layer.
    fn route_via_mask(
        &mut self,
        info: ViaInfo,
        mask: ViaMask,
        name: &Spanned<Name>,
    ) -> Step<ViaMask> {
        let masks = [
            (info.top, mask.top()),
            (info.cut, mask.cut()),
            (info.bottom, mask.bottom()),
        ];
        let layers = self.libs.layers();
        let over = |(l, m): &(LayerId, Mask)| {
            m.is_some_and(|m| u32::from(m.get()) > layers[l.index()].mask_count())
        };
        // A via of the wiring of a large net is one of millions: the message is made only
        // for a mask that is wrong.
        if masks.iter().any(over) {
            let what = format!("via `{}` with MASK {mask}: ", name.value);
            for (layer, m) in masks {
                self.route_mask(layer, m, &what, name.span)?;
            }
        }
        Ok(mask)
    }

    /// The bottom, cut and top layer of three layers, or `None`.
    fn via_stack(&self, ls: [LayerId; 3]) -> Option<[LayerId; 3]> {
        let layers = self.libs.layers();
        let kind = |l: LayerId| layers.get(l.index()).map(|x| x.kind);
        let mut v = ls.to_vec();
        v.sort_unstable();
        v.dedup();
        let [a, b, c] = v[..] else { return None };
        let cut = [a, b, c]
            .into_iter()
            .filter(|&l| kind(l) == Some(LayerKind::Cut))
            .collect::<Vec<_>>();
        let [cut] = cut[..] else { return None };
        let mut metal = [a, b, c].into_iter().filter(|&l| l != cut);
        let (bot, top) = (metal.next()?, metal.next()?);
        let ok = |l| matches!(kind(l), Some(LayerKind::Routing | LayerKind::Masterslice));
        (ok(bot) && ok(top)).then_some([bot, cut, top])
    }

    /// Checks `VIAS` and builds the via definitions. Returns the vias by name: those of the
    /// file, then those of the library set with other names.
    #[allow(
        clippy::too_many_lines,
        reason = "one pass over the fixed and generated vias"
    )]
    fn plan_vias(&mut self, plan: &mut RoutePlan) -> Step<HashMap<String, ViaInfo>> {
        let def = self.def;
        let mut by_name: HashMap<String, ViaInfo> = HashMap::new();
        let mut bad = false;
        for v in &def.vias {
            let name = &v.name.value;
            let span = v.name.span;
            if by_name.contains_key(name) {
                self.err(DEF0139, span, format!("via `{name}` is defined twice"));
                bad = true;
                continue;
            }
            let entry = if let Some(r) = &v.rule {
                let Some(ls) = &r.layers else { continue };
                let mut ids = [LayerId::new(0); 3];
                for (k, l) in ls.iter().enumerate() {
                    match self.route_layer(&l.value, l.span) {
                        Ok(id) => ids[k] = id,
                        Err(Bail) => bad = true,
                    }
                }
                if bad {
                    continue;
                }
                if self.via_stack(ids) != Some(ids) {
                    self.err(
                        DEF0139,
                        span,
                        format!("via `{name}`: LAYERS are not a bottom layer, a cut layer and a top layer"),
                    );
                    bad = true;
                    continue;
                }
                let zero = Pt::default();
                let (rows, cols) = r.rowcol.unwrap_or_else(|| {
                    self.note(
                        DEF0013,
                        "VIAS",
                        "ROWCOL",
                        span,
                        "a via without ROWCOL has one row and one column (LEF/DEF 6.0, Vias)",
                    );
                    (1, 1)
                });
                let origin = r.origin.unwrap_or_else(|| {
                    self.note(
                        DEF0013,
                        "VIAS",
                        "ORIGIN",
                        span,
                        "a via without ORIGIN has the origin 0 0 (LEF/DEF 6.0, Vias)",
                    );
                    zero
                });
                let offset = r.offset.unwrap_or_else(|| {
                    self.note(
                        DEF0013,
                        "VIAS",
                        "OFFSET",
                        span,
                        "a via without OFFSET has the offsets 0 0 0 0 (LEF/DEF 6.0, Vias)",
                    );
                    (zero, zero)
                });
                let (enc_b, enc_t) = r.enclosure.unwrap_or((zero, zero));
                let mut p = |v: Pt| self.route_pt(v, span);
                let params = (|| -> Step<ViaParams> {
                    Ok(ViaParams {
                        rule: r.rule.clone(),
                        cut_size: p(r.cut_size.unwrap_or(zero))?,
                        cut_spacing: p(r.cut_spacing.unwrap_or(zero))?,
                        enc_bottom: p(enc_b)?,
                        enc_top: p(enc_t)?,
                        rows,
                        cols,
                        origin: p(origin)?,
                        offset_bottom: p(offset.0)?,
                        offset_top: p(offset.1)?,
                        pattern: r.pattern.clone(),
                    })
                })();
                let Ok(params) = params else {
                    bad = true;
                    continue;
                };
                PlanDef {
                    name: name.clone(),
                    layers: ids,
                    rects: Vec::new(),
                    params: Some(params),
                }
            } else {
                let mut rects = Vec::with_capacity(v.rects.len());
                let mut ids = Vec::new();
                for (l, mask, a, b) in &v.rects {
                    let Ok(id) = self.route_layer(&l.value, l.span) else {
                        bad = true;
                        continue;
                    };
                    let (Ok(a), Ok(b)) = (self.route_pt(*a, l.span), self.route_pt(*b, l.span))
                    else {
                        bad = true;
                        continue;
                    };
                    if !ids.contains(&id) {
                        ids.push(id);
                    }
                    let what = format!("via `{name}`: ");
                    let Ok(mask) = self.route_mask(id, *mask, &what, l.span) else {
                        bad = true;
                        continue;
                    };
                    rects.push(Shape {
                        layer: id,
                        rect: Rect::new(a, b),
                        mask: mask.map(|m| m.get().into()),
                    });
                }
                if bad {
                    continue;
                }
                let stack = <[LayerId; 3]>::try_from(ids.as_slice())
                    .ok()
                    .and_then(|ls| self.via_stack(ls));
                let Some(layers) = stack else {
                    self.err(
                        DEF0139,
                        span,
                        format!(
                            "via `{name}`: its shapes are not on one cut layer between two routing or masterslice layers"
                        ),
                    );
                    bad = true;
                    continue;
                };
                if craft_db::route_tables::part_masked(layers[1], &rects) {
                    self.err(
                        DEF0153,
                        span,
                        format!("via `{name}` has a mask on some of its cuts and none on others"),
                    );
                    bad = true;
                    continue;
                }
                // A fixed via has one meaning in all files (LEF/DEF 6.0, Vias). The name of a
                // generated via is local to its file.
                if let Some(l) = self.libs.vias().iter().find(|l| &l.name == name)
                    && !same_shapes(&l.shapes, &rects)
                {
                    self.note(
                        DEF0151,
                        "VIAS",
                        "RECT",
                        span,
                        &format!(
                            "via `{name}` has other shapes than the via of that name in the library set; the wiring of the file uses the via of the file"
                        ),
                    );
                }
                PlanDef {
                    name: name.clone(),
                    layers,
                    rects,
                    params: None,
                }
            };
            by_name.insert(
                name.clone(),
                ViaInfo {
                    via: PlanVia::Def(plan.defs.len()),
                    bottom: entry.layers[0],
                    cut: entry.layers[1],
                    top: entry.layers[2],
                },
            );
            plan.defs.push(entry);
        }
        self.via_cuts(&plan.defs);
        for (i, v) in self.libs.vias().iter().enumerate() {
            let Ok(i) = u32::try_from(i) else { break };
            by_name.entry(v.name.clone()).or_insert(ViaInfo {
                via: PlanVia::Lib(i),
                bottom: v.bottom,
                cut: v.cut,
                top: v.top,
            });
        }
        if bad { Err(Bail) } else { Ok(by_name) }
    }

    /// Compares the cuts of the vias of the file with those of the technology LEF.
    fn via_cuts(&mut self, defs: &[PlanDef]) {
        let spans: HashMap<&str, Span> = (self.def.vias.iter())
            .map(|v| (v.name.value.as_str(), v.name.span))
            .collect();
        let cuts: Vec<_> = defs
            .iter()
            .filter_map(|d| {
                let layer = d.layers[1];
                let mut of: Vec<_> = (d.rects.iter().filter(|s| s.layer == layer))
                    .map(|s| fit::size(s.rect))
                    .collect();
                of.extend(d.params.iter().map(|p| fit::cut(p.cut_size)));
                Some((d.name.as_str(), *spans.get(d.name.as_str())?, layer, of))
            })
            .collect();
        self.cuts_fit(&cuts);
    }

    /// Checks the via definitions and the gcell grid of the file, before the database changes.
    /// A bad gcell grid fails the read after the checks of the wiring, so that the diagnostics
    /// are those of a read that checks all the routing first.
    pub(super) fn route_defs(
        &mut self,
        wiring: &Wiring,
        has_net: &dyn Fn(&NetKey) -> bool,
        annotating: bool,
    ) -> Step<RouteDefs> {
        let def = self.def;
        let mut plan = RoutePlan::default();
        let vias = self.plan_vias(&mut plan)?;
        let mut grid_errors = Vec::new();
        for g in &def.gcell_grid {
            let axis = match g.value.axis {
                DefTrackDir::X => TrackDir::X,
                DefTrackDir::Y => TrackDir::Y,
            };
            let before = self.diags.len();
            let start = self.route_scale(g.value.start, g.span);
            let step = self.route_scale(g.value.step, g.span);
            match (start, step) {
                (Ok(s), Ok(st)) => plan.gcells.push((axis, s, g.value.count, st, g.span)),
                _ => grid_errors.extend(self.diags.drain(before..)),
            }
        }
        let defs = RouteDefs { plan, vias };
        if grid_errors.is_empty() {
            return Ok(defs);
        }
        self.check_wiring(wiring, has_net, annotating, &defs);
        self.diags.extend(grid_errors);
        Err(Bail)
    }

    /// The net entries of the file that have wiring, special ones first, each in file order,
    /// with their index among all the entries ([`Loader::entry`]): the name, the wiring, true
    /// for a special net, and the non-default rule.
    fn entries<'w>(
        &self,
        wiring: &'w Wiring,
    ) -> impl Iterator<Item = (usize, Entry<'w>)> + use<'a, 'w>
    where
        'a: 'w,
    {
        let def = self.def;
        let regular = wiring
            .regular
            .iter()
            .map(|r| (&r.name, &r.wires, false, r.ndr.as_ref(), r.net));
        let special = def
            .special_wiring
            .iter()
            .zip(&wiring.special)
            .map(|(n, w)| (&n.name, w, true, None, None));
        special
            .chain(regular)
            .enumerate()
            .filter(|(_, e)| !e.1.is_empty())
    }

    /// Annotate mode: the key in the netlist of the net of entry `name`. Annotate matches nets
    /// by the name in the netlist (the file's divider mapped to `/`), so the wiring follows the
    /// net it matched.
    fn netlist_key(&self, name: &Spanned<NameBit>) -> NetKey {
        let k = self.nl_key(&key(&name.value));
        self.net_alias.get(&k).cloned().unwrap_or(k)
    }

    /// Annotate mode: the key of the netlist net that the wiring of entry `name` follows, or
    /// `None` with a note when the netlist lacks it.
    fn annotated_net(
        &mut self,
        name: &Spanned<NameBit>,
        special: bool,
        has_net: &dyn Fn(&NetKey) -> bool,
    ) -> Option<NetKey> {
        let k = self.netlist_key(name);
        if has_net(&k) {
            return Some(k);
        }
        // Annotate skipped the entry (DEF0123, DEF0149); its wiring has no net.
        let section = if special { "SPECIALNETS" } else { "NETS" };
        self.note(
            DEF0141,
            section,
            "wiring",
            name.span,
            "the wiring of a net that the netlist lacks is skipped",
        );
        None
    }

    /// False, with `DEF0138`, when `ndr` names a rule the file does not define.
    fn rule_known(&mut self, name: &Spanned<NameBit>, ndr: Option<&Spanned<String>>) -> bool {
        let Some(r) = ndr else {
            return true;
        };
        if self
            .def
            .nondefault_rules
            .iter()
            .any(|x| x.name.value == r.value)
        {
            return true;
        }
        self.err(
            DEF0138,
            r.span,
            format!(
                "net `{}` names the NONDEFAULTRULE `{}`, which the file does not define",
                name.value.name, r.value
            ),
        );
        false
    }

    /// Plans the rows of the wiring of one entry into `plan`. False after an error, whose
    /// messages name the net.
    fn plan_entry(
        &mut self,
        name: &Spanned<NameBit>,
        wires: &Wires,
        special: bool,
        ndr: Option<&Spanned<String>>,
        defs: &mut RouteDefs,
    ) -> bool {
        let mut ok = true;
        let names = Arc::clone(&self.wire_names);
        for w in wires.iter(&names) {
            ok &= self.plan_one(name, &w, special, ndr, &defs.vias, &mut defs.plan);
        }
        ok
    }

    /// Plans the rows of the wire `w` of the entry `name`; false after an error, whose
    /// messages name the net.
    fn plan_one(
        &mut self,
        name: &Spanned<NameBit>,
        w: &Wire,
        special: bool,
        ndr: Option<&Spanned<String>>,
        vias: &HashMap<String, ViaInfo>,
        plan: &mut RoutePlan,
    ) -> bool {
        let kind = if special {
            RouteKind::Special
        } else {
            RouteKind::Regular
        };
        let before = self.diags.len();
        let r = self.plan_wire(kind, w, ndr.map(|r| r.value.as_str()), vias, plan);
        if r.is_err() {
            // The messages of the wiring name its net.
            for d in &mut self.diags[before..] {
                d.message = format!("net `{}`: {}", name.value.name, d.message);
            }
        }
        r.is_ok()
    }

    /// Entry `i` of [`Loader::entries`]: the special entries, `specials` of them, then the
    /// regular ones.
    fn entry<'w>(&self, wiring: &'w Wiring, i: usize, specials: usize) -> Option<Entry<'w>>
    where
        'a: 'w,
    {
        let def = self.def;
        if i < specials {
            let n = def.special_wiring.get(i)?;
            return Some((&n.name, wiring.special.get(i)?, true, None, None));
        }
        let r = wiring.regular.get(i - specials)?;
        Some((&r.name, &r.wires, false, r.ndr.as_ref(), r.net))
    }

    /// Fails the read for an error in the wiring with the diagnostics of a check of all of it
    /// in file order, in place of those after `start`.
    fn wiring_failed(
        &mut self,
        start: usize,
        wiring: &Wiring,
        has_net: &dyn Fn(&NetKey) -> bool,
        annotating: bool,
        defs: &RouteDefs,
    ) -> Step<()> {
        self.diags.truncate(start);
        self.check_wiring(wiring, has_net, annotating, defs);
        Err(Bail)
    }

    /// Checks the wiring of every entry in file order without adding a row, for the
    /// diagnostics of a read that fails: those of every entry, in the order of the file.
    fn check_wiring(
        &mut self,
        wiring: &Wiring,
        has_net: &dyn Fn(&NetKey) -> bool,
        annotating: bool,
        defs: &RouteDefs,
    ) {
        let mut scratch = RouteDefs {
            plan: RoutePlan::default(),
            vias: defs.vias.clone(),
        };
        for (_, (name, wires, special, ndr, _)) in self.entries(wiring) {
            if annotating && self.annotated_net(name, special, has_net).is_none() {
                continue;
            }
            if !self.rule_known(name, ndr) {
                continue;
            }
            self.plan_entry(name, wires, special, ndr, &mut scratch);
            scratch.plan.segs.clear();
            scratch.plan.vias.clear();
        }
    }

    /// The wire width of non-default rule `rule` on `layer`: every routing layer of a rule has
    /// a `WIDTH` (LEF/DEF 6.0 p582, Nondefault Rules).
    fn rule_width(&mut self, rule: &str, layer: LayerId, span: Span) -> Step<i32> {
        let def = self.def;
        let name = self.libs.layers()[layer.index()].name.clone();
        let found = def
            .nondefault_rules
            .iter()
            .find(|x| x.name.value == rule)
            .map(|x| x.layers.iter().find(|(l, _)| l.value == name).map(|l| l.1));
        match found {
            Some(Some(w)) => self.route_scale(w, span),
            Some(None) => {
                self.err(
                    DEF0142,
                    span,
                    format!("the NONDEFAULTRULE `{rule}` has no width for layer `{name}`"),
                );
                Err(Bail)
            }
            None => {
                self.err(
                    DEF0138,
                    span,
                    format!("the TAPERRULE `{rule}` is not defined in the file"),
                );
                Err(Bail)
            }
        }
    }

    /// The rows of one wiring statement.
    #[allow(
        clippy::too_many_lines,
        clippy::many_single_char_names,
        reason = "one arm per item of a path"
    )]
    fn plan_wire(
        &mut self,
        kind: RouteKind,
        w: &Wire,
        ndr: Option<&str>,
        vias: &HashMap<String, ViaInfo>,
        plan: &mut RoutePlan,
    ) -> Step<()> {
        let base = |st: WireStatus, sh: Option<&str>| Seg {
            net: NetId::new(0),
            layer: LayerId::new(0),
            a: Point::default(),
            b: Point::default(),
            width: 0,
            ext_a: None,
            ext_b: None,
            kind,
            status: status(st),
            shape: shape(sh),
            form: SegForm::Path,
            mask: None,
        };
        let via_row = |st: WireStatus, sh: Option<&str>, at: Point, o: Option<DefOrient>| Via {
            net: NetId::new(0),
            via: ViaRef::Lib(0),
            at,
            orient: orient(o),
            kind,
            status: status(st),
            shape: shape(sh),
            mask: ViaMask::NONE,
        };
        match w {
            Wire::Rect {
                status: st,
                layer,
                corners,
                shape: sh,
                mask,
            } => {
                let l = self.route_layer(&layer.value, layer.span)?;
                let a = self.route_pt(corners.0, layer.span)?;
                let b = self.route_pt(corners.1, layer.span)?;
                let r = Rect::new(a, b);
                let mask = self.route_mask(l, *mask, "a RECT has the ", layer.span)?;
                plan.segs.push((
                    Seg {
                        layer: l,
                        a: r.lo,
                        b: r.hi,
                        form: SegForm::Rect,
                        mask,
                        ..base(*st, *sh)
                    },
                    layer.span,
                ));
            }
            Wire::Vias {
                status: st,
                name,
                orient: o,
                at,
                shape: sh,
                mask,
            } => {
                let Some(info) = vias.get(&*name.value).copied() else {
                    return self.fail(
                        DEF0135,
                        name.span,
                        format!("via `{}` is not defined", name.value),
                    );
                };
                let mask = self.route_via_mask(info, *mask, name)?;
                for p in at {
                    let p = self.route_pt(*p, name.span)?;
                    plan.vias.push(PlanRow {
                        via: info.via,
                        row: Via {
                            mask,
                            ..via_row(*st, *sh, p, *o)
                        },
                        array: (1, 1, 0, 0),
                        span: name.span,
                    });
                    plan.via_count += 1;
                }
            }
            Wire::Path {
                status: st,
                layer,
                width,
                shape: sh,
                items,
            } => {
                let l = self.route_layer(&layer.value, layer.span)?;
                let stmt_width = match width {
                    Some(v) => Some(self.route_scale(*v, layer.span)?),
                    None => None,
                };
                let mut walk = Walk {
                    layer: l,
                    last: None,
                    width_next: None,
                    mask_next: None,
                };
                // The rule of the path: the rule of the net, unless `TAPER` or `TAPERRULE` says
                // otherwise. The keywords come before the first wire of a path.
                let mut rule = ndr;
                for item in items {
                    if let WireItem::Taper(t) = item {
                        rule = t.as_ref().map(|n| &*n.value);
                    }
                }
                for item in items {
                    match item {
                        WireItem::Point {
                            at,
                            ext,
                            mask,
                            span,
                        } => {
                            let p = self.route_pt(*at, *span)?;
                            let e = match ext {
                                Some(e) => Some(self.route_scale(*e, *span)?),
                                None => None,
                            };
                            // A point that repeats the one before makes no wire, so its mask
                            // is that of the wire after it.
                            walk.mask_next = mask.or(walk.mask_next);
                            if let Some((q, qe)) = walk.last
                                && q != p
                            {
                                let mask = walk.mask_next.take();
                                let mask =
                                    self.route_mask(walk.layer, mask, "a wire has the ", *span)?;
                                let width = match walk.width_next.take().or(stmt_width) {
                                    Some(v) => v,
                                    None => match rule {
                                        Some(r) => self.rule_width(r, walk.layer, *span)?,
                                        None => self.libs.wire_width(walk.layer, q.y == p.y),
                                    },
                                };
                                plan.segs.push((
                                    Seg {
                                        layer: walk.layer,
                                        a: q,
                                        b: p,
                                        width,
                                        ext_a: qe,
                                        ext_b: e,
                                        mask,
                                        ..base(*st, *sh)
                                    },
                                    *span,
                                ));
                            }
                            walk.last = Some((p, e));
                        }
                        WireItem::Width(v) => {
                            walk.width_next = Some(self.route_scale(*v, layer.span)?);
                        }
                        WireItem::Taper(_) => {}
                        WireItem::Via {
                            name,
                            orient: o,
                            array,
                            mask,
                        } => {
                            let Some(info) = vias.get(&*name.value).copied() else {
                                return self.fail(
                                    DEF0135,
                                    name.span,
                                    format!("via `{}` is not defined", name.value),
                                );
                            };
                            let mask = self.route_via_mask(info, *mask, name)?;
                            walk.layer = if walk.layer == info.bottom {
                                info.top
                            } else if walk.layer == info.top {
                                info.bottom
                            } else {
                                let lname = self.libs.layers()[walk.layer.index()].name.clone();
                                return self.fail(
                                    DEF0136,
                                    name.span,
                                    format!(
                                        "via `{}` does not connect layer `{lname}`",
                                        name.value
                                    ),
                                );
                            };
                            let Some((at, _)) = walk.last else {
                                return Err(Bail);
                            };
                            let (nx, ny, sx, sy) =
                                array.as_deref().copied().unwrap_or((1, 1, 0, 0));
                            let budget = self.via_budget();
                            let total = plan
                                .via_count
                                .saturating_add(u64::from(nx).saturating_mul(u64::from(ny)));
                            if total > budget {
                                return self.fail(
                                    DEF0137,
                                    name.span,
                                    format!(
                                        "via `{}` makes the vias of the file more than {budget}, 16 per byte of the file",
                                        name.value
                                    ),
                                );
                            }
                            let (sx, sy) = (
                                self.route_scale(sx, name.span)?,
                                self.route_scale(sy, name.span)?,
                            );
                            // The last via of the array is the farthest on both axes.
                            if array_at(at, (sx, sy), (nx - 1, ny - 1)).is_none() {
                                return self.fail(
                                    DEF0140,
                                    name.span,
                                    "a via of the array does not fit 32 bits",
                                );
                            }
                            plan.vias.push(PlanRow {
                                via: info.via,
                                row: Via {
                                    mask,
                                    ..via_row(*st, *sh, at, *o)
                                },
                                array: (nx, ny, sx, sy),
                                span: name.span,
                            });
                            plan.via_count = total;
                            walk.last = Some((at, None));
                        }
                        WireItem::Rect(d1, d2, mask, span) => {
                            let Some((at, _)) = walk.last else {
                                return Err(Bail);
                            };
                            let d1 = self.route_pt(*d1, *span)?;
                            let d2 = self.route_pt(*d2, *span)?;
                            let add = |p: Point, d: Point| {
                                Some(Point {
                                    x: p.x.checked_add(d.x)?,
                                    y: p.y.checked_add(d.y)?,
                                })
                            };
                            let (Some(a), Some(b)) = (add(at, d1), add(at, d2)) else {
                                return self.fail(DEF0140, *span, "a RECT does not fit 32 bits");
                            };
                            let r = Rect::new(a, b);
                            let mask =
                                self.route_mask(walk.layer, *mask, "a RECT has the ", *span)?;
                            plan.segs.push((
                                Seg {
                                    layer: walk.layer,
                                    a: r.lo,
                                    b: r.hi,
                                    form: SegForm::Rect,
                                    mask,
                                    ..base(*st, *sh)
                                },
                                *span,
                            ));
                        }
                        WireItem::Virtual(q, span) => {
                            let Some((at, _)) = walk.last else {
                                return Err(Bail);
                            };
                            let q = self.route_pt(*q, *span)?;
                            plan.segs.push((
                                Seg {
                                    layer: walk.layer,
                                    a: at,
                                    b: q,
                                    form: SegForm::Virtual,
                                    ..base(*st, *sh)
                                },
                                *span,
                            ));
                            walk.last = Some((q, None));
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// Adds the routing: the via definitions, then the rows of the wiring of each net in net
    /// ID order (stable, so the order of the file within a net stays), then the gcell grid.
    /// The rows of one net entry are planned just before they are added, so no plan of all the
    /// rows is held, and the plan of the netlist goes once the nets of the entries are known.
    /// When the wiring has an error the read fails with the diagnostics of every
    /// entry in file order ([`Loader::check_wiring`]), as if all of it were checked first.
    #[allow(clippy::many_single_char_names, reason = "the three layers of a via")]
    pub(super) fn add_routes(
        &mut self,
        wiring: &Wiring,
        file: Plan<'_>,
        has_net: &dyn Fn(&NetKey) -> bool,
        annotating: bool,
        mut defs: RouteDefs,
        txn: &mut Txn<'_>,
    ) -> Step<()> {
        let def_ids = self.add_via_defs(&defs.plan, txn)?;
        let start = self.diags.len();
        // Only annotate mode looks the nets up by name.
        let ids = if annotating {
            Self::net_ids(txn.design())
        } else {
            HashMap::new()
        };
        let built = &file.nets.ids;
        // The entries by net: the index of the entry in `entries` order.
        let mut order: Vec<(NetId, usize)> = Vec::new();
        let mut bad = false;
        for (i, (name, _, special, ndr, plan_net)) in self.entries(wiring) {
            let net = if annotating {
                let Some(k) = self.annotated_net(name, special, has_net) else {
                    continue;
                };
                ids.get(&k).copied()
            } else {
                // Every net of the file with wiring is a net of the plan.
                let n = plan_net.or_else(|| file.nets.find(&name.value, txn.design()));
                let Some(n) = n else {
                    continue;
                };
                built.get(n).copied()
            };
            bad |= !self.rule_known(name, ndr);
            if let Some(net) = net {
                order.push((net, i));
            }
        }
        drop(ids);
        drop(file);
        if bad {
            return self.wiring_failed(start, wiring, has_net, annotating, &defs);
        }
        order.sort_by_key(|&(net, _)| net);
        let def = self.def;
        let specials = def.special_wiring.len();
        let budget = self.via_budget();
        let mut ahead = Ahead::default();
        let names = Arc::clone(&self.wire_names);
        for &(net, i) in &order {
            let Some((name, wires, ..)) = self.entry(wiring, i, specials) else {
                return Err(Bail);
            };
            // The rows go in as the pieces come, a part at a time.
            let mut added = Ok(());
            for _ in 0..pieces_of(wires, &names).len() {
                if ahead.planned.is_empty() {
                    self.plan_ahead(wiring, &order, &defs.vias, &mut ahead);
                }
                let Some(Some(piece)) = ahead.planned.pop_front() else {
                    return self.wiring_failed(start, wiring, has_net, annotating, &defs);
                };
                defs.plan.via_count = defs.plan.via_count.saturating_add(piece.via_count);
                if defs.plan.via_count > budget {
                    return self.wiring_failed(start, wiring, has_net, annotating, &defs);
                }
                added = self.add_piece(piece, &mut defs.plan, &def_ids, net, txn);
                if added.is_err() {
                    break;
                }
            }
            if added.is_ok() {
                added = Self::add_rows(&mut defs.plan, &def_ids, net, txn);
                self.spill(txn);
            }
            let add_error = match added {
                Ok(()) => None,
                Err(None) => return Err(Bail),
                Err(Some(e)) => Some(e),
            };
            if let Some((span, e)) = add_error {
                // A check of a later entry fails the read first, as when all were checked
                // before the first row was added.
                let _ = self.wiring_failed(start, wiring, has_net, annotating, &defs);
                if self.diags.len() > start {
                    return Err(Bail);
                }
                let shown = if annotating {
                    self.netlist_key(name).0
                } else {
                    name.value.name.clone()
                };
                return self.fail(DEF0140, span, format!("net `{shown}`: {e}"));
            }
        }
        for &(axis, start, count, step, span) in &defs.plan.gcells {
            if let Err(e) = txn.add_gcell_grid(axis, start, count, step) {
                return self.fail(DEF0140, span, e.to_string());
            }
        }
        Ok(())
    }

    /// Adds the via definitions of `plan` to the design; their IDs.
    fn add_via_defs(&mut self, plan: &RoutePlan, txn: &mut Txn<'_>) -> Step<Vec<ViaDefId>> {
        let mut def_ids = Vec::with_capacity(plan.defs.len());
        for d in &plan.defs {
            let [bottom, cut, top] = d.layers;
            let r = txn.add_via_def(
                &d.name,
                bottom,
                cut,
                top,
                d.rects.clone(),
                d.params.as_ref(),
            );
            match r {
                Ok(id) => def_ids.push(id),
                Err(e) => {
                    return self.fail(
                        DEF0139,
                        self.def.design.span,
                        format!("via `{}`: {e}", d.name),
                    );
                }
            }
        }
        Ok(def_ids)
    }

    /// Adds the rows of `piece` to those planned for `net`, and to the design a part at a time,
    /// as the wires of the piece reach [`ROWS_AT_ONCE`] rows: as when each wire was planned
    /// in turn. The outcome of [`Loader::add_rows`].
    fn add_piece(
        &mut self,
        piece: Piece,
        plan: &mut RoutePlan,
        def_ids: &[ViaDefId],
        net: NetId,
        txn: &mut Txn<'_>,
    ) -> Result<(), Option<(Span, DbError)>> {
        let (mut segs, mut vias) = (piece.segs.into_iter(), piece.vias.into_iter());
        for (ns, nv) in piece.wires {
            plan.segs.extend(segs.by_ref().take(ns));
            plan.vias.extend(vias.by_ref().take(nv));
            // The wiring of a supply can be many million rows: it goes in a part at a time.
            if plan.segs.len() + plan.vias.len() >= ROWS_AT_ONCE {
                Self::add_rows(plan, def_ids, net, txn)?;
                self.spill(txn);
            }
        }
        Ok(())
    }

    /// The vias the wiring of the file may make in all, arrays expanded.
    fn via_budget(&self) -> u64 {
        self.def
            .bytes
            .saturating_mul(VIAS_PER_BYTE)
            .max(MIN_VIA_BUDGET)
    }

    /// A loader for a thread that plans wiring: that of the file, without the state of the
    /// read.
    fn planner(&self) -> Loader<'a> {
        Loader {
            def: self.def,
            libs: Arc::clone(&self.libs),
            factor: self.factor,
            file: self.file,
            diags: Vec::new(),
            folds: crate::folds::Folds::default(),
            group_steps: 0,
            net_alias: HashMap::new(),
            file_nets_win: self.file_nets_win,
            skip_unknown_site_rows: self.skip_unknown_site_rows,
            moves: Vec::new(),
            disconnects: Vec::new(),
            net_uses: Vec::new(),
            port_uses: Vec::new(),
            conns: Vec::new(),
            spill: None,
            wire_names: Arc::clone(&self.wire_names),
        }
    }

    /// Plans on threads the pieces of the wiring of the entries of `order` from `ahead.next`
    /// on, as many as [`AHEAD_BYTES`] or [`AHEAD_PIECES`] allow, into `ahead`.
    #[allow(
        clippy::disallowed_methods,
        reason = "each piece is planned on its own and taken in, in the order of the pieces"
    )]
    fn plan_ahead(
        &self,
        wiring: &Wiring,
        order: &[(NetId, usize)],
        vias: &HashMap<String, ViaInfo>,
        ahead: &mut Ahead,
    ) {
        let specials = self.def.special_wiring.len();
        let names = Arc::clone(&self.wire_names);
        let (mut k, mut from) = ahead.next;
        let mut bytes = 0;
        // The entry of each piece, and the piece.
        let mut jobs: Vec<(usize, WireIter<'_>)> = Vec::new();
        'entries: while let Some(&(_, i)) = order.get(k) {
            let Some((_, wires, ..)) = self.entry(wiring, i, specials) else {
                break;
            };
            for (p, piece) in pieces_of(wires, &names).into_iter().enumerate().skip(from) {
                if !jobs.is_empty() && (bytes >= AHEAD_BYTES || jobs.len() >= AHEAD_PIECES) {
                    from = p;
                    break 'entries;
                }
                bytes += piece.bytes();
                jobs.push((i, piece));
            }
            (k, from) = (k + 1, 0);
        }
        ahead.next = (k, from);
        #[cfg(test)]
        PIECES.with(|c| c.set(c.get() + jobs.len()));
        let next = std::sync::atomic::AtomicUsize::new(0);
        let jobs: Vec<std::sync::Mutex<Option<(usize, WireIter<'_>)>>> = jobs
            .into_iter()
            .map(|j| std::sync::Mutex::new(Some(j)))
            .collect();
        let threads = AHEAD_THREADS.min(jobs.len());
        let done: Vec<Vec<(usize, Option<Piece>)>> = std::thread::scope(|s| {
            let handles: Vec<_> = (0..threads)
                .map(|_| {
                    let mut l = self.planner();
                    let (next, jobs, names) = (&next, &jobs, &*names);
                    s.spawn(move || {
                        // Names of its own: the threads would share the counts of the names
                        // of each wire they read.
                        let own: Vec<Name> = names.iter().map(|n| Name::from(&**n)).collect();
                        let mut done = Vec::new();
                        loop {
                            let j = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            let Some(job) = jobs.get(j) else { break };
                            let taken = job.lock().ok().and_then(|mut g| g.take());
                            let Some((i, piece)) = taken else { break };
                            let piece = piece.with_names(&own);
                            done.push((j, l.plan_piece(wiring, i, specials, vias, piece)));
                        }
                        done
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|h| h.join().unwrap_or_else(|e| std::panic::resume_unwind(e)))
                .collect()
        });
        let mut planned: Vec<Option<Piece>> = Vec::new();
        planned.resize_with(jobs.len(), || None);
        for (j, piece) in done.into_iter().flatten() {
            if let Some(slot) = planned.get_mut(j) {
                *slot = piece;
            }
        }
        ahead.planned.extend(planned);
    }

    /// Plans the wires `piece` of entry `i`; `None` when a check of one fails.
    fn plan_piece(
        &mut self,
        wiring: &Wiring,
        i: usize,
        specials: usize,
        vias: &HashMap<String, ViaInfo>,
        piece: WireIter<'_>,
    ) -> Option<Piece> {
        let (name, _, special, ndr, _) = self.entry(wiring, i, specials)?;
        let mut plan = RoutePlan::default();
        let mut wires = Vec::new();
        for w in piece {
            let (s, v) = (plan.segs.len(), plan.vias.len());
            if !self.plan_one(name, &w, special, ndr, vias, &mut plan) {
                return None;
            }
            wires.push((plan.segs.len() - s, plan.vias.len() - v));
        }
        Some(Piece {
            segs: plan.segs,
            vias: plan.vias,
            wires,
            via_count: plan.via_count,
        })
    }

    /// Adds the planned rows of an entry, or of a part of it, to `net` and empties the plan: `Err` with the span of
    /// the first row the database refuses and its error, or `None` for a via of an array
    /// outside 32 bits, which the checks rule out.
    fn add_rows(
        plan: &mut RoutePlan,
        def_ids: &[ViaDefId],
        net: NetId,
        txn: &mut Txn<'_>,
    ) -> Result<(), Option<(Span, DbError)>> {
        // The rows go in together: the database makes its tables its own once per chunk.
        let segs: Vec<Seg> = plan.segs.iter().map(|(s, _)| Seg { net, ..*s }).collect();
        let added = txn.add_segs(&segs);
        drop(segs);
        let failed = added
            .err()
            .map(|(i, e)| plan.segs.get(i).map(|&(_, span)| (span, e)));
        plan.segs.clear();
        if let Some(failed) = failed {
            return Err(failed);
        }
        let mut vias: Vec<Via> = Vec::new();
        let mut spans: Vec<(usize, Span)> = Vec::new();
        // A via whose definition or array point is out of range ends the rows; those before it
        // go in.
        let mut cut = false;
        'vias: for v in plan.vias.drain(..) {
            let via = match v.via {
                PlanVia::Lib(i) => Some(ViaRef::Lib(i)),
                PlanVia::Def(i) => def_ids.get(i).map(|&d| ViaRef::Design(d)),
            };
            let Some(via) = via else {
                cut = true;
                break;
            };
            spans.push((vias.len(), v.span));
            let (nx, ny, sx, sy) = v.array;
            for (iy, ix) in (0..ny).flat_map(|iy| (0..nx).map(move |ix| (iy, ix))) {
                let Some(at) = array_at(v.row.at, (sx, sy), (ix, iy)) else {
                    cut = true;
                    break 'vias;
                };
                vias.push(Via {
                    net,
                    via,
                    at,
                    ..v.row
                });
            }
        }
        plan.vias.clear();
        if let Err((i, e)) = txn.add_vias(&vias) {
            // The span of the via statement the row came from.
            let k = spans.partition_point(|&(first, _)| first <= i);
            return Err(spans.get(k.wrapping_sub(1)).map(|&(_, span)| (span, e)));
        }
        if cut {
            return Err(None);
        }
        Ok(())
    }

    /// Annotate mode: the nets the design will have, the live nets of the top module of the
    /// netlist. Build mode asks no net by name.
    pub(super) fn future_nets(netlist: Option<&Design>) -> HashSet<NetKey> {
        netlist.map_or_else(HashSet::new, |nl| Self::net_ids(nl).into_keys().collect())
    }
}

#[cfg(test)]
mod tests {
    use craft_core::geom::{Point, Rect};
    use craft_core::id::{LayerId, ViaDefId};
    use craft_db::ViaRef;
    use craft_db::library::Shape;

    use crate::codes::DEF0151;
    use crate::def::load::tests::{body, db_with_libs, opts, parse};
    use crate::def::{load, read};

    /// The wiring planned in pieces on threads is that planned a net at a time: the same rows
    /// in the same order, and for wiring that fails, the same messages, a via budget passed
    /// over several nets among them.
    #[test]
    fn the_wiring_planned_in_pieces_is_that_planned_whole() {
        use std::fmt::Write as _;
        // A supply with wiring of a few megabytes, in several pieces, and regular nets.
        let mut good = String::from("SPECIALNETS 1 ;\n - n3 + ROUTED M1 20 ( 0 0 ) ( 100 0 )");
        for i in 1..150_000 {
            let _ = write!(good, " NEW M2 30 ( {i} 0 ) ( {i} 90 ) VIA12");
        }
        good.push_str(" ;\nEND SPECIALNETS\nNETS 9 ;\n");
        for i in 0..9 {
            let x = i * 100;
            let _ = writeln!(
                good,
                " - n{i} + ROUTED M1 ( {x} 0 ) ( {} 0 ) VIA12 ( * 60 ) NEW M2 ( {x} 0 ) ( {x} 70 ) ;",
                x + 50
            );
        }
        good.push_str("END NETS\n");
        let layer = good.replace(" - n5 + ROUTED M1", " - n5 + ROUTED MX");
        // The special wiring of the first net makes all but a few hundred of the vias the file
        // may have, 16 per byte; the regular wiring of the nets after it makes more than that.
        let budget_of = |ny: usize| {
            let mut b = format!(
                "SPECIALNETS 1 ;\n - n0 + ROUTED M1 0 ( 0 0 ) VIA12 DO 256 BY {ny} STEP 1 1 ;\nEND SPECIALNETS\nNETS 9 ;\n"
            );
            for i in 0..9 {
                let _ = write!(b, " - n{i} + ROUTED M1 ( 0 0 ) VIA12");
                for _ in 0..80 {
                    b.push_str(" NEW M1 ( 0 0 ) VIA12");
                }
                b.push_str(" ;\n");
            }
            b.push_str("END NETS\n");
            b
        };
        let mut ny = 1;
        while (ny + 1) * 256 + 300 <= body(&budget_of(ny + 1)).len() * 16 {
            ny += 1;
        }
        let budget = budget_of(ny);
        let tmp = std::env::temp_dir().join(format!("sc-io-def-ahead-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        let run = |rest: &str, serial: bool| {
            super::WHOLE.with(|s| s.set(serial));
            super::PIECES.with(|t| t.set(0));
            let src = body(rest);
            let mut db = db_with_libs();
            let mut txn = db.begin();
            let r = load(&mut parse(&src), opts(), &mut txn);
            let taken = super::PIECES.with(std::cell::Cell::get);
            super::WHOLE.with(|s| s.set(false));
            let out = match r {
                Ok(_) => {
                    let _ = txn.commit("def");
                    let path = tmp.join(if serial { "a" } else { "b" });
                    let hash = craft_db::checkpoint::CheckpointHash::root(b"t");
                    craft_db::checkpoint::writer::write(
                        &db,
                        hash,
                        "t",
                        craft_api::fact::FactSet::new(),
                        &path,
                    )
                    .unwrap();
                    Ok(std::fs::read(&path).unwrap())
                }
                Err(d) => Err(d
                    .iter()
                    .map(|d| (d.code().as_str().to_owned(), d.message.clone()))
                    .collect::<Vec<_>>()),
            };
            (out, taken)
        };
        for (rest, code) in [
            (&good, None),
            (&layer, Some("DEF0134")),
            (&budget, Some("DEF0137")),
        ] {
            let (one, whole) = run(rest, true);
            let (all, pieces) = run(rest, false);
            assert!(
                pieces > whole || code.is_some(),
                "{pieces} pieces, {whole} whole"
            );
            // Every via past the budget has its message.
            let mut codes: Vec<&str> = one
                .as_ref()
                .err()
                .into_iter()
                .flatten()
                .map(|c| c.0.as_str())
                .collect();
            codes.dedup();
            assert_eq!(codes.first().copied(), code, "{one:?}");
            assert!(codes.len() <= 1, "{one:?}");
            assert!(one == all, "{one:?} {all:?}");
        }
        std::fs::remove_dir_all(&tmp).unwrap();
    }

    /// The codes and messages of a failed load of `rest` after the floorplan.
    fn load_codes(rest: &str) -> Vec<(String, String)> {
        let src = body(rest);
        let mut db = db_with_libs();
        let mut txn = db.begin();
        match load(&mut parse(&src), opts(), &mut txn) {
            Ok(_) => Vec::new(),
            Err(d) => d
                .iter()
                .map(|d| (d.code().as_str().to_owned(), d.message.clone()))
                .collect(),
        }
    }

    #[test]
    fn route_load_errors_name_their_cause() {
        let net = |wiring: &str| format!("NETS 1 ;\n - n {wiring} ;\nEND NETS\n");
        let cases = [
            (net("+ ROUTED MX ( 0 0 ) ( 10 0 )"), "DEF0134", "layer `MX`"),
            (net("+ ROUTED M1 ( 0 0 ) NOVIA"), "DEF0135", "via `NOVIA`"),
            (
                net("+ ROUTED V12 ( 0 0 ) VIA12"),
                "DEF0136",
                "does not connect layer `V12`",
            ),
            (
                net("+ NONDEFAULTRULE wide + ROUTED M1 ( 0 0 ) ( 10 0 )"),
                "DEF0138",
                "names the NONDEFAULTRULE `wide`, which the file does not define",
            ),
            (
                "VIAS 1 ;\n - v + RECT M1 ( 0 0 ) ( 1 1 ) ;\nEND VIAS\n".to_owned(),
                "DEF0139",
                "via `v`",
            ),
            (
                "SPECIALNETS 1 ;\n - n + ROUTED M1 0 ( 0 0 ) VIA12 DO 1000 BY 1000 STEP 1 1 ;\nEND SPECIALNETS\n"
                    .to_owned(),
                "DEF0137",
                "net `n`: via `VIA12` makes the vias of the file more than 65536",
            ),
            (
                "SPECIALNETS 1 ;\n - n + ROUTED M1 0 ( 0 0 ) VIA12 DO 200 BY 200 STEP 1 1 NEW M1 0 ( 0 0 ) VIA12 DO 200 BY 200 STEP 1 1 ;\nEND SPECIALNETS\n"
                    .to_owned(),
                "DEF0137",
                "more than 65536",
            ),
            (
                "VIAS 2 ;\n - v + RECT M1 ( 0 0 ) ( 1 1 ) + RECT V12 ( 0 0 ) ( 1 1 ) + RECT M2 ( 0 0 ) ( 1 1 ) ;\n - v + RECT M1 ( 0 0 ) ( 1 1 ) ;\nEND VIAS\n"
                    .to_owned(),
                "DEF0139",
                "via `v` is defined twice",
            ),
            // The layers of the test library have two masks.
            (
                net("+ ROUTED M1 ( 0 0 ) MASK 3 ( 10 0 )"),
                "DEF0152",
                "net `n`: a wire has the mask 3 on layer `M1`, which has 2 mask(s)",
            ),
            (
                net("+ ROUTED M2 ( 0 0 ) MASK 9 RECT ( 0 0 1 1 )"),
                "DEF0152",
                "a RECT has the mask 9 on layer `M2`",
            ),
            (
                net("+ ROUTED M1 ( 0 0 ) MASK 131 VIA12"),
                "DEF0152",
                "via `VIA12` with MASK 131: mask 3 on layer `V12`",
            ),
            (
                "SPECIALNETS 1 ;\n - n + ROUTED + MASK 3 + RECT M1 ( 0 0 ) ( 1 1 ) ;\nEND SPECIALNETS\n"
                    .to_owned(),
                "DEF0152",
                "mask 3 on layer `M1`",
            ),
            (
                "SPECIALNETS 1 ;\n - n + ROUTED + MASK 400 + VIA VIA12 ( 0 0 ) ;\nEND SPECIALNETS\n"
                    .to_owned(),
                "DEF0152",
                "mask 4 on layer `M2`",
            ),
            (
                "VIAS 1 ;\n - v + RECT M1 ( 0 0 ) ( 1 1 ) + RECT V12 + MASK 7 ( 0 0 ) ( 1 1 ) + RECT M2 ( 0 0 ) ( 1 1 ) ;\nEND VIAS\n"
                    .to_owned(),
                "DEF0152",
                "via `v`: mask 7 on layer `V12`",
            ),
            (
                "VIAS 1 ;\n - v + RECT M1 ( 0 0 ) ( 1 1 ) + RECT V12 + MASK 1 ( 0 0 ) ( 1 1 ) + RECT V12 ( 4 4 ) ( 5 5 ) + RECT M2 ( 0 0 ) ( 1 1 ) ;\nEND VIAS\n"
                    .to_owned(),
                "DEF0153",
                "via `v` has a mask on some of its cuts and none on others",
            ),
        ];
        for (rest, code, msg) in cases {
            let got = load_codes(&rest);
            assert!(
                got.iter().any(|(c, m)| c == code && m.contains(msg)),
                "{rest}: {got:?}"
            );
        }
    }

    /// A via of the file with the name of a library via is the via of the wiring of the file. A
    /// fixed one with other shapes gives one warning in all; a generated one has a local name.
    #[test]
    fn a_via_of_the_file_hides_the_library_via_of_its_name() {
        let fixed = |n: &str, c: i32| {
            format!(
                " - {n} + RECT M1 ( -9 -9 ) ( 9 9 ) + RECT V12 ( -{c} -{c} ) ( {c} {c} ) + RECT M2 ( -9 -9 ) ( 9 9 ) ;\n"
            )
        };
        let generated = |n: &str| {
            format!(
                " - {n} + VIARULE G + CUTSIZE 4 4 + LAYERS M1 V12 M2 + CUTSPACING 2 2 + ENCLOSURE 7 7 7 7 + ROWCOL 1 1 + ORIGIN 0 0 + OFFSET 0 0 0 0 ;\n"
            )
        };
        // The library vias, in library units: twice the units of the file.
        let mut libs = crate::def::load::tests::libs();
        let first = &mut std::sync::Arc::make_mut(&mut libs.libs[0].library)
            .route
            .vias;
        let sq = |layer: u32, h: i32| Shape {
            mask: None,
            layer: LayerId::new(layer),
            rect: Rect::new(Point { x: -h, y: -h }, Point { x: h, y: h }),
        };
        first[0].shapes = vec![sq(2, 4), sq(0, 18), sq(1, 18)];
        let other = craft_db::library::ViaDef {
            name: "VIA12B".to_owned(),
            ..first[0].clone()
        };
        first.push(other);
        let wiring =
            "NETS 1 ;\n - n + ROUTED M1 ( 0 0 ) VIA12 + ROUTED M1 ( 0 9 ) VIA12B ;\nEND NETS\n";
        let design = |i| ViaRef::Design(ViaDefId::new(i));
        let cases = [
            // The same shapes, in another order, and with a mask.
            (fixed("VIA12", 2), 1, [design(0), ViaRef::Lib(1)], 0),
            (
                fixed("VIA12", 2).replace("V12 (", "V12 + MASK 1 ("),
                1,
                [design(0), ViaRef::Lib(1)],
                0,
            ),
            (fixed("VIA12", 3), 1, [design(0), ViaRef::Lib(1)], 1),
            (generated("VIA12"), 1, [design(0), ViaRef::Lib(1)], 0),
            (
                fixed("VIA12", 3) + &fixed("VIA12B", 1),
                2,
                [design(0), design(1)],
                2,
            ),
        ];
        for (vias, n, want, differ) in cases {
            let src = body(&format!("VIAS {n} ;\n{vias}END VIAS\n{wiring}"));
            let mut db = craft_db::Db::new();
            let mut txn = db.begin();
            txn.set_libs(libs.clone()).unwrap();
            let (_, diags) = load(&mut parse(&src), opts(), &mut txn)
                .unwrap_or_else(|d| panic!("{d:#?}\n{src}"));
            let t = &txn.design().vias;
            let got: Vec<ViaRef> = (0..t.len()).map(|i| *t.via.get(i)).collect();
            assert_eq!(got, want, "{src}");
            let warned: Vec<_> = diags.iter().filter(|d| d.code() == DEF0151).collect();
            assert_eq!(warned.len(), usize::from(differ > 0), "{diags:#?}");
            for w in warned {
                assert!(
                    w.message.contains("via `VIA12` has other shapes"),
                    "{}",
                    w.message
                );
                assert_eq!(w.payload["count"], differ);
                assert_eq!(w.severity(), craft_api::diag::Severity::Warning);
            }
        }
    }

    /// A mask is of the next wire: a point that only gives an extension after a via makes no
    /// wire, so its mask is that of the wire after it.
    #[test]
    fn a_mask_before_an_extension_is_of_the_wire_after_it() {
        let src = body(
            "NETS 1 ;\n - n + ROUTED M1 ( 0 0 ) VIA12 MASK 2 ( 0 0 10 ) ( 0 50 ) ( 50 50 ) ;\nEND NETS\n",
        );
        let mut db = db_with_libs();
        let mut txn = db.begin();
        load(&mut parse(&src), opts(), &mut txn).unwrap();
        let g = &txn.design().segs;
        let masks: Vec<_> = (0..g.len())
            .map(|r| g.mask.get(r).map_or(0, std::num::NonZeroU8::get))
            .collect();
        assert_eq!(masks, [2, 0]);
    }

    /// The load moves the wiring out of the model and frees it, and keeps the rest of the model.
    #[test]
    fn the_load_takes_the_nets_and_the_wiring_out_of_the_model() {
        let src = body(
            "NETS 1 ;\n - n + ROUTED M1 ( 0 0 ) ( 50 0 ) ;\nEND NETS\nSPECIALNETS 1 ;\n - vdd + ROUTED M1 100 ( 0 500 ) ( 900 500 ) ;\nEND SPECIALNETS\n",
        );
        let mut def = parse(&src);
        let before = def.clone();
        let mut db = db_with_libs();
        let mut txn = db.begin();
        load(&mut def, opts(), &mut txn).unwrap();
        assert_eq!(txn.design().segs.len(), 2);
        let wires = |d: &crate::def::model::Def| {
            d.special_wiring
                .iter()
                .map(|n| n.wiring.len())
                .sum::<usize>()
                + d.nets
                    .iter()
                    .flatten()
                    .map(|n| n.wiring.len())
                    .sum::<usize>()
        };
        assert_eq!((wires(&before), wires(&def)), (2, 0));
        // Build mode takes the nets and their connections too.
        let mut stripped = before;
        let _ = super::Wiring::take(&mut stripped);
        stripped.nets = Some(Vec::new());
        stripped.conns = Vec::new();
        assert_eq!(def, stripped);
    }

    /// Breaks when a wire against the direction of its layer gets the width of the layer although the
    /// technology has another one for it, when a wire along the direction or under a rule gets that
    /// one, or when the writer takes another width for granted than the reader gives.
    #[test]
    fn a_wire_against_the_direction_has_its_own_default_width() {
        let m1 = LayerId::new(0);
        let wide = || {
            let mut set = crate::def::load::tests::libs();
            let mut lib = (*set.libs[0].library).clone();
            lib.extra.wrong_way_widths = vec![(m1, 280)];
            set.libs[0].library = std::sync::Arc::new(lib);
            let mut db = craft_db::Db::new();
            let mut t = db.begin();
            t.set_libs(set).unwrap();
            let _ = t.commit("libs");
            db
        };
        let src = body(
            "NONDEFAULTRULES 1 ;\n - rule + LAYER M1 WIDTH 50 ;\nEND NONDEFAULTRULES\nNETS 2 ;\n - n + ROUTED M1 ( 0 0 ) ( 1000 0 ) NEW M1 ( 0 0 ) ( 0 1000 ) NEW M2 ( 0 0 ) ( 0 1000 ) ;\n - r + NONDEFAULTRULE rule + ROUTED M1 ( 0 2000 ) ( 0 3000 ) ;\nEND NETS\n",
        );
        let widths = |db: &mut craft_db::Db| {
            let mut txn = db.begin();
            load(&mut parse(&src), opts(), &mut txn).unwrap();
            let g = &txn.design().segs;
            let found: Vec<i32> = (0..g.len()).map(|r| *g.width.get(r)).collect();
            let _ = txn.commit("def");
            found
        };
        // The layers run along x and are 140 units wide.
        assert_eq!(widths(&mut db_with_libs()), [140, 140, 140, 100]);
        let mut db = wide();
        assert_eq!(widths(&mut db), [140, 280, 140, 100]);
        let libs = db.snapshot().design.libs.clone().unwrap();
        assert_eq!([true, false].map(|x| libs.wire_width(m1, x)), [140, 280]);
    }

    /// The wire widths of a net under a non-default rule: the rule, `TAPER` the default of the
    /// layer, `TAPERRULE` the named rule.
    #[test]
    fn a_non_default_rule_sets_the_wire_widths() {
        let src = body(
            "NONDEFAULTRULES 2 ;\n - wide + LAYER M1 WIDTH 300 SPACING 900 + LAYER M2 WIDTH 400 ;\n - wider + LAYER M1 WIDTH 500 ;\nEND NONDEFAULTRULES\nNETS 1 ;\n - n + NONDEFAULTRULE wide + ROUTED M1 ( 0 0 ) ( 1000 0 ) NEW M1 TAPER ( 0 2000 ) ( 1000 2000 ) NEW M1 TAPERRULE wider ( 0 4000 ) ( 1000 4000 ) ;\nEND NETS\n",
        );
        let mut db = db_with_libs();
        let default = db.snapshot().design.libs.as_ref().unwrap().layers()[0].width;
        let mut txn = db.begin();
        load(&mut parse(&src), opts(), &mut txn).unwrap();
        let g = &txn.design().segs;
        let widths: Vec<i32> = (0..g.len()).map(|r| *g.width.get(r)).collect();
        // The file has half the database units of the library.
        assert_eq!(widths, [600, default, 1000]);
    }

    #[test]
    fn a_rule_without_a_width_on_the_layer_of_a_wire_is_refused() {
        let got = load_codes(
            "NONDEFAULTRULES 1 ;\n - wide + LAYER M2 WIDTH 400 ;\nEND NONDEFAULTRULES\nNETS 1 ;\n - n + NONDEFAULTRULE wide + ROUTED M1 ( 0 0 ) ( 1000 0 ) ;\nEND NETS\n",
        );
        assert!(
            got.iter()
                .any(|(c, m)| c == "DEF0142" && m.contains("`wide` has no width for layer `M1`")),
            "{got:?}"
        );
        let undefined = load_codes(
            "NONDEFAULTRULES 1 ;\n - wide + LAYER M1 WIDTH 400 ;\nEND NONDEFAULTRULES\nNETS 1 ;\n - n + ROUTED M1 TAPERRULE other ( 0 0 ) ( 1000 0 ) ;\nEND NETS\n",
        );
        assert!(
            undefined
                .iter()
                .any(|(c, m)| c == "DEF0138" && m.contains("`other`")),
            "{undefined:?}"
        );
    }

    /// The published defaults of a generated via and of a special shape without a status
    /// give one note each.
    #[test]
    fn route_defaults_are_noted() {
        let src = body(
            "VIAS 1 ;\n - g + VIARULE r + CUTSIZE 10 10 + LAYERS M1 V12 M2 + CUTSPACING 10 10 + ENCLOSURE 0 0 0 0 ;\nEND VIAS\nSPECIALNETS 1 ;\n - s + RECT M1 ( 0 0 ) ( 10 10 ) + VIA g ( 5 5 ) ;\nEND SPECIALNETS\n",
        );
        let (mut def, mut diags) = read(src.as_bytes(), "t.def").unwrap();
        let mut db = db_with_libs();
        let mut txn = db.begin();
        let (_, more) = load(&mut def, opts(), &mut txn).unwrap_or_else(|d| panic!("{d:#?}"));
        diags.extend(more);
        let mut got: Vec<String> = diags
            .iter()
            .filter(|d| d.code().as_str() == "DEF0013")
            .map(|d| format!("{} {}", d.payload["context"], d.payload["construct"]))
            .collect();
        got.sort();
        assert_eq!(
            got,
            [
                "\"SPECIALNETS wiring\" \"RECT\"",
                "\"SPECIALNETS wiring\" \"VIA\"",
                "\"VIAS\" \"OFFSET\"",
                "\"VIAS\" \"ORIGIN\"",
                "\"VIAS\" \"ROWCOL\"",
            ],
            "{diags:#?}"
        );
    }

    #[test]
    fn zero_length_path_is_def0016() {
        for wiring in [
            "( 0 0 ) ( 0 0 )",
            "( 0 0 10 )",
            "( 0 0 ) RECT ( 0 0 1 1 ) ( 0 0 )",
            "( 0 0 ) VIRTUAL ( 0 0 )",
            "( 0 0 ) WIDTH 5 ( 0 0 )",
            "( 0 0 ) NEW M1 ( 5 5 ) ( 5 9 )",
        ] {
            let src = body(&format!(
                "NETS 1 ;\n - n + ROUTED M1 {wiring} ;\nEND NETS\n"
            ));
            let d = read(src.as_bytes(), "t.def").unwrap_err();
            assert!(
                d.iter().any(|d| d.code().as_str() == "DEF0016"),
                "{wiring}: {d:?}"
            );
        }
        // A point with a rectangle is a patch, not a path.
        let src = body("NETS 1 ;\n - n + ROUTED M1 ( 0 0 ) RECT ( 0 0 1 1 ) ;\nEND NETS\n");
        assert!(read(src.as_bytes(), "t.def").is_ok());
        // A point after a via may repeat it to give an extension.
        let src =
            body("NETS 1 ;\n - n + ROUTED M1 ( 0 0 ) VIA12 ( 0 0 10 ) ( 0 50 ) ;\nEND NETS\n");
        assert!(read(src.as_bytes(), "t.def").is_ok());
    }

    #[test]
    fn diagonal_path_is_def0015() {
        let src = body("NETS 1 ;\n - n + ROUTED M1 ( 0 0 ) ( 10 10 ) ;\nEND NETS\n");
        let d = read(src.as_bytes(), "t.def").unwrap_err();
        assert!(d.iter().any(|d| d.code().as_str() == "DEF0015"), "{d:?}");
    }
}
