//! The one-step measure and the classes of nets of the propagation error (`rtl_error`).
//!
//! The cumulative error of (a) mixes three causes: the error of the formula applied to one cell
//! (a cell whose inputs are exact), the error that a cone accumulates from the cells before it,
//! and the kind of cell or module the net is in. The one-step measure isolates the first: for
//! each derived net, the formula of `power.report` (the transition density of the truth table of
//! the driving cell, [`sc_power::Table`]) is applied to the replayed probability and density of
//! the nets the cell reads. Its output is compared with the replay, and next to it the
//! cumulative (a) for the same nets. The sums of the density of the rows say how much of the
//! excess of (a) a row carries.
//!
//! The classes here are by the structure of the netlist alone: the module group of a net (its
//! path), the library cell of its driver, the class of a flop (register file, enable, plain).

use std::collections::BTreeMap;
use std::fmt::Write as _;

use sc_db::library::{FnVar, PinDirection, PinUse};
use sc_power::Table;
use sc_replay::Netlist;
use sc_replay::netlist::NONE;

use super::rtl_error::{Analysis, Cmp, NetRec, Role, Stat};

/// Why a derived net has no one-step value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Skip {
    /// No combinational cell drives the net (it is driven by a sequential cell that the replay
    /// does not pair with a trace register).
    NoDriver,
    /// The output pin of the driver has no function, a function of more than the evaluated
    /// variables, or one that reads a stored state.
    NoFunction,
    /// An input net of the driver has no replayed value (not simulated) or is not connected.
    Input,
}

impl Skip {
    /// The classes in print order.
    pub const ALL: [Skip; 3] = [Skip::NoDriver, Skip::NoFunction, Skip::Input];

    /// The name of the class.
    pub fn name(self) -> &'static str {
        match self {
            Skip::NoDriver => "no combinational driver",
            Skip::NoFunction => "driver output without a usable function",
            Skip::Input => "an input of the driver has no replayed value",
        }
    }
}

/// The one-step value of a net.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Step {
    /// A given net: nothing to compute.
    Given,
    /// The probability and density of the cell with the replayed inputs.
    Value(f64, f64),
    /// No value, with the reason.
    Skip(Skip),
}

/// The class of a flop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FlopClass {
    /// An instance in a register file.
    RegisterFile,
    /// A flop that holds its value: an enable flop cell, or a next state that reads the flop's own
    /// output within four cells.
    Enable,
    /// Every other flop.
    Plain,
}

impl FlopClass {
    /// The classes in print order.
    pub const ALL: [FlopClass; 3] = [FlopClass::Enable, FlopClass::Plain, FlopClass::RegisterFile];

    /// The name of the class.
    pub fn name(self) -> &'static str {
        match self {
            FlopClass::RegisterFile => "register file",
            FlopClass::Enable => "enable",
            FlopClass::Plain => "plain",
        }
    }
}

/// The module group of a net by its path: the part of the name before the last `/`, without the
/// prefix of the top (`i_ibex/i_ibex_top/`, `u_ibex_core/`). `multdiv`, `alu` and the register
/// file are named; every other net has the first element of its path, and a net with no path is in
/// `top level`.
pub(super) fn module_group(name: &str) -> String {
    let path = name.rsplit_once('/').map_or("", |(p, _)| p);
    let path = path.strip_prefix("i_ibex/i_ibex_top/").unwrap_or(path);
    let path = path.strip_prefix("u_ibex_core/").unwrap_or(path);
    if path.is_empty() {
        return "top level".to_owned();
    }
    if path.contains("multdiv") {
        "multdiv".to_owned()
    } else if path.contains("alu_i") {
        "alu".to_owned()
    } else if path.contains("register_file") {
        "register file".to_owned()
    } else {
        path.split('/').next().unwrap_or(path).to_owned()
    }
}

/// The combinational driver of every net: the instance and its output pin.
#[allow(
    clippy::cast_possible_truncation,
    reason = "the rows of the design and the pins of a cell are u32 and u16"
)]
pub(super) fn drivers(nl: &Netlist<'_>) -> Vec<Option<(u32, u16)>> {
    let mut seq = vec![false; nl.insts.len()];
    for &k in &nl.flops {
        seq[k as usize] = true;
    }
    for &(k, _) in &nl.other {
        seq[k as usize] = true;
    }
    let mut out: Vec<Option<(u32, u16)>> = vec![None; nl.nets.len()];
    for (k, &is_seq) in seq.iter().enumerate() {
        if is_seq {
            continue;
        }
        let m = nl.master(k);
        for (pi, &n) in nl.pins(k).iter().enumerate() {
            let p = &m.pins[pi];
            if n != NONE
                && p.direction == PinDirection::Output
                && !matches!(p.use_, PinUse::Power | PinUse::Ground)
                && out[n as usize].is_none()
            {
                out[n as usize] = Some((k as u32, pi as u16));
            }
        }
    }
    out
}

