//! The scan roles of flops: which pins shift a scan chain, and the next state of the flop when it
//! does not shift.
//!
//! A cell gets its roles from the `signal_type` of its pins (`test_cell` group, or the cell's own
//! pins), or, when no pin has a scan role, by function: the next state is looked at as a
//! function (Liberty Reference Manual R-2020.09, p218 to p222 and p274; Wang, Wu and Wen,
//! *VLSI Test Principles and Architectures*, 2006, chapter 2, on the scan cell as a flop with a
//! multiplexed data input).
//!
//! The search by function takes a pair of input pins `(s, i)` and a level `a` of `s` such that
//! the next state is `i` or `!i` for every other input while `s = a`, and the next state does
//! not read `i` while `s = !a` and does read some other input pin. A multiplexer is symmetric,
//! so both of its data inputs fit with the two levels of the select; the search takes the
//! first pin `s` in pin order and tries the level 1 first. A cell whose scan enable is active
//! low needs a `test_cell` group (or `signal_type` on its pins) to be found. A next state with
//! more than 16 variables is not examined.

use std::collections::HashMap;

use sc_api::diag::Diagnostic;
use sc_db::library::{Aig, FnVar, Function, Master, PinDirection, ScanRoles, ScanSource, SeqKind};
use sc_db::library::{MasterPin, Sequential};
use sc_liberty::{Cell, SignalType};

use crate::codes::{LB0022, LB0131};
use crate::function::{SIM_MAX_VARS, TT_MAX_VARS, simulate};

/// The scan roles of the flop `seq` of `master`, whose Liberty cell is `cell`.
///
/// `Ok(None)` when the cell is not a scan flop. The pin indices are indices into the pins of
/// `master`.
///
/// # Errors
///
/// `LB0131` when the test roles of the cell are incomplete, name pins the cell does not have,
/// or disagree with the function of the cell; the diagnostic of a function of the `test_cell`
/// group that does not parse or lower.
pub fn scan_roles(
    file: &str,
    cell: &Cell,
    master: &Master,
    seq: &Sequential,
) -> Result<Option<ScanRoles>, Diagnostic> {
    if seq.kind != SeqKind::Flop {
        return Ok(None);
    }
    let tagged = Tagged::of(cell);
    let next = seq.next_state.as_ref();
    let tt = next.and_then(Table::of);
    let (Some(next), Some(tt)) = (next, tt) else {
        return if tagged.any() {
            Err(disagree(
                file,
                cell,
                "the pins have scan roles, but the next state of the flop is missing or has more than 16 variables",
            ))
        } else {
            Ok(None)
        };
    };
    if tagged.any() {
        from_roles(file, cell, master, next, &tt, &tagged).map(Some)
    } else {
        Ok(by_function(master, next, &tt))
    }
}

/// The scan roles the pins of a cell name by `signal_type`: from the `test_cell` group, and for
/// a pin it does not list, from the cell's own pin.
struct Tagged<'a> {
    /// `(pin name, role)` in the order of the cell's pins, then the pins only the test cell has.
    roles: Vec<(&'a str, SignalType)>,
}

