//! `place.legalize`: Abacus legalisation of the committed placement.

use craft_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use craft_api::diag::Diagnostic;
use craft_api::fact::Fact;
use craft_api::knob::Knobs as _;
use craft_core::geom::{Orient, Point};
use craft_db::PlaceStatus;
use craft_kernel::Ctx;
use sc_place::codes::{LG_TIMING_SCOPE, WINDOW_DEFAULTS, WINDOW_NOT_LEGAL, WINDOW_PARAMS};
use sc_place::knobs::LgKnobs;
use sc_place::{LgStats, ObjSrc, PlaceModel, Scope, Window, check, hpwl, legalize_weighted};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub(super) fn add(reg: &mut dyn craft_api::command::Registry<craft_kernel::Ctx>) {
    craft_api::command::Registry::add_knobs(reg, LgKnobs::defs());
    reg.add(Box::new(PlaceLegalizeCmd));
}

/// Which cells `place.legalize` places.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LegalizeScope {
    /// Every movable cell: the cells of one row and the standard cells of a whole number of
    /// rows. A movable block stays.
    All,
    /// Only the cells that are not legal; the legal ones, and the repeaters and gates of a live
    /// clock tree, stay as obstacles.
    Illegal,
    /// Only the cells named in `cells`, and the cells in a window around them: Abacus places
    /// them, every other cell stays as an obstacle. The cells that are not named must be legal.
    Changed,
}

/// The parameters of `place.legalize`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PlaceLegalizeParams {
    /// Which cells to place. There is no default.
    pub scope: LegalizeScope,
    /// Scope `changed` only: the instance names of the cells that changed. Required there,
    /// refused with another scope.
    #[serde(default)]
    pub cells: Option<Vec<String>>,
    /// Scope `changed` only: half the width of the window in microns. Default 10 (a note says
    /// so).
    #[serde(default)]
    pub window_um: Option<f64>,
    /// Scope `changed` only: the rows above and below the cell that join the window. Default 1.
    #[serde(default)]
    pub window_rows: Option<u32>,
    /// Scope `changed` only: the weight of a changed cell, 1 or more. Default 4.
    #[serde(default)]
    pub weight: Option<u32>,
    /// Scope `changed` only: the largest move of a changed cell in microns before its window
    /// grows. Default: the half width of the window.
    #[serde(default)]
    pub limit_um: Option<f64>,
}

/// The output of `place.legalize`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct PlaceLegalized {
    /// The number of cells that were placed.
    pub cells: u64,
    /// Scope `changed`: the changed cells whose window grew (0 for the other scopes).
    pub grown: u64,
    /// Scope `changed`: the changed cells placed on the nearest free site after the grown window
    /// (0 for the other scopes).
    pub fallbacks: u64,
    /// The number of those cells that were placed at another place than they started at.
    pub cells_moved: u64,
    /// The mean Euclidean movement of those cells in database units.
    pub mean_disp_dbu: f64,
    /// The largest Euclidean movement in database units.
    pub max_disp_dbu: f64,
    /// The half-perimeter wirelength after legalisation, in database units.
    pub hpwl_dbu: f64,
    /// With `place.lg.timing` and scope `all`: what the timer of the step saw, absent when the
    /// run had no weights.
    pub timing: Option<super::detailed::StepTimingOut>,
}

struct PlaceLegalizeCmd;

