//! Writes race-free Verilog models of library cells.
//!
//! One module per cell, from the compiled library alone (the truth tables and and-inverter
//! graphs of the pin functions and the [`Sequential`] record), so a gate-level netlist simulates
//! the same in any simulator, whatever its handling of primitive tables. The cell files of a
//! kit are not read.
//!
//! - **Pins.** The module has the signal pins of the cell in the order of the compiled master
//!   (sorted by name), one `input` or `output` line each. Power and ground pins are left out, as
//!   a netlist does not connect them.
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
//!   active and by the control that stays active after the other ends. Only the pairs (H, L),
//!   (L, H) and (N, N) fit one stored bit.
//! - **Latches.** A level-sensitive `always @*` block with nonblocking assignments: clear and
//!   preset first, then `if (<enable>) sc_q <= <data>;`.
//! - **Clock gates.** Cells stored as [`SeqKind::ClockGate`] (the statetable cells of a kit) are
//!   written from the [`ClockGate`] record: a latch `sc_lat` that is transparent while the clock
//!   is at its idle level (low for `posedge` registers, high for `negedge`) and an `&` (`|` with
//!   an inverted enable for `negedge`) of the clock with it. The enable and test pins are
//!   active high. The test pin is `or`ed before the latch (`precontrol`), after it
//!   (`postcontrol`) or into the enable of a latch-free cell (`control`).
//! - **What is refused.** A cell the writer cannot express is an error with its own code: bus
//!   ports (`VLG0209`), bidirectional, internal or analog pins (`VLG0210`), a state variable
//!   outside a flop or latch (`VLG0211`), a missing function (`VLG0212`), a second
//!   clock or enable (`VLG0213`), a flop or latch with both controls and no complementary
//!   `clear_preset_var` pair (`VLG0214`), a clock gate with observability logic (`VLG0215`).
//!   A cell with no output pin and no sequential part is written as a module with its pins and
//!   no behaviour, and counted in [`Written::logicless`] (`VLG0218`).
//!
//! Every flop and latch assigns with `<=`, so the stored value changes after every process that
//! reads the old value has run; a gated clock stays behind a continuous assignment, so the
//! gated flops see their edge in the same region as the ungated ones. The text is
//! deterministic: cells by name, pins in master order, no times or paths.

use std::collections::BTreeSet;
use std::fmt::Write as _;

use sc_api::diag::Diagnostic;
use sc_core::id::LibCellId;
use sc_db::library::{
    Aig, ClearPresetValue, ClockGate, FnVar, Function, GateEdge, GateTest, Master, MasterPin,
    PinDirection, PinUse, SeqKind, Sequential,
};
use sc_db::{Design, LibSet, MasterRef};

use super::write::ident;
use crate::codes::{
    VLG0209, VLG0210, VLG0211, VLG0212, VLG0213, VLG0214, VLG0215, VLG0216, VLG0217,
};

type Res<T> = Result<T, Diagnostic>;

/// Which cells [`write_models`] writes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Selection {
    /// The library cells that the instances of the design name.
    Used,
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

/// The state of the module being written.
struct Cx<'a> {
    cell: &'a Master,
    /// Net and `reg` declarations, in order.
    decls: Vec<String>,
    /// The number of and-inverter graphs lowered so far, for unique node names.
    graphs: u32,
    /// The cell has a stored bit `sc_q`.
    stored: bool,
    /// `sc_qn` is used.
    qn_used: bool,
    /// Two blocks write `sc_q` (a flop with both controls).
    two_blocks: bool,
}

