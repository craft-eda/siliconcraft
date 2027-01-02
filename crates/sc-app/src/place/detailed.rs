//! `place.detailed`: independent-set matching, global swap and local re-ordering on a legal
//! placement.

use craft_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use craft_api::diag::Diagnostic;
use craft_api::fact::Fact;
use craft_api::knob::Knobs as _;
use craft_db::PlaceStatus;
use craft_kernel::Ctx;
use sc_place::knobs::DpKnobs;
use sc_place::{ObjSrc, PlaceModel, detailed_weighted, hpwl};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub(super) fn add(reg: &mut dyn craft_api::command::Registry<craft_kernel::Ctx>) {
    reg.add(Box::new(PlaceDetailedCmd));
}

/// The parameters of `place.detailed`: none. The knobs are in `place.dp`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PlaceDetailedParams {}

/// The output of `place.detailed`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct PlaceDetailedOut {
    /// The number of passes that ran.
    pub rounds: u32,
    /// The number of cell moves that were committed (a swap is two).
    pub moves: u64,
    /// The wirelength gain in database units: the length before minus the length after.
    pub gain_dbu: f64,
    /// The half-perimeter wirelength after the run, in database units.
    pub hpwl_dbu: f64,
    /// The number of cells that ended at another place than they started at (a cell moved in
    /// two passes counts once, a cell back at its start not at all).
    pub cells_moved: u64,
    /// The mean Euclidean distance between the start and the end of the cells that moved, in
    /// database units (0 when none moved).
    pub mean_disp_dbu: f64,
    /// The largest such distance, in database units.
    pub max_disp_dbu: f64,
    /// With `place.dp.timing`: the gain of the weighted length in database units (each net
    /// times its weight); `gain_dbu` may then be negative.
    pub weighted_gain_dbu: f64,
    /// With `place.dp.timing`: what the timer of the step saw, absent when the run had no
    /// weights.
    pub timing: Option<StepTimingOut>,
    /// With `place.dp.timing`: the worst and total negative setup slack of the same timer on the
    /// placement the step leaves, absent when the run had no weights or no endpoint is
    /// constrained.
    pub timing_after: Option<StepFiguresOut>,
}

/// The setup figures of a timer at one placement.
#[derive(Debug, Serialize, JsonSchema)]
pub struct StepFiguresOut {
    /// The worst setup slack in ps.
    pub wns_ps: f64,
    /// The total negative setup slack in ps.
    pub tns_ps: f64,
}

/// What the timer of `place.legalize` or `place.detailed` saw before the step.
#[derive(Debug, Serialize, JsonSchema)]
pub struct StepTimingOut {
    /// The worst setup slack in ps, at the positions the step starts from.
    pub wns_ps: f64,
    /// The total negative setup slack in ps, at the positions the step starts from.
    pub tns_ps: f64,
    /// The nets with a weight above 1.
    pub weighted_nets: u64,
    /// The objects with a weight above 1.
    pub weighted_cells: u64,
}

/// The objects that moved, how many ended elsewhere, and the mean and largest distance.
fn displacement(
    model: &PlaceModel,
    pos: &[craft_core::geom::Point],
    orient: &[craft_core::geom::Orient],
) -> (Vec<usize>, u64, f64, f64) {
    let moved: Vec<usize> = (0..model.objs.len())
        .filter(|&i| {
            model.objs.movable[i]
                && (pos[i] != model.objs.at[i] || orient[i] != model.objs.orient[i])
        })
        .collect();
    // Serial: one step per moved cell, small against the pass that moved them.
    let (mut cells_moved, mut total, mut max_disp) = (0u64, 0.0_f64, 0.0_f64);
    for &i in &moved {
        let dx = f64::from(pos[i].x) - f64::from(model.objs.at[i].x);
        let dy = f64::from(pos[i].y) - f64::from(model.objs.at[i].y);
        let d = dx.hypot(dy);
        if d > 0.0 {
            cells_moved += 1;
            total += d;
            max_disp = max_disp.max(d);
        }
    }
    #[allow(clippy::cast_precision_loss, reason = "a count for reporting")]
    let mean = if cells_moved > 0 {
        total / cells_moved as f64
    } else {
        0.0
    };
    (moved, cells_moved, mean, max_disp)
}

