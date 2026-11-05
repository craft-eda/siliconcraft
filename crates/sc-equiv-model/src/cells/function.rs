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
//! - `ff` \[@liberty-rm, p. 157 to 161\]: variable1 is the stored bit, variable2 the value an
//!   output may read instead (Table 11, p. 161, gives variable2 as `!next_state` while neither
//!   control is active, so it tracks the complement of variable1 outside an asynchronous
//!   override, but not necessarily during one). At the active edge of `clocked_on` variable1
//!   takes `next_state`; `next_state` may name variable1 but not variable2. `clear` and
//!   `preset` are the active values of the asynchronous controls: clear alone gives variable1
//!   0 and variable2 1, preset alone gives variable1 1 and variable2 0, both active give
//!   `clear_preset_var1` for variable1 and, when an output reads variable2,
//!   `clear_preset_var2` for variable2 (Table 10, p. 158, for the valid values; `EQV0338` for
//!   what the model cannot build, see below).
//! - `latch` \[@liberty-rm, p. 183\]: variable1 is the stored bit, variable2 its complement.
//!   The latch is transparent while `enable` is true and then takes `data_in`; `clear` and
//!   `preset` are level controls with the meaning of the `ff` group (clear active gives 0,
//!   preset active gives 1). The model [`Latch`] is transparent while `enable | clear` with data
//!   `data_in & !clear` (`enable | preset` and `data_in | preset` for a preset), which is the
//!   same stored value in every state. Refused (`EQV0342`): a missing `enable` or `data_in`,
//!   `enable_also`, both `clear` and `preset`, and a state variable read by any of the four
//!   expressions. A latch that builds is accepted by the one-clock encoder only in the
//!   standard clock gate form (`EQV0314`, `crate::clock_gate`).
//!
//! The held Liberty reference has the pages above. The edge reading is: the active edge is the
//! rising edge of the `clocked_on` expression (the `clocked_on : "CP"` example of p. 160 is a
//! rising-edge device), so `"CLK"` is a positive edge of `CLK` and `"!CLK_N"` the rising edge of
//! `!CLK_N`, which is the falling edge of `CLK_N`. Other expressions are refused.
//!
//! Clear and preset together build one asynchronous control whose value is computed from
//! `clear`, `preset` and the Liberty `clear_preset_var1`/`var2` attributes (Table 10 and Table
//! 11): the same merge that already gives a single control its asynchronous, sticky-without-a-
//! clock-edge behaviour ([`crate::seq::lower_async`]) applies to the computed value as it does
//! to a constant one. `EQV0338` (`Kind::ClearPreset`) refuses what the computation cannot build:
//! `clear_preset_var1` missing (it is always needed, since variable1 is the register's own
//! stored output); `clear_preset_var1` or (when read) `clear_preset_var2` is `N` or `T`, which
//! reads the register's own current value from inside its own override, a self-reference
//! [`crate::ir::Reg::async_rst`] cannot express; or `clear_preset_var2` missing while an output
//! reads variable2.
//!
//! After both controls release with no clock edge, variable2 keeps `clear_preset_var2` until the
//! next event. The model stores only variable1 and reads variable2 as its complement, which is
//! that held value only for (H, L) and (L, H), so a cell whose output reads variable2 with any
//! other pair is refused (`EQV0343`). A cell whose outputs read only variable1 builds for any
//! of `L`, `H` and `X`.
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
use crate::codes::{EQV0336, EQV0337, EQV0338, EQV0342, EQV0343};
use crate::ir::{
    Bit4, Bits4, DeclName, Dir, Edge, Latch, Level, Module, Node, Op, Port, Reg, RegName,
    SelectForm, Sig, SigId,
};

/// The model module of the library cell `cell`, built from its Liberty `function`,
/// `three_state`, `ff` and `latch` data.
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
/// model has no form for: a two-stage flip-flop, a `clocked_on` that is not a pin or
/// the inverse of a pin, a flip-flop without `clocked_on` or `next_state`, a `next_state` that
/// names the second state variable. `EQV0338` for a flip-flop with both `clear` and `preset`
/// whose asynchronous override value the model cannot build (see the module documentation).
/// `EQV0343` for a flip-flop with both `clear` and `preset` whose second state variable is read
/// and would have to hold its own value (see the module documentation).
/// `EQV0342` for a latch group the model has no form for (see the module documentation).
/// `EQV0336` also for a pin whose direction is not `input` or `output`.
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
            Kind::ClearPresetHold => EQV0343,
            Kind::Latch => EQV0342,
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
    ClearPresetHold,
    Latch,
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

