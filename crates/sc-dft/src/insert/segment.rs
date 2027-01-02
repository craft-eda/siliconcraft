//! Segments: the flops of one chain that sit in one module, and the plan of wiring each flop.
//!
//! A plan is read only: it says which pin of which cell takes the scan data, which pins take the
//! scan enable (and in which sense), which pin carries the value on, and whether the chain
//! inverts it. Plans are made per segment in parallel; the serial apply (`apply.rs`) does the
//! edits. Memory: one plan per flop of the segment, so threads times the largest segment.

use craft_api::diag::Diagnostic;
use craft_core::id::{InstId, PinId};
use craft_db::library::{FnVar, Function, Master, PinDirection, PinUse};

use super::cells::mux_roles;
use crate::codes::{DATA_POLARITY, NO_MUX, NO_STATE_FUNCTION, POLARITY_TOO_WIDE};
use sc_netlist_logic::model::{Drv, Model};

/// A pin of a cell that the apply connects: the pin when the instance has it, else its name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Slot {
    pub inst: InstId,
    pub name: String,
    pub pin: Option<PinId>,
}

/// What a scan enable pin takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Sense {
    /// The scan enable.
    Pos,
    /// Its complement.
    Neg,
}

/// The wiring of one chain cell.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CellPlan {
    pub inst: InstId,
    /// The module row of the flop.
    pub mi: usize,
    /// The pin that takes the scan data.
    pub si: Slot,
    /// The pin that carries the value on.
    pub so: Slot,
    /// The value at `so` is the complement of the value at `si`.
    pub inverted: bool,
    /// The pins that take the scan enable.
    pub se: Vec<(Slot, Sense)>,
    /// The multiplexer in front of the data pin of a flop with no scan cell.
    pub mux: Option<InstId>,
}

/// The flops of one chain in one module, as indices into the flop list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Segment {
    pub chain: usize,
    pub mi: usize,
    pub flops: Vec<usize>,
}

/// Splits `chain` (indices into the flop list) into runs of one module.
pub(crate) fn split(chain: usize, flops: &[usize], mi_of: &dyn Fn(usize) -> usize) -> Vec<Segment> {
    let mut out: Vec<Segment> = Vec::new();
    for &f in flops {
        let mi = mi_of(f);
        match out.last_mut().filter(|s| s.mi == mi) {
            Some(s) => s.flops.push(f),
            None => out.push(Segment {
                chain,
                mi,
                flops: vec![f],
            }),
        }
    }
    out
}

fn slot(inst: InstId, master: &Master, map: &[Option<PinId>], ix: u16) -> Slot {
    Slot {
        inst,
        name: master.pins[usize::from(ix)].name.clone(),
        pin: map[usize::from(ix)],
    }
}

/// The multiplexer `<flop>_scanmux` (a `_` more for a name clash) that drives an input pin of
/// the flop, with the master pin index of that input.
fn find_mux(m: &Model<'_>, mi: usize, flop: InstId, master: &Master) -> Option<(InstId, u16)> {
    let want = format!("{}_scanmux", m.inst_name(flop));
    let md = &m.mods[mi];
    let map = m.pin_map(flop, master);
    for (ix, p) in map.iter().enumerate() {
        if master.pins[ix].direction != PinDirection::Input {
            continue;
        }
        let Some(net) = p.and_then(|p| m.pin_net(p)).and_then(|n| md.net_ix(n)) else {
            continue;
        };
        if let Drv::Cell { inst, .. } = md.driver[net]
            && m.inst_name(inst).trim_end_matches('_') == want
            && let Ok(ix) = u16::try_from(ix)
        {
            return Some((inst, ix));
        }
    }
    None
}

/// The most other pins [`data_inversion`] enumerates.
const MAX_OTHER_PINS: usize = 10;

/// Why [`data_inversion`] gives no polarity.
enum NoPolarity {
    /// The next state reads more other pins than [`MAX_OTHER_PINS`].
    TooManyPins(usize),
    /// The next state follows the pin in both senses, or never.
    Neither,
}

