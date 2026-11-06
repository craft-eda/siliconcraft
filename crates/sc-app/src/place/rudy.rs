//! `place.rudy`: the RUDY wire-demand map of the committed placement and its density summary.

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Registry as _, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_kernel::Ctx;
use sc_place::PlaceModel;
use sc_place::rudy::{demand_stats, rudy};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::maps::{PeakTile, TopOut, die, die_grid, top_metrics, top_out};
use crate::registry::Registry;

pub(super) fn add(reg: &mut Registry) {
    reg.add(Box::new(PlaceRudyCmd));
}

/// The parameters of `place.rudy`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PlaceRudyParams {
    /// The side of a square tile in microns, rounded to whole database units. There is no
    /// default.
    pub tile_um: f64,
}

/// The output of `place.rudy`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct PlaceRudied {
    /// The tile side in database units.
    pub tile_dbu: i64,
    /// The columns of the grid.
    pub columns: u64,
    /// The rows of the grid.
    pub rows: u64,
    /// The wire demand of all tiles in microns; equal to the HPWL up to rounding.
    pub total_um: f64,
    /// The highest density, um of wire per square um.
    pub peak: f64,
    /// Where the highest density is, the first tile in row order on a tie.
    pub peak_tile: PeakTile,
    /// The densest 0.5, 1, 2 and 5 percent of the tiles: their mean density in um of wire per
    /// square um.
    pub top: Vec<TopOut>,
}

struct PlaceRudyCmd;

impl Command<Ctx> for PlaceRudyCmd {
    type Params = PlaceRudyParams;
    type Output = PlaceRudied;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "place.rudy",
            "Measure the wire demand per tile with RUDY",
            CommandKind::Query,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_description(
            "Lays a grid of square tiles of `tile_um` microns over the die and spreads the wire of each net evenly over the bounding box of its pins (RUDY), so a tile holds the wire of the nets whose boxes cover it, in proportion to the area covered. The demand of all tiles is the half-perimeter wirelength.\n\n\
            It reports demand, not overflow: the density of a tile is its wire over its area, in um of wire per square um (the last column and row can be narrower than a tile). The output gives the peak density and its tile, and the mean density of the densest 0.5, 1, 2 and 5 percent of the tiles. The metrics are `place.rudy.peak`, `place.rudy.top_0_5`, `place.rudy.top_1`, `place.rudy.top_2`, `place.rudy.top_5` and `place.rudy.total_um`.\n\n\
            `tile_um` has no default and is rounded to whole database units; a size below one unit is an error (`GRD0002`), as is a grid of more than 2^24 tiles (`GRD0003`). A design without a die area is an error (`GRD0001`), as is a pin outside the die (`PLC0904`). It changes no design state.",
        )
        .with_examples(const { &[
            Example::flow(
                "The wire demand of a global placement on tiles of 10 um",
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
path = "global"
command = "place.global"
params = { init = "center" }

[[step]]
path = "rudy"
command = "place.rudy"
params = { tile_um = 10.0 }
"#,
            ),
        ]})
        .with_see_also(&["place.check", "place.global"])
        .with_diagnostics(&["GRD0001", "GRD0002", "GRD0003", "PLC0904", "PLC0905", "PLC0001"])
        .with_summary(&["place.rudy.peak", "place.rudy.top_1"])
        .with_facts(&[Fact::Library, Fact::Netlist, Fact::Floorplan, Fact::Placed], &[], &[])
    }

    fn run(&self, ctx: &mut Ctx, p: PlaceRudyParams) -> Result<PlaceRudied, Diagnostic> {
        let snap = ctx.db.snapshot();
        die(&snap.design)?;
        let (model, notes) = PlaceModel::build(&snap, &ctx.env.job)?;
        let dbu = model.dbu_per_um;
        let grid = die_grid(&snap.design, p.tile_um, dbu)?;
        for n in notes {
            ctx.env.emit(n);
        }
        let map = rudy(&model, &model.objs.at, &model.objs.orient, &grid)?;
        ctx.env.job.charge(model.net_count() as u64)?;
        let s = demand_stats(&map, dbu);
        ctx.env.job.charge(grid.len() as u64)?;

        let mut metric = |name: &str, v: f64| ctx.env.events.metric(None, name, v);
        metric("place.rudy.peak", s.peak);
        for (t, name) in s.top.iter().zip(top_metrics("place.rudy")) {
            metric(&name, t.mean);
        }
        metric("place.rudy.total_um", s.total_um);
        let (side, _) = grid.pitch().unwrap_or_default();
        Ok(PlaceRudied {
            tile_dbu: i64::from(side),
            columns: grid.nx() as u64,
            rows: grid.ny() as u64,
            total_um: s.total_um,
            peak: s.peak,
            peak_tile: PeakTile::of(&grid, s.peak_tile, dbu),
            top: top_out(&s.top),
        })
    }
}

#[cfg(test)]
mod tests {
    use sc_api::command::CommandKind;
    use sc_api::diag::Diagnostic;
    use sc_api::fact::Fact;
    use sc_api::knob::Knobs;
    use sc_db::Db;
    use sc_kernel::Ctx;
    use sc_libbuild::{LibFitKnobs, LibSyntheticKnobs};
    use serde_json::{Value, json};

    use crate::{BuildId, Registry};

    fn standard() -> Registry {
        Registry::standard(&BuildId::from_parts("0.0.0", None, false)).unwrap()
    }

