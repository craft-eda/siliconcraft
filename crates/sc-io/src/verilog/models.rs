//! Writes race-free Verilog models of library cells.
//!
//! One module per cell, from the compiled library alone (the truth tables and and-inverter
//! graphs of the pin functions and the [`Sequential`] record), so a gate-level netlist simulates
//! the same in any simulator, whatever its handling of primitive tables. The cell files of a
//! kit are not read.
//!
//! - **Pins.** The module has the signal pins of the cell in the order of the compiled master
//!   (sorted by name, not the order of the Liberty cell), one `input` or `output` line each.
//!   Power and ground pins are left out, as a netlist does not connect them. A netlist must
//!   connect the pins by name: a positional connection depends on this order.
//! - **Combinational outputs.** `assign Y = <expression>;`. A truth table is written as a tree
//!   of `&`, `|`, `^`, `~` and `?:` by Shannon expansion on the first variable the function
//!   depends on (the same text for the same table). An and-inverter graph is written as one
//!   `wire` per node and an `assign` of the output literal. A three-state output is
//!   `assign Z = (<disable>) ? 1'bz : <expression>;`.
//! - **Flops.** The stored bit `sc_q` is a `reg` that only nonblocking assignments write:
//!   `always @(posedge <clock>)` (`negedge` for an inverted clock pin) with `sc_q <= <next>;`.
//!   The state variables `IQ` and `IQN` of the output functions are `sc_q` and `~sc_q`. An
//!   asynchronous clear or preset is in the sensitivity list with its active edge and wins over
//!   the clock. A flop with both controls writes the clock block with the controls as a hold
//!   condition, and a second block sensitive to both controls (including their release), which
//!   sets the bit by the `clear_preset_var1` and `clear_preset_var2` values while both are
//!   active and by the control that stays active after the other ends. One stored bit fits the
//!   pairs (H, L), (L, H) and (N, N) when an output reads both state variables, `clear_preset_var1`
//!   alone (H, L or N) when only the first is read, and `clear_preset_var2` alone when only the
//!   second is read.
//! - **Latches.** A level-sensitive block with nonblocking assignments and an explicit
//!   sensitivity list of every signal it reads (`always @(GATE or D)`): clear and preset first,
//!   then `if (<enable>) sc_q <= <data>;`. An `always @*` block would let Verilator turn the
//!   assignment into a blocking one.
//! - **Clock gates.** Cells stored as [`SeqKind::ClockGate`] (the statetable cells of a kit) are
//!   written from the [`ClockGate`] record: a latch `sc_lat` that is transparent while the clock
//!   is at its idle level (low for `posedge` registers, high for `negedge`) and an `&` (`|` with
//!   an inverted enable for `negedge`) of the clock with it. The enable and test pins are
//!   active high. The test pin is `or`ed before the latch (`precontrol`), after it
//!   (`postcontrol`) or into the enable of a latch-free cell (`control`). When the cell stores
//!   its latch group, the group must say the same (`VLG0222`); a cell with no group is written
//!   from the value alone and counted in [`Written::by_value`] (`VLG0223`). A test pin tag and
//!   a value that disagree are `VLG0221`.
//! - **What is refused.** A cell the writer cannot express is an error with its own code: bus
//!   ports (`VLG0209`), bidirectional, internal or analog pins (`VLG0210`), a state variable
//!   outside a flop or latch (`VLG0211`), a missing function (`VLG0212`), a second
//!   clock or enable (`VLG0213`), a flop or latch with both controls and the
//!   `clear_preset_var` values that an output needs missing or not fitting one stored bit
//!   (`VLG0214`), a clock gate with observability logic (`VLG0215`), a cell with an output and
//!   no Liberty data (`VLG0225`), a record that is not consistent (`VLG0226`). A cell with no
//!   output pin and no sequential part is written as a module with its pins and no behaviour,
//!   and counted in [`Written::logicless`] (`VLG0218`).
//!
//! Every flop and latch assigns with `<=`, so the stored value changes after every process that
//! reads the old value has run; a gated clock stays behind a continuous assignment, so the
//! gated flops see their edge in the same region as the ungated ones. The inputs are two-state
//! in the checks: a flop clocks on `posedge` and `negedge` (so a change from `x` counts), and
//! `if (~RESET_B)` with an `x` control takes the other branch, which makes the models more
//! optimistic with `x` than a kit model. The internal names start with `sc_`, or with `sc0_`,
//! `sc1_` and so on when a pin name starts with the prefix. The text is deterministic: cells by
//! name, pins in master order, no times or paths.

use std::fmt::Write as _;

use sc_api::diag::Diagnostic;
use sc_core::id::LibCellId;
use sc_db::library::{
    Aig, ClearPresetValue, ClockGate, FnVar, Function, GateEdge, GateTest, Master, MasterPin,
    PinDirection, PinUse, SeqKind, Sequential,
};
use sc_db::{Design, LibSet};

use super::write::ident;
use crate::codes::{
    VLG0209, VLG0210, VLG0211, VLG0212, VLG0213, VLG0214, VLG0215, VLG0216, VLG0217, VLG0220,
    VLG0221, VLG0222, VLG0225, VLG0226,
};

type Res<T> = Result<T, Diagnostic>;

/// Which cells [`write_models`] writes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Selection {
    /// The library cells that the instances of the design use: the raw ids of
    /// [`crate::gds::used_masters`], merged over the chunks of instance rows, sorted and
    /// without repeats. The caller scans the rows (in parallel chunks); [`used_cells`] does it
    /// in one pass.
    Used(Vec<u32>),
    /// Every cell of the library set.
    All,
    /// The cells with these names, in any order. A name that is not in the set is `VLG0216`.
    Named(Vec<String>),
}

/// The result of a write.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Written {
    /// The Verilog text.
    pub text: String,
    /// The number of modules in it.
    pub modules: u32,
    /// The names of the cells written with no behaviour (no output pin and no sequential
    /// part), in the order of the text.
    pub logicless: Vec<String>,
    /// The names of the clock gates written from the value of `clock_gating_integrated_cell`
    /// alone, because the library stores no latch group for them, in the order of the text.
    pub by_value: Vec<String>,
}

/// An expression of the models.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Ex {
    Const(bool),
    Var(String),
    Not(Box<Ex>),
    And(Box<Ex>, Box<Ex>),
    Or(Box<Ex>, Box<Ex>),
    Xor(Box<Ex>, Box<Ex>),
    /// `select ? when_one : when_zero`.
    Mux(Box<Ex>, Box<Ex>, Box<Ex>),
}

impl Ex {
    fn not(a: Ex) -> Ex {
        match a {
            Ex::Const(c) => Ex::Const(!c),
            Ex::Not(x) => *x,
            x => Ex::Not(Box::new(x)),
        }
    }

    fn and(a: Ex, b: Ex) -> Ex {
        match (a, b) {
            (Ex::Const(false), _) | (_, Ex::Const(false)) => Ex::Const(false),
            (Ex::Const(true), x) | (x, Ex::Const(true)) => x,
            (a, b) => Ex::And(Box::new(a), Box::new(b)),
        }
    }

    fn or(a: Ex, b: Ex) -> Ex {
        match (a, b) {
            (Ex::Const(true), _) | (_, Ex::Const(true)) => Ex::Const(true),
            (Ex::Const(false), x) | (x, Ex::Const(false)) => x,
            (a, b) => Ex::Or(Box::new(a), Box::new(b)),
        }
    }

    fn is_atom(&self) -> bool {
        matches!(self, Ex::Const(_) | Ex::Var(_)) || matches!(self, Ex::Not(x) if x.is_atom())
    }

    /// The text of an operand: an atom as it is, anything else in parentheses.
    fn operand(&self) -> String {
        if self.is_atom() {
            self.text()
        } else {
            format!("({})", self.text())
        }
    }

    /// The text of the expression.
    fn text(&self) -> String {
        match self {
            Ex::Const(false) => "1'b0".to_owned(),
            Ex::Const(true) => "1'b1".to_owned(),
            Ex::Var(v) => v.clone(),
            Ex::Not(x) => format!("~{}", x.operand()),
            Ex::And(a, b) => format!("{} & {}", a.operand(), b.operand()),
            Ex::Or(a, b) => format!("{} | {}", a.operand(), b.operand()),
            Ex::Xor(a, b) => format!("{} ^ {}", a.operand(), b.operand()),
            Ex::Mux(s, a, b) => format!("{} ? {} : {}", s.operand(), a.operand(), b.operand()),
        }
    }

    /// The value under the assignment `env` of the variables.
    #[cfg(test)]
    fn eval(&self, env: &dyn Fn(&str) -> bool) -> bool {
        match self {
            Ex::Const(c) => *c,
            Ex::Var(v) => env(v),
            Ex::Not(x) => !x.eval(env),
            Ex::And(a, b) => a.eval(env) & b.eval(env),
            Ex::Or(a, b) => a.eval(env) | b.eval(env),
            Ex::Xor(a, b) => a.eval(env) ^ b.eval(env),
            Ex::Mux(s, a, b) => {
                if s.eval(env) {
                    a.eval(env)
                } else {
                    b.eval(env)
                }
            }
        }
    }
}

