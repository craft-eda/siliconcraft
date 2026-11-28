//! The candidates of a stage, their gain, score and claims.

use std::cmp::{Ordering, Reverse};

use sc_api::diag::Diagnostic;
use sc_buffer::{BufferCell, StageDetail, StageEst, StageModel, StageSink};
use sc_core::geom::Point;
use sc_core::id::{InstId, LibCellId, NetId, PortId};

use super::dirs::{Dir, Dirs};
use super::stage::{CellData, Class, Env, Limits, NetRef, Next, Stage};

/// Fixed point units of time: femtoseconds per picosecond.
pub const FS_PER_PS: i64 = 1000;

/// Fixed point units of area: units per site.
pub const AREA_UNIT: i64 = 1024;

/// The kind of a move, in the order that breaks ties between equal scores (the order of the
/// reference sequence; kinds that come first in it and are not built yet are left out).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    /// The driver becomes another cell of its footprint.
    Resize,
    /// The non-critical sinks go behind one buffer.
    Split,
    /// Two input pins of the same function trade their nets.
    Swap,
}

/// A move on a stage.
#[derive(Clone, Debug, PartialEq)]
pub enum Move {
    /// `inst` changes from cell `from` to cell `to`.
    Resize {
        /// The instance.
        inst: InstId,
        /// The cell now.
        from: LibCellId,
        /// The cell after.
        to: LibCellId,
        /// Larger or smaller.
        dir: Dir,
    },
    /// The sinks `sinks` (indices into `Stage::sinks`, ascending) move behind a new buffer of
    /// cell `buffer` placed with its origin at `at`.
    Split {
        /// The driver instance.
        inst: InstId,
        /// The buffer cell.
        buffer: LibCellId,
        /// The sinks behind the buffer.
        sinks: Vec<u32>,
        /// The origin of the buffer.
        at: Point,
    },
    /// The input pins `a` and `b` (indices among the pins of the cell) of `inst`, which has the
    /// cell `cell`, trade their nets: the signal of the path moves to the faster pin.
    Swap {
        /// The instance.
        inst: InstId,
        /// Its cell.
        cell: LibCellId,
        /// The pin of the path.
        a: u16,
        /// The pin it trades with.
        b: u16,
    },
}

impl Move {
    /// The kind of the move.
    #[must_use]
    pub fn kind(&self) -> Kind {
        match self {
            Move::Resize { .. } => Kind::Resize,
            Move::Split { .. } => Kind::Split,
            Move::Swap { .. } => Kind::Swap,
        }
    }

    fn cell(&self) -> LibCellId {
        match self {
            Move::Resize { to, .. } => *to,
            Move::Split { buffer, .. } => *buffer,
            Move::Swap { cell, .. } => *cell,
        }
    }

    fn inst(&self) -> InstId {
        match self {
            Move::Resize { inst, .. } | Move::Split { inst, .. } | Move::Swap { inst, .. } => *inst,
        }
    }
}

/// What a candidate holds exclusively and what it only reads, as the claims of a commit round.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Claims {
    /// The instance it changes or whose net it edits.
    pub inst: InstId,
    /// The nets it changes (the net of the driver).
    pub write_nets: Vec<NetId>,
    /// The nets it reads (the input nets of the driver).
    pub read_nets: Vec<NetId>,
}

/// The shares of its limits that a net uses, each as a fraction of `limit_share` times the limit:
/// the load over the capacitance limit, and the worst slew over the smaller of the transition
/// limit and the transition limit of the sinks. A limit that is not finite counts 0.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shares {
    /// The load over the capacitance limit.
    pub cap: f64,
    /// The worst slew over the transition limit.
    pub slew: f64,
}

impl Shares {
    /// The shares of a stage estimate under `lim`.
    #[must_use]
    pub fn of(lim: &Limits, est: StageEst, sink_trans: f64, share: f64) -> Shares {
        let part = |v: f64, l: f64| {
            let l = l * share;
            if l.is_finite() && l > 0.0 { v / l } else { 0.0 }
        };
        Shares {
            cap: part(est.load_ff, lim.max_cap_ff),
            slew: part(est.worst_slew_ps, lim.max_trans_ps.min(sink_trans)),
        }
    }
}

/// What a resize puts on a net in front of one of its input pins, as the shares of the limits
/// the net uses now and with the new input pins. The load and the slew are kept apart: a caller
/// that commits several resizes loading the same net adds their rises of each, and drops a
/// resize that takes either above 1 (the slew is taken to grow with the load, the sum is its
/// estimate). Each resize was judged alone against the net as it is now.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FanLoad {
    /// The model's handle of the driver of the net (one per net).
    pub driver: u32,
    /// The shares of the net now.
    pub before: Shares,
    /// The shares with the new input pins.
    pub after: Shares,
}

impl FanLoad {
    /// The rise of the load share, never below 0.
    #[must_use]
    pub fn rise_cap(&self) -> f64 {
        (self.after.cap - self.before.cap).max(0.0)
    }

    /// The rise of the slew share, never below 0.
    #[must_use]
    pub fn rise_slew(&self) -> f64 {
        (self.after.slew - self.before.slew).max(0.0)
    }