impl Cx<'_> {
    fn pin_name(&self, i: u16, what: &str) -> Res<String> {
        let p = self.cell.pins.get(usize::from(i)).ok_or_else(|| {
            Diagnostic::new(
                VLG0212,
                format!(
                    "cell {}: {what} names the pin {i}, which the cell does not have",
                    self.cell.name
                ),
            )
        })?;
        ident(&p.name)
    }

    fn var(&mut self, v: FnVar, what: &str) -> Res<String> {
        match v {
            FnVar::Pin(i) => self.pin_name(i, what),
            FnVar::State(k) if self.stored => {
                if k == 0 {
                    Ok("sc_q".to_owned())
                } else {
                    self.qn_used = true;
                    Ok("sc_qn".to_owned())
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

    fn lower_aig(&mut self, a: &Aig, what: &str) -> Res<Ex> {
        let tag = self.graphs;
        self.graphs += 1;
        let mut names: Vec<Ex> = vec![Ex::Const(false)];
        for &v in &a.vars {
            names.push(Ex::Var(self.var(v, what)?));
        }
        let lit = |names: &[Ex], l: u32| -> Ex {
            let n = names
                .get((l >> 1) as usize)
                .cloned()
                .unwrap_or(Ex::Const(false));
            if l & 1 == 1 { Ex::not(n) } else { n }
        };
        for (k, [x, y]) in a.ands.iter().enumerate() {
            let node = format!("sc_g{tag}_n{}", a.vars.len() + 1 + k);
            let e = Ex::and(lit(&names, *x), lit(&names, *y));
            self.decls.push(format!("  wire {node} = {};", e.text()));
            names.push(Ex::Var(node));
        }
        Ok(lit(&names, a.output))
    }
}

/// The text of the module of `cell`, and whether it has no behaviour.
fn module(cell: &Master) -> Res<(String, bool)> {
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
    let mut cx = Cx {
        cell,
        decls: Vec::new(),
        graphs: 0,
        stored: seq.is_some_and(|s| s.kind != SeqKind::ClockGate),
        qn_used: false,
        two_blocks: false,
    };
    let mut body: Vec<String> = Vec::new();
    let gate_out = match seq {
        Some(s) if s.kind == SeqKind::ClockGate => {
            let g = s.clock_gate.as_ref().ok_or_else(|| {
                Diagnostic::new(
                    VLG0212,
                    format!("cell {}: a clock gate without its record", cell.name),
                )
            })?;
            clock_gate(&mut cx, g, &mut body)?;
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
    if cx.two_blocks {
        out.push_str(
            "  // verilator lint_off MULTIDRIVEN\n  reg sc_q;\n  // verilator lint_on MULTIDRIVEN\n",
        );
    } else if cx.stored {
        out.push_str("  reg sc_q;\n");
    }
    if cx.qn_used {
        out.push_str("  wire sc_qn = ~sc_q;\n");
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
    Ok((out, logicless))
}

/// The value the stored bit takes while both controls are active, or `None` to hold it.
fn both_value(cell: &Master, s: &Sequential) -> Res<Option<bool>> {
    match (s.clear_preset_var1, s.clear_preset_var2) {
        (Some(ClearPresetValue::High), Some(ClearPresetValue::Low)) => Ok(Some(true)),
        (Some(ClearPresetValue::Low), Some(ClearPresetValue::High)) => Ok(Some(false)),
        (Some(ClearPresetValue::NoChange), Some(ClearPresetValue::NoChange)) => Ok(None),
        (a, b) => Err(Diagnostic::new(
            VLG0214,
            format!(
                "cell {} has clear and preset, and clear_preset_var1 and clear_preset_var2 are \
                 {a:?} and {b:?}: only (H, L), (L, H) and (N, N) fit one stored bit",
                cell.name
            ),
        )),
    }
}

/// The edge of `f` as an event (`posedge x`, `negedge x`) and the name that the event names: a
/// pin when `f` is one pin or its inverse, otherwise a wire `sc_<tag>` that is declared with
/// the expression.
fn event(cx: &mut Cx<'_>, f: &Function, tag: &str, what: &str) -> Res<(String, String)> {
    if let Some((p, rising)) = literal(f) {
        let n = cx.pin_name(p, what)?;
        let edge = if rising { "posedge" } else { "negedge" };
        return Ok((format!("{edge} {n}"), n));
    }
    let e = cx.lower(f, what)?;
    let n = format!("sc_{tag}");
    cx.decls.push(format!("  wire {n} = {};", e.text()));
    Ok((format!("posedge {n}"), n))
}

/// The active condition of a control as an expression.
fn active(cx: &mut Cx<'_>, f: &Function, what: &str) -> Res<String> {
    Ok(cx.lower(f, what)?.text())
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

fn assign(v: bool) -> String {
    format!("sc_q <= {};", if v { "1'b1" } else { "1'b0" })
}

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
    let next_text = cx.lower(next, "next_state or data_in")?.text();
    match s.kind {
        SeqKind::Flop => {
            let (ev, _) = event(cx, clock, "clk", "clocked_on")?;
            match (&s.clear, &s.preset) {
                (None, None) => body.push(format!("  always @({ev}) sc_q <= {next_text};")),
                (Some(c), None) | (None, Some(c)) => {
                    let (what, value) = if s.clear.is_some() {
                        ("clear", false)
                    } else {
                        ("preset", true)
                    };
                    let (cev, _) = event(cx, c, what, what)?;
                    let act = active(cx, c, what)?;
                    body.push(format!(
                        "  always @({ev} or {cev})\n    if ({act}) {}\n    else sc_q <= {next_text};",
                        assign(value)
                    ));
                }
                (Some(c), Some(p)) => {
                    let v = both_value(cell, s)?;
                    // The controls are wires, so that the end of either is an event too.
                    let ce = cx.lower(c, "clear")?.text();
                    let pe = cx.lower(p, "preset")?.text();
                    cx.decls.push(format!("  wire sc_clear = {ce};"));
                    cx.decls.push(format!("  wire sc_preset = {pe};"));
                    body.push(format!(
                        "  always @({ev})\n    if (!(sc_clear | sc_preset)) sc_q <= {next_text};"
                    ));
                    let hold = v.map_or_else(|| "begin end".to_owned(), assign);
                    let arms = [
                        ("sc_clear & sc_preset".to_owned(), hold),
                        ("sc_clear".to_owned(), assign(false)),
                        ("sc_preset".to_owned(), assign(true)),
                    ];
                    cx.two_blocks = true;
                    body.push(format!(
                        "  always @(sc_clear or sc_preset)\n    {}",
                        chain(&arms)
                    ));
                }
            }
        }
        SeqKind::Latch => {
            let mut arms: Vec<(String, String)> = Vec::new();
            match (&s.clear, &s.preset) {
                (Some(c), Some(p)) => {
                    let v = both_value(cell, s)?;
                    let ce = active(cx, c, "clear")?;
                    let pe = active(cx, p, "preset")?;
                    arms.push((
                        format!("({ce}) && ({pe})"),
                        v.map_or_else(|| "begin end".to_owned(), assign),
                    ));
                    arms.push((ce, assign(false)));
                    arms.push((pe, assign(true)));
                }
                (Some(c), None) => arms.push((active(cx, c, "clear")?, assign(false))),
                (None, Some(p)) => arms.push((active(cx, p, "preset")?, assign(true))),
                (None, None) => {}
            }
            arms.push((
                active(cx, clock, "enable")?,
                format!("sc_q <= {next_text};"),
            ));
            body.push(format!(
                "  // verilator lint_off COMBDLY\n  // verilator lint_off LATCH\n  always @*\n    {}\n  // verilator lint_on LATCH\n  // verilator lint_on COMBDLY",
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
        let f = p.function.as_ref().ok_or_else(|| {
            Diagnostic::new(
                VLG0212,
                format!(
                    "cell {}: output pin {} has no function (a cell with a statetable that is \
                     no clock gate has none)",
                    cell.name, p.name
                ),
            )
        })?;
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

fn clock_gate(cx: &mut Cx<'_>, g: &ClockGate, body: &mut Vec<String>) -> Res<()> {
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
    let name = |i: u16, what: &str| cx.pin_name(i, what);
    let clk = name(g.clock, "the clock pin of a clock gate")?;
    let en = name(g.enable, "the enable pin of a clock gate")?;
    let out = name(g.out, "the output pin of a clock gate")?;
    let test = g
        .test_pin
        .map(|t| name(t, "the test pin of a clock gate"))
        .transpose()?;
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
        cx.decls.push("  reg sc_lat;".to_owned());
        body.push(format!(
            "  // verilator lint_off COMBDLY\n  // verilator lint_off LATCH\n  always @* if ({idle}) sc_lat <= {into};\n  // verilator lint_on LATCH\n  // verilator lint_on COMBDLY"
        ));
        match (&test, g.test) {
            (Some(t), GateTest::AfterLatch) => format!("(sc_lat | {t})"),
            _ => "sc_lat".to_owned(),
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
    Ok(())
}

const HEADER: &str = "// Race-free cell models written from the compiled library: flops and latches\n// assign with <=, combinational outputs are continuous assignments.\n";

/// Writes the models of `masters`, in the order given.
///
/// # Errors
///
/// The first cell the writer cannot express: `VLG0209` to `VLG0215`, or `VLG0202` for a name
/// that is no identifier.
pub fn write_masters(masters: &[&Master]) -> Res<Written> {
    let mut text = String::from(HEADER);
    let mut logicless = Vec::new();
    for m in masters {
        let (t, none) = module(m)?;
        text.push('\n');
        text.push_str(&t);
        if none {
            logicless.push(m.name.clone());
        }
    }
    Ok(Written {
        modules: u32::try_from(masters.len()).unwrap_or(u32::MAX),
        text,
        logicless,
    })
}

/// Writes the models of the library cells `cells` of `libs`, sorted by name.
///
/// # Errors
///
/// The errors of [`write_masters`]. An id outside the set is left out.
pub fn write_cells(libs: &LibSet, cells: &[LibCellId]) -> Res<Written> {
    let mut ms: Vec<&Master> = cells
        .iter()
        .filter(|c| c.raw() < libs.cell_count())
        .map(|&c| libs.master(c))
        .collect();
    ms.sort_by(|a, b| a.name.cmp(&b.name));
    ms.dedup_by(|a, b| a.name == b.name);
    write_masters(&ms)
}

/// Writes the models of the cells `sel` selects.
///
/// # Errors
///
/// `VLG0217` when the design has no library set, `VLG0216` for a requested name that no cell of
/// the set has, and the errors of [`write_masters`].
pub fn write_models(d: &Design, sel: &Selection) -> Res<Written> {
    let Some(libs) = &d.libs else {
        return Err(Diagnostic::new(
            VLG0217,
            "the design has no library set, so there are no cells to write models of",
        ));
    };
    let ids: Vec<LibCellId> = match sel {
        Selection::All => (0..libs.cell_count()).map(LibCellId::new).collect(),
        Selection::Used => {
            let mut set: BTreeSet<u32> = BTreeSet::new();
            for i in (0..d.insts.len()).filter(|&i| *d.insts.alive.get(i)) {
                if let MasterRef::LibCell(c) = d.insts.master.get(i) {
                    set.insert(c.raw());
                }
            }
            set.into_iter().map(LibCellId::new).collect()
        }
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
        assert!(t.contains("  always @*\n    if (GATE) sc_q <= D;\n"), "{t}");
        assert!(t.contains("  assign Q = sc_q;\n"), "{t}");
        assert!(
            !t.contains(" = D;") && !t.contains("<= D;\n  assign"),
            "{t}"
        );
        // With a clear in front of the enable.
        let mut m = m;
        m.seq.as_mut().unwrap().clear = Some(tt(&[p(0)], 0b01));
        let t = body(&m);
        assert!(
            t.contains("    if (~D) sc_q <= 1'b0;\n    else if (GATE) sc_q <= D;\n"),
            "{t}"
        );
    }

    #[test]
    fn a_clock_gate_is_a_latch_and_an_and() {
        let t = body(&gate(gate_rec(GateEdge::Rising, GateTest::Absent, true)));
        assert!(t.contains("  reg sc_lat;\n"), "{t}");
        assert!(t.contains("  always @* if (!CLK) sc_lat <= GATE;\n"), "{t}");
        assert!(t.contains("  assign GCLK = CLK & sc_lat;\n"), "{t}");
        let t = body(&gate(gate_rec(
            GateEdge::Rising,
            GateTest::BeforeLatch,
            true,
        )));
        assert!(t.contains("sc_lat <= GATE | SCE;\n"), "{t}");
        assert!(t.contains("  assign GCLK = CLK & sc_lat;\n"), "{t}");
        let t = body(&gate(gate_rec(
            GateEdge::Rising,
            GateTest::AfterLatch,
            true,
        )));
        assert!(t.contains("sc_lat <= GATE;\n"), "{t}");
        assert!(t.contains("  assign GCLK = CLK & (sc_lat | SCE);\n"), "{t}");
        let t = body(&gate(gate_rec(GateEdge::Falling, GateTest::Absent, true)));
        assert!(t.contains("  always @* if (CLK) sc_lat <= GATE;\n"), "{t}");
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
        assert_eq!(err(&m).code().as_str(), "VLG0211");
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
        assert_eq!(err(&m).code().as_str(), "VLG0213");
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
        let w = write_models(&d, &Selection::Used).unwrap();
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
        assert!(write_models(&d, &Selection::Used).is_ok());
        let e = write_models(&d, &Selection::All).unwrap_err();
        assert_eq!(e.code().as_str(), "VLG0212");
        assert!(e.message.contains("cell BAD"), "{}", e.message);
    }
}
