//! ECO routing: the repair started from the routed metal of a design, in which some nets
//! changed (a pin added or removed, a cell moved, a net new).
//!
//! The reference reads the routing of the database as the initial routing of each net and, in its
//! first iterations, routes only the nets that have none and keeps the others (`RipUpMode::INCR`
//! of `FlexDR.cpp`, `FlexDRWorker::initNets` in `OpenROAD` at the pinned commit; key
//! `openroad-drt-dr`); the violations that remain are the markers of the later rows. The same
//! split is made here:
//!
//! - `plan` finds the changed nets from the metal: a net with a pin that no access via of the
//!   metal reaches, a net whose pins the metal does not join, a net with metal that joins none of
//!   its pins, a net with no metal. Their metal is dropped; every other net keeps its metal
//!   shape by shape, with the pin points it ends at.
//! - The guide of each net is the `GCell`s of its metal, with an L of guide from each pin off it
//!   (`prep::guide_of`); a net with no metal gets the tree of [`crate::guide_tree`] in the box
//!   of its pins.
//! - Row 0 routes the changed nets only, in the clips their guides meet, with the track
//!   assignment of those nets only. Rows 1 and 2 (rip up every net of a clip) do not run, the
//!   later rows run as in a full route: the violations of the metal now, wherever they are,
//!   start their clips. A violation of a moved cell with a wire is such a marker.
//!
//! **Cost.** One pass over the design builds the shapes and checks every tile once; the search
//! work is that of the clips that meet a changed net or a violation. The passes over the nets
//! (plan, guides, tidy) run in chunks in parallel and read each net alone.

use craft_core::geom::{Point, Rect};

use super::graph::Kit;
use super::prep::cell_of;
use super::{
    DetailedInput, DetailedResult, GGuideVia, GWire, RoutedNet, RoutedVia, RoutedWire, Terminal,
    connected, has_dangling, has_set,
};
use crate::guide_tree::{CellRect, region_tree};
use craft_api::diag::Diagnostic;
use sc_drc::Store;

/// The metal an ECO starts from.
pub struct Start<'a> {
    /// The routed metal of each net of the input, in order: what the design holds.
    pub metal: &'a [RoutedNet],
    /// The violations the design had before the change: the repair ends when no changed net
    /// is open and no more are left (0: when none is left).
    pub allowed: u64,
}

/// Why a net is routed again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    /// The net has no metal and two pins or more.
    New,
    /// A pin of the net has no access via in the metal, or the metal does not join its pins.
    OpenPin,
    /// The net has metal that joins none of its pins.
    Dangling,
    /// The net gained a pin (or has one that its metal does not reach) and its metal joins the
    /// others: the metal stays and the clips join the open pin to it.
    NewPin,
}

/// What an ECO found and did.
#[derive(Clone, Debug, Default)]
pub struct EcoReport {
    /// The nets found changed, by index into the input, ascending, with the reason.
    pub changed: Vec<(u32, Why)>,
    /// The nets whose metal differs from the start, by index into the input, ascending.
    pub rerouted: Vec<u32>,
    /// The nets of [`Why::NewPin`] whose window failed: they lost all their metal and were routed
    /// again as nets with no metal, by index into the input, ascending.
    pub fell_back: Vec<u32>,
    /// The held nets (`DetailedNet::id`, ascending) whose held metal is not whole at the end or
    /// has a hop end with no metal of the net on its lower layer: the hold failed there.
    pub held_open: Vec<u32>,
    /// The held nets (`DetailedNet::id`, ascending) with a dead hop on a loop, each with the
    /// held metal it keeps: no path between the pins uses the hop, so it was taken out as a
    /// whole with the metal that hung on it alone, and its hold is released. The other hops of
    /// the net stay held.
    pub held_released: Vec<(u32, RoutedNet)>,
}

/// The result of [`route_eco`].
#[derive(Debug)]
pub struct EcoResult {
    /// The routes of every net, the opens and the repair, as for a full route.
    pub result: DetailedResult,
    /// The changed and the rerouted nets.
    pub report: EcoReport,
}

