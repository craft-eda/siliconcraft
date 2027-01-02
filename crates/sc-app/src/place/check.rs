//! `place.check`: the wirelength and the legality of the committed placement.

use craft_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use craft_api::diag::Diagnostic;
use craft_api::fact::Fact;
use craft_core::units::DbuPerMicron;
use craft_kernel::Ctx;
use sc_place::check::OVERLAP_PAIR_CAP;
use sc_place::codes::{
    BAD_DBU, KINDS, NO_TAP_DISTANCE, NO_WIRE_RATIO, NOT_LEGAL_YET, OVERLAP, OVERLAP_TRUNCATED,
    ROW_DOUBLE, ROW_GAP, TAP_DISTANCE, TAP_FAR, WIRE_RATIO, WIRE_SUMMARY,
};
use sc_place::{PlaceModel, Violation, check, hpwl_split};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::rowfill::{Layout, check_cover, check_taps, has_taps};
use super::wire_ratio::{Capacities, ratio, show};
use crate::route::estimate::usable_capacity;

pub(super) fn add(reg: &mut dyn craft_api::command::Registry<craft_kernel::Ctx>) {
    reg.add(Box::new(PlaceCheckCmd));
}

/// What `place.check` requires of the placement.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Require {
    /// The placement must be legal: each kind of violation is an error.
    Legal,
    /// The placement may be illegal (an intermediate one): one note with the counts, and the
    /// step succeeds.
    Report,
}

/// The parameters of `place.check`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PlaceCheckParams {
    /// Whether violations fail the step (`legal`) or are only reported (`report`). There is no
    /// default.
    pub require: Require,
    /// When true, every row site must be covered by exactly one placed instance, as after
    /// `place.fillers`: an uncovered site is `PLC0108`, a site covered twice `PLC0109`. Not
    /// given: false.
    #[serde(default)]
    pub require_filled: Option<bool>,
    /// The tap distance in microns, for tap cells that did not come from `floorplan.tapcells`
    /// (a read DEF): every standard cell must have a well tap cell (class CORE WELLTAP, or the tap master recorded by `floorplan.tapcells`) in its
    /// row or an adjacent row at most this far away horizontally between the cell centres, else
    /// `PLC0110`. Not given: the distance `floorplan.tapcells` recorded; with none recorded,
    /// no tap check, and the note `PLC0112` when the design has tap cells.
    #[serde(default)]
    pub tap_distance_um: Option<f64>,
    /// The side of a square grid cell in microns, for the usable routing capacity of the wire
    /// ratio. With `min_layer` and `max_layer`; without all three, `place.check` gives no wire
    /// ratio and says so (`PLC0115`).
    #[serde(default)]
    pub tile_um: Option<f64>,
    /// The lowest routing layer that carries wires, by its library name.
    #[serde(default)]
    pub min_layer: Option<String>,
    /// The highest routing layer that carries wires, by its library name.
    #[serde(default)]
    pub max_layer: Option<String>,
}

/// The wire against the usable routing capacity.
#[derive(Debug, Serialize, JsonSchema)]
pub struct WireRatioOut {
    /// The usable capacity in um: the free track length of the global router's capacity model.
    pub usable_um: f64,
    /// The raw capacity in um: the track length inside the core before blockers and reserve.
    pub raw_um: f64,
    /// The HPWL over the usable capacity; `null` without capacity.
    pub wire_ratio: Option<f64>,
    /// The horizontal HPWL (widths of the net boxes) over the usable capacity of the
    /// horizontal layers.
    pub wire_ratio_h: Option<f64>,
    /// The vertical HPWL (heights of the net boxes) over the usable capacity of the vertical
    /// layers.
    pub wire_ratio_v: Option<f64>,
    /// The usable capacity of the horizontal layers in um.
    pub usable_h_um: f64,
    /// The usable capacity of the vertical layers in um.
    pub usable_v_um: f64,
}

/// One kind of violation, folded.
#[derive(Debug, Serialize, JsonSchema)]
pub struct ViolationOut {
    /// The code, `PLC0101` to `PLC0105` or `PLC0116`.
    pub code: String,
    /// How many were found. A lower bound when `truncated`.
    pub count: u64,
    /// True when the search stopped at its pair cap.
    pub truncated: bool,
    /// The first ten, naming the instances.
    pub first: Vec<String>,
}

/// The output of `place.check`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct PlaceChecked {
    /// The half-perimeter wirelength in database units. A pin on a half unit gives a half unit.
    pub hpwl_dbu: f64,
    /// The half-perimeter wirelength in microns.
    pub hpwl_um: f64,
    /// The half-perimeter wirelength in metres.
    pub hpwl_m: f64,
    /// The half-perimeter wirelength per core area in metres per square millimetre.
    pub hpwl_m_per_mm2: f64,
    /// The mean half-perimeter wirelength of the nets with two pins or more, in microns; 0
    /// without such a net.
    pub hpwl_mean_net_um: f64,
    /// The area of every instance, taps and macros included, over the core area.
    pub utilisation_with_taps: f64,
    /// The wire ratio; `null` unless the step gives `tile_um`, `min_layer` and `max_layer`.
    pub wire: Option<WireRatioOut>,
    /// The number of objects checked: instances and ports with a placed I/O pin.
    pub objects: u64,
    /// The number of nets, dead rows included.
    pub nets: u64,
    /// The violations, by code; empty when the placement is legal.
    pub violations: Vec<ViolationOut>,
    /// The row sites that no instance covers; 0 without `require_filled`.
    pub row_gaps: u64,
    /// The row sites that more than one instance covers; 0 without `require_filled`.
    pub row_double: u64,
    /// The standard cells too far from a well tap cell; 0 without `tap_distance_um`.
    pub tap_far: u64,
}