fn latch_err<T>(why: impl Into<String>) -> Result<T, Fail> {
    Err(Fail {
        kind: Kind::Latch,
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

    fn konst_bit(&mut self, b: Bit4) -> SigId {
        self.node(Op::Const(Bits4::new(vec![b])), &[])
    }

    /// The signal of `clear_preset_var1`/`var2` named `attr` (Table 10, p. 158): `L`, `H` and
    /// `X` build; `N` (no change) and `T` (toggle) need the register's own current value from
    /// inside its own asynchronous override, which [`crate::ir::Reg::async_rst`] cannot express
    /// (a self-reference through `q`); anything else is not a value Table 10 gives.
    fn clear_preset_value(&mut self, attr: &str, raw: &str) -> Result<SigId, Fail> {
        match raw {
            "L" => Ok(self.konst(false)),
            "H" => Ok(self.konst(true)),
            "X" => Ok(self.konst_bit(Bit4::X)),
            "N" | "T" => Err(Fail {
                kind: Kind::ClearPreset,
                why: format!(
                    "has both `clear` and `preset`, and `{attr}` is `{raw}`, which reads the \
                     register's own current value from inside its own asynchronous override"
                ),
            }),
            other => Err(Fail {
                kind: Kind::ClearPreset,
                why: format!(
                    "has both `clear` and `preset`, and `{attr}` is `{other}`, not one of the \
                     values `L`, `H`, `N`, `T`, `X` Table 10 of the Liberty Reference Manual \
                     gives"
                ),
            }),
        }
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
            // The second state variable's signal is built only when an output reads it: for a
            // latch a node that reads the stored value and is not the `and` of a clock gate
            // would refuse the gate; for a flip-flop with both `clear` and `preset`, reading it
            // is what makes a missing or unbuildable `clear_preset_var2` a refusal (see the
            // module documentation).
            let inv = &seq.state.1;
            let read = logic.outputs.iter().any(|o| {
                [o.function.as_ref(), o.three_state.as_ref()]
                    .into_iter()
                    .flatten()
                    .any(|e| mentions(e, inv))
            });
            let (iq, iqn) = if seq.latch {
                b.latch(seq, read)?
            } else {
                b.flop(seq, read)?
            };
            scope.insert(seq.state.0.clone(), iq);
            if let Some(n) = iqn {
                scope.insert(seq.state.1.clone(), n);
            }
            shared.push(iq);
            shared.extend(iqn);
        }
        for (pin, name, port_sig) in outs {
            let Some(o) = logic.outputs.iter().find(|o| o.pin == pin) else {
                return function_err(format!(
                    "internal error: no logic row for output pin `{pin}`"
                ));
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

    /// The latch of the `latch` group: returns the state variable signals, the complement only
    /// when `complement` is set.
    fn latch(&mut self, seq: &SeqFn, complement: bool) -> Result<(SigId, Option<SigId>), Fail> {
        if seq.clocked_on_also {
            return latch_err("has a latch group with `enable_also`, a second enable");
        }
        let Some(enable) = &seq.clocked_on else {
            return latch_err("has a latch group without `enable`");
        };
        let Some(data) = &seq.next_state else {
            return latch_err("has a latch group without `data_in`");
        };
        if seq.clear.is_some() && seq.preset.is_some() {
            return latch_err(
                "has a latch group with both `clear` and `preset`, which the model latch \
                 does not hold",
            );
        }
        let parts = [
            ("enable", Some(enable)),
            ("data_in", Some(data)),
            ("clear", seq.clear.as_ref()),
            ("preset", seq.preset.as_ref()),
        ];
        for (what, e) in parts {
            let Some(e) = e else { continue };
            for var in [&seq.state.0, &seq.state.1] {
                if mentions(e, var) {
                    return latch_err(format!(
                        "has a latch group that reads the state variable `{var}` in `{what}`"
                    ));
                }
            }
        }
        let scope = self.env.clone();
        let mut en = self.expr(enable, &scope, "`enable`")?;
        let mut d = self.expr(data, &scope, "`data_in`")?;
        if let Some(c) = &seq.clear {
            let c = self.expr(c, &scope, "`clear`")?;
            en = self.node(Op::Or, &[en, c]);
            let nc = self.node(Op::Not, &[c]);
            d = self.node(Op::And, &[d, nc]);
        }
        if let Some(p) = &seq.preset {
            let p = self.expr(p, &scope, "`preset`")?;
            en = self.node(Op::Or, &[en, p]);
            d = self.node(Op::Or, &[d, p]);
        }
        let name = DeclName::parse(&seq.state.0).map_err(|e| Fail {
            kind: Kind::Latch,
            why: format!(
                "the state variable `{}` is not a latch name: {e}",
                seq.state.0
            ),
        })?;
        let q = self.sig();
        self.m.latches.push(Latch {
            name: RegName(vec![name]),
            en,
            en_level: Level::High,
            d,
            q,
        });
        let qn = complement.then(|| self.node(Op::Not, &[q]));
        Ok((q, qn))
    }

    /// The async control and its value: the row of Table 11 (p. 161) where `c` (`clear`) and
    /// `p` (`preset`) are both active takes `clear_preset_var1` (Table 10, p. 158) for the
    /// first state variable; where only one is active the value is 0 for clear alone and 1 for
    /// preset alone, which `p` alone already picks out: `both ? v1 : p`.
    ///
    /// The model stores only the first state variable. When an output reads the second one
    /// (`var2_read`), it is built as the complement of the first. After both controls release
    /// with no clock edge, the second keeps `clear_preset_var2` until the next event, and that
    /// equals the complement of `clear_preset_var1` only for (H, L) and (L, H); every other
    /// pair is refused with `EQV0343`.
    fn clear_preset_async(
        &mut self,
        seq: &SeqFn,
        c: SigId,
        p: SigId,
        var2_read: bool,
    ) -> Result<(SigId, Level, SigId), Fail> {
        let Some(v1_raw) = &seq.clear_preset_var1 else {
            return Err(Fail {
                kind: Kind::ClearPreset,
                why: "has both `clear` and `preset`, but `clear_preset_var1` is not given"
                    .to_owned(),
            });
        };
        let both = self.node(Op::And, &[c, p]);
        let v1 = self.clear_preset_value("clear_preset_var1", v1_raw)?;
        if var2_read {
            let Some(v2_raw) = &seq.clear_preset_var2 else {
                return Err(Fail {
                    kind: Kind::ClearPreset,
                    why: format!(
                        "has both `clear` and `preset`; an output reads the second state \
                         variable `{}`, but `clear_preset_var2` is not given",
                        seq.state.1
                    ),
                });
            };
            // Reports `N`, `T` and unknown values with the usual `EQV0338` text.
            self.clear_preset_value("clear_preset_var2", v2_raw)?;
            if !matches!((v1_raw.as_str(), v2_raw.as_str()), ("H", "L") | ("L", "H")) {
                return Err(Fail {
                    kind: Kind::ClearPresetHold,
                    why: format!(
                        "has both `clear` and `preset` and an output reads the second state \
                         variable `{}`, which must hold its own value ({v1_raw}, {v2_raw}) \
                         after both release; only (H, L) and (L, H) leave it the complement \
                         of the first state variable",
                        seq.state.1
                    ),
                });
            }
        }
        let value = self.node(
            Op::Mux {
                form: SelectForm::Cond,
            },
            &[both, v1, p],
        );
        let sel = self.node(Op::Or, &[c, p]);
        Ok((sel, Level::High, value))
    }

    /// The flip-flop of the `ff` group: returns the state variable signals. `var2_read` is
    /// whether some output function or `three_state` names the second state variable.
    fn flop(&mut self, seq: &SeqFn, var2_read: bool) -> Result<(SigId, Option<SigId>), Fail> {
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
        let async_rst = match (c, p) {
            (None, None) => None,
            (Some(c), None) => Some((c, Level::High, self.konst(false))),
            (None, Some(p)) => Some((p, Level::High, self.konst(true))),
            (Some(c), Some(p)) => Some(self.clear_preset_async(seq, c, p, var2_read)?),
        };
        let iq = q;
        scope.insert(state_var.clone(), iq);
        let ns = self.expr(next, &scope, "`next_state`")?;
        let d = ns;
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
            async_rst,
            init: None,
            q,
        });
        // Variable2 is the complement of variable1 (Table 11): a normal clocked update gives
        // `!next_state`, clear alone gives 1, preset alone gives 0, and each of those already
        // holds for `iq` itself (the register's merged output, once `crate::seq::lower_async`
        // lowers `async_rst`). With both controls active the two variables take
        // `clear_preset_var1` and `clear_preset_var2` and keep them after release until the next
        // event, so `Not(iq)` is right there only for (H, L) and (L, H); `clear_preset_async`
        // refuses every other pair when variable2 is read.
        let iqn = self.node(Op::Not, &[iq]);
        Ok((iq, Some(iqn)))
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