    /// Whether the new pins leave the net acceptable: each share is at or below 1, or no higher
    /// than it is now (a resize that does not add to a net already over its limit is not
    /// blocked by it), and the estimate is finite.
    #[must_use]
    pub fn accepts(&self, est: StageEst) -> bool {
        let ok = |before: f64, after: f64| after <= before || after <= 1.0;
        est.load_ff.is_finite()
            && ok(self.before.cap, self.after.cap)
            && ok(self.before.slew, self.after.slew)
    }
}

/// One proposed move with its figures.
#[derive(Clone, Debug, PartialEq)]
pub struct Candidate {
    /// `Stage::id` of the stage.
    pub stage: u32,
    /// The move.
    pub mv: Move,
    /// The estimated gain on the path in fs.
    pub gain_fs: i64,
    /// The area change in fixed point sites ([`AREA_UNIT`] per site).
    pub area_fp: i64,
    /// The score, [`score`] of the two.
    pub score: i64,
    /// The claims.
    pub claims: Claims,
    /// What a resize puts on the nets in front of its input pins (the path pin first, then the
    /// side pins, one per net); empty for a split or a stage without a stage in front.
    pub fanin: Vec<FanLoad>,
}

/// The score: the gain in fs over (1 + the added area in sites), the gain per area of Fishburn's
/// sizing. An area change of zero or below leaves the gain as it is. Integer arithmetic, so the
/// score is exact and the same everywhere.
#[must_use]
pub fn score(gain_fs: i64, area_fp: i64) -> i64 {
    let den = i128::from(AREA_UNIT) + i128::from(area_fp.max(0));
    i64::try_from(i128::from(gain_fs) * i128::from(AREA_UNIT) / den).unwrap_or(i64::MAX)
}

/// The order of candidates: higher score first, then the kind, then the target cell, then the
/// instance.
#[must_use]
pub fn rank(a: &Candidate, b: &Candidate) -> Ordering {
    (Reverse(a.score), a.mv.kind(), a.mv.cell(), a.mv.inst()).cmp(&(
        Reverse(b.score),
        b.mv.kind(),
        b.mv.cell(),
        b.mv.inst(),
    ))
}

const _: () = assert!(
    FS_PER_PS == 1000 && AREA_UNIT == 1024,
    "to_fs and area_fp use these as f64 literals"
);

#[allow(
    clippy::cast_possible_truncation,
    reason = "checked against the i64 range"
)]
fn to_fs(ps: f64) -> Option<i64> {
    let v = (ps * 1000.0).round();
    // Within i64 range by the bound; a NaN fails the comparison too.
    (v.abs() < 9.0e18).then_some(v as i64)
}

#[allow(
    clippy::cast_possible_truncation,
    reason = "checked against the i64 range"
)]
fn area_fp(delta_um2: f64, site_um2: f64) -> Option<i64> {
    let v = (delta_um2 / site_um2 * 1024.0).round();
    (v.abs() < 9.0e18).then_some(v as i64)
}

/// Whether a stage meets the limits of its driver pin within `share` of capacitance and
/// transition. The fanout load is a count that a resize does not change and a split only
/// lowers, so it is held to the limit itself.
fn within(lim: &Limits, est: StageEst, fanout: f64, sink_trans: f64, share: f64) -> bool {
    est.load_ff.is_finite()
        && est.load_ff <= lim.max_cap_ff * share
        && est.worst_slew_ps <= lim.max_trans_ps.min(sink_trans) * share
        && fanout <= lim.max_fanout
}

/// A stage seen by the model: its detail, its estimate and the delay on the path: the cell delay
/// plus the wire delay to the path sink on the edge of the path (the larger over the two edges
/// without one).
struct Probe {
    est: StageEst,
    path_ps: f64,
    detail: StageDetail,
}

/// The delay on the path of a stage detail: the cell delay plus the wire delay to sink
/// `path_sink` on `edge` (the larger over the two edges without one); `None` when no edge has a
/// finite delay.
fn path_of(d: &StageDetail, path_sink: usize, edge: Option<usize>) -> Option<f64> {
    let mut path = f64::NAN;
    for e in 0..2 {
        if edge.is_some_and(|k| k != e) {
            continue;
        }
        let wire = d.sink[e]
            .get(path_sink)
            .map_or(0.0, |w| w.delay_ps)
            .max(0.0);
        let v = d.delay_ps[e] + wire;
        if v.is_finite() {
            path = path.max(v);
        }
    }
    path.is_finite().then_some(path)
}

/// The slew at sink `i` of a stage per edge (NaN for an edge with none): what the stage behind
/// the sink reads at its path pin.
fn slews_at(d: &StageDetail, i: usize) -> [f64; 2] {
    [0, 1].map(|e| d.sink[e].get(i).map_or(f64::NAN, |w| w.slew_ps))
}

