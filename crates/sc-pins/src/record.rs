//! The `pin_rules` extension: the pin geometry and the port rules stored in the design.
//!
//! The record names ports by name and layers by name, never a row of a design table, so
//! compaction and a checkpoint load leave it valid. One section `pin_rules.record` holds a format
//! byte and the canonical postcard encoding of [`PinRecord`].

use std::sync::Arc;

use craft_core::id::DpRegionId;
use craft_db::checkpoint::{CheckpointError, ElemKind, RawSection, SectionDoc};
use craft_db::{Column, Design, ExtReader, Extension, ExtensionDef};
use serde::{Deserialize, Serialize};

use crate::io::IoRules;
use crate::ports::PortRules;
use crate::rules::PinRequest;

/// The first byte of `pin_rules.record`: the layout of the bytes that follow.
pub const FORMAT: u8 = 1;

/// What an entry of the made list is, and so which step made it.
///
/// `floorplan.place_pads` makes the supply pads; `floorplan.finish_io` makes the corners, the
/// fillers, the bond pads and the terminals. Each step removes or replaces only its own kinds.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum MadeKind {
    /// A supply pad of an `io_supply` row (`floorplan.place_pads`).
    SupplyPad,
    /// A corner cell (`floorplan.finish_io`).
    Corner,
    /// A filler cell (`floorplan.finish_io`).
    Filler,
    /// A bond pad on a pad (`floorplan.finish_io`).
    BondPad,
    /// The terminal of a pad port (`floorplan.finish_io`): the name is the port, the cell is the
    /// cell of the pad that carries it.
    Terminal,
}

impl MadeKind {
    /// What the kind is called in a message.
    #[must_use]
    pub fn what(self) -> &'static str {
        match self {
            MadeKind::SupplyPad => "supply pad",
            MadeKind::Corner => "corner",
            MadeKind::Filler => "filler",
            MadeKind::BondPad => "bond pad",
            MadeKind::Terminal => "terminal",
        }
    }
}

/// An instance (or terminal) the I/O steps made, with its cell and its kind.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct MadePad {
    /// The instance name (the port name for a terminal).
    pub name: String,
    /// The name of the cell the step gave it. An instance of this name with another cell is not
    /// the one the step made.
    pub cell: String,
    /// Which step and what it made.
    pub kind: MadeKind,
}

/// A rail segment of one run of the ring: the pin name, the cells that carry it in one chain and
/// the net it is on.
///
/// A rail runs through the cells of a chain that carry it and through cells with no pins at all
/// (an abstract slice drawn as obstructions only); a cell that has pins but not this rail cuts it.
/// So one pin name can have several segments in one run.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct RingPin {
    /// The pin name of the cells of the segment.
    pub pin: String,
    /// The net of the rail: a chip supply net of `io_ring_nets`, or the ring net of the segment
    /// (`<first cell>.<pin>_RING`).
    pub net: String,
    /// The instance names of the cells that carry the rail in this segment, in run order, a subset
    /// of the cells of the run.
    pub cells: Vec<String>,
}

/// A run of the ring (a maximal chain of abutting I/O cells) with its ring nets.
///
/// Every cell of the run that has a pin of a rail is on the net of that rail. The nets are a rule
/// of the record, never pin rows or nets of the netlist: placement, timing, the equivalence check
/// and the netlist writers do not see them, and the DEF writer states them in `SPECIALNETS`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct RingRun {
    /// The name of the run: its first cell (lowest then leftmost).
    pub name: String,
    /// The instance names of the cells of the run.
    pub cells: Vec<String>,
    /// The rail segments of the run, sorted by pin and then by first cell.
    pub pins: Vec<RingPin>,
}

