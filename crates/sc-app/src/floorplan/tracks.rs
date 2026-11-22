//! `floorplan.tracks`: set or replace the routing tracks of layers, and the track rule
//! parameter it shares with `floorplan.init`.
//!
//! The rules and the plan are in `sc_floorplan::tracks`; this command applies the change in
//! one transaction after the whole change exists, so a failed run opens none.

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Registry as _, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_db::TrackDir;
use sc_floorplan::tracks::{PlannedTracks, TrackRuleUm, replace};
use sc_kernel::Ctx;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::registry::Registry;

pub(crate) fn add(reg: &mut Registry) {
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
            })
            .collect()
    })
}

/// Adds the planned patterns to a transaction.
pub(crate) fn add_tracks(
    t: &mut sc_db::Txn<'_>,
    planned: &[PlannedTracks],
) -> Result<(), sc_db::DbError> {
    for p in planned {
        t.add_track(
            p.layer,
            p.dir,
            p.pattern.start,
            p.pattern.count,
            p.pattern.step,
        )?;
    }
    Ok(())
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
}

/// The output of `floorplan.tracks`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct TracksOut {
    /// The patterns removed from the layers the rules name.
    pub removed: u32,
    /// The patterns added, in table order.
    pub patterns: Vec<PatternOut>,
}

/// The patterns of a plan for the output.
pub(crate) fn patterns_out(libs: &sc_db::LibSet, planned: &[PlannedTracks]) -> Vec<PatternOut> {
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
            A name that is not a routing layer is `FLP0046`; an empty list, a negative offset, a pitch of 0 or less or a value that is not a whole number of DBU is `FLP0047`; a design without a die is `FLP0049`. A failed check changes nothing.",
        )
        .with_examples(const { &[Example::flow(
            "Replace the met2 tracks with a pitch of two LEF pitches",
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
path = "tracks"
command = "floorplan.tracks"
params = { tracks = [{ layer = "met2", x_offset_um = 0.23, x_pitch_um = 0.92, y_offset_um = 0.23, y_pitch_um = 0.92 }] }
"#,
        )]})
        .with_see_also(&["floorplan.init", "place.congestion"])
        .with_diagnostics(&["FLP0009", "FLP0045", "FLP0046", "FLP0047", "FLP0048", "FLP0049"])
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
            add_tracks(&mut t, &change.add)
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
        Ok(TracksOut {
            removed: u32::try_from(change.delete.len()).unwrap_or(u32::MAX),
            patterns: libs.map_or_else(Vec::new, |l| patterns_out(l, &change.add)),
        })
    }
}