/// The probe of the stage of a driver; `None` when the model has no delay for the cell on either
/// edge (no arc to the output), so the cell cannot be judged and is not proposed.
#[allow(
    clippy::too_many_arguments,
    reason = "the stage and the edge it is read on"
)]
fn probe(
    model: &dyn StageModel,
    cell: LibCellId,
    out_pin: u16,
    driver: u32,
    at: Point,
    sinks: &[StageSink],
    path_sink: usize,
    edge: Option<usize>,
) -> Result<Option<Probe>, Diagnostic> {
    let d = model.driver_stage_detail(cell, out_pin, driver, at, sinks)?;
    Ok(path_of(&d, path_sink, edge).map(|path_ps| Probe {
        est: d.est(),
        path_ps,
        detail: d,
    }))
}

/// The delay on the path through the stage behind the path sink when its path pin has the slews
/// `in_slew` (per edge, NaN: the timer's): the arc of the path pin of its cell and the wire to
/// its path sink. `None` when the model cannot give it.
fn next_ps(env: &Env<'_>, n: &Next, in_slew: [f64; 2]) -> Result<Option<f64>, Diagnostic> {
    let d = env.model.driver_arc_detail(
        n.cell, n.out_pin, n.driver, n.at, &n.sinks, n.in_pin, in_slew,
    )?;
    Ok(path_of(&d, n.crit, n.edge))
}

/// The change in ps of the path delay through the stage behind the path sink when the stage in
/// front goes from the detail `old` to `new` (the slews they give at the path sink, at the index
/// `old_at` and `new_at` of their sinks): a gain
/// is positive; 0 without such a stage or when the model gives no delay for it.
fn next_gain(
    s: &Stage,
    env: &Env<'_>,
    (old, old_at): (&StageDetail, usize),
    (new, new_at): (&StageDetail, usize),
) -> Result<f64, Diagnostic> {
    let Some(n) = &s.next else {
        return Ok(0.0);
    };
    let a = next_ps(env, n, slews_at(old, old_at))?;
    let b = next_ps(env, n, slews_at(new, new_at))?;
    Ok(match (a, b) {
        (Some(a), Some(b)) => a - b,
        _ => 0.0,
    })
}

/// The slack of the sinks of a net in front of the resized cell, other than the pins of the
/// resized cell itself, before and after the net's stage goes from one detail to another: the
/// least slack now, and the least slack once each sink's arrival has changed by the cell delay
/// plus the wire delay to it, on the worse of the two edges (the stage rule of the path sink).
/// Both are `f64::INFINITY` for sinks without a known slack. The slew that the stage of such a
/// sink then reads is not followed.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Others {
    now: f64,
    after: f64,
}

impl Others {
    const NONE: Others = Others {
        now: f64::INFINITY,
        after: f64::INFINITY,
    };

    fn of(slack: &[f64], skip: &[usize], old: &StageDetail, new: &StageDetail) -> Others {
        Others::shifted(slack, skip, old, new, 0.0)
    }

    /// [`Others::of`] with every sink arriving `earlier_ps` earlier: the gain of the stage in front
    /// of the cell, which every sink of the cell shares (a loss when negative).
    fn shifted(
        slack: &[f64],
        skip: &[usize],
        old: &StageDetail,
        new: &StageDetail,
        earlier_ps: f64,
    ) -> Others {
        let mut o = Others::NONE;
        for (j, &sl) in slack.iter().enumerate() {
            if skip.contains(&j) || !sl.is_finite() {
                continue;
            }
            let mut delta = f64::NEG_INFINITY;
            for e in 0..2 {
                let at = |d: &StageDetail| {
                    d.delay_ps[e] + d.sink[e].get(j).map_or(0.0, |w| w.delay_ps).max(0.0)
                };
                let (a, b) = (at(old), at(new));
                if a.is_finite() && b.is_finite() {
                    delta = delta.max(b - a);
                }
            }
            if !delta.is_finite() {
                delta = 0.0;
            }
            delta -= earlier_ps;
            o.now = o.now.min(sl);
            o.after = o.after.min(sl - delta);
        }
        o
    }

    fn join(self, other: Others) -> Others {
        Others {
            now: self.now.min(other.now),
            after: self.after.min(other.after),
        }
    }
}

/// The gain in ps of a move that gains `gain` ps on the path of slack `path_ps`, counted by its
/// effect on the worst slack of the path and of the other sinks of the nets in front: the least
/// slack after minus the least slack before. It is `gain` when no other sink gets near.
fn net_gain(path_ps: f64, gain: f64, o: Others) -> f64 {
    (path_ps + gain).min(o.after) - path_ps.min(o.now)
}

fn claims(s: &Stage) -> Claims {
    Claims {
        inst: s.inst,
        write_nets: vec![s.net],
        read_nets: s.in_nets.clone(),
    }
}

fn all_sinks(s: &Stage) -> Vec<StageSink> {
    s.sinks
        .iter()
        .map(|k| StageSink {
            at: k.at,
            cap_ff: k.cap_ff,
            pin: k.pin,
        })
        .collect()
}