impl Command<Ctx> for PlaceLegalizeCmd {
    type Params = PlaceLegalizeParams;
    type Output = PlaceLegalized;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "place.legalize",
            "Legalise the placement onto rows and sites",
            CommandKind::Mutation,
            Stability::Experimental,
            &["place.lg", "timing", "wire", "route.estimate", "kernel.backend.sta"],
            &[],
        )
        .with_description(
            "Moves every movable cell to a site of a row, in the orientation of the row, with no overlap. It uses Abacus (Spindler, Schlichtmann, Johannes, ISPD 2008): cells are taken in order of x and each goes to the row segment where its own squared movement is least. The scopes `all` and `illegal` run the pass in increasing and in decreasing order of x (the paper names both, p. 49) and keep the result of the decreasing order when its score of movement is lower by more than 0.5 %: the sum of the movements times one plus the largest movement over 100 row heights (the score of Li et al., DAC 2018, Eq. 10), so a crowded spot is emptied to the side its free room is on. A standard cell of several rows is placed in the same pass (the mixed-height extension of Abacus, Wang et al., ASP-DAC 2017, with such a cell never in a cluster): it takes the same sites in each of its rows, right of the cells placed before it, and the cells of one row are placed around it. A cell of an even number of rows starts only on the rows whose supply rail is its own, read from the supply pin shapes of the LEF macros (`PLC0610` when the rails of a cell do not give its rows). A master taller than a row without supply pin shapes on its lower and upper edge is a block to this command. In the scopes `all` and `illegal` each pass is serial and the two run side by side; `changed` runs in parallel strips; the result depends only on the input at any thread count.\n\n\
            `scope` is `all` (every movable cell), `changed` (the cells named in `cells` and the movable cells of one row within a window around them, by Abacus with a larger weight for the named cells; a named cell of several rows is placed first, on the nearest sites free of fixed objects, held cells and other cells of several rows, and the cells of one row under it are placed as named cells; every other cell stays, and the repeaters and gates of a live clock tree stay unless named; the cells not named must be legal, and the whole result is checked (`PLC0609`); `window_um`, `window_rows`, `weight` and `limit_um` size it, and a note gives the values that were not set) or `illegal` (only the cells that are not legal; the legal ones, and the repeaters and gates of a live clock tree, stay as obstacles, and a cell that overlaps one of those moves). A movable block that is already legal stays and splits the segments, as does a legal cell of several rows outside the scope. Any other such object is `PLC0602`. A cell of one row that fits no segment is `PLC0601`, a cell of several rows that fits nowhere `PLC0611`.\n\n\
            With `place.lg.timing` (off by default) and scope `all`, a timer at the global positions (the Steiner wire model whatever `timing.wire` says; the other `timing.*` and `wire.*` knobs apply) gives every cell the Abacus weight `1 + c`, `c` the worst slack of the pins of the cell over the worst slack (0 for a slack of 0 or more): inside a cluster a critical cell moves less and its neighbours more. Without constraints every weight is 1 with the note `PLC0809`, with connected ports that have no placed I/O pin with `PLC0810`; a timer that sees no negative slack gives `PLC0811`, one with no constrained endpoint `PLC0813`. The other scopes do not read the knob (`PLC0812`).\n\n\
            Movable cells are committed with status `Placed`. The result is checked before it is committed (`PLC0604`). A failed run changes nothing.\n\n\
            The metrics are `place.lg.disp.mean` and `place.lg.disp.max` (database units), `place.lg.decreasing` (1 when the result is that of the pass in decreasing order of x, else 0) and `place.hpwl.dbu`.",
        )
        .with_examples(const { &[
            Example::script(
                "Legalise after global placement",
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
",
            ),
        ]})
        .with_see_also(&["place.global", "place.check", "place.detailed"])
        .with_diagnostics(&["PLC0601", "PLC0602", "PLC0603", "PLC0604", "PLC0605", "PLC0606", "PLC0607", "PLC0608", "PLC0609", "PLC0610", "PLC0611", "PLC0809", "PLC0810", "PLC0811", "PLC0813", "PLC0812", "KRN0002", "KRN0003"])
        .with_plain_strings(&["cells"])
        .with_phases(&["model", "legalize", "commit"])
        .with_optional_phases(&["timer", "check"])
        .with_undoable(true)
        .with_cancellable(true)
        .with_summary(&["place.lg.disp.max", "place.hpwl.dbu"])
        .with_facts(
            &[Fact::Library, Fact::Netlist, Fact::Floorplan, Fact::Placed],
            &[Fact::Legal],
            &[Fact::Parasitics, Fact::GlobalRouted],
        )
    }

    #[allow(
        clippy::too_many_lines,
        reason = "one command in order: checks, model, timer, scope, legalisation, commit, metrics"
    )]
    fn run(&self, ctx: &mut Ctx, p: PlaceLegalizeParams) -> Result<PlaceLegalized, Diagnostic> {
        if p.scope != LegalizeScope::Changed
            && (p.cells.is_some()
                || p.window_um.is_some()
                || p.window_rows.is_some()
                || p.weight.is_some()
                || p.limit_um.is_some())
        {
            return Err(Diagnostic::new(
                WINDOW_PARAMS,
                "`cells`, `window_um`, `window_rows`, `weight` and `limit_um` belong to scope `changed`"
                    .to_owned(),
            ));
        }
        let knobs = LgKnobs::from_values(&ctx.env.knobs)?;
        let snap = ctx.db.snapshot();
        let (model, notes) = {
            let _p = ctx.env.live.phase("model");
            PlaceModel::build(&snap, &ctx.env.job)?
        };
        let weights = if knobs.timing && p.scope == LegalizeScope::All {
            super::timing_weights::step_weights_in(ctx, &snap, &model, &notes, "place.lg.timing")?
        } else {
            if knobs.timing {
                ctx.env.emit(Diagnostic::new(
                    LG_TIMING_SCOPE,
                    "`place.lg.timing` is on and the scope is not `all`: the cells are not weighted by timing",
                ));
            }
            None
        };
        for n in notes {
            ctx.env.emit(n);
        }
        // The clock tree stays as it was built: its repeaters and gates keep their place, and a
        // cell that overlaps one moves. Each object is read once, so the cost is the model's.
        let cells = sc_ctree::tree_cells(&snap.design);
        let held: Vec<bool> = model
            .objs
            .src
            .iter()
            .map(|src| matches!(src, ObjSrc::Inst(i) if cells.binary_search(i).is_ok()))
            .collect();
        let changed = match p.scope {
            LegalizeScope::Changed => changed_flags(&model, &p)?,
            _ => Vec::new(),
        };
        let scope = match p.scope {
            LegalizeScope::All => Scope::All,
            LegalizeScope::Illegal => Scope::IllegalHolding(&held),
            LegalizeScope::Changed => {
                let (window, note) = window_of(&model, &p)?;
                if let Some(n) = note {
                    ctx.env.emit(n);
                }
                Scope::Window {
                    changed: &changed,
                    held: &held,
                    window,
                }
            }
        };
        let (pos, orient, stats) = {
            let _p = ctx.env.live.phase("legalize");
            legalize_weighted(
                &model,
                &model.objs.at,
                scope,
                weights.as_ref().map(|w| w.obj.as_slice()),
                &ctx.env.job,
            )?
        };
        if p.scope == LegalizeScope::Changed {
            let _p = ctx.env.live.phase("check");
            window_report(ctx, &model, &pos, &orient, &stats)?;
        }
        let wire = hpwl(&model, &pos, &orient);
        ctx.env.job.charge(model.net_count() as u64)?;

        if model.objs.movable.iter().any(|&m| m) {
            let _p = ctx.env.live.phase("commit");
            let mut t = ctx.db.begin();
            let applied = (|| {
                // Legalising every cell moves the sinks of the clock trees.
                if p.scope == LegalizeScope::All {
                    sc_ctree::drop_for_placement(&mut t, "place.legalize scope = all")?;
                }
                // An illegal scope writes only what moved: a cell written is a move, and a move of
                // a node of a clock tree traces that tree again, without its Steiner points.
                let only_moved = p.scope != LegalizeScope::All;
                for (i, src) in model.objs.src.iter().enumerate() {
                    if let (ObjSrc::Inst(inst), true) = (src, model.objs.movable[i]) {
                        let same = pos[i] == model.objs.at[i] && orient[i] == model.objs.orient[i];
                        if !(only_moved && same) {
                            t.place(*inst, pos[i], orient[i], PlaceStatus::Placed)?;
                        }
                    }
                }
                Ok::<(), craft_db::DbError>(())
            })();
            if let Err(e) = applied {
                drop(t);
                return Err(Diagnostic::from(e));
            }
            let _ = t.commit("place.legalize");
        }

        let mut metric = |name: &str, v: f64| ctx.env.events.metric(None, name, v);
        metric("place.lg.disp.mean", stats.mean_disp);
        metric("place.lg.disp.max", stats.max_disp);
        metric("place.lg.decreasing", f64::from(u8::from(stats.leftward)));
        metric("place.hpwl.dbu", wire.dbu());
        Ok(PlaceLegalized {
            cells: stats.cells,
            cells_moved: stats.moved,
            grown: stats.grown,
            fallbacks: stats.fallbacks,
            mean_disp_dbu: stats.mean_disp,
            max_disp_dbu: stats.max_disp,
            hpwl_dbu: wire.dbu(),
            timing: weights.map(|w| super::detailed::StepTimingOut {
                wns_ps: w.wns_ps,
                tns_ps: w.tns_ps,
                weighted_nets: w.weighted_nets,
                weighted_cells: w.weighted_objs,
            }),
        })
    }
}

