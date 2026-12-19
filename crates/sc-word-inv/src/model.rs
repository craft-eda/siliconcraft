//! The AIGER model of a Word IR module with a safety property.
//!
//! The model is the sequential encoding of the equivalence checker (`sc_equiv_model::seq`, the
//! two-valued rules), so its meaning is the one of the Word IR as the checker reads it. Every
//! free value of the design is an input of the AIG. The latches are the bits of the registers.
//!
//! Start convention (the Lean side uses the same): every register starts at a free value in
//! step 0. In step 0 the reset port, if the specification has one, is held at its active level
//! (the latch `first` is 1 in step 0 only). The property is a bad `!first & !p` for each bit `p`
//! of the property output, so it is checked in every step after the first: the states it is
//! checked in are the states after one or more clock periods that began with a reset period.

use std::collections::BTreeMap;

use sc_api::diag::Diagnostic;
use sc_equiv_word::model::aig::{Aig, AigBuilder, Form, Init, Lit, file_vars, write};
use sc_equiv_word::model::blast::Encoding;
use sc_equiv_word::model::ir::{Dir, Edge};
use sc_equiv_word::model::rules::Rules;
use sc_equiv_word::model::seq::{ClockSpec, Shared, bit_name, clock_nets, one_clock_shared};
use sc_equiv_word::to_model;
use sc_word::WordIr;
use sc_word_lean::{Layout, layout};

use crate::codes::{WIV0001, WIV0002};

/// The reset port of the design and its active level.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResetPort {
    /// The port name.
    pub port: String,
    /// The reset is active while the port is 0.
    pub active_low: bool,
}

/// What to prove about which module.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InvSpec {
    /// The top module.
    pub top: String,
    /// The clock port (one bit, the positive edge).
    pub clock: String,
    /// The reset port, held active in step 0.
    pub reset: Option<ResetPort>,
    /// The output port that is all ones in every reachable state after the first step.
    pub property: String,
}

/// A bit of the Lean state: bit `bit` of register `reg` of [`Layout::regs`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct StateBit {
    /// The index in [`Layout::regs`].
    pub reg: usize,
    /// The bit of the register, 0 the least significant.
    pub bit: u32,
}

/// The model, with the names of its latches.
#[derive(Clone, Debug)]
pub struct InvModel {
    /// The graph, with one bad for each bit of the property.
    pub aig: Aig,
    /// The names of the Lean export.
    pub layout: Layout,
    /// What was asked.
    pub spec: InvSpec,
    /// The state bit of each latch variable of `aig`.
    pub latches: BTreeMap<u32, StateBit>,
    /// The variable of the latch `first`.
    pub first: u32,
}

impl InvModel {
    /// The AIGER file (binary form) of the graph.
    ///
    /// # Errors
    ///
    /// The error of the writer (a name with a line break, more variables than the format holds).
    pub fn aiger(&self) -> std::io::Result<Vec<u8>> {
        let mut out = Vec::new();
        write(&self.aig, &mut out, Form::Binary)?;
        Ok(out)
    }

    /// The variable of `aig` of each variable of the written file, 0 where none.
    #[must_use]
    pub fn graph_vars(&self) -> BTreeMap<u64, u32> {
        file_vars(&self.aig)
            .into_iter()
            .enumerate()
            .filter(|(v, f)| *v > 0 && *f > 0)
            .map(|(v, f)| (f, u32::try_from(v).unwrap_or(u32::MAX)))
            .collect()
    }
}

fn port_error(what: &str, port: &str, why: &str) -> Vec<Diagnostic> {
    vec![Diagnostic::new(
        WIV0001,
        format!("the {what} port `{port}` {why}"),
    )]
}

