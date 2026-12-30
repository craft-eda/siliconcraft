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
//!   `EQV0148`. Positional connections and parameter overrides are `EQV0101`. An `inout` pin of
//!   the cell, an input pin that reads wire bits (a load) and an output pin that drives them
//!   are wire members, see [`crate::map::wires`].
//! - An integrated clock gate of the library (`clock_gating_integrated_cell`) is split by
//!   [`CellLib::split_gate`], the function the Word IR side calls too: the clock, enable, test
//!   enable and gated clock pins become a [`ClockGate`] (a missing test pin is the constant 0)
//!   and every other pin stays on a cell instance of the same name only when one of them is
//!   neither the enable nor the test enable
//!   ([`sc_equiv_model::cells::GateSplit::keeps_instance`]); otherwise the gate node is
//!   the whole cell and the miter compares its enable through the registers it clocks.
//!
//! - A module that a black-box entry names ([`CellLib::with_black_boxes`], the `black_boxes` of
//!   `equiv.netlist`) is not mapped: each instance is an `InstTarget::Cell` of the entry, in the
//!   scope of the instance, with the connections of the instance. Without a match of its
//!   parameters such an instance is `EQV0195`.
//!
//! Cost: one library lookup, one expression mapping per connected input and one lvalue per
//! connected output; `O(pins)` per instance.

use sc_api::coverage::Construct;
use sc_api::diag::Diagnostic;
use sc_equiv_model::cells::{BlackBoxEntry, CellLib};
use sc_equiv_model::codes::{EQV0347, EQV0349};
use sc_equiv_model::ir::{Bit4, Bits4, ClockGate, Conn, Dir, Inst, InstTarget, Op};

use crate::ast::{Node, Value};
use crate::codes::{
    EQV0101, EQV0104, EQV0115, EQV0116, EQV0139, EQV0148, EQV0149, EQV0150, EQV0195, EQV0196,
};
use crate::map::expr::{LvPart, map_expr};
use crate::map::hier::BodyMap;
use crate::map::wires;

type R<T> = Result<T, Vec<Diagnostic>>;

/// The slang kinds this module maps, as `Supported` rows (context: the enum, name: the value).
pub const SUPPORTED: &[Construct] = sc_api::construct_table! {
    Supported("SymbolKind", "an instance of a library cell: a module no source defines, with the pin directions of the Liberty library, 23.3; a name with `/` is refused with EQV0353"; "UninstantiatedDef");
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
    let mut pending: Vec<(wires::Role, String, Vec<LvPart>)> = Vec::new();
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
        // `.pin()` connects nothing (IEEE 1800-2023 23.3.2.2), as a pin that is not listed.
        let open = match field("expr") {
            Some(Value::Node(e)) => ast.node(*e).map_err(one)?.kind == "EmptyArgument",
            _ => false,
        };
        if info.inouts.iter().any(|n| n == pin) {
            // A wire pin: members of the wire, no connection.
            if let Some(Value::Node(e)) = field("expr")
                && !open
            {
                let en = ast.node(*e).map_err(one)?;
                let what = format!("instance `{name}` of `{def}`, pin `{pin}`");
                let parts = wires::parts(&mut bm.ctx, en, &what, true)?;
                pending.push((wires::Role::Pin, pin.to_owned(), parts));
            }
            continue;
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
            _ if open => None,
            Some(Value::Node(e)) => Some(*e),
            None | Some(Value::Null) => None,
            Some(_) => return Err(malformed(inst, "ports")),
        };
        let Some(e) = expr else { continue };
        let en = ast.node(e).map_err(one)?;
        if wires::touches(&bm.ctx, en) {
            let what = format!("instance `{name}` of `{def}`, pin `{pin}`");
            let parts = wires::parts(&mut bm.ctx, en, &what, true)?;
            let total: u32 = parts.iter().map(|p| p.width).sum();
            check_width(lib, def, pin, name, total)?;
            match dir {
                // A load is no observation point of the logic check: no connection.
                Dir::In => pending.push((wires::Role::Load, pin.to_owned(), parts)),
                // A driver stays a free input of the check.
                Dir::Out => {
                    let sig = bm.ctx.new_sig(total)?;
                    conns.push(Conn {
                        port: pin.to_owned(),
                        dir: Dir::Out,
                        sig,
                    });
                    pending.push((wires::Role::Drive, pin.to_owned(), parts));
                }
            }
            continue;
        }
        match dir {
            Dir::In => {
                let sig = map_expr(&mut bm.ctx, en)?;
                check_width(lib, def, pin, name, bm.ctx.width(sig))?;
                conns.push(Conn {
                    port: pin.to_owned(),
                    dir: Dir::In,
                    sig,
                });
            }
            Dir::Out => {
                let lv = bm.ctx.lvalue_parts(en)?;
                let total: u32 = lv.iter().map(|p| p.width).sum();
                check_width(lib, def, pin, name, total)?;
                let sig = bm.ctx.new_sig(total)?;
                drive_parts(bm, sig, &lv).map_err(|d| crate::ast::place_unplaced(en, d))?;
                conns.push(Conn {
                    port: pin.to_owned(),
                    dir: Dir::Out,
                    sig,
                });
            }
        }
    }
    let target = InstTarget::Cell(lib.target(def));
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
                name: sc_equiv_model::ir::gold_inst_name(name).map_err(one)?,
                target,
                conns: g.rest,
            });
        }
        return Ok(());
    }
    let at = bm.ctx.module.insts.len();
    bm.ctx.module.insts.push(Inst {
        name: sc_equiv_model::ir::gold_inst_name(name).map_err(one)?,
        target,
        conns,
    });
    for (role, pin, parts) in &pending {
        wires::add(&mut bm.ctx, at, *role, pin, parts);
    }
    Ok(())
}

