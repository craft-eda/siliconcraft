//! The antenna check of one net.
//!
//! Layers run bottom up over the routing and cut layers (the stack). Every shape of the net and
//! every shape of its cell pins is an element of a union-find with a dense local index
//! (elements sorted by stack position, then the pin nodes). On a layer the elements are joined
//! with the touching elements of the same layer and of the layer below when one is a cut and the
//! other metal; the shapes of one pin are joined through the pin node. After the unions of layer
//! `L` the elements of `L` that share a root are one piece of the partial net at `L`. A piece
//! is checked for an oxide model when a gate pin of the model is in its root; the pins of a
//! root are its gates, and the pieces of `L` that reach one gate through lower layers are one
//! piece (their areas add).
//!
//! Per piece and model: factor times the exact union area on `L` plus the partial areas of the
//! pins in the root, over their gate area at or below `L`; the side area is the perimeter of the
//! union times the layer thickness; the diffusion area is the sum of the diffusion areas of the
//! pins at or below `L`. The cumulative ratios add, per gate, the partial ratios of its pieces
//! up the stack, as the reference checker does; a pin's `MAX*CAR` values enter as the damage
//! of the macro's own metal.
//!
//! Memory per net: its elements, pins and pieces times the layers it uses, so a task holds at
//! most the largest net of its range.

use sc_core::geom::Rect;
use sc_db::library::PinAntenna;

use super::tech::{AntennaTech, ModelRule, at_or_below, on_layer, ratio_on_layer};
use super::union::{measure, pairs_between, pairs_within};

/// A cell pin of a net.
#[derive(Clone, Copy, Debug)]
pub struct PinRef<'a> {
    /// The instance row.
    pub inst: u32,
    /// The index of the pin in its master.
    pub pin: u16,
    /// The antenna data of the master pin.
    pub antenna: &'a PinAntenna,
    /// True for an input pin (the only pins that are gates).
    pub input: bool,
    /// The range of its shapes in [`NetInput::pin_shapes`].
    pub shapes: (u32, u32),
}

/// The shapes and pins of one net.
#[derive(Clone, Copy, Debug)]
pub struct NetInput<'a> {
    /// The net row.
    pub net: u32,
    /// The metal and cut shapes of the regular wiring: library layer and rectangle.
    pub wires: &'a [(u16, Rect)],
    /// The cell pins.
    pub pins: &'a [PinRef<'a>],
    /// The placed shapes of the pins on library layers.
    pub pin_shapes: &'a [(u16, Rect)],
}

/// An actual ratio against its limit; a limit of 0 is no limit.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ratio {
    /// The ratio of the net.
    pub actual: f64,
    /// The limit, 0 for none.
    pub limit: f64,
}

impl Ratio {
    /// True when there is a limit and the ratio is above it.
    #[must_use]
    pub fn violated(&self) -> bool {
        self.limit != 0.0 && self.actual > self.limit
    }

    /// The ratio over the limit, 0 without a limit.
    #[must_use]
    pub fn excess(&self) -> f64 {
        if self.limit == 0.0 {
            0.0
        } else {
            self.actual / self.limit
        }
    }
}

/// The ratios of one gate on one layer under one oxide model.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Row {
    /// The net row.
    pub net: u32,
    /// The library layer.
    pub layer: u16,
    /// The oxide model.
    pub oxide: u8,
    /// The instance row of the gate.
    pub inst: u32,
    /// The index of the pin in its master.
    pub pin: u16,
    /// The gate area of the partial net in square microns.
    pub gate_um2: f64,
    /// The diffusion area of the partial net in square microns.
    pub diff_um2: f64,
    /// The partial area ratio.
    pub par: Ratio,
    /// The partial side area ratio; `None` on a cut layer and on a layer without thickness.
    pub psr: Option<Ratio>,
    /// The cumulative area ratio.
    pub car: Ratio,
    /// The cumulative side area ratio; `None` as `psr`.
    pub csr: Option<Ratio>,
}

