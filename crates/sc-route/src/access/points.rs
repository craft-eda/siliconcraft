//! Step 1: access points per pin `[@pao20, p. 3, Algorithm 1]`.
//!
//! For each pair of coordinate types in order of cost (the types of the second coordinate in the
//! outer loop, four per axis: on-track, half-track, shape centre, enclosure boundary), all points
//! of that pair on the pin are tried. A point is valid when a via has an exit: the via and a wire
//! of three widths of its top layer leaving the pad in at least one of four directions break no
//! rule against the shapes of the frame (the stub is a test of the point, not part of the pair
//! check of two points), or when a planar stub on a layer in the routing range breaks none. The
//! search ends after the first pair at which the pin has `k` valid points (the larger of the
//! published count and the candidate count), so a larger pin may get more than `k`. Pin layers
//! are tried from the lowest. A pin of a cell that is no block takes the on-track type only for
//! the second coordinate when the next routing layer holds its wires on its tracks. `POINT_CAP` bounds a pin with thousands of track crossings.
//!
//! A pin with `VIAINPINONLY` takes no planar stub, and a via only when it lands on a layer of
//! the range, one of its cuts is inside the shapes of the pin below it
//! ([`sc_drc::via_in_pin::cut_inside`]) and it does not land on a shape of the pin.

use std::collections::BTreeMap;

use craft_core::geom::{Dbu, Rect};
use sc_drc::antenna::union::touches;
use sc_drc::via_in_pin::cut_inside;

use super::data::{AccessPoint, NO_VIA, PinFailure};
use super::geom::shift;
use super::model::{AccessVia, LayerClass};
use super::rules::{Hit, Item};
use super::unique::{Frame, Prep};

/// The most points of one pin: a macro pin crossed by thousands of tracks needs no more.
pub(crate) const POINT_CAP: usize = 64;

/// Planar directions in [`AccessPoint::dirs`].
pub const DIR_EAST: u8 = 1;
/// West.
pub const DIR_WEST: u8 = 2;
/// North.
pub const DIR_NORTH: u8 = 4;
/// South.
pub const DIR_SOUTH: u8 = 8;

/// The points of all pins of a frame.
#[allow(clippy::struct_field_names, reason = "the points are what this holds")]
pub(crate) struct Points {
    /// Per pin (with one extra at the end) the start of its points.
    pub pin_off: Vec<u32>,
    /// The points.
    pub points: Vec<AccessPoint>,
    /// The signal pins without a point.
    pub failures: Vec<PinFailure>,
}

/// `v` of a frame whose corner is `off` past the manufacturing grid, snapped down so that the
/// design coordinate is on the grid.
fn snap(v: Dbu, (grid, off): (Dbu, Dbu)) -> Dbu {
    let g = grid.max(1);
    (v + off).div_euclid(g) * g - off
}

/// The coordinates of type `t` on `lo..=hi` along one axis. `tracks` are the track positions over
/// a range wider than the pin by one track on both sides. Type 3 is the enclosure boundary, from
/// the box sides of the vias (below and above the via origin) on this axis.
fn coords(
    t: u8,
    lo: Dbu,
    hi: Dbu,
    tracks: &[Dbu],
    grid: (Dbu, Dbu),
    via_sides: &[(Dbu, Dbu)],
    out: &mut Vec<Dbu>,
) {
    out.clear();
    match t {
        0 => out.extend(tracks.iter().copied().filter(|&v| lo <= v && v <= hi)),
        1 => {
            for w in tracks.windows(2) {
                let m = snap(w[0] + (w[1] - w[0]) / 2, grid);
                if lo <= m && m <= hi {
                    out.push(m);
                }
            }
        }
        2 => {
            // A span that touches two tracks has on-track points; no centre [@pao20, p. 2].
            let touching = tracks.iter().filter(|&&v| lo <= v && v <= hi).count();
            if touching < 2 {
                out.push(snap(lo + (hi - lo) / 2, grid));
            }
        }
        _ => {
            for &(down, up) in via_sides {
                let a = snap(lo - down, grid);
                if lo <= a && a <= hi {
                    out.push(a);
                }
                let b = snap(hi - up, grid);
                if lo <= b && b <= hi {
                    out.push(b);
                }
            }
        }
    }
    out.sort_unstable();
    out.dedup();
}

