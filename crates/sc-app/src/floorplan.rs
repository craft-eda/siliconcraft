//! `floorplan.init`: die, rows and I/O pins from the cell area.
//!
//! The planning is in `sc-floorplan`; this command checks nothing itself. It applies the plan
//! in one transaction, after the whole plan exists, so a failed run opens none.

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Registry as _, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_core::geom::{Orient, Rect};
use sc_db::PlaceStatus;
use sc_floorplan::{InitParams, MacroMode, init};
use sc_kernel::Ctx;
use sc_pins::{PinBoundary, PinRequest};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::registry::Registry;

pub mod pdn;
pub mod tap;

pub(crate) fn add(reg: &mut Registry) {
    reg.add(Box::new(InitCmd));
    pdn::add(reg);
    tap::add(reg);
}

/// The parameters of `floorplan.init`. Utilisation, aspect ratio and margin have no default: no
/// published default exists, so the flow states them. The I/O pin rules take the defaults of
/// the reference pin placer, each reported as the note `PIN0001`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InitCmdParams {
    /// Cell area over core area, above 0 and at most 1.
    pub utilisation: f64,
    /// Core height over core width, above 0.
    pub aspect_ratio: f64,
    /// Space between core and die edge in microns, 0 or more. Rounded up to whole sites in x
    /// and whole rows in y.
    pub core_margin_um: f64,
    /// The row site. Required when the library set has more than one `CORE` site.
    #[serde(default)]
    pub site: Option<String>,
    /// A routing layer of the I/O pins. A layer with vertical tracks serves the bottom and top
    /// edges, a horizontal one the left and right edges; the other edges take the next routing
    /// layer above it, which must have the other direction.
    pub io_layer: String,
    /// The boundary of the I/O pins: `die` or `core`. Not given: `die` (note `PIN0001`).
    #[serde(default)]
    pub io_edge: Option<IoEdgeParam>,
    /// The minimum spacing between I/O pins in tracks of the edge layer, above 0. Not given: 2
    /// (note `PIN0001`).
    #[serde(default)]
    pub io_min_spacing_tracks: Option<u32>,
    /// The distance from each corner in microns that holds no I/O pin, 0 or more. Not given:
    /// 15 tracks of the edge layer, at most 1 micron (note `PIN0001`).
    #[serde(default)]
    pub io_corner_keepout_um: Option<f64>,
    /// How to treat instances of block masters (macros). Not given: the design must have none.
    /// `movable`: their area counts towards the core and the placer moves them. `fixed`: the
    /// same, and they are placed and fixed along the bottom edge of the core.
    #[serde(default)]
    pub macros: Option<MacrosParam>,
}

/// The values of the `io_edge` parameter.
#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum IoEdgeParam {
    /// The die edge.
    Die,
    /// The core edge.
    Core,
}

/// The values of the `macros` parameter.
#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum MacrosParam {
    /// The placer moves the macros.
    Movable,
    /// The macros are placed and fixed by this command.
    Fixed,
}

/// A rectangle in DBU.
#[derive(Debug, Serialize, JsonSchema)]
pub struct BoxDbu {
    /// Left edge.
    pub x0: i32,
    /// Bottom edge.
    pub y0: i32,
    /// Right edge.
    pub x1: i32,
    /// Top edge.
    pub y1: i32,
}

impl From<Rect> for BoxDbu {
    fn from(r: Rect) -> Self {
        BoxDbu {
            x0: r.lo.x,
            y0: r.lo.y,
            x1: r.hi.x,
            y1: r.hi.y,
        }
    }
}

/// The output of `floorplan.init`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct Floorplan {
    /// The die in DBU.
    pub die: BoxDbu,
    /// The core in DBU: the area the rows cover.
    pub core: BoxDbu,
    /// The site of the rows.
    pub site: String,
    /// The number of rows.
    pub rows: u32,
    /// The number of sites in each row.
    pub sites_per_row: u32,
    /// The number of I/O pins, one per top port.
    pub io_pins: u32,
    /// The `io_layer` parameter.
    pub io_layer: String,
    /// The layer of the I/O pins on the bottom and top edges.
    pub io_layer_bottom_top: String,
    /// The layer of the I/O pins on the left and right edges.
    pub io_layer_left_right: String,
    /// The sum of the standard cell instance areas in square microns.
    pub cell_area_um2: f64,
    /// The number of block (macro) instances.
    pub macros: u32,
    /// The sum of the block instance areas in square microns.
    pub macro_area_um2: f64,
    /// The masters of the blocks that are abstract estimated views, sorted.
    pub estimated_macros: Vec<String>,
    /// Cell and block area over core area as built. The core is rounded up to whole sites and
    /// rows, so this is at most the requested utilisation.
    pub utilisation: f64,
}

struct InitCmd;