/// The figures of the timer of the weights on the placement the step leaves.
fn timer_after(
    ctx: &mut Ctx,
    t: &mut super::timing_weights::TimerWeigher,
    model: &PlaceModel,
    pos: &[craft_core::geom::Point],
    orient: &[craft_core::geom::Orient],
) -> Result<Option<StepFiguresOut>, Diagnostic> {
    let _p = ctx.env.live.phase("timer");
    Ok(match t.figures_at(model, pos, orient, &ctx.env.job)? {
        (Some(wns_ps), tns_ps) => Some(StepFiguresOut { wns_ps, tns_ps }),
        (None, _) => None,
    })
}

struct PlaceDetailedCmd;

impl Command<Ctx> for PlaceDetailedCmd {
    type Params = PlaceDetailedParams;
    type Output = PlaceDetailedOut;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "place.detailed",
            "Improve the wirelength of a legal placement",
            CommandKind::Mutation,
            Stability::Experimental,
            &["place.dp", "timing", "wire", "route.estimate", "kernel.backend.sta"],
            &[],
        )
        .with_description(
            "Improves the wirelength of a legal placement and keeps it legal, by global swap and local re-ordering (Pan, Viswanathan, Chu, ICCAD 2005) and independent-set matching (Chen et al., NTUplace3, IEEE TCAD 2008; Lin et al., ABCDPlace, IEEE TCAD 2020). Global swap moves a cell to a space, or swaps it with a cell, near the optimal region given by the median of the bounding boxes of its nets; it tries up to `place.dp.candidates` places, nearest first, and takes the best. Independent-set matching (`place.dp.ism`, on by default) takes up to `place.dp.ism_size` cells of one size near each other that share no net and exchanges their places at the least total wirelength. Local re-ordering tries every order of `place.dp.window` consecutive cells of a row segment.\n\n\
            Each pass proposes moves in parallel against the placement at its start and commits those that do not conflict, best gain first. Two committed moves never share a net, so every gain is exact and the result does not depend on the number of threads. No cell moves further from its place at the start of the step than `place.dp.max_displacement_x` and `place.dp.max_displacement_y` row heights (0 is no bound). The run stops after `place.dp.rounds` passes or when a pass gains less than `place.dp.min_gain` of the wirelength.\n\n\
            Macros and other objects taller than a row never move. The placement must be legal (`PLC0701`); run `place.legalize` first. The result is checked before it is committed (`PLC0702`). A failed run changes nothing.\n\n\
            With `place.dp.timing` (on by default) a timer on the legal placement (the Steiner wire model whatever `timing.wire` says; the other `timing.*` and `wire.*` knobs apply) gives every net the weight `1 + c`, `c` the worst slack of its pins over the worst slack (0 for a slack of 0 or more), and a move gains the weighted change of the length; the optimal region of global swap is the weighted median, and a pass that makes the weighted length longer is rolled back. The wirelength may then grow (`gain_dbu` below 0) while the critical nets get shorter. Without constraints the run is unweighted with the note `PLC0809`, with connected ports that have no placed I/O pin with `PLC0810`; a timer that sees no negative slack gives `PLC0811`, one with no constrained endpoint `PLC0813`, and every weight 1.\n\n\
            Moved cells are committed with status `Placed` and the orientation of their row; a run that finds nothing to move commits nothing. The note `PLC0752` is raised once, with a count, when matching left sets unmatched. The metrics are `place.dp.gain.dbu`, `place.hpwl.dbu` and, for each pass, `place.dp.round.hpwl` tagged with the pass number.",
        )
        .with_examples(const { &[
            Example::script(
                "Improve a legalised placement",
                r"lib.load -corner tt -sclib out/help/hd.sclib -label load
io.read_verilog -files crates/sc-io/testdata/verilog/sky130_flat.v -label netlist
floorplan.init -utilisation 0.5 \
    -aspect_ratio 1.0 \
    -core_margin_um 2.0 \
    -site unithd \
    -io_layers_horizontal met3 \
    -io_layers_vertical met2 \
    -label floorplan
place.global -init center -label global
place.legalize -scope all -label legalize
place.detailed -label detailed
",
            ),
        ]})
        .with_see_also(&["place.legalize", "place.check"])
        .with_diagnostics(&["PLC0701", "PLC0702", "PLC0703", "PLC0752", "PLC0809", "PLC0810", "PLC0811", "PLC0813", "KRN0002", "KRN0003"])
        .with_phases(&["model", "detailed"])
        .with_optional_phases(&["timer", "commit"])
        .with_undoable(true)
        .with_cancellable(true)
        .with_summary(&["place.dp.gain.dbu", "place.hpwl.dbu"])
        .with_facts(
            &[Fact::Library, Fact::Netlist, Fact::Floorplan, Fact::Legal],
            &[],
            &[Fact::Parasitics, Fact::ClockTree, Fact::GlobalRouted],
        )
    }

    fn run(&self, ctx: &mut Ctx, _p: PlaceDetailedParams) -> Result<PlaceDetailedOut, Diagnostic> {
        let knobs = DpKnobs::from_values(&ctx.env.knobs)?;
        let snap = ctx.db.snapshot();
        let (model, notes) = {
            let _p = ctx.env.live.phase("model");
            PlaceModel::build(&snap, &ctx.env.job)?
        };
        let kept = if knobs.timing {
            super::timing_weights::step_weights_keep_in(
                ctx,
                &snap,
                &model,
                &notes,
                "place.dp.timing",
            )?
        } else {
            None
        };
        let (weights, mut timer) = kept.unzip();
        for n in notes {
            ctx.env.emit(n);
        }
        let (pos, orient, stats) = {
            let _p = ctx.env.live.phase("detailed");
            detailed_weighted(
                &model,
                &model.objs.at,
                &knobs,
                weights.as_ref().map(|w| w.net.as_slice()),
                &ctx.env.job,
            )?
        };
        if let Some(n) = sc_place::dp::skipped_note(stats.sets_skipped) {
            ctx.env.emit(n);
        }
        let wire = hpwl(&model, &pos, &orient);
        ctx.env.job.charge(model.net_count() as u64)?;

        let (moved, cells_moved, mean_disp_dbu, max_disp) = displacement(&model, &pos, &orient);
        if !moved.is_empty() {
            let _p = ctx.env.live.phase("commit");
            let mut t = ctx.db.begin();
            let applied = (|| {
                // The cells move as a whole, so the clock trees no longer fit them.
                sc_ctree::drop_for_placement(&mut t, "place.detailed")?;
                for &i in &moved {
                    if let ObjSrc::Inst(inst) = model.objs.src[i] {
                        t.place(inst, pos[i], orient[i], PlaceStatus::Placed)?;
                    }
                }
                Ok::<(), craft_db::DbError>(())
            })();
            if let Err(e) = applied {
                drop(t);
                return Err(Diagnostic::from(e));
            }
            let _ = t.commit("place.detailed");
        }

        let timing_after = timer
            .as_mut()
            .map(|t| timer_after(ctx, t, &model, &pos, &orient))
            .transpose()?
            .flatten();
        let mut metric = |iter: Option<u32>, name: &str, v: f64| {
            ctx.env.events.metric(iter, name, v);
        };
        metric(None, "place.dp.gain.dbu", stats.gain_dbu);
        metric(None, "place.hpwl.dbu", wire.dbu());
        for (r, v) in stats.round_hpwl_dbu.iter().enumerate() {
            metric(u32::try_from(r).ok(), "place.dp.round.hpwl", *v);
        }
        Ok(PlaceDetailedOut {
            rounds: stats.rounds,
            moves: stats.moves,
            gain_dbu: stats.gain_dbu,
            hpwl_dbu: wire.dbu(),
            cells_moved,
            mean_disp_dbu,
            max_disp_dbu: max_disp,
            weighted_gain_dbu: stats.weighted_gain_dbu,
            timing: weights.map(|w| StepTimingOut {
                wns_ps: w.wns_ps,
                tns_ps: w.tns_ps,
                weighted_nets: w.weighted_nets,
                weighted_cells: w.weighted_objs,
            }),
            timing_after,
        })
    }
}

