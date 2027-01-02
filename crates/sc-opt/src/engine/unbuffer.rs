//! The unbuffer move of the legacy sequence (`move/UnbufferGenerator.cc`, `Resizer::
//! estimatedSlackOK` \[@openroad-rsz-setup-code\]): a buffer on the path is taken out when the
//! driver in front can absorb its loads and no load or side input loses slack by the estimate.
//!
//! The estimate follows `estimatedSlackOK`: the driver in front at the lumped load with and
//! without the buffer, and the slew at each load of the two nets from the two Steiner trees
//! stitched at the buffer ([`stitched_slews`]): the new slew of the driver plus the slew each
//! wire adds, scaled by the factors that bring the trees to the slews the timer has now. The
//! change of the delay through each cell that is a load of either net, or a side input, follows.

use craft_api::diag::Diagnostic;
use craft_core::geom::Point;
use craft_core::id::InstId;
use sc_buffer::StageSink;
use sc_timing::Scenario;
use sc_timing::types::{El, Rf, VertexId};

use super::buftree::{Bn, Kind, LoadIn, dist, from_tree};
use super::elmore::{shape_factor, wire_slew};
use super::family::{Edit, Unbuffer};
use super::moves::{MoveEnv, Target};
use super::read::OutPin;
use super::rebuf::tree_of;
use crate::hooks::{EngineFault, armed};
use crate::setup::FanIn;

/// The fanout below which a driver may take the loads of a buffer when it has no limit
/// (`kBufferRemovalMaxFanout`).
pub const MAX_FANOUT: f64 = 10.0;

/// The share of a negative slack a side input may lose (`kSlackDegradRatioLimit`).
pub const DEGRAD_RATIO: f64 = 0.1;

/// Whether the loads of a buffer fit the fanout of the driver in front (`passesFanoutGuard`):
/// with a limit the new fanout must be within it, else within [`MAX_FANOUT`].
#[must_use]
pub fn fanout_ok(driver_fanout: f64, buffer_fanout: f64, limit: f64) -> bool {
    let new = driver_fanout + buffer_fanout - 1.0;
    if limit > 0.0 && limit.is_finite() {
        new <= limit
    } else {
        new <= MAX_FANOUT
    }
}

/// Whether a side input with the slack `old` loses too much when the driver slows by `degrad`
/// (the test of the side inputs in `estimatedSlackOK`): it must not end below 0 unless it was
/// below 0 and loses at most a tenth of it.
#[must_use]
pub fn side_ok(old: f64, degrad: f64, margin: f64) -> bool {
    let new = old - degrad - margin;
    if new >= 0.0 {
        return true;
    }
    let lost = old - new;
    !(old >= 0.0 || lost > DEGRAD_RATIO * old.abs())
}

/// Whether a cell whose input slew changes keeps its slack (`estimateInputSlewImpact`): at
/// every output the worse delay change plus `adjust` must not leave the slack below its old
/// value (`improves`: a load, which is accepted when its slack does not fall) or below 0 (a side
/// input). `delays` are the delay change per output pin with its old slack.
#[must_use]
pub fn impact_ok(outs: &[(f64, f64)], adjust: f64, margin: f64, improves: bool) -> bool {
    outs.iter().all(|&(diff, slack)| {
        let old = slack - margin;
        let new = old - diff - adjust - margin;
        if improves {
            old <= new || super::buftree::fuzzy_eq(old, new)
        } else {
            new >= 0.0
        }
    })
}

/// The worst change of the delay of the outputs of a cell when its input slews go from `old`
/// to `new` (index 0 rise, 1 fall), with the old slack of each output.
fn changes(env: &MoveEnv<'_>, outs: &[OutPin], old: [f64; 2], new: [f64; 2]) -> Vec<(f64, f64)> {
    outs.iter()
        .map(|o| {
            let d = |slew: [f64; 2], rf: Rf| {
                env.calc
                    .gate_delay_ps(o.cell, o.lib_pin, Some(rf), slew, o.load_ff)
                    .unwrap_or(0.0)
            };
            let diff = Rf::ALL
                .iter()
                .map(|&rf| d(new, rf) - d(old, rf))
                .fold(f64::NEG_INFINITY, f64::max);
            (diff, o.slack_ps)
        })
        .collect()
}