/// A helper that runs the checks of one frame.
pub(crate) struct Checker<'a, 'b> {
    pub prep: &'a Prep<'b>,
    pub frame: &'a Frame,
    pub items: Vec<Item>,
}

impl Checker<'_, '_> {
    /// The first broken rule when `via` is dropped at `(x, y)` for pin `owner`.
    pub(crate) fn check_via(&mut self, via: &AccessVia, x: Dbu, y: Dbu, owner: u32) -> Option<Hit> {
        self.items.clear();
        for p in &via.pieces {
            let rect = shift(p.rect, x, y);
            self.items.push(Item {
                layer: p.layer,
                owner,
                rect,
                routed: true,
            });
            self.frame
                .near(self.prep.rules, p.layer, rect, |_| true, &mut self.items);
        }
        self.items.sort_unstable();
        self.items.dedup();
        self.prep.rules.first_violation(&self.items)
    }

    /// The first broken rule when `via` is dropped at `(x, y)` for pin `owner` and a wire of the
    /// default width of its top layer leaves the pad in `dir`, three widths long: the exit stub
    /// that makes the via a point a route can use `[@tritonroute21, ms p. 5]`.
    fn check_exit(&mut self, via: &AccessVia, x: Dbu, y: Dbu, dir: u8, owner: u32) -> Option<Hit> {
        let top = via.top;
        let width = self.prep.input.layers.get(usize::from(top))?.width;
        let rect = stub_len(self.prep, top, x, y, dir, 3 * width);
        self.items.clear();
        for p in &via.pieces {
            let r = shift(p.rect, x, y);
            self.items.push(Item {
                layer: p.layer,
                owner,
                rect: r,
                routed: true,
            });
            self.frame
                .near(self.prep.rules, p.layer, r, |_| true, &mut self.items);
        }
        self.items.push(Item {
            layer: top,
            owner,
            rect,
            routed: true,
        });
        self.frame
            .near(self.prep.rules, top, rect, |_| true, &mut self.items);
        self.items.sort_unstable();
        self.items.dedup();
        self.prep.rules.first_violation(&self.items)
    }

    /// The first broken rule for a stub of the default width from `(x, y)` in `dir`.
    fn check_stub(&mut self, layer: u16, x: Dbu, y: Dbu, dir: u8, owner: u32) -> Option<Hit> {
        let rect = stub(self.prep, layer, x, y, dir);
        self.items.clear();
        self.items.push(Item {
            layer,
            owner,
            rect,
            routed: true,
        });
        self.frame
            .near(self.prep.rules, layer, rect, |_| true, &mut self.items);
        self.items.sort_unstable();
        self.items.dedup();
        self.prep.rules.first_violation(&self.items)
    }
}

/// The stub of `dir` from a point: the default width, one pitch of the layer long.
pub(crate) fn stub(prep: &Prep<'_>, layer: u16, x: Dbu, y: Dbu, dir: u8) -> Rect {
    let l = &prep.input.layers[usize::from(layer)];
    let half = l.width / 2;
    let len = l
        .x_tracks
        .iter()
        .chain(&l.y_tracks)
        .map(|p| p.step)
        .filter(|&s| s > 0)
        .min()
        .unwrap_or(l.width.max(1));
    let (lx, ly, hx, hy) = match dir {
        DIR_EAST => (x, y - half, x + len, y + half),
        DIR_WEST => (x - len, y - half, x, y + half),
        DIR_NORTH => (x - half, y, x + half, y + len),
        _ => (x - half, y - len, x + half, y),
    };
    Rect::new(
        craft_core::geom::Point { x: lx, y: ly },
        craft_core::geom::Point { x: hx, y: hy },
    )
}