impl<'a> Tagged<'a> {
    fn of(cell: &'a Cell) -> Self {
        let mut roles: Vec<(&'a str, SignalType)> = Vec::new();
        let test_pins = cell.test_cell.iter().flat_map(|t| t.pins.iter());
        for p in &cell.pins {
            let from_test = test_pins
                .clone()
                .find(|t| t.name == p.name)
                .and_then(|t| t.signal_type.as_ref());
            if let Some(s) = from_test.or(p.signal_type.as_ref()) {
                roles.push((p.name.as_str(), s.value));
            }
        }
        for t in test_pins {
            if let Some(s) = &t.signal_type
                && !cell.pins.iter().any(|p| p.name == t.name)
            {
                roles.push((t.name.as_str(), s.value));
            }
        }
        Tagged { roles }
    }

    fn with(&self, want: &[SignalType]) -> Vec<(&'a str, SignalType)> {
        self.roles
            .iter()
            .filter(|(_, s)| want.contains(s))
            .copied()
            .collect()
    }

    fn any(&self) -> bool {
        use SignalType::{
            TestScanEnable, TestScanEnableInverted, TestScanIn, TestScanInInverted, TestScanOut,
            TestScanOutInverted,
        };
        !self
            .with(&[
                TestScanIn,
                TestScanInInverted,
                TestScanEnable,
                TestScanEnableInverted,
                TestScanOut,
                TestScanOutInverted,
            ])
            .is_empty()
    }
}

fn disagree(file: &str, cell: &Cell, what: impl AsRef<str>) -> Diagnostic {
    Diagnostic::new(LB0131, format!("cell {}: {}", cell.name, what.as_ref()))
        .at(cell.span.loc(file))
}

/// The index of the pin `name` of the master, when it is an input (or an output, with `output`).
fn pin_index(master: &Master, name: &str, output: bool) -> Option<u16> {
    let i = master.pins.iter().position(|p| p.name == name)?;
    let ok = match master.pins[i].direction {
        PinDirection::Input => !output,
        PinDirection::Output => output,
        PinDirection::Inout | PinDirection::Internal => false,
    };
    if ok { u16::try_from(i).ok() } else { None }
}

/// One pin of a role: at most one pin has it.
fn single<'a>(
    file: &str,
    cell: &Cell,
    found: &[(&'a str, SignalType)],
    what: &str,
) -> Result<Option<(&'a str, SignalType)>, Diagnostic> {
    match found {
        [] => Ok(None),
        [one] => Ok(Some(*one)),
        [first, second, ..] => Err(disagree(
            file,
            cell,
            format!(
                "pins `{}` and `{}` both have the role {what}; a flop has one",
                first.0, second.0
            ),
        )),
    }
}

/// The roles from the `signal_type` of the pins, checked against the function of the cell.
#[allow(
    clippy::too_many_lines,
    reason = "one check for each role, each with its own message"
)]
fn from_roles(
    file: &str,
    cell: &Cell,
    master: &Master,
    next: &Function,
    tt: &Table,
    tagged: &Tagged<'_>,
) -> Result<ScanRoles, Diagnostic> {
    use SignalType::{
        TestScanEnable, TestScanEnableInverted, TestScanIn, TestScanInInverted, TestScanOut,
        TestScanOutInverted,
    };
    let scan_in = single(
        file,
        cell,
        &tagged.with(&[TestScanIn, TestScanInInverted]),
        "scan in",
    )?;
    let enable = single(
        file,
        cell,
        &tagged.with(&[TestScanEnable, TestScanEnableInverted]),
        "scan enable",
    )?;
    let plain_out = tagged.with(&[TestScanOut]);
    let out = if plain_out.is_empty() {
        single(file, cell, &tagged.with(&[TestScanOutInverted]), "scan out")?
    } else {
        single(file, cell, &plain_out, "scan out")?
    };
    let (Some((in_name, in_type)), Some((en_name, en_type)), Some((out_name, out_type))) =
        (scan_in, enable, out)
    else {
        let missing = [
            (scan_in.is_none(), "scan in"),
            (enable.is_none(), "scan enable"),
            (out.is_none(), "scan out"),
        ]
        .iter()
        .filter(|(m, _)| *m)
        .map(|(_, n)| *n)
        .collect::<Vec<_>>()
        .join(", ");
        return Err(disagree(
            file,
            cell,
            format!("the test roles of the pins give no {missing}; a scan flop has all three"),
        ));
    };
    let find = |name: &str, output: bool, role: &str| {
        pin_index(master, name, output).ok_or_else(|| {
            disagree(
                file,
                cell,
                format!(
                    "pin `{name}` has the role {role} but is not {} pin of the cell",
                    if output { "an output" } else { "an input" }
                ),
            )
        })
    };
    let scan_in = find(in_name, false, "scan in")?;
    let scan_enable = find(en_name, false, "scan enable")?;
    let scan_out = find(out_name, true, "scan out")?;
    let active_high = en_type == TestScanEnable;

    let (ks, ki) = (
        tt.position(FnVar::Pin(scan_enable)),
        tt.position(FnVar::Pin(scan_in)),
    );
    let (Some(ks), Some(ki)) = (ks, ki) else {
        return Err(disagree(
            file,
            cell,
            format!(
                "the next state does not read both `{in_name}` (scan in) and `{en_name}` (scan enable)"
            ),
        ));
    };
    let Some(p) = tt.shift_side(ks, active_high, ki) else {
        return Err(disagree(
            file,
            cell,
            format!(
                "with `{en_name}` at its active level the next state is not `{in_name}` or its complement"
            ),
        ));
    };
    if !tt.functional_side_ignores(ks, active_high, ki) {
        return Err(disagree(
            file,
            cell,
            format!("with `{en_name}` inactive the next state still reads `{in_name}`"),
        ));
    }
    let cofactor = functional_cofactor(
        next,
        FnVar::Pin(scan_enable),
        !active_high,
        FnVar::Pin(scan_in),
    );

    let functional_next_state = match test_next_state(file, cell, master)? {
        Some(t) => {
            if !same_function(&t, &cofactor) {
                return Err(disagree(
                    file,
                    cell,
                    format!(
                        "with `{en_name}` inactive the next state of the cell is not the next state of its test_cell"
                    ),
                ));
            }
            t
        }
        None => cofactor,
    };
    let Some(out_inverted) = master.pins[usize::from(scan_out)]
        .function
        .as_ref()
        .and_then(state_inversion)
    else {
        return Err(disagree(
            file,
            cell,
            format!(
                "the function of `{out_name}` (scan out) is neither the state nor its complement"
            ),
        ));
    };
    if (in_type == TestScanInInverted) != p {
        return Err(disagree(
            file,
            cell,
            format!(
                "`{in_name}` has the role {in_type:?} but the next state with `{en_name}` active is {} `{in_name}`",
                if p { "the complement of" } else { "equal to" }
            ),
        ));
    }
    if (out_type == TestScanOutInverted) != out_inverted {
        return Err(disagree(
            file,
            cell,
            format!(
                "`{out_name}` has the role {out_type:?} but its function is {} the state",
                if out_inverted {
                    "the complement of"
                } else {
                    "equal to"
                }
            ),
        ));
    }
    Ok(ScanRoles {
        scan_in,
        scan_enable,
        enable_active_high: active_high,
        scan_out,
        inverted: p ^ out_inverted,
        functional_next_state,
        source: ScanSource::TestCell,
    })
}