    fn run(reg: &Registry, id: &str, ctx: &mut Ctx, p: Value) -> Result<Value, Diagnostic> {
        reg.command(id).unwrap().run_json(ctx, p)
    }

    /// The tiny Bookshelf design (one DBU per micron, die 20 by 10), loaded into a fresh context.
    fn loaded(reg: &Registry) -> (Ctx, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = Ctx::new(Db::new());
        for d in LibFitKnobs::defs()
            .into_iter()
            .chain(LibSyntheticKnobs::defs())
        {
            ctx.env.knobs.insert(d.name, d.default);
        }
        let f = |ext: &str| {
            sc_io::testdata::bookshelf_tiny()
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

    fn metrics(ctx: &mut Ctx) -> Vec<(String, f64)> {
        let (_, m) = ctx.env.events.take_sorted();
        m.into_iter().map(|m| (m.name, m.value)).collect()
    }

    #[test]
    fn place_rudy_hand_values() {
        let reg = standard();
        let (mut ctx, _dir) = loaded(&reg);
        let epoch = ctx.db.snapshot().epoch;
        let out = run(&reg, "place.rudy", &mut ctx, json!({"tile_um": 10.0})).unwrap();
        // Pins from the `.nets` and `.pl` files: n0 (10) n1 (4) and n2 (4) lie left of x = 10,
        // n3 (4), n4 (6), n5 (10), n6 (4) and n7 (11) right of it: 18 and 35 DBU of wire over
        // tiles of 100 square DBU.
        assert_eq!(out["tile_dbu"], 10);
        assert_eq!(
            (out["columns"].clone(), out["rows"].clone()),
            (json!(2), json!(1))
        );
        assert_eq!(out["total_um"], 53.0);
        assert_eq!(out["peak"], 0.35);
        assert_eq!(
            out["peak_tile"],
            json!({"column": 1, "row": 0, "x_um": 10.0, "y_um": 0.0})
        );
        let top = out["top"].as_array().unwrap();
        assert_eq!(top.len(), 4);
        for (t, pct) in top.iter().zip([0.5, 1.0, 2.0, 5.0]) {
            assert_eq!(t, &json!({"percent": pct, "tiles": 1, "mean": 0.35}));
        }
        let m = metrics(&mut ctx);
        let names: Vec<&str> = m.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(
            names,
            [
                "place.rudy.peak",
                "place.rudy.top_0_5",
                "place.rudy.top_1",
                "place.rudy.top_2",
                "place.rudy.top_5",
                "place.rudy.total_um",
            ]
        );
        assert_eq!(m[0].1, 0.35);
        assert_eq!(m[5].1, 53.0);
        assert_eq!(ctx.db.snapshot().epoch, epoch);
    }

    #[test]
    fn place_rudy_splits_a_tile() {
        let reg = standard();
        let (mut ctx, _dir) = loaded(&reg);
        // Tiles of 7: columns 0..7, 7..14, 14..20 and rows 0..7, 7..10. Only the shape of the
        // answer is pinned by hand here: the demand of all tiles is still the HPWL.
        let out = run(&reg, "place.rudy", &mut ctx, json!({"tile_um": 7.0})).unwrap();
        assert_eq!(
            (out["columns"].clone(), out["rows"].clone()),
            (json!(3), json!(2))
        );
        assert!((out["total_um"].as_f64().unwrap() - 53.0).abs() < 0.01);
        // 2.5 um at one DBU per um rounds half to even: tiles of 2, 10 by 5 of them.
        let out = run(&reg, "place.rudy", &mut ctx, json!({"tile_um": 2.5})).unwrap();
        assert_eq!(out["tile_dbu"], 2);
        assert_eq!(
            (out["columns"].clone(), out["rows"].clone()),
            (json!(10), json!(5))
        );
    }

    #[test]
    fn place_rudy_refuses_a_tile_below_one_unit() {
        let reg = standard();
        let (mut ctx, _dir) = loaded(&reg);
        for bad in [0.4, 0.0, -3.0] {
            let e = run(&reg, "place.rudy", &mut ctx, json!({"tile_um": bad})).unwrap_err();
            assert_eq!(e.code().as_str(), "GRD0002", "{bad}");
            assert!(e.message.contains(&format!("{bad} um")), "{}", e.message);
        }
        let e = run(&reg, "place.rudy", &mut ctx, json!({"tile_um": 0.001})).unwrap_err();
        assert_eq!(e.code().as_str(), "GRD0002");
        let e = run(&reg, "place.rudy", &mut ctx, json!({})).unwrap_err();
        assert_eq!(e.code().as_str(), "API0001");
    }

    #[test]
    fn place_rudy_without_a_die_is_grd0001() {
        let reg = standard();
        let (mut ctx, _dir) = loaded(&reg);
        let mut t = ctx.db.begin();
        t.set_die(None).unwrap();
        let _ = t.commit("no die");
        let e = run(&reg, "place.rudy", &mut ctx, json!({"tile_um": 10.0})).unwrap_err();
        assert_eq!(e.code().as_str(), "GRD0001");
    }

    #[test]
    fn place_rudy_meta() {
        let reg = standard();
        let meta = reg.command("place.rudy").unwrap().meta();
        assert_eq!(meta.kind, CommandKind::Query);
        assert_eq!(
            meta.requires,
            [Fact::Library, Fact::Netlist, Fact::Floorplan, Fact::Placed]
        );
        assert!(meta.knobs.is_empty() && meta.provides.is_empty() && meta.invalidates.is_empty());
    }
}