/// The stub of `dir` from a point, `len` long: the default width of `layer`.
pub(crate) fn stub_len(prep: &Prep<'_>, layer: u16, x: Dbu, y: Dbu, dir: u8, len: Dbu) -> Rect {
    let half = prep.input.layers[usize::from(layer)].width / 2;
    let (lx, ly, hx, hy) = match dir {
        DIR_EAST => (x, y - half, x + len, y + half),
        DIR_WEST => (x - len, y - half, x, y + half),
        DIR_NORTH => (x - half, y, x + half, y + len),
        _ => (x - half, y - len, x + half, y),
    };
    Rect::new(
        craft_core::geom::Point { x: lx, y: ly },
        craft_core::geom::Point { x: hx, y: hy },
    )
}

/// The points of every signal pin of `frame`.
pub(crate) fn generate(prep: &Prep<'_>, frame: &Frame, k: usize) -> Points {
    let mut ck = Checker {
        prep,
        frame,
        items: Vec::with_capacity(32),
    };
    let mut out = Points {
        pin_off: Vec::with_capacity(frame.pins.len() + 1),
        points: Vec::new(),
        failures: Vec::new(),
    };
    out.pin_off.push(0);
    for (i, pin) in frame.pins.iter().enumerate() {
        if pin.signal {
            let start = out.points.len();
            let reason = pin_points(&mut ck, i, k, &mut out.points);
            if out.points.len() == start {
                out.failures.push(PinFailure {
                    pin: u16::try_from(i).unwrap_or(u16::MAX),
                    reason,
                });
            }
        }
        out.pin_off
            .push(u32::try_from(out.points.len()).unwrap_or(u32::MAX));
    }
    out
}

fn rule_index(h: Hit) -> u8 {
    let i = sc_drc::Rule::ALL.iter().position(|&r| r == h.rule);
    i.and_then(|i| u8::try_from(i).ok()).unwrap_or(u8::MAX)
}

/// Why a pin has no point.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Reason {
    /// The pin has no shape on a layer a wire or a via of the routing range can reach.
    NoLayer,
    /// A layer of the pin has no point of any coordinate type on the pin.
    NoCoordinate {
        /// The pin layer.
        layer: u16,
    },
    /// Every via and stub at every coordinate broke a rule; the most frequent one.
    Rule {
        /// The rule, an index into `sc_drc::Rule::ALL`.
        rule: u8,
        /// The layer it was found on.
        layer: u16,
        /// The coordinates tried.
        tried: u32,
    },
    /// Every point of the pin is blocked by a fixed shape near this instance.
    Blocked,
    /// A pin that is reached by a via inside it only, and no via with a cut inside it was free
    /// of violations.
    NoCutInside {
        /// The pin layer.
        layer: u16,
        /// The coordinates tried.
        tried: u32,
    },
}