/// Refuses a connection of `got` bits on the pin `pin` of the cell `cell` when the library gives
/// the pin another width (`EQV0196`), a bus that does not run down to bit 0 (`EQV0347`) or a bus
/// whose type does not number its members (`EQV0349`). A pin
/// the library does not describe is left to the pairing of the cells.
fn check_width(lib: &CellLib, cell: &str, pin: &str, inst: &str, got: u32) -> R<()> {
    let shape = match lib.pin_shape(cell, pin) {
        None => return Ok(()),
        Some(Ok(shape)) => shape,
        Some(Err(why)) => {
            return Err(one(Diagnostic::new(
                EQV0349,
                format!("instance `{inst}` of `{cell}`, pin `{pin}`: {why}"),
            )));
        }
    };
    if !shape.runs_down {
        return Err(one(Diagnostic::new(
            EQV0347,
            format!(
                "instance `{inst}` of `{cell}`, pin `{pin}`: the bus of the cell does not run \
                 down to bit 0"
            ),
        )));
    }
    if shape.width != got {
        return Err(one(Diagnostic::new(
            EQV0196,
            format!(
                "instance `{inst}` of `{cell}`, pin `{pin}`: the pin has {} bits and the \
                 connection {got}",
                shape.width
            ),
        )));
    }
    Ok(())
}