fn out(v: &Violation) -> ViolationOut {
    ViolationOut {
        code: v.code.as_str().to_owned(),
        count: v.count,
        truncated: v.truncated,
        first: v.first.clone(),
    }
}

/// A count or length for a metric. Metrics are `f64`; the values are far below 2^53.
#[allow(clippy::cast_precision_loss, reason = "a value for reporting")]
fn as_f64(n: u64) -> f64 {
    n as f64
}

/// What the row checks found, and which of them ran.
#[derive(Default)]
struct RowChecks {
    gaps: u64,
    double: u64,
    far: u64,
    filled: bool,
    tapped: bool,
}

/// The row checks of `place.check`: the sites covered once (`require_filled`) and the tap
/// distance. Returns the uncovered sites, the sites covered twice and the cells far from a tap.
fn row_checks(
    ctx: &mut Ctx,
    snap: &craft_db::Snapshot,
    p: &PlaceCheckParams,
) -> Result<RowChecks, Diagnostic> {
    let mut out = RowChecks::default();
    let recorded = snap
        .design
        .ext::<sc_floorplan::TapRecord>(&sc_floorplan::TAP)
        .map(sc_floorplan::TapRecord::distance);
    if p.tap_distance_um.is_none() && recorded.is_none() && has_taps(snap) {
        ctx.env.emit(Diagnostic::new(
                NO_TAP_DISTANCE,
                "no tap distance is recorded and `tap_distance_um` is not given: the tap distance is not checked",
            ));
    }
    if p.require_filled == Some(true) || p.tap_distance_um.is_some() || recorded.is_some() {
        let lay = Layout::read(snap)?;
        if p.require_filled == Some(true) {
            let c = check_cover(&lay);
            out.gaps = c.gap_sites;
            out.double = c.double_sites;
            out.filled = true;
            for (code, n, first, what) in [
                (
                    ROW_GAP,
                    c.gap_sites,
                    &c.first_gaps,
                    "row sites are covered by no cell",
                ),
                (
                    ROW_DOUBLE,
                    c.double_sites,
                    &c.first_doubles,
                    "row sites are covered more than once",
                ),
            ] {
                if n > 0 {
                    ctx.env.emit(Diagnostic::new(
                        code,
                        format!("{n} {what}; first: {}", first.join("; ")),
                    ));
                }
            }
        }
        if p.tap_distance_um.is_some() || recorded.is_some() {
            let scale = DbuPerMicron::new(lay.libs().dbu_per_micron())
                .map_err(|e| Diagnostic::new(BAD_DBU, format!("the library set: {e}")))?;
            let dist = match p.tap_distance_um {
                Some(um) if um.is_finite() && um > 0.0 => scale.to_dbu(um).ok(),
                Some(_) => None,
                None => recorded,
            }
            .ok_or_else(|| {
                Diagnostic::new(TAP_DISTANCE, "`tap_distance_um` is not a positive length")
            })?;
            let um = f64::from(dist) / f64::from(lay.libs().dbu_per_micron());
            let r = check_taps(&lay, dist);
            out.far = r.far;
            out.tapped = true;
            if r.far > 0 && p.require == Require::Legal {
                ctx.env.emit(Diagnostic::new(
                    TAP_FAR,
                    format!(
                        "{} standard cells have no well tap cell within {um} um; first: {}",
                        r.far,
                        r.first.join(", ")
                    ),
                ));
            }
        }
    }
    Ok(out)
}

/// The size of the wire and the fill of the core.
struct WireShape {
    hpwl_m: f64,
    m_per_mm2: f64,
    mean_net_um: f64,
    utilisation: f64,
}

/// The nets per task of the shape counts. A data partition, not derived from the thread count.
const SHAPE_GRAIN: usize = 4096;

