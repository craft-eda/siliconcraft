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

use craft_api::diag::Diagnostic;
use craft_bit::{BInstId, BPortId, CellId, WireMember};
use craft_word::{OpId, ValueId};

use crate::codes::SYN0128;

use super::{Lowerer, ModState};

/// The master pin of bit `bit` (from the least significant bit) of the `inout` port `name` of
/// `width` bits of a cell. A bus of the cell gives the pin of its member at that place in the
/// order of its `type` group, from `bit_from`, the most significant bit, to `bit_to`, so a bus
/// that does not run down to 0 is numbered as the netlist numbers it. A port of one bit is the
/// pin `name`, or `name[0]`.
pub(crate) fn inout_pin_of(
    master: &craft_db::library::Master,
    name: &str,
    width: u32,
    bit: u32,
) -> Option<u16> {
    if let Some(bus) = master.buses.iter().find(|b| b.name == name)
        && u32::try_from(bus.pins.len()).ok() == Some(width)
    {
        let at = usize::try_from(width.checked_sub(1)?.checked_sub(bit)?).ok()?;
        return bus.pins.get(at).copied();
    }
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
        pin(&craft_core::names::bus_bit_name(name, bit))
    }
}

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
        let ports: Vec<(String, u32, bool)> = self
            .word
            .inout_ports(md.w)
            .iter()
            .map(|p| (p.name.to_owned(), p.width, p.vector))
            .collect();
        for (name, width, vector) in ports {
            let mut bits = Vec::with_capacity(width as usize);
            for k in 0..width {
                match self.bit.add_inout(md.b, &name, k) {
                    Ok(p) => {
                        bits.push(p);
                        // A one-bit port declared with a range keeps it: its bit is `pad[0]`.
                        if vector && width == 1 {
                            self.mark_last_port();
                        }
                    }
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
        callee: craft_word::WModuleId,
        name: &str,
        width: u32,
        bit: u32,
    ) -> Option<u16> {
        let cell = self.libs.cell(self.word.module_name(callee))?;
        inout_pin_of(self.libs.master(cell), name, width, bit)
    }

    /// The wires of the module, after its body.
    #[allow(clippy::too_many_lines, reason = "one arm for each kind of member")]
    pub(crate) fn lower_wires(&mut self, md: &mut ModState) {
        let word = self.word;
        let mut by_callee: BTreeMap<u32, BTreeMap<(String, u32), BPortId>> = BTreeMap::new();
        for e in word.attach_entries(md.w) {
            let Some(width) = e.members.first().map(craft_word::Member::width) else {
                continue;
            };
            for k in 0..width {
                let mut list: Vec<WireMember> = Vec::with_capacity(e.members.len());
                for mem in &e.members {
                    let bit = mem.lo + k;
                    let found = match mem.of {
                        craft_word::MemberOf::Port { port } => md
                            .wires
                            .inouts
                            .get(port as usize)
                            .and_then(|bits| bits.get(bit as usize))
                            .map(|p| WireMember::Port(*p)),
                        craft_word::MemberOf::Pin { inst, pin } => {
                            let callee = craft_word::WModuleId::new(word.op_attr(inst)[0]);
                            let ports = word.inout_ports(callee);
                            self.bit.note_visits(ports.len() as u64);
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
                                let bi = md.wires.insts.get(&inst).copied();
                                let cb = self.bmods.get(&callee).copied();
                                bi.zip(cb).and_then(|(bi, cb)| {
                                    // One index of the inout ports of each callee.
                                    let index = by_callee.entry(cb.raw()).or_insert_with(|| {
                                        self.bit
                                            .inouts_of(cb)
                                            .into_iter()
                                            .map(|x| {
                                                let info = self.bit.port_info(x);
                                                ((self.bit.str(info.name).to_owned(), info.bit), x)
                                            })
                                            .collect()
                                    });
                                    index.get(&(p.name.to_owned(), bit)).map(|port| {
                                        WireMember::InstPin {
                                            inst: bi,
                                            port: *port,
                                        }
                                    })
                                })
                            }
                        }
                        craft_word::MemberOf::Drive { inst, result } => {
                            let r = word.op_results(inst);
                            let v = ValueId::new(r.start + result);
                            self.vals
                                .get(v.index())
                                .and_then(|o| o.as_deref())
                                .and_then(|l| l.get(bit as usize).copied())
                                .map(|l| WireMember::Drive(l.node()))
                        }
                        craft_word::MemberOf::Load { inst, pin } => {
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
                    craft_core::names::bus_bit_name(e.name, k)
                };
                if let Err(d) = self.bit.add_wire(md.b, &name, &list) {
                    self.error(d);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::inout_pin_of;
    use craft_core::geom::Point;
    use craft_core::id::{FootprintId, SiteId};
    use craft_db::library::{
        Master, MasterBus, MasterClass, MasterPin, PinDirection, PinThresholds, PinUse, Symmetry,
    };

    fn pin(name: &str) -> MasterPin {
        MasterPin {
            must_join_ports: Vec::new(),
            via_in_pin_only: false,
            name: name.to_owned(),
            direction: PinDirection::Inout,
            use_: PinUse::Signal,
            cap_ff: 0.0,
            rise_cap_ff: None,
            fall_cap_ff: None,
            max_transition_ps: None,
            max_cap_ff: None,
            max_fanout: None,
            fanout_load: None,
            function: None,
            three_state: None,
            thresholds: PinThresholds::default(),
            shapes: Vec::new(),
            pad: None,
            antenna: craft_db::library::PinAntenna::default(),
            internal: Vec::new(),
            supply: None,
            related: craft_db::library::RelatedPins::default(),
            power_down: None,
            low_power: craft_db::library::PinLowPower::default(),
            pulse: craft_db::library::PinPulse::default(),
        }
    }

    /// A pad with the inout bus `PAD` whose members `PAD[k]` are pins 1 to 4 in the order of
    /// `numbers`, which is the order of the `type` group from the most significant bit.
    fn master(numbers: [u32; 4]) -> Master {
        let mut pins = vec![pin("I")];
        pins.extend(
            numbers
                .iter()
                .map(|k| pin(&format!("PAD[{k}]")))
                .collect::<Vec<_>>(),
        );
        let pin_of = |k: u32| {
            u16::try_from(
                pins.iter()
                    .position(|p| p.name == format!("PAD[{k}]"))
                    .unwrap(),
            )
            .unwrap()
        };
        let bus = MasterBus {
            name: "PAD".to_owned(),
            pins: numbers.iter().map(|k| pin_of(*k)).collect(),
        };
        Master {
            fixed_mask: false,
            mask_shift: Vec::new(),
            name: "PADB".to_owned(),
            class: MasterClass::Pad,
            size: Point { x: 100, y: 100 },
            site: Some(SiteId::new(0)),
            symmetry: Symmetry::default(),
            area_um2: None,
            dont_use: false,
            special: Vec::new(),
            has_liberty: false,
            liberty_footprint: None,
            vt_class: None,
            estimated: false,
            buses: vec![bus],
            pins,
            obstructions: Vec::new(),
            seq: None,
            arcs: Vec::new(),
            family: None,
            footprint: FootprintId::new(0),
            io: None,
            frame: craft_db::library::MasterFrame::default(),
            leakage_nw: None,
            leakage_states: Vec::new(),
            low_power: craft_db::library::MasterLowPower::default(),
        }
    }

    /// The name of the pin that bit `bit` of the 4-bit port `PAD` is.
    fn name_of(m: &Master, bit: u32) -> String {
        m.pins[usize::from(inout_pin_of(m, "PAD", 4, bit).unwrap())]
            .name
            .clone()
    }

    #[test]
    fn a_bus_that_does_not_run_down_to_zero_is_numbered_by_its_order() {
        // `[3:0]`: bit 0 is member 0.
        let down = master([3, 2, 1, 0]);
        assert_eq!(name_of(&down, 0), "PAD[0]");
        assert_eq!(name_of(&down, 3), "PAD[3]");
        // `[0:3]`: bit 0, the least significant, is the last member, 3.
        let up = master([0, 1, 2, 3]);
        assert_eq!(name_of(&up, 0), "PAD[3]");
        assert_eq!(name_of(&up, 3), "PAD[0]");
        // `[8:11]`.
        let high = master([8, 9, 10, 11]);
        assert_eq!(name_of(&high, 0), "PAD[11]");
        assert_eq!(name_of(&high, 3), "PAD[8]");
        // A bit outside the bus is no pin.
        assert!(inout_pin_of(&up, "PAD", 4, 4).is_none());
    }
}
