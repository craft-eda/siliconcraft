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
use sc_equiv_word::model::ir::Model;
use sc_equiv_word::model::ir::{Dir, Edge};
use sc_equiv_word::model::rules::Rules;
use sc_equiv_word::model::seq::{
    ClockSpec, Encoded, Shared, bit_name, clock_nets, one_clock_shared,
};
use sc_equiv_word::to_model;
use sc_word::WordIr;
use sc_word_lean::{Layout, layout};

use crate::codes::{WIV0001, WIV0002, WIV0006};
use crate::monitor::{COMP_CLOCK, COMP_TOP, Monitor, MonitorInfo, Source, resolve};

/// The reset port of the design and its active level.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResetPort {
    /// The port name.
    pub port: String,
    /// The reset is active while the port is 0.
    pub active_low: bool,
}

/// What is to be proved.
#[derive(Clone, Debug)]
pub enum Property {
    /// The output port of the top module that is all ones in every reachable state.
    Port(String),
    /// Monitors: modules whose inputs read the state of the design, with state of their own
    /// (see [`crate::monitor`]).
    Monitors(Vec<Monitor>),
}

/// What to prove about which module.
#[derive(Clone, Debug)]
pub struct InvSpec {
    /// The top module.
    pub top: String,
    /// The clock port (one bit, the positive edge).
    pub clock: String,
    /// The reset port, held active in step 0.
    pub reset: Option<ResetPort>,
    /// What must hold in every reachable state after the first step.
    pub property: Property,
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
    /// The variable of the latch `ok` (the assumptions held in every step so far): present
    /// when the monitor has assumptions. Every reachable state has it at 1.
    pub ok: Option<u32>,
    /// The monitor, resolved against the design.
    pub monitor: Option<MonitorInfo>,
}

impl InvModel {
    /// The register of a state bit: the design's, or a register of the monitors (the index
    /// counts on past those of the design).
    #[must_use]
    pub fn leaf(&self, reg: usize) -> &sc_word_lean::RegLeaf {
        let n = self.layout.regs.len();
        match (&self.monitor, reg.checked_sub(n)) {
            (Some(m), Some(k)) => &m.layout.regs[k],
            _ => &self.layout.regs[reg],
        }
    }

    /// The Lean expression of the register of a state bit, for the state `s`: `s.<path>`, or
    /// `s.d.<path>` and `s.m.<path>` in the product of the design and the monitors.
    #[must_use]
    pub fn lean_path(&self, reg: usize) -> String {
        let leaf = self.leaf(reg);
        match &self.monitor {
            None => format!("s.{}", leaf.path),
            Some(_) if reg < self.layout.regs.len() => format!("s.d.{}", leaf.path),
            Some(_) => format!("s.m.{}", leaf.path),
        }
    }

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
    let port_prop = match &spec.property {
        Property::Port(name) => {
            let Some(prop) = find(name, Dir::Out) else {
                return Err(port_error(
                    "property",
                    name,
                    "is not an output of the top module",
                ));
            };
            Some((name.as_str(), prop.sig, width(prop)))
        }
        Property::Monitors(_) => None,
    };
    let monitor = match &spec.property {
        Property::Monitors(m) => Some(resolve(m, &lay, &spec.clock)?),
        Property::Port(_) => None,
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
    let mut ok = None;
    if let (Property::Monitors(_), Some(info)) = (&spec.property, &monitor) {
        let (bads, assume, regs) = encode_monitor(info, top, &enc, &mut b)?;
        if regs.len() != info.layout.regs.len() {
            return Err(vec![Diagnostic::new(
                WIV0002,
                format!(
                    "the monitors have {} registers in the model, {} in the Lean export",
                    regs.len(),
                    info.layout.regs.len()
                ),
            )]);
        }
        for (rj, (bits, leaf)) in regs.iter().zip(&info.layout.regs).enumerate() {
            if bits.len() != leaf.width as usize {
                return Err(vec![Diagnostic::new(
                    WIV0002,
                    format!(
                        "monitor register {rj} (`{}`) has {} bits in the model and {} in Lean",
                        leaf.name,
                        bits.len(),
                        leaf.width
                    ),
                )]);
            }
            for (k, var) in bits.iter().enumerate() {
                latches.insert(
                    *var,
                    StateBit {
                        reg: lay.regs.len() + rj,
                        bit: u32::try_from(k).unwrap_or(u32::MAX),
                    },
                );
            }
        }
        let guard = if let Some(a) = assume {
            // `ok` holds while every step so far (the first one excepted) met the assumptions.
            let id = b.latch("ok", Init::One);
            let lit = b.latch_lit(id);
            let held = !b.and(!first, !a);
            let next = b.and(lit, held);
            b.set_next(id, next);
            ok = Some(lit.var());
            let g = b.and(!first, lit);
            b.and(g, a)
        } else {
            !first
        };
        for (name, p) in bads {
            let bad = b.and(guard, !p);
            b.bad(name, bad);
        }
    } else if let Some((name, sig, w)) = port_prop {
        let Some(bits) = enc.sigs.get(&sig) else {
            return Err(port_error("property", name, "has no value in the encoding"));
        };
        for (k, x) in bits.iter().enumerate() {
            let bad = b.and(!first, !x.v);
            b.bad(bit_name(name, w, u32::try_from(k).unwrap_or(0)), bad);
        }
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
        ok,
        monitor,
    })
}