/// The shape of the wire of `model` with the HPWL `hpwl_um`: per area and per net, and the
/// utilisation of the core with every instance. The counts are integer sums per chunk.
fn wire_shape(model: &PlaceModel, hpwl_um: f64) -> WireShape {
    let per_um = f64::from(model.dbu_per_um);
    let nets = model.net_count();
    let mut counts = vec![0_u64; nets.div_ceil(SHAPE_GRAIN)];
    craft_kernel::for_chunks_mut(&mut counts, 1, |c, out| {
        let (lo, hi) = (c * SHAPE_GRAIN, ((c + 1) * SHAPE_GRAIN).min(nets));
        out[0] = (lo..hi).filter(|&n| model.nets.row(n).len() >= 2).count() as u64;
    });
    let two_pin: u64 = counts.iter().sum();
    let objs = model.objs.len();
    let mut areas = vec![0_i128; objs.div_ceil(SHAPE_GRAIN)];
    craft_kernel::for_chunks_mut(&mut areas, 1, |c, out| {
        let (lo, hi) = (c * SHAPE_GRAIN, ((c + 1) * SHAPE_GRAIN).min(objs));
        out[0] = (lo..hi)
            .map(|i| i128::from(model.objs.w[i]) * i128::from(model.objs.h[i]))
            .sum();
    });
    let area: i128 = areas.iter().sum();
    #[allow(clippy::cast_precision_loss, reason = "a ratio for reporting")]
    let (area, core) = (
        area as f64 / (per_um * per_um),
        model.region.area() as f64 / (per_um * per_um),
    );
    WireShape {
        hpwl_m: hpwl_um * 1e-6,
        m_per_mm2: if core > 0.0 { hpwl_um / core } else { 0.0 },
        mean_net_um: if two_pin > 0 {
            hpwl_um / as_f64(two_pin)
        } else {
            0.0
        },
        utilisation: if core > 0.0 { area / core } else { 0.0 },
    }
}

/// The wire ratio of the placement, `None` (with the note `PLC0115`) without the layer range.
fn wire_ratio(
    ctx: &mut Ctx,
    snap: &craft_db::Snapshot,
    model: &PlaceModel,
    p: &PlaceCheckParams,
    (x_dbu, y_dbu): (f64, f64),
) -> Result<Option<WireRatioOut>, Diagnostic> {
    let (Some(tile), Some(lo), Some(hi)) =
        (p.tile_um, p.min_layer.as_deref(), p.max_layer.as_deref())
    else {
        ctx.env.emit(Diagnostic::new(
            NO_WIRE_RATIO,
            "`tile_um`, `min_layer` and `max_layer` are not all given: no wire ratio",
        ));
        return Ok(None);
    };
    let capacity = usable_capacity(&mut ctx.env, snap, model, (tile, lo, hi), false)?;
    let caps = Capacities::of(&capacity, model.region, model.dbu_per_um)?;
    let per_um = f64::from(model.dbu_per_um);
    let (x_um, y_um) = (x_dbu / per_um, y_dbu / per_um);
    let (usable, usable_h, usable_v) = (
        caps.usable_sum_um(None),
        caps.usable_sum_um(Some(true)),
        caps.usable_sum_um(Some(false)),
    );
    let out = WireRatioOut {
        usable_um: usable,
        raw_um: caps.raw_sum_um(None),
        wire_ratio: ratio(x_um + y_um, usable),
        wire_ratio_h: ratio(x_um, usable_h),
        wire_ratio_v: ratio(y_um, usable_v),
        usable_h_um: usable_h,
        usable_v_um: usable_v,
    };
    for (name, v) in [
        ("place.wire_ratio", out.wire_ratio),
        ("place.wire_ratio.h", out.wire_ratio_h),
        ("place.wire_ratio.v", out.wire_ratio_v),
    ] {
        if let Some(v) = v {
            ctx.env.events.metric(None, name, v);
        }
    }
    ctx.env
        .events
        .metric(None, "place.capacity.usable_um", usable);
    ctx.env
        .events
        .metric(None, "place.capacity.raw_um", out.raw_um);
    ctx.env.emit(Diagnostic::new(
        WIRE_RATIO,
        format!(
            "wire ratio {} (horizontal {}, vertical {}): HPWL {:.0} um over usable capacity {usable:.0} um (horizontal {usable_h:.0}, vertical {usable_v:.0}), raw {:.0} um",
            show(out.wire_ratio),
            show(out.wire_ratio_h),
            show(out.wire_ratio_v),
            x_um + y_um,
            out.raw_um,
        ),
    ));
    Ok(Some(out))
}

fn metric_row(name: &str, n: u64, ctx: &mut Ctx) {
    ctx.env.events.metric(None, name, as_f64(n));
}

struct PlaceCheckCmd;