/// All candidates of a stage with a positive estimated gain, within `limit_share` of the
/// design-rule limits, best first ([`rank`]). A stage that is not [`Class::Data`] has none. The
/// gain of a resize is the delay change of the stage (the model's estimate with the new cell at
/// its pin place) plus the delay change of the fan-in stage from the new pin capacitance; the
/// gain of a split is the delay change of the driver stage with the moved sinks replaced by the
/// buffer input. Each delay is the cell delay plus the wire delay to the path sink on the edge of the
/// path at that stage ([`Stage::edge`], `FanIn::edge`); a stage without an edge takes the larger
/// over the two (the arc of the path pin is not told apart). A cell the model has no
/// delay for is not proposed. A split is dropped when a moved sink, with the delay of the new
/// buffer, would end below the slack of the path.
///
/// # Errors
/// What the stage model reports.
pub fn candidates(s: &Stage, env: &Env<'_>, dirs: &Dirs) -> Result<Vec<Candidate>, Diagnostic> {
    if s.class != Class::Data || s.crit >= s.sinks.len() {
        return Ok(Vec::new());
    }
    let Some(cur) = env.cells.data(s, s.cell) else {
        return Ok(Vec::new());
    };
    debug_assert!(
        env.site_um2.is_finite() && env.site_um2 > 0.0,
        "the site area is positive"
    );
    let sinks = all_sinks(s);
    let Some(now) = probe(
        env.model, s.cell, s.out_pin, s.driver, s.at, &sinks, s.crit, s.edge,
    )?
    else {
        return Ok(Vec::new());
    };
    let d_cur = now.path_ps;
    let fan_cur = match &s.fanin {
        Some(f) => {
            let drv = (f.cell, f.out_pin, f.driver, f.port);
            let Some(p) = probe_net(env, drv, f.at, &f.sinks, f.pin, f.edge)? else {
                return Ok(Vec::new());
            };
            debug_assert!(f.pin < f.sinks.len(), "the fan-in path pin is a sink");
            Some(p)
        }
        None => None,
    };
    let fanout: f64 = s.sinks.iter().map(|k| k.fanout).sum();
    let sink_slack: Vec<f64> = s.sinks.iter().map(|k| k.slack_ps).collect();
    let Some(side_cur) = sides_now(s, env)? else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();

    let ups = env.sizes.larger(s.cell).map(|c| (c, Dir::Up));
    let downs = env.sizes.smaller(s.cell).map(|c| (c, Dir::Down));
    for (cand, dir) in ups.chain(downs) {
        if !dirs.allows(s.inst, dir) || s.restrict.as_ref().is_some_and(|r| !r.contains(&cand)) {
            continue;
        }
        let Some(cd) = env.cells.data(s, cand) else {
            continue;
        };
        let Some(new) = probe(
            env.model, cand, s.out_pin, s.driver, cd.out_at, &sinks, s.crit, s.edge,
        )?
        else {
            continue;
        };
        if !within(
            &cd.limits,
            new.est,
            fanout,
            s.sink_trans_ps,
            env.limit_share,
        ) {
            continue;
        }
        let Some((fan, mut load, fan_others)) = fanin_gain(s, env, cand, &cd, fan_cur.as_ref())?
        else {
            continue;
        };
        let Some((sides, side_others)) = side_loads(s, env, cand, &side_cur)? else {
            continue;
        };
        load.extend(sides);
        // A flop's data pin and the stage behind the path sink (at the new slew) count too.
        let seq = flop_gain(s, env, cand)?;
        let behind = next_gain(s, env, (&now.detail, s.crit), (&new.detail, s.crit))?;
        let gain = d_cur - new.path_ps + fan + seq + behind;
        // The other sinks of the nets in front slow down with the larger pins, and the other
        // sinks of the driver's own net with a slower stage (a smaller cell): the move is
        // scored by its effect on the worst slack of the path and of those sinks.
        let outs = Others::shifted(&sink_slack, &[s.crit], &now.detail, &new.detail, fan);
        let gain = net_gain(s.slack_ps, gain, fan_others.join(side_others).join(outs));
        let (Some(gain_fs), Some(area)) = (
            to_fs(gain),
            area_fp(cd.area_um2 - cur.area_um2, env.site_um2),
        ) else {
            continue;
        };
        if gain_fs <= 0 {
            continue;
        }
        out.push(Candidate {
            stage: s.id,
            mv: Move::Resize {
                inst: s.inst,
                from: s.cell,
                to: cand,
                dir,
            },
            gain_fs,
            area_fp: area,
            score: score(gain_fs, area),
            claims: claims(s),
            fanin: load,
        });
    }

    splits(s, env, &cur.limits, &now, &mut out)?;
    out.sort_by(rank);
    Ok(out)
}

/// The splits of the non-critical sinks of a stage behind each buffer of the list, added to `out`.
fn splits(
    s: &Stage,
    env: &Env<'_>,
    cur_limits: &Limits,
    now: &Probe,
    out: &mut Vec<Candidate>,
) -> Result<(), Diagnostic> {
    let moved: Vec<u32> = s
        .sinks
        .iter()
        .enumerate()
        .filter(|&(i, k)| i != s.crit && k.slack_ps > s.slack_ps + env.split_margin_ps)
        .filter_map(|(i, _)| u32::try_from(i).ok())
        .collect();
    if !moved.is_empty() {
        for b in env.buffers {
            if let Some(c) = split(s, env, cur_limits, &moved, b, now)? {
                out.push(c);
            }
        }
    }
    Ok(())
}