/// What the pass keeps of the plan.
pub(super) struct Plan {
    /// The input with the guide of every net made from its metal.
    pub input: DetailedInput,
    /// The nets routed again by row 0.
    pub changed: Vec<bool>,
    pub why: Vec<(u32, Why)>,
    /// The terminals of the nets whose pins end at another point than the first one (empty for
    /// the others).
    pub terms: Vec<Vec<Terminal>>,
    /// The routes the repair starts from.
    pub routes: Vec<RoutedNet>,
    /// The nets that keep their metal and join an open pin to it ([`Why::NewPin`]).
    pub local: Vec<bool>,
    /// Per net of `local` the indexes of its open pins (empty for the others).
    pub open: Vec<Vec<u32>>,
}

/// Nets per task.
const GRAIN: usize = 1 << 9;
/// The `GCell`s the box of the pins of a net with no metal grows by, for its guide.
const MARGIN: u16 = 2;

/// The terminals of net `k` at the points the metal ends its pins at: of each pin the first
/// point (the preferred one, then the others) whose access via the metal holds, or the preferred
/// point of a pin on metal. `None` when a pin has no such point.
fn resolve_pins(
    kit: &Kit<'_>,
    input: &DetailedInput,
    k: usize,
    metal: &RoutedNet,
) -> Vec<Option<Terminal>> {
    let net = &input.nets[k];
    let mut vias: Vec<(u32, i32, i32)> =
        metal.vias.iter().map(|v| (v.via, v.at.x, v.at.y)).collect();
    vias.sort_unstable();
    // A planar point is reached when a wire of its layer or the pad of a via on it covers it.
    let covered = |t: &Terminal| {
        let on_wire = metal.wires.iter().any(|w| {
            let hw = kit.layers[usize::from(w.layer)].width / 2;
            w.layer == t.layer
                && (w.a.x.min(w.b.x) - hw..=w.a.x.max(w.b.x) + hw).contains(&t.at.x)
                && (w.a.y.min(w.b.y) - hw..=w.a.y.max(w.b.y) + hw).contains(&t.at.y)
        });
        let lib = kit.layers[usize::from(t.layer)].lib;
        on_wire
            || metal.vias.iter().any(|v| {
                super::window::via_pad(input, v.via, lib, v.at).is_some_and(|pad| {
                    pad.lo.x <= t.at.x
                        && t.at.x <= pad.hi.x
                        && pad.lo.y <= t.at.y
                        && t.at.y <= pad.hi.y
                })
            })
    };
    let has = |t: &Terminal| match t.via {
        Some(v) => vias.binary_search(&(v, t.at.x, t.at.y)).is_ok(),
        None => covered(t),
    };
    net.terminals
        .iter()
        .enumerate()
        .map(|(p, first)| {
            let found = std::iter::once(first)
                .chain(net.alts.get(p).into_iter().flatten())
                .find(|t| has(t))
                .copied();
            // A pin that no wire or via pad of the metal covers is open: it has no point.
            found
        })
        .collect()
}
/// `metal` without the access vias that serve no pin of net `k` (the pin they served is gone or
/// moved) and without the shapes that join none of `terminals`.
fn pruned(
    kit: &Kit<'_>,
    input: &DetailedInput,
    k: usize,
    terminals: &[Terminal],
    metal: &RoutedNet,
) -> RoutedNet {
    let net = &input.nets[k];
    let mut points: Vec<(u32, i32, i32)> = net
        .terminals
        .iter()
        .chain(net.alts.iter().flatten())
        .filter_map(|t| t.via.map(|v| (v, t.at.x, t.at.y)))
        .collect();
    points.sort_unstable();
    let mut r = metal.clone();
    r.vias.retain(|v| {
        let below = !kit
            .layers
            .iter()
            .any(|l| l.lib == input.vias[v.via as usize].bottom);
        !below || points.binary_search(&(v.via, v.at.x, v.at.y)).is_ok()
    });
    super::prune_unjoined(kit, input, terminals, &r)
}

/// `pruned` of net `k` without the branches that end in no pin (`loops::trim_dead_ends`; held
/// metal stays), keeping the metal up to the point nearest to each pin of `reach`. A net the ECO
/// does not change never comes here.
fn trimmed(
    kit: &Kit<'_>,
    input: &DetailedInput,
    k: usize,
    terminals: &[Terminal],
    reach: &[Terminal],
    metal: &RoutedNet,
) -> RoutedNet {
    let p = pruned(kit, input, k, terminals, metal);
    super::loops::trim_dead_ends(
        kit,
        input,
        terminals,
        reach,
        &p,
        input.held.of(input.nets[k].id),
    )
    .unwrap_or(p)
}