/// The expression of the truth table `t` (entry `r` is the output for the row `r`, variable `i`
/// is bit `i` of `r`) over the variables `names`.
fn from_table(t: &[bool], names: &[String]) -> Ex {
    if t.iter().all(|&b| !b) {
        return Ex::Const(false);
    }
    if t.iter().all(|&b| b) {
        return Ex::Const(true);
    }
    // The first variable the table depends on. A table that is not constant has one.
    let j = (0..names.len())
        .find(|&j| (0..t.len()).any(|r| t[r] != t[r ^ (1 << j)]))
        .unwrap_or(0);
    let mut rest: Vec<String> = names.to_vec();
    let x = Ex::Var(rest.remove(j));
    let cofactor = |bit: usize| -> Vec<bool> {
        (0..t.len())
            .filter(|r| (r >> j) & 1 == bit)
            .map(|r| t[r])
            .collect()
    };
    let e0 = from_table(&cofactor(0), &rest);
    let e1 = from_table(&cofactor(1), &rest);
    match (&e0, &e1) {
        (Ex::Const(false), _) => Ex::and(x, e1),
        (_, Ex::Const(false)) => Ex::and(Ex::not(x), e0),
        (Ex::Const(true), _) => Ex::or(Ex::not(x), e1),
        (_, Ex::Const(true)) => Ex::or(x, e0),
        _ if Ex::not(e0.clone()) == e1 => Ex::Xor(Box::new(x), Box::new(e0)),
        _ => Ex::Mux(Box::new(x), Box::new(e1), Box::new(e0)),
    }
}

/// How a function that is one pin or its inverse is used as an edge: the pin and whether the
/// function rises with the pin.
fn literal(f: &Function) -> Option<(u16, bool)> {
    match f {
        Function::TruthTable { vars, bits } if vars.len() == 1 => match (vars[0], bits & 3) {
            (FnVar::Pin(p), 0b10) => Some((p, true)),
            (FnVar::Pin(p), 0b01) => Some((p, false)),
            _ => None,
        },
        _ => None,
    }
}

impl Ex {
    /// The names of the variables of the expression, each once, in order of appearance.
    fn vars(&self, out: &mut Vec<String>) {
        match self {
            Ex::Const(_) => {}
            Ex::Var(v) => {
                if !out.contains(v) {
                    out.push(v.clone());
                }
            }
            Ex::Not(x) => x.vars(out),
            Ex::And(a, b) | Ex::Or(a, b) | Ex::Xor(a, b) => {
                a.vars(out);
                b.vars(out);
            }
            Ex::Mux(s, a, b) => {
                s.vars(out);
                a.vars(out);
                b.vars(out);
            }
        }
    }
}

/// The value of `f` when `env` gives the value of each variable, or `None` when `env` has none
/// for a variable that `f` names.
fn eval_function(f: &Function, env: &dyn Fn(FnVar) -> Option<bool>) -> Option<bool> {
    match f {
        Function::TruthTable { vars, bits } => {
            let mut row = 0u64;
            for (i, &v) in vars.iter().enumerate() {
                if env(v)? {
                    row |= 1 << i;
                }
            }
            Some((bits >> row) & 1 == 1)
        }
        Function::Aig(a) => {
            let mut val: Vec<bool> = vec![false];
            for &v in &a.vars {
                val.push(env(v)?);
            }
            let lit = |val: &[bool], l: u32| -> Option<bool> {
                Some(*val.get((l >> 1) as usize)? ^ (l & 1 == 1))
            };
            for &[x, y] in &a.ands {
                let v = lit(&val, x)? & lit(&val, y)?;
                val.push(v);
            }
            lit(&val, a.output)
        }
    }
}

/// Whether `f` names the state variable `k`.
fn reads_state(f: &Function, k: u8) -> bool {
    match f {
        Function::TruthTable { vars, .. } => vars.contains(&FnVar::State(k)),
        Function::Aig(a) => a.vars.contains(&FnVar::State(k)),
    }
}

/// The prefix of the internal names: `sc_`, or `sc0_`, `sc1_` and so on, the first that no pin
/// name of the cell starts with.
fn prefix(cell: &Master) -> String {
    let taken = |p: &str| {
        cell.pins.iter().any(|x| x.name.starts_with(p))
            || cell.buses.iter().any(|b| b.name.starts_with(p))
    };
    let mut p = "sc_".to_owned();
    let mut k = 0u32;
    while taken(&p) {
        p = format!("sc{k}_");
        k += 1;
    }
    p
}

/// The state of the module being written.
struct Cx<'a> {
    cell: &'a Master,
    /// The prefix of the internal names.
    pre: String,
    /// Net and `reg` declarations, in order.
    decls: Vec<String>,
    /// The number of and-inverter graphs lowered so far, for unique node names.
    graphs: u32,
    /// The cell has a stored bit.
    stored: bool,
    /// The stored bit complement is used.
    qn_used: bool,
    /// Two blocks write the stored bit (a flop with both controls).
    two_blocks: bool,
    /// Whether an output function or three-state condition reads the state variable 0 and 1.
    reads: [bool; 2],
}

impl Cx<'_> {
    /// The internal name `<prefix><s>`.
    fn n(&self, s: &str) -> String {
        format!("{}{s}", self.pre)
    }

    /// A record of the cell that the library validation rules out.
    fn invalid(&self, why: &str) -> Diagnostic {
        Diagnostic::new(
            VLG0226,
            format!(
                "cell {}: the compiled record is not consistent: {why}",
                self.cell.name
            ),
        )
    }

    fn pin_name(&self, i: u16, what: &str) -> Res<String> {
        let p = self.cell.pins.get(usize::from(i)).ok_or_else(|| {
            self.invalid(&format!(
                "{what} names the pin {i}, which the cell does not have"
            ))
        })?;
        ident(&p.name)
    }

    fn var(&mut self, v: FnVar, what: &str) -> Res<String> {
        match v {
            FnVar::Pin(i) => self.pin_name(i, what),
            FnVar::State(k) if self.stored => {
                if k == 0 {
                    Ok(self.n("q"))
                } else {
                    self.qn_used = true;
                    Ok(self.n("qn"))
                }
            }
            FnVar::State(_) => Err(Diagnostic::new(
                VLG0211,
                format!(
                    "cell {}: {what} reads a state variable, and the cell has no flop or latch \
                     that stores one",
                    self.cell.name
                ),
            )),
        }
    }

    /// The expression of `f`. A graph adds its node wires to the declarations.
    fn lower(&mut self, f: &Function, what: &str) -> Res<Ex> {
        match f {
            Function::TruthTable { vars, bits } => {
                let names: Res<Vec<String>> = vars.iter().map(|&v| self.var(v, what)).collect();
                let names = names?;
                let t: Vec<bool> = (0..1usize << names.len())
                    .map(|r| (bits >> r) & 1 == 1)
                    .collect();
                Ok(from_table(&t, &names))
            }
            Function::Aig(a) => self.lower_aig(a, what),
        }
    }

    fn lit(&self, names: &[Ex], l: u32, what: &str) -> Res<Ex> {
        let n = names.get((l >> 1) as usize).cloned().ok_or_else(|| {
            self.invalid(&format!(
                "{what} has a graph that names the literal {l}, which no node has"
            ))
        })?;
        Ok(if l & 1 == 1 { Ex::not(n) } else { n })
    }

    fn lower_aig(&mut self, a: &Aig, what: &str) -> Res<Ex> {
        let tag = self.graphs;
        self.graphs += 1;
        let mut names: Vec<Ex> = vec![Ex::Const(false)];
        for &v in &a.vars {
            names.push(Ex::Var(self.var(v, what)?));
        }
        for (k, [x, y]) in a.ands.iter().enumerate() {
            let node = format!("{}g{tag}_n{}", self.pre, a.vars.len() + 1 + k);
            let e = Ex::and(self.lit(&names, *x, what)?, self.lit(&names, *y, what)?);
            self.decls.push(format!("  wire {node} = {};", e.text()));
            names.push(Ex::Var(node));
        }
        self.lit(&names, a.output, what)
    }
}

/// One module and what the writer counts about it.
struct Built {
    text: String,
    /// The cell has no output pin and no sequential part.
    logicless: bool,
    /// The cell is a clock gate written from the value alone.
    by_value: bool,
}

/// The text of the module of `cell`.
#[allow(
    clippy::too_many_lines,
    reason = "one pass: the checks of the pins, the state, the outputs, then the text"
)]
fn module(cell: &Master) -> Res<Built> {
    if !cell.buses.is_empty() {
        return Err(Diagnostic::new(
            VLG0209,
            format!(
                "cell {} has the bus port {}, which a model does not declare",
                cell.name, cell.buses[0].name
            ),
        ));
    }
    let signal: Vec<&MasterPin> = cell
        .pins
        .iter()
        .filter(|p| !matches!(p.use_, PinUse::Power | PinUse::Ground))
        .collect();
    for p in &signal {
        if matches!(p.direction, PinDirection::Inout | PinDirection::Internal)
            || p.use_ == PinUse::Analog
        {
            return Err(Diagnostic::new(
                VLG0210,
                format!(
                    "cell {}: pin {} is bidirectional, internal or analog",
                    cell.name, p.name
                ),
            ));
        }
    }
    let seq = cell.seq.as_ref();
    let reads = [0u8, 1].map(|k| {
        signal.iter().any(|p| {
            p.direction == PinDirection::Output
                && (p.function.as_ref().is_some_and(|f| reads_state(f, k))
                    || p.three_state.as_ref().is_some_and(|f| reads_state(f, k)))
        })
    });
    let mut cx = Cx {
        cell,
        pre: prefix(cell),
        decls: Vec::new(),
        graphs: 0,
        stored: seq.is_some_and(|s| s.kind != SeqKind::ClockGate),
        qn_used: false,
        two_blocks: false,
        reads,
    };
    let mut body: Vec<String> = Vec::new();
    let mut by_value = false;
    let gate_out = match seq {
        Some(s) if s.kind == SeqKind::ClockGate => {
            let g = s
                .clock_gate
                .as_ref()
                .ok_or_else(|| cx.invalid("a clock gate without its record"))?;
            by_value = !clock_gate(&mut cx, s, g, &mut body)?;
            Some(usize::from(g.out))
        }
        Some(s) => {
            storage(&mut cx, s, &mut body)?;
            None
        }
        None => None,
    };
    let outputs = output_assigns(&mut cx, gate_out, &mut body)?;
    let logicless = outputs == 0 && seq.is_none();
    let mut out = String::new();
    let names: Res<Vec<String>> = signal.iter().map(|p| ident(&p.name)).collect();
    let _ = writeln!(
        out,
        "module {} ({});",
        ident(&cell.name)?,
        names?.join(", ")
    );
    for p in &signal {
        let dir = if p.direction == PinDirection::Output {
            "output"
        } else {
            "input"
        };
        let _ = writeln!(out, "  {dir} {};", ident(&p.name)?);
    }
    let q = cx.n("q");
    if cx.two_blocks {
        let _ = writeln!(
            out,
            "  // verilator lint_off MULTIDRIVEN\n  reg {q};\n  // verilator lint_on MULTIDRIVEN"
        );
    } else if cx.stored {
        let _ = writeln!(out, "  reg {q};");
    }
    if cx.qn_used {
        let _ = writeln!(out, "  wire {} = ~{q};", cx.n("qn"));
    }
    for d in &cx.decls {
        out.push_str(d);
        out.push('\n');
    }
    for b in &body {
        out.push_str(b);
        out.push('\n');
    }
    if logicless {
        out.push_str("  // no logic: a cell with no output pin\n");
    }
    out.push_str("endmodule\n");
    Ok(Built {
        text: out,
        logicless,
        by_value,
    })
}