/// The value of the `pin_rules` extension.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct PinRecord {
    /// The pin geometry (layer lists, boundary, spacing, corner keep-out) with the boundary
    /// and the spacing set; `None` before `floorplan.init` or a rule file sets it.
    pub geometry: Option<PinRequest>,
    /// The port rules.
    pub rules: PortRules,
    /// The I/O rules (the `io` tables of the rule file); `None` when no file set them.
    pub io: Option<IoRules>,
    /// The instances the I/O steps made, sorted by kind and name, each pair once. A
    /// [`MadeKind::SupplyPad`] of that name with that cell is the pad of the supply row of its
    /// name: `floorplan.place_pads` moves it instead of making it again and deletes it when its
    /// row is gone, and never touches the other kinds. `floorplan.finish_io` deletes every
    /// entry of the other kinds and makes them again. An instance of the name with another cell
    /// is not ours. A rule file read again keeps the list.
    pub made: Vec<MadePad>,
    /// The runs of the ring with their ring nets (`floorplan.finish_io` with `connect`), sorted
    /// by name; empty before it or without `connect`. A rule file read again keeps it.
    pub ring: Vec<RingRun>,
}

/// The extension definition: one section with the canonical bytes of the record.
pub static PIN_RULES: ExtensionDef = ExtensionDef {
    name: "pin_rules",
    about: "The I/O pin geometry and the port rules: groups, edge intervals, mirrored pairs, excluded intervals and layer rules.",
    sections: &[SectionDoc {
        name: "pin_rules.record",
        kind: ElemKind::U8,
        doc: "A format byte (1), then the postcard encoding of the pin geometry (layer lists, boundary, spacing in tracks, corner keep-out in microns, or none) and the port rules (groups with ports and order, edge intervals with ports, mirrored pairs, excluded intervals, layer rules), then the I/O rules (the offset of the ring and the position grid in DBU, the cells and the supply nets named for roles, the groups of pad ports with their guide, order, spacing and interval, the pads at absolute positions and the supply pads with their guide and place), then the instances the I/O steps made (name, cell and kind: supply pad, corner, filler, bond pad or terminal; sorted by kind and name, each pair once, name and cell not empty), then the runs of the ring (name, instance names of the cells, and the rail segments: pin name, net and the cells that carry it; runs sorted by name, no cell in two runs, segments sorted by pin and first cell, no empty name, cells of a segment in the run), ports, layers, guides and cells by name, intervals in DBU from the lower-left corner of the boundary. The reader checks the format byte, the canonical form, the geometry values, that intervals are not empty, that group names are unique, that a pair names two ports, that no port is in two rules of one kind, and that the I/O rules have a known guide on every group, pad and supply pad, unique names, no negative position, no pad port twice, no supply pad named like a pad port, every `after` naming a pad or supply pad of the same guide with a defined order that no other supply pad follows and with no cycle, no empty net name, no power and ground role on one net and no net named like a pad port, no filler twice, and `io_ring_nets` entries sorted by pin with no empty or path pin and no empty net or net named like a pad port. The ring runs are checked as stated.",
    }],
    load,
};

impl PinRecord {
    /// The canonical bytes of `pin_rules.record`.
    ///
    /// # Errors
    /// The postcard error, which cannot happen for these types.
    pub fn to_bytes(&self) -> Result<Vec<u8>, postcard::Error> {
        let mut out = vec![FORMAT];
        out.extend(postcard::to_stdvec(self)?);
        Ok(out)
    }

    /// Decodes the bytes of `pin_rules.record`. They must be the canonical encoding of one valid
    /// value. No count read from the bytes sizes an allocation beyond what serde caps.
    ///
    /// # Errors
    /// What is wrong with the bytes.
    pub fn from_bytes(bytes: &[u8]) -> Result<PinRecord, String> {
        let Some((&format, body)) = bytes.split_first() else {
            return Err("does not decode: it is empty".to_owned());
        };
        if format != FORMAT {
            return Err(format!("has an unknown pin record format {format}"));
        }
        let (v, rest) = postcard::take_from_bytes::<PinRecord>(body)
            .map_err(|e| format!("does not decode: {e}"))?;
        if !rest.is_empty() {
            return Err("is not in canonical form".to_owned());
        }
        let again = v.to_bytes().map_err(|e| format!("does not encode: {e}"))?;
        if again[1..] != *body {
            return Err("is not in canonical form".to_owned());
        }
        v.validate()?;
        Ok(v)
    }

