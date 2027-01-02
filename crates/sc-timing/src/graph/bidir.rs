//! Bidirectional pins timed as a driver and a receiver apart.
//!
//! A pad cell has a bidirectional pin (`inout_io`): the cell drives it (`out_i` and `oe_i` to
//! the pin) and reads it (the pin to `in_o`), and the port of the design on the same net does
//! both as well. With one vertex for each pin a path from the cell to its own pin would go on
//! into the cell and out of the chip logic again, a loop that no design has on purpose. `OpenSTA`
//! does not time paths from a bidirectional pin back into its instance (`Variables.hh`,
//! `bidirect_inst_paths_enabled_`, default `false`, Tcl `sta_bidirect_inst_paths_enabled`:
//! "Enable/disable timing from bidirect pins back into the instance"), so the pin is a driver
//! vertex and a load vertex there.
//!
//! `expand` gives the same to the input of the graph. On a net with bidirectional cell pins
//! that have arcs into them, each such pin gets a driver pin (the cell arcs into the pin end
//! there, `DRIVE_PIN`) that drives a net of its own to the other loads of the net. When a
//! bidirectional port drives the net, the port gets an end pin as well, where the paths that
//! drive it end; when a cell output drives it (an analog pin on the pad net), the port is a
//! sink already and ends them. The port and the pin stay the start of the paths that the
//! constraints and the net give them. The new pins
//! have the identity of the pin they split, so everything that names a pin names it as before
//! (`Graph::shadows`).
//!
//! The scan of the nets is parallel and the rewrite is serial over the nets that qualify,
//! which are the pads of the design.

use craft_db::library::ArcKind as LibArcKind;

use super::NONE;
use crate::delay::PackedLib;
use crate::source::{CellModel, GraphInput, Names, PinKind, SrcNet, SrcPin, SrcPinRec};

/// The bit of the pin number of a driver pin: the cell arcs that end at the pin end at it.
pub(crate) const DRIVE_PIN: u16 = 0x8000;

/// A pin that [`expand`] added.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Shadow {
    /// The pin of the expanded input.
    pub id: SrcPin,
    /// The pin it splits.
    pub real: SrcPin,
    /// The end of a port, as against the driver side of a cell pin.
    pub end: bool,
}

/// A vertex that stands for a pin the graph split: it has the source pin of the pin it splits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShadowVertex {
    /// The vertex.
    pub vertex: u32,
    /// The pin it splits.
    pub real: SrcPin,
    /// The end of a port: the vertex where the paths that drive the port end. Otherwise the
    /// driver side of a cell pin.
    pub end: bool,
}

/// Whether pin `k` of library cell `cell` is driven by a cell arc: the cell drives a
/// bidirectional pin that way.
pub(crate) fn lib_pin_driven(lib: &PackedLib, cell: usize, k: u16) -> bool {
    lib.cells.get(cell).is_some_and(|cell| {
        cell.arcs.clone().any(|a| {
            let arc = &lib.arcs[a as usize];
            arc.to_pin == k
                && matches!(
                    arc.kind,
                    LibArcKind::Combinational
                        | LibArcKind::ThreeStateEnable
                        | LibArcKind::ThreeStateDisable
                )
        })
    })
}

/// Whether a bidirectional cell pin is driven by a cell arc.
fn driven(input: &GraphInput, lib: &PackedLib, rec: &SrcPinRec) -> bool {
    let (Some(c), Some(k)) = (rec.cell, rec.lib_pin) else {
        return false;
    };
    match &input.cells[c as usize].model {
        CellModel::Lib(id) => lib_pin_driven(lib, id.raw() as usize, k),
        CellModel::Arcs(list) => list.iter().any(|&(_, to, _)| to == k),
    }
}

/// The input with the bidirectional pins of its pads split, the pins it added and the nets it
/// added with the net each one splits.
pub(crate) type Expanded = (GraphInput, Vec<Shadow>, Vec<(u32, u32)>);