/// Builds the model of `spec.top` of `ir`.
///
/// Cost: the mapping and the encoding of the equivalence checker (linear in the flattened
/// design) and one pass over its registers.
///
/// # Errors
///
/// `WIV0001` for a port of the specification that is not one of the top, `WIV0002` when the
/// registers of the model are not those of the Lean layout, the diagnostics of the layout
/// (`WLN`) and of the mapping and the encoding (`EQV`).
#[allow(
    clippy::too_many_lines,
    reason = "one pass: ports, clock, reset, encoding, registers, property"
)]
pub fn build(ir: &WordIr, spec: &InvSpec) -> Result<InvModel, Vec<Diagnostic>> {
    let lay = layout(ir, &spec.top)?;
    let (model, _notes) = to_model(ir, &spec.top)?.into_parts();
    let top = &model.modules[model.top.index()];
    let find = |name: &str, dir: Dir| {
        top.ports
            .iter()
            .find(|p| p.dir == dir && p.name.key() == name)
    };
    let width = |p: &sc_equiv_word::model::ir::Port| top.sigs[p.sig.index()].width;
    let Some(clk) = find(&spec.clock, Dir::In) else {
        return Err(port_error(
            "clock",
            &spec.clock,
            "is not an input of the top module",
        ));
    };
    if width(clk) != 1 {
        return Err(port_error("clock", &spec.clock, "is not one bit wide"));
    }
    if let Some(r) = &spec.reset {
        match find(&r.port, Dir::In) {
            Some(p) if width(p) == 1 => {}
            Some(_) => return Err(port_error("reset", &r.port, "is not one bit wide")),
            None => {
                return Err(port_error(
                    "reset",
                    &r.port,
                    "is not an input of the top module",
                ));
            }
        }
    }
    let Some(prop) = find(&spec.property, Dir::Out) else {
        return Err(port_error(
            "property",
            &spec.property,
            "is not an output of the top module",
        ));
    };
    let nets = clock_nets(
        &model,
        &ClockSpec::One {
            port: spec.clock.clone(),
            edge: Edge::Pos,
        },
    )?;
    let mut b = AigBuilder::new();
    let first_id = b.latch("first", Init::One);
    b.set_next(first_id, Lit::FALSE);
    let first = b.latch_lit(first_id);
    let mut shared = Shared::new();
    if let Some(r) = &spec.reset {
        let raw = b.input(r.port.clone());
        let lit = if r.active_low {
            b.and(!first, raw)
        } else {
            !b.and(!first, !raw)
        };
        shared.bind_top(&r.port, 0, lit)?;
    }
    let enc = one_clock_shared(
        &model,
        &nets,
        Encoding::Two,
        &Rules::exact(),
        &mut b,
        &mut shared,
    )?;
    // The registers of the model and those of the Lean layout, in the same order.
    if enc.regs.len() != lay.regs.len() {
        return Err(vec![Diagnostic::new(
            WIV0002,
            format!(
                "the model has {} registers, the Lean export {}",
                enc.regs.len(),
                lay.regs.len()
            ),
        )]);
    }
    let mut latches = BTreeMap::new();
    for (ri, (bits, leaf)) in enc.regs.iter().zip(&lay.regs).enumerate() {
        if bits.len() != leaf.width as usize {
            return Err(vec![Diagnostic::new(
                WIV0002,
                format!(
                    "register {ri} (`{}` in {:?}) has {} bits in the model and {} in the Lean \
                     export",
                    leaf.name,
                    leaf.instance,
                    bits.len(),
                    leaf.width
                ),
            )]);
        }
        for (k, bit) in bits.iter().enumerate() {
            let var = b.latch_lit(bit.value).var();
            latches.insert(
                var,
                StateBit {
                    reg: ri,
                    bit: u32::try_from(k).unwrap_or(u32::MAX),
                },
            );
        }
    }
    let Some(bits) = enc.sigs.get(&prop.sig) else {
        return Err(port_error(
            "property",
            &spec.property,
            "has no value in the encoding",
        ));
    };
    for (k, x) in bits.iter().enumerate() {
        let bad = b.and(!first, !x.v);
        b.bad(
            bit_name(&spec.property, width(prop), u32::try_from(k).unwrap_or(0)),
            bad,
        );
    }
    let aig = b.finish().map_err(|e| {
        vec![Diagnostic::new(
            WIV0002,
            format!("the graph is not complete: {e:?}"),
        )]
    })?;
    Ok(InvModel {
        aig,
        layout: lay,
        spec: spec.clone(),
        latches,
        first: first.var(),
    })
}