    /// Checks the values inside the record.
    ///
    /// # Errors
    /// The first rule that fails.
    pub fn validate(&self) -> Result<(), String> {
        if let Some(g) = &self.geometry {
            g.check()
                .map_err(|e| format!("has a bad geometry: {}", e.message))?;
            if g.boundary.is_none() || g.min_spacing_tracks.is_none() {
                return Err("has a geometry without a boundary or a spacing".to_owned());
            }
            if g.corner_keepout_um.is_some_and(f64::is_sign_negative) {
                return Err("has a negative corner keep-out".to_owned());
            }
        }
        self.rules.validate()?;
        if let Some(io) = &self.io {
            io.validate()?;
        }
        if self
            .made
            .iter()
            .any(|m| m.name.is_empty() || m.cell.is_empty())
            || self
                .made
                .windows(2)
                .any(|w| (w[0].kind, &w[0].name) >= (w[1].kind, &w[1].name))
        {
            return Err(
                "has a list of made instances with an empty name or cell, a name twice or entries out of order"
                    .to_owned(),
            );
        }
        let mut seen: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
        let ring_bad = self.ring.windows(2).any(|w| w[0].name >= w[1].name)
            || self.ring.iter().any(|r| {
                r.name.is_empty()
                    || r.cells.is_empty()
                    || r.cells
                        .iter()
                        .any(|c| c.is_empty() || !seen.insert(c.as_str()))
                    || r.pins.iter().any(|p| {
                        p.pin.is_empty()
                            || p.net.is_empty()
                            || p.cells.is_empty()
                            || p.cells.iter().any(|c| !r.cells.contains(c))
                    })
                    || r.pins
                        .windows(2)
                        .any(|w| (&w[0].pin, &w[0].cells[0]) >= (&w[1].pin, &w[1].cells[0]))
            });
        if ring_bad {
            return Err(
                "has ring runs out of order, with an empty name, no cell, a cell twice, or rail segments out of order, with an empty name, net or cell list, or with a cell that is not in the run"
                    .to_owned(),
            );
        }
        Ok(())
    }
}

/// The `pin_rules` extension of the design, if any.
#[must_use]
pub fn record_of(d: &Design) -> Option<&PinRecord> {
    d.ext::<PinRecord>(&PIN_RULES)
}

fn load(r: &ExtReader<'_>) -> Result<Arc<dyn Extension>, CheckpointError> {
    let col = r.column("pin_rules.record", Some::<u8>)?;
    let bytes: Vec<u8> = col.iter().copied().collect();
    let v = PinRecord::from_bytes(&bytes).map_err(|e| r.malformed("pin_rules.record", &e))?;
    Ok(Arc::new(v))
}

impl Extension for PinRecord {
    fn def(&self) -> &'static ExtensionDef {
        &PIN_RULES
    }

    fn sections(&self) -> Result<Vec<RawSection<'_>>, CheckpointError> {
        let bytes = self.to_bytes().map_err(|e| CheckpointError::Malformed {
            what: format!("the pin record does not encode: {e}"),
        })?;
        let mut col: Column<u8> = Column::new();
        for b in bytes {
            col.push(b);
        }
        Ok(vec![RawSection {
            stored: None,
            name: "pin_rules.record",
            kind: ElemKind::U8,
            rows: u64::from(col.len()),
            chunk: Box::new(move |i| col.chunk(i).to_vec()),
        }])
    }

    fn content_eq(&self, other: &dyn Extension) -> bool {
        other.downcast_ref::<PinRecord>().is_some_and(|o| self == o)
    }

    fn retag(&self, _: DpRegionId, _: Option<DpRegionId>) -> Option<Arc<dyn Extension>> {
        None
    }

    fn dp_region_modules(&self, _: DpRegionId) -> Vec<u32> {
        Vec::new()
    }

    fn dp_region_tag_end(&self) -> u32 {
        0
    }
}

#[cfg(test)]
pub(crate) mod tests {
    #![allow(clippy::unwrap_used, reason = "test code")]

    use super::*;
    use crate::ports::{Group, Interval, LayerRule, Mirror, Region};
    use crate::rules::PinBoundary;
    use crate::slots::Edge;