/// The value the stored bit takes while both controls are active, or `None` to hold it. The
/// values that an output does not read are not needed: `reads` says which of the two state
/// variables the outputs read.
fn both_value(cell: &Master, s: &Sequential, reads: [bool; 2]) -> Res<Option<bool>> {
    use ClearPresetValue::{High, Low, NoChange};
    let (v1, v2) = (s.clear_preset_var1, s.clear_preset_var2);
    let refuse = |read: &str, fit: &str| {
        Err(Diagnostic::new(
            VLG0214,
            format!(
                "cell {} has clear and preset, an output reads {read}, and clear_preset_var1 and \
                 clear_preset_var2 are {v1:?} and {v2:?}: {fit}",
                cell.name
            ),
        ))
    };
    match reads {
        [false, false] => Ok(None),
        [true, false] => match v1 {
            Some(High) => Ok(Some(true)),
            Some(Low) => Ok(Some(false)),
            Some(NoChange) => Ok(None),
            _ => refuse(
                "the first state variable",
                "clear_preset_var1 must be H, L or N",
            ),
        },
        [false, true] => match v2 {
            Some(High) => Ok(Some(false)),
            Some(Low) => Ok(Some(true)),
            Some(NoChange) => Ok(None),
            _ => refuse(
                "the second state variable",
                "clear_preset_var2 must be H, L or N",
            ),
        },
        [true, true] => match (v1, v2) {
            (Some(High), Some(Low)) => Ok(Some(true)),
            (Some(Low), Some(High)) => Ok(Some(false)),
            (Some(NoChange), Some(NoChange)) => Ok(None),
            _ => refuse(
                "both state variables",
                "only (H, L), (L, H) and (N, N) fit one stored bit",
            ),
        },
    }
}

/// The edge of `f` as an event (`posedge x`, `negedge x`) and the name that the event names: a
/// pin when `f` is one pin or its inverse, otherwise a wire `<prefix><tag>` that is declared
/// with the expression.
fn event(cx: &mut Cx<'_>, f: &Function, tag: &str, what: &str) -> Res<(String, String)> {
    if let Some((p, rising)) = literal(f) {
        let n = cx.pin_name(p, what)?;
        let edge = if rising { "posedge" } else { "negedge" };
        return Ok((format!("{edge} {n}"), n));
    }
    let e = cx.lower(f, what)?;
    let n = cx.n(tag);
    cx.decls.push(format!("  wire {n} = {};", e.text()));
    Ok((format!("posedge {n}"), n))
}

/// `if (c0) s0; else if (c1) s1; ...` as lines.
fn chain(arms: &[(String, String)]) -> String {
    let mut out = String::new();
    for (k, (cond, stmt)) in arms.iter().enumerate() {
        let lead = if k == 0 { "if" } else { "else if" };
        let _ = write!(out, "{lead} ({cond}) {stmt}");
        if k + 1 < arms.len() {
            out.push_str("\n    ");
        }
    }
    out
}

fn assign(q: &str, v: bool) -> String {
    format!("{q} <= {};", if v { "1'b1" } else { "1'b0" })
}

#[allow(
    clippy::too_many_lines,
    reason = "one arm for each kind of storage, each with its controls"
)]
fn storage(cx: &mut Cx<'_>, s: &Sequential, body: &mut Vec<String>) -> Res<()> {
    let cell = cx.cell;
    if s.clocked_on_also.is_some() {
        return Err(Diagnostic::new(
            VLG0213,
            format!(
                "cell {} has clocked_on_also or enable_also, a second clock or enable",
                cell.name
            ),
        ));
    }
    let (Some(clock), Some(next)) = (&s.clocked_on, &s.next_state) else {
        return Err(Diagnostic::new(
            VLG0212,
            format!(
                "cell {}: a flop or latch without its clock and data",
                cell.name
            ),
        ));
    };
    let q = cx.n("q");
    let next_ex = cx.lower(next, "next_state or data_in")?;
    let next_text = next_ex.text();
    match s.kind {
        SeqKind::Flop => {
            let (ev, _) = event(cx, clock, "clk", "clocked_on")?;
            match (&s.clear, &s.preset) {
                (None, None) => body.push(format!("  always @({ev}) {q} <= {next_text};")),
                (Some(c), None) | (None, Some(c)) => {
                    let (what, value) = if s.clear.is_some() {
                        ("clear", false)
                    } else {
                        ("preset", true)
                    };
                    let (cev, _) = event(cx, c, what, what)?;
                    let act = cx.lower(c, what)?.text();
                    body.push(format!(
                        "  always @({ev} or {cev})\n    if ({act}) {}\n    else {q} <= {next_text};",
                        assign(&q, value)
                    ));
                }
                (Some(clr), Some(pre)) => {
                    let both = both_value(cell, s, cx.reads)?;
                    // The controls are wires, so that the end of either is an event too.
                    let ce = cx.lower(clr, "clear")?.text();
                    let pe = cx.lower(pre, "preset")?.text();
                    let (clear, preset) = (cx.n("clear"), cx.n("preset"));
                    cx.decls.push(format!("  wire {clear} = {ce};"));
                    cx.decls.push(format!("  wire {preset} = {pe};"));
                    body.push(format!(
                        "  always @({ev})\n    if (!({clear} | {preset})) {q} <= {next_text};"
                    ));
                    let hold = both.map_or_else(|| "begin end".to_owned(), |v| assign(&q, v));
                    let arms = [
                        (format!("{clear} & {preset}"), hold),
                        (clear.clone(), assign(&q, false)),
                        (preset.clone(), assign(&q, true)),
                    ];
                    cx.two_blocks = true;
                    body.push(format!(
                        "  always @({clear} or {preset})\n    {}",
                        chain(&arms)
                    ));
                }
            }
        }
        SeqKind::Latch => {
            let mut arms: Vec<(Ex, String)> = Vec::new();
            match (&s.clear, &s.preset) {
                (Some(clr), Some(pre)) => {
                    let both = both_value(cell, s, cx.reads)?;
                    let ce = cx.lower(clr, "clear")?;
                    let pe = cx.lower(pre, "preset")?;
                    arms.push((
                        Ex::and(ce.clone(), pe.clone()),
                        both.map_or_else(|| "begin end".to_owned(), |v| assign(&q, v)),
                    ));
                    arms.push((ce, assign(&q, false)));
                    arms.push((pe, assign(&q, true)));
                }
                (Some(c), None) => arms.push((cx.lower(c, "clear")?, assign(&q, false))),
                (None, Some(p)) => arms.push((cx.lower(p, "preset")?, assign(&q, true))),
                (None, None) => {}
            }
            arms.push((cx.lower(clock, "enable")?, format!("{q} <= {next_text};")));
            // Every signal the block reads is in its sensitivity list, so that it is an
            // event-driven process with nonblocking assignments in any simulator.
            let mut sens: Vec<String> = Vec::new();
            for (c, _) in &arms {
                c.vars(&mut sens);
            }
            next_ex.vars(&mut sens);
            if sens.is_empty() {
                return Err(Diagnostic::new(
                    VLG0212,
                    format!(
                        "cell {}: the enable, data and controls of the latch read no pin",
                        cell.name
                    ),
                ));
            }
            let arms: Vec<(String, String)> =
                arms.into_iter().map(|(c, st)| (c.text(), st)).collect();
            body.push(format!(
                "  always @({})\n    {}",
                sens.join(" or "),
                chain(&arms)
            ));
        }
        SeqKind::ClockGate => {}
    }
    Ok(())
}

