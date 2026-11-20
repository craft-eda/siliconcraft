//! The flat netlist as the replay reads it: the nets of the top module, the instances of library
//! cells with the net of each pin, the ports, and the sequential cells.
//!
//! Serial parts: one pass over the instance rows and one over the pin rows of the design, in
//! row order. They are the size of the design and run once per replay, before any block.

use sc_api::diag::Diagnostic;
use sc_core::id::LibCellId;
use sc_db::library::{PinDirection, SeqKind};
use sc_db::{Design, LibSet, MasterRef, PortDir};

use crate::codes::{RPL0002, RPL0004};
use crate::mapping::OtherSeq;

/// No net, no instance.
pub const NONE: u32 = u32::MAX;

/// An instance of a library cell.
#[derive(Clone, Copy, Debug)]
pub struct InstRec {
    /// The row of the instance in the design.
    pub row: u32,
    /// The library cell.
    pub lc: LibCellId,
    /// The offset of its pins in [`Netlist::pin_net`].
    pub off: u32,
}

/// A bit of a port of the top module.
#[derive(Clone, Debug)]
pub struct PortRec {
    /// `name`, or `name[bit]` for a bit of a vector.
    pub name: String,
    /// The port is an input.
    pub input: bool,
    /// The position of its net in [`Netlist::nets`], [`NONE`] when it has none.
    pub net: u32,
}

/// The nets, instances, ports and sequential cells of the top module.
pub struct Netlist<'a> {
    /// The design.
    pub design: &'a Design,
    /// The libraries.
    pub libs: &'a LibSet,
    /// The design rows of the nets of the top module, in design order.
    pub nets: Vec<u32>,
    /// The position in `nets` of every net row of the design, [`NONE`] for a row that is not one.
    pub pos: Vec<u32>,
    /// The instances of library cells of the top module, in design order.
    pub insts: Vec<InstRec>,
    /// For each instance, the position of the net of each pin of the library cell ([`NONE`]
    /// when the pin is on no net), from the offset of the instance.
    pub pin_net: Vec<u32>,
    /// The port bits of the top module, in declaration order.
    pub ports: Vec<PortRec>,
    /// The instances (positions in `insts`) that are flops: an edge-triggered cell with a
    /// next-state function that is no clock gate.
    pub flops: Vec<u32>,
    /// The other sequential cells, by position in `insts`, with what the library says they are.
    pub other: Vec<(u32, &'static str)>,
}

/// What a library cell is, for the pairing.
fn seq_class(m: &sc_db::library::Master) -> Option<Result<(), &'static str>> {
    let seq = m.seq.as_ref()?;
    Some(if seq.kind == SeqKind::Latch {
        Err("latch")
    } else if seq.kind == SeqKind::ClockGate || seq.clock_gate.is_some() {
        Err("clock gate")
    } else if seq.next_state.is_none() {
        Err("flop with no next-state function")
    } else {
        Ok(())
    })
}