#[cfg(test)]
mod tests {
    use craft_api::command::CommandKind;
    use craft_api::diag::Diagnostic;
    use craft_api::event::Metric;
    use craft_api::fact::Fact;
    use craft_api::knob::{KnobValue, Knobs};
    use craft_core::geom::{Orient, Point};
    use craft_core::id::InstId;
    use craft_db::{Db, PlaceStatus};
    use craft_kernel::Ctx;
    use sc_libbuild::{LibFitKnobs, LibSyntheticKnobs};
    use sc_place::knobs::DpKnobs;
    use serde_json::{Value, json};

    use crate::Registry;
    use craft_cmd_base::BuildId;

    fn standard() -> Registry {
        Registry::standard(&BuildId::from_parts("0.0.0", None, false)).unwrap()
    }

    fn ctx() -> Ctx {
        let mut ctx = Ctx::new(Db::new());
        for d in LibFitKnobs::defs()
            .into_iter()
            .chain(LibSyntheticKnobs::defs())
            .chain(DpKnobs::defs())
            .chain(sc_place::knobs::LgKnobs::defs())
        {
            ctx.env.knobs.insert(d.name, d.default);
        }
        ctx
    }

    fn run(reg: &Registry, id: &str, ctx: &mut Ctx, p: Value) -> Result<Value, Diagnostic> {
        reg.command(id).unwrap().run_json(ctx, p)
    }

