//! `floorplan.tracks`: set or replace the routing tracks of layers, and the track rule
//! parameter it shares with `floorplan.init`.
//!
//! The rules and the plan are in `sc_floorplan::tracks`; this command applies the change in
//! one transaction after the whole change exists, so a failed run opens none.

use craft_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use craft_api::diag::Diagnostic;
use craft_api::fact::Fact;
use craft_db::TrackDir;
use craft_kernel::Ctx;
use sc_floorplan::tracks::{PlannedTracks, TrackRuleUm, replace};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub(crate) fn add(reg: &mut dyn craft_api::command::Registry<craft_kernel::Ctx>) {
    reg.add(Box::new(TracksCmd));
}

/// A track rule: an offset and a pitch per axis on one routing layer, in microns.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TrackRuleParam {
    /// The routing layer.
    pub layer: String,
    /// The offset of the first vertical track from the die's left edge, 0 or more; 0 is one
    /// pitch.
    pub x_offset_um: f64,
    /// The distance between vertical tracks, above 0.
    pub x_pitch_um: f64,
    /// The offset of the first horizontal track from the die's bottom edge, 0 or more; 0 is
    /// one pitch.
    pub y_offset_um: f64,
    /// The distance between horizontal tracks, above 0.
    pub y_pitch_um: f64,
    /// The mask of the first vertical track (DEF `TRACKS MASK`), from 1, on a layer with
    /// several masks. Not given: chosen from the cell pins (note `FLP0176`).
    #[serde(default)]
    pub x_mask: Option<u32>,
    /// Every vertical track has `x_mask` (DEF `SAMEMASK`); by default they cycle through the
    /// masks of the layer.
    #[serde(default)]
    pub x_same_mask: bool,
    /// As `x_mask`, for the horizontal tracks.
    #[serde(default)]
    pub y_mask: Option<u32>,
    /// As `x_same_mask`, for the horizontal tracks.
    #[serde(default)]
    pub y_same_mask: bool,
}

/// The rules of the `tracks` parameter of a floorplan command.
pub(crate) fn to_rules(p: Option<&[TrackRuleParam]>) -> Option<Vec<TrackRuleUm>> {
    p.map(|v| {
        v.iter()
            .map(|r| TrackRuleUm {
                layer: r.layer.clone(),
                x_offset_um: r.x_offset_um,
                x_pitch_um: r.x_pitch_um,
                y_offset_um: r.y_offset_um,
                y_pitch_um: r.y_pitch_um,
                x_mask: r.x_mask,
                x_same_mask: r.x_same_mask,
                y_mask: r.y_mask,
                y_same_mask: r.y_same_mask,
            })
            .collect()
    })
}

/// The raw routing capacity of one layer.
#[derive(Debug, Serialize, JsonSchema)]
pub struct RawCapacity {
    /// The layer name.
    pub layer: String,
    /// `horizontal` or `vertical`: the direction of its tracks.
    pub direction: String,
    /// The tracks inside the core times the core length along them, in um: the core area over
    /// the track pitch.
    pub um: f64,
}