    pub(crate) fn sample_io() -> IoRules {
        use crate::io::{IoCellNames, IoGroup, IoPad, IoSupply, Spacing, SupplyPlace, SupplyRole};
        IoRules {
            offset: 2000,
            slot: Some(1000),
            cells: IoCellNames {
                corner: Some("corner".into()),
                fillers: vec!["fill20".into(), "fill1".into()],
                bond_pad: None,
                bond_side: Some("north".into()),
                supply: [Some("vdd_pad".into()), None, None, None],
            },
            ring_nets: vec![
                crate::io::RingNetRule {
                    pin: "VCCD".into(),
                    net: "VDD".into(),
                },
                crate::io::RingNetRule {
                    pin: "VSS*".into(),
                    net: "VSS".into(),
                },
            ],
            pad_cells: vec![crate::io::IoPadCell {
                cell: "analog".into(),
                pad_pin: "P_PAD".into(),
                power_pins: vec!["VDDA".into()],
                ground_pins: vec!["VSSA".into(), "VSSD".into()],
            }],
            supply_nets: [
                Some("VDD".into()),
                Some("VSS".into()),
                None,
                Some("VSS".into()),
            ],
            groups: vec![IoGroup {
                name: "bus".into(),
                guide: "left".into(),
                ports: vec!["a[0]".into(), "a[1]".into()],
                ordered: true,
                spacing: Spacing::Pitch(30_000),
                from: Some(5000),
                to: None,
            }],
            pads: vec![IoPad {
                port: "clk".into(),
                guide: "top".into(),
                at: 100_000,
            }],
            supplies: vec![
                IoSupply {
                    name: "vdd0".into(),
                    role: SupplyRole::CorePower,
                    guide: "left".into(),
                    place: SupplyPlace::After("a[1]".into()),
                },
                IoSupply {
                    name: "vss0".into(),
                    role: SupplyRole::CoreGround,
                    guide: "top".into(),
                    place: SupplyPlace::At(7000),
                },
            ],
        }
    }

    pub(crate) fn sample() -> PinRecord {
        let iv = |edge, from, to| Interval { edge, from, to };
        PinRecord {
            geometry: Some(PinRequest {
                horizontal: vec!["met3".into()],
                vertical: vec!["met2".into(), "met4".into()],
                boundary: Some(PinBoundary::Die),
                min_spacing_tracks: Some(2),
                corner_keepout_um: Some(0.5),
            }),
            rules: PortRules {
                groups: vec![Group {
                    name: "data".into(),
                    ports: vec!["d[0]".into(), "d[1]".into()],
                    ordered: true,
                }],
                regions: vec![Region {
                    ports: vec!["d[0]".into(), "d[1]".into()],
                    interval: iv(Edge::Left, 100, 900),
                }],
                mirrors: vec![Mirror {
                    a: "p".into(),
                    b: "n".into(),
                }],
                excluded: vec![iv(Edge::Top, 0, 50)],
                layers: vec![LayerRule {
                    ports: vec!["p".into()],
                    layers: vec!["met4".into()],
                }],
            },
            io: Some(sample_io()),
            made: vec![
                MadePad {
                    name: "vdd0".into(),
                    cell: "pad_vdd".into(),
                    kind: MadeKind::SupplyPad,
                },
                MadePad {
                    name: "vss0".into(),
                    cell: "pad_vss".into(),
                    kind: MadeKind::SupplyPad,
                },
                MadePad {
                    name: "io_corner_left_bottom".into(),
                    cell: "corner".into(),
                    kind: MadeKind::Corner,
                },
                MadePad {
                    name: "clk".into(),
                    cell: "pad_clk".into(),
                    kind: MadeKind::Terminal,
                },
            ],
            ring: vec![RingRun {
                name: "io_corner_left_bottom".into(),
                cells: vec!["io_corner_left_bottom".into(), "vdd0".into()],
                pins: vec![
                    RingPin {
                        pin: "VCCD".into(),
                        net: "VDD".into(),
                        cells: vec!["io_corner_left_bottom".into(), "vdd0".into()],
                    },
                    RingPin {
                        pin: "VDDA".into(),
                        net: "io_corner_left_bottom.VDDA_RING".into(),
                        cells: vec!["io_corner_left_bottom".into()],
                    },
                ],
            }],
        }
    }