    fn read(reg: &Registry, ctx: &mut Ctx, dir: &std::path::Path, files: [(&str, &str); 4]) {
        let mut p = serde_json::Map::new();
        for (ext, text) in files {
            let path = dir.join(format!("d.{ext}"));
            std::fs::write(&path, text).unwrap();
            p.insert(ext.to_owned(), json!(path.display().to_string()));
        }
        p.insert(
            "sclib".to_owned(),
            json!(dir.join("d.sclib").display().to_string()),
        );
        run(reg, "io.read_bookshelf", ctx, Value::Object(p)).unwrap();
        let _ = ctx.env.events.take_sorted();
    }

    /// The tiny Bookshelf design, loaded into a fresh context.
    fn tiny(reg: &Registry) -> (Ctx, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = ctx();
        let f = |ext: &str| {
            craft_testdata::bookshelf_tiny()
                .join(format!("tiny.{ext}"))
                .display()
                .to_string()
        };
        run(
            reg,
            "io.read_bookshelf",
            &mut ctx,
            json!({
                "nodes": f("nodes"), "nets": f("nets"), "pl": f("pl"), "scl": f("scl"),
                "wts": f("wts"), "sclib": dir.path().join("t.sclib").display().to_string(),
            }),
        )
        .unwrap();
        let _ = ctx.env.events.take_sorted();
        (ctx, dir)
    }

    /// A legal design with one gain: a (x 2) and b (x 26) are 2 wide on one row of 30 sites,
    /// c (x 14) between them; a is on a net with T1 near b's place, b with T2 near a's place,
    /// c with T3 right above it. Swapping a and b takes the length from 170 to 121.
    fn swap_design(reg: &Registry) -> (Ctx, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = ctx();
        let nodes = "UCLA nodes 1.0\nNumNodes : 6\nNumTerminals : 3\n\
            a 2 4\nc 2 4\nb 2 4\nT1 2 4 terminal\nT2 2 4 terminal\nT3 2 4 terminal\n";
        let nets = "UCLA nets 1.0\nNumNets : 3\nNumPins : 6\n\
            NetDegree : 2 n0\n a B : 0 0\n T1 B : 0 0\n\
            NetDegree : 2 n1\n b B : 0 0\n T2 B : 0 0\n\
            NetDegree : 2 n2\n c B : 0 0\n T3 B : 0 0\n";
        let pl = "UCLA pl 1.0\na 2 0 : N\nc 14 0 : N\nb 26 0 : N\n\
            T1 27 40 : N /FIXED\nT2 1 40 : N /FIXED\nT3 14 40 : N /FIXED\n";
        let scl = "UCLA scl 1.0\nNumRows : 1\nCoreRow Horizontal\n Coordinate : 0\n Height : 4\n \
            Sitewidth : 1\n Sitespacing : 1\n Siteorient : 1\n Sitesymmetry : 1\n \
            SubrowOrigin : 0 NumSites : 30\nEnd\n";
        read(
            reg,
            &mut ctx,
            dir.path(),
            [("nodes", nodes), ("nets", nets), ("pl", pl), ("scl", scl)],
        );
        (ctx, dir)
    }