/// The assignments of the output pins, except the one of a clock gate, which the gate writes.
/// Returns the number of output pins.
fn output_assigns(cx: &mut Cx<'_>, gate_out: Option<usize>, body: &mut Vec<String>) -> Res<u32> {
    let cell = cx.cell;
    let mut outputs = 0u32;
    for (i, p) in cell.pins.iter().enumerate() {
        if p.direction != PinDirection::Output || matches!(p.use_, PinUse::Power | PinUse::Ground) {
            continue;
        }
        outputs += 1;
        if Some(i) == gate_out {
            continue;
        }
        let name = ident(&p.name)?;
        let what = format!("the function of pin {}", p.name);
        let Some(f) = p.function.as_ref() else {
            return Err(if cell.has_liberty {
                Diagnostic::new(
                    VLG0212,
                    format!(
                        "cell {}: output pin {} has no function (a cell with a statetable that \
                         is no clock gate has none)",
                        cell.name, p.name
                    ),
                )
            } else {
                Diagnostic::new(
                    VLG0225,
                    format!(
                        "cell {}: output pin {} has no function, because the cell has no Liberty \
                         data (it is a LEF macro)",
                        cell.name, p.name
                    ),
                )
            });
        };
        let e = cx.lower(f, &what)?;
        match &p.three_state {
            Some(t) => {
                let off = cx.lower(t, &format!("the three-state condition of pin {}", p.name))?;
                body.push(format!(
                    "  assign {name} = {} ? 1'bz : {};",
                    off.operand(),
                    e.operand()
                ));
            }
            None => body.push(format!("  assign {name} = {};", e.text())),
        }
    }
    Ok(outputs)
}

/// Checks the latch group that a clock gate stores against the model: the enable of the group is
/// the idle level of the clock, its data is the enable (or the enable and the test pin before the
/// latch), and it has no clear, preset or second clock. Returns whether the cell stores a group.
fn check_group(cx: &Cx<'_>, s: &Sequential, g: &ClockGate) -> Res<bool> {
    let cell = cx.cell;
    let has_group = s.clocked_on.is_some()
        || s.next_state.is_some()
        || s.clear.is_some()
        || s.preset.is_some()
        || s.clocked_on_also.is_some();
    if !has_group {
        return Ok(false);
    }
    let bad = |why: &str| {
        Err(Diagnostic::new(
            VLG0222,
            format!(
                "cell {}: the latch group of the clock gate does not match the model: {why}",
                cell.name
            ),
        ))
    };
    if !g.latch_based {
        return bad("the cell is not latch based and still has a latch group");
    }
    if s.clear.is_some() || s.preset.is_some() || s.clocked_on_also.is_some() {
        return bad(
            "the group has a clear, a preset or a second enable, which the model does not write",
        );
    }
    let (Some(enable), Some(data)) = (&s.clocked_on, &s.next_state) else {
        return bad("the group has no enable or no data_in");
    };
    let rising = g.edge == GateEdge::Rising;
    let before = g.test == GateTest::BeforeLatch && g.test_pin.is_some();
    for bits in 0u8..8 {
        let (clk, en, te) = (bits & 1 == 1, bits & 2 == 2, bits & 4 == 4);
        if g.test_pin.is_none() && te {
            continue;
        }
        let env = |v: FnVar| match v {
            FnVar::Pin(i) if i == g.clock => Some(clk),
            FnVar::Pin(i) if i == g.enable => Some(en),
            FnVar::Pin(i) if Some(i) == g.test_pin => Some(te),
            _ => None,
        };
        let want_enable = clk != rising;
        let want_data = en || (before && te);
        match (eval_function(enable, &env), eval_function(data, &env)) {
            (Some(e), _) if e != want_enable => {
                return bad(&format!(
                    "the enable of the group is not high exactly while the clock is {}",
                    if rising { "low" } else { "high" }
                ));
            }
            (Some(_), Some(d)) if d != want_data => {
                return bad(&format!(
                    "the data_in of the group is not the enable pin{}",
                    if before { " or the test pin" } else { "" }
                ));
            }
            (Some(_), Some(_)) => {}
            _ => {
                return bad("the group reads a pin other than the clock, enable and test pins");
            }
        }
    }
    Ok(true)
}

/// Writes a clock gate. Returns whether the library stores its latch group (so that the
/// polarity of the enable and test pins was checked) or the gate is written from the value of
/// `clock_gating_integrated_cell` alone.
fn clock_gate(cx: &mut Cx<'_>, s: &Sequential, g: &ClockGate, body: &mut Vec<String>) -> Res<bool> {
    let cell = cx.cell;
    if g.observability {
        return Err(Diagnostic::new(
            VLG0215,
            format!(
                "cell {} is a clock gate with observability logic, which a model does not write",
                cell.name
            ),
        ));
    }
    if g.test_pin.is_some() != (g.test != GateTest::Absent) {
        return Err(Diagnostic::new(
            VLG0221,
            format!(
                "cell {}: clock_gating_integrated_cell says the test control is {:?}, and the \
                 test pin is {}",
                cell.name,
                g.test,
                if g.test_pin.is_some() {
                    "tagged"
                } else {
                    "not tagged"
                }
            ),
        ));
    }
    let name = |i: u16, what: &str| cx.pin_name(i, what);
    let clk = name(g.clock, "the clock pin of a clock gate")?;
    let en = name(g.enable, "the enable pin of a clock gate")?;
    let out = name(g.out, "the output pin of a clock gate")?;
    let test = g
        .test_pin
        .map(|t| name(t, "the test pin of a clock gate"))
        .transpose()?;
    let stored = check_group(cx, s, g)?;
    let rising = g.edge == GateEdge::Rising;
    let effective = if g.latch_based {
        let into = match (&test, g.test) {
            (Some(t), GateTest::BeforeLatch) => format!("{en} | {t}"),
            _ => en.clone(),
        };
        let idle = if rising {
            format!("!{clk}")
        } else {
            clk.clone()
        };
        let lat = cx.n("lat");
        // The latch reads the clock, the enable and the test pin: all are in its list.
        let mut sens = vec![clk.clone(), en.clone()];
        if let (Some(t), GateTest::BeforeLatch) = (&test, g.test) {
            sens.push(t.clone());
        }
        cx.decls.push(format!("  reg {lat};"));
        body.push(format!(
            "  always @({}) if ({idle}) {lat} <= {into};",
            sens.join(" or ")
        ));
        match (&test, g.test) {
            (Some(t), GateTest::AfterLatch) => format!("({lat} | {t})"),
            _ => lat,
        }
    } else {
        match &test {
            Some(t) => format!("({en} | {t})"),
            None => en.clone(),
        }
    };
    if rising {
        body.push(format!("  assign {out} = {clk} & {effective};"));
    } else {
        body.push(format!("  assign {out} = {clk} | ~{effective};"));
    }
    Ok(stored)
}

const HEADER: &str = "// Race-free cell models written from the compiled library: flops and latches\n// assign with <=, combinational outputs are continuous assignments.\n";

/// Writes the models of `masters`, in the order given.
///
/// # Errors
///
/// The first cell the writer cannot express: `VLG0209` to `VLG0215`, `VLG0221`, `VLG0222`,
/// `VLG0225` or `VLG0226`, or `VLG0202` for a name that is no identifier.
pub fn write_masters(masters: &[&Master]) -> Res<Written> {
    let mut text = String::from(HEADER);
    let mut logicless = Vec::new();
    let mut by_value = Vec::new();
    for m in masters {
        let b = module(m)?;
        text.push('\n');
        text.push_str(&b.text);
        if b.logicless {
            logicless.push(m.name.clone());
        }
        if b.by_value {
            by_value.push(m.name.clone());
        }
    }
    Ok(Written {
        modules: u32::try_from(masters.len()).unwrap_or(u32::MAX),
        text,
        logicless,
        by_value,
    })
}

/// Writes the models of the library cells `cells` of `libs`, sorted by name.
///
/// # Errors
///
/// The errors of [`write_masters`], and `VLG0226` for an id that is not a cell of the set.
pub fn write_cells(libs: &LibSet, cells: &[LibCellId]) -> Res<Written> {
    let mut ms: Vec<&Master> = Vec::with_capacity(cells.len());
    for &c in cells {
        if c.raw() >= libs.cell_count() {
            return Err(Diagnostic::new(
                VLG0226,
                format!(
                    "the library cell {} is not in the set, which has {} cells",
                    c.raw(),
                    libs.cell_count()
                ),
            ));
        }
        ms.push(libs.master(c));
    }
    ms.sort_by(|a, b| a.name.cmp(&b.name));
    ms.dedup_by(|a, b| a.name == b.name);
    write_masters(&ms)
}

/// The library cells that the instances of `d` use, sorted and without repeats, in one pass.
/// The command scans the rows in parallel chunks instead.
#[must_use]
pub fn used_cells(d: &Design) -> Vec<u32> {
    crate::gds::used_masters(d, 0..d.insts.len())
}

