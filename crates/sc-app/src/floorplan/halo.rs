//! `floorplan.macro_halos`: fix the placed macros and keep cells out of a halo around each.

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Registry as _, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_core::geom::Point;
use sc_db::{BlockageKind, PlaceStatus};
use sc_floorplan::halo::macro_halos;
use sc_kernel::Ctx;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::registry::Registry;

pub(crate) fn add(reg: &mut Registry) {
    reg.add(Box::new(MacroHalosCmd));
}

/// The parameters of `floorplan.macro_halos`. None has a default.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MacroHalosParams {
    /// The halo in microns: the distance from the edge of each macro that holds no standard
    /// cell.
    pub halo_um: f64,
}

/// The output of `floorplan.macro_halos`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct MacroHalosOut {
    /// The placed macros.
    pub macros: u32,
    /// The macros that the step fixed.
    pub fixed: u32,
    /// The placement blockages added.
    pub blockages: u32,
}

struct MacroHalosCmd;

impl Command<Ctx> for MacroHalosCmd {
    type Params = MacroHalosParams;
    type Output = MacroHalosOut;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "floorplan.macro_halos",
            "Fix the placed macros and block a halo around each",
            CommandKind::Mutation,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_description(
            "Fixes every placed macro (block instance) where it is and adds one hard placement blockage per macro: its outline grown by `halo_um` on every side and clipped to the die. The blockage covers the macro, which the legality check allows for a fixed object. Standard cells inside a halo are then not legal: `place.legalize` moves them out, and detailed placement keeps them out.\n\n\
            A blockage the design already has is not added again, so a second run changes nothing. A halo that is not a finite length of 0 or more is `FLP0050`; a macro that is not placed is `FLP0051`; a macro whose outline or halo leaves the database units is `FLP0052`.",
        )
        .with_examples(const { &[Example::flow(
            "Halos of 2 um after placement (this netlist has no macro)",
            r#"[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/help/hd.sclib"] }

[[step]]
path = "netlist"
command = "io.read_verilog"
params = { files = ["crates/sc-io/testdata/verilog/sky130_flat.v"] }

[[step]]
path = "floorplan"
command = "floorplan.init"
params = { utilisation = 0.5, aspect_ratio = 1.0, core_margin_um = 2.0, site = "unithd", io_layers_horizontal = ["met3"], io_layers_vertical = ["met2"] }

[[step]]
path = "halos"
command = "floorplan.macro_halos"
params = { halo_um = 2.0 }
"#,
        )]})
        .with_see_also(&["floorplan.init", "place.legalize"])
        .with_diagnostics(&["FLP0009", "FLP0010", "FLP0050", "FLP0051", "FLP0052"])
        .with_undoable(true)
        .with_facts(
            &[Fact::Library, Fact::Netlist, Fact::Floorplan],
            &[],
            &[Fact::Legal, Fact::Parasitics, Fact::GlobalRouted],
        )
    }

    fn run(&self, ctx: &mut Ctx, p: MacroHalosParams) -> Result<MacroHalosOut, Diagnostic> {
        let snap = ctx.db.snapshot();
        let plan = macro_halos(&snap, p.halo_um)?;
        let d = &snap.design;
        let mut t = ctx.db.begin();
        let applied = (|| {
            for id in &plan.fix {
                let i = id.raw();
                let at = Point {
                    x: *d.insts.x.get(i),
                    y: *d.insts.y.get(i),
                };
                t.place(*id, at, *d.insts.orient.get(i), PlaceStatus::Fixed)?;
            }
            for r in &plan.blockages {
                t.add_blockage(BlockageKind::Placement, *r, 0.0, None)?;
            }
            Ok::<(), sc_db::DbError>(())
        })();
        if let Err(e) = applied {
            drop(t);
            return Err(Diagnostic::from(e));
        }
        if plan.fix.is_empty() && plan.blockages.is_empty() {
            drop(t);
        } else {
            let _ = t.commit("floorplan.macro_halos");
        }
        let n = |v: usize| u32::try_from(v).unwrap_or(u32::MAX);
        ctx.env.events.metric(
            None,
            "floorplan.macro_halos.blockages",
            f64::from(n(plan.blockages.len())),
        );
        Ok(MacroHalosOut {
            macros: n(plan.macros.len()),
            fixed: n(plan.fix.len()),
            blockages: n(plan.blockages.len()),
        })
    }
}
