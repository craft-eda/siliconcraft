//! The choice of a buffer for a cluster.
//!
//! Our rule: the buffer with the smallest area (ties: the lower cell ID) whose stage, at the
//! centroid of the cluster, keeps the load, the worst slew and the fanout within `limit_share`
//! times the limits. The gain target `opt.fanout_gain` (that of \[@rezvani03\]) does not enter
//! the choice: it sets the size of the clusters, and a load per input capacitance bound on the
//! choice would force every full cluster onto the largest buffer. When none meets the limits,
//! the largest allowed buffer.

use craft_api::diag::Diagnostic;
use craft_core::geom::Point;

use crate::cluster::Cx;
use crate::stage::{BufferCell, StageModel, StageSink};

/// The buffers ordered by area, then cell ID: the order the choice tries them in.
#[must_use]
pub fn by_area(buffers: &[BufferCell]) -> Vec<usize> {
    let mut o: Vec<usize> = (0..buffers.len()).collect();
    o.sort_by(|&a, &b| {
        buffers[a]
            .area_um2
            .total_cmp(&buffers[b].area_um2)
            .then(buffers[a].cell.raw().cmp(&buffers[b].cell.raw()))
    });
    o
}

/// The largest allowed buffer: the largest capacitance limit, then the largest input
/// capacitance, then the lower cell ID. An absent limit counts as the largest.
#[must_use]
pub fn largest(buffers: &[BufferCell]) -> usize {
    let mut best = 0;
    for (i, b) in buffers.iter().enumerate().skip(1) {
        let cur = &buffers[best];
        let key = |x: &BufferCell| (x.out_max_cap, x.in_cap_ff);
        let (a, c) = (key(b), key(cur));
        let better = a.0.total_cmp(&c.0).then(a.1.total_cmp(&c.1));
        if better.is_gt() || (better.is_eq() && b.cell.raw() < cur.cell.raw()) {
            best = i;
        }
    }
    best
}

/// A stage to serve: where its buffer sits, its sinks, their fanout load and the smallest
/// transition limit of the sinks.
pub struct Stage<'a> {
    /// The place of the buffer.
    pub at: Point,
    /// The sinks.
    pub sinks: &'a [StageSink],
    /// The sum of the fanout loads of the sinks.
    pub fanout: f64,
    /// The smallest transition limit of the sinks in ps.
    pub min_trans: f64,
}

/// The index in `buffers` of the buffer for `st`; `order` is [`by_area`] and `largest` the
/// fallback.
///
/// # Errors
/// What the stage model reports.
pub fn pick(
    cx: &Cx<'_>,
    buffers: &[BufferCell],
    order: &[usize],
    largest: usize,
    st: &Stage<'_>,
) -> Result<usize, Diagnostic> {
    let cap: f64 = st.sinks.iter().map(|s| s.cap_ff).sum();
    for &i in order {
        let b = &buffers[i];
        // The gain target sizes the clusters (the stage of the largest buffer, `Cx::cut`); the
        // choice is by the limits alone, so a stage of any load within them gets the least area.
        let cap_lim = cx.knobs.share * b.out_max_cap;
        let fo_lim = cx.knobs.share * b.out_max_fanout.min(cx.knobs.max_fanout);
        if cap > cap_lim || st.fanout > fo_lim {
            continue;
        }
        let est = cx
            .model
            .estimate(b.cell, b.out_at(st.at), st.sinks, cx.in_slew(b))?;
        if est.load_ff <= cap_lim
            && est.worst_slew_ps <= cx.knobs.share * b.out_max_trans.min(st.min_trans)
        {
            return Ok(i);
        }
    }
    Ok(largest)
}