/// The estimate of a net in front of an input pin of the driver, with its driver (a cell or an
/// input port): the stage, and for a cell the delay to sink `path_sink`; a port gives no delay.
/// `None` when the model cannot judge it.
fn probe_net(
    env: &Env<'_>,
    drv: (LibCellId, u16, u32, Option<PortId>),
    at: Point,
    sinks: &[StageSink],
    path_sink: usize,
    edge: Option<usize>,
) -> Result<Option<Probe>, Diagnostic> {
    let (cell, out_pin, driver, port) = drv;
    match port {
        // The port stage: the delay of its driving cell and the wire to the path sink.
        Some(p) => Ok(env.cells.port_detail(p, at, sinks)?.map(|d| Probe {
            est: d.est(),
            path_ps: path_of(&d, path_sink, edge).unwrap_or(0.0),
            detail: d,
        })),
        None => probe(env.model, cell, out_pin, driver, at, sinks, path_sink, edge),
    }
}

/// What a swap of two input pins puts on the two input nets: their shares of the limits and the
/// change of the delay of the stage in front of each net (a negative cap change gives a gain).
#[derive(Clone, Debug, PartialEq)]
pub struct SwapLoads {
    /// The loads of the path net, then of the side net, as [`FanLoad`].
    pub loads: Vec<FanLoad>,
    /// The delay in ps that the stage in front of the net of pin `a` gains (the signal of the
    /// path arrives that much earlier); 0 without such a stage.
    pub gain_a_ps: f64,
    /// The same for the net of pin `b`.
    pub gain_b_ps: f64,
    /// The least slack in ps of the other sinks of the two nets now (`f64::INFINITY` for none).
    pub others_now_ps: f64,
    /// The same once the stage in front of each net carries the capacitance of the other pin.
    pub others_after_ps: f64,
}

/// What a swap of the input pins `a` (the path pin of the stage) and `b` of its driver puts on the
/// two input nets: the net of `a` takes the capacitance of pin `b` and the net of `b` that of pin
/// `a`. Each net is judged as a resize judges the net in front of its pins ([`FanLoad::accepts`],
/// the slews within the transition limit of the pin it gets, at the share). `None` when a net is
/// not acceptable or cannot be judged; a net with no driver stage (a constant) has no limits and
/// no entry. The path net comes first, then the side net.
///
/// # Errors
/// What the stage model reports.
pub fn swap_loads(
    s: &Stage,
    env: &Env<'_>,
    a: u16,
    b: u16,
) -> Result<Option<SwapLoads>, Diagnostic> {
    let mut out = SwapLoads {
        loads: Vec::with_capacity(2),
        gain_a_ps: 0.0,
        gain_b_ps: 0.0,
        others_now_ps: f64::INFINITY,
        others_after_ps: f64::INFINITY,
    };
    if let Some(f) = &s.fanin {
        let Some(pb) = env.cells.pin_data(s, NetRef::Path, s.cell, b) else {
            return Ok(None);
        };
        let drv = (f.cell, f.out_pin, f.driver, f.port);
        let Some(old) = probe_net(env, drv, f.at, &f.sinks, f.pin, f.edge)? else {
            return Ok(None);
        };
        let mut fs = f.sinks.clone();
        if let Some(k) = fs.get_mut(f.pin) {
            k.cap_ff = pb.cap_ff;
            k.pin = Some((s.cell, b));
        }
        let Some(new) = probe_net(env, drv, f.at, &fs, f.pin, f.edge)? else {
            return Ok(None);
        };
        let at = |e: StageEst| Shares::of(&f.limits, e, f.sink_trans_ps, env.limit_share);
        let load = FanLoad {
            driver: f.driver,
            before: at(old.est),
            after: at(new.est),
        };
        if !load.accepts(new.est) || new.est.worst_slew_ps > pb.max_trans_ps * env.limit_share {
            return Ok(None);
        }
        out.gain_a_ps = old.path_ps - new.path_ps;
        let o = Others::of(&f.slack_ps, &[f.pin], &old.detail, &new.detail);
        out.others_now_ps = out.others_now_ps.min(o.now);
        out.others_after_ps = out.others_after_ps.min(o.after);
        out.loads.push(load);
    }
    if let Some((i, sd)) = s
        .sides
        .iter()
        .enumerate()
        .find(|(_, sd)| sd.pins.iter().any(|p| p.1 == b))
    {
        let Some(pa) = env.cells.pin_data(s, NetRef::Side(i), s.cell, a) else {
            return Ok(None);
        };
        let drv = (sd.cell, sd.out_pin, sd.driver, sd.port);
        let at_b = sd.pins.iter().find(|p| p.1 == b).map_or(0, |p| p.0);
        let Some(old) = probe_net(env, drv, sd.at, &sd.sinks, at_b, None)? else {
            return Ok(None);
        };
        let mut fs = sd.sinks.clone();
        for &(k, pin) in &sd.pins {
            if pin == b
                && let Some(x) = fs.get_mut(k)
            {
                x.cap_ff = pa.cap_ff;
                x.pin = Some((s.cell, a));
            }
        }
        let Some(new) = probe_net(env, drv, sd.at, &fs, at_b, None)? else {
            return Ok(None);
        };
        let at = |e: StageEst| Shares::of(&sd.limits, e, sd.sink_trans_ps, env.limit_share);
        let load = FanLoad {
            driver: sd.driver,
            before: at(old.est),
            after: at(new.est),
        };
        if !load.accepts(new.est) || new.est.worst_slew_ps > pa.max_trans_ps * env.limit_share {
            return Ok(None);
        }
        out.gain_b_ps = old.path_ps - new.path_ps;
        let skip: Vec<usize> = sd.pins.iter().map(|p| p.0).collect();
        let o = Others::of(&sd.slack_ps, &skip, &old.detail, &new.detail);
        out.others_now_ps = out.others_now_ps.min(o.now);
        out.others_after_ps = out.others_after_ps.min(o.after);
        out.loads.push(load);
    }
    Ok(Some(out))
}

