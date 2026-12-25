//! Antenna diodes: the fewest diodes per partial net that bring the gates left over the limit by
//! the jumper repair under it. The method and its evidence are on the design page
//! `design/routing/antenna-repair.md`.
//!
//! A diode adds diffusion area to the partial net it joins, which raises the limit of every
//! ratio of the gates in it. The plan of a net adds one diode at a time to the worst gate (one
//! per partial net and layer in a round), recomputes the net with `sc_drc::antenna` (the only
//! ratio model) with the diffusion of the diodes added to the gate pin, and ends when every
//! violating row is at most `1 - LIMIT_MARGIN` of its limit. A gate in the same piece as a
//! gate with a diode shares it: the diffusion of a piece is the sum of its pins.
//!
//! Work: the nets with a violation are planned in parallel (`try_map_costed`, cost = shapes and
//! pins of the net); a plan is a function of the net, so the result is the same at any thread
//! count. Serial part: the join of the plans in net order (sized by the violating nets). Peak
//! memory: per running task one net (its shapes, pins, rows) and the modified antenna data of
//! the pins that got a diode.

use sc_api::diag::Diagnostic;
use sc_core::geom::{Point, Rect};
use sc_core::id::LayerId;
use sc_db::library::{LayerArea, PinAntenna};
use sc_drc::antenna::net::{NetInput, PinRef, Row, check_net};
use sc_drc::antenna::tech::at_or_below;
use sc_drc::antenna::{AntennaTech, Dropped, Nets};
use sc_kernel::{Job, try_map_costed};

use crate::antenna::plan::{LIMIT_MARGIN, score};

/// The diodes one gate may get before it is left (a bound of the plan: each costs one check of
/// the net).
pub const MAX_PER_GATE: usize = 32;

/// The diodes one net may get before the plan stops.
pub const MAX_PER_NET: usize = 256;

/// The diode cell as the plan sees it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DiodeCell {
    /// The diffusion area one diode adds to the partial net, in square microns.
    pub diff_um2: f64,
}

/// One diode of a plan: it joins the partial net of a gate on `layer` or below.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Diode {
    /// The net row.
    pub net: u32,
    /// The instance row of the gate the diode serves.
    pub inst: u32,
    /// The index of the gate pin in its master.
    pub pin: u16,
    /// The oxide model of the row the diode was added for.
    pub oxide: u8,
    /// The library layer of the lowest violation the diode fixes: it must join the net there
    /// or below.
    pub layer: u16,
    /// The point the diode is wanted at: the centre of the lowest shape of the gate pin.
    pub at: Point,
}

/// Why a gate keeps its violation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Reason {
    /// A diode does not lower the ratio of the gate (the rule has no diffusion limit, or the
    /// violation is on a layer where diffusion does not count).
    NoEffect,
    /// The gate is over its limit with `MAX_PER_GATE` diodes, or the net with `MAX_PER_NET`.
    TooMany,
    /// No free place for the diode (set by the caller that places the diodes).
    NoPlace,
}

impl Reason {
    /// Every reason, in report order.
    pub const ALL: [Reason; 3] = [Reason::NoEffect, Reason::TooMany, Reason::NoPlace];

    /// The name of the reason in files and messages.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Reason::NoEffect => "no_effect",
            Reason::TooMany => "too_many",
            Reason::NoPlace => "no_place",
        }
    }
}

/// A gate the plan leaves with its violation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LeftGate {
    /// The net row.
    pub net: u32,
    /// The library layer of the violation.
    pub layer: u16,
    /// The oxide model.
    pub oxide: u8,
    /// The instance row of the gate.
    pub inst: u32,
    /// The index of the pin in its master.
    pub pin: u16,
    /// Why.
    pub reason: Reason,
}

/// The plan of one net.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NetPlan {
    /// The net row.
    pub net: u32,
    /// The diodes, in the order they were added.
    pub diodes: Vec<Diode>,
    /// The gates that keep a violation.
    pub left: Vec<LeftGate>,
}

