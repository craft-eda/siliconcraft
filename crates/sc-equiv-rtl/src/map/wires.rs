//! Wires: the `inout` ports of the gold RTL.
//!
//! An `inout` port is a wire, like the `Analog` type and the `attach` statement of FIRRTL: it joins `inout` ports of modules and `inout` pins of library cells; the
//! output pin of a library cell may drive it and the input pins of library cells may read it
//! (the loads). No logic reads or drives it (`EQV0197`).
//!
//! - The port has no signal and no model port. It is a wire net of the body
//!   ([`ExprCtx::wire_syms`]); each of its bits is a wire bit with the port as a member.
//! - The connection of an `inout` port of an instance of a module, or of an `inout` pin of a
//!   library cell, is a member of each wire bit it names. Its expression is read in wire mode:
//!   the forms of an lvalue (a name, a constant select, a concatenation), made of bits of
//!   `inout` ports of this body (`EQV0198` otherwise). The connection is no connection of the
//!   model instance.
//! - An output pin of a library cell connected to wire bits is a driver of the wire: the pin
//!   stays a connection (a free input of the check, paired by instance name) and the wire has
//!   the pin as a driver member. The bits must all be wire bits (`EQV0198`).
//! - An input pin of a library cell connected to wire bits is a load: it is no connection of
//!   the model instance, so the check of the logic has no observation point there; the same
//!   rule on the netlist side makes both sides cut alike. The wire has the pin as a load
//!   member.
//!
//! The members go to `Model.wires` (module by module); `sc_equiv_model::wires` flattens and
//! compares them. Cost: linear in the bits of the connections that name a wire; a module with
//! no `inout` port pays one set lookup for each connected pin.

use sc_api::diag::Diagnostic;
use sc_equiv_model::ir::{Wire, WireMember};

use crate::ast::{Node, NodeId};
use crate::codes::EQV0198;
use crate::map::expr::{ExprCtx, LvPart};

type R<T> = Result<T, Vec<Diagnostic>>;

/// What a connection is on a wire.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Role {
    /// An `inout` port or pin.
    Pin,
    /// An output pin of a library cell that drives the wire.
    Drive,
    /// An input pin of a library cell that reads the wire.
    Load,
}

/// Declares the `inout` port `name` (the net behind it is `symbol`) of `width` bits: a wire net
/// of the body with the port as member of each bit.
pub fn declare_port(ctx: &mut ExprCtx<'_>, symbol: NodeId, name: &str, width: u32) {
    ctx.wire_syms.insert(symbol, (name.to_owned(), width));
    for bit in 0..width {
        ctx.wire_members
            .entry((symbol, bit))
            .or_default()
            .push(WireMember::Port {
                name: name.to_owned(),
                bit,
            });
    }
}

/// Whether the connection `e` names an `inout` port of this body. Looks only at the names; a
/// body without `inout` ports answers without reading `e`.
#[must_use]
pub fn touches(ctx: &ExprCtx<'_>, e: &Node) -> bool {
    if ctx.wire_syms.is_empty() {
        return false;
    }
    let mut names = std::collections::BTreeSet::new();
    crate::map::hier::reads_of(ctx.ast, e, &mut names);
    names.iter().any(|n| ctx.wire_syms.contains_key(n))
}

/// The parts of the connection `e`, most significant first, read in wire mode.
///
/// # Errors
/// `EQV0198` when `e` is not an lvalue form, or when `all` is set and a part is not a wire
/// bit. `what` names the instance and the pin or port.
pub fn parts(ctx: &mut ExprCtx<'_>, e: &Node, what: &str, all: bool) -> R<Vec<LvPart>> {
    // slang writes the connection of an `inout` port of an instance as an assignment whose left
    // side is the net, as it does for an output port.
    let e = if e.kind == "Assignment" {
        match ctx.ast.child(e, "left") {
            Ok(Some(left)) => left,
            _ => e,
        }
    } else {
        e
    };
    ctx.wire_mode = true;
    let r = ctx.lvalue_parts(e);
    ctx.wire_mode = false;
    let parts = r.map_err(|d| {
        vec![
            Diagnostic::new(
                EQV0198,
                format!(
                    "{what}: the connection is not made of bits of inout ports: {}",
                    d.first().map_or("", |x| x.message.as_str())
                ),
            )
            .with_payload(crate::ast::at_payload(e)),
        ]
    })?;
    if all && parts.iter().any(|p| !ctx.wire_syms.contains_key(&p.symbol)) {
        return Err(vec![
            Diagnostic::new(
                EQV0198,
                format!("{what}: the connection takes bits of inout ports and other bits"),
            )
            .with_payload(crate::ast::at_payload(e)),
        ]);
    }
    Ok(parts)
}

/// Adds the members of the connection `parts` of the pin `pin` of the instance at position
/// `inst` of the module. The least significant bit of the pin is bit 0.
pub fn add(ctx: &mut ExprCtx<'_>, inst: usize, role: Role, pin: &str, parts: &[LvPart]) {
    let inst = u32::try_from(inst).unwrap_or(u32::MAX);
    let mut at = 0u32;
    for p in parts.iter().rev() {
        for j in 0..p.width {
            let bit = at + j;
            let m = match role {
                Role::Pin => WireMember::Pin {
                    inst,
                    pin: pin.to_owned(),
                    bit,
                },
                Role::Drive => WireMember::Drive {
                    inst,
                    pin: pin.to_owned(),
                    bit,
                },
                Role::Load => WireMember::Load {
                    inst,
                    pin: pin.to_owned(),
                    bit,
                },
            };
            ctx.wire_members
                .entry((p.symbol, p.lo + j))
                .or_default()
                .push(m);
        }
        at += p.width;
    }
}

/// The wires of the body, one for each wire bit, in the order of the port nets.
pub fn finish(ctx: &mut ExprCtx<'_>) -> Vec<Wire> {
    std::mem::take(&mut ctx.wire_members)
        .into_values()
        .map(|members| Wire { members })
        .collect()
}
