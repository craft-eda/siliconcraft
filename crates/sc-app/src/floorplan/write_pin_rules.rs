//! `floorplan.write_pin_rules`: the pins and the pads as they are, written as a rule file.

use std::collections::BTreeSet;

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Registry as _, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_core::id::PortId;
use sc_db::PlaceStatus;
use sc_kernel::Ctx;
use sc_pins::PinBoundary;
use sc_pins::io::GUIDES;
use sc_pins::slots::{Edge, along, edge_of};
use sc_pins::write::{PadRow, PinRow, SupplyRow, write};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::pins::{boundary_of, context, top_ports};
use crate::registry::Registry;

pub(crate) fn add(reg: &mut Registry) {
    reg.add(Box::new(WritePinRulesCmd));
}

/// The parameters of `floorplan.write_pin_rules`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WritePinRulesParams {
    /// The pin rule file to write.
    pub out: String,
}

/// The output of `floorplan.write_pin_rules`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct WritePinRulesOut {
    /// The file written.
    pub out: String,
    /// The signal pads written at their positions.
    pub pads: u32,
    /// The supply pads written at their positions.
    pub supplies: u32,
    /// The pins on the pin boundary written at their positions.
    pub pins: u32,
}

struct WritePinRulesCmd;

fn count(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

impl Command<Ctx> for WritePinRulesCmd {
    type Params = WritePinRulesParams;
    type Output = WritePinRulesOut;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "floorplan.write_pin_rules",
            "Write the pins and the pads as they are as a pin rule file",
            CommandKind::Query,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_description(
            "Writes the stored pin rules with the pads and the pins at the positions they have now, as a file that `floorplan.pin_rules` reads. Reading it back and running `floorplan.place_pads` and `floorplan.place_pins` puts every pad and pin where it is.\n\n\
            The stored geometry, groups, regions, mirrors, exclusions and layer rules are written as they are. Every pad of the ring is written as a pad at an absolute position (`io_pad`, `io_supply` with `at_um`), which carries its order and position and replaces the I/O groups and the `after` places; the `io`, `io_cells` and `io_supply_nets` tables are written as stored. A pin of a port that no stored region holds is written as a region of one database unit at its position, with a layer rule when the port has none. Pads that are not placed are `FLP0098`; a pin off the edges of the boundary is left out. It changes nothing.",
        )
        .with_examples(const { &[Example::flow(
            "Write the pad ring as a rule file",
            r#"[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/help/io.sclib"] }

[[step]]
path = "netlist"
command = "io.read_verilog"
params = { files = ["crates/sc-io/testdata/verilog/ihp_pads.v"] }

[[step]]
path = "die"
command = "io.read_placed_def"
params = { def = "crates/sc-io/testdata/def/ihp_pads.def" }

[[step]]
path = "rules"
command = "floorplan.pin_rules"
params = { file = "crates/sc-io/testdata/pinrules/ihp_pads.toml" }

[[step]]
path = "pads"
command = "floorplan.place_pads"
params = { require = "clean" }

[[step]]
path = "write"
command = "floorplan.write_pin_rules"
params = { out = "out/help/ihp_pads_now.toml" }
"#,
        )]})
        .with_see_also(&["floorplan.pin_rules", "floorplan.place_pads", "floorplan.finish_io"])
        .with_diagnostics(&["FLP0080", "FLP0081", "FLP0098", "IO0002", "PIN0009", "PIN0050"])
        .with_outputs(&["out"])
        .with_facts(&[Fact::Library, Fact::Netlist, Fact::Floorplan], &[], &[])
    }

    #[allow(
        clippy::too_many_lines,
        clippy::many_single_char_names,
        reason = "the pads, then the pins, then the file"
    )]
    fn run(&self, ctx: &mut Ctx, p: WritePinRulesParams) -> Result<WritePinRulesOut, Diagnostic> {
        let snap = ctx.db.snapshot();
        let d = &snap.design;
        let (libs, top) = context(d)?;
        let record = sc_pins::record_of(d).cloned().unwrap_or_default();
        let units = i64::from(libs.dbu_per_micron());
        let (mut pads, mut supplies) = (Vec::new(), Vec::new());
        let mut pad_ports: BTreeSet<PortId> = BTreeSet::new();
        if let Some(die) = d.die
            && record.io.is_some()
            && let Some(io) = &record.io
        {
            let ring = sc_floorplan::ring::collect(d, libs, top, io, &record.made, &[])?;
            sc_floorplan::ring::complete(&ring)?;
            pad_ports = ring.pad_list.iter().map(|q| q.port).collect();
            let mut cells: Vec<_> = ring.pads.iter().collect();
            cells.sort_by_key(|c| {
                let g = c.guide.unwrap_or("bottom");
                (
                    GUIDES.iter().position(|x| *x == g).unwrap_or(0),
                    sc_floorplan::ring::pos_len(g, die, c.b).0,
                    c.name.clone(),
                )
            });
            for c in cells {
                let guide = c.guide.unwrap_or("bottom");
                let at = sc_floorplan::ring::pos_len(guide, die, c.b).0;
                match c.kind {
                    sc_floorplan::ring::Kind::Signal => pads.push(PadRow {
                        port: c.name.clone(),
                        guide: guide.to_owned(),
                        at,
                    }),
                    sc_floorplan::ring::Kind::Supply(role) => supplies.push(SupplyRow {
                        name: c.name.clone(),
                        role,
                        guide: guide.to_owned(),
                        at,
                    }),
                    _ => {}
                }
            }
        }
        // The pins on the boundary of the pin geometry.
        let mut pins: Vec<PinRow> = Vec::new();
        let mut edge_len = [0_i64; 4];
        if let Some(req) = &record.geometry {
            let boundary = boundary_of(d, libs, req.boundary.unwrap_or(PinBoundary::Die))?;
            let (w, h) = (
                i64::from(boundary.hi.x) - i64::from(boundary.lo.x),
                i64::from(boundary.hi.y) - i64::from(boundary.lo.y),
            );
            edge_len = [w, h, w, h];
            let (ids, names) = top_ports(d, top);
            let t = &d.io_pins;
            let mut seen: BTreeSet<usize> = BTreeSet::new();
            for i in 0..t.len() {
                if !*t.alive.get(i) || *t.status.get(i) == PlaceStatus::Unplaced {
                    continue;
                }
                let Some(port) = ids.iter().position(|q| q == t.port.get(i)) else {
                    continue;
                };
                if pad_ports.contains(&ids[port]) || !seen.insert(port) {
                    continue;
                }
                let at = *t.at.get(i);
                let Some(edge) = edge_of(boundary, at) else {
                    seen.remove(&port);
                    continue;
                };
                let origin = if edge.along_x() {
                    boundary.lo.x
                } else {
                    boundary.lo.y
                };
                let layer = t
                    .layer_of(sc_core::id::IoPinId::new(i))
                    .map(|l| libs.layers()[l.index()].name.clone());
                let listed = layer
                    .as_ref()
                    .filter(|n| req.horizontal.contains(n) || req.vertical.contains(n))
                    .cloned();
                pins.push(PinRow {
                    port: names[port].clone(),
                    edge,
                    at: along(edge, at) - i64::from(origin),
                    layer: listed,
                });
            }
            let _ = Edge::ALL;
        }
        let text = write(&record, units, edge_len, &pads, &supplies, &pins);
        drop(snap);
        std::fs::write(&p.out, text)
            .map_err(|e| Diagnostic::new(sc_io::IO0002, format!("cannot write {}: {e}", p.out)))?;
        Ok(WritePinRulesOut {
            out: p.out,
            pads: count(pads.len()),
            supplies: count(supplies.len()),
            pins: count(pins.len()),
        })
    }
}