/// True when the metal of net `k` holds an access via, a via that starts below the routing
/// layers, at no point of a pin of the net: the pin it served is gone from the net.
fn orphan_access(kit: &Kit<'_>, input: &DetailedInput, k: usize, metal: &RoutedNet) -> bool {
    let net = &input.nets[k];
    let mut points: Vec<(u32, i32, i32)> = net
        .terminals
        .iter()
        .chain(net.alts.iter().flatten())
        .filter_map(|t| t.via.map(|v| (v, t.at.x, t.at.y)))
        .collect();
    points.sort_unstable();
    metal.vias.iter().any(|v| {
        let below = !kit
            .layers
            .iter()
            .any(|l| l.lib == input.vias[v.via as usize].bottom);
        below && points.binary_search(&(v.via, v.at.x, v.at.y)).is_err()
    })
}

/// The layer next to `l` (above it, else below it) that runs the other way.
fn other_direction(kit: &Kit<'_>, l: usize) -> Option<u8> {
    let h = kit.layers[l].horizontal;
    [l + 1, l.wrapping_sub(1)]
        .into_iter()
        .find(|&m| m < kit.layers.len() && kit.layers[m].horizontal != h)
        .map(|m| m as u8)
}

/// The guide of net `k`: the `GCell`s of its metal, or the tree in the box of its pins.
fn guide_of_metal(
    kit: &Kit<'_>,
    input: &DetailedInput,
    k: usize,
    metal: &RoutedNet,
) -> (Vec<GWire>, Vec<GGuideVia>) {
    let mut wires: Vec<GWire> = Vec::new();
    let mut vias: Vec<GGuideVia> = Vec::new();
    for w in &metal.wires {
        let horizontal = kit.layers[usize::from(w.layer)].horizontal;
        let (ax, ay) = (cell_of(kit.xs, w.a.x), cell_of(kit.ys, w.a.y));
        let (bx, by) = (cell_of(kit.xs, w.b.x), cell_of(kit.ys, w.b.y));
        let along_x = w.a.y == w.b.y;
        match (horizontal, along_x) {
            (true, true) => wires.push((w.layer, ay, ax.min(bx), ax.max(bx))),
            (false, false) => wires.push((w.layer, ax, ay.min(by), ay.max(by))),
            // A step against the direction of its layer: one run per cell it crosses, and the
            // same crossing as a run in the direction of the next layer. The track assignment
            // and the clips join guide cells by runs in the direction of a layer; cells that
            // only a step against it joins would be two parts, and no wire would cross between
            // them.
            (true, false) => {
                wires.extend((ay.min(by)..=ay.max(by)).map(|c| (w.layer, c, ax, ax)));
                if let Some(m) = other_direction(kit, usize::from(w.layer)) {
                    wires.push((m, ax, ay.min(by), ay.max(by)));
                }
            }
            (false, true) => {
                wires.extend((ax.min(bx)..=ax.max(bx)).map(|c| (w.layer, c, ay, ay)));
                if let Some(m) = other_direction(kit, usize::from(w.layer)) {
                    wires.push((m, ay, ax.min(bx), ax.max(bx)));
                }
            }
        }
    }
    for v in &metal.vias {
        let via = &input.vias[v.via as usize];
        if let Some(l) = kit.layers.iter().position(|x| x.lib == via.bottom)
            && l + 1 < kit.layers.len()
        {
            vias.push((l as u8, cell_of(kit.xs, v.at.x), cell_of(kit.ys, v.at.y)));
        }
    }
    if !wires.is_empty() || !vias.is_empty() {
        return (wires, vias);
    }
    // No metal: the tree of the pins inside their box on every layer.
    let pins: Vec<(u16, u16)> = input.nets[k]
        .terminals
        .iter()
        .map(|t| (cell_of(kit.xs, t.at.x), cell_of(kit.ys, t.at.y)))
        .collect();
    let (Some(x0), Some(x1), Some(y0), Some(y1)) = (
        pins.iter().map(|p| p.0).min(),
        pins.iter().map(|p| p.0).max(),
        pins.iter().map(|p| p.1).min(),
        pins.iter().map(|p| p.1).max(),
    ) else {
        return (wires, vias);
    };
    let (nx, ny) = (
        u16::try_from(kit.xs.len() - 1).unwrap_or(u16::MAX).max(1),
        u16::try_from(kit.ys.len() - 1).unwrap_or(u16::MAX).max(1),
    );
    let rects: Vec<CellRect> = (0..kit.layers.len())
        .map(|l| {
            (
                l as u8,
                x0.saturating_sub(MARGIN),
                x1.saturating_add(MARGIN).min(nx - 1),
                y0.saturating_sub(MARGIN),
                y1.saturating_add(MARGIN).min(ny - 1),
            )
        })
        .collect();
    let horizontal: Vec<bool> = kit.layers.iter().map(|l| l.horizontal).collect();
    let t = region_tree(&horizontal, &rects, &pins);
    (t.wires, t.vias)
}
/// What one net gives the plan.
struct One {
    why: Option<Why>,
    terms: Vec<Terminal>,
    guide: (Vec<GWire>, Vec<GGuideVia>),
    /// The metal the net starts from when it keeps any: its metal without the shapes that join
    /// no pin.
    keep: Option<RoutedNet>,
    /// The pins the kept metal does not reach.
    open: Vec<u32>,
}