/// The checks and notes of scope `changed`. The window scope checks the cells it places; the
/// cells it leaves are the caller's. The command provides `legal`, so it checks the whole
/// result: the cells that are not named must have been legal. (Linear in the design, like the
/// model build.)
fn window_report(
    ctx: &mut Ctx,
    model: &PlaceModel,
    pos: &[Point],
    orient: &[Orient],
    stats: &LgStats,
) -> Result<(), Diagnostic> {
    let report = check(model, pos, orient);
    if !report.is_legal() {
        return Err(Diagnostic::new(
            WINDOW_NOT_LEGAL,
            format!(
                "scope `changed` leaves a placement that is not legal, so a cell that is not named was not legal: {}",
                report.summary()
            ),
        ));
    }
    for n in stats.notes() {
        ctx.env.emit(n);
    }
    Ok(())
}

/// The flags of the movable cells named in `cells`.
fn changed_flags(model: &PlaceModel, p: &PlaceLegalizeParams) -> Result<Vec<bool>, Diagnostic> {
    let Some(cells) = &p.cells else {
        return Err(Diagnostic::new(
            WINDOW_PARAMS,
            "scope `changed` needs `cells`, the instance names of the cells that changed"
                .to_owned(),
        ));
    };
    let mut flags = vec![false; model.objs.len()];
    let by_name: std::collections::HashMap<&str, usize> = model
        .objs
        .name
        .iter()
        .enumerate()
        .filter(|(i, _)| model.objs.movable[*i])
        .map(|(i, n)| (&**n, i))
        .collect();
    for c in cells {
        let Some(&i) = by_name.get(c.as_str()) else {
            return Err(Diagnostic::new(
                WINDOW_PARAMS,
                format!("`cells` names `{c}`, which is not a movable cell of the design"),
            ));
        };
        if !sc_place::lg::places(model, i) {
            return Err(Diagnostic::new(
                WINDOW_PARAMS,
                format!(
                    "`cells` names `{c}`, which is taller than a row and is not a standard cell of a whole number of rows with supply rails on its edges; legalisation does not place it"
                ),
            ));
        }
        flags[i] = true;
    }
    Ok(flags)
}