impl Command<Ctx> for PlaceCheckCmd {
    type Params = PlaceCheckParams;
    type Output = PlaceChecked;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "place.check",
            "Measure the wirelength and check legality",
            CommandKind::Query,
            Stability::Experimental,
            &["route.estimate"],
            &[],
        )
        .with_plain_strings(&["min_layer", "max_layer"])
        .with_description(
            "Measures the half-perimeter wirelength of the committed placement and checks its legality.\n\n\
            `require` is `legal` or `report`. With `legal`, each kind of violation is one error with its count and the first names, so an illegal placement fails the step: a fixed object that moved (`PLC0101`), a movable object outside the rows (`PLC0102`), not on a row or a site (`PLC0103`), an overlap (`PLC0104`), a wrong orientation (`PLC0105`) and a cell of an even number of rows on a row of the other supply rail (`PLC0116`). With `report`, an illegal placement raises one note `PLC0107` with the count of each kind, and the step succeeds.\n\n\
            An overlap count cut short at the pair cap is a note (`PLC0106`) in both modes. The metrics are `place.hpwl.dbu`, `place.hpwl.um`, `place.violations.<kind>` for `fixed_moved`, `outside_rows`, `off_grid`, `overlap`, `orientation` and `rail`, and `place.violations.truncated`.\n\n\
            With `require_filled`, every row site must be covered by exactly one placed instance: an uncovered site is `PLC0108` and a site covered twice `PLC0109`, each with the count and the first locations. Every standard cell must have a well tap cell in its row or an adjacent row at most the tap distance away horizontally between the cell centres, else `PLC0110`. The distance is the one `floorplan.tapcells` recorded in the design; `tap_distance_um` replaces it (for taps that came from a read DEF), and a distance that is not positive is `PLC0111`. With neither, no tap check is made, and the note `PLC0112` says so when the design has tap cells. The row check is an error in both modes; the tap check follows `require`: with `report` its count joins the note `PLC0107` and the step succeeds. Both add the metrics `place.row_gaps` and `place.row_double` (with `require_filled`) and `place.tap_far` (with a tap distance).\n\n\
            The wire of the placement is also summarised: the note `PLC0113` and the metrics `place.hpwl.m`, `place.hpwl.m_per_mm2` (metres of wire per square millimetre of core), `place.hpwl.mean_net_um` (the mean over the nets with two pins or more) and `place.utilisation_with_taps` (the area of every instance over the core area). With `tile_um`, `min_layer` and `max_layer`, the wire ratio is the HPWL over the usable routing capacity, the free track length of the capacity that `route.global` works on (blockers taken out, the knobs `route.estimate.coarsen` and `route.estimate.reserve_*` applied): `place.wire_ratio` for all wire, `place.wire_ratio.h` for the widths of the net boxes over the horizontal layers and `place.wire_ratio.v` for the heights over the vertical layers, with `place.capacity.usable_um` and `place.capacity.raw_um` (the track length inside the core before blockers and reserve), in the note `PLC0114`. Without the three params the note `PLC0115` says there is no wire ratio.\n\n\
            It changes no design state. A design the placement model cannot read, for example one without rows, is an error.",
        )
        .with_examples(const { &[
            Example::script(
                "Report the state of a global placement",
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
place.check -require report -label check
",
            ),
            Example::script(
                "Require a legal placement",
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
place.check -require legal -label check
",
            ),
        ]})
        .with_see_also(&["place.legalize", "place.detailed", "io.read_placed_def"])
        .with_diagnostics(&["PLC0101", "PLC0102", "PLC0103", "PLC0104", "PLC0105", "PLC0106", "PLC0107", "PLC0108", "PLC0109", "PLC0110", "PLC0111", "PLC0112", "PLC0113", "PLC0114", "PLC0115", "PLC0116", "PLC0016", "PLC0018", "PLC0001"])
        .with_summary(&["place.hpwl.dbu", "place.violations.truncated"])
        .with_facts(&[Fact::Library, Fact::Netlist, Fact::Floorplan], &[], &[])
    }

    #[allow(
        clippy::too_many_lines,
        reason = "the measures, the notes and the checks of one command in order"
    )]
    fn run(&self, ctx: &mut Ctx, p: PlaceCheckParams) -> Result<PlaceChecked, Diagnostic> {
        let snap = ctx.db.snapshot();
        let (model, notes) = PlaceModel::build(&snap, &ctx.env.job)?;
        for n in notes {
            ctx.env.emit(n);
        }
        let (pos, orient) = (&model.objs.at, &model.objs.orient);
        let split = hpwl_split(&model, pos, orient);
        let wire = split.total();
        ctx.env.job.charge(model.net_count() as u64)?;
        let report = check(&model, pos, orient);
        ctx.env.job.charge(model.objs.len() as u64)?;

        let um = wire.dbu() / f64::from(model.dbu_per_um);
        let mut metric = |name: &str, v: f64| ctx.env.events.metric(None, name, v);
        metric("place.hpwl.dbu", wire.dbu());
        metric("place.hpwl.um", um);
        for kind in &KINDS {
            let n = report.get(&kind.code).map_or(0, |v| v.count);
            metric(&format!("place.violations.{}", kind.name), as_f64(n));
        }
        let truncated = report.get(&OVERLAP).is_some_and(|v| v.truncated);
        metric("place.violations.truncated", f64::from(u8::from(truncated)));
        let shape = wire_shape(&model, um);
        metric("place.hpwl.m", shape.hpwl_m);
        metric("place.hpwl.m_per_mm2", shape.m_per_mm2);
        metric("place.hpwl.mean_net_um", shape.mean_net_um);
        metric("place.utilisation_with_taps", shape.utilisation);
        ctx.env.emit(Diagnostic::new(
            WIRE_SUMMARY,
            format!(
                "HPWL {:.6} m, {:.4} m/mm2 of core, mean net {:.2} um, utilisation with taps {:.4}",
                shape.hpwl_m, shape.m_per_mm2, shape.mean_net_um, shape.utilisation
            ),
        ));
        let wire_out = wire_ratio(ctx, &snap, &model, &p, (split.x_dbu(), split.y_dbu()))?;
        let rc = row_checks(ctx, &snap, &p)?;
        match p.require {
            Require::Legal => {
                for kind in &KINDS {
                    let Some(v) = report.get(&kind.code) else {
                        continue;
                    };
                    let at_least = if v.truncated { "at least " } else { "" };
                    ctx.env.emit(Diagnostic::new(
                        v.code.clone(),
                        format!(
                            "{}: {at_least}{} found; first: {}",
                            kind.name,
                            v.count,
                            v.first.join("; ")
                        ),
                    ));
                }
            }
            Require::Report => {
                let mut counts: Vec<String> = KINDS
                    .iter()
                    .filter_map(|kind| {
                        let v = report.get(&kind.code)?;
                        let at_least = if v.truncated { "at least " } else { "" };
                        Some(format!("{} {at_least}{}", kind.name, v.count))
                    })
                    .collect();
                if rc.far > 0 {
                    counts.push(format!("tap_far {}", rc.far));
                }
                if !counts.is_empty() {
                    ctx.env.emit(Diagnostic::new(
                        NOT_LEGAL_YET,
                        format!("placement not legal yet: {}", counts.join(", ")),
                    ));
                }
            }
        }
        if truncated {
            ctx.env.emit(Diagnostic::new(
                OVERLAP_TRUNCATED,
                format!("the overlap search stopped at {OVERLAP_PAIR_CAP} pairs; the count is a lower bound"),
            ));
        }
        if rc.filled {
            metric_row("place.row_gaps", rc.gaps, ctx);
            metric_row("place.row_double", rc.double, ctx);
        }
        if rc.tapped {
            metric_row("place.tap_far", rc.far, ctx);
        }
        Ok(PlaceChecked {
            row_gaps: rc.gaps,
            row_double: rc.double,
            tap_far: rc.far,
            hpwl_dbu: wire.dbu(),
            hpwl_um: um,
            hpwl_m: shape.hpwl_m,
            hpwl_m_per_mm2: shape.m_per_mm2,
            hpwl_mean_net_um: shape.mean_net_um,
            utilisation_with_taps: shape.utilisation,
            wire: wire_out,
            objects: model.objs.len() as u64,
            nets: model.net_count() as u64,
            violations: report.violations.iter().map(out).collect(),
        })
    }
}