/// The routes the repair starts from: the metal of the nets that stay, without the access vias
/// of the pins that have one point (the store holds those); a changed net starts with the
/// preferred via of each pin that has a set of points, and so does a net that keeps its metal
/// for each of its open pins.
fn start_routes(
    input: &DetailedInput,
    metal: &[RoutedNet],
    changed: &[bool],
    terms: &[Vec<Terminal>],
    kept: &[Option<RoutedNet>],
    open: &[Vec<u32>],
) -> Vec<RoutedNet> {
    let mut routes: Vec<RoutedNet> = Vec::with_capacity(metal.len());
    for (k, m) in metal.iter().enumerate() {
        let net = &input.nets[k];
        if changed[k] {
            let mut vias: Vec<RoutedVia> = net
                .terminals
                .iter()
                .enumerate()
                .filter(|&(p, _)| has_set(input, k, p))
                .filter_map(|(_, t)| t.via.map(|v| RoutedVia { via: v, at: t.at }))
                .collect();
            // A net that starts again keeps its held metal.
            let mut wires = Vec::new();
            if let Some(h) = input.held.of(net.id) {
                wires.extend(h.route.wires.iter().copied());
                vias.extend(h.route.vias.iter().copied());
                vias.sort_unstable();
                vias.dedup();
            }
            routes.push(RoutedNet { wires, vias });
            continue;
        }
        let now: &[Terminal] = if terms[k].is_empty() {
            &net.terminals
        } else {
            &terms[k]
        };
        let single: Vec<RoutedVia> = now
            .iter()
            .enumerate()
            .filter(|&(p, _)| !has_set(input, k, p))
            .filter_map(|(_, t)| t.via.map(|v| RoutedVia { via: v, at: t.at }))
            .collect();
        let mut r = kept[k].as_ref().unwrap_or(m).clone();
        r.vias.retain(|v| !single.contains(v));
        // The preferred access via of an open pin with a set of points: the clips of its window
        // route from it, as for a net with no metal.
        for &p in &open[k] {
            if has_set(input, k, p as usize)
                && let Some(v) = net.terminals[p as usize].via
            {
                r.vias.push(RoutedVia {
                    via: v,
                    at: net.terminals[p as usize].at,
                });
            }
        }
        routes.push(r);
    }
    routes
}

