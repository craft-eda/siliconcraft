//! `floorplan.place_macros`: place the macros with an automatic placer chosen by name.
//!
//! The problem, the placers and the check of their result are in `sc-macro`; this command
//! reads the levers, runs the chosen placer, runs the checks of the manual placement
//! (`sc_floorplan::macro_place`) on the result and commits the macros fixed in one
//! transaction.

use craft_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use craft_api::diag::Diagnostic;
use craft_api::fact::Fact;
use craft_api::knob::{KnobValues, Knobs as _};
use craft_db::PlaceStatus;
use craft_kernel::Ctx;
use sc_floorplan::macro_place::{MacroAt, place_macros};
use sc_macro::hier::MacroHierKnobs;
use sc_macro::re2map::MacroRe2mapKnobs;
use sc_macro::{Problem, Request, Settings, verify};
use sc_place::knobs::PlaceGlobalKnobs;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub(crate) fn add(reg: &mut dyn craft_api::command::Registry<craft_kernel::Ctx>) {
    craft_api::command::Registry::add_knobs(reg, MacroHierKnobs::defs());
    craft_api::command::Registry::add_knobs(reg, MacroRe2mapKnobs::defs());
    reg.add(Box::new(PlaceMacrosCmd));
}

/// The macro placer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum PlacerParam {
    /// Clusters from the logical hierarchy, sequence pair annealing, tiles by master (knobs
    /// `floorplan.macro_hier`).
    Hier,
    /// Rounds of a mixed-size prototype, the macros left on an ellipse and macro groups packed
    /// into four corner trees (knobs `floorplan.macro_re2map`, the prototype `place.global`).
    Re2map,
}

impl PlacerParam {
    /// The placer with its settings from the knobs.
    fn settings(self, knobs: &KnobValues) -> Result<Settings, Diagnostic> {
        Ok(match self {
            PlacerParam::Hier => Settings::Hier(MacroHierKnobs::from_values(knobs)?.settings()?),
            PlacerParam::Re2map => Settings::Re2map(
                MacroRe2mapKnobs::from_values(knobs)?
                    .settings(PlaceGlobalKnobs::from_values(knobs)?.global_knobs()),
            ),
        })
    }
}

/// The parameters of `floorplan.place_macros`. None has a default.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PlaceMacrosParams {
    /// The placer: `hier` or `re2map`.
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
            &["floorplan.macro_hier", "floorplan.macro_re2map", "place.global"],
            &[],
        )
        .with_description(
            "Places every block instance (macro) that is not fixed inside the core and fixes it, with the placer `placer`. Macros that are fixed stay and are obstacles, with the hard placement blockages of the design. Every macro side with signal pins keeps half of `channel_um` free (along x for the left and right sides, along y for the bottom and top), every other side `halo_um`, so two macros whose pin sides face each other are a channel apart and two backs two halos apart. Neither lever has a default: the kit data gives them.\n\n\
            `hier` makes one level of clusters from the logical hierarchy that the flatten recorded, groups the macros of each cluster by master into tiles of rows and columns, anneals a sequence pair of the clusters and tiles inside the core in parallel runs (knobs `floorplan.macro_hier`), pushes each tile to the nearest core edge when the way is free and mirrors each tile on the wirelength of its real pins. It gives the same result at any thread count. A design that does not fit is `MAC0004`, whose message names the numbers and the levers.\n\n\
            `re2map` runs rounds until every macro is placed: a mixed-size prototype of the cells and the macros left (the solver of `place.global`, macros placed in earlier rounds fixed, the target density falling over the rounds), the macros left on an ellipse inside the core moved along it to lower their connection length and overlap, then groups of macros (one master in one cluster of the hierarchy) packed into four corner trees by an evolutionary search over the tree shapes (knobs `floorplan.macro_re2map`). Each round places at least a share of the macros given by `floorplan.macro_re2map.rounds`. It gives the same result at any thread count. A macro that no corner can take is `MAC0009`, whose message names the numbers and the levers.\n\n\
            The result is checked (`MAC0005`) and then goes through the checks of `floorplan.place_macro` before one transaction fixes the macros. A design without a macro to place gets the note `MAC0003` and is not changed. A failed run changes nothing. `floorplan.macro_halos` adds the halos afterwards.",
        )
        .with_examples(const { &[Example::script(
            "Place the macros with the hierarchical placer (this netlist has no macro, so nothing moves)",
            r"lib.load -corner tt -sclib out/help/hd.sclib -label load
io.read_verilog -files crates/sc-io/testdata/verilog/sky130_flat.v -label netlist
floorplan.init -utilisation 0.5 \
    -aspect_ratio 1.0 \
    -core_margin_um 2.0 \
    -site unithd \
    -io_layers_horizontal met3 \
    -io_layers_vertical met2 \
    -label floorplan
floorplan.place_macros -placer hier -halo_um 2.0 -channel_um {80.0 80.0} -label macros
",
        )]})
        .with_see_also(&["floorplan.place_macro", "floorplan.macro_halos", "floorplan.init"])
        .with_optional_phases(&["density", "global"])
        .with_diagnostics(&["MAC0001", "MAC0002", "MAC0003", "MAC0004", "MAC0005", "MAC0006", "MAC0007", "MAC0008", "MAC0009", "PLC0401", "PLC0402", "PLC0408", "PLC0503", "PLC0001", "FLP0056", "FLP0059", "FLP0060", "FLP0062", "FLP0064", "KRN0002", "KRN0003"])
        .with_undoable(true)
        .with_cancellable(true)
        .with_facts(
            &[Fact::Library, Fact::Netlist, Fact::Floorplan],
            &[],
            &[Fact::Legal, Fact::Parasitics, Fact::GlobalRouted],
        )
    }

    fn run(&self, ctx: &mut Ctx, p: PlaceMacrosParams) -> Result<PlaceMacrosOut, Diagnostic> {
        let settings = p.placer.settings(&ctx.env.knobs)?;
        let name = settings.name();
        let placer = sc_macro::placer(&settings);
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
        // The placement does not depend on the label of the step: the streams of the placer, and
        // of the global placement that `re2map` runs, are keyed on the command.
        let step_stream = ctx.env.stream.replace("floorplan.place_macros".to_owned());
        let outcome = placer.place(&problem, &ctx.env);
        ctx.env.stream = step_stream;
        let outcome = outcome?;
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
            Ok::<(), craft_db::DbError>(())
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
