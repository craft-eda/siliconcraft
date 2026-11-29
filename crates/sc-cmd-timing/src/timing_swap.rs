//! The swap of two input pins of a driver of the path: pins of the same logic function trade
//! their nets, so the signal of the path goes through the pin with the shorter arc.
//!
//! The gain is read from the cell's own arcs ([`sc_buffer::StageModel::driver_pin_delays`]) at the
//! load and input slews of the stage, on the output edge of the path, and from the slacks at the
//! two input pins: the signal of the path with slack `sa` through an arc of `da`, the other with
//! slack `sb` through `db`. After the swap they are `sa + da - db` and `sb + db - da`; the move
//! has the gain of the better worst of the two, and none when the other signal would end below
//! the path.

use sc_api::diag::Diagnostic;
use sc_buffer::StageSink;
use sc_core::id::{NetId, PinId};
use sc_db::LibSet;
use sc_opt::setup::{Candidate, Claims, Env, Move, Stage, score, swap_loads};

use super::timing_stage::Extra;

/// The two pins and nets of a swap.
#[derive(Clone, Copy, Debug)]
pub(super) struct SwapPlan {
    pub inst: sc_core::id::InstId,
    pub pin_a: PinId,
    pub pin_b: PinId,
    pub net_a: NetId,
    pub net_b: NetId,
}

/// The best swap of the path pin of the stage `s`, with its candidate (estimated gain, no area).
///
/// # Errors
/// What the stage model reports.
#[allow(clippy::too_many_lines, reason = "one scan of the other pins in order")]
pub(super) fn best_swap(
    env: &Env<'_>,
    libs: &LibSet,
    s: &Stage,
    x: &Extra,
) -> Result<Option<(Candidate, SwapPlan)>, Diagnostic> {
    let Some(pa) = x.in_pins.iter().find(|p| p.lib_pin == s.in_pin) else {
        return Ok(None);
    };
    let others: Vec<_> = x
        .in_pins
        .iter()
        .filter(|p| {
            p.lib_pin != s.in_pin
                && p.net != pa.net
                && sc_opt::commutative(libs, s.cell, s.in_pin, p.lib_pin)
        })
        .collect();
    if others.is_empty() {
        return Ok(None);
    }
    let sinks: Vec<StageSink> = s
        .sinks
        .iter()
        .map(|k| StageSink {
            at: k.at,
            cap_ff: k.cap_ff,
            pin: k.pin,
        })
        .collect();
    let delays = env
        .model
        .driver_pin_delays(s.cell, s.out_pin, s.driver, s.at, &sinks, None)?;
    let pick = |delays: &[(u16, [f64; 2])], pin: u16| -> Option<f64> {
        let d = delays.iter().find(|d| d.0 == pin)?.1;
        let v = match s.edge {
            Some(e) => d[e],
            None => d[0].max(d[1]),
        };
        v.is_finite().then_some(v)
    };
    let Some(da) = pick(&delays, s.in_pin) else {
        return Ok(None);
    };
    let mut best: Option<(
        f64,
        &super::timing_stage::InPin,
        Vec<sc_opt::setup::FanLoad>,
    )> = None;
    for o in others {
        let Some(db) = pick(&delays, o.lib_pin) else {
            continue;
        };
        // After the swap each arc reads the input slew of the other net.
        let crossed = env.model.driver_pin_delays(
            s.cell,
            s.out_pin,
            s.driver,
            s.at,
            &sinks,
            Some((s.in_pin, o.lib_pin)),
        )?;
        let (Some(da2), Some(db2)) = (pick(&crossed, s.in_pin), pick(&crossed, o.lib_pin)) else {
            continue;
        };
        // The trade of the pin capacitances must keep both input nets within their limits, as a
        // resize is held to them, and it moves the delay of the stage in front of each.
        let Some(sl) = swap_loads(s, env, s.in_pin, o.lib_pin)? else {
            continue;
        };
        // The signal of the path goes through the arc of `b` at its own slew, the other through
        // the arc of `a`; the gain is the one of the path, as for a resize or a split.
        let path = pa.slack_ps + da - db2 + sl.gain_a_ps;
        let other = o.slack_ps + db - da2 + sl.gain_b_ps;
        // The other sinks of the two input nets slow down with the trade of the pin loads.
        let gain = path.min(other).min(sl.others_after_ps) - pa.slack_ps.min(sl.others_now_ps);
        if gain > 0.0 && best.as_ref().is_none_or(|b| gain > b.0) {
            best = Some((gain, o, sl.loads));
        }
    }
    let Some((gain, o, loads)) = best else {
        return Ok(None);
    };
    #[allow(clippy::cast_possible_truncation, reason = "a finite ps gain in fs")]
    let gain_fs = (gain * 1000.0).round() as i64;
    if gain_fs <= 0 {
        return Ok(None);
    }
    Ok(Some((
        Candidate {
            stage: s.id,
            mv: Move::Swap {
                inst: s.inst,
                cell: s.cell,
                a: s.in_pin,
                b: o.lib_pin,
            },
            gain_fs,
            area_fp: 0,
            score: score(gain_fs, 0),
            claims: Claims {
                inst: s.inst,
                write_nets: vec![s.net],
                read_nets: s.in_nets.clone(),
            },
            fanin: loads,
        },
        SwapPlan {
            inst: s.inst,
            pin_a: pa.pin,
            pin_b: o.pin,
            net_a: pa.net,
            net_b: o.net,
        },
    )))
}