/// The late slew of a vertex per edge in ps.
fn slew_of(env: &MoveEnv<'_>, v: u32) -> [f64; 2] {
    env.rd
        .tr
        .timer()
        .slew_ready(VertexId(v), Scenario(0))
        .map_or([0.0; 2], |s| {
            let l = s[El::Late.idx()];
            [
                if l[0].is_finite() { l[0] } else { 0.0 },
                if l[1].is_finite() { l[1] } else { 0.0 },
            ]
        })
}

/// A load of one of the two nets, by its index among the sinks of its net.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Load {
    /// A sink of the net of the driver in front.
    Front(usize),
    /// A sink of the net of the buffer.
    Behind(usize),
}

/// A node of a tree for the slew: the capacitance seen from above in fF and what is below.
#[derive(Debug)]
struct Tn {
    cap: f64,
    kind: Tk,
}

#[derive(Debug)]
enum Tk {
    Load(Load),
    /// A wire of this length in dbu to the node below.
    Wire(f64, Box<Tn>),
    Junction(Box<Tn>, Box<Tn>),
}

/// The tree of a net as a [`Tn`]; `leaf` makes the node of load `k` with its capacitance.
fn conv(b: &Bn, c: f64, leaf: &dyn Fn(usize, f64) -> Tn) -> Tn {
    match &b.kind {
        Kind::Load(k) => leaf(*k, b.cap),
        Kind::Wire(ch) | Kind::Buffer(_, ch) => {
            let below = conv(ch, c, leaf);
            #[allow(clippy::cast_precision_loss, reason = "dbu")]
            let len = dist(b.at, ch.at) as f64;
            Tn {
                cap: below.cap + len * c,
                kind: Tk::Wire(len, Box::new(below)),
            }
        }
        Kind::Junction(x, y) => {
            let (x, y) = (conv(x, c, leaf), conv(y, c, leaf));
            Tn {
                cap: x.cap + y.cap,
                kind: Tk::Junction(Box::new(x), Box::new(y)),
            }
        }
    }
}

/// The slew at each load of `n` when its root has `slew`: each wire adds
/// `len * r * (cap below + len * c / 2) * shape` (`estimateSlewsInTree`).
fn walk(n: &Tn, slew: f64, wire: (f64, f64), shape: f64, out: &mut Vec<(Load, f64)>) {
    match &n.kind {
        Tk::Load(l) => out.push((*l, slew)),
        Tk::Wire(len, ch) => {
            let t = wire_slew(len * wire.0, len * wire.1, ch.cap, shape);
            walk(ch, slew + t, wire, shape, out);
        }
        Tk::Junction(a, b) => {
            walk(a, slew, wire, shape, out);
            walk(b, slew, wire, shape, out);
        }
    }
}

/// The slews the timer has with the buffer in place, the worse edge, in ps.
pub struct Now<'a> {
    /// At the output pin of the driver in front.
    pub driver: f64,
    /// At the input pin of the buffer.
    pub buffer_in: f64,
    /// At the output pin of the buffer.
    pub buffer_out: f64,
    /// At each load of the buffer.
    pub behind: &'a [f64],
}

/// What the estimate of the slews after the removal reads: the two nets, the wire and what the
/// timer has now.
pub struct Nets<'a> {
    /// The tree of the net of the driver in front, from its pin; the buffer is load `front_pin`.
    pub front: &'a Bn,
    /// The tree of the net of the buffer, from its output pin.
    pub behind: &'a Bn,
    /// The index of the buffer among the sinks of the driver in front.
    pub front_pin: usize,
    /// The place of the input pin of the buffer.
    pub buffer_in: Point,
    /// The wire in kOhm and fF per dbu.
    pub wire: (f64, f64),
    /// The shape factor of a wire slew.
    pub shape: f64,
    /// The slews now.
    pub now: Now<'a>,
}

/// A factor that scales an estimate to the value the timer has, 1 for an estimate of 0
/// (`fuzzyZero`).
fn calib(actual: f64, estimated: f64) -> f64 {
    if estimated.abs() < 1e-15 {
        1.0
    } else {
        actual / estimated
    }
}