/// The window of the parameters, and the note naming the values that were not set.
fn window_of(
    model: &PlaceModel,
    p: &PlaceLegalizeParams,
) -> Result<(Window, Option<Diagnostic>), Diagnostic> {
    let dbu = f64::from(model.dbu_per_um.max(1));
    let mut w = Window::proposed(model.dbu_per_um.max(1));
    let mut unset: Vec<&str> = Vec::new();
    let um = |v: f64, what: &str| -> Result<i32, Diagnostic> {
        if !(v.is_finite() && v > 0.0) || v * dbu > f64::from(i32::MAX) {
            return Err(Diagnostic::new(
                WINDOW_PARAMS,
                format!("`{what}` must be a positive length in microns, got {v}"),
            ));
        }
        #[allow(clippy::cast_possible_truncation, reason = "range checked above")]
        Ok((v * dbu).round() as i32)
    };
    match p.window_um {
        Some(v) => {
            w.width = um(v, "window_um")?;
            w.limit = w.width;
        }
        None => unset.push("window_um = 10"),
    }
    match p.window_rows {
        Some(r) if r > sc_place::lg::MAX_ROWS => {
            return Err(Diagnostic::new(
                WINDOW_PARAMS,
                format!(
                    "`window_rows` must be at most {}, got {r}",
                    sc_place::lg::MAX_ROWS
                ),
            ));
        }
        Some(r) => w.rows = r,
        None => unset.push("window_rows = 1"),
    }
    match p.weight {
        Some(0) => {
            return Err(Diagnostic::new(
                WINDOW_PARAMS,
                "`weight` must be 1 or more".to_owned(),
            ));
        }
        Some(k) => w.weight = k,
        None => unset.push("weight = 4"),
    }
    if let Some(v) = p.limit_um {
        w.limit = um(v, "limit_um")?;
    } else {
        unset.push("limit_um = the half width of the window");
    }
    let note = (!unset.is_empty()).then(|| {
        Diagnostic::new(
            WINDOW_DEFAULTS,
            format!("the window took its defaults: {}", unset.join(", ")),
        )
    });
    Ok((w, note))
}