/// Plans the diodes of the nets of `rows` (the violating rows of a check, with the net rows
/// together in ascending order). The result has one plan per net with a row, in net order.
///
/// # Errors
/// A cancelled job.
pub fn plan<N: Nets>(
    nets: &N,
    tech: &AntennaTech,
    cell: DiodeCell,
    layers: usize,
    rows: &[Row],
    job: &Job,
) -> Result<Vec<NetPlan>, Diagnostic> {
    let mut by_net: Vec<(u32, &[Row])> = Vec::new();
    let mut i = 0;
    while i < rows.len() {
        let n = rows[i].net;
        let mut j = i;
        while j < rows.len() && rows[j].net == n {
            j += 1;
        }
        by_net.push((n, &rows[i..j]));
        i = j;
    }
    try_map_costed(
        &by_net,
        |&(n, r)| u64::from(nets.cost(n as usize)) + r.len() as u64 + 1,
        |_, &(n, r)| {
            job.check()?;
            Ok(plan_net(nets, tech, cell, layers, n, r))
        },
    )
}

/// The key of a row: layer, oxide, gate.
type Key = (u16, u8, u32, u16);

/// A diode of the last round: the instance and pin of its gate, and the score of each row of
/// the gate that was bad when it was added.
type Chosen = (u32, u16, Vec<(Key, f64)>);

fn key(r: &Row) -> Key {
    (r.layer, r.oxide, r.inst, r.pin)
}

/// The diffusion list of a pin: its own, plus `area` for each diode that joins at or below the
/// layer (`joins` are library layers).
fn with_diodes(base: &PinAntenna, joins: &[u16], area: f64, layers: usize) -> PinAntenna {
    let mut a = base.clone();
    a.diff_area = (0..layers)
        .map(|l| LayerArea {
            layer: Some(LayerId::new(u32::try_from(l).unwrap_or(u32::MAX))),
            area_um2: at_or_below(&base.diff_area, l)
                + area
                    * f64::from(
                        u32::try_from(joins.iter().filter(|&&j| usize::from(j) <= l).count())
                            .unwrap_or(u32::MAX),
                    ),
        })
        .collect();
    a
}

/// The centre of the lowest shape of the gate pin `k` of `pins`.
fn gate_point(p: &PinRef, shapes: &[(u16, Rect)]) -> Point {
    let (a, b) = (p.shapes.0 as usize, p.shapes.1 as usize);
    let best = shapes
        .get(a..b)
        .unwrap_or(&[])
        .iter()
        .min_by_key(|(l, r)| (*l, r.lo.x, r.lo.y));
    best.map_or_else(Point::default, |(_, r)| Point {
        x: i32::try_from(i64::midpoint(i64::from(r.lo.x), i64::from(r.hi.x))).unwrap_or(0),
        y: i32::try_from(i64::midpoint(i64::from(r.lo.y), i64::from(r.hi.y))).unwrap_or(0),
    })
}

