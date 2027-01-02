//! `floorplan.blockage`: add hard placement blockages from rectangles in microns.

use craft_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use craft_api::diag::Diagnostic;
use craft_api::fact::Fact;
use craft_db::BlockageKind;
use craft_kernel::Ctx;
use sc_floorplan::blockage::blockages;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub(crate) fn add(reg: &mut dyn craft_api::command::Registry<craft_kernel::Ctx>) {
    reg.add(Box::new(BlockageCmd));
}

/// The parameters of `floorplan.blockage`. None has a default.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BlockageParams {
    /// The rectangles in microns, each `[xlo, ylo, xhi, yhi]`. Each must lie inside the die.
    pub rects_um: Vec<[f64; 4]>,
}

/// The output of `floorplan.blockage`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct BlockageOut {
    /// The placement blockages added.
    pub blockages: u32,
}

struct BlockageCmd;

impl Command<Ctx> for BlockageCmd {
    type Params = BlockageParams;
    type Output = BlockageOut;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "floorplan.blockage",
            "Add hard placement blockages from rectangles",
            CommandKind::Mutation,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_description(
            "Adds one hard placement blockage per rectangle of `rects_um`, each `[xlo, ylo, xhi, yhi]` in microns. Standard cells are then not legal inside it: `place.legalize` moves them out, and detailed placement keeps them out. Use it for an area that the halo of `floorplan.macro_halos` does not cover, such as the opening of a channel next to a macro corner.\n\n\
            Every rectangle must lie inside the die; nothing is clipped. A blockage with the same rectangle that the design already has is not added again, so a second run changes nothing. An empty list is `FLP0161`; a value that is not finite or a rectangle that is not a box is `FLP0162`; a rectangle outside the die is `FLP0163`; a value that is not a whole number of database units is `FLP0164`; a design without a die is `FLP0165`.",
        )
        .with_examples(const { &[Example::script(
            "A blockage of 4 by 4 um in the lower left of the core",
            r"lib.load -corner tt -sclib out/help/hd.sclib -label load
io.read_verilog -files crates/sc-io/testdata/verilog/sky130_flat.v -label netlist
floorplan.init -utilisation 0.5 \
    -aspect_ratio 1.0 \
    -core_margin_um 2.0 \
    -site unithd \
    -io_layers_horizontal met3 \
    -io_layers_vertical met2 \
    -label floorplan
floorplan.blockage -rects_um {{2.0 2.0 6.0 6.0}} -label blockage
",
        )]})
        .with_see_also(&["floorplan.init", "floorplan.macro_halos", "place.legalize"])
        .with_diagnostics(&[
            "FLP0009", "FLP0010", "FLP0161", "FLP0162", "FLP0163", "FLP0164", "FLP0165",
        ])
        .with_undoable(true)
        .with_facts(
            &[Fact::Library, Fact::Netlist, Fact::Floorplan],
            &[],
            &[Fact::Legal, Fact::Parasitics, Fact::GlobalRouted],
        )
    }

    fn run(&self, ctx: &mut Ctx, p: BlockageParams) -> Result<BlockageOut, Diagnostic> {
        let snap = ctx.db.snapshot();
        let rects = blockages(&snap, &p.rects_um)?;
        if !rects.is_empty() {
            let mut t = ctx.db.begin();
            for r in &rects {
                if let Err(e) = t.add_blockage(BlockageKind::Placement, *r, 0.0, None) {
                    drop(t);
                    return Err(Diagnostic::from(e));
                }
            }
            let _ = t.commit("floorplan.blockage");
        }
        let n = u32::try_from(rects.len()).unwrap_or(u32::MAX);
        ctx.env
            .events
            .metric(None, "floorplan.blockage.blockages", f64::from(n));
        Ok(BlockageOut { blockages: n })
    }
}