/// The classes of net `k` from its metal: why it is routed again, the metal it keeps and its
/// open pins.
fn judge(
    kit: &Kit<'_>,
    input: &DetailedInput,
    k: usize,
    m: &RoutedNet,
) -> (Option<Why>, Vec<Terminal>, Option<RoutedNet>, Vec<u32>) {
    let net = &input.nets[k];
    let real = net.terminals.len() >= 2;
    let bare = m.wires.is_empty() && m.vias.is_empty();
    // A net with fewer than two pins has nothing to join: wire left on it joins nothing.
    let stale = !real && orphan_access(kit, input, k, m);
    let pins = resolve_pins(kit, input, k, m);
    let Some(t) = pins.iter().copied().collect::<Option<Vec<Terminal>>>() else {
        // A pin the metal does not reach. When the metal joins the others and holds some, it
        // stays and the pin is joined to it; else the net starts again.
        let known: Vec<Terminal> = pins.iter().flatten().copied().collect();
        if real && !bare && !known.is_empty() {
            let missing: Vec<Terminal> = (0..pins.len())
                .filter(|&q| pins[q].is_none())
                .map(|q| net.terminals[q])
                .collect();
            let p = trimmed(kit, input, k, &known, &missing, m);
            if !(p.wires.is_empty() && p.vias.is_empty()) && connected(kit, input, &known, &p) {
                let open = (0..pins.len() as u32)
                    .filter(|&q| pins[q as usize].is_none())
                    .collect();
                let terms = pins
                    .iter()
                    .zip(&net.terminals)
                    .map(|(f, first)| f.unwrap_or(*first))
                    .collect();
                return (Some(Why::NewPin), terms, Some(p), open);
            }
        }
        let why = if !real {
            stale.then_some(Why::Dangling)
        } else if bare {
            Some(Why::New)
        } else {
            Some(Why::OpenPin)
        };
        return (why, net.terminals.clone(), None, Vec::new());
    };
    if !real {
        return (stale.then_some(Why::Dangling), t, None, Vec::new());
    }
    if !connected(kit, input, &t, m) {
        let why = if bare { Why::New } else { Why::OpenPin };
        return (Some(why), t, None, Vec::new());
    }
    if has_dangling(kit, input, &t, m) || orphan_access(kit, input, k, m) {
        // The metal that joins the pins stays, the rest goes.
        let p = trimmed(kit, input, k, &t, &[], m);
        if connected(kit, input, &t, &p) {
            return (Some(Why::Dangling), t, Some(p), Vec::new());
        }
        return (Some(Why::Dangling), t, None, Vec::new());
    }
    (None, t, None, Vec::new())
}

/// Finds the changed nets of `input` from `metal` and makes the start of the repair.
///
/// Parallel: nets in chunks, each net read alone. Memory: the clone of the input and the routes.
pub(super) fn plan(
    kit: &Kit<'_>,
    input: &DetailedInput,
    metal: &[RoutedNet],
    phases: &crate::access::Phased<'_>,
) -> Result<Plan, Diagnostic> {
    let n = input.nets.len();
    let chunks: Vec<(usize, usize)> = (0..n)
        .step_by(GRAIN)
        .map(|s| (s, (s + GRAIN).min(n)))
        .collect();
    let parts: Vec<Vec<One>> = phases.map("eco_plan", &chunks, |_, &(s, e)| {
        Ok((s..e)
            .map(|k| {
                let (why, terms, keep, open) = judge(kit, input, k, &metal[k]);
                // The guide of a changed net follows the metal it keeps, none when it starts
                // again: the track assignment would lay wires on the guide of metal that is gone.
                let bare = RoutedNet::default();
                let guide_metal = match (&keep, why) {
                    (Some(kept), _) => kept,
                    (None, Some(_)) => &bare,
                    (None, None) => &metal[k],
                };
                One {
                    why,
                    terms,
                    guide: guide_of_metal(kit, input, k, guide_metal),
                    keep,
                    open,
                }
            })
            .collect())
    })?;
    let mut input = input.clone();
    let mut changed = vec![false; n];
    let mut local = vec![false; n];
    let mut open: Vec<Vec<u32>> = vec![Vec::new(); n];
    let mut kept: Vec<Option<RoutedNet>> = vec![None; n];
    let mut why = Vec::new();
    let mut terms: Vec<Vec<Terminal>> = vec![Vec::new(); n];
    let mut k = 0usize;
    for part in parts {
        for one in part {
            let (wires, vias) = one.guide;
            input.nets[k].wires = wires;
            input.nets[k].vias = vias;
            if let Some(w) = one.why {
                why.push((k as u32, w));
                if one.keep.is_none() {
                    changed[k] = true;
                }
            }
            local[k] = !one.open.is_empty();
            open[k] = one.open;
            kept[k] = one.keep;
            if one.terms != input.nets[k].terminals && !changed[k] {
                terms[k] = one.terms;
            }
            k += 1;
        }
    }
    let routes = start_routes(&input, metal, &changed, &terms, &kept, &open);
    Ok(Plan {
        input,
        changed,
        why,
        terms,
        routes,
        local,
        open,
    })
}