/// The raw capacity of every routing layer of the design that has tracks, lowest first, and the
/// note `FLP0160` with them and the metrics `floorplan.raw_capacity.<layer>_um` and
/// `floorplan.raw_capacity_um`. A design without rows, library or routing layer gives none; a
/// layer set that cannot be made (no tracks, no pitch) gives the note with the reason.
pub(crate) fn emit_raw_capacity(ctx: &mut Ctx, d: &craft_db::Design) -> Vec<RawCapacity> {
    let (Some(libs), Some(die)) = (d.libs.as_deref(), d.die) else {
        return Vec::new();
    };
    let Some(core) = sc_floorplan::pdn::build::core(d, libs) else {
        return Vec::new();
    };
    let names: Vec<&str> = libs
        .layers()
        .iter()
        .filter(|l| l.kind == craft_db::library::LayerKind::Routing)
        .map(|l| l.name.as_str())
        .collect();
    let (Some(first), Some(last)) = (names.first(), names.last()) else {
        return Vec::new();
    };
    let layers = match sc_grid::layers::routing_layers(d, libs, die, first, last) {
        Ok((layers, _)) => layers,
        Err(e) => {
            ctx.env.emit(Diagnostic::new(
                sc_floorplan::codes::RAW_CAPACITY,
                format!("raw routing capacity not counted: {}", e.message),
            ));
            return Vec::new();
        }
    };
    let per_um = f64::from(libs.dbu_per_micron());
    let mut out = Vec::with_capacity(layers.len());
    for l in &layers {
        let raw = match crate::place::wire_ratio::raw_dbu(core, &l.tracks) {
            Ok(v) => v,
            Err(e) => {
                ctx.env.emit(Diagnostic::new(
                    sc_floorplan::codes::RAW_CAPACITY,
                    format!(
                        "raw routing capacity of `{}` not counted: {}",
                        l.name, e.message
                    ),
                ));
                return Vec::new();
            }
        };
        #[allow(clippy::cast_precision_loss, reason = "a length for reporting")]
        out.push(RawCapacity {
            layer: l.name.clone(),
            direction: if l.tracks.horizontal {
                "horizontal"
            } else {
                "vertical"
            }
            .to_owned(),
            um: raw as f64 / per_um,
        });
    }
    let total: f64 = out.iter().map(|c| c.um).sum();
    for c in &out {
        ctx.env.events.metric(
            None,
            &format!("floorplan.raw_capacity.{}_um", c.layer),
            c.um,
        );
    }
    ctx.env
        .events
        .metric(None, "floorplan.raw_capacity_um", total);
    let parts: Vec<String> = out
        .iter()
        .map(|c| format!("{} ({}) {:.1} um", c.layer, &c.direction[..1], c.um))
        .collect();
    ctx.env.emit(Diagnostic::new(
        sc_floorplan::codes::RAW_CAPACITY,
        format!(
            "raw routing capacity {total:.1} um (tracks in the core times the core length): {}",
            parts.join(", ")
        ),
    ));
    out
}

/// The parameters of `floorplan.tracks`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TracksParams {
    /// The track rules, in order; several rules may name one layer. Not given: every routing
    /// layer takes its LEF pitch and offset (note `FLP0045`).
    #[serde(default)]
    pub tracks: Option<Vec<TrackRuleParam>>,
}

/// One track pattern.
#[derive(Debug, Serialize, JsonSchema)]
pub struct PatternOut {
    /// The layer.
    pub layer: String,
    /// `X` for vertical tracks (positions along x), `Y` for horizontal ones.
    pub dir: String,
    /// The position of the first track in DBU.
    pub start: i32,
    /// The number of tracks.
    pub count: u32,
    /// The distance between tracks in DBU.
    pub step: i32,
    /// The mask of the first track; not given for tracks without a mask.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mask: Option<u8>,
    /// Every track has `mask`; not given when the tracks cycle through the masks.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub same_mask: bool,
}

/// The output of `floorplan.tracks`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct TracksOut {
    /// The patterns removed from the layers the rules name.
    pub removed: u32,
    /// The patterns added, in table order.
    pub patterns: Vec<PatternOut>,
    /// The raw capacity of the routing layers with tracks after the change.
    pub raw_capacity: Vec<RawCapacity>,
}

/// The patterns of a plan for the output.
pub(crate) fn patterns_out(libs: &craft_db::LibSet, planned: &[PlannedTracks]) -> Vec<PatternOut> {
    planned
        .iter()
        .map(|p| PatternOut {
            layer: libs
                .layers()
                .get(p.layer.index())
                .map_or_else(String::new, |l| l.name.clone()),
            dir: match p.dir {
                TrackDir::X => "X",
                TrackDir::Y => "Y",
            }
            .to_owned(),
            start: p.pattern.start,
            count: p.pattern.count,
            step: p.pattern.step,
            mask: p.pattern.mask.map(|m| m.first.get()),
            same_mask: p.pattern.mask.is_some_and(|m| m.same),
        })
        .collect()
}

struct TracksCmd;

impl Command<Ctx> for TracksCmd {
    type Params = TracksParams;
    type Output = TracksOut;

