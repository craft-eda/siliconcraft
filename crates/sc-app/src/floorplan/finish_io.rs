//! `floorplan.finish_io`: the corners, fillers, bond pads, supply connection and pad port
//! terminals of the I/O ring, from the pads as they are.
//!
//! The plan is `sc_floorplan::finish::plan`; this command reads the design, calls it and applies
//! the plan in one transaction: what an earlier run made is deleted, then the cells are made and
//! placed, the supply pins connected, and the terminals added. A failed step changes nothing.

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Registry as _, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_core::geom::Orient;
use sc_db::{MasterRef, PlaceStatus};
use sc_floorplan::codes;
use sc_floorplan::finish::{NetRef, Options, Target};
use sc_kernel::Ctx;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::pins::context;
use crate::registry::Registry;

pub(crate) fn add(reg: &mut Registry) {
    reg.add(Box::new(FinishIoCmd));
}

/// The parameters of `floorplan.finish_io`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FinishIoParams {
    /// Fill each guide that has pads, from corner to corner, the largest filler first. Not
    /// given: true (note `FLP0121`).
    #[serde(default)]
    pub fill: Option<bool>,
    /// Make a corner cell where two guides with pads meet. Not given: true (note `FLP0121`).
    #[serde(default)]
    pub corners: Option<bool>,
    /// Make a bond pad on each pad when `io_cells bond_pad` names one. Not given: true (note
    /// `FLP0121`).
    #[serde(default)]
    pub bond_pads: Option<bool>,
    /// Connect the supply pins of the ring to the nets of `io_supply_nets`. Not given: true
    /// (note `FLP0121`).
    #[serde(default)]
    pub connect: Option<bool>,
}

/// The output of `floorplan.finish_io`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct FinishIoOut {
    /// The corner cells made.
    pub corners: u32,
    /// The fillers made.
    pub fillers: u32,
    /// The bond pads made.
    pub bond_pads: u32,
    /// The terminals made (one for each pad port).
    pub terminals: u32,
    /// The supply pins connected.
    pub connected: u32,
    /// The supply nets made because the top module did not have them.
    pub nets_made: u32,
    /// The cells an earlier run made that are deleted.
    pub deleted: u32,
    /// The runs of the ring (maximal chains of abutting cells) after the finish.
    pub runs: u32,
    /// The guides that have pads, in guide order.
    pub guides: Vec<String>,
}

struct FinishIoCmd;