/// The probability and density of the output pin `driver` of a combinational cell, from the
/// values `val` of the nets (by net position) that the cell reads.
#[allow(
    clippy::many_single_char_names,
    reason = "k is the cell, o its output pin, p and d the probabilities and densities of its inputs"
)]
pub(super) fn one_step(
    nl: &Netlist<'_>,
    val: &[Option<(f64, f64)>],
    driver: Option<(u32, u16)>,
) -> Step {
    let Some((k, o)) = driver else {
        return Step::Skip(Skip::NoDriver);
    };
    let k = k as usize;
    let Some(table) = nl.master(k).pins[o as usize]
        .function
        .as_ref()
        .and_then(Table::of)
    else {
        return Step::Skip(Skip::NoFunction);
    };
    let mut p = [0.0; sc_power::prob::MAX_VARS];
    let mut d = [0.0; sc_power::prob::MAX_VARS];
    for (i, v) in table.vars().iter().enumerate() {
        let FnVar::Pin(pin) = *v else {
            return Step::Skip(Skip::NoFunction);
        };
        let net = nl.pins(k)[pin as usize];
        let Some((dd, pp)) = (net != NONE).then(|| val[net as usize]).flatten() else {
            return Step::Skip(Skip::Input);
        };
        (p[i], d[i]) = (pp, dd);
    }
    let n = table.vars().len();
    evaluate(&table, &p[..n], &d[..n])
}

/// The formula of `power.report` for one combinational cell: the probability (clamped to 0..1)
/// and the density of the output of `table` for the input probabilities `p` and densities `d`.
fn evaluate(table: &Table, p: &[f64], d: &[f64]) -> Step {
    Step::Value(table.prob(p).clamp(0.0, 1.0), table.density(p, d))
}

/// The levels back through combinational cells that the class of a flop looks through (the
/// deepest look-through of the register rule of `power.report`).
const LOOK_BACK: usize = 4;

/// The class of flop `k`: see [`FlopClass`]. `drivers` is [`drivers`].
pub(super) fn flop_class(nl: &Netlist<'_>, k: usize, drivers: &[Option<(u32, u16)>]) -> FlopClass {
    if nl.inst_name(k).contains("register_file") {
        return FlopClass::RegisterFile;
    }
    if nl.master(k).name.contains("edfx") {
        return FlopClass::Enable;
    }
    let outs: Vec<u32> = nl.outputs(k).map(|o| nl.pins(k)[o]).collect();
    let m = nl.master(k);
    let mut level: Vec<u32> = m
        .pins
        .iter()
        .enumerate()
        .filter(|(_, p)| {
            p.direction == PinDirection::Input && !matches!(p.use_, PinUse::Power | PinUse::Ground)
        })
        .map(|(i, _)| nl.pins(k)[i])
        .filter(|&n| n != NONE)
        .collect();
    for _ in 0..LOOK_BACK {
        if level.iter().any(|n| outs.contains(n)) {
            return FlopClass::Enable;
        }
        let mut next = Vec::new();
        for &n in &level {
            if let Some((c, _)) = drivers[n as usize] {
                let cm = nl.master(c as usize);
                next.extend(
                    nl.pins(c as usize)
                        .iter()
                        .enumerate()
                        .filter(|&(i, &x)| {
                            x != NONE
                                && cm.pins[i].direction == PinDirection::Input
                                && !matches!(cm.pins[i].use_, PinUse::Power | PinUse::Ground)
                        })
                        .map(|(_, &x)| x),
                );
            }
        }
        level = next;
    }
    if level.iter().any(|n| outs.contains(n)) {
        FlopClass::Enable
    } else {
        FlopClass::Plain
    }
}

/// One row of the one-step table: the one-step error and the cumulative one of the same nets.
#[derive(Default)]
pub(super) struct Row {
    pub step: Stat,
    pub a: Stat,
}

