//! Library cell instances (IEEE 1800-2023 23.3, instantiation of a module that has no
//! definition).
//!
//! With `--ignore-unknown-modules` slang writes an instance of a module that no source defines
//! as an `UninstantiatedDef`: the definition name, the parameter assignments and the port
//! connections by name, each with the expression the instance connects. The kind of the pin
//! (input or output) is not in the JSON; the Liberty library gives it ([`CellLib`]).
//!
//! - Without a library (none given, or one without cells) every such instance is `EQV0115`; with
//!   a library, a module it does not hold is `EQV0116`.
//! - The instance becomes an `InstTarget::Cell` of the name of the module. Each input pin that
//!   is connected reads its expression, each output pin that is connected is driven by a fresh
//!   signal (the pieces of the lvalue are driven from slices of it). A pin that the instance
//!   leaves open is not a connection of the model instance. A pin the library does not list is
//!   `EQV0148`. Positional connections and parameter overrides are `EQV0101`.
//! - An integrated clock gate of the library (`clock_gating_integrated_cell`) is split by
//!   [`CellLib::split_gate`], the function the Word IR side calls too: the clock, enable, test
//!   enable and gated clock pins become a [`ClockGate`] (a missing test pin is the constant 0)
//!   and every other pin stays on a cell instance of the same name only when one of them is
//!   neither the enable nor the test enable
//!   ([`sc_equiv_model::cells::GateSplit::keeps_instance`]); otherwise the gate node is
//!   the whole cell and the miter compares its enable through the registers it clocks.
//!
//! Cost: one library lookup, one expression mapping per connected input and one lvalue per
//! connected output; `O(pins)` per instance.

use sc_api::coverage::Construct;
use sc_api::diag::Diagnostic;
use sc_equiv_model::cells::CellLib;
use sc_equiv_model::ir::{Bit4, Bits4, CellTarget, ClockGate, Conn, Dir, Inst, InstTarget, Op};

use crate::ast::{Node, Value};
use crate::codes::{EQV0101, EQV0104, EQV0115, EQV0116, EQV0139, EQV0148, EQV0149, EQV0150};
use crate::map::expr::{LvPart, map_expr};
use crate::map::hier::BodyMap;

type R<T> = Result<T, Vec<Diagnostic>>;

/// The slang kinds this module maps, as `Supported` rows (context: the enum, name: the value).
pub const SUPPORTED: &[Construct] = sc_api::construct_table! {
    Supported("SymbolKind", "an instance of a library cell: a module no source defines, with the pin directions of the Liberty library, 23.3"; "UninstantiatedDef");
};

fn one(d: Diagnostic) -> Vec<Diagnostic> {
    vec![d]
}

fn unsupported(n: &Node, why: &str) -> Vec<Diagnostic> {
    one(Diagnostic::new(
        EQV0101,
        format!(
            "slang construct `{}::{}` is not supported by the equivalence RTL mapping: {why}",
            n.context, n.kind
        ),
    )
    .with_payload(crate::ast::at_payload(n)))
}

fn malformed(n: &Node, key: &str) -> Vec<Diagnostic> {
    one(Diagnostic::new(
        EQV0104,
        format!(
            "node `{}::{}` lacks the member `{key}` in the form the serializer writes",
            n.context, n.kind
        ),
    )
    .with_payload(crate::ast::at_payload(n)))
}