/// The buffer of [`pick`] for `st` and the required time at its input: the least, over its
/// sinks, of the required time of the sink (`q`, parallel to `st.sinks`) less the wire delay to
/// it, less the delay of the stage, from the stage model at the input slew `slew` (the
/// caller's, such as [`target_slew`]), so the level above can rank the buffer input among its
/// terminals. A sink with no required time ([`crate::Q_FREE`]) is left out; with none left the
/// input has none either.
///
/// # Errors
/// What the stage model reports.
pub fn pick_timed(
    cx: &Cx<'_>,
    buffers: &[BufferCell],
    order: &[usize],
    largest: usize,
    st: &Stage<'_>,
    q: &[f64],
    slew: f64,
) -> Result<(usize, f64), Diagnostic> {
    let idx = pick(cx, buffers, order, largest, st)?;
    let cell = &buffers[idx];
    let det = cx
        .model
        .stage_detail(cell.cell, cell.out_at(st.at), st.sinks, slew)?;
    let mut wires = Vec::new();
    det.worst_sinks(&mut wires);
    let mut req = f64::INFINITY;
    for (sink, &q_sink) in q.iter().enumerate() {
        if q_sink >= crate::Q_FREE {
            continue;
        }
        let wire = wires.get(sink).map_or(0.0, |w| w.delay_ps);
        req = req.min(q_sink - wire);
    }
    if !req.is_finite() {
        return Ok((idx, crate::Q_FREE));
    }
    Ok((idx, req - det.est().delay_ps))
}

/// The largest allowed buffer of `buffers` (see [`largest`]), `None` for an empty list.
#[must_use]
pub fn largest_of(buffers: &[BufferCell]) -> Option<&BufferCell> {
    (!buffers.is_empty()).then(|| &buffers[largest(buffers)])
}

/// Ignore the delay of a buffer above this load over its input capacitance: the cut-off of
/// `bufferSizeOutmatched` of the resizer source, 20 times the input capacitance (`openroad-rsz-source`
/// in `docs/references.toml`, public source code, not a paper; the design page "Buffer choice"
/// cites it). Far from the gain the sizing aims at.
const FAST_CAP_RATIO: f64 = 20.0;

/// The delay of `b` driving a pin load of `load` fF at the input slew `slew` ps, no limit
/// checked.
fn delay_at(
    model: &dyn StageModel,
    b: &BufferCell,
    load: f64,
    slew: f64,
) -> Result<f64, Diagnostic> {
    let out = b.out_at(Point { x: 0, y: 0 });
    let sink = [StageSink {
        at: out,
        cap_ff: load,
        pin: None,
    }];
    Ok(model.estimate(b.cell, out, &sink, slew)?.delay_ps)
}

/// The drive resistance of a buffer in ps per fF: the largest slope of its delay between
/// adjacent points of its load axis. 0 for a model with fewer than two points (ours: the source
/// below reads it from the library cell).
fn drive_resistance(model: &dyn StageModel, b: &BufferCell, slew: f64) -> Result<f64, Diagnostic> {
    let axis = model.load_axis(b.cell);
    let mut r = 0.0_f64;
    for w in axis.windows(2) {
        let (d0, d1) = (
            delay_at(model, b, w[0], slew)?,
            delay_at(model, b, w[1], slew)?,
        );
        if w[1] > w[0] {
            r = r.max((d1 - d0) / (w[1] - w[0]));
        }
    }
    Ok(r)
}

/// The target slew of the buffer list, as `findBufferTargetSlews` of the `OpenROAD` resizer
/// \[@openroad-rsz-source\] (BSD source, `rsz/src/Resizer.cc`): each buffer drives ten times its own
/// input capacitance, the input slew is the slew found for the previous round (0 at the start),
/// and the target is the mean over the buffers of the output slew; three rounds. The delays of
/// the outmatch test and the drive resistance are taken at this slew, not at the transition
/// limit of a pin (a Liberty limit of nanoseconds makes every buffer look alike). 0 for an
/// empty list.
///
/// # Errors
/// What the stage model reports.
pub fn target_slew(model: &dyn StageModel, buffers: &[BufferCell]) -> Result<f64, Diagnostic> {
    if buffers.is_empty() {
        return Ok(0.0);
    }
    let mut slew = 0.0_f64;
    for _ in 0..3 {
        let mut sum = 0.0;
        for b in buffers {
            let out = b.out_at(Point { x: 0, y: 0 });
            let sink = [StageSink {
                at: out,
                cap_ff: 10.0 * b.in_cap_ff,
                pin: None,
            }];
            let d = model.stage_detail(b.cell, out, &sink, slew)?;
            sum += d.out_slew_ps.iter().copied().fold(0.0_f64, f64::max);
        }
        #[allow(clippy::cast_precision_loss, reason = "a buffer count")]
        let n = buffers.len() as f64;
        slew = sum / n;
    }
    Ok(slew)
}