impl Row {
    /// True when any of the four ratios is over its limit.
    #[must_use]
    pub fn violated(&self) -> bool {
        self.par.violated()
            || self.car.violated()
            || self.psr.is_some_and(|r| r.violated())
            || self.csr.is_some_and(|r| r.violated())
    }
}

/// What a net adds up to besides its rows.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct NetStats {
    /// True when the net has a gate at some layer.
    pub has_gate: bool,
    /// The input pins of the net with no gate area under any model.
    pub inputs_without_gate: u32,
    /// The first of them: instance row and pin index.
    pub first_without_gate: Option<(u32, u16)>,
}

#[derive(Clone, Copy, Default)]
#[allow(
    clippy::struct_field_names,
    reason = "the names of the reference checker"
)]
struct Par {
    par: f64,
    psr: f64,
    diff_par: f64,
    diff_psr: f64,
}

/// The partial ratios of a piece (`calculateWirePar` and `calculateViaPar` of the reference).
fn partial(rule: &ModelRule, cut: bool, (area, side): (f64, f64), (gate, diff): (f64, f64)) -> Par {
    let reduce = rule.reduce.at_or(diff, 1.0);
    let protect = rule.plus_diff * diff;
    let none = diff == 0.0;
    match (cut, none) {
        (true, true) => Par {
            par: rule.cut_factor * area / gate,
            diff_par: rule.cut_factor * area * reduce / gate,
            ..Par::default()
        },
        (true, false) => Par {
            par: rule.diff_cut_factor * area / gate,
            diff_par: (rule.diff_cut_factor * area * reduce - rule.minus_diff * diff)
                / (gate + protect),
            ..Par::default()
        },
        (false, true) => Par {
            par: rule.metal_factor * area / gate,
            psr: rule.side_factor * side / gate,
            diff_par: rule.metal_factor * area * reduce / gate,
            diff_psr: rule.side_factor * side * reduce / gate,
        },
        (false, false) => Par {
            par: rule.diff_metal_factor * area / gate,
            psr: rule.diff_side_factor * side / gate,
            diff_par: (rule.diff_metal_factor * area * reduce - rule.minus_diff * diff)
                / (gate + protect),
            diff_psr: (rule.diff_side_factor * side * reduce - rule.minus_diff * diff)
                / (gate + protect),
        },
    }
}

/// The ratio against the limit: with diffusion, or without a plain limit, the diffusion ratio
/// against the limit at the diffusion area; else the plain ratio against the plain limit.
fn pick(
    plain_limit: f64,
    diff_limit: &super::tech::Pwl,
    diff: f64,
    plain: f64,
    with: f64,
) -> Ratio {
    if diff != 0.0 || plain_limit == 0.0 {
        Ratio {
            actual: with,
            limit: diff_limit.at(diff),
        }
    } else {
        Ratio {
            actual: plain,
            limit: plain_limit,
        }
    }
}

/// A piece of a partial net that has a gate for one model.
#[derive(Clone, Copy)]
struct Piece {
    area: f64,
    side: f64,
    gate: f64,
    diff: f64,
    par: Par,
}

#[derive(Clone, Copy, Default)]
#[allow(
    clippy::struct_field_names,
    reason = "the names of the reference checker"
)]
struct Chain {
    par: f64,
    psr: f64,
    diff_par: f64,
    diff_psr: f64,
    pin_car: f64,
    pin_csr: f64,
}

const NONE: u32 = u32::MAX;

fn find(p: &mut [u32], mut i: u32) -> u32 {
    while p[i as usize] != i {
        let g = p[p[i as usize] as usize];
        p[i as usize] = g;
        i = g;
    }
    i
}

fn union(p: &mut [u32], a: u32, b: u32) {
    let (ra, rb) = (find(p, a), find(p, b));
    if ra != rb {
        // The smaller index is the root, so the result does not depend on the call order.
        p[ra.max(rb) as usize] = ra.min(rb);
    }
}