    fn inst(ctx: &Ctx, name: &str) -> InstId {
        let snap = ctx.db.snapshot();
        let d = &snap.design;
        (0..d.insts.len())
            .find(|&i| &*d.inst_name(i) == name)
            .map(InstId::new)
            .unwrap()
    }

    fn at(ctx: &Ctx, name: &str) -> (Point, Orient, PlaceStatus) {
        let i = inst(ctx, name).raw();
        let snap = ctx.db.snapshot();
        let d = &snap.design;
        (
            Point {
                x: *d.insts.x.get(i),
                y: *d.insts.y.get(i),
            },
            *d.insts.orient.get(i),
            *d.insts.status.get(i),
        )
    }

    fn events(ctx: &mut Ctx) -> (Vec<Diagnostic>, Vec<Metric>) {
        let (d, m) = ctx.env.events.take_sorted();
        (d.into_iter().map(|(_, _, d)| d).collect(), m)
    }

    fn value(all: &[Metric], name: &str) -> f64 {
        all.iter()
            .find(|m| m.name == name)
            .unwrap_or_else(|| panic!("no metric {name} in {all:?}"))
            .value
    }

    fn set(ctx: &mut Ctx, name: &str, v: KnobValue) {
        ctx.env.knobs.insert(name.to_owned(), v);
    }

    #[test]
    fn detailed_contract() {
        let reg = standard();
        let cmd = reg.command("place.detailed").unwrap();
        let m = cmd.meta();
        assert_eq!(m.kind, CommandKind::Mutation);
        assert!(m.undoable && m.cancellable);
        assert_eq!(
            m.knobs,
            [
                "place.dp",
                "timing",
                "wire",
                "route.estimate",
                "kernel.backend.sta"
            ]
        );
        assert!(m.inputs.is_empty() && m.outputs.is_empty());
        assert_eq!(
            m.requires,
            [Fact::Library, Fact::Netlist, Fact::Floorplan, Fact::Legal]
        );
        assert_eq!(m.provides, &[] as &[Fact]);
        assert_eq!(
            m.invalidates,
            [Fact::Parasitics, Fact::ClockTree, Fact::GlobalRouted]
        );
        // No parameters, and an unknown one is refused.
        assert!(cmd.params_schema().get("required").is_none());
        let (mut ctx, _dir) = swap_design(&reg);
        set(&mut ctx, "place.dp.max_displacement_x", KnobValue::Int(0));
        set(&mut ctx, "place.dp.max_displacement_y", KnobValue::Int(0));
        let e = run(&reg, "place.detailed", &mut ctx, json!({"rounds": 3})).unwrap_err();
        assert_eq!(e.code().as_str(), "API0001");

        // One pass of global swap: a and b swap places (the design page works it out); the
        // design has no constraints, so the plain run, without the note of the timing weights.
        set(&mut ctx, "place.dp.timing", KnobValue::Bool(false));
        set(&mut ctx, "place.dp.rounds", KnobValue::Int(1));
        set(&mut ctx, "place.dp.reorder", KnobValue::Bool(false));
        set(&mut ctx, "place.dp.ism", KnobValue::Bool(false));
        let before = ctx.db.snapshot();
        let out = run(&reg, "place.detailed", &mut ctx, json!({})).unwrap();
        let (diags, metrics) = events(&mut ctx);
        assert!(diags.is_empty(), "{diags:?}");
        assert_eq!(
            out,
            json!({
                "rounds": 1, "moves": 2, "gain_dbu": 49.0, "hpwl_dbu": 121.0,
                // a goes from 2 to 27 and b from 26 to 2; c stays.
                "cells_moved": 2, "mean_disp_dbu": 24.5, "max_disp_dbu": 25.0,
                // No weights: the objective is the wirelength.
                "weighted_gain_dbu": 49.0, "timing": null, "timing_after": null
            })
        );
        assert_eq!(
            at(&ctx, "a"),
            (Point { x: 27, y: 0 }, Orient::N, PlaceStatus::Placed)
        );
        assert_eq!(
            at(&ctx, "b"),
            (Point { x: 2, y: 0 }, Orient::N, PlaceStatus::Placed)
        );
        // c did not move and is not committed again.
        assert_eq!(at(&ctx, "c").0, Point { x: 14, y: 0 });
        assert_ne!(before.epoch, ctx.db.snapshot().epoch);
        // The metrics: the gain, the length, and the length after each pass tagged with it.
        assert_eq!(value(&metrics, "place.dp.gain.dbu"), 49.0);
        assert_eq!(value(&metrics, "place.hpwl.dbu"), 121.0);
        let round: Vec<&Metric> = metrics
            .iter()
            .filter(|m| m.name == "place.dp.round.hpwl")
            .collect();
        assert_eq!(round.len(), 1);
        assert_eq!((round[0].iter, round[0].value), (Some(0), 121.0));
        assert_eq!(metrics.len(), 3);
        let check = run(&reg, "place.check", &mut ctx, json!({"require": "legal"})).unwrap();
        assert_eq!(check["violations"], json!([]));
    }