#[allow(
    clippy::too_many_lines,
    reason = "the rounds of one net: check, choose, add, compare"
)]
fn plan_net<N: Nets>(
    nets: &N,
    tech: &AntennaTech,
    cell: DiodeCell,
    layers: usize,
    net: u32,
    first: &[Row],
) -> NetPlan {
    let mut plan = NetPlan {
        net,
        ..NetPlan::default()
    };
    let mut pins: Vec<PinRef> = Vec::new();
    let mut shapes: Vec<(u16, Rect)> = Vec::new();
    let mut dropped = Dropped::default();
    let wires = nets.load(net as usize, &mut pins, &mut shapes, &mut dropped);
    // The rows to fix, and per gate the join layers of its diodes.
    let want: Vec<Key> = first.iter().map(key).collect();
    let mut joins: Vec<(u32, u16, Vec<u16>)> = Vec::new();
    let mut stuck: Vec<(u32, u16)> = Vec::new();
    let mut rows: Vec<Row> = Vec::new();
    // The diodes of the last round: the gate and the score of every row of it that was bad.
    let mut chosen_last: Vec<Chosen> = Vec::new();
    loop {
        // The pins with the diffusion of their diodes.
        let owned: Vec<Option<PinAntenna>> = pins
            .iter()
            .map(|p| {
                joins
                    .iter()
                    .find(|j| j.0 == p.inst && j.1 == p.pin)
                    .map(|j| with_diodes(p.antenna, &j.2, cell.diff_um2, layers))
            })
            .collect();
        let view: Vec<PinRef> = pins
            .iter()
            .zip(&owned)
            .map(|(p, o)| PinRef {
                antenna: o.as_ref().unwrap_or(p.antenna),
                ..*p
            })
            .collect();
        rows.clear();
        let input = NetInput {
            net,
            wires,
            pins: &view,
            pin_shapes: &shapes,
        };
        check_net(tech, &input, &mut rows);
        // The rows still to fix, worst first.
        let mut bad: Vec<(f64, Row)> = rows
            .iter()
            .filter(|r| want.contains(&key(r)) && score(r) > 1.0 - LIMIT_MARGIN)
            .map(|r| (score(r), *r))
            .collect();
        // A gate whose diode lowered none of its bad rows is left as it was before the diode.
        let mut took_back = false;
        for (inst, pin, before) in &chosen_last {
            let helped = before.iter().any(|(k, s0)| {
                bad.iter()
                    .find(|(_, r)| key(r) == *k)
                    .is_none_or(|(s, _)| s < s0)
            });
            if !helped {
                if let Some(j) = joins.iter_mut().find(|j| j.0 == *inst && j.1 == *pin) {
                    j.2.pop();
                }
                if let Some(d) = plan
                    .diodes
                    .iter()
                    .rposition(|d| d.inst == *inst && d.pin == *pin)
                {
                    plan.diodes.remove(d);
                }
                stuck.push((*inst, *pin));
                took_back = true;
            }
        }
        chosen_last.clear();
        // The rows were computed with the diode that is gone: check the net again.
        if took_back {
            continue;
        }
        bad.retain(|(_, r)| !stuck.contains(&(r.inst, r.pin)));
        if bad.is_empty() {
            break;
        }
        bad.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| key(&a.1).cmp(&key(&b.1))));
        let mut served: Vec<(u16, u8, u64, u64)> = Vec::new();
        let mut gave = false;
        for (_, r) in &bad {
            let piece = (
                r.layer,
                r.oxide,
                r.par.actual.to_bits(),
                r.gate_um2.to_bits(),
            );
            if served.contains(&piece) || chosen_last.iter().any(|c| c.0 == r.inst && c.1 == r.pin)
            {
                continue;
            }
            let count = joins
                .iter()
                .find(|j| j.0 == r.inst && j.1 == r.pin)
                .map_or(0, |j| j.2.len());
            if count >= MAX_PER_GATE || plan.diodes.len() >= MAX_PER_NET {
                if !stuck.contains(&(r.inst, r.pin)) {
                    stuck.push((r.inst, r.pin));
                    plan.left.push(LeftGate {
                        net,
                        layer: r.layer,
                        oxide: r.oxide,
                        inst: r.inst,
                        pin: r.pin,
                        reason: Reason::TooMany,
                    });
                }
                continue;
            }
            let Some(p) = pins.iter().find(|p| p.inst == r.inst && p.pin == r.pin) else {
                stuck.push((r.inst, r.pin));
                continue;
            };
            // The diode joins at the lowest layer where the gate is over its limit: its
            // diffusion counts there and above, so it serves the higher rows of the gate too.
            let gate_rows: Vec<(Key, f64)> = bad
                .iter()
                .filter(|(_, x)| x.inst == r.inst && x.pin == r.pin)
                .map(|(s, x)| (key(x), *s))
                .collect();
            let join = gate_rows.iter().map(|(k, _)| k.0).min().unwrap_or(r.layer);
            match joins.iter_mut().find(|j| j.0 == r.inst && j.1 == r.pin) {
                Some(j) => j.2.push(join),
                None => joins.push((r.inst, r.pin, vec![join])),
            }
            plan.diodes.push(Diode {
                net,
                inst: r.inst,
                pin: r.pin,
                oxide: r.oxide,
                layer: join,
                at: gate_point(p, &shapes),
            });
            served.push(piece);
            chosen_last.push((r.inst, r.pin, gate_rows));
            gave = true;
        }
        if !gave {
            break;
        }
    }
    // Every row that is still over the margin and was to be fixed is left.
    let mut seen: Vec<(u32, u16)> = plan.left.iter().map(|l| (l.inst, l.pin)).collect();
    for (_, r) in rows
        .iter()
        .filter(|r| want.contains(&key(r)) && score(r) > 1.0 - LIMIT_MARGIN)
        .map(|r| (score(r), r))
    {
        if seen.contains(&(r.inst, r.pin)) {
            continue;
        }
        seen.push((r.inst, r.pin));
        let reason = if stuck.contains(&(r.inst, r.pin)) {
            Reason::NoEffect
        } else {
            Reason::TooMany
        };
        plan.left.push(LeftGate {
            net,
            layer: r.layer,
            oxide: r.oxide,
            inst: r.inst,
            pin: r.pin,
            reason,
        });
    }
    plan.left.sort_by_key(|l| (l.layer, l.oxide, l.inst, l.pin));
    plan
}