    #[test]
    fn the_record_round_trips_through_its_bytes() {
        let v = sample();
        let bytes = v.to_bytes().unwrap();
        assert_eq!(bytes[0], FORMAT);
        assert_eq!(PinRecord::from_bytes(&bytes).unwrap(), v);
    }

    #[test]
    fn bad_bytes_are_refused() {
        let v = sample();
        let mut bytes = v.to_bytes().unwrap();
        assert!(PinRecord::from_bytes(&[]).unwrap_err().contains("empty"));
        bytes.push(0);
        assert!(
            PinRecord::from_bytes(&bytes)
                .unwrap_err()
                .contains("canonical")
        );
        let mut other = v.to_bytes().unwrap();
        other[0] = 9;
        assert!(
            PinRecord::from_bytes(&other)
                .unwrap_err()
                .contains("format 9")
        );
    }

    #[test]
    fn an_invalid_record_is_refused() {
        let mut v = sample();
        v.rules.excluded[0].to = 0;
        let bytes = v.to_bytes().unwrap();
        assert!(
            PinRecord::from_bytes(&bytes)
                .unwrap_err()
                .contains("empty interval")
        );
        let mut v = sample();
        v.rules.regions[0].ports.push("p".into());
        v.rules.regions.push(Region {
            ports: vec!["p".into()],
            interval: v.rules.regions[0].interval,
        });
        let bytes = v.to_bytes().unwrap();
        assert!(
            PinRecord::from_bytes(&bytes)
                .unwrap_err()
                .contains("port `p` in two")
        );
        let mut v = sample();
        v.geometry.as_mut().unwrap().min_spacing_tracks = None;
        assert!(
            PinRecord::from_bytes(&v.to_bytes().unwrap())
                .unwrap_err()
                .contains("without a boundary or a spacing")
        );
    }

    #[test]
    fn the_io_rules_are_stored_and_a_record_without_them_round_trips() {
        let v = sample();
        let back = PinRecord::from_bytes(&v.to_bytes().unwrap()).unwrap();
        assert_eq!(back.io.as_ref().unwrap(), &sample_io());
        let mut none = sample();
        none.io = None;
        assert_eq!(
            PinRecord::from_bytes(&none.to_bytes().unwrap()).unwrap().io,
            None
        );
    }

    #[test]
    fn the_format_byte_is_one_and_another_byte_is_refused() {
        assert_eq!(FORMAT, 1);
        let mut bytes = sample().to_bytes().unwrap();
        bytes[0] = 2;
        let e = PinRecord::from_bytes(&bytes).unwrap_err();
        assert!(e.contains("format 2"), "{e}");
    }

    #[test]
    fn an_invalid_io_record_is_refused() {
        let refuse = |edit: &dyn Fn(&mut IoRules), want: &str| {
            let mut v = sample();
            edit(v.io.as_mut().unwrap());
            let err = PinRecord::from_bytes(&v.to_bytes().unwrap()).unwrap_err();
            assert!(err.contains(want), "{err}");
        };
        refuse(&|io| io.offset = -1, "negative I/O offset");
        refuse(
            &|io| io.groups[0].guide = "diagonal".into(),
            "bad I/O group `bus`",
        );
        refuse(
            &|io| io.pads[0].port = "a[0]".into(),
            "pad port a[0] is in io_group bus and in io_pad 1",
        );
        refuse(
            &|io| io.supplies[1].name = "vdd0".into(),
            "two io_supply tables are named vdd0",
        );
        refuse(
            &|io| io.groups[0].ports.push("a[0]".into()),
            "pad port a[0] is in io_group bus and in io_group bus",
        );
        // The checks of the tables that `build` makes hold for a stored record as well.
        refuse(
            &|io| {
                io.supplies[1].guide = "left".into();
                io.supplies[0].place = crate::io::SupplyPlace::After("vss0".into());
                io.supplies[1].place = crate::io::SupplyPlace::After("vdd0".into());
            },
            "leads back to it",
        );
        refuse(
            &|io| io.supplies[0].place = crate::io::SupplyPlace::After("nowhere".into()),
            "after nowhere, which is neither a pad port",
        );
        refuse(
            &|io| io.supplies[0].place = crate::io::SupplyPlace::After("clk".into()),
            "on the left guide and after clk, which is on the top guide",
        );
        refuse(
            &|io| io.groups[0].ordered = false,
            "which is in an io_group that is not ordered",
        );
        refuse(
            &|io| {
                io.supplies[1].guide = "left".into();
                io.supplies[1].place = crate::io::SupplyPlace::After("a[1]".into());
            },
            "are both directly after a[1]",
        );
        refuse(
            &|io| io.supplies[1].name = "clk".into(),
            "has the name of the pad port clk",
        );
        refuse(
            &|io| io.supply_nets[2] = Some(String::new()),
            "io_power is an empty name",
        );
        refuse(
            &|io| io.supply_nets[0] = Some("VSS".into()),
            "net VSS to core_power and to core_ground",
        );
        refuse(
            &|io| io.cells.fillers = vec!["f".into(), "f".into()],
            "fillers names f twice",
        );
        refuse(
            &|io| io.cells.bond_side = Some("up".into()),
            "bond side that is not north, south, east or west",
        );
    }