#[cfg(test)]
mod tests {
    use craft_api::command::CommandKind;
    use craft_api::diag::{Diagnostic, Severity};
    use craft_api::fact::Fact;
    use craft_api::knob::Knobs;
    use craft_core::geom::{Orient, Point};
    use craft_core::id::InstId;
    use craft_db::{Db, MasterRef, PlaceStatus, PortDir};
    use craft_kernel::{Ctx, Job};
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

    /// Turns a5, which the tiny design places `FS` in a north row, north.
    fn legalise(ctx: &mut Ctx) {
        let a5 = inst(ctx, "a5");
        let mut t = ctx.db.begin();
        t.place(a5, Point { x: 14, y: 2 }, Orient::N, PlaceStatus::Placed)
            .unwrap();
        let _ = t.commit("a5 north");
    }

    /// The diagnostics and metrics of the step. The notes of the wire summary and of the missing
    /// layer range (`PLC0113`, `PLC0115`) come with every run and have their own tests in
    /// `tests/it/wire_ratio.rs`; they are left out so these tests see the checks.
    fn events(ctx: &mut Ctx) -> (Vec<Diagnostic>, Vec<(String, f64)>) {
        let (d, m) = ctx.env.events.take_sorted();
        (
            d.into_iter()
                .map(|(_, _, d)| d)
                .filter(|d| !matches!(d.code().as_str(), "PLC0113" | "PLC0115"))
                .collect(),
            m.into_iter().map(|m| (m.name, m.value)).collect(),
        )
    }

    fn metric(all: &[(String, f64)], name: &str) -> f64 {
        all.iter()
            .find(|(n, _)| n == name)
            .unwrap_or_else(|| panic!("no metric {name} in {all:?}"))
            .1
    }

    #[test]
    fn place_check_metrics() {
        let reg = standard();
        let (mut ctx, _dir) = loaded(&reg);
        let out = run(&reg, "place.check", &mut ctx, json!({"require": "legal"})).unwrap();
        // The tiny design has HPWL 53 (worked out by hand from the `.nets` and `.pl` files:
        // 10 + 4 + 4 + 4 + 6 + 10 + 4 + 11) and one violation: a5 is placed `FS` in a north row.
        assert_eq!(out["hpwl_dbu"], 53.0);
        assert_eq!(out["hpwl_um"], 53.0);
        assert_eq!(out["objects"], 10);
        assert_eq!(out["nets"], 8);
        let v = out["violations"].as_array().unwrap();
        assert_eq!(v.len(), 1);
        assert_eq!(v[0]["code"], "PLC0105");
        assert_eq!(v[0]["count"], 1);
        assert_eq!(v[0]["truncated"], false);
        assert!(v[0]["first"][0].as_str().unwrap().starts_with("a5 is FS"));

        let (diags, m) = events(&mut ctx);
        assert_eq!(metric(&m, "place.hpwl.dbu"), 53.0);
        assert_eq!(metric(&m, "place.hpwl.um"), 53.0);
        assert_eq!(metric(&m, "place.violations.orientation"), 1.0);
        for kind in [
            "fixed_moved",
            "outside_rows",
            "off_grid",
            "overlap",
            "rail",
            "truncated",
        ] {
            assert_eq!(
                metric(&m, &format!("place.violations.{kind}")),
                0.0,
                "{kind}"
            );
        }
        // The four of the wire summary come with the nine of the checks.
        assert_eq!(m.len(), 13);
        // The violation is one folded error with its count.
        assert_eq!(diags.len(), 1);
        assert_eq!(diags[0].code().as_str(), "PLC0105");
        assert_eq!(diags[0].severity(), Severity::Error);
        assert!(
            diags[0]
                .message
                .starts_with("orientation: 1 found; first: a5 is FS"),
            "{}",
            diags[0].message
        );
    }

