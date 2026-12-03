//! The unbuffer move of the legacy sequence (`move/UnbufferGenerator.cc`, `Resizer::
//! estimatedSlackOK` \[@openroad-rsz-setup-code\]): a buffer on the path is taken out when the
//! driver in front can absorb its loads and no load or side input loses slack by the estimate.
//!
//! The estimate reads the stage model of the timer: the driver in front at the lumped load
//! with and without the buffer, the slew its loads get when it drives them directly (the stage
//! model with the loads of the buffer added to the net of the driver, where the published code
//! stitches two Steiner trees and calibrates their slews), and the change of the delay through
//! each cell that is a load or a side input.

use sc_api::diag::Diagnostic;
use sc_buffer::StageSink;
use sc_core::id::InstId;
use sc_timing::Scenario;
use sc_timing::types::{El, Rf, VertexId};

use super::family::{Edit, Unbuffer};
use super::moves::{MoveEnv, Target};
use super::read::OutPin;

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

/// Whether every load of the buffer keeps its slack when the driver in front drives it
/// (`estimateInputSlewImpact` over the loads): `after` is the stage of that driver with the
/// loads of the buffer from index `first`, `adjust` the delay the path gains less the delay it
/// loses.
fn loads_keep_slack(
    env: &MoveEnv<'_>,
    t: &Target<'_>,
    after: &sc_buffer::StageDetail,
    first: usize,
    adjust: f64,
) -> Result<bool, Diagnostic> {
    let (design, calc, s, m) = (env.design, env.calc, t.stage, env.margin_ps);
    for (i, _) in s.sinks.iter().enumerate() {
        let Some(pin) = t.extra.sink_pins.get(i).copied().flatten() else {
            continue;
        };
        let inst: InstId = *design.pins.inst.get(pin.raw());
        let slew = Rf::ALL
            .iter()
            .filter_map(|r| after.sink[r.idx()].get(first + i).map(|w| w.slew_ps))
            .filter(|x| x.is_finite())
            .fold(0.0_f64, f64::max);
        let outs = env.rd.out_pins(inst, calc)?;
        let ch = changes(env, &outs, slew_of(env, t.extra.sink_vertex[i]), [slew; 2]);
        if !impact_ok(&ch, adjust, m, true) {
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
    in_net: sc_core::id::NetId,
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
        sc_db::InstOrigin::Repair,
    );
    let r: Vec<_> = (0..g.trees()).map(|k| g.tree(k)).collect();
    !g.finish(r).trees.is_empty()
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
    if f.port.is_some() {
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
    // The loads of the buffer join the net of the driver in front: the slew at each.
    let mut merged: Vec<StageSink> = f
        .sinks
        .iter()
        .enumerate()
        .filter(|&(i, _)| i != f.pin)
        .map(|(_, k)| *k)
        .collect();
    let first = merged.len();
    merged.extend(s.sinks.iter().map(|k| StageSink {
        at: k.at,
        cap_ff: k.cap_ff,
        pin: k.pin,
    }));
    let after = calc.driver_stage_detail(f.cell, f.out_pin, f.driver, f.at, &merged)?;
    if !loads_keep_slack(env, t, &after, first, degrad - imp)?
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
}
