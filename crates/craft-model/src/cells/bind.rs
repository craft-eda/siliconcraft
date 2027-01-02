//! What an instance of a library cell means, the one rule for every reader.
//!
//! [`CellLib::model`] decides by the cell alone, from its Liberty data:
//!
//! - an integrated clock gate is a [`ClockGate`] ([`CellLib::split_gate`]);
//! - a cell whose function the library gives in full (`function`, `three_state`, `ff`, `latch`)
//!   is its functional module ([`super::functional_module`]);
//! - every other cell is a black box that is paired by the name of its instance: a cell without
//!   an output function (a memory view, a supply pad), and a cell with a construct that the model
//!   has no form for (a pad with a function on an `inout` pin). Such a target carries the reason
//!   ([`CellTarget::unmodelled`]), which the miter reports when an instance has no partner.
//!
//! The rule reads neither the design nor the side, so the two designs of a run, which share one
//! [`CellLib`], cannot decide differently for one cell. A reader that is not a netlist makes an
//! [`InstTarget::Cell`] for every cell instance and passes each finished module to
//! [`Binder::bind`]. The netlist mapping asks [`CellLib::model`] once for each cell and binds the
//! pins itself, because it has the pins of a cell at hand when it reads an instance.
//!
//! Binding keeps the meaning of the module around the instance: a pin that the instance binds
//! keeps its signal, an input pin that it leaves open reads a net without a driver (`Op::Undriven`)
//! and an open output pin drives a signal that nothing reads. A pin that the function does not
//! have, or has with the other direction, is `EQV0371`; a pin on a wire of `inout` ports is
//! `EQV0372`, because a wire has no value in the model that logic could read or drive.
//!
//! Cost: a cell is built once for each run of a reader; an instance costs one lookup and its pins.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use craft_api::diag::{Code, Diagnostic};

use super::{CellLib, TestPin, functional_module};
use crate::codes::{EQV0371, EQV0372};
use crate::ir::{
    Bit4, Bits4, CellTarget, ClockGate, Conn, Dir, Inst, InstTarget, Module, ModuleId, Node, Op,
    Sig, SigId, Unmodelled, Wire, WireMember,
};

/// What an instance of a library cell is in the model.
#[derive(Clone, Debug)]
pub enum CellModel {
    /// A clock gate.
    Gate,
    /// The module of the function of the cell.
    Function(Box<Module>),
    /// A black box, with the reason when the cell has a function that the model cannot hold.
    BlackBox(Option<Arc<Unmodelled>>),
}

impl CellLib {
    /// What an instance of the cell `cell` is. A cell that the library does not hold is a black box.
    #[must_use]
    pub fn model(&self, cell: &str) -> CellModel {
        let Some(info) = self.get(cell) else {
            return CellModel::BlackBox(None);
        };
        if info.clock_gate.is_some() {
            return CellModel::Gate;
        }
        match functional_module(self, cell) {
            Ok(Some(m)) => CellModel::Function(Box::new(m)),
            Ok(None) => CellModel::BlackBox(None),
            Err(why) => CellModel::BlackBox(why.first().map(|d| {
                Arc::new(Unmodelled {
                    code: d.code().clone(),
                    why: d.message.clone(),
                })
            })),
        }
    }
}

enum Bound {
    Gate,
    Function(ModuleId),
    BlackBox(Option<Arc<Unmodelled>>),
}

/// Replaces the cell instances of the modules of one design by what the cells are.
pub struct Binder<'a> {
    lib: &'a CellLib,
    /// The code for a gate instance that does not bind the pins of the gate.
    gate: Code,
    first: usize,
    cells: BTreeMap<Arc<str>, Bound>,
    modules: Vec<Module>,
    /// The pins of each module.
    pins: Vec<Vec<(String, Dir)>>,
}

