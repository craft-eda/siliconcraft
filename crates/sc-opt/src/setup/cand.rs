//! The candidates of a stage, their gain, score and claims.

use std::cmp::{Ordering, Reverse};

use sc_api::diag::Diagnostic;
use sc_buffer::{BufferCell, StageEst, StageModel, StageSink};
use sc_core::geom::Point;
use sc_core::id::{InstId, LibCellId, NetId};

use super::dirs::{Dir, Dirs};
use super::stage::{CellData, Class, Env, Limits, Stage};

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
}

impl Move {
    /// The kind of the move.
    #[must_use]
    pub fn kind(&self) -> Kind {
        match self {
            Move::Resize { .. } => Kind::Resize,
            Move::Split { .. } => Kind::Split,
        }
    }

    fn cell(&self) -> LibCellId {
        match self {
            Move::Resize { to, .. } => *to,
            Move::Split { buffer, .. } => *buffer,
        }
    }

    fn inst(&self) -> InstId {
        match self {
            Move::Resize { inst, .. } | Move::Split { inst, .. } => *inst,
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

/// A stage seen by the model: its estimate and the delay on the path, the larger over the two
/// edges of the cell delay plus the wire delay to the path sink.
struct Probe {
    est: StageEst,
    path_ps: f64,
}

/// The probe of the stage of a driver; `None` when the model has no delay for the cell on either
/// edge (no arc to the output), so the cell cannot be judged and is not proposed.
fn probe(
    model: &dyn StageModel,
    cell: LibCellId,
    out_pin: u16,
    driver: u32,
    at: Point,
    sinks: &[StageSink],
    path_sink: usize,
) -> Result<Option<Probe>, Diagnostic> {
    let d = model.driver_stage_detail(cell, out_pin, driver, at, sinks)?;
    let mut path = f64::NAN;
    for e in 0..2 {
        let wire = d.sink[e]
            .get(path_sink)
            .map_or(0.0, |w| w.delay_ps)
            .max(0.0);
        let v = d.delay_ps[e] + wire;
        if v.is_finite() {
            path = path.max(v);
        }
    }
    Ok(path.is_finite().then(|| Probe {
        est: d.est(),
        path_ps: path,
    }))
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
        })
        .collect()
}

/// All candidates of a stage with a positive estimated gain, within `limit_share` of the
/// design-rule limits, best first ([`rank`]). A stage that is not [`Class::Data`] has none. The
/// gain of a resize is the delay change of the stage (the model's estimate with the new cell at
/// its pin place) plus the delay change of the fan-in stage from the new pin capacitance; the
/// gain of a split is the delay change of the driver stage with the moved sinks replaced by the
/// buffer input. Each delay is the larger over the two edges of the cell delay plus the wire
/// delay to the path sink (the arc of the path pin is not told apart). A cell the model has no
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
    let Some(now) = probe(env.model, s.cell, s.out_pin, s.driver, s.at, &sinks, s.crit)? else {
        return Ok(Vec::new());
    };
    let d_cur = now.path_ps;
    let fan_cur = match &s.fanin {
        Some(f) => {
            let Some(p) = probe(
                env.model, f.cell, f.out_pin, f.driver, f.at, &f.sinks, f.pin,
            )?
            else {
                return Ok(Vec::new());
            };
            debug_assert!(f.pin < f.sinks.len(), "the fan-in path pin is a sink");
            Some(p.path_ps)
        }
        None => None,
    };
    let fanout: f64 = s.sinks.iter().map(|k| k.fanout).sum();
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
            env.model, cand, s.out_pin, s.driver, cd.out_at, &sinks, s.crit,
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
        let Some(fan) = fanin_gain(s, env, &cd, fan_cur)? else {
            continue;
        };
        let gain = d_cur - new.path_ps + fan;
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
        });
    }

    let moved: Vec<u32> = s
        .sinks
        .iter()
        .enumerate()
        .filter(|&(i, k)| i != s.crit && k.slack_ps > s.slack_ps + env.split_margin_ps)
        .filter_map(|(i, _)| u32::try_from(i).ok())
        .collect();
    if !moved.is_empty() {
        for b in env.buffers {
            if let Some(c) = split(s, env, &cur.limits, &moved, b, d_cur)? {
                out.push(c);
            }
        }
    }
    out.sort_by(rank);
    Ok(out)
}

/// The gain on the fan-in stage when the driver gets the input pin of `cd` (`old` is its path
/// delay now): 0 without a fan-in stage; `None` when the fan-in stage cannot be judged or the
/// larger pin would break its limits.
fn fanin_gain(
    s: &Stage,
    env: &Env<'_>,
    cd: &CellData,
    old: Option<f64>,
) -> Result<Option<f64>, Diagnostic> {
    let (Some(f), Some(old)) = (&s.fanin, old) else {
        return Ok(Some(0.0));
    };
    let mut fs = f.sinks.clone();
    if let Some(p) = fs.get_mut(f.pin) {
        p.cap_ff = cd.in_cap_ff;
    }
    let Some(fe) = probe(env.model, f.cell, f.out_pin, f.driver, f.at, &fs, f.pin)? else {
        return Ok(None);
    };
    // The larger input pin loads every sink of the fan-in net: its slews stay within the
    // limits of the net and of the new input pin.
    if !within(&f.limits, fe.est, 0.0, f.sink_trans_ps, env.limit_share)
        || fe.est.worst_slew_ps > cd.in_max_trans_ps * env.limit_share
    {
        return Ok(None);
    }
    Ok(Some(old - fe.path_ps))
}

fn split(
    s: &Stage,
    env: &Env<'_>,
    lim: &Limits,
    moved: &[u32],
    b: &BufferCell,
    d_cur: f64,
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
    });
    let Some(np) = probe(
        env.model, s.cell, s.out_pin, s.driver, s.at, &kept, kept_crit,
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
    let be = env
        .model
        .estimate(b.cell, b.out_at(origin), &moved_sinks, new.worst_slew_ps)?;
    // A moved sink gets the delay of the buffer: it must not become worse than the path.
    if moved
        .iter()
        .any(|&i| s.sinks[i as usize].slack_ps - be.delay_ps < s.slack_ps)
    {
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
    let (Some(gain_fs), Some(area)) =
        (to_fs(d_cur - np.path_ps), area_fp(b.area_um2, env.site_um2))
    else {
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
    }))
}

/// The best candidate of a stage: the first of [`candidates`].
///
/// # Errors
/// As [`candidates`].
pub fn best(s: &Stage, env: &Env<'_>, dirs: &Dirs) -> Result<Option<Candidate>, Diagnostic> {
    Ok(candidates(s, env, dirs)?.into_iter().next())
}