/// The slew at each load of the driver in front but the buffer, and at each load of the buffer,
/// when the buffer is taken out and the driver in front has the slew `after` at its output
/// (`estimateSlewsAfterBufferRemoval`): the two trees are stitched at the buffer and the slew is
/// read down the stitched tree. The loads of the buffer are scaled by the factor of the net in
/// front (the estimate at the buffer against the slew the timer has there) and by that of their
/// own path from the buffer; the loads of the driver in front are not scaled.
#[must_use]
pub fn stitched_slews(n: &Nets<'_>, after: f64) -> Vec<(Load, f64)> {
    let c = n.wire.1;
    let front_leaf = |k: usize, cap: f64| Tn {
        cap,
        kind: Tk::Load(Load::Front(k)),
    };
    let behind_leaf = |k: usize, cap: f64| Tn {
        cap,
        kind: Tk::Load(Load::Behind(k)),
    };
    let mut est = Vec::new();
    // The net in front as it is: the slew at the buffer.
    walk(
        &conv(n.front, c, &front_leaf),
        n.now.driver,
        n.wire,
        n.shape,
        &mut est,
    );
    let in_calib = est
        .iter()
        .find(|e| e.0 == Load::Front(n.front_pin))
        .map_or(1.0, |e| calib(n.now.buffer_in, e.1));
    // The net of the buffer as it is: the slew at each of its loads.
    est.clear();
    walk(
        &conv(n.behind, c, &behind_leaf),
        n.now.buffer_out,
        n.wire,
        n.shape,
        &mut est,
    );
    let mut factor = vec![in_calib; n.now.behind.len()];
    for &(l, e) in &est {
        if let Load::Behind(k) = l
            && let (Some(f), Some(&a)) = (factor.get_mut(k), n.now.behind.get(k))
        {
            *f = in_calib * calib(a, e);
        }
    }
    // The stitched net: the buffer is a wire from its input pin to its output pin and the net
    // below.
    let out_at = n.behind.at;
    let join = |k: usize, cap: f64| -> Tn {
        if k != n.front_pin {
            return front_leaf(k, cap);
        }
        let inner = conv(n.behind, c, &behind_leaf);
        if out_at == n.buffer_in {
            return inner;
        }
        #[allow(clippy::cast_precision_loss, reason = "dbu")]
        let len = dist(n.buffer_in, out_at) as f64;
        Tn {
            cap: inner.cap + len * c,
            kind: Tk::Wire(len, Box::new(inner)),
        }
    };
    let mut out = Vec::new();
    walk(&conv(n.front, c, &join), after, n.wire, n.shape, &mut out);
    for (l, v) in &mut out {
        if let Load::Behind(k) = *l {
            *v *= factor.get(k).copied().unwrap_or(1.0);
        }
    }
    out
}

/// The late slew at a vertex in ps, the worse edge.
fn slew_max(env: &MoveEnv<'_>, v: u32) -> f64 {
    let s = slew_of(env, v);
    s[0].max(s[1])
}