fn count(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

impl Command<Ctx> for FinishIoCmd {
    type Params = FinishIoParams;
    type Output = FinishIoOut;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "floorplan.finish_io",
            "Finish the I/O ring: corners, fillers, bond pads, supply connection and terminals",
            CommandKind::Mutation,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_description(
            "Completes the I/O ring from the pads as `floorplan.place_pads` placed them, and can be run again after any pad change: it first deletes what an earlier run made (the corners, fillers and bond pads listed in the pin rule record, and the pins of the pad ports), then builds again. A run is a maximal chain of abutting I/O cells; the supply connection is by pin name along the ring and the checks of `floorplan.pin_check` are per run.\n\n\
            `corners`: a corner cell where two guides with pads meet (`io_cells corner`, else the one corner the library decides: `FLP0101`). Its square is reserved: a pad that overlaps it is `FLP0100`. The corner is turned so that the two sides on which it abuts its neighbours face the two guides; those sides come from its LEF corner subclass or, without one, from the two sides whose edges carry pin shapes (`FLP0102`), and the cell keeps its size. `fill`: each guide that has pads is filled from its start to its end (between the corners where there are some) with the fillers of `io_cells fillers`, else those the library decides (`FLP0103`), the largest filler first; a gap that does not fill exactly is `FLP0104` with its position and length. `bond_pads`: one bond pad of `io_cells bond_pad` on each signal pad, centred on its pad pin, turned like the pad and connected to the net of the pad pin (note `FLP0119` when none is named). `connect`: the supply pins of the ring (the pad pin of each supply role: its Liberty pad pin of the polarity, else its only LEF pin of that use, `FLP0107`) are connected to the nets of `io_supply_nets`; a net the top module does not have is made (note `FLP0109`), and a pin on another net is `FLP0108`. The terminal of a pad port is the largest shape of its pad pin (or of its bond pad) as a fixed I/O pin, and the pins of the pad port on the die edge are deleted (`FLP0118` without a shape).\n\n\
            Every cell comes from `io_cells` or the library roles, and nothing is assumed. The cells are named `io_corner_<corner>`, `io_fill_<guide>_<position>` and `io_bond_<pad>` (`FLP0106` when another instance has the name). A pad that is not placed is `FLP0098`, one that is off its guide `FLP0099`, two that overlap `FLP0105`. One transaction, undoable; a failed step changes nothing.",
        )
        .with_examples(const { &[Example::flow(
            "Finish the pad ring of the IHP I/O library",
            concat!(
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
params = { file = "crates/sc-io/testdata/pinrules/ihp_ring.toml" }

[[step]]
path = "pads"
command = "floorplan.place_pads"
params = { require = "clean" }
"#,
                r#"
[[step]]
path = "ring"
command = "floorplan.finish_io"
params = { fill = true, corners = true, bond_pads = false, connect = true }
"#
            ),
        )]})
        .with_see_also(&["floorplan.place_pads", "floorplan.pin_rules", "floorplan.pin_check", "floorplan.write_pin_rules"])
        .with_diagnostics(&["FLP0080", "FLP0081", "FLP0090", "FLP0092", "FLP0098", "FLP0099", "FLP0100", "FLP0101", "FLP0102", "FLP0103", "FLP0104", "FLP0105", "FLP0106", "FLP0107", "FLP0108", "FLP0109", "FLP0118", "FLP0119", "FLP0121", "PIN0009", "PIN0050", "PIN0051", "PIN0052", "PIN0054", "PIN0055", "PIN0063", "FLP0009", "FLP0010"])
        .with_undoable(true)
        .with_facts(
            &[Fact::Library, Fact::Netlist, Fact::Floorplan],
            &[],
            &[Fact::Parasitics],
        )
    }

    #[allow(clippy::too_many_lines, reason = "one transaction, step by step")]
    fn run(&self, ctx: &mut Ctx, p: FinishIoParams) -> Result<FinishIoOut, Diagnostic> {
        let mut notes = Vec::new();
        let mut defaulted: Vec<&str> = Vec::new();
        let mut flag = |name: &'static str, v: Option<bool>| {
            v.unwrap_or_else(|| {
                defaulted.push(name);
                true
            })
        };
        let opts = Options {
            fill: flag("fill", p.fill),
            corners: flag("corners", p.corners),
            bond_pads: flag("bond_pads", p.bond_pads),
            connect: flag("connect", p.connect),
        };
        if !defaulted.is_empty() {
            notes.push(Diagnostic::new(
                codes::IO_FINISH_DEFAULT,
                format!("{} not given: true", defaulted.join(", ")),
            ));
        }
        let snap = ctx.db.snapshot();
        let d = &snap.design;
        let (libs, top) = context(d)?;
        let plan = sc_floorplan::finish::plan(d, libs, top, &opts)?;
        notes.extend(plan.notes.iter().cloned());
        let record = sc_pins::record_of(d).cloned();
        drop(snap);
        let mut tx = ctx.db.begin();
        let applied = (|| {
            for inst in &plan.deletes {
                tx.delete_inst(*inst)?;
            }
            for pin in &plan.remove_pins {
                tx.delete_io_pin(*pin)?;
            }
            let mut nets = Vec::new();
            for name in &plan.new_nets {
                nets.push(tx.add_net(name, top)?);
            }
            let mut insts = Vec::new();
            for c in &plan.cells {
                let id = tx.add_inst(&c.name, top, MasterRef::LibCell(c.cell))?;
                tx.place(id, c.at, c.orient, PlaceStatus::Fixed)?;
                insts.push(id);
            }
            for c in &plan.connects {
                let inst = match c.target {
                    Target::Inst(i) => i,
                    Target::Cell(k) => insts[k],
                };
                let pin = match c.existing {
                    Some(p) => p,
                    None => tx.add_pin(inst, &c.pin)?,
                };
                let net = match c.net {
                    NetRef::Existing(n) => n,
                    NetRef::New(k) => nets[k],
                };
                tx.connect(pin, Some(net))?;
            }
            for t in &plan.terminals {
                let pin = tx.add_io_pin(t.port)?;
                tx.set_io_pin_shape(pin, Some(t.layer), t.shape)?;
                tx.place_io_pin(pin, t.at, Orient::N, PlaceStatus::Fixed)?;
            }
            if let Some(mut rec) = record
                && rec.made != plan.made
            {
                rec.made.clone_from(&plan.made);
                tx.set_extension(std::sync::Arc::new(rec))?;
            }
            Ok::<(), sc_db::DbError>(())
        })();
        if let Err(e) = applied {
            drop(tx);
            return Err(Diagnostic::from(e));
        }
        let _ = tx.commit("floorplan.finish_io");
        for n in notes {
            ctx.env.emit(n);
        }
        let of = |k: sc_pins::MadeKind| plan.cells.iter().filter(|c| c.kind == k).count();
        Ok(FinishIoOut {
            corners: count(of(sc_pins::MadeKind::Corner)),
            fillers: count(of(sc_pins::MadeKind::Filler)),
            bond_pads: count(of(sc_pins::MadeKind::BondPad)),
            terminals: count(plan.terminals.len()),
            connected: count(plan.connects.len()),
            nets_made: count(plan.new_nets.len()),
            deleted: count(plan.deletes.len()),
            runs: count(plan.runs),
            guides: plan.guides.iter().map(|g| (*g).to_owned()).collect(),
        })
    }
}
