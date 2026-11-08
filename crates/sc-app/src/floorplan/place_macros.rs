//! `floorplan.place_macros`: place the macros with an automatic placer chosen by name.
//!
//! The problem, the placers and the check of their result are in `sc-macro`; this command
//! reads the levers, runs the chosen placer, runs the checks of the manual placement
//! (`sc_floorplan::macro_place`) on the result and commits the macros fixed in one
//! transaction.

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Registry as _, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_api::knob::Knobs as _;
use sc_db::PlaceStatus;
use sc_floorplan::macro_place::{MacroAt, place_macros};
use sc_kernel::Ctx;
use sc_macro::hier::MacroHierKnobs;
use sc_macro::{Problem, Request, verify};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::registry::Registry;

pub(crate) fn add(reg: &mut Registry) {
    sc_api::command::Registry::add_knobs(reg, MacroHierKnobs::defs());
    reg.add(Box::new(PlaceMacrosCmd));
}

/// The macro placer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum PlacerParam {
    /// Clusters from the logical hierarchy, sequence pair annealing, tiles by master (knobs
    /// `floorplan.macro_hier`).
    Hier,
}

impl PlacerParam {
    fn name(self) -> &'static str {
        match self {
            PlacerParam::Hier => "hier",
        }
    }
}

/// The parameters of `floorplan.place_macros`. None has a default.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PlaceMacrosParams {
    /// The placer: `hier`.
    pub placer: PlacerParam,
    /// The keep-out of a macro side without signal pins, in microns: the halo of the kit.
    pub halo_um: f64,
    /// The channel between macros whose pin sides face each other, in microns, along x and
    /// along y; a side with signal pins keeps half of it free.
    pub channel_um: [f64; 2],
}

/// The output of `floorplan.place_macros`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct PlaceMacrosOut {
    /// The placer that ran.
    pub placer: String,
    /// The macros placed, fixed.
    pub placed: u32,
}

struct PlaceMacrosCmd;

impl Command<Ctx> for PlaceMacrosCmd {
    type Params = PlaceMacrosParams;
    type Output = PlaceMacrosOut;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "floorplan.place_macros",
            "Place the macros with an automatic macro placer",
            CommandKind::Mutation,
            Stability::Experimental,
            &["floorplan.macro_hier"],
            &[],
        )
        .with_description(
            "Places every block instance (macro) that is not fixed inside the core and fixes it, with the placer `placer`. Macros that are fixed stay and are obstacles, with the hard placement blockages of the design. Every macro side with signal pins keeps half of `channel_um` free (along x for the left and right sides, along y for the bottom and top), every other side `halo_um`, so two macros whose pin sides face each other are a channel apart and two backs two halos apart. Neither lever has a default: the kit data gives them.\n\n\
            `hier` makes one level of clusters from the logical hierarchy that the flatten recorded, groups the macros of each cluster by master into tiles of rows and columns, anneals a sequence pair of the clusters and tiles inside the core in parallel runs (knobs `floorplan.macro_hier`), pushes each tile to the nearest core edge when the way is free and mirrors each tile on the wirelength of its real pins. It gives the same result at any thread count. A design that does not fit is `MAC0004`, whose message names the numbers and the levers.\n\n\
            The result is checked (`MAC0005`) and then goes through the checks of `floorplan.place_macro` before one transaction fixes the macros. A design without a macro to place gets the note `MAC0003` and is not changed. A failed run changes nothing. `floorplan.macro_halos` adds the halos afterwards.",
        )
        .with_examples(const { &[Example::flow(
            "Place the macros with the hierarchical placer (this netlist has no macro, so nothing moves)",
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
path = "macros"
command = "floorplan.place_macros"
params = { placer = "hier", halo_um = 2.0, channel_um = [80.0, 80.0] }
"#,
        )]})
        .with_see_also(&["floorplan.place_macro", "floorplan.macro_halos", "floorplan.init"])
        .with_diagnostics(&["MAC0001", "MAC0002", "MAC0003", "MAC0004", "MAC0005", "MAC0006", "MAC0007", "PLC0001", "FLP0056", "FLP0059", "FLP0060", "FLP0062", "FLP0064", "KRN0002", "KRN0003"])
        .with_undoable(true)
        .with_cancellable(true)
        .with_facts(
            &[Fact::Library, Fact::Netlist, Fact::Floorplan],
            &[],
            &[Fact::Legal, Fact::Parasitics, Fact::GlobalRouted],
        )
    }

    fn run(&self, ctx: &mut Ctx, p: PlaceMacrosParams) -> Result<PlaceMacrosOut, Diagnostic> {
        let hier = MacroHierKnobs::from_values(&ctx.env.knobs)?.settings()?;
        let name = p.placer.name();
        let Some(placer) = sc_macro::placer(name, hier) else {
            return Err(Diagnostic::new(
                sc_macro::codes::BAD_LEVER,
                format!("`{name}` is not a macro placer"),
            ));
        };
        let snap = ctx.db.snapshot();
        let req = Request {
            halo_um: p.halo_um,
            channel_um: p.channel_um,
        };
        let (problem, notes) = Problem::build(&snap, &req, &ctx.env.job)?;
        for n in notes {
            ctx.env.emit(n);
        }
        if problem.macros.is_empty() {
            ctx.env.emit(Diagnostic::new(
                sc_macro::codes::NOTHING,
                "the design has no macro to place; nothing changes",
            ));
            return Ok(PlaceMacrosOut {
                placer: name.to_owned(),
                placed: 0,
            });
        }
        let outcome = placer.place(&problem, &ctx.env)?;
        verify(&problem, &outcome.placements)?;
        for n in outcome.notes {
            ctx.env.emit(n);
        }
        for (k, v) in &outcome.stats {
            ctx.env
                .events
                .metric(None, &format!("floorplan.place_macros.{k}"), *v);
        }
        let want: Vec<MacroAt> = problem
            .macros
            .iter()
            .zip(&outcome.placements)
            .map(|(m, pl)| MacroAt {
                name: m.name.to_string(),
                at: pl.at,
                orient: pl.orient,
            })
            .collect();
        let plan = place_macros(&snap, &want)?;
        drop(snap);
        let mut t = ctx.db.begin();
        let applied = (|| {
            for &(id, at, o) in &plan.place {
                t.place(id, at, o, PlaceStatus::Fixed)?;
            }
            Ok::<(), sc_db::DbError>(())
        })();
        if let Err(e) = applied {
            drop(t);
            return Err(Diagnostic::from(e));
        }
        let _ = t.commit("floorplan.place_macros");
        Ok(PlaceMacrosOut {
            placer: name.to_owned(),
            placed: u32::try_from(plan.place.len()).unwrap_or(u32::MAX),
        })
    }
}