/// Whether every load of the two nets keeps its slack when the driver in front drives the loads
/// of the buffer (`estimateInputSlewImpact` over the loads of the stitched tree): the slews come
/// from [`stitched_slews`], and `adjust` is the delay the path gains less the delay it loses.
fn loads_keep_slack(
    env: &MoveEnv<'_>,
    target: &Target<'_>,
    front: &FanIn,
    slews: &[(Load, f64)],
    adjust: f64,
) -> Result<bool, Diagnostic> {
    let (design, calc, margin) = (env.design, env.calc, env.margin_ps);
    for &(load, slew) in slews {
        let (vertex, pin) = match load {
            Load::Behind(k) => (
                target.extra.sink_vertex[k],
                target.extra.sink_pins.get(k).copied().flatten(),
            ),
            Load::Front(k) => {
                let vx = front.sink_vertex[k];
                (vx, env.rd.tr.vertex_pin(VertexId(vx)))
            }
        };
        let Some(pin) = pin else {
            continue;
        };
        let inst: InstId = *design.pins.inst.get(pin.raw());
        let outs = env.rd.out_pins(inst, calc)?;
        let ch = changes(env, &outs, slew_of(env, vertex), [slew; 2]);
        if !impact_ok(&ch, adjust, margin, true) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Whether the other loads of the driver in front, with the cells they feed, take its new delay
/// and slew (the side inputs of `estimatedSlackOK`).
fn side_inputs_ok(
    env: &MoveEnv<'_>,
    s: &crate::setup::Stage,
    in_net: craft_core::id::NetId,
    old: &sc_buffer::StageDetail,
    new: &sc_buffer::StageDetail,
    degrad: f64,
) -> Result<bool, Diagnostic> {
    let (Some(hier), design, calc, m) = (env.hier, env.design, env.calc, env.margin_ps) else {
        return Ok(true);
    };
    let old_slew = [old.out_slew_ps[0], old.out_slew_ps[1]];
    let new_slew = [new.out_slew_ps[0], new.out_slew_ps[1]];
    for &q in hier.pins_of(in_net) {
        let inst: InstId = *design.pins.inst.get(q.raw());
        if inst == s.inst || hier.pin_drives(design, q) != Some(false) {
            continue;
        }
        let Some(lp) = env.rd.tr.leaf_pin(Scenario(0), q, env.rd.at) else {
            continue;
        };
        let slack = env
            .rd
            .tr
            .slack(VertexId(lp.vertex), El::Late)
            .map_or(f64::INFINITY, |x| x[0].min(x[1]));
        if slack.is_finite() && !side_ok(slack, degrad, m) {
            return Ok(false);
        }
        let outs = env.rd.out_pins(inst, calc)?;
        let ch = changes(env, &outs, old_slew, new_slew);
        if !impact_ok(&ch, degrad, m, false) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Whether the writer takes the buffer out: no port, constant, routing, other driver, mark,
/// clock net or constraint keeps it (`canRemoveBuffer`), so no offered edit is refused.
fn removable(env: &MoveEnv<'_>, hier: &crate::segment::Hier<'_>, inst: InstId) -> bool {
    let routed = std::collections::BTreeSet::new();
    let g = crate::remove::group_with(
        hier,
        &[inst],
        &routed,
        crate::remove::Scope::All(env.guard),
        craft_db::InstOrigin::Repair,
    );
    let r: Vec<_> = (0..g.trees()).map(|k| g.tree(k)).collect();
    !g.finish(r).trees.is_empty()
}

/// The slews at the loads of both nets when the driver in front has the slew `after` and the
/// buffer at `ip` is taken out; none when a net has no tree or the timer has no wire model.
fn slews_after(
    env: &MoveEnv<'_>,
    t: &Target<'_>,
    f: &FanIn,
    ip: craft_core::id::PinId,
    after: f64,
) -> Result<Option<Vec<(Load, f64)>>, Diagnostic> {
    let calc = env.calc;
    let loads_of = |sinks: &[StageSink]| -> Vec<LoadIn> {
        sinks
            .iter()
            .map(|k| LoadIn {
                at: k.at,
                cap: k.cap_ff,
                fanout: 0.0,
                max_slew: f64::INFINITY,
                slack: None,
            })
            .collect()
    };
    let behind_sinks: Vec<StageSink> = t
        .stage
        .sinks
        .iter()
        .map(|k| StageSink {
            at: k.at,
            cap_ff: k.cap_ff,
            pin: k.pin,
        })
        .collect();
    let (lf, lb) = (loads_of(&f.sinks), loads_of(&behind_sinks));
    let (tf, tb) = (tree_of(f.at, &lf)?, tree_of(t.stage.at, &lb)?);
    let shape = shape_factor(env.libs);
    // Each net as it is now has the rate of its own length and sinks; the net after the removal
    // is the two trees joined, with the sinks of both less the input pin of the buffer.
    let count = |n: usize| {
        if armed(EngineFault::UnbufferOneSink) {
            1
        } else {
            n
        }
    };
    let joined = (lf.len() + lb.len()).saturating_sub(1);
    let (Some(wf), Some(wb), Some(wire)) = (
        calc.wire_rc_per_dbu_at(tf.length(), count(lf.len())),
        calc.wire_rc_per_dbu_at(tb.length(), count(lb.len())),
        calc.wire_rc_per_dbu_at(tf.length() + tb.length(), count(joined)),
    ) else {
        return Ok(None);
    };
    let (Some(bf), Some(bb)) = (
        from_tree(&tf, &lf, wf, shape),
        from_tree(&tb, &lb, wb, shape),
    ) else {
        return Ok(None);
    };
    let Some(lp) = env.rd.tr.leaf_pin(Scenario(0), ip, env.rd.at) else {
        return Ok(None);
    };
    let behind_now: Vec<f64> = t
        .extra
        .sink_vertex
        .iter()
        .map(|&v| slew_max(env, v))
        .collect();
    let nets = Nets {
        front: &bf,
        behind: &bb,
        front_pin: f.pin,
        buffer_in: f.sinks[f.pin].at,
        wire,
        shape,
        now: Now {
            driver: slew_max(env, f.driver),
            buffer_in: slew_max(env, lp.vertex),
            buffer_out: slew_max(env, t.stage.driver),
            behind: &behind_now,
        },
    };
    Ok(Some(stitched_slews(&nets, after)))
}

/// The edit of the removal of the buffer of the stage, or none.
///
/// # Errors
/// What the stage model reports.
pub fn generate(env: &MoveEnv<'_>, t: &Target<'_>) -> Result<Option<Edit>, Diagnostic> {
    let s = t.stage;
    let (Some(f), Some(hier)) = (s.fanin.as_ref(), env.hier) else {
        return Ok(None);
    };
    if f.port.is_some() || env.blocked.contains(&s.inst) {
        return Ok(None);
    }
    let design = env.design;
    if !removable(env, hier, s.inst) {
        return Ok(None);
    }
    let Some((ip, _)) = crate::remove::member_pins(design, env.libs, s.inst) else {
        return Ok(None);
    };
    let Some(in_net) = *design.pins.net.get(ip.raw()) else {
        return Ok(None);
    };
    #[allow(clippy::cast_precision_loss, reason = "a fanout")]
    let (n_prev, n_buf) = (f.sinks.len() as f64, s.sinks.len() as f64);
    if !fanout_ok(n_prev, n_buf, f.limits.max_fanout) {
        return Ok(None);
    }
    let calc = env.calc;
    let real = calc.driver_stage_detail(f.cell, f.out_pin, f.driver, f.at, &f.sinks)?;
    let old_load = real.est().load_ff;
    let drvr_cap = calc
        .driver_stage_detail(
            s.cell,
            s.out_pin,
            s.driver,
            s.at,
            &s.sinks
                .iter()
                .map(|k| StageSink {
                    at: k.at,
                    cap_ff: k.cap_ff,
                    pin: k.pin,
                })
                .collect::<Vec<_>>(),
        )?
        .est()
        .load_ff;
    let in_cap = Rf::ALL
        .iter()
        .map(|&rf| calc.in_cap_ff(s.cell, s.in_pin, rf))
        .fold(0.0_f64, f64::max);
    let new_load = old_load + drvr_cap - in_cap;
    let max_cap = f.limits.max_cap_ff;
    if max_cap > 0.0 && max_cap.is_finite() && new_load > max_cap {
        return Ok(None);
    }
    // The driver in front at the lumped load now and without the buffer.
    let lumped = |load: f64| -> Result<sc_buffer::StageDetail, Diagnostic> {
        calc.driver_stage_detail(
            f.cell,
            f.out_pin,
            f.driver,
            f.at,
            &[StageSink {
                at: f.at,
                cap_ff: load,
                pin: None,
            }],
        )
    };
    let (old, new) = (lumped(old_load)?, lumped(new_load)?);
    let prev_rf = t.in_rf.idx();
    let degrad = new.delay_ps[prev_rf] - old.delay_ps[prev_rf];
    let imp = calc
        .gate_delay_ps(s.cell, s.out_pin, Some(t.out_rf), env.tgt, drvr_cap)
        .unwrap_or(0.0);
    let Some(slews) = slews_after(env, t, f, ip, new.out_slew_ps[prev_rf])? else {
        return Ok(None);
    };
    if !loads_keep_slack(env, t, f, &slews, degrad - imp)?
        || !side_inputs_ok(env, s, in_net, &old, &new, degrad)?
    {
        return Ok(None);
    }
    Ok(Some(Edit::Unbuffer(Unbuffer {
        inst: s.inst,
        input: in_net,
        output: s.net,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::rc::Rc;

    #[test]
    fn the_fanout_limit_of_the_driver_or_ten_bounds_the_new_fanout() {
        // Driver with 3 loads, the buffer with 5: 3 + 5 - 1 = 7.
        assert!(fanout_ok(3.0, 5.0, 7.0));
        assert!(!fanout_ok(3.0, 5.0, 6.0));
        assert!(fanout_ok(3.0, 8.0, f64::INFINITY));
        assert!(!fanout_ok(3.0, 9.0, f64::INFINITY));
        assert_eq!(fanout_ok(3.0, 9.0, 0.0), fanout_ok(3.0, 9.0, f64::INFINITY));
    }

    #[test]
    fn a_side_input_may_not_end_below_zero_unless_it_was_and_loses_a_tenth() {
        assert!(side_ok(10.0, 5.0, 0.0));
        assert!(!side_ok(3.0, 5.0, 0.0));
        // Negative before: loses 1 of 20, within a tenth.
        assert!(side_ok(-20.0, 1.0, 0.0));
        assert!(!side_ok(-20.0, 3.0, 0.0));
        // The margin counts against the slack.
        assert!(!side_ok(5.0, 4.0, 2.0));
    }

    #[test]
    fn a_load_keeps_its_slack_when_the_adjust_is_not_positive() {
        // Delay change 1 ps, the buffer is 4 ps faster than the driver slows: slack grows.
        assert!(impact_ok(&[(1.0, 10.0)], -4.0, 0.0, true));
        // The same delay change with an adjust of 0 loses slack.
        assert!(!impact_ok(&[(1.0, 10.0)], 0.0, 0.0, true));
        // A side input only needs to stay at or above 0.
        assert!(impact_ok(&[(1.0, 10.0)], 2.0, 0.0, false));
        assert!(!impact_ok(&[(1.0, 10.0)], 10.0, 0.0, false));
    }

    fn nets_of() -> (Bn, Bn) {
        let ld = |at: Point, cap: f64| LoadIn {
            at,
            cap,
            fanout: 0.0,
            max_slew: f64::INFINITY,
            slack: None,
        };
        let p = |x, y| Point { x, y };
        let wire = (0.001, 0.0002);
        // The driver in front at the origin: the buffer input 1000 dbu right (5 fF), a sibling
        // 1000 dbu up (3 fF).
        let lf = [ld(p(1000, 0), 5.0), ld(p(0, 1000), 3.0)];
        let tf = sc_steiner::Tree {
            nodes: vec![p(0, 0), p(1000, 0), p(0, 1000)],
            edges: vec![(0, 1), (0, 2)],
        };
        // The buffer output 10 dbu right of its input, one load 500 dbu up (2 fF).
        let lb = [ld(p(1010, 500), 2.0)];
        let tb = sc_steiner::Tree {
            nodes: vec![p(1010, 0), p(1010, 500)],
            edges: vec![(0, 1)],
        };
        (
            Rc::try_unwrap(from_tree(&tf, &lf, wire, 1.0).unwrap()).unwrap(),
            Rc::try_unwrap(from_tree(&tb, &lb, wire, 1.0).unwrap()).unwrap(),
        )
    }

    fn slew_at(out: &[(Load, f64)], l: Load) -> f64 {
        out.iter().find(|e| e.0 == l).unwrap().1
    }

    #[test]
    fn the_stitched_trees_give_the_slew_of_each_wire_and_the_calibration_scales_the_buffer_loads() {
        let (front, behind) = nets_of();
        let mk = |buffer_in: f64, load: f64| Nets {
            front: &front,
            behind: &behind,
            front_pin: 0,
            buffer_in: Point { x: 1000, y: 0 },
            wire: (0.001, 0.0002),
            shape: 1.0,
            now: Now {
                driver: 20.0,
                buffer_in,
                buffer_out: 30.0,
                behind: &[load][..].to_vec().leak()[..],
            },
        };
        // The estimates in place: 20 + 1000 * 0.001 * (5 + 0.1) = 25.1 at the buffer and
        // 30 + 500 * 0.001 * (2 + 0.05) = 31.025 at its load: factors of 1.
        let out = stitched_slews(&mk(25.1, 31.025), 40.0);
        // The sibling: the wire of 1000 dbu with its own 3 fF, no factor.
        assert!((slew_at(&out, Load::Front(1)) - (40.0 + 3.1)).abs() < 1e-9);
        // The load of the buffer: the wire of 1000 dbu now carries the 2.102 fF of the buffer
        // loads, then the wire of 10 dbu below which are 2.1 fF, then 1.025.
        let want = 40.0 + (2.102 + 0.1) + 0.01 * (2.1 + 0.001) + 1.025;
        assert!(
            (slew_at(&out, Load::Behind(0)) - want).abs() < 1e-9,
            "{out:?}"
        );
        // The timer sees twice the estimate at the buffer and at its load: the factor is 4.
        let out = stitched_slews(&mk(50.2, 62.05), 40.0);
        assert!(
            (slew_at(&out, Load::Behind(0)) - 4.0 * want).abs() < 1e-9,
            "{out:?}"
        );
        assert!((slew_at(&out, Load::Front(1)) - 43.1).abs() < 1e-9);
    }
}