/// Whether the next state `f` takes the input pin `pin` (`false`) or its complement (`true`).
/// Every assignment of the other pins of `f` and of the state (the second state variable the
/// complement of the first) is tried in two-valued logic: the pin must change the next state
/// in one sense only, and in some assignment.
fn data_inversion(f: &Function, pin: u16) -> Result<bool, NoPolarity> {
    let mut others: Vec<u16> = f
        .vars()
        .iter()
        .filter_map(|v| match v {
            FnVar::Pin(p) if *p != pin => Some(*p),
            _ => None,
        })
        .collect();
    others.sort_unstable();
    others.dedup();
    if others.len() > MAX_OTHER_PINS {
        return Err(NoPolarity::TooManyPins(others.len()));
    }
    let state_bit = others.len();
    let (mut plain, mut compl) = (false, false);
    for row in 0..(1usize << (others.len() + 1)) {
        let state = row >> state_bit & 1 == 1;
        let at = |level: bool| {
            f.eval(&|v| match v {
                FnVar::Pin(p) if p == pin => level,
                FnVar::Pin(p) => others
                    .iter()
                    .position(|&o| o == p)
                    .is_some_and(|k| row >> k & 1 == 1),
                FnVar::State(0) => state,
                FnVar::State(_) => !state,
            })
        };
        match (at(false), at(true)) {
            (false, true) => plain = true,
            (true, false) => compl = true,
            _ => {}
        }
    }
    match (plain, compl) {
        (true, false) => Ok(false),
        (false, true) => Ok(true),
        _ => Err(NoPolarity::Neither),
    }
}

/// The output pin that shows the stored value of a flop without a scan cell, and whether it
/// shows the complement. `Err` is the name of an output with no function, when no other output
/// shows the state: the cell does not say which pin is the state, and none is guessed.
fn state_pin(master: &Master) -> Result<Option<(u16, bool)>, String> {
    let mut plain = None;
    let mut compl = None;
    let mut unknown: Option<&str> = None;
    for (i, p) in master.pins.iter().enumerate() {
        if p.direction != PinDirection::Output || p.use_ != PinUse::Signal {
            continue;
        }
        let Ok(ix) = u16::try_from(i) else {
            return Ok(None);
        };
        match p.function.as_ref().map(Function::state_inversion) {
            Some(Some(false)) => plain = plain.or(Some(ix)),
            Some(Some(true)) => compl = compl.or(Some(ix)),
            None => unknown = unknown.or(Some(p.name.as_str())),
            Some(None) => {}
        }
    }
    match (plain, compl, unknown) {
        (Some(p), _, _) => Ok(Some((p, false))),
        (None, Some(c), _) => Ok(Some((c, true))),
        (None, None, Some(name)) => Err(name.to_owned()),
        (None, None, None) => Ok(None),
    }
}

/// Whether the state of the flop `inst` (master `master`, module row `mi`) is the complement
/// of its input pin `data`, from its next state.
///
/// # Errors
/// `DFT0061` for a next state that does not follow the pin in one sense or that the library
/// does not give, and `DFT0063` for one that reads too many pins to check.
fn next_state_inversion(
    m: &Model<'_>,
    mi: usize,
    inst: InstId,
    master: &Master,
    data: u16,
) -> Result<bool, Diagnostic> {
    let pin_name = &master.pins[usize::from(data)].name;
    let Some(next) = master.seq.as_ref().and_then(|s| s.next_state.as_ref()) else {
        return Err(Diagnostic::new(
            DATA_POLARITY,
            format!(
                "flop `{}`: the library gives no next state, so the polarity of the pin `{pin_name}` that its multiplexer drives is not known",
                m.full_name(mi, inst),
            ),
        ));
    };
    match data_inversion(next, data) {
        Ok(p) => Ok(p),
        Err(NoPolarity::Neither) => Err(Diagnostic::new(
            DATA_POLARITY,
            format!(
                "flop `{}`: the next state is neither the pin `{pin_name}` that its multiplexer drives nor its complement",
                m.full_name(mi, inst),
            ),
        )),
        Err(NoPolarity::TooManyPins(n)) => Err(Diagnostic::new(
            POLARITY_TOO_WIDE,
            format!(
                "flop `{}`: the next state reads {n} pins besides `{pin_name}`, more than the {MAX_OTHER_PINS} whose values the check of its polarity tries",
                m.full_name(mi, inst),
            ),
        )),
    }
}