    #[test]
    fn the_default_knobs_run_to_a_fixed_point() {
        let reg = standard();
        let (mut ctx, _dir) = swap_design(&reg);
        // The swaps of this design are longer than the default bound.
        set(&mut ctx, "place.dp.max_displacement_x", KnobValue::Int(0));
        set(&mut ctx, "place.dp.max_displacement_y", KnobValue::Int(0));
        let out = run(&reg, "place.detailed", &mut ctx, json!({})).unwrap();
        // Matching puts a and b in each other's places (gain 48, a and b are 2 wide like c);
        // global swap then shifts each one site to its terminal (gain 2); a second pass finds
        // nothing. 170 - 50 = 120.
        assert_eq!(out["gain_dbu"], 50.0);
        assert_eq!(out["hpwl_dbu"], 120.0);
        assert_eq!(out["rounds"], 2);
        assert_eq!(out["moves"], 4);
        // Four moves but two cells: a and b each end away from where they started (2 and 26),
        // c does not move.
        let (a, b) = (at(&ctx, "a").0.x, at(&ctx, "b").0.x);
        let (da, db) = (f64::from(a - 2).abs(), f64::from(b - 26).abs());
        assert_eq!(out["cells_moved"], 2);
        assert_eq!(out["max_disp_dbu"], da.max(db));
        assert_eq!(out["mean_disp_dbu"], da.midpoint(db));
        let check = run(&reg, "place.check", &mut ctx, json!({"require": "legal"})).unwrap();
        assert_eq!(check["violations"], json!([]));
        // A second run on the result finds nothing: no move, and the epoch stays.
        let epoch = ctx.db.snapshot().epoch;
        let again = run(&reg, "place.detailed", &mut ctx, json!({})).unwrap();
        assert_eq!(again["moves"], 0);
        assert_eq!(again["cells_moved"], 0);
        assert_eq!(again["mean_disp_dbu"], 0.0);
        assert_eq!(again["max_disp_dbu"], 0.0);
        assert_eq!(again["gain_dbu"], 0.0);
        assert_eq!(ctx.db.snapshot().epoch, epoch);
    }