    /// Keeps the power intent: it sets routing tracks only; no cell or net changes.
    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "floorplan.tracks",
            "Set or replace the routing tracks of layers",
            CommandKind::Mutation,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_keeps_power_intent()
        .with_description(
            "Makes the routing tracks of the layers that `tracks` names over the die, and removes the tracks those layers had. A rule gives a routing layer an offset and a pitch per axis in microns; several rules may name one layer and each adds its tracks. Without `tracks`, every routing layer takes its pitch and offset of the technology LEF (note `FLP0045`) and all tracks are replaced.\n\n\
            Per axis an offset of 0 is one pitch. The first track is the die's lower edge plus the offset, and there are (die side - offset) / pitch + 1 tracks; the first moves one pitch in when half the layer width reaches below the die, and the last is dropped when half the width reaches past it. An offset past the die side gives the layer no tracks (`FLP0048`). This is the rule of the reference floorplanner. A pattern equal to one already made for the layer and direction is made once.\n\n\
            On a layer with several masks every track gets a mask. A rule may give `x_mask` and `y_mask`, the mask of its first track, and `x_same_mask` and `y_same_mask`, which keep that mask on every track instead of cycling (DEF `TRACKS MASK maskNum [SAMEMASK]`). Without them the mask of the first track is chosen so that the tracks agree with the masks of the cell pins on them, in the rows of the design as they are (note `FLP0176`); when none agrees it is `FLP0175`, several patterns along one axis are `FLP0177`, and a mask the layer does not have is `FLP0174`.\n\n\
            A name that is not a routing layer is `FLP0046`; an empty list, a negative offset, a pitch of 0 or less or a value that is not a whole number of DBU is `FLP0047`; a design without a die is `FLP0049`. The note `FLP0160` and the metrics `floorplan.raw_capacity_um` and `floorplan.raw_capacity.<layer>_um` give the raw routing capacity of each routing layer with tracks: the tracks inside the core times the core length along them, the core area over the track pitch. It is the capacity before blockers and the reserve of the global router. A failed check changes nothing.",
        )
        .with_examples(const { &[Example::script(
            "Replace the met2 tracks with a pitch of two LEF pitches",
            r"lib.load -corner tt -sclib out/help/hd.sclib -label load
io.read_verilog -files crates/sc-io/testdata/verilog/sky130_flat.v -label netlist
floorplan.init -utilisation 0.5 \
    -aspect_ratio 1.0 \
    -core_margin_um 2.0 \
    -site unithd \
    -io_layers_horizontal met3 \
    -io_layers_vertical met2 \
    -label floorplan
floorplan.tracks -tracks {{layer met2 x_offset_um 0.23 x_pitch_um 0.92 y_offset_um 0.23 y_pitch_um 0.92}} \
    -label tracks
",
        )]})
        .with_see_also(&["floorplan.init", "place.congestion"])
        .with_diagnostics(&["FLP0009", "FLP0045", "FLP0046", "FLP0047", "FLP0048", "FLP0049", "FLP0160", "FLP0174", "FLP0175", "FLP0176", "FLP0177"])
        .with_undoable(true)
        .with_plain_strings(&["tracks[].layer"])
        .with_facts(&[Fact::Library, Fact::Floorplan], &[], &[Fact::GlobalRouted])
    }

    fn run(&self, ctx: &mut Ctx, p: TracksParams) -> Result<TracksOut, Diagnostic> {
        let snap = ctx.db.snapshot();
        let rules = to_rules(p.tracks.as_deref());
        let change = replace(&snap.design, rules.as_deref())?;
        let mut t = ctx.db.begin();
        let applied = (|| {
            for &id in &change.delete {
                t.delete_track(id)?;
            }
            sc_floorplan::tracks::add_tracks(&mut t, &change.add)
        })();
        if let Err(e) = applied {
            drop(t);
            return Err(Diagnostic::from(e));
        }
        let _ = t.commit("floorplan.tracks");
        for n in change.notes {
            ctx.env.emit(n);
        }
        let libs = snap.design.libs.as_deref();
        let after = ctx.db.snapshot();
        let raw_capacity = emit_raw_capacity(ctx, &after.design);
        Ok(TracksOut {
            raw_capacity,
            removed: u32::try_from(change.delete.len()).unwrap_or(u32::MAX),
            patterns: libs.map_or_else(Vec::new, |l| patterns_out(l, &change.add)),
        })
    }
}