    #[test]
    fn place_check_of_a_legal_placement_is_quiet() {
        let reg = standard();
        let (mut ctx, _dir) = loaded(&reg);
        legalise(&mut ctx);
        let out = run(&reg, "place.check", &mut ctx, json!({"require": "legal"})).unwrap();
        assert_eq!(out["violations"].as_array().unwrap().len(), 0);
        let (diags, m) = events(&mut ctx);
        assert!(diags.is_empty(), "{diags:?}");
        assert_eq!(metric(&m, "place.hpwl.dbu"), 53.0);
        assert!(
            m.iter()
                .filter(|(n, _)| n.starts_with("place.violations."))
                .all(|(_, v)| *v == 0.0)
        );
    }

    #[test]
    fn place_check_sees_committed_columns() {
        let reg = standard();
        let (mut ctx, _dir) = loaded(&reg);
        legalise(&mut ctx);
        // Move a0 on top of a1: one overlap. The command reads the committed columns.
        let a0 = inst(&ctx, "a0");
        let mut t = ctx.db.begin();
        t.place(a0, Point { x: 2, y: 2 }, Orient::N, PlaceStatus::Placed)
            .unwrap();
        let _ = t.commit("edit");
        let out = run(&reg, "place.check", &mut ctx, json!({"require": "legal"})).unwrap();
        let v = out["violations"].as_array().unwrap();
        assert_eq!(v.len(), 1);
        assert_eq!(v[0]["code"], "PLC0104");
        assert_eq!(v[0]["first"][0], "a0 and a1");
        let (diags, m) = events(&mut ctx);
        assert_eq!(metric(&m, "place.violations.overlap"), 1.0);
        assert_eq!(metric(&m, "place.violations.orientation"), 0.0);
        assert_eq!(diags.len(), 1);
        assert_eq!(diags[0].code().as_str(), "PLC0104");
        assert!(
            diags[0]
                .message
                .starts_with("overlap: 1 found; first: a0 and a1"),
            "{}",
            diags[0].message
        );
        // a0 moved up by 2: n0 (p0, a0, a1) loses 2 and n1 (a0, a2) gains 2, so the sum stays.
        assert_eq!(out["hpwl_dbu"], 53.0);
    }

    #[test]
    fn place_check_reports_a_truncated_overlap_count() {
        // 3000 cells on one point have more pairs than the cap.
        let reg = standard();
        let (mut ctx, _dir) = loaded(&reg);
        legalise(&mut ctx);
        let snap = ctx.db.snapshot();
        let master = *snap.design.insts.master.get(inst(&ctx, "a5").raw());
        let mut t = ctx.db.begin();
        let top = t.design().top.unwrap();
        for i in 0..3000 {
            let c = t
                .add_inst(craft_db::ROOT_SCOPE, &format!("s{i}"), top, master)
                .unwrap();
            t.place(c, Point { x: 0, y: 6 }, Orient::N, PlaceStatus::Placed)
                .unwrap();
        }
        let _ = t.commit("stack");
        let out = run(&reg, "place.check", &mut ctx, json!({"require": "legal"})).unwrap();
        let v = &out["violations"][0];
        assert_eq!(v["code"], "PLC0104");
        assert_eq!(v["truncated"], true);
        assert_eq!(v["count"], 4_194_304);
        let (diags, m) = events(&mut ctx);
        assert_eq!(metric(&m, "place.violations.truncated"), 1.0);
        assert_eq!(metric(&m, "place.violations.overlap"), 4_194_304.0);
        let codes: Vec<&str> = diags.iter().map(|d| d.code().as_str()).collect();
        assert!(
            codes.contains(&"PLC0104") && codes.contains(&"PLC0106"),
            "{codes:?}"
        );
        let note = diags
            .iter()
            .find(|d| d.code().as_str() == "PLC0106")
            .unwrap();
        assert_eq!(note.severity(), Severity::Note);
        let err = diags
            .iter()
            .find(|d| d.code().as_str() == "PLC0104")
            .unwrap();
        assert!(
            err.message.starts_with("overlap: at least 4194304 found"),
            "{}",
            err.message
        );
    }

