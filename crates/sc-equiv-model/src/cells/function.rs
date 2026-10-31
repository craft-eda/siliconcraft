//! Library cells blasted into model modules.
//!
//! [`functional_module`] builds one [`Module`] from the Liberty data of a cell: a port for each
//! input and output pin, a combinational node tree for each `function`, an [`Op::Tristate`] for
//! an output with `three_state`, and a [`Reg`] for an `ff` group. The meaning is the Liberty
//! Reference Manual R-2020.09, not any tool's reading of it; the pages used are:
//!
//! - `function` \[@liberty-rm, p. 248\]: the operators are `'` and `!` (not), `^` (xor), `*`,
//!   `&` and a space (and), `+` and `|` (or), and the constants `0` and `1`; inversion binds
//!   first, then xor, then and, then or. `sc_io::liberty::expr::parse` reads the string, so
//!   the precedence is the reader's. The expression names input pins and, in an output
//!   function, the two state variables of the `ff` group.
//! - `three_state` \[@liberty-rm, p. 280\]: the condition that puts the pin in the high
//!   impedance state, so the driver is enabled while it is false: `Op::Tristate { en: !cond,
//!   d: function }`.
//! - `ff` \[@liberty-rm, p. 157 to 161\]: variable1 is the stored bit (the non-inverting
//!   output), variable2 its complement. At the active edge of `clocked_on` variable1 takes
//!   `next_state`; `next_state` may name variable1 but not variable2. `clear` and `preset`
//!   are the active values of the asynchronous controls (Table 11, p. 161): clear active
//!   gives 0, preset active gives 1, both active give `clear_preset_var1` for variable1 and
//!   `clear_preset_var2` for variable2.
//! - `latch` \[@liberty-rm, p. 183\] is not blasted: the checker accepts a latch only as the
//!   integrated clock gate, which [`CellLib::split_gate`] takes apart.
//!
//! The held Liberty reference has the pages above. The edge reading is: the active edge is the
//! rising edge of the `clocked_on` expression (the `clocked_on : "CP"` example of p. 160 is a
//! rising-edge device), so `"CLK"` is a positive edge of `CLK` and `"!CLK_N"` the rising edge of
//! `!CLK_N`, which is the falling edge of `CLK_N`. Other expressions are refused.
//!
//! Clear and preset together. The model register has one asynchronous control with a constant
//! value, so a flip-flop with both is built from one register `R` and two gates. With
//! `v` = `clear_preset_var1` (`H` or `L`, and `clear_preset_var2` its complement),
//! `c` = `clear` and `p` = `preset`: `c_e` is `c & !p` when `v` is `H` and `c` when it is `L`;
//! `p_e` is `p` when `v` is `H` and `p & !c` when it is `L`. `R` has the asynchronous reset
//! `c_e` to 0 and the data `next_state | p_e`; the state variable is `R.q | p_e`. This is the
//! Table 11 behaviour: clear alone gives 0, preset alone gives 1, both give `v`; and it matches
//! the register rules of the model, where an asynchronous control acts in its own step and the
//! stored value takes it at the same step.
//!
//! x propagates by the operator rules of the model: the gold side (`Dual`) and the
//! implementation side (`Two`) read the same module.
//!
//! Cost: a module has one signal and one node per node of the function trees plus a constant
//! number for the ports and the register; building it reads each expression once. A
//! [`ModuleCache`] builds a cell once for the whole run, so an instance costs one lookup and
//! the module is shared, never rebuilt per instance.

use std::collections::BTreeMap;

use sc_api::diag::Diagnostic;
use sc_io::liberty::expr::Expr;

use super::{CellInfo, CellLib, CellLogic, SeqFn};
use crate::codes::{EQV0336, EQV0337, EQV0338};
use crate::ir::{
    Bits4, DeclName, Dir, Edge, Level, Module, Node, Op, Port, Reg, RegName, Sig, SigId,
};