    #[test]
    fn an_invalid_ring_is_refused() {
        let refuse = |edit: &dyn Fn(&mut PinRecord), want: &str| {
            let mut v = sample();
            edit(&mut v);
            let err = PinRecord::from_bytes(&v.to_bytes().unwrap()).unwrap_err();
            assert!(err.contains(want), "{err}");
        };
        let run = |name: &str, cell: &str| RingRun {
            name: name.into(),
            cells: vec![cell.into()],
            pins: Vec::new(),
        };
        refuse(&|v| v.ring[0].cells.push("vdd0".into()), "a cell twice");
        refuse(&|v| v.ring[0].cells.clear(), "no cell");
        refuse(&|v| v.ring[0].pins.swap(0, 1), "segments out of order");
        refuse(
            &|v| v.ring[0].pins[0].net.clear(),
            "empty name, net or cell list",
        );
        refuse(
            &|v| v.ring[0].pins[0].cells.clear(),
            "empty name, net or cell list",
        );
        refuse(
            &|v| v.ring[0].pins[0].cells.push("elsewhere".into()),
            "not in the run",
        );
        refuse(&|v| v.ring[0].name.clear(), "empty name");
        refuse(
            &|v| {
                v.ring = vec![run("b", "x"), run("a", "y")];
            },
            "out of order",
        );
        refuse(
            &|v| v.ring = vec![run("a", "x"), run("b", "x")],
            "a cell twice",
        );
        refuse(
            &|v| v.io.as_mut().unwrap().ring_nets.swap(0, 1),
            "io_ring_nets entries",
        );
        refuse(
            &|v| v.io.as_mut().unwrap().ring_nets[0].net = "clk".into(),
            "name of a pad port",
        );
        let ok = sample();
        assert_eq!(ok.ring.len(), 1);
        assert_eq!(ok.io.as_ref().unwrap().ring_net("VSSIO"), Some("VSS"));
        assert_eq!(ok.io.as_ref().unwrap().ring_net("VCCD"), Some("VDD"));
        assert_eq!(ok.io.as_ref().unwrap().ring_net("VDDIO"), None);
    }

    #[test]
    fn a_made_list_out_of_order_or_with_a_repeat_is_refused() {
        let pad = |n: &str, c: &str| MadePad {
            name: n.to_owned(),
            cell: c.to_owned(),
            kind: MadeKind::SupplyPad,
        };
        let of = |k: MadeKind, n: &str| MadePad {
            kind: k,
            ..pad(n, "c")
        };
        for made in [
            vec![pad("b", "c"), pad("a", "c")],
            vec![pad("a", "c"), pad("a", "d")],
            vec![pad("", "c")],
            vec![pad("a", "")],
            // The kinds are in order: a corner cannot come before a supply pad.
            vec![of(MadeKind::Corner, "a"), of(MadeKind::SupplyPad, "b")],
            vec![of(MadeKind::Terminal, "a"), of(MadeKind::Terminal, "a")],
        ] {
            let mut v = sample();
            v.made = made;
            let bytes = v.to_bytes().unwrap();
            let e = PinRecord::from_bytes(&bytes).unwrap_err();
            assert!(e.contains("list of made instances"), "{e}");
        }
    }
}