    #[test]
    fn report_mode_gives_one_note_with_counts_and_the_same_metrics() {
        let reg = standard();
        // The tiny design has one orientation violation (a5).
        let (mut ctx, _dir) = loaded(&reg);
        let out = run(&reg, "place.check", &mut ctx, json!({"require": "report"})).unwrap();
        assert_eq!(out["violations"][0]["code"], "PLC0105");
        let (diags, m) = events(&mut ctx);
        assert_eq!(diags.len(), 1, "{diags:?}");
        assert_eq!(diags[0].code().as_str(), "PLC0107");
        assert_eq!(diags[0].severity(), Severity::Note);
        assert_eq!(diags[0].message, "placement not legal yet: orientation 1");
        assert_eq!(metric(&m, "place.hpwl.dbu"), 53.0);
        assert_eq!(metric(&m, "place.violations.orientation"), 1.0);
        assert_eq!(m.len(), 13);

        // Legal mode on the same placement fails with the error and no summary note.
        let (mut ctx2, _dir2) = loaded(&reg);
        run(&reg, "place.check", &mut ctx2, json!({"require": "legal"})).unwrap();
        let (diags, m2) = events(&mut ctx2);
        assert_eq!(diags.len(), 1);
        assert_eq!(diags[0].code().as_str(), "PLC0105");
        assert_eq!(diags[0].severity(), Severity::Error);
        assert_eq!(m, m2);
    }

    #[test]
    fn report_mode_counts_every_violated_kind() {
        let reg = standard();
        let (mut ctx, _dir) = loaded(&reg);
        legalise(&mut ctx);
        let a0 = inst(&ctx, "a0");
        let mut t = ctx.db.begin();
        t.place(a0, Point { x: 2, y: 2 }, Orient::N, PlaceStatus::Placed)
            .unwrap();
        let _ = t.commit("edit");
        run(&reg, "place.check", &mut ctx, json!({"require": "report"})).unwrap();
        let (diags, _) = events(&mut ctx);
        assert_eq!(diags.len(), 1);
        assert_eq!(diags[0].message, "placement not legal yet: overlap 1");
    }

    #[test]
    fn report_mode_on_a_legal_placement_has_no_note() {
        let reg = standard();
        let (mut ctx, _dir) = loaded(&reg);
        legalise(&mut ctx);
        let out = run(&reg, "place.check", &mut ctx, json!({"require": "report"})).unwrap();
        assert_eq!(out["violations"].as_array().unwrap().len(), 0);
        let (diags, m) = events(&mut ctx);
        assert!(diags.is_empty(), "{diags:?}");
        assert_eq!(metric(&m, "place.hpwl.dbu"), 53.0);
    }

    #[test]
    fn report_mode_still_reports_a_truncated_count() {
        let reg = standard();
        let (mut ctx, _dir) = loaded(&reg);
        legalise(&mut ctx);
        let snap = ctx.db.snapshot();
        let master = *snap.design.insts.master.get(inst(&ctx, "a5").raw());
        let mut t = ctx.db.begin();
        let top = t.design().top.unwrap();
        for i in 0..3000 {
            let c = t
                .add_inst(craft_db::ROOT_SCOPE, &format!("s{i}"), top, master)
                .unwrap();
            t.place(c, Point { x: 0, y: 6 }, Orient::N, PlaceStatus::Placed)
                .unwrap();
        }
        let _ = t.commit("stack");
        run(&reg, "place.check", &mut ctx, json!({"require": "report"})).unwrap();
        let (diags, m) = events(&mut ctx);
        let codes: Vec<&str> = diags.iter().map(|d| d.code().as_str()).collect();
        assert_eq!(codes.len(), 2, "{codes:?}");
        assert!(
            codes.contains(&"PLC0106") && codes.contains(&"PLC0107"),
            "{codes:?}"
        );
        let note = diags
            .iter()
            .find(|d| d.code().as_str() == "PLC0107")
            .unwrap();
        assert_eq!(
            note.message,
            "placement not legal yet: overlap at least 4194304"
        );
        assert_eq!(metric(&m, "place.violations.truncated"), 1.0);
    }