/// The position of the black-box entry of the instance `inst`: `None` when no entry names its
/// definition.
///
/// # Errors
/// `EQV0195` when entries name the definition but none matches the parameters or several match.
pub(crate) fn black_box_entry(
    ast: &crate::ast::Ast,
    lib: Option<&CellLib>,
    inst: &Node,
) -> R<Option<usize>> {
    let Some(lib) = lib.filter(|l| !l.black_boxes().is_empty()) else {
        return Ok(None);
    };
    let body = match inst.get("body") {
        Some(Value::Node(id)) => *id,
        Some(Value::Link(l)) => ast.target(l).map_err(one)?,
        _ => return Err(malformed(inst, "body")),
    };
    let body = ast.node(body).map_err(one)?;
    let Some(Value::Link(def)) = body.get("definition") else {
        return Err(malformed(body, "definition"));
    };
    let def = ast.node(ast.target(def).map_err(one)?).map_err(one)?;
    if !lib.black_boxes().iter().any(|b| b.module == def.name) {
        return Ok(None);
    }
    let mut params = Vec::new();
    if let Some(Value::List(members)) = body.get("members") {
        for m in members {
            let Value::Node(id) = m else {
                return Err(malformed(body, "members"));
            };
            let n = ast.node(*id).map_err(one)?;
            if n.kind == "Parameter" && matches!(n.get("isLocal"), Some(Value::Bool(false))) {
                let Some(Value::Const(v)) = n.get("value") else {
                    return Err(malformed(n, "value"));
                };
                params.push((n.name.clone(), v.clone()));
            }
        }
    }
    let found: Vec<usize> = lib
        .black_boxes()
        .iter()
        .enumerate()
        .filter(|(_, b)| b.module == def.name && b.matches(&params))
        .map(|(k, _)| k)
        .collect();
    let text = || {
        params
            .iter()
            .map(|(n, v)| format!("{n}={v}"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    match found.as_slice() {
        [entry] => Ok(Some(*entry)),
        [] => Err(one(Diagnostic::new(
            EQV0195,
            format!(
                "instance `{}` of `{}`: black-box entries name the module, but none matches its parameters: {}",
                inst.name,
                def.name,
                text()
            ),
        ))),
        more => Err(one(Diagnostic::new(
            EQV0195,
            format!(
                "instance `{}` of `{}`: {} black-box entries match its parameters: {}",
                inst.name,
                def.name,
                more.len(),
                text()
            ),
        ))),
    }
}

/// Maps an instance of a module that `entry` makes a library cell into `bm`, in the scope of the
/// instance, as the synthesis frontend does on its side: the instance `name` is the cell, with
/// the connections of the instance.
///
/// # Errors
/// `EQV0198` for an inout connection that is not made of inout ports, `EQV0196` and `EQV0347` for a connection that does not fit its
/// pin, and the errors of the connected expressions.
#[allow(
    clippy::too_many_lines,
    reason = "one pass over the connections: wire pins, loads, drivers, inputs and outputs"
)]
pub(crate) fn map_black_box_inst(
    bm: &mut BodyMap<'_>,
    inst: &Node,
    name: &str,
    lib: &CellLib,
    entry: &BlackBoxEntry,
) -> R<()> {
    let ast = bm.ctx.ast;
    let list: &[Value] = match inst.get("connections") {
        None | Some(Value::Null) => &[],
        Some(Value::List(l)) => l,
        Some(_) => return Err(malformed(inst, "connections")),
    };
    let mut conns: Vec<Conn> = Vec::new();
    let mut pending: Vec<(wires::Role, String, Vec<LvPart>)> = Vec::new();
    for c in list {
        let Value::Obj(fields) = c else {
            return Err(malformed(inst, "connections"));
        };
        let field = |k: &str| fields.iter().find(|(n, _)| n == k).map(|(_, v)| v);
        let Some(Value::Node(pid)) = field("port") else {
            return Err(malformed(inst, "connections"));
        };
        let port = ast.node(*pid).map_err(one)?;
        if matches!(port.get("direction"), Some(Value::Str(d)) if d == "InOut") {
            // A wire pin: members of the wire, no connection.
            if let Some(Value::Node(e)) = field("expr") {
                let en = ast.node(*e).map_err(one)?;
                let what = format!("instance `{name}` of `{}`, pin `{}`", entry.cell, port.name);
                let parts = wires::parts(&mut bm.ctx, en, &what, true)?;
                pending.push((wires::Role::Pin, port.name.clone(), parts));
            }
            continue;
        }
        let input = match port.get("direction") {
            Some(Value::Str(d)) if d == "In" => true,
            Some(Value::Str(d)) if d == "Out" => false,
            Some(Value::Str(_)) => {
                return Err(unsupported(
                    port,
                    "a port of a black-box module that is neither an input nor an output",
                ));
            }
            _ => return Err(malformed(port, "direction")),
        };
        let expr = match field("expr") {
            Some(Value::Node(e)) => ast.node(*e).map_err(one)?,
            None | Some(Value::Null) => continue,
            Some(_) => return Err(malformed(inst, "connections")),
        };
        // The expression of an output connection is an assignment; its left side is the lvalue.
        let lvalue = if input {
            Some(expr)
        } else {
            ast.child(expr, "left").map_err(one)?
        };
        if let Some(lv) = lvalue
            && wires::touches(&bm.ctx, lv)
        {
            let what = format!("instance `{name}` of `{}`, pin `{}`", entry.cell, port.name);
            let parts = wires::parts(&mut bm.ctx, lv, &what, true)?;
            let total: u32 = parts.iter().map(|p| p.width).sum();
            check_width(lib, &entry.cell, &port.name, name, total)?;
            if input {
                pending.push((wires::Role::Load, port.name.clone(), parts));
            } else {
                let sig = bm.ctx.new_sig(total)?;
                conns.push(Conn {
                    port: port.name.clone(),
                    dir: Dir::Out,
                    sig,
                });
                pending.push((wires::Role::Drive, port.name.clone(), parts));
            }
            continue;
        }
        if input {
            let sig = map_expr(&mut bm.ctx, expr)?;
            check_width(lib, &entry.cell, &port.name, name, bm.ctx.width(sig))?;
            conns.push(Conn {
                port: port.name.clone(),
                dir: Dir::In,
                sig,
            });
        } else {
            let left = ast
                .child(expr, "left")
                .map_err(one)?
                .ok_or_else(|| malformed(expr, "left"))?;
            let lv = bm.ctx.lvalue_parts(left)?;
            let whole: u32 = lv.iter().map(|p| p.width).sum();
            check_width(lib, &entry.cell, &port.name, name, whole)?;
            let sig = bm.ctx.new_sig(whole)?;
            drive_parts(bm, sig, &lv).map_err(|d| crate::ast::place_unplaced(left, d))?;
            conns.push(Conn {
                port: port.name.clone(),
                dir: Dir::Out,
                sig,
            });
        }
    }
    let at = bm.ctx.module.insts.len();
    bm.ctx.module.insts.push(Inst {
        name: sc_equiv_model::ir::gold_inst_name(name).map_err(one)?,
        target: InstTarget::Cell(lib.target(&entry.cell)),
        conns,
    });
    for (role, pin, parts) in &pending {
        wires::add(&mut bm.ctx, at, *role, pin, parts);
    }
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