impl<'a> Netlist<'a> {
    /// Reads the top module of `design`.
    ///
    /// # Errors
    /// `RPL0002` for a design with no top module or no library set, `RPL0004` for a top module
    /// that instantiates a module (the replay reads a flat netlist).
    #[allow(
        clippy::too_many_lines,
        reason = "the nets, the instances, the pins, the ports and the sequential cells, in order"
    )]
    pub fn new(design: &'a Design) -> Result<Netlist<'a>, Diagnostic> {
        let top = design
            .top
            .ok_or_else(|| Diagnostic::new(RPL0002, "the design has no top module".to_owned()))?;
        let libs: &LibSet = design.libs.as_deref().ok_or_else(|| {
            Diagnostic::new(
                RPL0002,
                "the design has no library set, so the cell functions are unknown".to_owned(),
            )
        })?;
        let n_rows = design.nets.len();
        let mut nets: Vec<u32> = Vec::new();
        let mut pos = vec![NONE; n_rows as usize];
        for i in 0..n_rows {
            if *design.nets.alive.get(i) && *design.nets.parent.get(i) == top {
                pos[i as usize] = u32::try_from(nets.len()).unwrap_or(NONE);
                nets.push(i);
            }
        }
        let mut insts: Vec<InstRec> = Vec::new();
        let mut inst_of_row = vec![NONE; design.insts.len() as usize];
        let mut pin_len = 0usize;
        let mut modules: (usize, Option<String>) = (0, None);
        for i in 0..design.insts.len() {
            if !*design.insts.alive.get(i) || *design.insts.parent.get(i) != top {
                continue;
            }
            match *design.insts.master.get(i) {
                MasterRef::LibCell(lc) => {
                    let off = u32::try_from(pin_len).unwrap_or(NONE);
                    pin_len += libs.master(lc).pins.len();
                    inst_of_row[i as usize] = u32::try_from(insts.len()).unwrap_or(NONE);
                    insts.push(InstRec { row: i, lc, off });
                }
                MasterRef::Module(_) => {
                    modules.0 += 1;
                    modules.1.get_or_insert_with(|| {
                        design.names.get(design.insts.name.get(i).raw()).to_string()
                    });
                }
            }
        }
        if modules.0 > 0 {
            return Err(Diagnostic::new(
                RPL0004,
                format!(
                    "the top module instantiates {} modules (the first is `{}`): the replay reads a \
                     flat netlist, flatten the design first",
                    modules.0,
                    modules.1.unwrap_or_default()
                ),
            ));
        }
        let mut pin_net = vec![NONE; pin_len];
        for p in 0..design.pins.len() {
            if !*design.pins.alive.get(p) {
                continue;
            }
            let k = inst_of_row[design.pins.inst.get(p).index()];
            if k == NONE {
                continue;
            }
            let rec = insts[k as usize];
            let m = libs.master(rec.lc);
            let name = design.names.get(design.pins.port.get(p).raw());
            let Ok(pi) = m.pins.binary_search_by(|x| x.name.as_str().cmp(name)) else {
                continue;
            };
            if let Some(n) = design.pins.net.get(p) {
                pin_net[rec.off as usize + pi] = pos[n.index()];
            }
        }
        let mut ports = Vec::new();
        for i in 0..design.ports.len() {
            if !*design.ports.alive.get(i) || *design.ports.module.get(i) != top {
                continue;
            }
            let name = design.names.get(design.ports.name.get(i).raw()).to_string();
            let bit = *design.ports.bit.get(i);
            let net = design
                .ports
                .net_of(sc_core::id::PortId::new(i))
                .map_or(NONE, |n| pos[n.index()]);
            ports.push(PortRec {
                name: if bit == i32::MIN {
                    name
                } else {
                    format!("{name}[{bit}]")
                },
                input: *design.ports.dir.get(i) == PortDir::Input,
                net,
            });
        }
        let (mut flops, mut other) = (Vec::new(), Vec::new());
        for (k, rec) in insts.iter().enumerate() {
            let k = u32::try_from(k).unwrap_or(NONE);
            match seq_class(libs.master(rec.lc)) {
                None => {}
                Some(Ok(())) => flops.push(k),
                Some(Err(kind)) => other.push((k, kind)),
            }
        }
        Ok(Netlist {
            design,
            libs,
            nets,
            pos,
            insts,
            pin_net,
            ports,
            flops,
            other,
        })
    }

    /// The library cell master of instance `k`.
    #[must_use]
    pub fn master(&self, k: usize) -> &sc_db::library::Master {
        self.libs.master(self.insts[k].lc)
    }

    /// The net positions of the pins of instance `k`, by pin of the library cell.
    #[must_use]
    pub fn pins(&self, k: usize) -> &[u32] {
        let off = self.insts[k].off as usize;
        &self.pin_net[off..off + self.master(k).pins.len()]
    }

    /// The instance path of instance `k` as the design names it.
    #[must_use]
    pub fn inst_name(&self, k: usize) -> String {
        let d = self.design;
        d.names
            .get(d.insts.name.get(self.insts[k].row).raw())
            .to_string()
    }

    /// The name of the net at position `n` as `power.report` writes it (`name` or `name[bit]`).
    #[must_use]
    pub fn net_name(&self, n: usize) -> String {
        sc_power::annotation::net_name(self.design, self.nets[n]).unwrap_or_default()
    }

    /// The flops as instance paths, in [`Netlist::flops`] order.
    #[must_use]
    pub fn flop_names(&self) -> Vec<String> {
        self.flops
            .iter()
            .map(|&k| self.inst_name(k as usize))
            .collect()
    }

    /// The other sequential cells, in instance order.
    #[must_use]
    pub fn other_seq(&self) -> Vec<OtherSeq> {
        self.other
            .iter()
            .map(|&(k, kind)| OtherSeq {
                name: self.inst_name(k as usize),
                kind,
            })
            .collect()
    }

    /// The names of the port bits, in [`Netlist::ports`] order.
    #[must_use]
    pub fn port_names(&self) -> Vec<String> {
        self.ports.iter().map(|p| p.name.clone()).collect()
    }

    /// The output pins of instance `k` that carry a signal (not a supply pin).
    pub fn outputs(&self, k: usize) -> impl Iterator<Item = usize> + '_ {
        self.master(k)
            .pins
            .iter()
            .enumerate()
            .filter(|(_, p)| {
                matches!(p.direction, PinDirection::Output)
                    && !matches!(
                        p.use_,
                        sc_db::library::PinUse::Power | sc_db::library::PinUse::Ground
                    )
            })
            .map(|(i, _)| i)
    }

    /// The net of the first output pin of instance `k` whose function is the state `IQ`, the
    /// net that carries the value of a flop. `None` when no such pin is on a net.
    #[must_use]
    pub fn flop_state_net(&self, k: usize) -> Option<usize> {
        let m = self.master(k);
        self.outputs(k).find_map(|o| {
            let f = m.pins[o].function.as_ref()?;
            let sc_db::library::Function::TruthTable { vars, bits } = f else {
                return None;
            };
            if vars.as_slice() != [sc_db::library::FnVar::State(0)] || bits & 3 != 0b10 {
                return None;
            }
            let n = self.pins(k)[o];
            (n != NONE).then_some(n as usize)
        })
    }
}