#[cfg(test)]
mod tests {
    use craft_api::command::CommandKind;
    use craft_api::diag::Diagnostic;
    use craft_api::fact::Fact;
    use craft_api::knob::Knobs;
    use craft_core::geom::{Orient, Point};
    use craft_core::id::InstId;
    use craft_db::{Db, PlaceStatus};
    use craft_kernel::Ctx;
    use sc_libbuild::{LibFitKnobs, LibSyntheticKnobs};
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
            .chain(sc_place::knobs::LgKnobs::defs())
        {
            ctx.env.knobs.insert(d.name, d.default);
        }
        ctx
    }

    fn run(reg: &Registry, id: &str, ctx: &mut Ctx, p: Value) -> Result<Value, Diagnostic> {
        reg.command(id).unwrap().run_json(ctx, p)
    }

    /// The tiny Bookshelf design, loaded into a fresh context.
    fn loaded(reg: &Registry) -> (Ctx, tempfile::TempDir) {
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

    fn events(ctx: &mut Ctx) -> (Vec<Diagnostic>, Vec<(String, f64)>) {
        let (d, m) = ctx.env.events.take_sorted();
        (
            d.into_iter().map(|(_, _, d)| d).collect(),
            m.into_iter().map(|m| (m.name, m.value)).collect(),
        )
    }

    fn metric(all: &[(String, f64)], name: &str) -> f64 {
        all.iter()
            .find(|(n, _)| n == name)
            .unwrap_or_else(|| panic!("no metric {name} in {all:?}"))
            .1
    }

    /// The tiny design with `n` more legal cells (2 by 2) on new rows of 20 sites.
    fn crowded(reg: &Registry, n: i32) -> (Ctx, tempfile::TempDir) {
        let (mut ctx, dir) = loaded(reg);
        let snap = ctx.db.snapshot();
        let master = *snap.design.insts.master.get(inst(&ctx, "a5").raw());
        let mut t = ctx.db.begin();
        let top = t.design().top.unwrap();
        for r in 0..n / 10 {
            t.add_row(
                &format!("x{r}"),
                "core",
                Point {
                    x: 0,
                    y: 100 + 2 * r,
                },
                Orient::N,
                20,
                Point { x: 1, y: 0 },
            );
        }
        for i in 0..n {
            let c = t
                .add_inst(craft_db::ROOT_SCOPE, &format!("s{i}"), top, master)
                .unwrap();
            let at = Point {
                x: (i % 10) * 2,
                y: 100 + 2 * (i / 10),
            };
            t.place(c, at, Orient::N, PlaceStatus::Placed).unwrap();
        }
        let _ = t.commit("cells");
        let _ = events(&mut ctx);
        (ctx, dir)
    }

    #[test]
    fn legalize_contract() {
        let reg = standard();
        let cmd = reg.command("place.legalize").unwrap();
        let m = cmd.meta();
        assert_eq!(m.kind, CommandKind::Mutation);
        assert!(m.undoable && m.cancellable);
        assert_eq!(
            m.knobs,
            [
                "place.lg",
                "timing",
                "wire",
                "route.estimate",
                "kernel.backend.sta"
            ]
        );
        assert!(m.inputs.is_empty() && m.outputs.is_empty());
        assert_eq!(
            m.requires,
            [Fact::Library, Fact::Netlist, Fact::Floorplan, Fact::Placed]
        );
        assert_eq!(m.provides, [Fact::Legal]);
        assert_eq!(m.invalidates, [Fact::Parasitics, Fact::GlobalRouted]);
        assert_eq!(cmd.params_schema()["required"], json!(["scope"]));

        let (mut ctx, _dir) = loaded(&reg);
        // `scope` has no default and is a closed set.
        for bad in [json!({}), json!({"scope": "some"}), json!({"scope": null})] {
            let e = run(&reg, "place.legalize", &mut ctx, bad).unwrap_err();
            assert_eq!(e.code().as_str(), "API0001");
        }
        // The tiny design has one violation: a5 is `FS` in a north row.
        let before = run(&reg, "place.check", &mut ctx, json!({"require": "report"})).unwrap();
        assert_eq!(before["violations"][0]["code"], "PLC0105");
        let _ = events(&mut ctx);

        let start = ctx.db.snapshot();
        let out = run(&reg, "place.legalize", &mut ctx, json!({"scope": "all"})).unwrap();
        let (diags, m) = events(&mut ctx);
        assert!(diags.is_empty(), "{diags:?}");
        assert_eq!(out["cells"], 8);
        // The cells that moved are those whose place differs from the start.
        let end = ctx.db.snapshot();
        let (a, b) = (&start.design.insts, &end.design.insts);
        let differ = (0..a.len())
            .filter(|&i| (*a.x.get(i), *a.y.get(i)) != (*b.x.get(i), *b.y.get(i)))
            .count() as u64;
        // Only the orientation of a5 changes: no cell moves.
        assert_eq!(differ, 0);
        assert_eq!(out["cells_moved"], differ);
        let mean = metric(&m, "place.lg.disp.mean");
        let max = metric(&m, "place.lg.disp.max");
        assert_eq!(out["mean_disp_dbu"], mean);
        assert_eq!(out["max_disp_dbu"], max);
        assert!(max >= mean && mean >= 0.0);
        assert_eq!(
            metric(&m, "place.hpwl.dbu"),
            out["hpwl_dbu"].as_f64().unwrap()
        );
        // Both orders of x give the same places here, so the increasing one is kept.
        assert_eq!(metric(&m, "place.lg.decreasing"), 0.0);
        assert_eq!(m.len(), 4);
        // The result passes the checker; every movable cell is placed, a5 is north.
        let after = run(&reg, "place.check", &mut ctx, json!({"require": "legal"})).unwrap();
        assert_eq!(after["violations"], json!([]));
        let (_, orient, status) = at(&ctx, "a5");
        assert_eq!(orient, Orient::N);
        assert_eq!(status, PlaceStatus::Placed);
        // Legal cells did not move: a second run in the incremental scope places nothing.
        let again = run(
            &reg,
            "place.legalize",
            &mut ctx,
            json!({"scope": "illegal"}),
        )
        .unwrap();
        assert_eq!(again["cells"], 0);
        assert_eq!(again["cells_moved"], 0);
        assert_eq!(again["max_disp_dbu"], 0.0);
    }

    /// A legal cell put on another one: `illegal` places both, and `cells_moved` and the
    /// distances are those of the cells whose place differs between the two snapshots.
    #[test]
    fn the_cells_that_moved_are_counted_and_measured() {
        let reg = standard();
        let (mut ctx, _dir) = loaded(&reg);
        run(&reg, "place.legalize", &mut ctx, json!({"scope": "all"})).unwrap();
        let _ = events(&mut ctx);
        let target = at(&ctx, "a2").0;
        let a1 = inst(&ctx, "a1");
        let mut t = ctx.db.begin();
        t.place(a1, target, Orient::N, PlaceStatus::Placed).unwrap();
        let _ = t.commit("overlap");
        let start = ctx.db.snapshot();
        let out = run(
            &reg,
            "place.legalize",
            &mut ctx,
            json!({"scope": "illegal"}),
        )
        .unwrap();
        let end = ctx.db.snapshot();
        let (a, b) = (&start.design.insts, &end.design.insts);
        let dist: Vec<f64> = (0..a.len())
            .map(|i| {
                f64::from(*a.x.get(i) - *b.x.get(i)).hypot(f64::from(*a.y.get(i) - *b.y.get(i)))
            })
            .filter(|d| *d > 0.0)
            .collect();
        assert_ne!(dist.len(), 0);
        assert_eq!(out["cells_moved"], dist.len() as u64);
        assert!(out["cells"].as_u64().unwrap() >= dist.len() as u64);
        assert_eq!(
            out["max_disp_dbu"].as_f64().unwrap(),
            dist.iter().copied().fold(0.0, f64::max)
        );
        let cells = out["cells"].as_f64().unwrap();
        let mean = out["mean_disp_dbu"].as_f64().unwrap();
        assert!(
            (mean * cells - dist.iter().sum::<f64>()).abs() < 1e-9,
            "{mean}"
        );
    }

    #[test]
    fn changed_scope_places_the_named_cells_and_checks_its_parameters() {
        let reg = standard();
        let (mut ctx, _dir) = loaded(&reg);
        run(&reg, "place.legalize", &mut ctx, json!({"scope": "all"})).unwrap();
        let _ = events(&mut ctx);
        let before = ctx.db.snapshot();
        // Missing, unknown and misplaced parameters are PLC0607 and change nothing.
        for bad in [
            json!({"scope": "changed"}),
            json!({"scope": "changed", "cells": ["nope"]}),
            json!({"scope": "changed", "cells": ["a1"], "window_um": -1.0}),
            json!({"scope": "changed", "cells": ["a1"], "weight": 0}),
            json!({"scope": "changed", "cells": ["a1"], "window_rows": 65}),
            json!({"scope": "all", "cells": ["a1"]}),
        ] {
            let e = run(&reg, "place.legalize", &mut ctx, bad).unwrap_err();
            assert_eq!(e.code().as_str(), "PLC0607", "{}", e.message);
        }
        assert_eq!(before.epoch, ctx.db.snapshot().epoch);
        // A legal design stays put; the note names every default taken.
        let out = run(
            &reg,
            "place.legalize",
            &mut ctx,
            json!({"scope": "changed", "cells": ["a1"]}),
        )
        .unwrap();
        assert!(out["cells"].as_u64().unwrap() >= 1, "{out}");
        assert_eq!(
            (out["grown"].clone(), out["fallbacks"].clone()),
            (json!(0), json!(0))
        );
        let (diags, _) = events(&mut ctx);
        let note = diags
            .iter()
            .find(|d| d.code().as_str() == "PLC0606")
            .unwrap();
        for d in [
            "window_um = 10",
            "window_rows = 1",
            "weight = 4",
            "limit_um",
        ] {
            assert!(note.message.contains(d), "{}", note.message);
        }
        let after = run(&reg, "place.check", &mut ctx, json!({"require": "legal"})).unwrap();
        assert_eq!(after["violations"], json!([]));
    }

    #[test]
    fn changed_scope_refuses_a_design_whose_other_cells_are_not_legal() {
        let reg = standard();
        let (mut ctx, _dir) = loaded(&reg);
        run(&reg, "place.legalize", &mut ctx, json!({"scope": "all"})).unwrap();
        // Two cells that are not named sit on one place, away from the named one.
        let (p2, o2, _) = at(&ctx, "a2");
        let a3 = inst(&ctx, "a3");
        let mut t = ctx.db.begin();
        t.place(a3, p2, o2, PlaceStatus::Placed).unwrap();
        let _ = t.commit("overlap");
        let _ = events(&mut ctx);
        let before = ctx.db.snapshot();
        let e = run(
            &reg,
            "place.legalize",
            &mut ctx,
            json!({"scope": "changed", "cells": ["a1"], "window_um": 0.001}),
        )
        .unwrap_err();
        assert_eq!(e.code().as_str(), "PLC0609", "{}", e.message);
        assert!(e.message.contains("overlap"), "{}", e.message);
        assert_eq!(before.epoch, ctx.db.snapshot().epoch);
    }

    #[test]
    fn cancel_leaves_epoch() {
        let reg = standard();
        let (mut ctx, _dir) = loaded(&reg);
        let before = ctx.db.snapshot();
        ctx.env.job.cancel();
        let e = run(&reg, "place.legalize", &mut ctx, json!({"scope": "all"})).unwrap_err();
        assert_eq!(e.code().as_str(), "KRN0003");
        let after = ctx.db.snapshot();
        assert_eq!(before.epoch, after.epoch);
        assert!(before.design.content_eq(&after.design));
    }

    #[test]
    fn budget_spent_after_the_first_batch_leaves_epoch() {
        // The first charge (4096 cells) passes a budget of 4096, the second (4 cells) does not.
        let reg = standard();
        let (mut ctx, _dir) = crowded(&reg, 4100);
        let before = ctx.db.snapshot();
        ctx.env.job = craft_kernel::Job::new(Some(4096));
        let e = run(&reg, "place.legalize", &mut ctx, json!({"scope": "all"})).unwrap_err();
        assert_eq!(e.code().as_str(), "KRN0002");
        // The first batch was charged, then the rest was refused.
        assert_eq!(ctx.env.job.progress().done, 4108);
        let after = ctx.db.snapshot();
        assert_eq!(before.epoch, after.epoch);
        assert!(before.design.content_eq(&after.design));
        assert_eq!(events(&mut ctx).1, []);
        // With room in the budget the same design legalises.
        ctx.env.job = craft_kernel::Job::new(None);
        let out = run(&reg, "place.legalize", &mut ctx, json!({"scope": "all"})).unwrap();
        assert_eq!(out["cells"], 4108);
    }

    #[test]
    fn overlapping_rows_are_plc0603_and_leave_epoch() {
        let reg = standard();
        let (mut ctx, _dir) = loaded(&reg);
        let mut t = ctx.db.begin();
        t.add_row(
            "over",
            "core",
            Point { x: 5, y: 0 },
            Orient::N,
            10,
            Point { x: 1, y: 0 },
        );
        let _ = t.commit("overlap");
        let before = ctx.db.snapshot();
        for scope in ["all", "illegal"] {
            let e = run(&reg, "place.legalize", &mut ctx, json!({"scope": scope})).unwrap_err();
            assert_eq!(e.code().as_str(), "PLC0603");
            assert!(e.message.contains("y 0, x [0, 20)"), "{}", e.message);
            assert!(e.message.contains("y 0, x [5, 15)"), "{}", e.message);
        }
        let after = ctx.db.snapshot();
        assert_eq!(before.epoch, after.epoch);
        assert!(before.design.content_eq(&after.design));
        assert_eq!(events(&mut ctx).1, []);
    }

    #[test]
    fn failed_run_leaves_epoch() {
        // A cell wider than any row: PLC0601, nothing committed.
        let reg = standard();
        let (mut ctx, _dir) = loaded(&reg);
        let snap = ctx.db.snapshot();
        let master = *snap.design.insts.master.get(inst(&ctx, "a5").raw());
        let mut t = ctx.db.begin();
        let top = t.design().top.unwrap();
        for i in 0..400 {
            let c = t
                .add_inst(craft_db::ROOT_SCOPE, &format!("s{i}"), top, master)
                .unwrap();
            t.place(c, Point { x: 0, y: 0 }, Orient::N, PlaceStatus::Placed)
                .unwrap();
        }
        let _ = t.commit("too many");
        let before = ctx.db.snapshot();
        let e = run(&reg, "place.legalize", &mut ctx, json!({"scope": "all"})).unwrap_err();
        assert_eq!(e.code().as_str(), "PLC0601");
        assert!(e.message.contains("`s48`"), "{}", e.message);
        let after = ctx.db.snapshot();
        assert_eq!(before.epoch, after.epoch);
        assert!(before.design.content_eq(&after.design));
    }

    #[test]
    fn undo_restores_columns() {
        let reg = standard();
        let (mut ctx, _dir) = loaded(&reg);
        let before = ctx.db.snapshot();
        run(&reg, "place.legalize", &mut ctx, json!({"scope": "all"})).unwrap();
        let done = ctx.db.snapshot();
        assert_ne!(before.epoch, done.epoch);
        assert!(!before.design.content_eq(&done.design));
        ctx.db.undo().unwrap();
        let back = ctx.db.snapshot();
        assert!(before.design.content_eq(&back.design));
        // a5 is `FS` again, as the file had it.
        assert_eq!(at(&ctx, "a5").1, Orient::FS);
        // And the command can run again on the restored design.
        run(&reg, "place.legalize", &mut ctx, json!({"scope": "all"})).unwrap();
    }
}
