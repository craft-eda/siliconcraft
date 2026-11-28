//! `place.congestion`: the routing capacity per tile from tracks and blockages, and the
//! overflow of the RUDY wire demand over it.

use std::fmt::Write as _;

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_format::IO0002;
use sc_grid::capacity::{CapacityMap, Demand, LayerInput, TRACK_FRAC_BITS, overflow_stats};
use sc_grid::layers::{Blockers, blockers, routing_layers};
use sc_kernel::{Ctx, try_map};
use sc_place::PlaceModel;
use sc_place::rudy::{DEMAND_FRAC_BITS, rudy};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::maps::{PeakTile, TopOut, die, die_grid, top_metrics, top_out};

pub(super) fn add(reg: &mut dyn sc_api::command::Registry<sc_kernel::Ctx>) {
    reg.add(Box::new(PlaceCongestionCmd));
}

/// The parameters of `place.congestion`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PlaceCongestionParams {
    /// The side of a square tile in microns, rounded to whole database units. There is no
    /// default.
    pub tile_um: f64,
    /// The lowest routing layer that carries capacity, by its library name.
    pub min_layer: String,
    /// The highest routing layer that carries capacity, by its library name.
    pub max_layer: String,
    /// A tab-separated file of every tile: column, row, lower-left corner, demand, capacity and
    /// the free tracks of each layer. Nothing is written without it.
    #[serde(default)]
    pub map_out: Option<String>,
}

/// The capacity of one routing layer.
#[derive(Debug, Serialize, JsonSchema)]
pub struct LayerOut {
    /// The layer name.
    pub name: String,
    /// `horizontal` or `vertical`: the direction of its tracks.
    pub direction: String,
    /// `design` when the tracks are the design's track patterns, `pitch` when they come from
    /// the layer pitch.
    pub tracks_from: String,
    /// The tracks of the layer in the die.
    pub tracks: u64,
    /// The blocking shapes on the layer.
    pub shapes: u64,
    /// The free track length of the layer, in um, as the map counts it.
    pub capacity_um: f64,
    /// The blocked track length, in um.
    pub blocked_um: f64,
}

/// The output of `place.congestion`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct PlaceCongested {
    /// The tile side in database units.
    pub tile_dbu: i64,
    /// The columns of the grid.
    pub columns: u64,
    /// The rows of the grid.
    pub rows: u64,
    /// The routing layers, lowest first.
    pub layers: Vec<LayerOut>,
    /// The RUDY wire demand of all tiles in um.
    pub demand_um: f64,
    /// The free track length of all tiles and layers in um.
    pub capacity_um: f64,
    /// The demand above the capacity, summed over the tiles, in um.
    pub overflow_um: f64,
    /// The tiles whose demand is above their capacity.
    pub overflow_tiles: u64,
    /// The largest overflow of one tile in um.
    pub peak_overflow_um: f64,
    /// Where it is, the first tile in row order on a tie.
    pub peak_overflow_tile: PeakTile,
    /// The largest demand over capacity of a tile with capacity.
    pub peak_utilisation: f64,
    /// Where it is, the first tile in row order on a tie.
    pub peak_utilisation_tile: PeakTile,
    /// The 0.5, 1, 2 and 5 percent of the tiles with capacity with the highest utilisation:
    /// their mean demand over capacity.
    pub top: Vec<TopOut>,
    /// The tiles with demand and no capacity, left out of the utilisation.
    pub blocked_with_demand: u64,
}

/// The rows of tiles per task of the map file.
const ROWS_PER_TASK: usize = 64;

/// The map file: a header, then one line per tile in tile order.
fn map_text(cap: &CapacityMap, names: &[String], demand: &[i64]) -> Result<String, Diagnostic> {
    let g = cap.grid();
    let lengths = cap.lengths();
    let mut head = format!(
        "# demand: DBU of wire times 2^{DEMAND_FRAC_BITS}; capacity: DBU of free track over all layers times 2^{TRACK_FRAC_BITS}; layers: free tracks times 2^{TRACK_FRAC_BITS}; x, y: the lower-left corner in DBU\ncolumn\trow\tx\ty\tdemand\tcapacity"
    );
    for n in names {
        let _ = write!(head, "\t{n}");
    }
    head.push('\n');
    let chunks: Vec<usize> = (0..g.ny().div_ceil(ROWS_PER_TASK)).collect();
    let parts = try_map(&chunks, |_, &c| {
        let mut t = String::new();
        for j in c * ROWS_PER_TASK..((c + 1) * ROWS_PER_TASK).min(g.ny()) {
            for i in 0..g.nx() {
                let k = g.index(i, j);
                let at = g.tile(i, j).lo;
                let _ = write!(
                    t,
                    "{i}\t{j}\t{}\t{}\t{}\t{}",
                    at.x, at.y, demand[k], lengths[k]
                );
                for l in cap.layers() {
                    let _ = write!(t, "\t{}", l.tracks[k]);
                }
                t.push('\n');
            }
        }
        Ok(t)
    })?;
    Ok(head + &parts.concat())
}