/// Whether `better` outmatches `worse`, as `bufferSizeOutmatched` of the `OpenROAD`
/// resizer \[@openroad-rsz-source\] (BSD source, `rsz/src/Resizer.cc`): at every test load `better` is
/// no slower than `worse` once the extra input capacitance of `better` is charged at the drive
/// resistance `r_max`. The test loads are the merged, ascending, distinct points of the load axes
/// of both buffers that are at most the capacitance limit of `worse` (`share` times it; none
/// when it is 0) and below 20 times the smaller of the two input capacitances. Only the limits of
/// `worse` are checked. With no load tested the answer is `false`. The delays are at the input
/// target slew of the list (`target_slew`).
fn outmatches(
    model: &dyn StageModel,
    worse: &BufferCell,
    better: &BufferCell,
    r_max: f64,
    share: f64,
    slew: f64,
) -> Result<bool, Diagnostic> {
    let penalty = r_max * (better.in_cap_ff - worse.in_cap_ff).max(0.0);
    // No limit (0) for a share of 0: 0 times an infinite capacitance is NaN, which no load meets.
    let limit = if share == 0.0 {
        0.0
    } else {
        share * worse.out_max_cap
    };
    let mut pts = model.load_axis(worse.cell);
    pts.extend(model.load_axis(better.cell));
    pts.sort_by(f64::total_cmp);
    pts.dedup();
    let cutoff = FAST_CAP_RATIO * better.in_cap_ff.min(worse.in_cap_ff);
    let mut tested = false;
    for p in pts {
        if (limit == 0.0 || p <= limit) && p < cutoff {
            tested = true;
            let bd = delay_at(model, better, p, slew)?;
            let wd = delay_at(model, worse, p, slew)?;
            if bd + penalty > wd {
                return Ok(false);
            }
        }
    }
    Ok(tested)
}

/// The delay-pruned buffer list: the indices into `buffers`, ascending, of the buffers that the
/// rule of `findFastBuffers` of the `OpenROAD` resizer \[@openroad-rsz-source\] (BSD source,
/// `rsz/src/Resizer.cc`) keeps. The buffers are sorted by input capacitance (ties: cell ID) and
/// kept on a stack: a buffer that the top outmatches is dropped; otherwise it pops every top that
/// it outmatches and goes on the stack. `r_max` is the largest drive resistance over the
/// buffers (see `drive_resistance`). Both are checked through `model`. Cost: buffers^2 times the
/// load points times 2 stage estimates, once per command. The output is a function of the inputs
/// only.
///
/// # Errors
/// What the stage model reports.
pub fn fast_buffers(
    model: &dyn StageModel,
    buffers: &[BufferCell],
    share: f64,
) -> Result<Vec<usize>, Diagnostic> {
    let slew = target_slew(model, buffers)?;
    let mut r_max = 0.0_f64;
    for b in buffers {
        r_max = r_max.max(drive_resistance(model, b, slew)?);
    }
    fast_buffers_with(model, buffers, share, r_max)
}

/// [`fast_buffers`] with the drive resistance `r_max` given: the published resizer takes it from
/// the buffer of the lowest drive of its pruned list (`findFastBuffers`), which need not be the
/// largest over `buffers`.
///
/// # Errors
/// What the stage model reports.
pub fn fast_buffers_with(
    model: &dyn StageModel,
    buffers: &[BufferCell],
    share: f64,
    r_max: f64,
) -> Result<Vec<usize>, Diagnostic> {
    let slew = target_slew(model, buffers)?;
    let mut order: Vec<usize> = (0..buffers.len()).collect();
    order.sort_by(|&a, &b| {
        buffers[a]
            .in_cap_ff
            .total_cmp(&buffers[b].in_cap_ff)
            .then(buffers[a].cell.raw().cmp(&buffers[b].cell.raw()))
            .then(a.cmp(&b))
    });
    let mut stack: Vec<usize> = Vec::new();
    for size in order {
        let Some(&top) = stack.last() else {
            stack.push(size);
            continue;
        };
        if outmatches(model, &buffers[size], &buffers[top], r_max, share, slew)? {
            continue;
        }
        while let Some(&t) = stack.last() {
            if !outmatches(model, &buffers[t], &buffers[size], r_max, share, slew)? {
                break;
            }
            stack.pop();
        }
        stack.push(size);
    }
    stack.sort_unstable();
    Ok(stack)
}