impl<'a> Binder<'a> {
    /// A binder for a design of `first` modules: the modules of the cells ([`Binder::modules`])
    /// go behind them. `gate` is the code of the reader for a clock gate instance that does not
    /// bind the clock, enable or gated clock pin.
    #[must_use]
    pub fn new(lib: &'a CellLib, first: usize, gate: Code) -> Binder<'a> {
        Binder {
            lib,
            gate,
            first,
            cells: BTreeMap::new(),
            modules: Vec::new(),
            pins: Vec::new(),
        }
    }

    /// The modules of the cells, in the order of their first instance.
    #[must_use]
    pub fn modules(self) -> Vec<Module> {
        self.modules
    }

    /// Replaces the cell instances of `m`, whose wires are `wires`.
    ///
    /// # Errors
    ///
    /// The code of the reader for a gate without its pins, `EQV0371` and `EQV0372`.
    pub fn bind(&mut self, m: &mut Module, wires: &mut [Wire]) -> Result<(), Vec<Diagnostic>> {
        if !m
            .insts
            .iter()
            .any(|i| matches!(i.target, InstTarget::Cell(_)))
        {
            return Ok(());
        }
        let on_wire: BTreeSet<u32> = wires
            .iter()
            .flat_map(|w| &w.members)
            .filter_map(|w| match w {
                WireMember::Port { .. } => None,
                WireMember::Pin { inst, .. }
                | WireMember::Drive { inst, .. }
                | WireMember::Load { inst, .. } => Some(*inst),
            })
            .collect();
        let mut errs = Vec::new();
        // The new position of each instance: a gate without other pins leaves none.
        let mut moved = Vec::with_capacity(m.insts.len());
        let mut kept = Vec::with_capacity(m.insts.len());
        for (at, mut inst) in (0u32..).zip(std::mem::take(&mut m.insts)) {
            moved.push(u32::try_from(kept.len()).unwrap_or(u32::MAX));
            let InstTarget::Cell(target) = &mut inst.target else {
                kept.push(inst);
                continue;
            };
            let bound = self.cell(target);
            if let Bound::BlackBox(why) = bound {
                target.unmodelled.clone_from(why);
                kept.push(inst);
                continue;
            }
            if on_wire.contains(&at) {
                errs.push(Diagnostic::new(
                    EQV0372,
                    format!("{}: a pin is on a wire of `inout` ports", what(m, &inst)),
                ));
                continue;
            }
            let done = match bound {
                Bound::Function(id) => {
                    let id = *id;
                    self.function(m, inst, id).map(Some)
                }
                _ => self.split(m, inst),
            };
            match done {
                Ok(inst) => kept.extend(inst),
                Err(d) => errs.push(d),
            }
        }
        m.insts = kept;
        for w in wires.iter_mut().flat_map(|w| &mut w.members) {
            if let WireMember::Pin { inst, .. }
            | WireMember::Drive { inst, .. }
            | WireMember::Load { inst, .. } = w
                && let Some(to) = moved.get(*inst as usize)
            {
                *inst = *to;
            }
        }
        if errs.is_empty() { Ok(()) } else { Err(errs) }
    }

    fn cell(&mut self, target: &CellTarget) -> &Bound {
        self.cells
            .entry(Arc::clone(&target.name))
            .or_insert_with(|| match self.lib.model(&target.name) {
                CellModel::Gate => Bound::Gate,
                CellModel::Function(module) => {
                    let id = self.first + self.modules.len();
                    let pins = module.ports.iter().map(|p| (p.name.to_string(), p.dir));
                    self.pins.push(pins.collect());
                    self.modules.push(*module);
                    Bound::Function(ModuleId(u32::try_from(id).unwrap_or(u32::MAX)))
                }
                CellModel::BlackBox(why) => Bound::BlackBox(why),
            })
    }

    /// The instance `inst` of a cell with a function as an instance of its module `id`.
    fn function(&self, m: &mut Module, mut inst: Inst, id: ModuleId) -> Result<Inst, Diagnostic> {
        let pins = &self.pins[id.index() - self.first];
        // A cell has a few pins, so the search is cheaper than a table for each instance.
        let binds = |inst: &Inst, (port, dir): &(String, Dir)| {
            let conns = inst.conns.iter();
            conns.filter(|c| c.port == *port && c.dir == *dir).count()
        };
        for c in &inst.conns {
            let pin = pins.iter().find(|p| p.0 == c.port && p.1 == c.dir);
            if pin.is_none_or(|p| binds(&inst, p) != 1) {
                return Err(Diagnostic::new(
                    EQV0371,
                    format!(
                        "{}: the Liberty library gives the cell no {} pin `{}`, or the \
                         instance binds it twice",
                        what(m, &inst),
                        c.dir,
                        c.port
                    ),
                ));
            }
        }
        for pin in pins {
            if binds(&inst, pin) == 0 {
                let sig = match pin.1 {
                    Dir::In => source(m, Op::Undriven),
                    Dir::Out => signal(m),
                };
                inst.conns.push(Conn {
                    port: pin.0.clone(),
                    dir: pin.1,
                    sig,
                });
            }
        }
        inst.target = InstTarget::Module(id);
        Ok(inst)
    }

    /// The clock gate of the instance `inst`, and the instance of its other pins if one stays.
    fn split(&self, m: &mut Module, mut inst: Inst) -> Result<Option<Inst>, Diagnostic> {
        let InstTarget::Cell(target) = &inst.target else {
            return Ok(Some(inst));
        };
        let cell = Arc::clone(&target.name);
        // A gated clock that the instance leaves open still gates a clock.
        if let Some(g) = self.lib.get(&cell).and_then(|c| c.clock_gate.as_ref())
            && !inst.conns.iter().any(|c| c.port == g.out)
        {
            inst.conns.push(Conn {
                port: g.out.clone(),
                dir: Dir::Out,
                sig: signal(m),
            });
        }
        let g = self.lib.split_gate(&cell, &inst.conns).map_err(|why| {
            Diagnostic::new(self.gate.clone(), format!("{}: {why}", what(m, &inst)))
        })?;
        let te = match g.te {
            TestPin::Bound(te) => te,
            TestPin::None => source(m, Op::Const(Bits4::repeat(Bit4::Zero, 1))),
            TestPin::Open => source(m, Op::Undriven),
        };
        m.clock_gates.push(ClockGate {
            clk: g.clk,
            en: g.en,
            te,
            gclk: g.gclk,
        });
        let stays = g.keeps_instance();
        inst.conns = g.rest;
        Ok(stays.then_some(inst))
    }
}

fn what(m: &Module, inst: &Inst) -> String {
    let cell = match &inst.target {
        InstTarget::Cell(c) => &c.name,
        InstTarget::Module(_) => "",
    };
    format!(
        "instance `{}` of the library cell `{cell}` in module `{}`",
        inst.name.as_flat(),
        m.name
    )
}

/// A new signal of one bit that `op`, an operator without operands, drives.
fn source(m: &mut Module, op: Op) -> SigId {
    let out = signal(m);
    m.nodes.push(Node {
        op,
        args: Vec::new(),
        out,
    });
    out
}

/// A new signal of one bit.
fn signal(m: &mut Module) -> SigId {
    m.sigs.push(Sig {
        width: 1,
        name: None,
    });
    SigId(u32::try_from(m.sigs.len() - 1).unwrap_or(u32::MAX))
}
