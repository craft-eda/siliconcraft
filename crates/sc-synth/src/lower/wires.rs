//! The wires of a Word module as the wires of the Bit module: the attach list, bit by bit.
//!
//! An `inout` port of width `w` is `w` `inout` port bits `name[k]`. An entry of the attach
//! list is one wire of its width; it is `w` wires of the Bit IR, one for each bit, named like
//! the entry, with `[k]` after it when the entry has more than one bit, and each member is the
//! same bit of its port or pin:
//!
//! - a port of the module: the `inout` port bit of that name and bit;
//! - an `inout` pin of a cell: the master pin that the port `p` of the cell names, by the rule
//!   of the black boxes (a port of one bit is the pin `p`, or `p[0]`; a port of `w` bits is the
//!   pins `p[0]` to `p[w-1]`);
//! - an `inout` pin of an instance of a module: the `inout` port bit of the Bit IR module of
//!   the callee;
//! - the driver: the output node of the cell or the instance;
//! - a load: the input of the fixed cell at the position of that operand bit.
//!
//! Nothing is dropped: a member that cannot be placed is an error (`SYN0128`).

use std::collections::BTreeMap;

use sc_api::diag::Diagnostic;
use sc_bit::{BInstId, BPortId, CellId, WireMember};
use sc_word::{OpId, ValueId};

use crate::codes::SYN0128;

use super::{Lowerer, ModState};

/// What the lowering of a module knows of its instances, for the wires.
#[derive(Default)]
pub(crate) struct WireRefs {
    /// The `inout` port bits of the module, by Word port index and bit.
    pub(crate) inouts: Vec<Vec<BPortId>>,
    /// The fixed cell of each instance of a library module.
    pub(crate) cells: BTreeMap<OpId, CellId>,
    /// The instance of each instance of a module.
    pub(crate) insts: BTreeMap<OpId, BInstId>,
}

impl Lowerer<'_> {
    /// The `inout` port bits of the module, before its body: an instance of the module names
    /// them when it is lowered.
    pub(crate) fn lower_inouts(&mut self, md: &mut ModState) {
        let ports: Vec<(String, u32)> = self
            .word
            .inout_ports(md.w)
            .iter()
            .map(|p| (p.name.to_owned(), p.width))
            .collect();
        for (name, width) in ports {
            let mut bits = Vec::with_capacity(width as usize);
            for k in 0..width {
                match self.bit.add_inout(md.b, &name, k) {
                    Ok(p) => bits.push(p),
                    Err(e) => self.error(e),
                }
            }
            md.wires.inouts.push(bits);
        }
    }

    fn wire_error(&mut self, md: &ModState, wire: &str, why: &str) {
        self.error(Diagnostic::new(
            SYN0128,
            format!(
                "module {}: the wire {wire:?} cannot be lowered: {why}",
                self.word.module_name(md.w)
            ),
        ));
    }

    /// The master pin of bit `bit` of the `inout` port `name` of `width` bits of the library
    /// module `callee`.
    fn inout_pin(
        &self,
        callee: sc_word::WModuleId,
        name: &str,
        width: u32,
        bit: u32,
    ) -> Option<u16> {
        let cell = self.libs.cell(self.word.module_name(callee))?;
        let master = self.libs.master(cell);
        let pin = |n: &str| {
            master
                .pins
                .iter()
                .position(|p| p.name == n)
                .and_then(|i| u16::try_from(i).ok())
        };
        if width == 1 {
            pin(name).or_else(|| pin(&format!("{name}[0]")))
        } else {
            pin(&format!("{name}[{bit}]"))
        }
    }

    /// The wires of the module, after its body.
    #[allow(clippy::too_many_lines, reason = "one arm for each kind of member")]
    pub(crate) fn lower_wires(&mut self, md: &mut ModState) {
        let word = self.word;
        for e in word.attach_entries(md.w) {
            let Some(width) = e.members.first().map(sc_word::Member::width) else {
                continue;
            };
            for k in 0..width {
                let mut list: Vec<WireMember> = Vec::with_capacity(e.members.len());
                for mem in &e.members {
                    let bit = mem.lo + k;
                    let found = match mem.of {
                        sc_word::MemberOf::Port { port } => md
                            .wires
                            .inouts
                            .get(port as usize)
                            .and_then(|bits| bits.get(bit as usize))
                            .map(|p| WireMember::Port(*p)),
                        sc_word::MemberOf::Pin { inst, pin } => {
                            let callee = sc_word::WModuleId::new(word.op_attr(inst)[0]);
                            let ports = word.inout_ports(callee);
                            let Some(p) = ports.get(pin as usize) else {
                                self.wire_error(
                                    md,
                                    e.name,
                                    &format!("{inst} has no inout pin {pin}"),
                                );
                                continue;
                            };
                            if word.is_library(callee) {
                                md.wires.cells.get(&inst).and_then(|cell| {
                                    self.inout_pin(callee, p.name, p.width, bit)
                                        .map(|pin| WireMember::CellPin { cell: *cell, pin })
                                })
                            } else {
                                md.wires.insts.get(&inst).and_then(|bi| {
                                    let cb = self.bmods.get(&callee)?;
                                    self.bit
                                        .inouts_of(*cb)
                                        .into_iter()
                                        .find(|x| {
                                            let info = self.bit.port_info(*x);
                                            self.bit.str(info.name) == p.name && info.bit == bit
                                        })
                                        .map(|port| WireMember::InstPin { inst: *bi, port })
                                })
                            }
                        }
                        sc_word::MemberOf::Drive { inst, result } => {
                            let r = word.op_results(inst);
                            let v = ValueId::new(r.start + result);
                            self.vals
                                .get(v.index())
                                .and_then(|o| o.as_deref())
                                .and_then(|l| l.get(bit as usize).copied())
                                .map(|l| WireMember::Drive(l.node()))
                        }
                        sc_word::MemberOf::Load { inst, pin } => {
                            let args = word.op_args(inst);
                            let before: u32 = args
                                .iter()
                                .take(pin as usize)
                                .map(|a| word.value_width(*a))
                                .sum();
                            md.wires.cells.get(&inst).map(|cell| WireMember::Load {
                                cell: *cell,
                                input: before + bit,
                            })
                        }
                    };
                    match found {
                        Some(m) => list.push(m),
                        None => self.wire_error(
                            md,
                            e.name,
                            &format!("bit {bit} of {:?} has no place in the Bit IR", mem.of),
                        ),
                    }
                }
                let name = if width == 1 {
                    e.name.to_owned()
                } else {
                    format!("{}[{k}]", e.name)
                };
                if let Err(d) = self.bit.add_wire(md.b, &name, &list) {
                    self.error(d);
                }
            }
        }
    }
}