/// Maps an instance of a module the compilation does not define (an `UninstantiatedDef`) into
/// `bm`, as an instance of a library cell. `name` is the instance name with the generate scopes
/// in front.
///
/// # Errors
///
/// `EQV0115` without a library, `EQV0116` for a module the library does not hold, `EQV0148` for
/// a pin the library does not list, `EQV0101` for a positional connection or a parameter
/// override, and the errors of the connected expressions.
#[allow(
    clippy::too_many_lines,
    reason = "one pass over the pins, then the gate or cell"
)]
pub fn map_cell_inst(
    bm: &mut BodyMap<'_>,
    inst: &Node,
    name: &str,
    cells: Option<&CellLib>,
) -> R<()> {
    let ast = bm.ctx.ast;
    let Some(Value::Str(def)) = inst.get("definitionName") else {
        return Err(malformed(inst, "definitionName"));
    };
    let lib = match cells {
        Some(l) if !l.is_empty() => l,
        _ => {
            return Err(one(Diagnostic::new(
                EQV0115,
                format!(
                    "instance `{name}` of `{def}`: the module has no definition and no Liberty \
                     library was given"
                ),
            )));
        }
    };
    let Some(info) = lib.get(def) else {
        return Err(one(Diagnostic::new(
            EQV0116,
            format!(
                "instance `{name}` of `{def}`: the module has no definition and the Liberty \
                 library does not hold a cell of that name"
            ),
        )));
    };
    match inst.get("parameters") {
        None | Some(Value::Null) => {}
        Some(Value::List(l)) if l.is_empty() => {}
        Some(Value::List(_)) => {
            return Err(unsupported(inst, "a parameter override on a library cell"));
        }
        Some(_) => return Err(malformed(inst, "parameters")),
    }
    let port_list: &[Value] = match inst.get("ports") {
        None | Some(Value::Null) => &[],
        Some(Value::List(l)) => l,
        Some(_) => return Err(malformed(inst, "ports")),
    };
    let mut conns: Vec<Conn> = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for p in port_list {
        let Value::Obj(fields) = p else {
            return Err(malformed(inst, "ports"));
        };
        let field = |k: &str| fields.iter().find(|(n, _)| n == k).map(|(_, v)| v);
        let pin = match field("name") {
            Some(Value::Str(s)) if !s.is_empty() => s.as_str(),
            _ => {
                return Err(unsupported(
                    inst,
                    "a positional or wildcard connection on a library cell",
                ));
            }
        };
        if !seen.insert(pin) {
            return Err(one(Diagnostic::new(
                EQV0150,
                format!("instance `{name}` of `{def}` connects the pin `{pin}` more than once"),
            )));
        }
        let Some((_, dir)) = info.pins.iter().find(|(n, _)| n == pin) else {
            return Err(one(Diagnostic::new(
                EQV0148,
                format!(
                    "instance `{name}` of `{def}` connects the pin `{pin}`, which the Liberty \
                     library does not list as an input or output of the cell"
                ),
            )));
        };
        let expr = match field("expr") {
            Some(Value::Node(e)) => Some(*e),
            None | Some(Value::Null) => None,
            Some(_) => return Err(malformed(inst, "ports")),
        };
        let Some(e) = expr else { continue };
        let en = ast.node(e).map_err(one)?;
        match dir {
            Dir::In => {
                let sig = map_expr(&mut bm.ctx, en)?;
                conns.push(Conn {
                    port: pin.to_owned(),
                    dir: Dir::In,
                    sig,
                });
            }
            Dir::Out => {
                let lv = bm.ctx.lvalue_parts(en)?;
                let total: u32 = lv.iter().map(|p| p.width).sum();
                let sig = bm.ctx.new_sig(total)?;
                drive_parts(bm, sig, &lv)?;
                conns.push(Conn {
                    port: pin.to_owned(),
                    dir: Dir::Out,
                    sig,
                });
            }
        }
    }
    let target = InstTarget::Cell(CellTarget::new(def));
    if info.clock_gate.is_some() {
        // A gate output that the instance leaves open still gates a clock.
        let gate = info.clock_gate.as_ref().map(|g| g.out.clone());
        if let Some(out) = gate
            && !conns.iter().any(|c| c.port == out && c.dir == Dir::Out)
        {
            let sig = bm.ctx.new_sig(1)?;
            conns.push(Conn {
                port: out,
                dir: Dir::Out,
                sig,
            });
        }
        let g = lib.split_gate(def, &conns).map_err(|why| {
            one(Diagnostic::new(
                EQV0149,
                format!("instance `{name}` of `{def}`: {why}"),
            ))
        })?;
        let te = match g.te {
            Some(te) => te,
            None => bm.ctx.constant(Bits4::repeat(Bit4::Zero, 1))?,
        };
        bm.ctx.module.clock_gates.push(ClockGate {
            clk: g.clk,
            en: g.en,
            te,
            gclk: g.gclk,
        });
        if g.keeps_instance() {
            bm.ctx.module.insts.push(Inst {
                name: name.to_owned(),
                target,
                conns: g.rest,
            });
        }
        return Ok(());
    }
    bm.ctx.module.insts.push(Inst {
        name: name.to_owned(),
        target,
        conns,
    });
    Ok(())
}

/// Drives the symbols of `parts` (most significant first) from slices of `s`.
fn drive_parts(bm: &mut BodyMap<'_>, s: sc_equiv_model::ir::SigId, parts: &[LvPart]) -> R<()> {
    let total: u32 = parts.iter().map(|p| p.width).sum();
    if bm.ctx.width(s) != total {
        return Err(one(Diagnostic::new(
            EQV0139,
            "an output connection and its signal differ in width",
        )));
    }
    let mut hi = total;
    for p in parts {
        hi -= p.width;
        let sig = if parts.len() == 1 {
            s
        } else {
            bm.ctx.emit(
                Op::Slice {
                    lo: hi,
                    width: p.width,
                },
                &[s],
                p.width,
            )?
        };
        bm.drive(p.symbol, p.lo, p.width, sig)?;
    }
    Ok(())
}