/// What a flop gets from the larger cell `cand` besides its own stage: the delay change of the
/// stage in front of the data pin and the setup time at the data slew the net gives; 0 for a
/// combinational driver.
fn flop_gain(s: &Stage, env: &Env<'_>, cand: LibCellId) -> Result<f64, Diagnostic> {
    if s.setup_pin.is_none() {
        return Ok(0.0);
    }
    let dn = dnet_gain(s, env, cand)?;
    Ok(dn.gain_ps
        + env
            .cells
            .setup_gain_ps(s, cand, dn.slew_now, dn.slew_new)
            .unwrap_or(0.0))
}

/// What a flop's larger data pin does to the net in front of it.
struct DnetGain {
    /// The delay in ps that the stage in front of the data pin gains when the driver becomes the
    /// new cell (negative for a larger pin).
    gain_ps: f64,
    /// The worse slew over the edges at the data pin now, in ps.
    slew_now: f64,
    /// The same with the pin of the new cell.
    slew_new: f64,
}

/// The delay in ps that the stage in front of the data pin of a sequential driver gains when the
/// driver becomes `cand` (negative for a larger pin), with the slews at the pin before and after:
/// the setup time is read at the slew the net gives. Zeros for a combinational driver or a net
/// that cannot be read.
fn dnet_gain(s: &Stage, env: &Env<'_>, cand: LibCellId) -> Result<DnetGain, Diagnostic> {
    let none = DnetGain {
        gain_ps: 0.0,
        slew_now: 0.0,
        slew_new: 0.0,
    };
    let Some(dp) = s.setup_pin else {
        return Ok(none);
    };
    let Some((i, sd)) = s
        .sides
        .iter()
        .enumerate()
        .find(|(_, sd)| sd.pins.iter().any(|p| p.1 == dp))
    else {
        return Ok(none);
    };
    let Some(k) = sd.pins.iter().find(|p| p.1 == dp).map(|p| p.0) else {
        return Ok(none);
    };
    let Some(pd) = env.cells.pin_data(s, NetRef::Side(i), cand, dp) else {
        return Ok(none);
    };
    let drv = (sd.cell, sd.out_pin, sd.driver, sd.port);
    let Some(old) = probe_net(env, drv, sd.at, &sd.sinks, k, None)? else {
        return Ok(none);
    };
    let mut fs = sd.sinks.clone();
    if let Some(x) = fs.get_mut(k) {
        x.cap_ff = pd.cap_ff;
        x.pin = Some((cand, dp));
    }
    let Some(new) = probe_net(env, drv, sd.at, &fs, k, None)? else {
        return Ok(none);
    };
    let worst = |d: &StageDetail| {
        slews_at(d, k)
            .into_iter()
            .filter(|v| v.is_finite())
            .fold(0.0, f64::max)
    };
    Ok(DnetGain {
        gain_ps: old.path_ps - new.path_ps,
        slew_now: worst(&old.detail),
        slew_new: worst(&new.detail),
    })
}

/// The estimate of the stage in front of each side input now; `None` when one cannot be judged.
fn sides_now(s: &Stage, env: &Env<'_>) -> Result<Option<Vec<Probe>>, Diagnostic> {
    let mut out = Vec::with_capacity(s.sides.len());
    for sd in &s.sides {
        let drv = (sd.cell, sd.out_pin, sd.driver, sd.port);
        let Some(p) = probe_net(env, drv, sd.at, &sd.sinks, 0, None)? else {
            return Ok(None);
        };
        out.push(p);
    }
    Ok(Some(out))
}