    #[test]
    fn illegal_input_is_plc0701_and_leaves_epoch() {
        // The tiny design has a5 as `FS` in a north row.
        let reg = standard();
        let (mut ctx, _dir) = tiny(&reg);
        let before = ctx.db.snapshot();
        let e = run(&reg, "place.detailed", &mut ctx, json!({})).unwrap_err();
        assert_eq!(e.code().as_str(), "PLC0701");
        assert!(e.message.contains("orientation 1"), "{}", e.message);
        assert!(e.message.contains("a5"), "{}", e.message);
        assert!(e.message.contains("place.legalize"), "{}", e.message);
        let after = ctx.db.snapshot();
        assert_eq!(before.epoch, after.epoch);
        assert!(before.design.content_eq(&after.design));
        assert_eq!(events(&mut ctx).1.len(), 0);
    }

    #[test]
    fn a_legalised_design_stays_legal() {
        let reg = standard();
        let (mut ctx, _dir) = tiny(&reg);
        let lg = run(&reg, "place.legalize", &mut ctx, json!({"scope": "all"})).unwrap();
        let _ = events(&mut ctx);
        let out = run(&reg, "place.detailed", &mut ctx, json!({})).unwrap();
        assert_eq!(
            out["hpwl_dbu"].as_f64().unwrap(),
            lg["hpwl_dbu"].as_f64().unwrap() - out["gain_dbu"].as_f64().unwrap()
        );
        assert!(out["gain_dbu"].as_f64().unwrap() >= 0.0);
        let check = run(&reg, "place.check", &mut ctx, json!({"require": "legal"})).unwrap();
        assert_eq!(check["violations"], json!([]));
    }

    #[test]
    fn cancel_leaves_epoch() {
        let reg = standard();
        let (mut ctx, _dir) = swap_design(&reg);
        let before = ctx.db.snapshot();
        ctx.env.job.cancel();
        let e = run(&reg, "place.detailed", &mut ctx, json!({})).unwrap_err();
        assert_eq!(e.code().as_str(), "KRN0003");
        let after = ctx.db.snapshot();
        assert_eq!(before.epoch, after.epoch);
        assert!(before.design.content_eq(&after.design));
        assert_eq!(events(&mut ctx).1.len(), 0);
    }

    #[test]
    fn budget_spent_leaves_epoch() {
        // The pass evaluates more than one candidate; a budget of 1 is spent by its charge.
        let reg = standard();
        let (mut ctx, _dir) = swap_design(&reg);
        let before = ctx.db.snapshot();
        ctx.env.job = craft_kernel::Job::new(Some(1));
        let e = run(&reg, "place.detailed", &mut ctx, json!({})).unwrap_err();
        assert_eq!(e.code().as_str(), "KRN0002");
        let after = ctx.db.snapshot();
        assert_eq!(before.epoch, after.epoch);
        assert!(before.design.content_eq(&after.design));
        assert_eq!(events(&mut ctx).1.len(), 0);
    }

    #[test]
    fn a_knob_out_of_range_is_plc0703_and_leaves_epoch() {
        let reg = standard();
        let (mut ctx, _dir) = swap_design(&reg);
        let before = ctx.db.snapshot();
        set(&mut ctx, "place.dp.window", KnobValue::Int(5));
        let e = run(&reg, "place.detailed", &mut ctx, json!({})).unwrap_err();
        assert_eq!(e.code().as_str(), "PLC0703");
        assert!(e.message.contains("place.dp.window` is 5"), "{}", e.message);
        assert_eq!(before.epoch, ctx.db.snapshot().epoch);
    }

    #[test]
    fn undo_restores_columns() {
        let reg = standard();
        let (mut ctx, _dir) = swap_design(&reg);
        let before = ctx.db.snapshot();
        run(&reg, "place.detailed", &mut ctx, json!({})).unwrap();
        let done = ctx.db.snapshot();
        assert_ne!(before.epoch, done.epoch);
        assert!(!before.design.content_eq(&done.design));
        ctx.db.undo().unwrap();
        let back = ctx.db.snapshot();
        assert!(before.design.content_eq(&back.design));
        assert_eq!(at(&ctx, "a").0, Point { x: 2, y: 0 });
        assert_eq!(at(&ctx, "b").0, Point { x: 26, y: 0 });
        // And the command can run again on the restored design.
        run(&reg, "place.detailed", &mut ctx, json!({})).unwrap();
    }
}
