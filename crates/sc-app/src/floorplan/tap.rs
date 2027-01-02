//! `floorplan.tapcells`: well tap cells and end caps along the rows.

use craft_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use craft_api::diag::Diagnostic;
use craft_api::fact::Fact;
use craft_db::{MasterRef, PlaceStatus};
use craft_kernel::Ctx;
use sc_floorplan::tap::{TapCover, TapParams, tapcells};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub(crate) fn add(reg: &mut dyn craft_api::command::Registry<craft_kernel::Ctx>) {
    reg.add(Box::new(TapCellsCmd));
}

/// The parameters of `floorplan.tapcells`. None has a default.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TapCellsParams {
    /// The well tap master on the row site: of class `CORE WELLTAP`, or `CORE` with only power and ground pins.
    pub tap_master: String,
    /// The tap distance in microns: taps of a row are twice this apart (once on the bottom
    /// and top rows), rounded down to whole tap widths, and adjacent rows are offset.
    pub distance_um: f64,
    /// The end cap master, placed at both ends of every row. Not given: no end caps.
    #[serde(default)]
    pub endcap_master: Option<String>,
    /// Which placed instances cover a tap position: `placed`, every placed instance, or
    /// `fixed`, fixed ones only, so that a tap may land on a movable cell, which `place.legalize`
    /// with `scope = "illegal"` then moves. Not given: `placed`.
    #[serde(default)]
    pub cover: Option<TapCoverParam>,
}

/// Which placed instances cover a tap position.
#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TapCoverParam {
    /// Every placed instance.
    Placed,
    /// Fixed instances only.
    Fixed,
}

/// The output of `floorplan.tapcells`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct TapCellsOut {
    /// The tap cells added.
    pub taps: u32,
    /// The end caps added.
    pub endcaps: u32,
    /// End cap positions that were covered.
    pub endcaps_skipped: u32,
}

struct TapCellsCmd;

impl Command<Ctx> for TapCellsCmd {
    type Params = TapCellsParams;
    type Output = TapCellsOut;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "floorplan.tapcells",
            "Insert well tap cells and end caps",
            CommandKind::Mutation,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_description(
            "Adds fixed well tap cells along every row in a checkerboard, and end caps at both ends of every row when `endcap_master` is given.\n\n\
            The pitch of a row is the tap width times the whole number of tap widths in twice `distance_um` (once `distance_um` on the bottom and top rows). A row in orientation `N` starts at half its pitch from the left end, the bottom and top rows and the other rows at their whole pitch, so the taps of adjacent rows alternate. A position is snapped up to the site grid; when a placed instance (only a fixed one with `cover = \"fixed\"`, for taps put in after the macros are placed, the movable cells under them then legalised away), a placement blockage or an end cap covers it, the first free site within one pitch is taken, and a position without one is counted in the note `FLP0034`. Where a fixed macro or a hard placement blockage cuts a row, taps are added so that every free site has a tap in reach (the note `FLP0154` counts sites that stay unserved). The cells take the orientation of their row and are named `TAP_<row>_<k>`, `ENDCAP_<row>_L` and `ENDCAP_<row>_R`.\n\n\
            The distance used is stored in the design (the extension `tap`), so `place.check` judges the taps by it.\n\n\
            A tap master of class `CORE` with only power and ground pins is used as a tap cell with the note `FLP0168`. A master of another class that is not `CORE WELLTAP`, a `CORE` master with a signal pin, a master not of the row site or not allowed in the orientation of a row, or a distance below the tap width, is `FLP0032`; a name that is taken is `FLP0033`.",
        )
        .with_examples(const { &[Example::script(
            "Insert sky130 tap cells every 14 um",
            r"lib.load -corner tt -sclib out/help/hd.sclib -label load
io.read_verilog -files crates/sc-io/testdata/verilog/sky130_flat.v -label netlist
floorplan.init -utilisation 0.5 \
    -aspect_ratio 1.0 \
    -core_margin_um 2.0 \
    -site unithd \
    -io_layers_horizontal met3 \
    -io_layers_vertical met2 \
    -label floorplan
floorplan.tapcells -tap_master sky130_fd_sc_hd__tapvpwrvgnd_1 -distance_um 14.0 -label taps
",
        )]})
        .with_see_also(&["floorplan.init", "floorplan.pdn"])
        .with_diagnostics(&["FLP0009", "FLP0010", "FLP0032", "FLP0033", "FLP0034", "FLP0036", "FLP0154", "FLP0168"])
        .with_undoable(true)
        .with_plain_strings(&["tap_master", "endcap_master"])
        .with_facts(
            &[Fact::Library, Fact::Netlist, Fact::Floorplan],
            &[],
            &[Fact::Legal, Fact::Parasitics, Fact::GlobalRouted],
        )
    }

    fn run(&self, ctx: &mut Ctx, p: TapCellsParams) -> Result<TapCellsOut, Diagnostic> {
        let snap = ctx.db.snapshot();
        let plan = tapcells(
            &snap,
            &TapParams {
                tap_master: p.tap_master,
                distance_um: p.distance_um,
                endcap_master: p.endcap_master,
                cover: match p.cover {
                    None | Some(TapCoverParam::Placed) => TapCover::Placed,
                    Some(TapCoverParam::Fixed) => TapCover::Fixed,
                },
            },
        )?;
        let top = snap.design.top.ok_or_else(|| {
            Diagnostic::new(sc_floorplan::codes::NO_TOP, "the design has no top module")
        })?;
        let mut t = ctx.db.begin();
        let applied = (|| {
            for i in &plan.insts {
                let id = t.add_inst(
                    craft_db::ROOT_SCOPE,
                    &i.name,
                    top,
                    MasterRef::LibCell(i.cell),
                )?;
                t.place(id, i.at, i.orient, PlaceStatus::Fixed)?;
            }
            if plan.taps > 0
                && let Some(rec) = sc_floorplan::TapRecord::new(plan.distance, &plan.tap_master)
            {
                t.set_extension(std::sync::Arc::new(rec))?;
            }
            Ok::<(), craft_db::DbError>(())
        })();
        if let Err(e) = applied {
            drop(t);
            return Err(Diagnostic::from(e));
        }
        if !plan.insts.is_empty() {
            let _ = t.commit("floorplan.tapcells");
        }
        for n in plan.notes {
            ctx.env.emit(n);
        }
        ctx.env
            .events
            .metric(None, "floorplan.tapcells.taps", f64::from(plan.taps));
        ctx.env
            .events
            .metric(None, "floorplan.tapcells.endcaps", f64::from(plan.endcaps));
        Ok(TapCellsOut {
            taps: plan.taps,
            endcaps: plan.endcaps,
            endcaps_skipped: plan.endcaps_skipped,
        })
    }
}
