//! The swap of two input pins of one cell: pins of the same logic function trade their nets.
//!
//! [`commutative`] is the one rule for both sides of the edit: the candidate generator of
//! `opt.repair_timing` asks it before it proposes a swap, and the independent check of an edit
//! ([`mod@crate::verify`]) asks it again, from the operation log, before it accepts the two moved
//! pins as a swap.

use sc_api::diag::Diagnostic;
use sc_buffer::StageSink;
use sc_core::id::{LibCellId, NetId, PinId};
use sc_db::LibSet;
use sc_db::library::{FnVar, Function};

use crate::engine::read::Extra;
use crate::setup::{Candidate, Claims, Env, Move, Stage, score, swap_loads};

/// Whether swapping the variables of pins `pin_a` and `pin_b` leaves a truth table as it is. Both pins
/// are variables of it, or neither; a function that is not a truth table is not judged.
#[must_use]
pub fn symmetric(function: &Function, pin_a: u16, pin_b: u16) -> bool {
    let Function::TruthTable { vars, bits } = function else {
        return false;
    };
    let pos = |pin: u16| vars.iter().position(|v| *v == FnVar::Pin(pin));
    match (pos(pin_a), pos(pin_b)) {
        (None, None) => true,
        (Some(ia), Some(ib)) => {
            let rows = 1_u32 << vars.len();
            (0..rows).all(|row| {
                let (bit_a, bit_b) = ((row >> ia) & 1, (row >> ib) & 1);
                let swapped = (row & !(1 << ia) & !(1 << ib)) | (bit_b << ia) | (bit_a << ib);
                (bits >> row) & 1 == (bits >> swapped) & 1
            })
        }
        _ => false,
    }
}

/// Whether the pins `pin_a` and `pin_b` of `cell` are interchangeable: both are signal input
/// pins of the cell, every output function and every three-state condition is symmetric in
/// them, and the cell is not sequential.
#[must_use]
pub fn commutative(libs: &LibSet, cell: LibCellId, pin_a: u16, pin_b: u16) -> bool {
    use sc_db::library::{PinDirection, PinUse};
    let m = libs.master(cell);
    if m.seq.is_some() || pin_a == pin_b {
        return false;
    }
    let input = |p: u16| {
        m.pins
            .get(usize::from(p))
            .is_some_and(|q| q.direction == PinDirection::Input && q.use_ == PinUse::Signal)
    };
    if !input(pin_a) || !input(pin_b) {
        return false;
    }
    let mut any = false;
    for p in &m.pins {
        for f in [&p.function, &p.three_state].into_iter().flatten() {
            any = true;
            if !symmetric(f, pin_a, pin_b) {
                return false;
            }
        }
    }
    any
}

/// The two pins and nets of a swap.
#[derive(Clone, Copy, Debug)]
pub struct SwapPlan {
    pub inst: sc_core::id::InstId,
    pub pin_a: PinId,
    pub pin_b: PinId,
    pub net_a: NetId,
    pub net_b: NetId,
}

/// The best swap of the path pin of the stage `s`, with its candidate (estimated gain, no area).
///
/// The gain is read from the cell's own arcs ([`sc_buffer::StageModel::driver_pin_delays`]) at the
/// load and input slews of the stage, on the output edge of the path, and from the slacks at the
/// two input pins: the signal of the path with slack `sa` through an arc of `da`, the other with
/// slack `sb` through `db`. After the swap they are `sa + da - db` and `sb + db - da`; the move
/// has the gain of the better worst of the two, and none when the other signal would end below
/// the path.
///
/// # Errors
/// What the stage model reports.
#[allow(clippy::too_many_lines, reason = "one scan of the other pins in order")]
pub fn best_swap(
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
                && commutative(libs, s.cell, s.in_pin, p.lib_pin)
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
    let mut best: Option<(f64, &crate::engine::read::InPin, Vec<crate::setup::FanLoad>)> = None;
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

#[cfg(test)]
mod tests {
    use super::*;

    fn tt(vars: &[u16], f: impl Fn(u32) -> bool) -> Function {
        let bits = (0..1_u32 << vars.len()).fold(0_u64, |b, r| b | (u64::from(f(r)) << r));
        Function::TruthTable {
            vars: vars.iter().map(|&p| FnVar::Pin(p)).collect(),
            bits,
        }
    }

    #[test]
    fn pins_of_an_and_trade_and_the_pin_of_an_or_with_an_and_do_not() {
        // (A0 & A1) | B0 over the pins 0, 1, 2.
        let f = tt(&[0, 1, 2], |r| (r & 1 == 1 && r & 2 == 2) || r & 4 == 4);
        assert!(symmetric(&f, 0, 1));
        assert!(!symmetric(&f, 0, 2));
        assert!(!symmetric(&f, 1, 2));
        // A pin that is no variable trades with another that is none.
        assert!(symmetric(&f, 5, 6));
        assert!(!symmetric(&f, 0, 6));
    }
}