/// The model module of the library cell `cell`, built from its Liberty `function`,
/// `three_state` and `ff` data.
///
/// The module is named like the cell; its ports are the input and output pins, one bit each.
/// `Ok(None)` for a cell that needs no module: a cell without any output function (a filler, a
/// tap or a decap) and an integrated clock gate (an instance of it is taken apart by
/// [`CellLib::split_gate`]). A library that did not come from a Liberty file has no function
/// data, so every cell gives `None`.
///
/// # Errors
///
/// `EQV0336` when the library has no cell `cell`, the cell has a function that does not parse,
/// a bus, a state table, a `function` that names a pin the cell does not have, or an output
/// pin without a `function` next to outputs with one. `EQV0337` for a sequential element the
/// model has no form for: a latch, a two-stage flip-flop, a `clocked_on` that is not a pin or
/// the inverse of a pin, a flip-flop without `clocked_on` or `next_state`, a `next_state` that
/// names the second state variable. `EQV0338` for a flip-flop with `clear` and `preset` whose
/// `clear_preset_var1` is missing or not `L` or `H`, or whose `clear_preset_var2` is not the
/// complement of it.
pub fn functional_module(lib: &CellLib, cell: &str) -> Result<Option<Module>, Vec<Diagnostic>> {
    let Some(info) = lib.get(cell) else {
        return Err(vec![Diagnostic::new(
            EQV0336,
            format!("the library has no cell `{cell}`"),
        )]);
    };
    let Some(logic) = lib.logic(cell) else {
        return Ok(None);
    };
    if info.clock_gate.is_some() {
        return Ok(None);
    }
    if let Some(why) = &logic.problem {
        return Err(vec![Diagnostic::new(
            EQV0336,
            format!("the cell `{cell}`: {why}"),
        )]);
    }
    if logic.outputs.iter().all(|o| o.function.is_none()) {
        return Ok(None);
    }
    Build::run(info, logic).map(Some).map_err(|f| {
        let code = match f.kind {
            Kind::Function => EQV0336,
            Kind::Seq => EQV0337,
            Kind::ClearPreset => EQV0338,
        };
        vec![Diagnostic::new(
            code,
            format!("the cell `{cell}`: {}", f.why),
        )]
    })
}

/// The modules of the cells of one library, each built once.
///
/// `get` builds the module of a cell the first time it is asked for and returns the same one
/// afterwards, also when the build failed; a run with millions of instances of a few hundred
/// cells builds a few hundred modules.
#[derive(Debug)]
pub struct ModuleCache<'a> {
    lib: &'a CellLib,
    built: BTreeMap<String, Result<Option<Module>, Vec<Diagnostic>>>,
}

impl<'a> ModuleCache<'a> {
    /// An empty cache over `lib`.
    #[must_use]
    pub fn new(lib: &'a CellLib) -> ModuleCache<'a> {
        ModuleCache {
            lib,
            built: BTreeMap::new(),
        }
    }

    /// The module of `cell` as [`functional_module`] gives it. Cost: `O(log cells)` after the
    /// first call for a cell.
    ///
    /// # Errors
    ///
    /// As [`functional_module`].
    pub fn get(&mut self, cell: &str) -> Result<Option<&Module>, &[Diagnostic]> {
        if !self.built.contains_key(cell) {
            self.built
                .insert(cell.to_owned(), functional_module(self.lib, cell));
        }
        match &self.built[cell] {
            Ok(m) => Ok(m.as_ref()),
            Err(d) => Err(d),
        }
    }

    /// The number of cells built so far (errors included).
    #[must_use]
    pub fn built(&self) -> usize {
        self.built.len()
    }
}

#[derive(Clone, Copy)]
enum Kind {
    Function,
    Seq,
    ClearPreset,
}

struct Fail {
    kind: Kind,
    why: String,
}

fn function_err<T>(why: impl Into<String>) -> Result<T, Fail> {
    Err(Fail {
        kind: Kind::Function,
        why: why.into(),
    })
}

fn seq_err<T>(why: impl Into<String>) -> Result<T, Fail> {
    Err(Fail {
        kind: Kind::Seq,
        why: why.into(),
    })
}

struct Build {
    m: Module,
    /// The input pins and, once known, the state variables, by name.
    env: BTreeMap<String, SigId>,
}

impl Build {
    fn sig(&mut self) -> SigId {
        self.m.sigs.push(Sig {
            width: 1,
            name: None,
        });
        SigId(u32::try_from(self.m.sigs.len() - 1).unwrap_or(u32::MAX))
    }

    fn node(&mut self, op: Op, args: &[SigId]) -> SigId {
        let out = self.sig();
        self.m.nodes.push(Node {
            op,
            args: args.to_vec(),
            out,
        });
        out
    }

    fn konst(&mut self, v: bool) -> SigId {
        self.node(Op::Const(Bits4::from_u64(1, u64::from(v))), &[])
    }

    /// The signal of `e`, reading the names in `scope` (a map from name to signal). The depth
    /// of an expression is bounded by the Liberty reader.
    fn expr(
        &mut self,
        e: &Expr,
        scope: &BTreeMap<String, SigId>,
        what: &str,
    ) -> Result<SigId, Fail> {
        Ok(match e {
            Expr::Const(v) => self.konst(*v),
            Expr::Var(n) => match scope.get(n) {
                Some(s) => *s,
                None => {
                    return function_err(format!(
                        "{what} names `{n}`, which is not an input pin or a state variable it may read"
                    ));
                }
            },
            Expr::Not(a) => {
                let a = self.expr(a, scope, what)?;
                self.node(Op::Not, &[a])
            }
            Expr::And(a, b) => self.bin(Op::And, a, b, scope, what)?,
            Expr::Or(a, b) => self.bin(Op::Or, a, b, scope, what)?,
            Expr::Xor(a, b) => self.bin(Op::Xor, a, b, scope, what)?,
        })
    }