/// The plan of the flop `inst` in module row `mi`.
///
/// # Errors
/// `DFT0043` for a flop that has no scan cell and no multiplexer (or one that is not as the
/// mapping ties it), `DFT0045` for an output with no function and none that shows the state,
/// `DFT0061` for a next state that does not follow the pin the multiplexer drives in one sense,
/// and `DFT0063` for a next state that reads too many pins to check.
pub(crate) fn plan_cell(m: &Model<'_>, mi: usize, inst: InstId) -> Result<CellPlan, Diagnostic> {
    let no_mux = |why: &str| {
        Diagnostic::new(
            NO_MUX,
            format!(
                "flop `{}` has {why}: map the design with `scan` on before the stage `scan`",
                m.full_name(mi, inst)
            ),
        )
    };
    let Some(master) = m.master(inst) else {
        return Err(no_mux("no library cell"));
    };
    let map = m.pin_map(inst, master);
    if let Some(r) = master.seq.as_ref().and_then(|s| s.scan.as_ref()) {
        return Ok(CellPlan {
            inst,
            mi,
            si: slot(inst, master, &map, r.scan_in),
            so: slot(inst, master, &map, r.scan_out),
            inverted: r.inverted,
            se: vec![(
                slot(inst, master, &map, r.scan_enable),
                if r.enable_active_high {
                    Sense::Pos
                } else {
                    Sense::Neg
                },
            )],
            mux: None,
        });
    }
    let Some((mux, data)) = find_mux(m, mi, inst, master) else {
        return Err(no_mux(
            "no scan cell and no multiplexer in front of its data pin",
        ));
    };
    let Some(mm) = m.master(mux) else {
        return Err(no_mux("a multiplexer that is no library cell"));
    };
    let mux_map = m.pin_map(mux, mm);
    let net_const = |ix: u16| {
        mux_map[usize::from(ix)]
            .and_then(|p| m.pin_net(p))
            .map(|n| m.d.nets.constant_of(n))
    };
    // The data input is the one on a net that is not constant; the select and the other input
    // are on constants (the mapping ties them).
    let Some(roles) = mux_roles(mm).into_iter().find(|r| {
        net_const(r.lo) == Some(None)
            && net_const(r.hi).is_some_and(|c| c.is_some())
            && net_const(r.sel).is_some_and(|c| c.is_some())
            && r.sel_n.is_none_or(|s| net_const(s) == Some(Some(true)))
    }) else {
        return Err(no_mux(
            "a multiplexer whose pins are not as the mapping ties them",
        ));
    };
    let (q, out_inverted) = match state_pin(master) {
        Ok(Some(q)) => q,
        Ok(None) => return Err(no_mux("no output pin that shows its stored value")),
        Err(pin) => {
            return Err(Diagnostic::new(
                NO_STATE_FUNCTION,
                format!(
                    "flop `{}` has the output `{pin}` with no function and no other output that shows its stored value: the library does not say which pin is the state",
                    m.full_name(mi, inst)
                ),
            ));
        }
    };
    // The state takes the data pin or its complement (`next_state : "!D"` with `QN = IQN`):
    // the cell inverts when exactly one of the state and the output inverts.
    let in_inverted = next_state_inversion(m, mi, inst, master, data)?;
    let inverted = in_inverted != out_inverted;
    let mut se = vec![(slot(mux, mm, &mux_map, roles.sel), Sense::Pos)];
    if let Some(n) = roles.sel_n {
        se.push((slot(mux, mm, &mux_map, n), Sense::Neg));
    }
    Ok(CellPlan {
        inst,
        mi,
        si: slot(mux, mm, &mux_map, roles.hi),
        so: slot(inst, master, &map, q),
        inverted,
        se,
        mux: Some(mux),
    })
}

/// The plans of the flops of a segment, in order.
///
/// # Errors
/// The error of the first flop that cannot be planned.
pub(crate) fn plan_segment(
    m: &Model<'_>,
    seg: &Segment,
    flops: &[InstId],
) -> Result<Vec<CellPlan>, Diagnostic> {
    seg.flops
        .iter()
        .map(|&f| plan_cell(m, seg.mi, flops[f]))
        .collect()
}
