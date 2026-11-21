//! Segments: the flops of one chain that sit in one module, and the plan of wiring each flop.
//!
//! A plan is read only: it says which pin of which cell takes the scan data, which pins take the
//! scan enable (and in which sense), which pin carries the value on, and whether the chain
//! inverts it. Plans are made per segment in parallel; the serial apply (`apply.rs`) does the
//! edits. Memory: one plan per flop of the segment, so threads times the largest segment.

use sc_api::diag::Diagnostic;
use sc_core::id::{InstId, PinId};
use sc_db::library::{FnVar, Function, Master, PinDirection, PinUse};

use super::cells::mux_roles;
use crate::codes::{NO_MUX, NO_STATE_FUNCTION};
use crate::rules::model::{Drv, Model};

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
/// the flop.
fn find_mux(m: &Model<'_>, mi: usize, flop: InstId, master: &Master) -> Option<InstId> {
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
        {
            return Some(inst);
        }
    }
    None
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
        match &p.function {
            Some(Function::TruthTable { vars, bits })
                if matches!(vars.as_slice(), [FnVar::State(0)]) =>
            {
                match bits & 0b11 {
                    0b10 => plain = plain.or(Some(ix)),
                    0b01 => compl = compl.or(Some(ix)),
                    _ => {}
                }
            }
            None => unknown = unknown.or(Some(p.name.as_str())),
            _ => {}
        }
    }
    match (plain, compl, unknown) {
        (Some(p), _, _) => Ok(Some((p, false))),
        (None, Some(c), _) => Ok(Some((c, true))),
        (None, None, Some(name)) => Err(name.to_owned()),
        (None, None, None) => Ok(None),
    }
}

/// The plan of the flop `inst` in module row `mi`.
///
/// # Errors
/// `DFT0043` for a flop that has no scan cell and no multiplexer.
pub(crate) fn plan_cell(m: &Model<'_>, mi: usize, inst: InstId) -> Result<CellPlan, Diagnostic> {
    let no_mux = |why: &str| {
        Diagnostic::new(
            NO_MUX,
            format!(
                "flop `{}` has {why}: map the design with `dft.scan` on before `dft.insert`",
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
    let Some(mux) = find_mux(m, mi, inst, master) else {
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
    let (q, inverted) = match state_pin(master) {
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