    fn bin(
        &mut self,
        op: Op,
        a: &Expr,
        b: &Expr,
        scope: &BTreeMap<String, SigId>,
        what: &str,
    ) -> Result<SigId, Fail> {
        let a = self.expr(a, scope, what)?;
        let b = self.expr(b, scope, what)?;
        Ok(self.node(op, &[a, b]))
    }

    fn run(info: &CellInfo, logic: &CellLogic) -> Result<Module, Fail> {
        let mut b = Build {
            m: Module {
                name: info.name.clone(),
                ports: Vec::new(),
                sigs: Vec::new(),
                nodes: Vec::new(),
                regs: Vec::new(),
                latches: Vec::new(),
                clock_gates: Vec::new(),
                insts: Vec::new(),
            },
            env: BTreeMap::new(),
        };
        let port_name = |n: &str| {
            DeclName::parse(n).map_err(|e| Fail {
                kind: Kind::Function,
                why: format!("the pin name `{n}` is not a port name: {e}"),
            })
        };
        let mut outs = Vec::new();
        for (pin, dir) in &info.pins {
            let sig = b.sig();
            let name = port_name(pin)?;
            match dir {
                Dir::In => {
                    b.m.ports.push(Port {
                        name,
                        dir: Dir::In,
                        sig,
                    });
                    b.env.insert(pin.clone(), sig);
                }
                Dir::Out => outs.push((pin.clone(), name, sig)),
            }
        }
        let mut scope = b.env.clone();
        let mut shared = Vec::new();
        if let Some(seq) = &logic.seq {
            let (iq, iqn) = b.flop(seq)?;
            scope.insert(seq.state.0.clone(), iq);
            if let Some(n) = iqn {
                scope.insert(seq.state.1.clone(), n);
            }
            shared.push(iq);
            shared.extend(iqn);
        }
        for (pin, name, port_sig) in outs {
            let Some(o) = logic.outputs.iter().find(|o| o.pin == pin) else {
                continue;
            };
            let Some(f) = &o.function else {
                return function_err(format!("the output pin `{pin}` has no function"));
            };
            let what = format!("the function of pin `{pin}`");
            let value = b.expr(f, &scope, &what)?;
            // A function that is only a name reads a signal that something else drives (an
            // input port or a state variable): copy it, so each port has a signal of its own.
            let value = if shared.contains(&value) || b.env.values().any(|s| *s == value) {
                b.node(Op::Slice { lo: 0, width: 1 }, &[value])
            } else {
                value
            };
            let driven = if let Some(t) = &o.three_state {
                let ts = b.expr(t, &scope, &format!("the three_state of pin `{pin}`"))?;
                let en = b.node(Op::Not, &[ts]);
                b.m.nodes.push(Node {
                    op: Op::Tristate { en, d: value },
                    args: Vec::new(),
                    out: port_sig,
                });
                None
            } else {
                Some(value)
            };
            if let Some(v) = driven {
                // The port signal was allocated with the pins; make the last node drive it.
                b.drive(v, port_sig);
            }
            b.m.ports.push(Port {
                name,
                dir: Dir::Out,
                sig: port_sig,
            });
        }
        Ok(b.m)
    }

    /// Makes the node that computes `value` drive `port_sig` instead; `value` is then unused.
    fn drive(&mut self, value: SigId, port_sig: SigId) {
        if let Some(n) = self.m.nodes.iter_mut().rev().find(|n| n.out == value) {
            n.out = port_sig;
            // The old signal stays in the table, unused.
        }
    }