/// The `next_state` of the `ff` group of the `test_cell`, lowered over the pins of the master.
fn test_next_state(
    file: &str,
    cell: &Cell,
    master: &Master,
) -> Result<Option<Function>, Diagnostic> {
    let Some(ff) = cell.test_cell.as_ref().and_then(|t| t.ff.as_ref()) else {
        return Ok(None);
    };
    let Some(text) = &ff.next_state else {
        return Ok(None);
    };
    let mut vars: HashMap<&str, FnVar> = HashMap::new();
    vars.insert(ff.state.0.as_str(), FnVar::State(0));
    vars.insert(ff.state.1.as_str(), FnVar::State(1));
    for (i, p) in master.pins.iter().enumerate() {
        if matches!(p.direction, PinDirection::Input | PinDirection::Inout)
            && let Ok(i) = u16::try_from(i)
        {
            vars.insert(p.name.as_str(), FnVar::Pin(i));
        }
    }
    let e = sc_liberty::expr::parse(&text.value, text.span, file)?;
    match crate::function::lower(&e, &|n| vars.get(n).copied()) {
        Ok(f) => Ok(Some(f)),
        Err(msg) => Err(
            Diagnostic::new(LB0022, format!("function `{}`: {msg}", text.value))
                .at(text.span.loc(file)),
        ),
    }
}

/// The roles found by function, for a cell whose pins carry no scan role.
fn by_function(master: &Master, next: &Function, tt: &Table) -> Option<ScanRoles> {
    for ks in 0..tt.vars.len() {
        let FnVar::Pin(s) = tt.vars[ks] else { continue };
        if master.pins[usize::from(s)].direction != PinDirection::Input {
            continue;
        }
        for active_high in [true, false] {
            for ki in 0..tt.vars.len() {
                let FnVar::Pin(i) = tt.vars[ki] else { continue };
                if ki == ks || master.pins[usize::from(i)].direction != PinDirection::Input {
                    continue;
                }
                let Some(p) = tt.shift_side(ks, active_high, ki) else {
                    continue;
                };
                if !tt.functional_side_ignores(ks, active_high, ki)
                    || !tt.functional_side_reads_a_pin(ks, active_high, ki)
                {
                    continue;
                }
                let (scan_out, out_inverted) = scan_out_by_function(&master.pins)?;
                return Some(ScanRoles {
                    scan_in: i,
                    scan_enable: s,
                    enable_active_high: active_high,
                    scan_out,
                    inverted: p ^ out_inverted,
                    functional_next_state: functional_cofactor(
                        next,
                        FnVar::Pin(s),
                        !active_high,
                        FnVar::Pin(i),
                    ),
                    source: ScanSource::Function,
                });
            }
        }
    }
    None
}