    #[test]
    fn a_shared_module_is_db0225_until_it_is_flattened_or_uniquified() {
        let reg = standard();
        let (mut ctx, _dir) = loaded(&reg);
        legalise(&mut ctx);
        // A module `sub` with one leaf `c` (a copy of the master of a6) and a port `p` on
        // net `pn`, instantiated twice in the top module on net n0.
        let snap = ctx.db.snapshot();
        let master = *snap.design.insts.master.get(inst(&ctx, "a6").raw());
        let mut t = ctx.db.begin();
        let top = t.design().top.unwrap();
        let sub = t.add_module("sub");
        let pn = t.add_net(craft_db::ROOT_SCOPE, "pn", sub).unwrap();
        let port = t.add_port(sub, "p", None, PortDir::Input).unwrap();
        t.connect_port(port, Some(pn)).unwrap();
        let leaf = t.add_inst(craft_db::ROOT_SCOPE, "c", sub, master).unwrap();
        let pin = t.add_pin(leaf, "p0").unwrap();
        t.connect(pin, Some(pn)).unwrap();
        for name in ["u1", "u2"] {
            let u = t
                .add_inst(craft_db::ROOT_SCOPE, name, top, MasterRef::Module(sub))
                .unwrap();
            let pin = t.add_pin(u, "p").unwrap();
            t.connect(pin, Some(craft_core::id::NetId::new(0))).unwrap();
        }
        let _ = t.commit("hierarchy");
        let err = run(&reg, "place.check", &mut ctx, json!({"require": "legal"})).unwrap_err();
        assert_eq!(err.code().as_str(), "DB0225");
        assert!(
            err.message
                .starts_with("module `sub` is instantiated more than once (1 more, such as `")
                && err.message.ends_with(
                    "run `design.flatten`, or `synthesize -from uniquify -to uniquify`, first"
                ),
            "{}",
            err.message
        );
        // The placer of the optimisation passes reads the same model and refuses with the same
        // code and message. (`floorplan.place_pins` reads the pin rules before the model: it is
        // refused for them first on this design, and its own check of the hierarchy is the
        // same helper.)
        let placer = sc_opt::pass_placer::PassPlacer::new(&ctx.db, &mut ctx.env)
            .err()
            .unwrap();
        assert_eq!(
            (placer.code().as_str(), &placer.message),
            ("DB0225", &err.message)
        );

        for k in reg.knobs() {
            if ctx.env.knobs.get(&k.name).is_none() {
                ctx.env.knobs.insert(k.name.clone(), k.default.clone());
            }
        }
        run(
            &reg,
            "synthesize",
            &mut ctx,
            json!({"from": "uniquify", "to": "uniquify"}),
        )
        .unwrap();
        // The leaves are unplaced; put the two of them on free sites of the row at y 6.
        let snap = ctx.db.snapshot();
        let design = &snap.design;
        let leaves: Vec<InstId> = (0..design.insts.len())
            .filter(|&i| &*design.inst_name(i) == "c")
            .map(InstId::new)
            .collect();
        assert_eq!(leaves.len(), 2);
        let mut t = ctx.db.begin();
        for (k, c) in leaves.iter().enumerate() {
            let x_lo = i32::try_from(k).unwrap() * 4;
            t.place(*c, Point { x: x_lo, y: 6 }, Orient::N, PlaceStatus::Placed)
                .unwrap();
        }
        let _ = t.commit("place leaves");
        let _ = events(&mut ctx);
        let out = run(&reg, "place.check", &mut ctx, json!({"require": "legal"})).unwrap();
        assert_eq!(out["violations"].as_array().unwrap().len(), 0);
        // Ten cells of the tiny design and the two leaves.
        assert_eq!(out["objects"], 12);
        let (diags, _) = events(&mut ctx);
        assert!(diags.is_empty(), "{diags:?}");
    }

    #[test]
    fn place_check_charges_nets_then_objects() {
        let reg = standard();
        let (mut ctx, _dir) = loaded(&reg);
        let before = ctx.env.job.progress().done;
        run(&reg, "place.check", &mut ctx, json!({"require": "legal"})).unwrap();
        // 8 nets after the wirelength, 10 objects after the check.
        assert_eq!(ctx.env.job.progress().done - before, 18);

        // A budget of 17 units covers the nets and fails on the objects: the command returns
        // KRN0002 and records no metric.
        let (mut ctx, _dir) = loaded(&reg);
        ctx.env.job = Job::new(Some(17));
        let e = run(&reg, "place.check", &mut ctx, json!({"require": "legal"})).unwrap_err();
        assert_eq!(e.code().as_str(), "KRN0002");
        assert_eq!(events(&mut ctx).1, []);
    }

    #[test]
    fn place_check_without_rows_is_plc0001() {
        let reg = standard();
        let (mut ctx, dir) = loaded(&reg);
        let mut t = ctx.db.begin();
        for r in 0..5 {
            t.delete_row(craft_core::id::RowId::new(r)).unwrap();
        }
        let _ = t.commit("no rows");
        let e = run(&reg, "place.check", &mut ctx, json!({"require": "legal"})).unwrap_err();
        assert_eq!(e.code().as_str(), "PLC0001");
        assert_eq!(events(&mut ctx).1, []);
        drop(dir);
    }

    #[test]
    fn place_check_meta_classifies_strings() {
        let reg = standard();
        let cmd = reg.command("place.check").unwrap();
        let m = cmd.meta();
        assert_eq!(m.kind, CommandKind::Query);
        assert!(!m.undoable && !m.cancellable);
        assert_eq!(m.stability, craft_api::command::Stability::Experimental);
        // The knobs of the capacity of the wire ratio.
        assert_eq!(m.knobs, ["route.estimate"]);
        assert!(m.inputs.is_empty() && m.outputs.is_empty());
        assert_eq!(m.requires, [Fact::Library, Fact::Netlist, Fact::Floorplan]);
        assert!(m.provides.is_empty() && m.invalidates.is_empty());
        // `require` is a closed enum with no default: it is required, and nothing else is a
        // string to classify.
        let schema = cmd.params_schema();
        assert_eq!(schema["required"], json!(["require"]));
        assert_eq!(m.plain_strings, ["min_layer", "max_layer"]);
        let (mut ctx, _dir) = loaded(&reg);
        for bad in [
            json!({}),
            json!({"require": "maybe"}),
            json!({"require": null}),
        ] {
            let e = run(&reg, "place.check", &mut ctx, bad).unwrap_err();
            assert_eq!(e.code().as_str(), "API0001");
        }
        // An unknown field is refused: the schema forbids unknown fields.
        let e = run(
            &reg,
            "place.check",
            &mut ctx,
            json!({"require": "legal", "path": "x"}),
        )
        .unwrap_err();
        assert_eq!(e.code().as_str(), "API0001");
    }
}