fn pin_points(ck: &mut Checker<'_, '_>, i: usize, k: usize, out: &mut Vec<AccessPoint>) -> Reason {
    let prep = ck.prep;
    let input = prep.input;
    let owner = u32::try_from(i).unwrap_or(u32::MAX);
    let start = out.len();
    let mut hits: BTreeMap<(u8, u16), u32> = BTreeMap::new();
    let mut tried = 0u32;
    // The vias left out because no cut of theirs is inside a pin that asks for one.
    let mut outside = 0u32;
    let mut reason = Reason::NoLayer;
    let (mut xs, mut ys) = (Vec::new(), Vec::new());
    let frame = ck.frame;
    let via_only = frame.pins[i].via_only;
    for (layer, rects) in &frame.pins[i].layers {
        let layer = *layer;
        let Some(info) = input.layers.get(usize::from(layer)) else {
            continue;
        };
        if info.class != LayerClass::Routing {
            continue;
        }
        let vias = &prep.via_lists[usize::from(layer)];
        let planar = !via_only && layer >= input.min_layer && layer <= input.max_layer;
        if vias.is_empty() && !planar {
            continue;
        }
        if matches!(reason, Reason::NoLayer) {
            reason = Reason::NoCoordinate { layer };
        }
        let axes = prep.axes[usize::from(layer)];
        let mut sides_x: Vec<(Dbu, Dbu)> = Vec::new();
        let mut sides_y: Vec<(Dbu, Dbu)> = Vec::new();
        for &v in vias {
            if let Some(b) = input.vias[v as usize].box_on(layer) {
                sides_x.push((b.lo.x, b.hi.x));
                sides_y.push((b.lo.y, b.hi.y));
            }
        }
        let x_info = &input.layers[usize::from(axes.x_src)];
        let y_info = &input.layers[usize::from(axes.y_src)];
        let mut seen: Vec<(Dbu, Dbu)> = Vec::new();
        // A pin of a cell that is no block gets no point whose via would land off the tracks of
        // the next routing layer when that layer holds its wires on its tracks
        // (`LEF58_RIGHTWAYONGRIDONLY`): only on-track coordinates of the second axis, as the
        // reference generator of access points (`OnlyAllowOnGridAccess`).
        let on_tracks_only = !frame.block
            && input.layers[usize::from(layer) + 1..]
                .iter()
                .find(|l| l.class == LayerClass::Routing)
                .is_some_and(|l| l.on_grid);
        for t1 in 0u8..if on_tracks_only { 1 } else { 4 } {
            for t0 in 0u8..4 {
                let (tx, ty) = if axes.t0_is_y { (t1, t0) } else { (t0, t1) };
                let mut cands: Vec<(Dbu, Dbu)> = Vec::new();
                for r in rects {
                    let margin = |l: &super::model::AccessLayer, is_x: bool| {
                        let p = if is_x { &l.x_tracks } else { &l.y_tracks };
                        p.iter().map(|q| q.step).max().unwrap_or(0).max(1)
                    };
                    let (mx, my) = (margin(x_info, true), margin(y_info, false));
                    let tracks_x = frame.tracks(x_info, true, r.lo.x - mx, r.hi.x + mx);
                    let tracks_y = frame.tracks(y_info, false, r.lo.y - my, r.hi.y + my);
                    let g = input.grid.max(1);
                    let (gx, gy) = ((g, frame.at.x.rem_euclid(g)), (g, frame.at.y.rem_euclid(g)));
                    coords(tx, r.lo.x, r.hi.x, &tracks_x, gx, &sides_x, &mut xs);
                    coords(ty, r.lo.y, r.hi.y, &tracks_y, gy, &sides_y, &mut ys);
                    for &x in &xs {
                        for &y in &ys {
                            cands.push((x, y));
                        }
                    }
                }
                cands.sort_unstable();
                cands.dedup();
                for (x, y) in cands {
                    if seen.contains(&(x, y)) {
                        continue;
                    }
                    seen.push((x, y));
                    tried += 1;
                    let at = Candidate {
                        layer,
                        x,
                        y,
                        owner,
                        t0,
                        t1,
                        planar,
                    };
                    if let Some(p) = try_point(ck, at, &mut hits, &mut outside) {
                        out.push(p);
                        if out.len() - start >= POINT_CAP {
                            return reason;
                        }
                    }
                }
                if out.len() - start >= k {
                    return reason;
                }
            }
        }
    }
    why_none(reason, &hits, tried, via_only.then_some(outside))
}

/// Why a pin has no point after `tried` coordinates: `hits` the broken rules, and for a pin
/// reached by a via only `outside` the vias left out for their cut.
fn why_none(
    reason: Reason,
    hits: &BTreeMap<(u8, u16), u32>,
    tried: u32,
    outside: Option<u32>,
) -> Reason {
    let most = hits
        .iter()
        .max_by_key(|(key, n)| (**n, std::cmp::Reverse(**key)));
    if tried > 0
        && outside.is_some_and(|o| most.is_none_or(|(_, &n)| n <= o))
        && let Reason::NoCoordinate { layer } = reason
    {
        return Reason::NoCutInside { layer, tried };
    }
    if tried > 0
        && let Some((&(rule, layer), _)) = most
    {
        return Reason::Rule { rule, layer, tried };
    }
    reason
}

/// One coordinate tried for a pin.
#[derive(Clone, Copy)]
struct Candidate {
    layer: u16,
    x: Dbu,
    y: Dbu,
    owner: u32,
    /// The coordinate types.
    t0: u8,
    t1: u8,
    /// The pin may be reached by a wire on its layer.
    planar: bool,
}