#[derive(Clone, Copy)]
struct El {
    pos: u16,
    pin: u32,
    rect: Rect,
}

/// Whether the pin is a gate of `oxide` on library layer `lib`: an input with gate area.
fn gate_area(p: &PinRef, oxide: u8, lib: usize) -> f64 {
    p.antenna
        .models
        .iter()
        .find(|m| m.oxide == oxide)
        .map_or(0.0, |m| at_or_below(&m.gate_area, lib))
}

fn is_gate(p: &PinRef, oxide: u8, lib: usize) -> bool {
    p.input && gate_area(p, oxide, lib) > 0.0
}

/// Checks net `inp`, appending its rows (in oxide model, pin, layer order) to `out`.
#[allow(
    clippy::too_many_lines,
    clippy::cast_possible_truncation,
    reason = "one pass per layer, then one per gate; a net has fewer than 2^32 elements"
)]
pub fn check_net(t: &AntennaTech, inp: &NetInput, out: &mut Vec<Row>) -> NetStats {
    let mut stats = NetStats::default();
    let pins = inp.pins;
    let np = pins.len();
    // Pins that are an input without a gate area under any model.
    for p in pins {
        if p.input
            && !p
                .antenna
                .models
                .iter()
                .any(|m| m.gate_area.iter().any(|a| a.area_um2 > 0.0))
        {
            stats.inputs_without_gate += 1;
            stats.first_without_gate.get_or_insert((p.inst, p.pin));
        }
    }
    // The elements, sorted by stack position (a stable sort keeps the input order).
    let mut els: Vec<El> = Vec::with_capacity(inp.wires.len() + inp.pin_shapes.len());
    for &(lib, rect) in inp.wires {
        if let Some(pos) = t.pos(lib) {
            els.push(El {
                pos: pos as u16,
                pin: NONE,
                rect,
            });
        }
    }
    for (k, p) in pins.iter().enumerate() {
        for &(lib, rect) in &inp.pin_shapes[p.shapes.0 as usize..p.shapes.1 as usize] {
            let Some(pos) = t.pos(lib) else { continue };
            if t.stack[pos].cut {
                continue;
            }
            els.push(El {
                pos: pos as u16,
                pin: k as u32,
                rect,
            });
        }
    }
    if els.is_empty() || np == 0 {
        return stats;
    }
    els.sort_by_key(|e| e.pos);
    let n = els.len();
    let mut parent: Vec<u32> = (0..(n + np) as u32).collect();
    let npos = t.stack.len();
    let mut start = vec![0usize; npos + 1];
    for e in &els {
        start[usize::from(e.pos) + 1] += 1;
    }
    for i in 0..npos {
        start[i + 1] += start[i];
    }
    let rects: Vec<Rect> = els.iter().map(|e| e.rect).collect();
    let models = &t.models;
    // The piece of each (model, stack position, pin), or NONE.
    let mut piece_of = vec![NONE; models.len() * npos * np];
    let mut pieces: Vec<Piece> = Vec::new();
    let mut active = vec![false; np];
    let mut roots: Vec<(u32, u32)> = Vec::new();
    let mut pin_roots: Vec<(u32, u32)> = Vec::new();
    for pos in 0..npos {
        let (a, b) = (start[pos], start[pos + 1]);
        if a == b {
            continue;
        }
        let lib = usize::from(t.stack[pos].lib);
        pairs_within(&rects[a..b], |i, j| {
            union(&mut parent, (a + i) as u32, (a + j) as u32);
        });
        if pos > 0 && t.stack[pos - 1].cut != t.stack[pos].cut {
            let (c, d) = (start[pos - 1], start[pos]);
            pairs_between(&rects[c..d], &rects[a..b], |i, j| {
                union(&mut parent, (c + i) as u32, (a + j) as u32);
            });
        }
        for (i, e) in els[a..b].iter().enumerate() {
            if e.pin != NONE {
                active[e.pin as usize] = true;
                union(&mut parent, (a + i) as u32, n as u32 + e.pin);
            }
        }
        // The pieces: the elements of this layer by root, against the pins by root.
        roots.clear();
        for i in a..b {
            roots.push((find(&mut parent, i as u32), i as u32));
        }
        roots.sort_unstable();
        pin_roots.clear();
        for (k, _) in active.iter().enumerate().filter(|a| *a.1) {
            pin_roots.push((find(&mut parent, (n + k) as u32), k as u32));
        }
        pin_roots.sort_unstable();
        let mut r = 0;
        while r < roots.len() {
            let root = roots[r].0;
            let mut r2 = r;
            while r2 < roots.len() && roots[r2].0 == root {
                r2 += 1;
            }
            let lo = pin_roots.partition_point(|q| q.0 < root);
            let hi = pin_roots.partition_point(|q| q.0 <= root);
            let members = &pin_roots[lo..hi];
            let group = &roots[r..r2];
            r = r2;
            // Gates per model; none, nothing to check.
            let any_gate = models.iter().any(|&m| {
                members
                    .iter()
                    .any(|&(_, k)| is_gate(&pins[k as usize], m, lib))
            });
            if !any_gate {
                continue;
            }
            stats.has_gate = true;
            let counted: Vec<Rect> = group.iter().map(|g| rects[g.1 as usize]).collect();
            let (area_dbu, perim_dbu) = measure(&counted);
            let d = t.dbu_per_um;
            let cut = t.stack[pos].cut;
            let mut area = area_dbu as f64 / (d * d);
            let mut side = match t.stack[pos].thickness_um {
                Some(th) if !cut => perim_dbu as f64 / d * th,
                _ => 0.0,
            };
            let mut diff = 0.0;
            for &(_, k) in members {
                let a = &pins[k as usize].antenna;
                diff += at_or_below(&a.diff_area, lib);
                if cut {
                    area += on_layer(&a.partial_cut_area, lib);
                } else {
                    area += on_layer(&a.partial_metal_area, lib);
                    side += on_layer(&a.partial_metal_side_area, lib);
                }
            }
            for (mi, &m) in models.iter().enumerate() {
                let gate: f64 = members
                    .iter()
                    .map(|&(_, k)| gate_area(&pins[k as usize], m, lib))
                    .sum();
                if !members
                    .iter()
                    .any(|&(_, k)| is_gate(&pins[k as usize], m, lib))
                {
                    continue;
                }
                let plain = ModelRule::plain(m);
                let rule = t.rule(pos, m).unwrap_or(&plain);
                let par = partial(rule, cut, (area, side), (gate, diff));
                let id = pieces.len() as u32;
                pieces.push(Piece {
                    area,
                    side,
                    gate,
                    diff,
                    par,
                });
                for &(_, k) in members {
                    if is_gate(&pins[k as usize], m, lib) {
                        piece_of[(mi * npos + pos) * np + k as usize] = id;
                    }
                }
            }
        }
    }
    // The cumulative ratios and the rows, per model and gate.
    for (mi, &m) in models.iter().enumerate() {
        for (k, p) in pins.iter().enumerate() {
            if !(0..npos).any(|pos| piece_of[(mi * npos + pos) * np + k] != NONE) {
                continue;
            }
            gate_rows(
                t,
                inp.net,
                m,
                &piece_of[mi * npos * np..],
                np,
                k,
                p,
                &pieces,
                out,
            );
        }
    }
    stats
}