/// The output whose function is the state or its complement, with whether it is the
/// complement. An output that shows the state itself wins over one that shows its complement;
/// the first in pin order among equals.
fn scan_out_by_function(pins: &[MasterPin]) -> Option<(u16, bool)> {
    let mut best: Option<(u16, bool)> = None;
    for (i, p) in pins.iter().enumerate() {
        if p.direction != PinDirection::Output {
            continue;
        }
        let Some(inv) = p.function.as_ref().and_then(state_inversion) else {
            continue;
        };
        let i = u16::try_from(i).ok()?;
        if best.is_none_or(|(_, b)| b && !inv) {
            best = Some((i, inv));
        }
    }
    best
}

/// Whether an output function is the first state variable (`Some(false)`) or its complement
/// (`Some(true)`). The second state variable is the complement of the first. `None` for any
/// other function.
fn state_inversion(f: &Function) -> Option<bool> {
    let w = simulate(f, &[FnVar::State(0), FnVar::State(1)])?;
    let bits = *w.first()?;
    // Row 1: state 0 is 1 and state 1 is 0. Row 2: the other way round.
    let (shows_first, shows_second) = (bits >> 1 & 1 == 1, bits >> 2 & 1 == 1);
    match (shows_first, shows_second) {
        (true, false) => Some(false),
        (false, true) => Some(true),
        _ => None,
    }
}

/// A truth table of a function over its own variables, for the checks of the roles.
struct Table {
    vars: Vec<FnVar>,
    words: Vec<u64>,
}

impl Table {
    /// `None` for more than 16 variables.
    fn of(f: &Function) -> Option<Self> {
        let vars = vars_of(f);
        if vars.len() > SIM_MAX_VARS {
            return None;
        }
        let words = simulate(f, &vars)?;
        Some(Table { vars, words })
    }

    fn rows(&self) -> usize {
        1usize << self.vars.len()
    }

    fn bit(&self, row: usize) -> bool {
        self.words
            .get(row / 64)
            .is_some_and(|w| (w >> (row % 64)) & 1 == 1)
    }

    fn position(&self, v: FnVar) -> Option<usize> {
        self.vars.iter().position(|x| *x == v)
    }

    /// With the variable `ks` at the level `a`, the function is `i ^ p` for one `p` over every
    /// other assignment: that `p`.
    fn shift_side(&self, ks: usize, a: bool, ki: usize) -> Option<bool> {
        let mut p: Option<bool> = None;
        for row in 0..self.rows() {
            if ((row >> ks) & 1 == 1) != a {
                continue;
            }
            let v = self.bit(row) ^ ((row >> ki) & 1 == 1);
            match p {
                None => p = Some(v),
                Some(q) if q != v => return None,
                Some(_) => {}
            }
        }
        p
    }

    /// With the variable `ks` at the opposite level, the function does not read `ki`.
    fn functional_side_ignores(&self, ks: usize, a: bool, ki: usize) -> bool {
        (0..self.rows())
            .filter(|row| ((row >> ks) & 1 == 1) != a && (row >> ki) & 1 == 0)
            .all(|row| self.bit(row) == self.bit(row | (1 << ki)))
    }

    /// With the variable `ks` at the opposite level, the function reads an input pin other than
    /// `ks` and `ki`: it is a function of the flop and not a constant or a hold.
    fn functional_side_reads_a_pin(&self, ks: usize, a: bool, ki: usize) -> bool {
        (0..self.vars.len())
            .filter(|&k| k != ks && k != ki && matches!(self.vars[k], FnVar::Pin(_)))
            .any(|k| {
                (0..self.rows())
                    .filter(|row| ((row >> ks) & 1 == 1) != a && (row >> k) & 1 == 0)
                    .any(|row| self.bit(row) != self.bit(row | (1 << k)))
            })
    }
}

fn vars_of(f: &Function) -> Vec<FnVar> {
    match f {
        Function::TruthTable { vars, .. } => vars.clone(),
        Function::Aig(a) => a.vars.clone(),
    }
}

