//! `floorplan.init`: die, rows, routing tracks and I/O pins from the cell area.
//!
//! The planning is in `sc-floorplan`; this command checks nothing itself. It applies the plan
//! in one transaction, after the whole plan exists, so a failed run opens none.

use craft_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use craft_api::diag::Diagnostic;
use craft_api::fact::Fact;
use craft_core::geom::{Orient, Rect};
use craft_db::PlaceStatus;
use craft_kernel::Ctx;
use sc_floorplan::{InitParams, IoPins, MacroMode, init};
use sc_pins::{PinBoundary, PinRecord, PinRequest};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub mod blockage;
pub mod finish_io;
pub mod halo;
mod intent;
pub mod macro_place;
pub mod pdn;
pub mod pins;
pub mod place_macros;
pub mod place_pads;
pub mod place_pins;
pub mod tap;
pub mod tracks;
pub mod write_pin_rules;

use tracks::TrackRuleParam;

pub(crate) fn add(reg: &mut dyn craft_api::command::Registry<craft_kernel::Ctx>) {
    reg.add(Box::new(InitCmd));
    pdn::add(reg);
    pins::add(reg);
    place_pins::add(reg);
    blockage::add(reg);
    halo::add(reg);
    macro_place::add(reg);
    place_macros::add(reg);
    place_pads::add(reg);
    finish_io::add(reg);
    write_pin_rules::add(reg);
    tap::add(reg);
    tracks::add(reg);
}

/// The parameters of `floorplan.init`. Utilisation, aspect ratio and margin have no default: no
/// published default exists, so the flow states them, or it gives `die_um` and `core_um`. The I/O pin rules take the defaults of
/// the reference pin placer, each reported as the note `PIN0001`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InitCmdParams {
    /// Cell area over core area, above 0 and at most 1. With `aspect_ratio` and
    /// `core_margin_um`, and without `die_um` and `core_um` (`FLP0069`).
    #[serde(default)]
    pub utilisation: Option<f64>,
    /// Core height over core width, above 0.
    #[serde(default)]
    pub aspect_ratio: Option<f64>,
    /// Space between core and die edge in microns, 0 or more. Rounded up to whole sites in x
    /// and whole rows in y.
    #[serde(default)]
    pub core_margin_um: Option<f64>,
    /// The die `[width, height]` in microns, from the origin (0, 0). Given with `core_um`.
    #[serde(default)]
    pub die_um: Option<[f64; 2]>,
    /// The core `[x0, y0, x1, y1]` in microns: inside the die, its corner and size on the site
    /// and row grid (nothing is rounded). Given with `die_um`.
    #[serde(default)]
    pub core_um: Option<[f64; 4]>,
    /// The row site. Required when the library set has more than one `CORE` site.
    #[serde(default)]
    pub site: Option<String>,
    /// The routing layers of the I/O pins on the left and right edges, each with a horizontal
    /// preferred direction; at least one.
    pub io_layers_horizontal: Vec<String>,
    /// The routing layers of the I/O pins on the bottom and top edges, each with a vertical
    /// preferred direction; at least one.
    pub io_layers_vertical: Vec<String>,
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
    /// What to do with the I/O pins: `even` places one pin per port without a fixed pin,
    /// spread evenly over the free slots in port order; `none` places none, for the pin steps.
    /// Not given: `even` (note `PIN0036`).
    #[serde(default)]
    pub pins: Option<PinsParam>,
    /// How to treat instances of block masters (macros). Not given: the design must have none.
    /// `movable`: their area counts towards the core and the placer moves them. `fixed`: the
    /// same, and they are placed and fixed along the bottom edge of the core.
    #[serde(default)]
    pub macros: Option<MacrosParam>,
    /// The routing track rules (see `floorplan.tracks`), in order; several rules may name one
    /// layer. Not given: every routing layer takes its LEF pitch and offset (note `FLP0045`).
    #[serde(default)]
    pub tracks: Option<Vec<TrackRuleParam>>,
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