/// `sinks` with the pins `pins` (index in `sinks`, pin of the cell) at the capacitance of the
/// same pins of `cand`, and the smallest transition limit of those pins; `None` when `cand` has no
/// data for one.
fn with_pins(
    s: &Stage,
    env: &Env<'_>,
    net: NetRef,
    cand: LibCellId,
    pins: &[(usize, u16)],
    sinks: &mut [StageSink],
) -> Option<f64> {
    let mut lim = f64::INFINITY;
    for &(i, pin) in pins {
        let d = env.cells.pin_data(s, net, cand, pin)?;
        if let Some(k) = sinks.get_mut(i) {
            k.cap_ff = d.cap_ff;
            k.pin = Some((cand, pin));
        }
        lim = lim.min(d.max_trans_ps);
    }
    Some(lim)
}

/// What the new cell `cand` puts on the nets of the side input pins: each side net, with the
/// pins of the driver at the capacitance of the same pin of `cand`, acceptable by
/// [`FanLoad::accepts`] and with its slews within the transition limits of the new pins at the
/// share ([`FanLoad`]). `None` when a side net is not acceptable or `cand` has no data for a pin;
/// `cur` is the estimate of each side now.
fn side_loads(
    s: &Stage,
    env: &Env<'_>,
    cand: LibCellId,
    cur: &[Probe],
) -> Result<Option<(Vec<FanLoad>, Others)>, Diagnostic> {
    let mut others = Others::NONE;
    let mut out = Vec::with_capacity(s.sides.len());
    for (i, (sd, now)) in s.sides.iter().zip(cur).enumerate() {
        let mut sinks = sd.sinks.clone();
        let Some(pin_trans) = with_pins(s, env, NetRef::Side(i), cand, &sd.pins, &mut sinks) else {
            return Ok(None);
        };
        let drv = (sd.cell, sd.out_pin, sd.driver, sd.port);
        let Some(new) = probe_net(env, drv, sd.at, &sinks, 0, None)? else {
            return Ok(None);
        };
        let est = new.est;
        let at = |e: StageEst| Shares::of(&sd.limits, e, sd.sink_trans_ps, env.limit_share);
        let load = FanLoad {
            driver: sd.driver,
            before: at(now.est),
            after: at(est),
        };
        if !load.accepts(est) || est.worst_slew_ps > pin_trans * env.limit_share {
            return Ok(None);
        }
        let skip: Vec<usize> = sd.pins.iter().map(|p| p.0).collect();
        others = others.join(Others::of(&sd.slack_ps, &skip, &now.detail, &new.detail));
        out.push(load);
    }
    Ok(Some((out, others)))
}

/// The gain on the fan-in stage when the driver becomes `cand` with the data `cd` for the path
/// pin (`old` is its probe now) and the shares of the limits of the fan-in net before and after
/// ([`FanLoad`]): no gain and no load without a fan-in stage; `None` when the fan-in stage cannot
/// be judged or the new pins would break its limits ([`FanLoad::accepts`], the transition limits
/// of the new pins at the share). The pins of the driver tied to the same net count as well.
fn fanin_gain(
    s: &Stage,
    env: &Env<'_>,
    cand: LibCellId,
    cd: &CellData,
    old: Option<&Probe>,
) -> Result<Option<(f64, Vec<FanLoad>, Others)>, Diagnostic> {
    let (Some(f), Some(old)) = (&s.fanin, old) else {
        return Ok(Some((0.0, Vec::new(), Others::NONE)));
    };
    let mut fs = f.sinks.clone();
    if let Some(p) = fs.get_mut(f.pin) {
        p.cap_ff = cd.in_cap_ff;
        p.pin = Some((cand, s.in_pin));
    }
    let Some(tie_trans) = with_pins(s, env, NetRef::Path, cand, &f.ties, &mut fs) else {
        return Ok(None);
    };
    let drv = (f.cell, f.out_pin, f.driver, f.port);
    let Some(fe) = probe_net(env, drv, f.at, &fs, f.pin, f.edge)? else {
        return Ok(None);
    };
    let at = |e: StageEst| Shares::of(&f.limits, e, f.sink_trans_ps, env.limit_share);
    let load = FanLoad {
        driver: f.driver,
        before: at(old.est),
        after: at(fe.est),
    };
    // The new input pins load every sink of the fan-in net: its slews stay within the limits of
    // the net and of the new pins.
    if !load.accepts(fe.est)
        || fe.est.worst_slew_ps > cd.in_max_trans_ps.min(tie_trans) * env.limit_share
    {
        return Ok(None);
    }
    let mut skip = vec![f.pin];
    skip.extend(f.ties.iter().map(|t| t.0));
    let others = Others::of(&f.slack_ps, &skip, &old.detail, &fe.detail);
    Ok(Some((old.path_ps - fe.path_ps, vec![load], others)))
}