    /// The flip-flop of the `ff` group: returns the state variable signals.
    fn flop(&mut self, seq: &SeqFn) -> Result<(SigId, Option<SigId>), Fail> {
        if seq.latch {
            return seq_err(
                "has a latch group, which the checker accepts only as an integrated clock gate",
            );
        }
        if seq.clocked_on_also {
            return seq_err("has `clocked_on_also`, a two-stage flip-flop with a slave clock");
        }
        let Some(clk_expr) = &seq.clocked_on else {
            return seq_err("has an ff group without `clocked_on`");
        };
        let Some(next) = &seq.next_state else {
            return seq_err("has an ff group without `next_state`");
        };
        let (edge, clk_pin) = match clk_expr {
            Expr::Var(p) => (Edge::Pos, p),
            Expr::Not(a) => match &**a {
                Expr::Var(p) => (Edge::Neg, p),
                _ => {
                    return seq_err("has a `clocked_on` that is not a pin or the inverse of a pin");
                }
            },
            _ => return seq_err("has a `clocked_on` that is not a pin or the inverse of a pin"),
        };
        let Some(&clk) = self.env.get(clk_pin) else {
            return seq_err(format!(
                "has a `clocked_on` that names `{clk_pin}`, not an input pin"
            ));
        };
        let q = self.sig();
        let (state_var, inv_var) = (&seq.state.0, &seq.state.1);
        let mut scope = self.env.clone();
        let refs_iqn = |e: &Expr| mentions(e, inv_var);
        if [Some(next), seq.clear.as_ref(), seq.preset.as_ref()]
            .into_iter()
            .flatten()
            .any(refs_iqn)
        {
            return seq_err(format!(
                "reads the second state variable `{inv_var}` in `next_state`, `clear` or `preset`"
            ));
        }
        let c = match &seq.clear {
            Some(e) => Some(self.expr(e, &scope, "`clear`")?),
            None => None,
        };
        let p = match &seq.preset {
            Some(e) => Some(self.expr(e, &scope, "`preset`")?),
            None => None,
        };
        let zero = Bits4::from_u64(1, 0);
        let one = Bits4::from_u64(1, 1);
        // The state variable and the controls of the register.
        let (iq, d_extra, async_rst) = match (c, p) {
            (None, None) => (q, None, None),
            (Some(c), None) => (q, None, Some((c, zero))),
            (None, Some(p)) => (q, None, Some((p, one))),
            (Some(c), Some(p)) => {
                let high = Self::clear_preset(seq)?;
                let np = self.node(Op::Not, &[p]);
                let nc = self.node(Op::Not, &[c]);
                let (c_e, p_e) = if high {
                    (self.node(Op::And, &[c, np]), p)
                } else {
                    (c, self.node(Op::And, &[p, nc]))
                };
                let iq = self.node(Op::Or, &[q, p_e]);
                (iq, Some(p_e), Some((c_e, zero)))
            }
        };
        scope.insert(state_var.clone(), iq);
        let ns = self.expr(next, &scope, "`next_state`")?;
        let d = match d_extra {
            Some(p_e) => self.node(Op::Or, &[ns, p_e]),
            None => ns,
        };
        let name = DeclName::parse(state_var).map_err(|e| Fail {
            kind: Kind::Seq,
            why: format!("the state variable `{state_var}` is not a register name: {e}"),
        })?;
        self.m.regs.push(Reg {
            name: RegName(vec![name]),
            clk,
            edge,
            d,
            en: None,
            sync_rst: None,
            async_rst: async_rst.map(|(s, v)| (s, Level::High, v)),
            init: None,
            q,
        });
        let iqn = self.node(Op::Not, &[iq]);
        Ok((iq, Some(iqn)))
    }

    /// Whether the cell with both `clear` and `preset` sets variable1 to 1 when both are
    /// active (`H`), or to 0 (`L`).
    fn clear_preset(seq: &SeqFn) -> Result<bool, Fail> {
        let bad = |why: String| {
            Err(Fail {
                kind: Kind::ClearPreset,
                why,
            })
        };
        let level = |v: &str| match v.trim() {
            "H" => Some(true),
            "L" => Some(false),
            _ => None,
        };
        let Some(v1) = &seq.clear_preset_var1 else {
            return bad("has `clear` and `preset` but no `clear_preset_var1`".to_owned());
        };
        let Some(h1) = level(v1) else {
            return bad(format!(
                "has `clear_preset_var1 : {v1}`; the model takes `H` or `L` (not `N`, `T` or `X`)"
            ));
        };
        if let Some(v2) = &seq.clear_preset_var2 {
            match level(v2) {
                Some(h2) if h2 != h1 => {}
                _ => {
                    return bad(format!(
                        "has `clear_preset_var2 : {v2}`, which is not the complement of \
                         `clear_preset_var1 : {v1}`"
                    ));
                }
            }
        }
        Ok(h1)
    }
}

/// Whether `e` names the variable `name`.
fn mentions(e: &Expr, name: &str) -> bool {
    match e {
        Expr::Const(_) => false,
        Expr::Var(n) => n == name,
        Expr::Not(a) => mentions(a, name),
        Expr::And(a, b) | Expr::Or(a, b) | Expr::Xor(a, b) => {
            mentions(a, name) || mentions(b, name)
        }
    }
}