/// The cumulative ratios of gate `k` under model `m` and its rows (`calculateCAR` and
/// `checkGates` of the reference).
#[allow(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "one walk up the stack"
)]
fn gate_rows(
    t: &AntennaTech,
    net: u32,
    m: u8,
    piece_of: &[u32],
    np: usize,
    k: usize,
    p: &PinRef,
    pieces: &[Piece],
    out: &mut Vec<Row>,
) {
    let (mut any, mut wire, mut via) = (Chain::default(), Chain::default(), Chain::default());
    let model = p.antenna.models.iter().find(|x| x.oxide == m);
    let npos = t.stack.len();
    for pos in 0..npos {
        let layer = &t.stack[pos];
        let lib = usize::from(layer.lib);
        let rule = t.rule(pos, m);
        let routing = !layer.cut;
        let plus = rule.is_some_and(|r| r.cum_routing_plus_cut);
        let mut c = if plus {
            any
        } else if routing {
            wire
        } else {
            via
        };
        if routing {
            c.psr = wire.psr;
            c.diff_psr = wire.diff_psr;
            c.pin_csr = wire.pin_csr;
        }
        let (max_car, max_csr) = model.map_or((0.0, 0.0), |x| {
            if routing {
                (
                    ratio_on_layer(&x.max_area_car, lib),
                    ratio_on_layer(&x.max_side_area_car, lib),
                )
            } else {
                (ratio_on_layer(&x.max_cut_car, lib), 0.0)
            }
        });
        if max_car != 0.0 {
            c.par += max_car - c.pin_car;
            c.diff_par += max_car - c.pin_car;
            c.pin_car = max_car;
        }
        if max_csr != 0.0 {
            c.psr += max_csr - c.pin_csr;
            c.diff_psr += max_csr - c.pin_csr;
            c.pin_csr = max_csr;
        }
        let id = piece_of[pos * np + k];
        if id != NONE {
            let pc = pieces[id as usize];
            let mut damage = pc.par;
            if max_car != 0.0 || max_csr != 0.0 {
                let (mut area, mut side) = (pc.area, pc.side);
                if max_car != 0.0 {
                    area -= on_layer(
                        if routing {
                            &p.antenna.partial_metal_area
                        } else {
                            &p.antenna.partial_cut_area
                        },
                        lib,
                    );
                }
                if max_csr != 0.0 {
                    side -= on_layer(&p.antenna.partial_metal_side_area, lib);
                }
                let plain = ModelRule::plain(m);
                damage = partial(
                    rule.unwrap_or(&plain),
                    layer.cut,
                    (area, side),
                    (pc.gate, pc.diff),
                );
            }
            // A negative layer (`ANTENNAAREAMINUSDIFF`) does not hide the damage above it.
            c.par = (c.par + damage.par).max(0.0);
            c.psr = (c.psr + damage.psr).max(0.0);
            c.diff_par = (c.diff_par + damage.diff_par).max(0.0);
            c.diff_psr = (c.diff_psr + damage.diff_psr).max(0.0);
            if let Some(r) = rule {
                let side_ok = routing && layer.thickness_um.is_some();
                let par = pick(
                    r.area_ratio,
                    &r.diff_area_ratio,
                    pc.diff,
                    pc.par.par,
                    pc.par.diff_par,
                );
                let car = pick(
                    r.cum_area_ratio,
                    &r.cum_diff_area_ratio,
                    pc.diff,
                    c.par,
                    c.diff_par,
                );
                let psr = side_ok.then(|| {
                    pick(
                        r.side_area_ratio,
                        &r.diff_side_area_ratio,
                        pc.diff,
                        pc.par.psr,
                        pc.par.diff_psr,
                    )
                });
                let csr = side_ok.then(|| {
                    pick(
                        r.cum_side_area_ratio,
                        &r.cum_diff_side_area_ratio,
                        pc.diff,
                        c.psr,
                        c.diff_psr,
                    )
                });
                out.push(Row {
                    net,
                    layer: layer.lib,
                    oxide: m,
                    inst: p.inst,
                    pin: p.pin,
                    gate_um2: pc.gate,
                    diff_um2: pc.diff,
                    par,
                    psr,
                    car,
                    csr,
                });
            }
        }
        if routing {
            wire = c;
        } else {
            via = c;
        }
        any = c;
    }
}