/// `r` with the wires that lie on one line and touch or overlap made one, and the vias sorted:
/// the clips of the repair cut the wires they meet, so equal metal can come in other pieces.
fn merged(r: &RoutedNet) -> RoutedNet {
    // Key: layer, whether it runs along x, the line, then the span.
    let mut runs: Vec<(u8, bool, i32, i32, i32)> = Vec::new();
    let mut other: Vec<RoutedWire> = Vec::new();
    for w in &r.wires {
        if w.a.y == w.b.y {
            runs.push((w.layer, true, w.a.y, w.a.x.min(w.b.x), w.a.x.max(w.b.x)));
        } else if w.a.x == w.b.x {
            runs.push((w.layer, false, w.a.x, w.a.y.min(w.b.y), w.a.y.max(w.b.y)));
        } else {
            other.push(*w);
        }
    }
    runs.sort_unstable();
    let mut joined: Vec<(u8, bool, i32, i32, i32)> = Vec::new();
    for x in runs {
        if let Some(l) = joined.last_mut()
            && (l.0, l.1, l.2) == (x.0, x.1, x.2)
            && x.3 <= l.4
        {
            l.4 = l.4.max(x.4);
            continue;
        }
        joined.push(x);
    }
    let mut wires: Vec<RoutedWire> = joined
        .into_iter()
        .map(|(layer, along_x, line, lo, hi)| {
            let (a, b) = if along_x {
                (Point { x: lo, y: line }, Point { x: hi, y: line })
            } else {
                (Point { x: line, y: lo }, Point { x: line, y: hi })
            };
            RoutedWire { layer, a, b }
        })
        .collect();
    wires.extend(other);
    wires.sort_unstable();
    let mut vias = r.vias.clone();
    vias.sort_unstable();
    vias.dedup();
    RoutedNet { wires, vias }
}

/// The nets of `after` whose metal differs from `before`, ascending.
pub(super) fn differing(before: &[RoutedNet], after: &[RoutedNet]) -> Vec<u32> {
    (0..after.len())
        .filter(|&k| merged(&before[k]) != merged(&after[k]))
        .map(|k| k as u32)
        .collect()
}

/// Routes again the nets of `input` that `metal` does not serve, and repairs the violations of
/// the result, as [`super::route_rows`] does for a full route. `store` holds the fixed shapes and
/// the access vias of every pin, as for a full route, and no routed metal. The repair ends when no
/// changed net is open and the violations are no more than `allowed`, the count the design had
/// before the change (0 repairs every violation).
///
/// # Errors
/// As [`super::route`]; `RTE0043` when `metal` has not one entry per net of `input`.
pub fn route_eco(
    input: &DetailedInput,
    store: Store,
    metal: &[RoutedNet],
    allowed: u64,
    env: &super::RunEnv<'_>,
    on_iter: &mut dyn FnMut(&super::repair::IterDone<'_>),
) -> Result<EcoResult, Diagnostic> {
    if metal.len() != input.nets.len() {
        return Err(Diagnostic::new(
            crate::codes::SAVED_ROWS,
            format!(
                "the ECO cannot start: the metal has {} nets and the input {}",
                metal.len(),
                input.nets.len()
            ),
        ));
    }
    let (result, report) = super::route_inner(
        input,
        store,
        env,
        on_iter,
        &mut super::saved::RowIo::default(),
        Some(&Start { metal, allowed }),
    )?;
    Ok(EcoResult {
        result,
        report: report.unwrap_or_default(),
    })
}

/// A wire of the ECO tests and the caller: the layer and the two ends.
#[must_use]
pub fn wire(layer: u8, a: Point, b: Point) -> RoutedWire {
    RoutedWire { layer, a, b }
}

/// The box of two points, for the callers that find the clips of a net.
#[must_use]
pub fn bbox(a: Point, b: Point) -> Rect {
    Rect {
        lo: Point {
            x: a.x.min(b.x),
            y: a.y.min(b.y),
        },
        hi: Point {
            x: a.x.max(b.x),
            y: a.y.max(b.y),
        },
    }
}