impl Command<Ctx> for InitCmd {
    type Params = InitCmdParams;
    type Output = Floorplan;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "floorplan.init",
            "Make the die, placement rows and I/O pins",
            CommandKind::Mutation,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_description(
            "Makes the die, the placement rows and the I/O pins of a netlist.\n\n\
            The core area is the sum of the cell instance areas over `utilisation`, cut to `aspect_ratio` (height over width) and rounded up to whole sites and whole rows. The die adds `core_margin_um` on each side, rounded up to whole sites in x and whole rows in y. Rows alternate `N` and `FS` from the bottom.\n\n\
            There is one I/O pin per top port, on the die edge (or the core edge with `io_edge = \"core\"`). The bottom and top edges take a layer with vertical tracks, the left and right edges one with horizontal tracks: `io_layer` and the next routing layer above it. A pin slot is a track of the edge layer, at least `io_min_spacing_tracks` tracks from the next and `io_corner_keepout_um` from each corner; the pins take the slots evenly in port ID order, counter-clockwise from the lower-left corner (a proposed spread). The site is the only `CORE` site of the library set, or `site`.\n\n\
            Utilisation, aspect ratio and margin have no default. The pin rules default to those of the reference pin placer (die edge, two tracks, 15 tracks of keep-out at most 1 micron), each with the note `PIN0001`. A design that has a die, rows or I/O pins, an instance of a block, pad, cover or ring master or of a module, or more rows than the cap is an error. A failed check changes nothing.",
        )
        .with_examples(const { &[
            Example::flow(
                "Plan a core at 50 percent utilisation",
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
params = { utilisation = 0.5, aspect_ratio = 1.0, core_margin_um = 2.0, site = "unithd", io_layer = "met2" }
"#,
            ),
        ]})
        .with_see_also(&["place.global", "io.read_verilog"])
        .with_diagnostics(&["FLP0001", "FLP0002", "FLP0003", "FLP0004", "FLP0005", "FLP0006", "FLP0009", "FLP0010", "FLP0011", "FLP0018", "PIN0001", "PIN0002", "PIN0003", "PIN0004", "PIN0005"])
        .with_undoable(true)
        .with_plain_strings(&["site", "io_layer"])
        .with_facts(
            &[Fact::Library, Fact::Netlist],
            &[Fact::Floorplan],
            &[Fact::Placed, Fact::Legal, Fact::Parasitics],
        )
    }

    fn run(&self, ctx: &mut Ctx, p: InitCmdParams) -> Result<Floorplan, Diagnostic> {
        let snap = ctx.db.snapshot();
        let params = InitParams {
            utilisation: p.utilisation,
            aspect_ratio: p.aspect_ratio,
            core_margin_um: p.core_margin_um,
            site: p.site,
            io_layer: p.io_layer.clone(),
            pins: PinRequest {
                boundary: p.io_edge.map(|e| match e {
                    IoEdgeParam::Die => PinBoundary::Die,
                    IoEdgeParam::Core => PinBoundary::Core,
                }),
                min_spacing_tracks: p.io_min_spacing_tracks,
                corner_keepout_um: p.io_corner_keepout_um,
            },
            macros: p.macros.map(|m| match m {
                MacrosParam::Movable => MacroMode::Movable,
                MacrosParam::Fixed => MacroMode::Fixed,
            }),
        };
        let plan = init(&snap, &params)?;
        let mut t = ctx.db.begin();
        let applied = (|| {
            t.set_die(Some(plan.die))?;
            for r in &plan.rows {
                t.add_row(&r.name, &r.site, r.origin, r.orient, r.count, r.step);
            }
            for io in &plan.io {
                let pin = t.add_io_pin(io.port)?;
                t.set_io_pin_shape(pin, Some(io.layer), io.shape)?;
                t.place_io_pin(pin, io.at, io.orient, PlaceStatus::Placed)?;
            }
            for m in &plan.macros {
                t.place(m.inst, m.at, Orient::N, PlaceStatus::Fixed)?;
            }
            Ok::<(), sc_db::DbError>(())
        })();
        if let Err(e) = applied {
            drop(t);
            return Err(Diagnostic::from(e));
        }
        let _ = t.commit("floorplan.init");
        for note in plan.notes {
            ctx.env.emit(note);
        }

        let dbu = snap
            .design
            .libs
            .as_deref()
            .map_or(1, sc_db::LibSet::dbu_per_micron);
        let layer_name = |id: sc_core::id::LayerId| {
            snap.design
                .libs
                .as_deref()
                .and_then(|l| l.layers().get(id.raw() as usize))
                .map(|l| l.name.clone())
                .unwrap_or_default()
        };
        let per_um2 = f64::from(dbu) * f64::from(dbu);
        #[allow(
            clippy::cast_precision_loss,
            reason = "an f64 keeps 53 bits: a relative error of 2^-53 in a ratio"
        )]
        let cell_dbu2 = plan.cell_area_dbu2 as f64;
        #[allow(
            clippy::cast_precision_loss,
            reason = "an f64 keeps 53 bits: a relative error of 2^-53 in a ratio"
        )]
        let core_dbu2 = plan.core.area() as f64;
        #[allow(
            clippy::cast_precision_loss,
            reason = "an f64 keeps 53 bits: a relative error of 2^-53 in a ratio"
        )]
        let macro_dbu2 = plan.macro_area_dbu2 as f64;
        Ok(Floorplan {
            die: plan.die.into(),
            core: plan.core.into(),
            site: plan
                .rows
                .first()
                .map(|r| r.site.clone())
                .unwrap_or_default(),
            rows: u32::try_from(plan.rows.len()).unwrap_or(u32::MAX),
            sites_per_row: plan.rows.first().map_or(0, |r| r.count),
            io_pins: u32::try_from(plan.io.len()).unwrap_or(u32::MAX),
            io_layer: p.io_layer,
            io_layer_bottom_top: layer_name(plan.io_layer_bottom_top),
            io_layer_left_right: layer_name(plan.io_layer_left_right),
            cell_area_um2: cell_dbu2 / per_um2,
            macros: plan.macro_count,
            macro_area_um2: macro_dbu2 / per_um2,
            estimated_macros: plan.estimated_masters,
            utilisation: (cell_dbu2 + macro_dbu2) / core_dbu2,
        })
    }
}

#[cfg(test)]
mod tests;