/// The input with the bidirectional pins of its pads split; `None` when no net qualifies.
pub(crate) fn expand(input: &GraphInput, lib: &PackedLib) -> Option<Expanded> {
    let rec = |p: SrcPin| -> Option<&SrcPinRec> {
        input
            .pins
            .binary_search_by_key(&p.0, |r| r.id.0)
            .ok()
            .map(|i| &input.pins[i])
    };
    let pads_of = |net: &SrcNet| -> Vec<SrcPinRec> {
        let Some(d) = net.driver.and_then(rec) else {
            return Vec::new();
        };
        if d.kind != PinKind::InOutPort && !d.kind.drives() {
            return Vec::new();
        }
        net.sinks
            .iter()
            .filter_map(|&s| rec(s))
            .filter(|r| r.kind == PinKind::CellInOut && driven(input, lib, r))
            .copied()
            .collect()
    };
    let nets = craft_kernel::compact(input.nets.len(), |i| !pads_of(&input.nets[i]).is_empty());
    if nets.is_empty() {
        return None;
    }
    let mut fresh = input.pins.last().map_or(0, |p| p.id.0 + 1);
    let mut out = input.clone();
    let mut shadows = Vec::new();
    // The nets that were added, with the net each one splits.
    let mut split_nets: Vec<(u32, u32)> = Vec::new();
    for i in nets {
        let net = &input.nets[i as usize];
        let Some(port) = net.driver else { continue };
        let by_port = rec(port).is_some_and(|r| r.kind == PinKind::InOutPort);
        // A port that drives the net ends the paths that drive it at a pin of its own; a
        // port that is a sink ends them as it is.
        let end = by_port.then(|| {
            let end = SrcPin(fresh);
            fresh += 1;
            out.pins.push(SrcPinRec {
                id: end,
                kind: PinKind::OutPort,
                cell: None,
                lib_pin: None,
            });
            shadows.push(Shadow {
                id: end,
                real: port,
                end: true,
            });
            end
        });
        // What a pad drives: the loads of the net, the port that ends the paths and the
        // receivers of the other bidirectional pins on the net; a pad never drives its own
        // receiver. Each pad has one added net, and each load is a sink of it once.
        let loads: Vec<SrcPin> = net
            .sinks
            .iter()
            .copied()
            .filter(|&s| {
                rec(s).is_some_and(|r| {
                    matches!(
                        r.kind,
                        PinKind::CellIn | PinKind::OutPort | PinKind::CellInOut
                    ) || (!by_port && r.kind == PinKind::InOutPort)
                })
            })
            .collect();
        for pad in pads_of(net) {
            let id = SrcPin(fresh);
            fresh += 1;
            out.pins.push(SrcPinRec {
                id,
                kind: PinKind::CellOut,
                cell: pad.cell,
                lib_pin: pad.lib_pin.map(|k| k | DRIVE_PIN),
            });
            shadows.push(Shadow {
                id,
                real: pad.id,
                end: false,
            });
            // The ends of the sinks ascend: the loads are pins of the input, the end is new.
            let mut sinks: Vec<SrcPin> = loads.iter().copied().filter(|&s| s != pad.id).collect();
            sinks.extend(end);
            split_nets.push((i, u32::try_from(out.nets.len()).unwrap_or(NONE)));
            out.nets.push(SrcNet {
                name_id: net.name_id,
                driver: Some(id),
                sinks,
                constant: None,
            });
        }
    }
    debug_assert!(shadows.iter().all(|s| s.id.0 != NONE));
    Some((out, shadows, split_nets))
}

/// Names for the expanded input: a pin that [`expand`] added has the name of the pin it splits.
pub(crate) struct ShadowNames<'a> {
    pub inner: &'a dyn Names,
    pub shadows: &'a [Shadow],
}

impl Names for ShadowNames<'_> {
    fn pin(&self, pin: SrcPin) -> String {
        let first = self.shadows.first().map_or(u32::MAX, |s| s.id.0);
        match pin
            .0
            .checked_sub(first)
            .and_then(|k| self.shadows.get(k as usize))
        {
            Some(s) => self.inner.pin(s.real),
            None => self.inner.pin(pin),
        }
    }

    fn net_bit(&self, name_id: u32) -> (String, Option<i32>) {
        self.inner.net_bit(name_id)
    }
}