/// The values of the `pins` parameter.
#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum PinsParam {
    /// One pin per port, spread evenly.
    Even,
    /// No pins.
    None,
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
    /// The number of sites of all rows.
    pub sites: u64,
    /// The area of the die in square microns.
    pub die_area_um2: f64,
    /// The area of the core in square microns.
    pub core_area_um2: f64,
    /// The number of I/O pins placed: one per top port without a fixed pin, or none with
    /// `pins = "none"`.
    pub io_pins: u32,
    /// The number of fixed I/O pins kept.
    pub fixed_pins: u32,
    /// The number of routing track patterns.
    pub track_patterns: u32,
    /// The layers of the I/O pins on the left and right edges.
    pub io_layers_horizontal: Vec<String>,
    /// The layers of the I/O pins on the bottom and top edges.
    pub io_layers_vertical: Vec<String>,
    /// The sum of the standard cell instance areas in square microns.
    pub cell_area_um2: f64,
    /// The number of pad instances, left outside the core.
    pub pads: u32,
    /// The number of block (macro) instances.
    pub macros: u32,
    /// The sum of the block instance areas in square microns.
    pub macro_area_um2: f64,
    /// The masters of the blocks that are abstract estimated views, sorted.
    pub estimated_macros: Vec<String>,
    /// Cell and block area over core area as built. The core is rounded up to whole sites and
    /// rows, so this is at most the requested utilisation.
    pub utilisation: f64,
    /// The standard cell area over the core area without the block area. Equal to
    /// `utilisation` without blocks.
    pub cell_utilisation: f64,
    /// The raw capacity of the routing layers with tracks: the tracks inside the core times
    /// the core length along them.
    pub raw_capacity: Vec<tracks::RawCapacity>,
}

struct InitCmd;

