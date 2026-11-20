//! The flat netlist as the replay reads it: the nets of the top module, the instances of library
//! cells with the net of each pin, the ports, and the sequential cells.
//!
//! Every pass over the rows of the design runs in parallel (see [`Netlist::new`]).

use sc_api::diag::Diagnostic;
use sc_core::id::LibCellId;
use sc_db::library::{PinDirection, SeqKind};
use sc_db::{Design, LibSet, MasterRef, PortDir};
use sc_kernel::{compact, map_range, min_into, row_offsets, scatter};

use crate::codes::{RPL0002, RPL0004};
use crate::mapping::{Class, FIRST, OtherSeq};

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
    /// The pins of instances whose name is no pin of the library cell (`RPL0024`): their nets are
    /// not read.
    pub unknown_pins: Class,
}

/// What the library says a sequential cell is, for the pairing: `Ok` for a flop, `Err(kind)` for
/// the other kinds. `None` for a combinational cell. The one rule of what a flop is: an
/// edge-triggered cell with a next-state function that is no clock gate.
#[must_use]
pub fn seq_class(m: &sc_db::library::Master) -> Option<Result<(), &'static str>> {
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

/// Whether the library cell is a flop ([`seq_class`]).
#[must_use]
pub fn is_flop(m: &sc_db::library::Master) -> bool {
    matches!(seq_class(m), Some(Ok(())))
}

/// The most the target of a pin may be: a pin that is on no instance of the top module.
const NOT_OURS: u32 = u32::MAX;
/// A pin of an instance whose name is no pin of the library cell.
const UNKNOWN: u32 = u32::MAX - 1;

impl<'a> Netlist<'a> {
    /// Reads the top module of `design`.
    ///
    /// Work: every pass over the net, instance, pin and port rows runs in parallel by rows (the
    /// kernel's `compact`, `row_offsets`, `scatter` and `min_into`), and the result is the same
    /// at any thread count. Memory: the tables above, about 40 bytes per net and 16 per pin.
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
        let n_rows = design.nets.len() as usize;
        let nets = compact(n_rows, |i| {
            let i = i as u32;
            *design.nets.alive.get(i) && *design.nets.parent.get(i) == top
        });
        let pos = scatter(n_rows, NONE, nets.len(), |k| Some((nets[k], k as u32)));
        let n_inst_rows = design.insts.len() as usize;
        let of_top = |i: u32| *design.insts.alive.get(i) && *design.insts.parent.get(i) == top;
        let modules = compact(n_inst_rows, |i| {
            of_top(i as u32) && matches!(*design.insts.master.get(i as u32), MasterRef::Module(_))
        });
        if let Some(&first) = modules.first() {
            return Err(Diagnostic::new(
                RPL0004,
                format!(
                    "the top module instantiates {} modules (the first is `{}`): the replay reads a \
                     flat netlist, flatten the design first",
                    modules.len(),
                    design.names.get(design.insts.name.get(first).raw())
                ),
            ));
        }
        let inst_rows = compact(n_inst_rows, |i| {
            of_top(i as u32) && matches!(*design.insts.master.get(i as u32), MasterRef::LibCell(_))
        });
        let lib_of = |k: usize| match *design.insts.master.get(inst_rows[k]) {
            MasterRef::LibCell(lc) => lc,
            MasterRef::Module(_) => unreachable!("a module instance was refused above"),
        };
        let offs = row_offsets(inst_rows.len(), |k| {
            libs.master(lib_of(k)).pins.len() as u32
        })
        .ok_or_else(|| {
            Diagnostic::new(
                RPL0002,
                "the pins of the netlist do not fit 32 bits".to_owned(),
            )
        })?;
        let pin_len = offs.last().copied().unwrap_or(0) as usize;
        let insts: Vec<InstRec> = map_range(inst_rows.len(), |k| InstRec {
            row: inst_rows[k],
            lc: lib_of(k),
            off: offs[k],
        });
        let inst_of_row = scatter(n_inst_rows, NONE, inst_rows.len(), |k| {
            Some((inst_rows[k], k as u32))
        });
        // The target of every pin row: the slot of its pin in `pin_net`, [`NOT_OURS`] or
        // [`UNKNOWN`].
        let n_pins = design.pins.len() as usize;
        let target: Vec<u32> = map_range(n_pins, |p| {
            let p = p as u32;
            if !*design.pins.alive.get(p) {
                return NOT_OURS;
            }
            let k = inst_of_row[design.pins.inst.get(p).index()];
            if k == NONE {
                return NOT_OURS;
            }
            let rec = insts[k as usize];
            let name = design.names.get(design.pins.port.get(p).raw());
            match libs
                .master(rec.lc)
                .pins
                .binary_search_by(|x| x.name.as_str().cmp(name))
            {
                Ok(pi) => rec.off + pi as u32,
                Err(_) => UNKNOWN,
            }
        });
        let pin_net = min_into(pin_len, NONE, n_pins, |p| {
            let t = target[p];
            if t >= UNKNOWN {
                return None;
            }
            let n = (*design.pins.net.get(p as u32))?;
            Some((t, pos[n.index()]))
        });
        let mut unknown_pins = Class::default();
        let unknown = compact(n_pins, |p| target[p] == UNKNOWN);
        unknown_pins.n = unknown.len();
        for &p in unknown.iter().take(FIRST) {
            let inst = inst_of_row[design.pins.inst.get(p).index()] as usize;
            unknown_pins.first.push(format!(
                "{}/{}",
                design
                    .names
                    .get(design.insts.name.get(insts[inst].row).raw()),
                design.names.get(design.pins.port.get(p).raw())
            ));
        }
        drop(target);
        let port_rows = compact(design.ports.len() as usize, |i| {
            *design.ports.alive.get(i as u32) && *design.ports.module.get(i as u32) == top
        });
        let ports: Vec<PortRec> = map_range(port_rows.len(), |k| {
            let i = port_rows[k];
            let name = design.names.get(design.ports.name.get(i).raw()).to_string();
            let bit = *design.ports.bit.get(i);
            let net = design
                .ports
                .net_of(sc_core::id::PortId::new(i))
                .map_or(NONE, |n| pos[n.index()]);
            PortRec {
                name: if bit == i32::MIN {
                    name
                } else {
                    format!("{name}[{bit}]")
                },
                input: *design.ports.dir.get(i) == PortDir::Input,
                net,
            }
        });
        let kinds: Vec<Option<Result<(), &'static str>>> =
            map_range(insts.len(), |k| seq_class(libs.master(insts[k].lc)));
        let flops = compact(insts.len(), |k| matches!(kinds[k], Some(Ok(()))));
        let other_at = compact(insts.len(), |k| matches!(kinds[k], Some(Err(_))));
        let other = other_at
            .iter()
            .map(|&k| (k, kinds[k as usize].and_then(Result::err).unwrap_or("")))
            .collect();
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
            unknown_pins,
        })
    }

    /// The nets of the input ports named `clock`.
    ///
    /// # Errors
    /// `RPL0014` when the top module has no input port of that name on a net.
    pub fn clock_nets(&self, clock: &str) -> Result<Vec<u32>, Diagnostic> {
        let nets: Vec<u32> = self
            .ports
            .iter()
            .filter(|p| p.input && p.net != NONE && p.name == clock)
            .map(|p| p.net)
            .collect();
        if nets.is_empty() {
            return Err(crate::plan::no_clock_port(clock));
        }
        Ok(nets)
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