/// The rows of the derived nets with a one-step value, keyed by `key` (a net with no key is left
/// out), in the order of `cmp` (the estimates of (a)).
pub(super) fn rows(
    an: &Analysis,
    a: &Cmp,
    key: &dyn Fn(&NetRec) -> Option<String>,
) -> BTreeMap<String, Row> {
    let mut m: BTreeMap<String, Row> = BTreeMap::new();
    for (n, e) in an.nets.iter().zip(&a.est) {
        let (Role::Derived, Step::Value(sp, sd), Some(ea)) = (n.role, n.step, *e) else {
            continue;
        };
        let Some(k) = key(n) else { continue };
        let r = m.entry(k).or_default();
        r.step.add((n.d, n.p), (sd, sp));
        r.a.add((n.d, n.p), ea);
    }
    m
}

/// The sum of the one-step density and of the density of (a) over the rows, and the replayed one.
fn sums(r: &Row) -> (f64, f64, f64) {
    (r.step.rep_sum, r.step.est_sum, r.a.est_sum)
}

/// The rows as text: for each, the nets, the sum of the replayed density, of the one-step density
/// and of the density of (a), and the share within 10 %, within 2x, the median ratio and the error
/// weighted by the replayed density, of the one-step and the cumulative estimate.
pub(super) fn render(title: &str, rows: &[(String, &Row)]) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "    {title}: one-step (each cell's inputs from the replay) against (a), the same nets; \
         sums of the density in toggles per ns; wErr = sum |estimate - replay| / sum replay"
    );
    let _ = writeln!(
        out,
        "      {:<26} {:>6} {:>9} {:>9} {:>9} | {:>7} {:>7} {:>6} {:>6} {:>6} | {:>7} {:>7} {:>6} {:>6} {:>6}",
        "row",
        "n",
        "replay",
        "one-step",
        "(a)",
        "in 10%",
        "in 2x",
        "p50",
        "p90",
        "wErr",
        "in 10%",
        "in 2x",
        "p50",
        "p90",
        "wErr"
    );
    for (name, r) in rows {
        let (rep, st, a) = sums(r);
        let (s10, s2) = r.step.shares();
        let (a10, a2) = r.a.shares();
        let _ = writeln!(
            out,
            "      {name:<26} {:>6} {rep:>9.3} {st:>9.3} {a:>9.3} | {:>6.1}% {:>6.1}% {:>6.2} {:>6.2} {:>6.3} | {:>6.1}% {:>6.1}% {:>6.2} {:>6.2} {:>6.3}",
            r.step.n,
            100.0 * s10,
            100.0 * s2,
            r.step.ratio(0.5),
            r.step.ratio(0.9),
            r.step.werr(),
            100.0 * a10,
            100.0 * a2,
            r.a.ratio(0.5),
            r.a.ratio(0.9),
            r.a.werr()
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use sc_db::library::Function;

    #[test]
    fn the_formula_is_the_transition_density_of_the_truth_table() {
        // AND of two pins: the output is 1 in row 3 only.
        let and2 = Table::of(&Function::TruthTable {
            vars: vec![FnVar::Pin(0), FnVar::Pin(1)],
            bits: 0b1000,
        })
        .unwrap();
        let Step::Value(p, d) = evaluate(&and2, &[0.5, 0.25], &[0.2, 0.1]) else {
            panic!("a value")
        };
        assert!((p - 0.125).abs() < 1e-12);
        // P(df/dx0) d0 + P(df/dx1) d1 = 0.25 * 0.2 + 0.5 * 0.1
        assert!((d - 0.1).abs() < 1e-12, "{d}");
        // XOR: both inputs always change the output.
        let xor2 = Table::of(&Function::TruthTable {
            vars: vec![FnVar::Pin(0), FnVar::Pin(1)],
            bits: 0b0110,
        })
        .unwrap();
        let Step::Value(_, d) = evaluate(&xor2, &[0.3, 0.9], &[0.2, 0.1]) else {
            panic!("a value")
        };
        assert!((d - 0.3).abs() < 1e-12, "{d}");
    }

    #[test]
    fn module_groups_follow_the_path() {
        let g = |n: &str| module_group(n);
        assert_eq!(
            g("i_ibex/i_ibex_top/u_ibex_core/ex_block_i/alu_i/n101"),
            "alu"
        );
        assert_eq!(
            g("i_ibex/i_ibex_top/u_ibex_core/ex_block_i/gen_multdiv_fast.multdiv_i/n3"),
            "multdiv"
        );
        assert_eq!(
            g("i_ibex/i_ibex_top/gen_regfile_ff.register_file_i/n1887"),
            "register file"
        );
        assert_eq!(
            g("i_ibex/i_ibex_top/u_ibex_core/if_stage_i/fifo_i/n4"),
            "if_stage_i"
        );
        assert_eq!(g("net5060"), "top level");
        assert_eq!(g("outputs_o[3]"), "top level");
    }
}