/// Writes the models of the cells `sel` selects.
///
/// # Errors
///
/// `VLG0217` when the design has no library set, `VLG0220` when the selection is empty,
/// `VLG0216` for a requested name that no cell of the set has, and the errors of
/// [`write_masters`] and [`write_cells`].
pub fn write_models(d: &Design, sel: &Selection) -> Res<Written> {
    let Some(libs) = &d.libs else {
        return Err(Diagnostic::new(
            VLG0217,
            "the design has no library set, so there are no cells to write models of",
        ));
    };
    let empty = |why: &str| Err(Diagnostic::new(VLG0220, why.to_owned()));
    let ids: Vec<LibCellId> = match sel {
        Selection::All => (0..libs.cell_count()).map(LibCellId::new).collect(),
        Selection::Used(used) => used.iter().map(|&c| LibCellId::new(c)).collect(),
        Selection::Named(names) => {
            let mut v = Vec::new();
            for n in names {
                match libs.cell(n) {
                    Some(c) => v.push(c),
                    None => {
                        return Err(Diagnostic::new(
                            VLG0216,
                            format!("the library set has no cell named {n}"),
                        ));
                    }
                }
            }
            v
        }
    };
    if ids.is_empty() {
        return match sel {
            Selection::All => empty("the library set has no cell"),
            Selection::Used(_) => empty(
                "the design has no instance of a library cell (is a netlist loaded?): give \
                 `cells` or `all`",
            ),
            Selection::Named(_) => empty("`cells` is empty"),
        };
    }
    write_cells(libs, &ids)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use sc_core::geom::Point;
    use sc_core::id::{FootprintId, SiteId};
    use sc_db::library::{
        DelayKind, Footprint, Library, MasterBus, MasterClass, Site, SiteClass, Symmetry,
    };
    use sc_db::{Db, LoadedLib};

    use super::*;
    use crate::verilog::load;
    use crate::verilog::load::tests::{libset, netlists};

    fn pin(name: &str, dir: PinDirection, f: Option<Function>) -> MasterPin {
        MasterPin {
            name: name.to_owned(),
            direction: dir,
            use_: PinUse::Signal,
            cap_ff: 0.0,
            rise_cap_ff: None,
            fall_cap_ff: None,
            max_transition_ps: None,
            max_cap_ff: None,
            max_fanout: None,
            fanout_load: None,
            function: f,
            three_state: None,
            thresholds: sc_db::library::PinThresholds::default(),
            shapes: vec![],
            pad: None,
            antenna: sc_db::library::PinAntenna::default(),
            internal: Vec::new(),
            supply: None,
            related: sc_db::library::RelatedPins::default(),
            power_down: None,
            low_power: sc_db::library::PinLowPower::default(),
            pulse: sc_db::library::PinPulse::default(),
        }
    }

    fn master(name: &str, pins: Vec<MasterPin>, seq: Option<Sequential>) -> Master {
        Master {
            name: name.to_owned(),
            class: MasterClass::Core,
            size: Point { x: 460, y: 2720 },
            site: Some(SiteId::new(0)),
            symmetry: Symmetry::default(),
            area_um2: None,
            dont_use: false,
            special: Vec::new(),
            has_liberty: true,
            liberty_footprint: None,
            vt_class: None,
            estimated: false,
            buses: Vec::new(),
            pins,
            obstructions: vec![],
            seq,
            arcs: vec![],
            family: None,
            footprint: FootprintId::new(0),
            io: None,
            frame: sc_db::library::MasterFrame::default(),
            leakage_nw: None,
            leakage_states: Vec::new(),
            low_power: sc_db::library::MasterLowPower::default(),
        }
    }

    fn tt(vars: &[FnVar], bits: u64) -> Function {
        Function::TruthTable {
            vars: vars.to_vec(),
            bits,
        }
    }

    fn p(i: u16) -> FnVar {
        FnVar::Pin(i)
    }

    use PinDirection::{Input, Output};

    fn text(m: &Master) -> String {
        write_masters(&[m]).unwrap().text
    }

    fn err(m: &Master) -> Diagnostic {
        write_masters(&[m]).unwrap_err()
    }

    /// The module of one cell without the header comment.
    fn body(m: &Master) -> String {
        let t = text(m);
        t[t.find("module").unwrap()..].to_owned()
    }

    fn seq(kind: SeqKind) -> Sequential {
        Sequential {
            kind,
            clocked_on: None,
            next_state: None,
            clear: None,
            preset: None,
            clocked_on_also: None,
            clear_preset_var1: None,
            clear_preset_var2: None,
            clock_gate: None,
            scan: None,
        }
    }

    /// `DFF(CLK, D, Q, Q_N, RESET_B, SET_B)` with the controls given.
    fn flop(clear: bool, preset: bool) -> Master {
        let mut s = seq(SeqKind::Flop);
        s.clocked_on = Some(tt(&[p(0)], 0b10));
        s.next_state = Some(tt(&[p(1)], 0b10));
        if clear {
            s.clear = Some(tt(&[p(4)], 0b01));
        }
        if preset {
            s.preset = Some(tt(&[p(5)], 0b01));
        }
        master(
            "DFF",
            vec![
                pin("CLK", Input, None),
                pin("D", Input, None),
                pin("Q", Output, Some(tt(&[FnVar::State(0)], 0b10))),
                pin("Q_N", Output, Some(tt(&[FnVar::State(1)], 0b10))),
                pin("RESET_B", Input, None),
                pin("SET_B", Input, None),
            ],
            Some(s),
        )
    }

    fn gate(g: ClockGate) -> Master {
        let mut s = seq(SeqKind::ClockGate);
        s.clock_gate = Some(g);
        master(
            "ICG",
            vec![
                pin("CLK", Input, None),
                pin("GATE", Input, None),
                pin("GCLK", Output, None),
                pin("SCE", Input, None),
            ],
            Some(s),
        )
    }

    fn gate_rec(edge: GateEdge, test: GateTest, latch: bool) -> ClockGate {
        ClockGate {
            latch_based: latch,
            edge,
            test,
            observability: false,
            clock: 0,
            enable: 1,
            out: 2,
            test_pin: (test != GateTest::Absent).then_some(3),
            obs_pin: None,
        }
    }

    fn names(n: usize) -> Vec<String> {
        ["a", "b", "c", "d", "e", "f"][..n]
            .iter()
            .map(|s| (*s).to_owned())
            .collect()
    }

    fn table_of(bits: u64, n: usize) -> Vec<bool> {
        (0..1usize << n).map(|r| (bits >> r) & 1 == 1).collect()
    }

    /// Whether the text of `e` computes `t` is checked on the tree: every row, the value of
    /// variable `i` being bit `i` of the row.
    fn check(t: &[bool], n: usize) {
        let ns = names(n);
        let e = from_table(t, &ns);
        for (r, &want) in t.iter().enumerate() {
            let env = |v: &str| {
                let i = ns.iter().position(|x| x == v).unwrap();
                (r >> i) & 1 == 1
            };
            assert_eq!(e.eval(&env), want, "{} row {r} of {t:?}", e.text());
        }
    }

    #[test]
    fn every_truth_table_of_up_to_three_variables_is_computed() {
        for n in 0..=3 {
            for bits in 0..(1u64 << (1 << n)) {
                check(&table_of(bits, n), n);
            }
        }
    }

    #[test]
    fn random_truth_tables_of_six_variables_are_computed() {
        let mut x = 0x9e37_79b9_7f4a_7c15_u64;
        for _ in 0..3000 {
            // xorshift64: a fixed sequence.
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            check(&table_of(x, 6), 6);
        }
    }

    #[test]
    fn small_functions_have_their_short_forms() {
        let t = |bits, n| from_table(&table_of(bits, n), &names(n)).text();
        assert_eq!(t(0b1000, 2), "a & b");
        assert_eq!(t(0b1110, 2), "a | b");
        assert_eq!(t(0b0110, 2), "a ^ b");
        assert_eq!(t(0b0111, 2), "~a | ~b");
        assert_eq!(t(0b01, 1), "~a");
        assert_eq!(t(0b10, 1), "a");
        assert_eq!(t(0, 0), "1'b0");
        assert_eq!(t(1, 0), "1'b1");
        // a ? b : c: the variables are the bits 0, 1 and 2 of the row.
        assert_eq!(t(0b1101_1000, 3), "a ? b : c");
    }

    #[test]
    fn a_combinational_cell_is_an_assignment() {
        let m = master(
            "NAND2",
            vec![
                pin("A", Input, None),
                pin("B", Input, None),
                pin("Y", Output, Some(tt(&[p(0), p(1)], 0b0111))),
            ],
            None,
        );
        assert_eq!(
            body(&m),
            "module NAND2 (A, B, Y);\n  input A;\n  input B;\n  output Y;\n  assign Y = ~A | ~B;\nendmodule\n"
        );
    }

    #[test]
    fn a_graph_is_one_wire_per_node() {
        // (a & b) | c, as ~(~(a & b) & ~c): nodes 1 to 3 are the variables, 4 is a & b and
        // 5 is ~n4 & ~c.
        let a = Aig {
            vars: vec![p(0), p(1), p(2)],
            ands: vec![[2, 4], [9, 7]],
            output: 11,
        };
        let m = master(
            "AO",
            vec![
                pin("A", Input, None),
                pin("B", Input, None),
                pin("C", Input, None),
                pin("X", Output, Some(Function::Aig(a))),
            ],
            None,
        );
        let t = body(&m);
        assert!(t.contains("  wire sc_g0_n4 = A & B;\n"), "{t}");
        assert!(t.contains("  wire sc_g0_n5 = ~sc_g0_n4 & ~C;\n"), "{t}");
        assert!(t.contains("  assign X = ~sc_g0_n5;\n"), "{t}");
    }

    #[test]
    fn a_three_state_output_is_high_z_when_disabled() {
        let mut z = pin("Z", Output, Some(tt(&[p(0)], 0b10)));
        z.three_state = Some(tt(&[p(1)], 0b10));
        let m = master(
            "BUFZ",
            vec![pin("A", Input, None), pin("TE_B", Input, None), z],
            None,
        );
        assert!(
            body(&m).contains("  assign Z = TE_B ? 1'bz : A;\n"),
            "{}",
            body(&m)
        );
    }

    #[test]
    fn power_pins_are_left_out() {
        let mut vdd = pin("VPWR", Input, None);
        vdd.use_ = PinUse::Power;
        let m = master(
            "INV",
            vec![
                pin("A", Input, None),
                vdd,
                pin("Y", Output, Some(tt(&[p(0)], 0b01))),
            ],
            None,
        );
        assert!(body(&m).starts_with("module INV (A, Y);\n"), "{}", body(&m));
    }

    #[test]
    fn a_flop_with_a_clear_writes_the_edge_of_the_control() {
        let mut m = flop(true, false);
        m.pins.truncate(5);
        m.pins[3].function = None;
        m.pins.remove(3);
        // CLK, D, Q, RESET_B: the clear function names the pin that now has index 3.
        m.seq.as_mut().unwrap().clear = Some(tt(&[p(3)], 0b01));
        assert_eq!(
            body(&m),
            "module DFF (CLK, D, Q, RESET_B);\n  input CLK;\n  input D;\n  output Q;\n  input RESET_B;\n  reg sc_q;\n  always @(posedge CLK or negedge RESET_B)\n    if (~RESET_B) sc_q <= 1'b0;\n    else sc_q <= D;\n  assign Q = sc_q;\nendmodule\n"
        );
    }

    #[test]
    fn a_flop_with_a_preset_and_a_falling_clock() {
        let mut m = flop(false, true);
        let s = m.seq.as_mut().unwrap();
        s.clocked_on = Some(tt(&[p(0)], 0b01));
        s.preset = Some(tt(&[p(5)], 0b01));
        let t = body(&m);
        assert!(
            t.contains(
                "  always @(negedge CLK or negedge SET_B)\n    if (~SET_B) sc_q <= 1'b1;\n    else sc_q <= D;\n"
            ),
            "{t}"
        );
    }

    #[test]
    fn a_flop_with_both_controls_follows_the_values() {
        use ClearPresetValue::{High, Low, NoChange};
        let mut m = flop(true, true);
        let s = m.seq.as_mut().unwrap();
        s.clear_preset_var1 = Some(High);
        s.clear_preset_var2 = Some(Low);
        assert_eq!(
            body(&m),
            "module DFF (CLK, D, Q, Q_N, RESET_B, SET_B);\n  input CLK;\n  input D;\n  output Q;\n  output Q_N;\n  input RESET_B;\n  input SET_B;\n  // verilator lint_off MULTIDRIVEN\n  reg sc_q;\n  // verilator lint_on MULTIDRIVEN\n  wire sc_qn = ~sc_q;\n  wire sc_clear = ~RESET_B;\n  wire sc_preset = ~SET_B;\n  always @(posedge CLK)\n    if (!(sc_clear | sc_preset)) sc_q <= D;\n  always @(sc_clear or sc_preset)\n    if (sc_clear & sc_preset) sc_q <= 1'b1;\n    else if (sc_clear) sc_q <= 1'b0;\n    else if (sc_preset) sc_q <= 1'b1;\n  assign Q = sc_q;\n  assign Q_N = sc_qn;\nendmodule\n"
        );
        let s = m.seq.as_mut().unwrap();
        s.clear_preset_var1 = Some(Low);
        s.clear_preset_var2 = Some(High);
        assert!(body(&m).contains("if (sc_clear & sc_preset) sc_q <= 1'b0;"));
        let s = m.seq.as_mut().unwrap();
        s.clear_preset_var1 = Some(NoChange);
        s.clear_preset_var2 = Some(NoChange);
        assert!(body(&m).contains("if (sc_clear & sc_preset) begin end"));
    }

    #[test]
    fn both_controls_need_a_complementary_pair() {
        use ClearPresetValue::{High, Toggle, Unknown};
        for (a, b) in [
            (None, None),
            (Some(High), None),
            (Some(High), Some(High)),
            (Some(Toggle), Some(Toggle)),
            (Some(Unknown), Some(Unknown)),
        ] {
            let mut m = flop(true, true);
            let s = m.seq.as_mut().unwrap();
            s.clear_preset_var1 = a;
            s.clear_preset_var2 = b;
            let e = err(&m);
            assert_eq!(e.code().as_str(), "VLG0214", "{a:?} {b:?}");
            assert!(e.message.contains("cell DFF"), "{}", e.message);
            assert!(
                e.message.contains(&format!("{a:?} and {b:?}")),
                "{}",
                e.message
            );
        }
    }

    #[test]
    fn a_latch_is_a_level_sensitive_block_of_nonblocking_assignments() {
        let mut s = seq(SeqKind::Latch);
        s.clocked_on = Some(tt(&[p(1)], 0b10));
        s.next_state = Some(tt(&[p(0)], 0b10));
        let m = master(
            "LAT",
            vec![
                pin("D", Input, None),
                pin("GATE", Input, None),
                pin("Q", Output, Some(tt(&[FnVar::State(0)], 0b10))),
            ],
            Some(s),
        );
        let t = body(&m);
        assert!(
            t.contains("  always @(GATE or D)\n    if (GATE) sc_q <= D;\n"),
            "{t}"
        );
        assert!(!t.contains("always @*") && !t.contains("lint_off"), "{t}");
        assert!(t.contains("  assign Q = sc_q;\n"), "{t}");
        assert!(!t.contains("sc_q = "), "{t}");
        // With a clear in front of the enable.
        let mut m = m;
        m.seq.as_mut().unwrap().clear = Some(tt(&[p(0)], 0b01));
        let t = body(&m);
        assert!(
            t.contains(
                "  always @(D or GATE)\n    if (~D) sc_q <= 1'b0;\n    else if (GATE) sc_q <= D;\n"
            ),
            "{t}"
        );
    }

    #[test]
    fn a_clock_gate_is_a_latch_and_an_and() {
        let t = body(&gate(gate_rec(GateEdge::Rising, GateTest::Absent, true)));
        assert!(t.contains("  reg sc_lat;\n"), "{t}");
        assert!(
            t.contains("  always @(CLK or GATE) if (!CLK) sc_lat <= GATE;\n"),
            "{t}"
        );
        assert!(t.contains("  assign GCLK = CLK & sc_lat;\n"), "{t}");
        let t = body(&gate(gate_rec(
            GateEdge::Rising,
            GateTest::BeforeLatch,
            true,
        )));
        assert!(
            t.contains("  always @(CLK or GATE or SCE) if (!CLK) sc_lat <= GATE | SCE;\n"),
            "{t}"
        );
        assert!(t.contains("  assign GCLK = CLK & sc_lat;\n"), "{t}");
        let t = body(&gate(gate_rec(
            GateEdge::Rising,
            GateTest::AfterLatch,
            true,
        )));
        assert!(
            t.contains("  always @(CLK or GATE) if (!CLK) sc_lat <= GATE;\n"),
            "{t}"
        );
        assert!(t.contains("  assign GCLK = CLK & (sc_lat | SCE);\n"), "{t}");
        let t = body(&gate(gate_rec(GateEdge::Falling, GateTest::Absent, true)));
        assert!(
            t.contains("  always @(CLK or GATE) if (CLK) sc_lat <= GATE;\n"),
            "{t}"
        );
        assert!(t.contains("  assign GCLK = CLK | ~sc_lat;\n"), "{t}");
        let t = body(&gate(gate_rec(GateEdge::Rising, GateTest::Control, false)));
        assert!(!t.contains("sc_lat"), "{t}");
        assert!(t.contains("  assign GCLK = CLK & (GATE | SCE);\n"), "{t}");
        let t = body(&gate(gate_rec(GateEdge::Falling, GateTest::Absent, false)));
        assert!(t.contains("  assign GCLK = CLK | ~GATE;\n"), "{t}");
    }

    #[test]
    fn refused_cells_name_their_code_and_cell() {
        // A bus port.
        let mut m = master("B", vec![pin("A", Input, None)], None);
        m.buses.push(MasterBus {
            name: "D".to_owned(),
            pins: vec![0],
        });
        let e = err(&m);
        assert_eq!(e.code().as_str(), "VLG0209");
        assert!(
            e.message.contains("cell B") && e.message.contains("bus port D"),
            "{}",
            e.message
        );
        // An inout pin.
        let m = master("IO", vec![pin("P", PinDirection::Inout, None)], None);
        let e = err(&m);
        assert_eq!(e.code().as_str(), "VLG0210");
        assert!(e.message.contains("pin P"), "{}", e.message);
        // A state variable with no flop.
        let m = master(
            "S",
            vec![pin("Y", Output, Some(tt(&[FnVar::State(0)], 0b10)))],
            None,
        );
        let e = err(&m);
        assert_eq!(e.code().as_str(), "VLG0211");
        assert!(
            e.message.contains("cell S")
                && e.message
                    .contains("the function of pin Y reads a state variable"),
            "{}",
            e.message
        );
        // An output with no function: a statetable cell that is no clock gate.
        let m = master("ST", vec![pin("Y", Output, None)], None);
        let e = err(&m);
        assert_eq!(e.code().as_str(), "VLG0212");
        assert!(
            e.message.contains("output pin Y has no function"),
            "{}",
            e.message
        );
        // A second clock.
        let mut m = flop(false, false);
        m.seq.as_mut().unwrap().clocked_on_also = Some(tt(&[p(0)], 0b01));
        let e = err(&m);
        assert_eq!(e.code().as_str(), "VLG0213");
        assert!(
            e.message.contains("cell DFF") && e.message.contains("clocked_on_also"),
            "{}",
            e.message
        );
        // A clock gate with observability.
        let mut g = gate_rec(GateEdge::Rising, GateTest::BeforeLatch, true);
        g.observability = true;
        let e = err(&gate(g));
        assert_eq!(e.code().as_str(), "VLG0215");
        assert!(e.message.contains("cell ICG"), "{}", e.message);
    }

    #[test]
    fn a_cell_with_no_output_is_counted_and_has_no_behaviour() {
        let fill = master("FILL", vec![pin("A", Input, None)], None);
        let w = write_masters(&[&fill]).unwrap();
        assert_eq!(w.logicless, ["FILL"]);
        assert!(
            w.text
                .contains("  // no logic: a cell with no output pin\nendmodule\n"),
            "{}",
            w.text
        );
        // A tie cell has an output and is not counted.
        let tie = master("TIE", vec![pin("H", Output, Some(tt(&[], 1)))], None);
        let w = write_masters(&[&tie]).unwrap();
        assert_eq!(w.logicless, Vec::<String>::new());
        assert!(w.text.contains("  assign H = 1'b1;\n"), "{}", w.text);
    }

    /// A database whose library set has `masters` and whose netlist `src` instantiates them.
    fn db_of(masters: Vec<Master>, src: &str) -> Db {
        let base = libset();
        let mut lib: Library = (*base.libs[0].library).clone();
        lib.footprints = vec![Footprint {
            members: (0..u32::try_from(masters.len()).unwrap())
                .map(sc_core::id::LibCellId::new)
                .collect(),
        }];
        lib.sites = vec![Site {
            name: "unit".to_owned(),
            class: SiteClass::Core,
            size: Point { x: 460, y: 2720 },
            symmetry: Symmetry::default(),
        }];
        lib.delay = DelayKind::Unit { delay_ps: 1.0 };
        lib.masters = masters;
        let set = LibSet::from_libraries(
            "tt",
            vec![LoadedLib {
                path: "t.sclib".to_owned(),
                digest: [0; 32],
                library: Arc::new(lib),
            }],
        )
        .unwrap();
        let mut db = Db::new();
        let mut t = db.begin();
        t.set_libs(set).unwrap();
        let nl = netlists(&[src]);
        load(&nl, None, &mut t).unwrap_or_else(|e| panic!("{e:#?}"));
        let _ = t.commit("load");
        db
    }

    fn inv(name: &str) -> Master {
        master(
            name,
            vec![
                pin("A", Input, None),
                pin("Y", Output, Some(tt(&[p(0)], 0b01))),
            ],
            None,
        )
    }

    const SRC: &str = "module top (a, y, z);\n input a; output y; output z;\n INVB u0 (.A(a), .Y(y));\n INVB u1 (.A(y), .Y(z));\nendmodule\n";

    #[test]
    fn the_used_cells_are_written_once_in_name_order() {
        let db = db_of(vec![inv("INVA"), inv("INVB"), inv("INVC")], SRC);
        let d = db.snapshot().design;
        let w = write_models(&d, &Selection::Used(used_cells(&d))).unwrap();
        assert_eq!(w.modules, 1);
        assert_eq!(w.text.matches("module ").count(), 1, "{}", w.text);
        assert!(w.text.contains("module INVB (A, Y);"), "{}", w.text);
        let all = write_models(&d, &Selection::All).unwrap();
        assert_eq!(all.modules, 3);
        let at = |n: &str| all.text.find(&format!("module {n} ")).unwrap();
        assert!(at("INVA") < at("INVB") && at("INVB") < at("INVC"));
        let named =
            write_models(&d, &Selection::Named(vec!["INVC".into(), "INVA".into()])).unwrap();
        assert_eq!(named.modules, 2);
        assert!(named.text.find("module INVA").unwrap() < named.text.find("module INVC").unwrap());
        // The same input, the same text.
        assert_eq!(all.text, write_models(&d, &Selection::All).unwrap().text);
    }

    #[test]
    fn an_unknown_name_and_a_missing_library_are_errors() {
        let db = db_of(vec![inv("INVB")], SRC);
        let d = db.snapshot().design;
        let e = write_models(&d, &Selection::Named(vec!["NOPE".into()])).unwrap_err();
        assert_eq!(e.code().as_str(), "VLG0216");
        assert!(e.message.contains("NOPE"), "{}", e.message);
        let empty = Db::new().snapshot().design;
        let e = write_models(&empty, &Selection::All).unwrap_err();
        assert_eq!(e.code().as_str(), "VLG0217");
    }

    #[test]
    fn a_refused_cell_stops_the_write_with_its_name() {
        let bad = master(
            "BAD",
            vec![pin("A", Input, None), pin("Y", Output, None)],
            None,
        );
        let db = db_of(vec![bad, inv("INVB")], SRC);
        let d = db.snapshot().design;
        // `INVB` is the only cell used: the bad cell is not looked at.
        assert!(write_models(&d, &Selection::Used(used_cells(&d))).is_ok());
        let e = write_models(&d, &Selection::All).unwrap_err();
        assert_eq!(e.code().as_str(), "VLG0212");
        assert!(e.message.contains("cell BAD"), "{}", e.message);
    }

    #[test]
    fn a_selection_of_no_cell_is_an_error_for_each_case() {
        let db = db_of(vec![inv("INVB")], SRC);
        let d = db.snapshot().design;
        let e = write_models(&d, &Selection::Used(Vec::new())).unwrap_err();
        assert_eq!(e.code().as_str(), "VLG0220");
        assert!(
            e.message.contains("no instance of a library cell")
                && e.message.contains("`cells` or `all`"),
            "{}",
            e.message
        );
        let e = write_models(&d, &Selection::Named(Vec::new())).unwrap_err();
        assert_eq!(e.code().as_str(), "VLG0220");
        assert_eq!(e.message, "`cells` is empty");
        // A design with a netlist that has no cell instance gives the same as no netlist.
        assert_eq!(used_cells(&Db::new().snapshot().design), Vec::<u32>::new());
    }

    #[test]
    fn a_test_tag_and_a_test_value_that_disagree_are_refused() {
        // A test control in the value and no tagged pin.
        let mut g = gate_rec(GateEdge::Rising, GateTest::BeforeLatch, true);
        g.test_pin = None;
        let e = err(&gate(g));
        assert_eq!(e.code().as_str(), "VLG0221");
        assert!(
            e.message.contains("cell ICG")
                && e.message.contains("BeforeLatch")
                && e.message.contains("not tagged"),
            "{}",
            e.message
        );
        // A tagged pin and no test control in the value.
        let mut g = gate_rec(GateEdge::Rising, GateTest::Absent, true);
        g.test_pin = Some(3);
        let e = err(&gate(g));
        assert_eq!(e.code().as_str(), "VLG0221");
        assert!(
            e.message.contains("Absent") && e.message.contains("is tagged"),
            "{}",
            e.message
        );
    }

    /// An `ICG` whose latch group has `enable` and `data_in` (over the pins CLK = 0, GATE = 1,
    /// SCE = 3).
    fn gate_with_group(g: ClockGate, enable: Function, data: Function) -> Master {
        let mut m = gate(g);
        let s = m.seq.as_mut().unwrap();
        s.clocked_on = Some(enable);
        s.next_state = Some(data);
        m
    }

    #[test]
    #[allow(
        clippy::too_many_lines,
        reason = "each case of the group that does not match, with its message"
    )]
    fn the_latch_group_of_a_clock_gate_is_checked_against_the_model() {
        let low_clk = tt(&[p(0)], 0b01);
        let high_clk = tt(&[p(0)], 0b10);
        let gate_pin = tt(&[p(1)], 0b10);
        let not_gate = tt(&[p(1)], 0b01);
        // GATE | SCE over the variables (GATE, SCE).
        let or = tt(&[p(1), p(3)], 0b1110);
        // GATE | ~SCE.
        let or_not = tt(&[p(1), p(3)], 0b1011);
        let rec = |edge, test| gate_rec(edge, test, true);
        // The groups that match: no finding, and the gate is not written by value.
        for m in [
            gate_with_group(
                rec(GateEdge::Rising, GateTest::Absent),
                low_clk.clone(),
                gate_pin.clone(),
            ),
            gate_with_group(
                rec(GateEdge::Rising, GateTest::BeforeLatch),
                low_clk.clone(),
                or.clone(),
            ),
            gate_with_group(
                rec(GateEdge::Rising, GateTest::AfterLatch),
                low_clk.clone(),
                gate_pin.clone(),
            ),
            gate_with_group(
                rec(GateEdge::Falling, GateTest::Absent),
                high_clk.clone(),
                gate_pin.clone(),
            ),
        ] {
            let w = write_masters(&[&m]).unwrap();
            assert!(w.by_value.is_empty(), "{:?}", w.by_value);
        }
        // The groups that do not.
        let cases = [
            (
                "enable is the wrong level",
                gate_with_group(
                    rec(GateEdge::Rising, GateTest::Absent),
                    high_clk.clone(),
                    gate_pin.clone(),
                ),
                "the enable of the group is not high exactly while the clock is low",
            ),
            (
                "falling edge with a low enable",
                gate_with_group(
                    rec(GateEdge::Falling, GateTest::Absent),
                    low_clk.clone(),
                    gate_pin.clone(),
                ),
                "while the clock is high",
            ),
            (
                "active-low enable pin",
                gate_with_group(
                    rec(GateEdge::Rising, GateTest::Absent),
                    low_clk.clone(),
                    not_gate,
                ),
                "the data_in of the group is not the enable pin",
            ),
            (
                "test pin with the wrong polarity",
                gate_with_group(
                    rec(GateEdge::Rising, GateTest::BeforeLatch),
                    low_clk.clone(),
                    or_not,
                ),
                "the enable pin or the test pin",
            ),
            (
                "test missing from data_in",
                gate_with_group(
                    rec(GateEdge::Rising, GateTest::BeforeLatch),
                    low_clk.clone(),
                    gate_pin.clone(),
                ),
                "the enable pin or the test pin",
            ),
            (
                "another pin",
                gate_with_group(
                    rec(GateEdge::Rising, GateTest::Absent),
                    low_clk.clone(),
                    tt(&[p(2)], 0b10),
                ),
                "reads a pin other than",
            ),
        ];
        for (name, m, text) in cases {
            let e = err(&m);
            assert_eq!(e.code().as_str(), "VLG0222", "{name}");
            assert!(
                e.message.contains("cell ICG") && e.message.contains(text),
                "{name}: {}",
                e.message
            );
        }
        // A group with a clear, or on a cell that is not latch based.
        let mut m = gate_with_group(
            rec(GateEdge::Rising, GateTest::Absent),
            low_clk.clone(),
            gate_pin.clone(),
        );
        m.seq.as_mut().unwrap().clear = Some(tt(&[p(3)], 0b01));
        let e = err(&m);
        assert_eq!(e.code().as_str(), "VLG0222");
        assert!(e.message.contains("a clear, a preset"), "{}", e.message);
        let m = gate_with_group(
            gate_rec(GateEdge::Rising, GateTest::Absent, false),
            low_clk,
            gate_pin,
        );
        let e = err(&m);
        assert_eq!(e.code().as_str(), "VLG0222");
        assert!(e.message.contains("not latch based"), "{}", e.message);
    }

    #[test]
    fn a_clock_gate_with_no_group_is_counted_as_written_by_value() {
        let a = gate(gate_rec(GateEdge::Rising, GateTest::Absent, true));
        let mut b = gate(gate_rec(GateEdge::Falling, GateTest::Absent, true));
        b.name = "ICG2".to_owned();
        let w = write_masters(&[&a, &b, &inv("INV")]).unwrap();
        assert_eq!(w.by_value, ["ICG", "ICG2"]);
    }

    #[test]
    fn the_values_an_output_needs_decide_what_both_controls_accept() {
        use ClearPresetValue::{High, Low, NoChange, Toggle, Unknown};
        // A flop with both controls whose outputs read only the first state variable.
        let first_only = |a, b| {
            let mut m = flop(true, true);
            m.pins.remove(3);
            // CLK, D, Q, RESET_B, SET_B: the controls now are pins 3 and 4.
            let s = m.seq.as_mut().unwrap();
            s.clear = Some(tt(&[p(3)], 0b01));
            s.preset = Some(tt(&[p(4)], 0b01));
            s.clear_preset_var1 = a;
            s.clear_preset_var2 = b;
            m
        };
        // Any second value is accepted; the first decides the stored bit.
        for (a, b, want) in [
            (Some(High), Some(High), "sc_q <= 1'b1;"),
            (Some(Low), None, "sc_q <= 1'b0;"),
            (Some(NoChange), Some(Toggle), "begin end"),
        ] {
            let t = body(&first_only(a, b));
            assert!(
                t.contains(&format!("if (sc_clear & sc_preset) {want}")),
                "{t}"
            );
        }
        for a in [None, Some(Toggle), Some(Unknown)] {
            let e = err(&first_only(a, Some(Low)));
            assert_eq!(e.code().as_str(), "VLG0214", "{a:?}");
            assert!(
                e.message.contains("reads the first state variable")
                    && e.message.contains("clear_preset_var1 must be H, L or N"),
                "{}",
                e.message
            );
        }
        // Only the second: the stored bit is its complement.
        let second_only = |a, b| {
            let mut m = first_only(None, None);
            m.pins[2].function = Some(tt(&[FnVar::State(1)], 0b10));
            let s = m.seq.as_mut().unwrap();
            s.clear_preset_var1 = a;
            s.clear_preset_var2 = b;
            m
        };
        let t = body(&second_only(Some(Toggle), Some(High)));
        assert!(t.contains("if (sc_clear & sc_preset) sc_q <= 1'b0;"), "{t}");
        let t = body(&second_only(None, Some(Low)));
        assert!(t.contains("if (sc_clear & sc_preset) sc_q <= 1'b1;"), "{t}");
        let e = err(&second_only(Some(High), None));
        assert_eq!(e.code().as_str(), "VLG0214");
        assert!(
            e.message.contains("clear_preset_var2 must be H, L or N"),
            "{}",
            e.message
        );
        // No output reads a state variable: nothing is needed.
        let mut none = first_only(None, None);
        none.pins[2].function = Some(tt(&[p(0)], 0b10));
        assert!(body(&none).contains("if (sc_clear & sc_preset) begin end"));
        // Both read: the pair must fit (the test of `both_controls_need_a_complementary_pair`).
        let mut m = flop(true, true);
        m.seq.as_mut().unwrap().clear_preset_var1 = Some(Low);
        m.seq.as_mut().unwrap().clear_preset_var2 = Some(Low);
        assert_eq!(err(&m).code().as_str(), "VLG0214");
    }

    #[test]
    fn internal_names_do_not_collide_with_pin_names() {
        // A pin named like an internal name moves the prefix: sc0_.
        let mut m = flop(false, false);
        m.pins[2].name = "sc_q".to_owned();
        let t = body(&m);
        assert!(t.contains("  reg sc0_q;\n"), "{t}");
        assert!(t.contains("always @(posedge CLK) sc0_q <= D;"), "{t}");
        assert!(t.contains("assign sc_q = sc0_q;"), "{t}");
        assert!(
            t.contains("wire sc0_qn = ~sc0_q;") && t.contains("assign Q_N = sc0_qn;"),
            "{t}"
        );
        // And again when that one is taken.
        m.pins[1].name = "sc0_x".to_owned();
        let t = body(&m);
        assert!(t.contains("  reg sc1_q;\n"), "{t}");
        // A graph and a gate use the prefix too.
        let a = Aig {
            vars: vec![p(0), p(1)],
            ands: vec![[2, 4]],
            output: 6,
        };
        let m = master(
            "G",
            vec![
                pin("sc_g0_n3", Input, None),
                pin("B", Input, None),
                pin("Y", Output, Some(Function::Aig(a))),
            ],
            None,
        );
        let t = body(&m);
        assert!(t.contains("wire sc0_g0_n3 = sc_g0_n3 & B;"), "{t}");
        let mut g = gate(gate_rec(GateEdge::Rising, GateTest::Absent, true));
        g.pins[1].name = "sc_lat".to_owned();
        let t = body(&g);
        assert!(
            t.contains("reg sc0_lat;") && t.contains("sc0_lat <= sc_lat;"),
            "{t}"
        );
        // A pin that does not start with the prefix keeps it.
        assert!(body(&flop(false, false)).contains("reg sc_q;"));
    }

    #[test]
    fn a_cell_with_no_liberty_data_is_refused_by_what_an_output_needs() {
        // A LEF macro with an output (a memory): its own code, not the statetable message.
        let mut sram = master(
            "SRAM",
            vec![pin("A", Input, None), pin("Q", Output, None)],
            None,
        );
        sram.has_liberty = false;
        let e = err(&sram);
        assert_eq!(e.code().as_str(), "VLG0225");
        assert!(
            e.message.contains("cell SRAM")
                && e.message.contains("pin Q")
                && e.message.contains("no Liberty data")
                && !e.message.contains("statetable"),
            "{}",
            e.message
        );
        // A LEF macro with no output has nothing to write: no behaviour, counted.
        let mut cap = master("CAP", vec![pin("A", Input, None)], None);
        cap.has_liberty = false;
        assert_eq!(write_masters(&[&cap]).unwrap().logicless, ["CAP"]);
    }

    #[test]
    fn a_record_that_is_not_consistent_is_an_internal_error() {
        // A function that names a pin the cell does not have.
        let m = master("BAD", vec![pin("Y", Output, Some(tt(&[p(7)], 0b10)))], None);
        let e = err(&m);
        assert_eq!(e.code().as_str(), "VLG0226");
        assert!(
            e.message.contains("cell BAD") && e.message.contains("names the pin 7"),
            "{}",
            e.message
        );
        // A graph with a literal that no node has: the node 5 of two variables.
        let a = Aig {
            vars: vec![p(0)],
            ands: vec![[2, 4]],
            output: 4,
        };
        let m = master(
            "BADG",
            vec![
                pin("A", Input, None),
                pin("Y", Output, Some(Function::Aig(a))),
            ],
            None,
        );
        let e = err(&m);
        assert_eq!(e.code().as_str(), "VLG0226");
        assert!(e.message.contains("the literal 4"), "{}", e.message);
        // A clock gate with no record.
        let m = master(
            "NOREC",
            vec![pin("CLK", Input, None)],
            Some(seq(SeqKind::ClockGate)),
        );
        let e = err(&m);
        assert_eq!(e.code().as_str(), "VLG0226");
        assert!(e.message.contains("without its record"), "{}", e.message);
        // An id that is not in the set.
        let db = db_of(vec![inv("INVB")], SRC);
        let d = db.snapshot().design;
        let e = write_cells(d.libs.as_ref().unwrap(), &[LibCellId::new(99)]).unwrap_err();
        assert_eq!(e.code().as_str(), "VLG0226");
        assert!(e.message.contains("cell 99"), "{}", e.message);
    }

    #[test]
    fn a_latch_that_reads_no_pin_is_refused() {
        let mut s = seq(SeqKind::Latch);
        s.clocked_on = Some(tt(&[], 1));
        s.next_state = Some(tt(&[], 1));
        let m = master(
            "LC",
            vec![pin("Q", Output, Some(tt(&[FnVar::State(0)], 0b10)))],
            Some(s),
        );
        let e = err(&m);
        assert_eq!(e.code().as_str(), "VLG0212");
        assert!(e.message.contains("read no pin"), "{}", e.message);
    }

    #[test]
    fn the_used_cells_are_the_cells_of_the_instances() {
        let db = db_of(vec![inv("INVA"), inv("INVB")], SRC);
        let d = db.snapshot().design;
        assert_eq!(used_cells(&d), [1]);
    }
}