#[allow(clippy::cast_precision_loss, reason = "a length for reporting")]
fn um(dbu: i64, dbu_per_um: u32) -> f64 {
    dbu as f64 / f64::from(dbu_per_um)
}

struct PlaceCongestionCmd;

impl Command<Ctx> for PlaceCongestionCmd {
    type Params = PlaceCongestionParams;
    type Output = PlaceCongested;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "place.congestion",
            "Measure routing capacity and the overflow of the wire demand per tile",
            CommandKind::Query,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_outputs(&["map_out"])
        .with_plain_strings(&["min_layer", "max_layer"])
        .with_description(
            "Lays a grid of square tiles of `tile_um` microns over the die and counts the routing capacity of each tile on the routing layers from `min_layer` to `max_layer`: the tracks of each layer in its preferred direction, each by the part of its length in the tile that no shape blocks. The tracks are the design's track patterns (DEF `TRACKS`, or those of `floorplan.init` and `floorplan.tracks`); a layer without them takes the tracks the floorplan rule makes from its LEF pitch and offset, with the note `GRD0014` (`GRD0017` when that rule makes none). Routing blockages, the obstructions of placed instances and the special wiring (power stripes, rails and their vias) block a track where they come closer to it than the track pitch less half the wire width.\n\n\
            The wire demand is RUDY, as `place.rudy` computes it. The overflow of a tile is its demand above its free track length summed over the layers, in um. The output gives the capacity per layer, the total and peak overflow, the overflowed tile count, the peak utilisation (demand over capacity) and the mean utilisation of the 0.5, 1, 2 and 5 percent of the tiles with the highest one. The metrics are `place.congestion.overflow_um`, `place.congestion.overflow_tiles`, `place.congestion.peak_overflow_um`, `place.congestion.peak_utilisation`, `place.congestion.top_0_5` to `place.congestion.top_5`, `place.congestion.capacity_um` and `place.congestion.demand_um`.\n\n\
            `map_out` writes every tile to a tab-separated file. Pins and regular wiring do not reduce the capacity. It changes no design state.",
        )
        .with_examples(const { &[
            Example::flow(
                "The overflow of a placed DEF on tiles of 6.9 um over met1 to met5",
                r#"[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/help/hd.sclib"] }

[[step]]
path = "place"
command = "io.read_placed_def"
params = { def = "crates/sc-io/testdata/def/sky130_flat.def" }

[[step]]
path = "congestion"
command = "place.congestion"
params = { tile_um = 6.9, min_layer = "met1", max_layer = "met5" }
"#,
            ),
        ]})
        .with_see_also(&["place.rudy", "place.check"])
        .with_diagnostics(&[
            "GRD0001", "GRD0002", "GRD0003", "GRD0004", "GRD0005", "GRD0006", "GRD0011",
            "GRD0012", "GRD0013", "GRD0014", "GRD0015", "GRD0016", "GRD0017", "PLC0904", "PLC0905",
            "PLC0001", "IO0002",
        ])
        .with_summary(&["place.congestion.overflow_um", "place.congestion.peak_utilisation"])
        .with_facts(&[Fact::Library, Fact::Netlist, Fact::Floorplan, Fact::Placed], &[], &[])
    }

    #[allow(
        clippy::too_many_lines,
        reason = "the layers, the demand, the shapes, the map and the output in order"
    )]
    fn run(&self, ctx: &mut Ctx, p: PlaceCongestionParams) -> Result<PlaceCongested, Diagnostic> {
        let snap = ctx.db.snapshot();
        let d = &snap.design;
        let area = die(d)?;
        let Some(libs) = d.libs.clone() else {
            return Err(Diagnostic::new(
                sc_grid::codes::NOT_A_ROUTING_LAYER,
                format!(
                    "no library is loaded, so `{}` is not a routing layer",
                    p.min_layer
                ),
            ));
        };
        let (layers, layer_notes) = routing_layers(d, &libs, area, &p.min_layer, &p.max_layer)?;
        let (model, notes) = PlaceModel::build(&snap, &ctx.env.job)?;
        let dbu = model.dbu_per_um;
        let grid = die_grid(d, p.tile_um, dbu)?;
        for n in notes.into_iter().chain(layer_notes) {
            ctx.env.emit(n);
        }
        let map = rudy(&model, &model.objs.at, &model.objs.orient, &grid)?;
        ctx.env.job.charge(model.net_count() as u64)?;
        drop(model);
        let ids: Vec<_> = layers.iter().map(|l| l.id).collect();
        let Blockers {
            shapes,
            pads,
            notes: shape_notes,
        } = blockers(d, &libs, &ids)?;
        for n in shape_notes {
            ctx.env.emit(n);
        }
        ctx.env
            .job
            .charge(shapes.iter().chain(&pads).map(|s| s.len() as u64).sum())?;
        let inputs: Vec<LayerInput<'_>> = layers
            .iter()
            .zip(shapes.iter().zip(&pads))
            .map(|(l, (s, p))| LayerInput {
                id: l.id,
                tracks: &l.tracks,
                shapes: s,
                pads: p,
            })
            .collect();
        let cap = CapacityMap::build(&grid, &inputs)?;
        ctx.env.job.charge((grid.len() * layers.len()) as u64)?;
        let demand = Demand {
            values: &map.demand,
            frac_bits: DEMAND_FRAC_BITS,
        };
        let s = overflow_stats(&cap, demand, dbu);
        if let Some(out) = &p.map_out {
            let names: Vec<String> = layers.iter().map(|l| l.name.clone()).collect();
            let text = map_text(&cap, &names, &map.demand)?;
            std::fs::write(out, text)
                .map_err(|e| Diagnostic::new(IO0002, format!("cannot write {out}: {e}")))?;
        }

        let mut metric = |name: &str, v: f64| ctx.env.events.metric(None, name, v);
        metric("place.congestion.overflow_um", s.overflow_um);
        #[allow(clippy::cast_precision_loss, reason = "a tile count")]
        metric("place.congestion.overflow_tiles", s.overflow_tiles as f64);
        metric("place.congestion.peak_overflow_um", s.peak_overflow_um);
        metric("place.congestion.peak_utilisation", s.peak_utilisation);
        for (t, name) in s.top.iter().zip(top_metrics("place.congestion")) {
            metric(&name, t.mean);
        }
        metric("place.congestion.capacity_um", s.capacity_um);
        metric("place.congestion.demand_um", s.demand_um);

        let frac = f64::from(1_u32 << TRACK_FRAC_BITS);
        let layers_out = layers
            .iter()
            .zip(cap.layers())
            .zip(shapes.iter().zip(&pads))
            .enumerate()
            .map(|(k, ((l, m), (sh, pd)))| {
                #[allow(clippy::cast_precision_loss, reason = "a length for reporting")]
                let capacity_um = cap.free_total(k) as f64 / frac / f64::from(dbu);
                LayerOut {
                    name: l.name.clone(),
                    direction: if m.horizontal {
                        "horizontal"
                    } else {
                        "vertical"
                    }
                    .to_owned(),
                    tracks_from: if l.from_pitch { "pitch" } else { "design" }.to_owned(),
                    tracks: m.track_count as u64,
                    shapes: (sh.len() + pd.len()) as u64,
                    capacity_um,
                    blocked_um: um(m.blocked_dbu, dbu),
                }
            })
            .collect();
        let (side, _) = grid.pitch().unwrap_or_default();
        Ok(PlaceCongested {
            tile_dbu: i64::from(side),
            columns: grid.nx() as u64,
            rows: grid.ny() as u64,
            layers: layers_out,
            demand_um: s.demand_um,
            capacity_um: s.capacity_um,
            overflow_um: s.overflow_um,
            overflow_tiles: s.overflow_tiles as u64,
            peak_overflow_um: s.peak_overflow_um,
            peak_overflow_tile: PeakTile::of(&grid, s.peak_overflow_tile, dbu),
            peak_utilisation: s.peak_utilisation,
            peak_utilisation_tile: PeakTile::of(&grid, s.peak_utilisation_tile, dbu),
            top: top_out(&s.top),
            blocked_with_demand: s.blocked_with_demand as u64,
        })
    }
}