/// Whether two functions are equal as functions of their variables.
fn same_function(a: &Function, b: &Function) -> bool {
    let mut vars = vars_of(a);
    for v in vars_of(b) {
        if !vars.contains(&v) {
            vars.push(v);
        }
    }
    match (simulate(a, &vars), simulate(b, &vars)) {
        (Some(x), Some(y)) => x == y,
        _ => false,
    }
}

/// The function `f` with `s` fixed at `level` and the variable `i`, which it does not read,
/// fixed at 0, without the variables it does not read.
fn functional_cofactor(f: &Function, s: FnVar, level: bool, i: FnVar) -> Function {
    let g = cofactor(f, s, level);
    let g = cofactor(&g, i, false);
    drop_unread(g)
}

/// `f` with the variable `var` fixed at `value`. The variable leaves the list of variables.
fn cofactor(func: &Function, var: FnVar, value: bool) -> Function {
    match func {
        Function::TruthTable { vars, bits } => {
            let Some(at) = vars.iter().position(|v| *v == var) else {
                return func.clone();
            };
            let mut rest = vars.clone();
            rest.remove(at);
            let mut out = 0u64;
            for row in 0..(1usize << rest.len()) {
                let low = row & ((1 << at) - 1);
                let high = (row >> at) << (at + 1);
                let source = high | (usize::from(value) << at) | low;
                if (bits >> source) & 1 == 1 {
                    out |= 1 << row;
                }
            }
            Function::TruthTable {
                vars: rest,
                bits: out,
            }
        }
        Function::Aig(graph) => {
            let Some(at) = graph.vars.iter().position(|v| *v == var) else {
                return func.clone();
            };
            let mut vars = graph.vars.clone();
            vars.remove(at);
            let nv = vars.len();
            // The new literal of each old node (positive phase).
            let mut map: Vec<u32> = Vec::with_capacity(1 + graph.vars.len() + graph.ands.len());
            map.push(0);
            let mut next_var = 0u32;
            for old in 0..graph.vars.len() {
                if old == at {
                    map.push(u32::from(value));
                } else {
                    next_var += 1;
                    map.push(2 * next_var);
                }
            }
            let lit = |map: &[u32], literal: u32| map[(literal >> 1) as usize] ^ (literal & 1);
            let mut ands: Vec<[u32; 2]> = Vec::new();
            for [left, right] in &graph.ands {
                let (lx, ly) = (lit(&map, *left), lit(&map, *right));
                let (lo, hi) = if lx <= ly { (lx, ly) } else { (ly, lx) };
                let new = if lo == 0 || lo == hi ^ 1 {
                    0
                } else if lo == 1 || lo == hi {
                    hi
                } else {
                    ands.push([lo, hi]);
                    u32::try_from(nv + ands.len()).map_or(u32::MAX, |n| n.saturating_mul(2))
                };
                map.push(new);
            }
            let output = lit(&map, graph.output);
            Function::Aig(Aig { vars, ands, output })
        }
    }
}

/// `f` over only the variables it reads. A graph with more than six variables is kept.
fn drop_unread(f: Function) -> Function {
    let vars = vars_of(&f);
    let Some(words) = simulate(&f, &vars) else {
        return f;
    };
    let bit = |row: usize| (words[row / 64] >> (row % 64)) & 1 == 1;
    let reads: Vec<bool> = (0..vars.len())
        .map(|k| {
            (0..(1usize << vars.len()))
                .filter(|row| (row >> k) & 1 == 0)
                .any(|row| bit(row) != bit(row | (1 << k)))
        })
        .collect();
    let kept: Vec<FnVar> = vars
        .iter()
        .zip(&reads)
        .filter(|(_, r)| **r)
        .map(|(v, _)| *v)
        .collect();
    if kept.len() > TT_MAX_VARS {
        return f;
    }
    let mut bits = 0u64;
    for row in 0..(1usize << kept.len()) {
        let mut old = 0usize;
        for (j, v) in kept.iter().enumerate() {
            if (row >> j) & 1 == 1
                && let Some(k) = vars.iter().position(|x| x == v)
            {
                old |= 1 << k;
            }
        }
        if bit(old) {
            bits |= 1 << row;
        }
    }
    Function::TruthTable { vars: kept, bits }
}