/// The literal of bit `k` of the `n`-th port of direction `dir` of `top` (the order of the ports
/// of the Word IR, which `sc_word_lean::layout` lists too) in the encoding.
fn port_bit(
    top: &sc_equiv_word::model::ir::Module,
    enc: &Encoded,
    dir: Dir,
    n: usize,
    k: u32,
) -> Option<Lit> {
    let p = top.ports.iter().filter(|p| p.dir == dir).nth(n)?;
    enc.sigs.get(&p.sig)?.get(k as usize).map(|x| x.v)
}

/// What the encoding of the monitors gives: the bad literal of each property bit by name, the
/// conjunction of the assumptions, and the latch variables of the bits of their registers.
type Monitored = (Vec<(String, Lit)>, Option<Lit>, Vec<Vec<u32>>);

/// Encodes the composition of the monitors with its inputs bound to the literals of the design
/// (its registers become latches of the same graph, clocked as the design).
fn encode_monitor(
    info: &MonitorInfo,
    top: &sc_equiv_word::model::ir::Module,
    enc: &Encoded,
    b: &mut AigBuilder,
) -> Result<Monitored, Vec<Diagnostic>> {
    let (mm, _notes): (Model, _) = to_model(&info.ir, COMP_TOP)?.into_parts();
    let nets = clock_nets(
        &mm,
        &ClockSpec::One {
            port: COMP_CLOCK.to_owned(),
            edge: Edge::Pos,
        },
    )?;
    let mut sh = Shared::new();
    // The ports by position: the key of the model is the name without its range.
    let in_keys: Vec<String> = mm.modules[mm.top.index()]
        .ports
        .iter()
        .filter(|p| p.dir == Dir::In)
        .map(|p| p.name.key())
        .collect();
    if in_keys.len() != info.binds.len() + 1 {
        return Err(vec![Diagnostic::new(
            WIV0002,
            "the model of the monitors has other input ports than its layout".to_owned(),
        )]);
    }
    for (n, bind) in info.binds.iter().enumerate() {
        for k in 0..bind.width {
            let at = bind.lo + k;
            let lit = match &bind.source {
                Source::Reg(r) => enc.regs[*r].get(at as usize).map(|x| b.latch_lit(x.value)),
                Source::Input(i) => port_bit(top, enc, Dir::In, *i, at),
                Source::Output(i) => port_bit(top, enc, Dir::Out, *i, at),
            };
            let Some(lit) = lit else {
                return Err(vec![Diagnostic::new(
                    WIV0006,
                    format!(
                        "the monitor input `{}` reads bit {at}, which has no value in the \
                         encoding (the clock port has none)",
                        bind.text
                    ),
                )]);
            };
            sh.bind_top(&in_keys[n + 1], k, lit)?;
        }
    }
    let menc = one_clock_shared(&mm, &nets, Encoding::Two, &Rules::exact(), b, &mut sh)?;
    let mtop = &mm.modules[mm.top.index()];
    let bits_of = |f: &crate::monitor::OutPort| -> Result<Vec<Lit>, Vec<Diagnostic>> {
        let n = info.layout.outputs.iter().position(|p| p.field == f.field);
        (0..f.width)
            .map(|k| {
                n.and_then(|n| port_bit(mtop, &menc, Dir::Out, n, k))
                    .ok_or_else(|| {
                        vec![Diagnostic::new(
                            WIV0002,
                            format!(
                                "the monitor output `{}` has no value in the encoding",
                                f.label
                            ),
                        )]
                    })
            })
            .collect()
    };
    let mut bads = Vec::new();
    for f in &info.props {
        for (k, l) in bits_of(f)?.into_iter().enumerate() {
            bads.push((
                bit_name(&f.label, f.width, u32::try_from(k).unwrap_or(0)),
                l,
            ));
        }
    }
    let mut assume: Option<Lit> = None;
    for f in &info.assumes {
        for l in bits_of(f)? {
            assume = Some(match assume {
                Some(a) => b.and(a, l),
                None => l,
            });
        }
    }
    let regs = menc
        .regs
        .iter()
        .map(|bits| bits.iter().map(|x| b.latch_lit(x.value).var()).collect())
        .collect();
    Ok((bads, assume, regs))
}