/// Whether every moved sink of a split still ends no worse than the path. A moved sink is reached
/// through the driver, its wire to the buffer, the buffer and its wire to the sink; the change of
/// its arrival is the whole difference to the stage as it is, per edge (`np` is the driver stage
/// after the split with the index of the buffer input, `bd` the stage of the buffer).
fn moved_sinks_survive(
    s: &Stage,
    moved: &[u32],
    now: &Probe,
    (np, buf_at): (&StageDetail, usize),
    bd: &StageDetail,
) -> bool {
    for (j, &i) in moved.iter().enumerate() {
        let i = i as usize;
        let mut worse = 0.0_f64;
        for e in 0..2 {
            let wire = |d: &StageDetail, k: usize| d.sink[e].get(k).map_or(0.0, |w| w.delay_ps);
            let old = now.detail.delay_ps[e] + wire(&now.detail, i);
            let new = np.delay_ps[e] + wire(np, buf_at) + bd.delay_ps[e] + wire(bd, j);
            if old.is_finite() && new.is_finite() {
                worse = worse.max(new - old);
            }
        }
        if s.sinks[i].slack_ps - worse < s.slack_ps {
            return false;
        }
    }
    true
}

#[allow(clippy::too_many_lines, reason = "the checks of one split in order")]
fn split(
    s: &Stage,
    env: &Env<'_>,
    lim: &Limits,
    moved: &[u32],
    b: &BufferCell,
    now: &Probe,
) -> Result<Option<Candidate>, Diagnostic> {
    let n = i64::try_from(moved.len()).unwrap_or(i64::MAX);
    let (mut sx, mut sy) = (0_i64, 0_i64);
    for &i in moved {
        let at = s.sinks[i as usize].at;
        sx += i64::from(at.x);
        sy += i64::from(at.y);
    }
    // The buffer output sits at the centroid of the moved sinks.
    let out_at = Point {
        x: i32::try_from(sx.div_euclid(n)).unwrap_or(0),
        y: i32::try_from(sy.div_euclid(n)).unwrap_or(0),
    };
    let origin = Point {
        x: out_at.x.saturating_sub(b.out_off.x),
        y: out_at.y.saturating_sub(b.out_off.y),
    };
    let mut is_moved = vec![false; s.sinks.len()];
    for &i in moved {
        is_moved[i as usize] = true;
    }
    let mut kept: Vec<StageSink> = Vec::new();
    let mut moved_sinks: Vec<StageSink> = Vec::new();
    let (mut kept_fo, mut moved_fo) = (b.in_fanout, 0.0);
    let mut kept_crit = 0;
    for (i, k) in s.sinks.iter().enumerate() {
        let sk = StageSink {
            at: k.at,
            cap_ff: k.cap_ff,
            pin: k.pin,
        };
        if is_moved[i] {
            moved_sinks.push(sk);
            moved_fo += k.fanout;
        } else {
            if i == s.crit {
                kept_crit = kept.len();
            }
            kept.push(sk);
            kept_fo += k.fanout;
        }
    }
    kept.push(StageSink {
        at: b.in_at(origin),
        cap_ff: b.in_cap_ff,
        pin: None,
    });
    let Some(np) = probe(
        env.model, s.cell, s.out_pin, s.driver, s.at, &kept, kept_crit, s.edge,
    )?
    else {
        return Ok(None);
    };
    let new = np.est;
    if !within(lim, new, kept_fo, s.sink_trans_ps, env.limit_share)
        || new.worst_slew_ps > b.in_max_trans * env.limit_share
    {
        return Ok(None);
    }
    // The buffer is timed at the slew its own input pin gets from the driver stage, not at the
    // worst slew of that stage.
    let buf_at = kept.len() - 1;
    let in_slew = slews_at(&np.detail, buf_at)
        .into_iter()
        .filter(|v| v.is_finite())
        .fold(0.0, f64::max);
    let bd = env
        .model
        .stage_detail(b.cell, b.out_at(origin), &moved_sinks, in_slew)?;
    let be = bd.est();
    if !moved_sinks_survive(s, moved, now, (&np.detail, buf_at), &bd) {
        return Ok(None);
    }
    let blim = Limits {
        max_cap_ff: b.out_max_cap,
        max_trans_ps: b.out_max_trans,
        max_fanout: b.out_max_fanout,
    };
    if !within(&blim, be, moved_fo, s.sink_trans_ps, env.limit_share) {
        return Ok(None);
    }
    // The path pin keeps its place among the kept sinks; the slew it gets changes the stage behind.
    let behind = next_gain(s, env, (&now.detail, s.crit), (&np.detail, kept_crit))?;
    let (Some(gain_fs), Some(area)) = (
        to_fs(now.path_ps - np.path_ps + behind),
        area_fp(b.area_um2, env.site_um2),
    ) else {
        return Ok(None);
    };
    if gain_fs <= 0 {
        return Ok(None);
    }
    Ok(Some(Candidate {
        stage: s.id,
        mv: Move::Split {
            inst: s.inst,
            buffer: b.cell,
            sinks: moved.to_vec(),
            at: origin,
        },
        gain_fs,
        area_fp: area,
        score: score(gain_fs, area),
        claims: claims(s),
        fanin: Vec::new(),
    }))
}

/// The best candidate of a stage: the first of [`candidates`].
///
/// # Errors
/// As [`candidates`].
pub fn best(s: &Stage, env: &Env<'_>, dirs: &Dirs) -> Result<Option<Candidate>, Diagnostic> {
    Ok(candidates(s, env, dirs)?.into_iter().next())
}