/// True when via `def` at `(x, y)` lands on a layer of the range, has a cut inside the shapes
/// of pin `pin` on its lower layer, and its upper pad meets no shape of the pin: a pin with
/// shapes on both layers is reached from the upper one, else the route would stand on the pin's
/// own shape with a via there, on whatever tracks, and could go on by no wire.
fn lands_inside(prep: &Prep<'_>, frame: &Frame, pin: u32, def: &AccessVia, x: Dbu, y: Dbu) -> bool {
    let input = prep.input;
    if def.top < input.min_layer || def.top > input.max_layer {
        return false;
    }
    let Some(pin) = frame.pins.get(pin as usize) else {
        return false;
    };
    let rects = |layer: u16| {
        pin.layers
            .iter()
            .filter(move |(l, _)| *l == layer)
            .flat_map(|(_, r)| r.iter().copied())
    };
    let meets_top = def.box_on(def.top).is_some_and(|pad| {
        let pad = shift(pad, x, y);
        rects(def.top).any(|r| touches(pad, r))
    });
    if meets_top {
        return false;
    }
    let width = input.layers[usize::from(def.bottom)].min_width;
    let below: Vec<Rect> = rects(def.bottom).collect();
    def.pieces
        .iter()
        .filter(|p| p.layer == def.cut)
        .any(|p| cut_inside(shift(p.rect, x, y), width, &below))
}

fn try_point(
    ck: &mut Checker<'_, '_>,
    at: Candidate,
    hits: &mut BTreeMap<(u8, u16), u32>,
    outside: &mut u32,
) -> Option<AccessPoint> {
    let Candidate {
        layer,
        x,
        y,
        owner,
        t0,
        t1,
        planar,
    } = at;
    let prep = ck.prep;
    let (mut via, mut mask) = (NO_VIA, 0u32);
    for (bit, &v) in prep.via_lists[usize::from(layer)].iter().enumerate() {
        let def = &prep.input.vias[v as usize];
        if ck.frame.pins[owner as usize].via_only && !lands_inside(prep, ck.frame, owner, def, x, y)
        {
            *outside += 1;
            continue;
        }
        let mut broken = ck.check_via(def, x, y, owner);
        if broken.is_none() {
            // The point is valid when a wire can leave the pad in at least one direction.
            for d in [DIR_EAST, DIR_WEST, DIR_NORTH, DIR_SOUTH] {
                broken = ck.check_exit(def, x, y, d, owner);
                if broken.is_none() {
                    break;
                }
            }
        }
        match broken {
            None => {
                mask |= 1u32 << bit;
                if via == NO_VIA {
                    via = u16::try_from(v).unwrap_or(NO_VIA);
                }
            }
            Some(h) => *hits.entry((rule_index(h), h.layer)).or_insert(0) += 1,
        }
    }
    let mut dirs = 0u8;
    if planar {
        // On a layer that holds its wires on the tracks, a point off the tracks of the layer
        // takes no wire along the preferred direction (`LEF58_RIGHTWAYONGRIDONLY`, as the
        // reference generator); the router steps along no such line either.
        let info = &prep.input.layers[usize::from(layer)];
        let along = match info.horizontal {
            Some(true) => DIR_EAST | DIR_WEST,
            Some(false) => DIR_NORTH | DIR_SOUTH,
            None => 0,
        };
        let skip = if info.on_grid && t0 != 0 { along } else { 0 };
        for d in [DIR_EAST, DIR_WEST, DIR_NORTH, DIR_SOUTH] {
            if d & skip != 0 {
                continue;
            }
            match ck.check_stub(layer, x, y, d, owner) {
                None => dirs |= d,
                Some(h) => *hits.entry((rule_index(h), h.layer)).or_insert(0) += 1,
            }
        }
    }
    (mask != 0 || dirs != 0).then_some(AccessPoint {
        x,
        y,
        layer,
        via,
        vias: mask,
        t0,
        t1,
        dirs,
    })
}