impl Command<Ctx> for InitCmd {
    type Params = InitCmdParams;
    type Output = Floorplan;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "floorplan.init",
            "Make the die, placement rows, routing tracks and I/O pins",
            CommandKind::Mutation,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_description(
            "Makes the die, the placement rows, the routing tracks and the I/O pins of a netlist.\n\n\
            The core area is the sum of the cell instance areas over `utilisation`, cut to `aspect_ratio` (height over width) and rounded up to whole sites and whole rows. The die adds `core_margin_um` on each side, rounded up to whole sites in x and whole rows in y. Rows alternate `N` and `FS` from the bottom. The note `FLP0159` and the metrics `floorplan.utilisation` and `floorplan.cell_utilisation` give the utilisation as built next to the utilisation of the standard cells over the core without the block area, and `FLP0160` the raw routing capacity of each layer (see `floorplan.tracks`).\n\n\
            With `pins = \"even\"` (or without `pins`, note `PIN0036`) there is one I/O pin per top port, on the die edge (or the core edge with `io_edge = \"core\"`). The left and right edges take the layers of `io_layers_horizontal`, each with a horizontal preferred direction, the bottom and top edges those of `io_layers_vertical`, each vertical. A pin slot is a track of one layer of the edge, at least `io_min_spacing_tracks` tracks from the next slot of that layer and `io_corner_keepout_um` from each corner; two layers may have a slot at one position; the pins take the slots evenly in port ID order, counter-clockwise from the lower-left corner (a proposed spread). Fixed I/O pins (placed by `floorplan.place_pin` or read from a DEF) stay: their ports get no new pin, and the slots of their layer closer than the spacing are not used; nor are the excluded intervals of the stored pin rules. The even spread does not follow the rules of single ports (groups, edge intervals, mirrored pairs, layer rules): with such rules in the design `pins = \"even\"` is `PIN0017`. With `pins = \"none\"` no pin is placed. Either way the pin geometry (the layer lists, the boundary, the spacing and the keep-out) is stored in the design for the pin steps. The site is the only `CORE` site of the library set, or `site`.\n\n\
            The routing tracks follow the rules of `tracks` as `floorplan.tracks` makes them, or, without `tracks`, the LEF pitch and offset of every routing layer in both directions (note `FLP0045`); the pin slots are on these tracks. On a layer with several masks every track gets a mask, as `floorplan.tracks` gives it (`FLP0174` to `FLP0177`).\n\n\
            Instead of the area values, `die_um = [width, height]` and `core_um = [x0, y0, x1, y1]` give the die (from the origin) and the core as they are: the core must lie inside the die and its corner and size must be whole sites in x and whole rows in y, nothing is rounded; the rows cover the core. Giving them together with `utilisation`, `aspect_ratio` or `core_margin_um`, one without the other, or neither way complete is an error; the core must hold the cell and block area. Instances of pad masters are accepted: they add nothing to the core area, stay outside the core (a pad that is placed and overlaps the core, or is not inside the die, is an error), and a placed pad is fixed where it is; the note `FLP0077` counts them. A pad must be placed before placement, which never moves it and refuses an unplaced one. `pins = \"none\"` places no pin, as for a chip whose I/O are pads.\n\n\
            Utilisation, aspect ratio, margin (or the die and core) and the layer lists have no default. The other pin rules default to those of the reference pin placer (die edge, two tracks, 15 tracks of keep-out at most 1 micron), each with the note `PIN0001`. A design that has a die, rows or I/O pins that are not fixed, an instance of a block (without `macros`), cover or ring master or of a module, or more rows than the cap is an error; instances of pad masters are accepted, as above. A failed check changes nothing.",
        )
        .with_examples(const { &[
            Example::script(
                "Plan a core at 50 percent utilisation",
                r"lib.load -corner tt -sclib out/help/hd.sclib -label load
io.read_verilog -files crates/sc-io/testdata/verilog/sky130_flat.v -label netlist
floorplan.init -utilisation 0.5 \
    -aspect_ratio 1.0 \
    -core_margin_um 2.0 \
    -site unithd \
    -io_layers_horizontal met3 \
    -io_layers_vertical met2 \
    -label floorplan
",
            ),
        ]})
        .with_see_also(&["place.global", "io.read_verilog", "floorplan.tracks", "floorplan.place_pin", "floorplan.pin_rules"])
        .with_diagnostics(&["FLP0001", "FLP0002", "FLP0004", "FLP0005", "FLP0006", "FLP0009", "FLP0010", "FLP0018", "FLP0045", "FLP0046", "FLP0047", "FLP0048", "FLP0069", "FLP0070", "FLP0071", "FLP0072", "FLP0073", "FLP0074", "FLP0075", "FLP0076", "FLP0077", "FLP0079", "FLP0159", "FLP0160", "FLP0174", "FLP0175", "FLP0176", "FLP0177", "PIN0001", "PIN0002", "PIN0004", "PIN0005", "PIN0006", "PIN0007", "PIN0009", "PIN0013", "PIN0017", "PIN0036"])
        .with_undoable(true)
        .with_plain_strings(&["site", "io_layers_horizontal", "io_layers_vertical", "tracks[].layer"])
        .with_facts(
            &[Fact::Library, Fact::Netlist],
            &[Fact::Floorplan],
            &[Fact::Placed, Fact::Legal, Fact::Parasitics, Fact::GlobalRouted],
        )
    }

    #[allow(
        clippy::too_many_lines,
        reason = "the parameters, one transaction, then the output"
    )]
    fn run(&self, ctx: &mut Ctx, p: InitCmdParams) -> Result<Floorplan, Diagnostic> {
        let snap = ctx.db.snapshot();
        let params = InitParams {
            utilisation: p.utilisation,
            aspect_ratio: p.aspect_ratio,
            core_margin_um: p.core_margin_um,
            die_um: p.die_um,
            core_um: p.core_um,
            site: p.site,
            pins: PinRequest {
                horizontal: p.io_layers_horizontal.clone(),
                vertical: p.io_layers_vertical.clone(),
                boundary: p.io_edge.map(|e| match e {
                    IoEdgeParam::Die => PinBoundary::Die,
                    IoEdgeParam::Core => PinBoundary::Core,
                }),
                min_spacing_tracks: p.io_min_spacing_tracks,
                corner_keepout_um: p.io_corner_keepout_um,
            },
            io_pins: match p.pins {
                Some(PinsParam::None) => IoPins::None,
                Some(PinsParam::Even) | None => IoPins::Even,
            },
            macros: p.macros.map(|m| match m {
                MacrosParam::Movable => MacroMode::Movable,
                MacrosParam::Fixed => MacroMode::Fixed,
            }),
            tracks: tracks::to_rules(p.tracks.as_deref()),
        };
        let plan = init(&snap, &params)?;
        let (rules, io, made, ring) = sc_pins::record_of(&snap.design)
            .map(|r| {
                (
                    r.rules.clone(),
                    r.io.clone(),
                    r.made.clone(),
                    r.ring.clone(),
                )
            })
            .unwrap_or_default();
        let mut t = ctx.db.begin();
        let applied = (|| {
            t.set_die(Some(plan.die))?;
            for r in &plan.rows {
                t.add_row(&r.name, &r.site, r.origin, r.orient, r.count, r.step);
            }
            sc_floorplan::tracks::add_tracks(&mut t, &plan.tracks)?;
            for io in &plan.io {
                let pin = t.add_io_pin(io.port)?;
                t.set_io_pin_shape(pin, Some(io.layer), io.shape)?;
                t.place_io_pin(pin, io.at, io.orient, PlaceStatus::Placed)?;
            }
            for m in &plan.macros {
                t.place(m.inst, m.at, Orient::N, PlaceStatus::Fixed)?;
            }
            for pad in &plan.fixed_pads {
                t.place(pad.inst, pad.at, pad.orient, PlaceStatus::Fixed)?;
            }
            t.set_extension(std::sync::Arc::new(PinRecord {
                geometry: Some(plan.geometry.clone()),
                rules: rules.clone(),
                io: io.clone(),
                made: made.clone(),
                ring: ring.clone(),
            }))?;
            Ok::<(), craft_db::DbError>(())
        })();
        if let Err(e) = applied {
            drop(t);
            return Err(Diagnostic::from(e));
        }
        let _ = t.commit("floorplan.init");
        if p.pins.is_none() {
            ctx.env.emit(Diagnostic::new(
                sc_pins::codes::PINS_DEFAULT,
                format!(
                    "pins is not given: {} I/O pins are spread evenly over the free slots in port order (pins = \"even\"); give pins = \"none\" to place them with the pin steps",
                    plan.io.len()
                ),
            ));
        }
        for note in plan.notes {
            ctx.env.emit(note);
        }

        let dbu = snap
            .design
            .libs
            .as_deref()
            .map_or(1, craft_db::LibSet::dbu_per_micron);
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
        #[allow(
            clippy::cast_precision_loss,
            reason = "an f64 keeps 53 bits: a relative error of 2^-53 in an area"
        )]
        let die_dbu2 = plan.die.area() as f64;
        let cell_utilisation = if core_dbu2 > macro_dbu2 {
            cell_dbu2 / (core_dbu2 - macro_dbu2)
        } else {
            0.0
        };
        let utilisation = (cell_dbu2 + macro_dbu2) / core_dbu2;
        let ev = &mut ctx.env.events;
        ev.metric(None, "floorplan.utilisation", utilisation);
        ev.metric(None, "floorplan.cell_utilisation", cell_utilisation);
        ctx.env.emit(Diagnostic::new(
            sc_floorplan::codes::CELL_UTILISATION,
            format!(
                "utilisation {utilisation:.4} with {} blocks of {:.1} um2, standard cell utilisation {cell_utilisation:.4} of the core without them",
                plan.macro_count,
                macro_dbu2 / per_um2,
            ),
        ));
        let after = ctx.db.snapshot();
        let raw_capacity = tracks::emit_raw_capacity(ctx, &after.design);
        Ok(Floorplan {
            cell_utilisation,
            raw_capacity,
            die: plan.die.into(),
            core: plan.core.into(),
            site: plan
                .rows
                .first()
                .map(|r| r.site.clone())
                .unwrap_or_default(),
            rows: u32::try_from(plan.rows.len()).unwrap_or(u32::MAX),
            sites_per_row: plan.rows.first().map_or(0, |r| r.count),
            sites: plan.rows.iter().map(|r| u64::from(r.count)).sum(),
            die_area_um2: die_dbu2 / per_um2,
            core_area_um2: core_dbu2 / per_um2,
            io_pins: u32::try_from(plan.io.len()).unwrap_or(u32::MAX),
            fixed_pins: plan.fixed_pins,
            track_patterns: u32::try_from(plan.tracks.len()).unwrap_or(u32::MAX),
            io_layers_horizontal: p.io_layers_horizontal,
            io_layers_vertical: p.io_layers_vertical,
            cell_area_um2: cell_dbu2 / per_um2,
            pads: plan.pad_count,
            macros: plan.macro_count,
            macro_area_um2: macro_dbu2 / per_um2,
            estimated_macros: plan.estimated_masters,
            utilisation,
        })
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod tap_record_tests;
