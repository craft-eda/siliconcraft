//! The technology kits of `bench corpus synth`: sky130 HD and ASAP7.
//!
//! A kit is the Liberty files, the compiled library built from all of them with the LEF files
//! of the kit (`siliconcraft lib build`, one library in `out/designs/`), the `dont_use` list of
//! `bench/reference/synth.toml`, the result targets and the time unit of the Liberty files.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::Deserialize;

use super::timing::{Reference, SdcUnits};
use crate::ref_synth::{CONFIG, Config};

/// A technology kit of the corpus.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub(crate) enum Kit {
    /// `sky130_fd_sc_hd`, TT 025C 1v80 (`SC_SKY130_HD`).
    Sky130,
    /// asap7sc7p5t RVT TT NLDM (`SC_ASAP7`).
    Asap7,
    /// asap7sc7p5t in the three Vt classes R, L and SL on one site, TT NLDM, from the platform
    /// files of `SC_ASAP7_ISPD26`. `[kit.asap7_mvt]` of `bench/reference/synth.toml` lists what
    /// differs from `[kit.asap7]`.
    #[value(name = "asap7-mvt")]
    Asap7Mvt,
}

impl Kit {
    /// The name of the kit in the manifests and the overlay.
    pub(crate) fn id(self) -> &'static str {
        match self {
            Kit::Sky130 => "sky130",
            Kit::Asap7 => "asap7",
            Kit::Asap7Mvt => "asap7-mvt",
        }
    }

    /// The name of the kit table of `bench/reference/synth.toml` (`[kit.<name>]`).
    pub(crate) fn entry_name(self) -> &'static str {
        match self {
            Kit::Sky130 => "sky130",
            Kit::Asap7 => "asap7",
            Kit::Asap7Mvt => "asap7_mvt",
        }
    }

    /// The technology: the constraint folder of the package, shared by the kits of one process.
    pub(crate) fn technology(self) -> &'static str {
        match self {
            Kit::Sky130 => "sky130",
            Kit::Asap7 | Kit::Asap7Mvt => "asap7",
        }
    }

    /// The target of a synthesis sweep.
    pub(crate) fn target(self) -> &'static str {
        match self {
            Kit::Sky130 => "sc-synth-sky130",
            Kit::Asap7 => "sc-synth-asap7",
            Kit::Asap7Mvt => "sc-synth-asap7-mvt",
        }
    }

    /// The target of a sweep that also checks each netlist (`--equiv`).
    pub(crate) fn equiv_target(self) -> &'static str {
        match self {
            Kit::Sky130 => "sc-synth-equiv-sky130",
            Kit::Asap7 => "sc-synth-equiv-asap7",
            Kit::Asap7Mvt => "sc-synth-equiv-asap7-mvt",
        }
    }

    /// The time unit of the Liberty files, in ns: the unit `OpenSTA` reports in and the unit
    /// in which the constraint file is read.
    pub(crate) fn time_unit_ns(self) -> f64 {
        match self {
            Kit::Sky130 => 1.0,
            Kit::Asap7 | Kit::Asap7Mvt => 0.001,
        }
    }

    /// The capacitance unit of the Liberty files, in pF: the unit in which the constraint file is
    /// read (`capacitive_load_unit`: 1 pF for sky130 HD, 1 fF for ASAP7).
    pub(crate) fn cap_unit_pf(self) -> f64 {
        match self {
            Kit::Sky130 => 1.0,
            Kit::Asap7 | Kit::Asap7Mvt => 0.001,
        }
    }
}

/// The ASAP7 entry of `bench/reference/synth.toml` (`[kit.asap7]`).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct KitEntry {
    /// The Liberty files, relative to the kit folder, in load order.
    pub liberty: Vec<String>,
    /// The declared Vt class of each Liberty file above (`lib.build` `vt_classes`), in the same
    /// order; none: the kit has one class.
    #[serde(default)]
    pub vt_classes: Vec<String>,
    /// The Vt classes that synthesis may map to; none: all of them. The cells of every other
    /// declared class are added to `synth.dont_use` of the synthesis steps only, so the steps
    /// after them (the timing repair) still choose among all classes.
    #[serde(default)]
    pub synth_vt_classes: Vec<String>,
    /// The pattern of the cell names of a class, with `{}` for its label (`*_75t_{}`); needed
    /// when `synth_vt_classes` is set.
    #[serde(default)]
    pub vt_cell_pattern: Option<String>,
    pub tech_lef: String,
    pub cell_lefs: Vec<String>,
    pub dont_use: Vec<String>,
    /// The buffers of the stage `buffer` (`opt.buffers`).
    #[serde(default)]
    pub buffers: Vec<String>,
    /// The row site of the trial placement of the stage `buffer` (`synth.wire.site`).
    #[serde(default)]
    pub site: Option<String>,
    /// The I/O pin layers of the left and right edges of that trial placement
    /// (`synth.wire.io_layers_horizontal`); the kit data says how they were chosen.
    #[serde(default)]
    pub io_layers_horizontal: Vec<String>,
    /// The I/O pin layers of the bottom and top edges (`synth.wire.io_layers_vertical`).
    #[serde(default)]
    pub io_layers_vertical: Vec<String>,
    /// The well tap cell of `floorplan.tapcells` in `bench corpus pnr`.
    #[serde(default)]
    pub tap_master: Option<String>,
    /// The tap distance of `floorplan.tapcells` in microns.
    #[serde(default)]
    pub tap_distance_um: Option<f64>,
    /// The end cap cell of `floorplan.tapcells`; none: no end caps.
    #[serde(default)]
    pub tap_endcap_master: Option<String>,
    /// The filler cells of `finish.fillers` in `bench corpus pnr`; none: the flow fills no row.
    #[serde(default)]
    pub fill_masters: Vec<String>,
    /// The decap cells of `finish.fillers`; none: no decap cells.
    #[serde(default)]
    pub decap_masters: Vec<String>,
    /// The layer map of `io.write_gds` in `bench corpus pnr`: a `KLayout` technology file, relative
    /// to `flow/platforms` of the reference flow scripts (`SC_ORFS`); none: no stream is written.
    #[serde(default)]
    pub gds_layer_map: Option<String>,
    /// The cell stream files of `io.write_gds`, relative to `flow/platforms` of `SC_ORFS`.
    #[serde(default)]
    pub gds_cells: Vec<String>,
    /// The power grid of `bench corpus pnr`; none: the flow builds no grid.
    #[serde(default)]
    pub pdn: Option<PdnKit>,
    /// The buffers of `cts.build` in `bench corpus pnr`; none: no clock tree data.
    #[serde(default)]
    pub cts_cells: Vec<String>,
    /// The slew limit of the clock nets in ps; none: the knob stays unset.
    #[serde(default)]
    pub cts_max_slew_ps: Option<f64>,
    /// The `GCell` side of `route.global` in `bench corpus pnr` in microns; none: the kit is
    /// not routed.
    #[serde(default)]
    pub route_tile_um: Option<f64>,
    /// The lowest routing layer of `route.global`.
    #[serde(default)]
    pub route_min_layer: Option<String>,
    /// The highest routing layer of `route.global`.
    #[serde(default)]
    pub route_max_layer: Option<String>,
    /// The capacity reserve of `route.global` (`route.estimate.reserve_*`).
    #[serde(default)]
    pub route_reserve: Option<crate::place_eval::ReserveKit>,
    /// The target density of the global placements of `bench corpus pnr`
    /// (`place.global.target_density`).
    #[serde(default)]
    pub place_density: Option<f64>,
    /// The error of the first timer at the role nets of the arithmetic regions on this kit, in ps
    /// (`datapath.timer_error`; design page `timer-error`).
    #[serde(default)]
    pub datapath_timer_error_ps: Option<f64>,
    /// The wire RC of the routing layers (`lib.build` `layer_rc`), for a tech LEF without it.
    #[serde(default)]
    pub layer_rc: Vec<LayerRcRow>,
    /// The via resistance of the cut layers (`lib.build` `via_rc`).
    #[serde(default)]
    pub via_rc: Vec<ViaRcRow>,
    /// The signal estimate of a timing flow on the kit (`wire.signal_*` knobs).
    #[serde(default)]
    pub wire_signal: Option<WireRcRow>,
    /// The clock estimate of a timing flow on the kit (`wire.clock_*` knobs).
    #[serde(default)]
    pub wire_clock: Option<WireRcRow>,
    /// The routing track rules of `floorplan.init` (`tracks`), those of the reference platform.
    #[serde(default)]
    pub tracks: Vec<TrackRow>,
}

/// A track rule of `bench/reference/synth.toml`: the `tracks` parameter of `floorplan.init`.
#[derive(Debug, Clone, PartialEq, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TrackRow {
    pub layer: String,
    pub x_offset_um: f64,
    pub x_pitch_um: f64,
    pub y_offset_um: f64,
    pub y_pitch_um: f64,
}

/// The track rules of `floorplan.init` for `kit`. sky130 has none: its platform rules are the
/// LEF pitches and offsets, which `floorplan.init` takes without rules (note `FLP0045`); ASAP7
/// has the rules of `kit.asap7` (its platform rules differ from the LEF).
pub(crate) fn track_rules(root: &Path, kit: Kit) -> Result<Vec<TrackRow>> {
    match kit {
        Kit::Sky130 => Ok(Vec::new()),
        Kit::Asap7 | Kit::Asap7Mvt => {
            let text =
                std::fs::read_to_string(root.join(CONFIG)).with_context(|| CONFIG.to_owned())?;
            let e = entry(&text, kit.entry_name())?;
            if e.tracks.is_empty() {
                bail!("{CONFIG}: kit `asap7` has no `tracks`");
            }
            Ok(e.tracks)
        }
    }
}

/// A wire estimate of `bench/reference/synth.toml`: kOhm and fF per um.
#[derive(Debug, Clone, Copy, Default, PartialEq, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct WireRcRow {
    pub resistance_kohm_per_um: f64,
    pub capacitance_ff_per_um: f64,
}

/// A `layer_rc` row of `bench/reference/synth.toml`.
#[derive(Debug, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct LayerRcRow {
    pub layer: String,
    pub resistance_kohm_per_um: f64,
    pub capacitance_ff_per_um: f64,
}

/// A `via_rc` row of `bench/reference/synth.toml`.
#[derive(Debug, Clone, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct ViaRcRow {
    pub layer: String,
    pub resistance_kohm: f64,
}

#[derive(Debug, Deserialize)]
struct KitTable {
    #[serde(default)]
    kit: BTreeMap<String, toml::Value>,
}

/// The I/O pin layers of a kit: those of the left and right edges (horizontal) and of the
/// bottom and top edges (vertical).
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct IoLayers {
    pub horizontal: Vec<String>,
    pub vertical: Vec<String>,
}

impl IoLayers {
    /// The two lists of a kit entry; an empty list is an error (no silent default).
    pub(crate) fn of(kit: &str, horizontal: &[String], vertical: &[String]) -> Result<IoLayers> {
        for (name, list) in [
            ("io_layers_horizontal", horizontal),
            ("io_layers_vertical", vertical),
        ] {
            if list.is_empty() {
                bail!("{CONFIG}: kit `{kit}` has no `{name}`");
            }
        }
        Ok(IoLayers {
            horizontal: horizontal.to_vec(),
            vertical: vertical.to_vec(),
        })
    }
}

/// The parameters of `floorplan.tapcells` for a kit (`bench corpus pnr`).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct TapKit {
    pub master: String,
    pub distance_um: f64,
    /// None: no end caps.
    pub endcap_master: Option<String>,
    /// The filler masters of `finish.fillers`; none: the flow fills no row.
    pub fill_masters: Vec<String>,
    /// The decap masters of `finish.fillers`.
    pub decap_masters: Vec<String>,
    /// The layer map and the cell stream files of `io.write_gds`, relative to
    /// `flow/platforms` of `SC_ORFS`; none: no stream is written.
    pub gds: Option<(String, Vec<String>)>,
}

impl TapKit {
    /// The three fields of a kit entry; a missing master or distance is an error (no silent
    /// default).
    pub(crate) fn of(
        kit: &str,
        master: Option<&str>,
        distance_um: Option<f64>,
        endcap_master: Option<&str>,
    ) -> Result<TapKit> {
        let miss = |what: &str| anyhow::anyhow!("{CONFIG}: kit `{kit}` has no {what}");
        let distance_um = distance_um.ok_or_else(|| miss("`tap_distance_um`"))?;
        if !(distance_um.is_finite() && distance_um > 0.0) {
            bail!("{CONFIG}: kit `{kit}` has a `tap_distance_um` that is not above 0");
        }
        Ok(TapKit {
            master: master.ok_or_else(|| miss("`tap_master`"))?.to_owned(),
            distance_um,
            endcap_master: endcap_master.map(str::to_owned),
            fill_masters: Vec::new(),
            decap_masters: Vec::new(),
            gds: None,
        })
    }

    /// `self` with the stream data of the kit entry.
    pub(crate) fn with_gds(mut self, layer_map: Option<&str>, cells: &[String]) -> TapKit {
        self.gds = layer_map
            .filter(|_| !cells.is_empty())
            .map(|m| (m.to_owned(), cells.to_vec()));
        self
    }

    /// The `params` of the `io.write_gds` step, or the reason there are none: the kit has no
    /// stream data, `SC_ORFS` is not set or a file is not there.
    pub(crate) fn gds_params(&self) -> Result<serde_json::Value, String> {
        let (map, cells) = self.gds.as_ref().ok_or("the kit has no stream data")?;
        let root = std::env::var_os("SC_ORFS").ok_or("SC_ORFS is not set")?;
        let base = std::path::Path::new(&root).join("flow/platforms");
        let file = |rel: &String| {
            let p = base.join(rel);
            if p.is_file() {
                Ok(p.to_string_lossy().into_owned())
            } else {
                Err(format!("{} is not a file", p.display()))
            }
        };
        let cells: Result<Vec<String>, String> = cells.iter().map(file).collect();
        Ok(serde_json::json!({
            "out": format!("out/{}", super::pnr::KEPT_GDS),
            "layer_map": file(map)?,
            "cells": cells?,
        }))
    }

    /// `self` with the filler and decap masters of the kit entry.
    pub(crate) fn with_fill(mut self, fill: &[String], decap: &[String]) -> TapKit {
        self.fill_masters = fill.to_vec();
        self.decap_masters = decap.to_vec();
        self
    }

    /// The `params` of the `finish.fillers` step.
    pub(crate) fn fill_params(&self) -> serde_json::Value {
        let mut p = serde_json::json!({"filler_masters": self.fill_masters});
        if !self.decap_masters.is_empty() {
            p["decap_masters"] = serde_json::json!(self.decap_masters);
        }
        p
    }

    /// The `params` of the `floorplan.tapcells` step.
    pub(crate) fn params(&self) -> serde_json::Value {
        let mut p = serde_json::json!({
            "tap_master": self.master,
            "distance_um": self.distance_um,
        });
        if let Some(e) = &self.endcap_master {
            p["endcap_master"] = serde_json::json!(e);
        }
        p
    }
}

/// The tap kit of `kit` in the text of the configuration.
pub(crate) fn tap_kit(text: &str, kit: Kit) -> Result<TapKit> {
    match kit {
        Kit::Sky130 => {
            let cfg: Config = toml::from_str(text).with_context(|| format!("bad {CONFIG}"))?;
            let l = cfg
                .library
                .get("sky130_hd")
                .with_context(|| format!("{CONFIG}: no library `sky130_hd`"))?;
            TapKit::of(
                "sky130_hd",
                l.tap_master.as_deref(),
                l.tap_distance_um,
                l.tap_endcap_master.as_deref(),
            )
            .map(|t| {
                t.with_fill(&l.fill_masters, &l.decap_masters)
                    .with_gds(l.gds_layer_map.as_deref(), &l.gds_cells)
            })
        }
        Kit::Asap7 | Kit::Asap7Mvt => {
            let e = entry(text, kit.entry_name())?;
            TapKit::of(
                "asap7",
                e.tap_master.as_deref(),
                e.tap_distance_um,
                e.tap_endcap_master.as_deref(),
            )
            .map(|t| {
                t.with_fill(&e.fill_masters, &e.decap_masters)
                    .with_gds(e.gds_layer_map.as_deref(), &e.gds_cells)
            })
        }
    }
}

/// The power grid of a kit: what `floorplan.supply_nets` and `floorplan.pdn_plan` take, user
/// data with its sources in the kit file.
#[derive(Debug, Clone, PartialEq, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PdnKit {
    /// The `nets` parameter of `floorplan.supply_nets`.
    pub supply_nets: serde_json::Value,
    /// The parameters of `floorplan.pdn_plan`; empty is the default plan of the `pdn` knobs.
    pub plan: serde_json::Value,
    /// The fields of the patterns of `plan`, by pattern name, that differ on a design with
    /// memory macros.
    #[serde(default)]
    pub macro_patterns: BTreeMap<String, serde_json::Value>,
}

impl PdnKit {
    /// The grid of a design with memory macros.
    pub(crate) fn for_macros(&self) -> PdnKit {
        let mut plan = self.plan.clone();
        if let Some(patterns) = plan.get_mut("patterns").and_then(|p| p.as_array_mut()) {
            for p in patterns {
                let over = p
                    .get("name")
                    .and_then(|n| n.as_str())
                    .and_then(|n| self.macro_patterns.get(n));
                if let (Some(fields), Some(over)) =
                    (p.as_object_mut(), over.and_then(|o| o.as_object()))
                {
                    fields.extend(over.clone());
                }
            }
        }
        PdnKit {
            supply_nets: self.supply_nets.clone(),
            plan,
            macro_patterns: BTreeMap::new(),
        }
    }
}

/// The power grid of `kit` (`bench corpus pnr`), none when the kit has no data.
pub(crate) fn pdn_kit(text: &str, kit: Kit) -> Result<Option<PdnKit>> {
    match kit {
        Kit::Sky130 => {
            let cfg: Config = toml::from_str(text).with_context(|| format!("bad {CONFIG}"))?;
            let l = cfg
                .library
                .get("sky130_hd")
                .with_context(|| format!("{CONFIG}: no library `sky130_hd`"))?;
            Ok(l.pdn.clone())
        }
        Kit::Asap7 | Kit::Asap7Mvt => Ok(entry(text, kit.entry_name())?.pdn),
    }
}

/// The clock tree data of a kit (`bench corpus pnr`): the knobs of the clock tree steps.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct CtsKit {
    /// `cts.cells`.
    pub cells: Vec<String>,
    /// `cts.max_slew_ps`; none: unset (the Liberty `max_transition` limits).
    pub max_slew_ps: Option<f64>,
    /// The wire estimate of the kit: `wire.signal_*` and `wire.clock_*`.
    pub wire: crate::place_eval::WireRc,
}

impl CtsKit {
    /// The knobs of the clock tree steps.
    pub(crate) fn knobs(&self) -> serde_json::Value {
        let mut k = serde_json::Map::new();
        k.insert("cts.cells".into(), serde_json::json!(self.cells));
        if let Some(s) = self.max_slew_ps {
            k.insert("cts.max_slew_ps".into(), serde_json::json!(s));
        }
        k.insert("timing.delay_calc".into(), serde_json::json!("correlate"));
        let w = &self.wire;
        for (name, v) in [
            ("wire.signal_r_kohm_per_um", w.signal.resistance_kohm_per_um),
            ("wire.signal_c_ff_per_um", w.signal.capacitance_ff_per_um),
            ("wire.clock_r_kohm_per_um", w.clock.resistance_kohm_per_um),
            ("wire.clock_c_ff_per_um", w.clock.capacitance_ff_per_um),
        ] {
            k.insert(name.into(), serde_json::json!(v));
        }
        serde_json::Value::Object(k)
    }
}

/// The clock tree data of `kit` in the text of the configuration; none when the kit lists no
/// `cts_cells`. A slew limit without cells, or not above 0, is an error.
pub(crate) fn cts_kit(text: &str, kit: Kit) -> Result<Option<CtsKit>> {
    let (name, cells, slew) = match kit {
        Kit::Sky130 => {
            let cfg: Config = toml::from_str(text).with_context(|| format!("bad {CONFIG}"))?;
            let l = cfg
                .library
                .get("sky130_hd")
                .with_context(|| format!("{CONFIG}: no library `sky130_hd`"))?;
            ("sky130_hd", l.cts_cells.clone(), l.cts_max_slew_ps)
        }
        Kit::Asap7 | Kit::Asap7Mvt => {
            let e = entry(text, kit.entry_name())?;
            ("asap7", e.cts_cells, e.cts_max_slew_ps)
        }
    };
    if cells.is_empty() {
        if slew.is_some() {
            bail!("{CONFIG}: kit `{name}` has `cts_max_slew_ps` but no `cts_cells`");
        }
        return Ok(None);
    }
    if let Some(s) = slew
        && !(s.is_finite() && s > 0.0)
    {
        bail!("{CONFIG}: kit `{name}` has a `cts_max_slew_ps` that is not above 0");
    }
    Ok(Some(CtsKit {
        cells,
        max_slew_ps: slew,
        wire: crate::place_eval::kit_wire(text, kit)?,
    }))
}

/// The target density of the global placements of `kit` in the text of the configuration
/// (`place_density`). A kit without it, or with a value outside (0, 1], is an error.
pub(crate) fn place_density(text: &str, kit: Kit) -> Result<f64> {
    let (name, density) = match kit {
        Kit::Sky130 => {
            let cfg: Config = toml::from_str(text).with_context(|| format!("bad {CONFIG}"))?;
            let l = cfg
                .library
                .get("sky130_hd")
                .with_context(|| format!("{CONFIG}: no library `sky130_hd`"))?;
            ("sky130_hd", l.place_density)
        }
        Kit::Asap7 | Kit::Asap7Mvt => ("asap7", entry(text, kit.entry_name())?.place_density),
    };
    let density =
        density.with_context(|| format!("{CONFIG}: kit `{name}` has no `place_density`"))?;
    if !(density > 0.0 && density <= 1.0) {
        bail!("{CONFIG}: kit `{name}` has a `place_density` outside (0, 1]");
    }
    Ok(density)
}

/// The error of the first timer at the arithmetic role nets of `kit` in ps, from the text of the
/// configuration (`datapath_timer_error_ps`). A kit without it, or with a value below
/// 0, is an error: there is no value to fall back on.
pub(crate) fn datapath_timer_error_ps(text: &str, kit: Kit) -> Result<f64> {
    let (name, ps) = match kit {
        Kit::Sky130 => {
            let cfg: Config = toml::from_str(text).with_context(|| format!("bad {CONFIG}"))?;
            let l = cfg
                .library
                .get("sky130_hd")
                .with_context(|| format!("{CONFIG}: no library `sky130_hd`"))?;
            ("sky130_hd", l.datapath_timer_error_ps)
        }
        Kit::Asap7 | Kit::Asap7Mvt => (
            kit.entry_name(),
            entry(text, kit.entry_name())?.datapath_timer_error_ps,
        ),
    };
    let ps = ps.with_context(|| {
        format!("{CONFIG}: kit `{name}` has no `datapath_timer_error_ps`: measure it with `bench timing-correlate --predict` first")
    })?;
    if !(ps >= 0.0 && ps.is_finite()) {
        bail!("{CONFIG}: kit `{name}` has a `datapath_timer_error_ps` that is below 0");
    }
    Ok(ps)
}

/// The routing grid of `kit` in the text of the configuration (`route_tile_um`,
/// `route_min_layer`, `route_max_layer`); none when the kit lists no `route_tile_um`. A tile not
/// above 0, or a tile without both layers, is an error.
pub(crate) fn route_kit(text: &str, kit: Kit) -> Result<Option<crate::place_eval::RouteGrid>> {
    let (name, tile, lo, hi, reserve) = match kit {
        Kit::Sky130 => {
            let cfg: Config = toml::from_str(text).with_context(|| format!("bad {CONFIG}"))?;
            let l = cfg
                .library
                .get("sky130_hd")
                .with_context(|| format!("{CONFIG}: no library `sky130_hd`"))?;
            (
                "sky130_hd",
                l.route_tile_um,
                l.route_min_layer.clone(),
                l.route_max_layer.clone(),
                l.route_reserve.clone(),
            )
        }
        Kit::Asap7 | Kit::Asap7Mvt => {
            let e = entry(text, kit.entry_name())?;
            (
                "asap7",
                e.route_tile_um,
                e.route_min_layer,
                e.route_max_layer,
                e.route_reserve,
            )
        }
    };
    let Some(tile) = tile else {
        if lo.is_some() || hi.is_some() {
            bail!("{CONFIG}: kit `{name}` has routing layers but no `route_tile_um`");
        }
        return Ok(None);
    };
    if !(tile.is_finite() && tile > 0.0) {
        bail!("{CONFIG}: kit `{name}` has a `route_tile_um` that is not above 0");
    }
    let (Some(min_layer), Some(max_layer)) = (lo, hi) else {
        bail!("{CONFIG}: kit `{name}` has `route_tile_um` but not both routing layers");
    };
    Ok(Some(crate::place_eval::RouteGrid {
        tile_um: tile,
        min_layer,
        max_layer,
        reserve,
    }))
}

/// The buffering knobs that depend on the kit: the buffers it may insert, the site and the
/// I/O pin layers of its trial placement, and the wire estimate (`wire_signal`, `wire_clock`:
/// the setRC values of the reference platform, the estimate of the sign-off timers).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct BufferingKit {
    pub buffers: Vec<String>,
    pub site: String,
    pub io_layers: IoLayers,
    /// The unit RC of the signal and clock wires, the knobs `wire.*`.
    pub wire: crate::place_eval::WireRc,
    /// The target density of the trial placement (`place.global.target_density`): that of the
    /// global placements of the corpus flow (`place_density`), so the trial models the
    /// placement it predicts.
    pub place_density: f64,
    /// The tap cells of the trial floorplan (`synth.wire.tap_*`), those of the corpus
    /// placement flow; none places no tap cells.
    pub tap: Option<TapKit>,
    /// The driving cell and the load that replace those of the corpus constraint files; none:
    /// the files are read as written (ASAP7).
    pub reference: Option<Reference>,
}

impl BufferingKit {
    /// The kit data of the configuration; a missing field is an error (no silent default).
    pub(crate) fn new(
        kit: &str,
        buffers: &[String],
        site: Option<&str>,
        io_layers: IoLayers,
        wire: crate::place_eval::WireRc,
        place_density: Option<f64>,
    ) -> Result<BufferingKit> {
        let miss = |what: &str| {
            anyhow::anyhow!("{CONFIG}: kit `{kit}` has no {what} for the stage `buffer`")
        };
        if buffers.is_empty() {
            return Err(miss("`buffers`"));
        }
        let place_density = place_density.ok_or_else(|| miss("`place_density`"))?;
        if !(place_density > 0.0 && place_density <= 1.0) {
            bail!("{CONFIG}: kit `{kit}` has a `place_density` outside (0, 1]");
        }
        Ok(BufferingKit {
            buffers: buffers.to_vec(),
            site: site.ok_or_else(|| miss("`site`"))?.to_owned(),
            io_layers,
            wire,
            place_density,
            tap: None,
            reference: None,
        })
    }

    /// The units of the constraint file as the flow of `kit` reads it.
    pub(crate) fn sdc_units(&self, kit: Kit) -> SdcUnits<'_> {
        SdcUnits {
            time_ns: kit.time_unit_ns(),
            cap_pf: kit.cap_unit_pf(),
            reference: self.reference.as_ref(),
        }
    }

    /// The `--set` arguments of the knobs, with the target density of the trial placement.
    pub(crate) fn sets(&self) -> Result<Vec<String>> {
        let mut out = self.sets_without_density()?;
        out.extend([
            "--set".to_owned(),
            format!("place.global.target_density={:?}", self.place_density),
        ]);
        Ok(out)
    }

    /// The `--set` arguments of the knobs without the density. A `--set` of the density also
    /// reaches the global placements of a flow that has them, so a flow whose own placement is
    /// a pinned input (`bench synth-area`, `view-bench`) takes this form.
    pub(crate) fn sets_without_density(&self) -> Result<Vec<String>> {
        let one = |name: &str, v: String| ["--set".to_owned(), format!("{name}={v}")];
        let mut out = Vec::new();
        out.extend(one("opt.buffers", serde_json::to_string(&self.buffers)?));
        out.extend(one(
            "synth.wire.site",
            serde_json::to_string(&[&self.site])?,
        ));
        out.extend(one(
            "synth.wire.io_layers_horizontal",
            serde_json::to_string(&self.io_layers.horizontal)?,
        ));
        out.extend(one(
            "synth.wire.io_layers_vertical",
            serde_json::to_string(&self.io_layers.vertical)?,
        ));
        for (k, v) in self.wire.knobs() {
            out.extend(one(k, format!("{v:?}")));
        }
        if let Some(t) = &self.tap {
            out.extend(one(
                "synth.wire.tap_master",
                serde_json::to_string(&[&t.master])?,
            ));
            out.extend(one(
                "synth.wire.tap_distance_um",
                format!("{:?}", t.distance_um),
            ));
            if let Some(e) = &t.endcap_master {
                out.extend(one(
                    "synth.wire.tap_endcap_master",
                    serde_json::to_string(&[e])?,
                ));
            }
        }
        Ok(out)
    }
}

/// The files of a kit, ready for a sweep.
pub(crate) struct KitFiles {
    pub libertys: Vec<PathBuf>,
    pub sclibs: Vec<PathBuf>,
    /// The library of the result file: the Liberty file names without extension, joined by
    /// `+`.
    pub library: String,
    pub dont_use: Vec<String>,
    /// The `dont_use` list of the synthesis steps: `dont_use` and the cells of the Vt classes
    /// synthesis may not map to ([`synth_dont_use`]).
    pub synth_dont_use: Vec<String>,
    pub buffering: BufferingKit,
}

/// The `dont_use` list of the synthesis steps of a kit: its base list, then one pattern for
/// each declared Vt class that is not in `synth_vt_classes` (in order of first appearance in
/// `vt_classes`). A kit without `synth_vt_classes` has the base list.
pub(crate) fn synth_dont_use(e: &KitEntry) -> Result<Vec<String>> {
    let mut out = e.dont_use.clone();
    if e.synth_vt_classes.is_empty() {
        return Ok(out);
    }
    let pattern = e
        .vt_cell_pattern
        .as_deref()
        .filter(|p| p.contains("{}"))
        .with_context(|| {
            format!("{CONFIG}: `synth_vt_classes` needs a `vt_cell_pattern` with `{{}}`")
        })?;
    for c in &e.synth_vt_classes {
        if !e.vt_classes.contains(c) {
            bail!("{CONFIG}: `synth_vt_classes` names `{c}`, which `vt_classes` does not declare");
        }
    }
    for c in &e.vt_classes {
        let p = pattern.replace("{}", c);
        if !e.synth_vt_classes.contains(c) && !out.contains(&p) {
            out.push(p);
        }
    }
    Ok(out)
}

fn env_dir(var: &str) -> Result<PathBuf> {
    std::env::var_os(var)
        .map(PathBuf::from)
        .with_context(|| format!("{var} is not set (run inside `nix develop .#synth`)"))
}

fn stem(p: &Path) -> String {
    p.file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Reads the kit entry of the configuration text.
pub(crate) fn entry(text: &str, name: &str) -> Result<KitEntry> {
    let t: KitTable = toml::from_str(text).with_context(|| format!("bad {CONFIG}"))?;
    let mut value = t
        .kit
        .get(name)
        .cloned()
        .with_context(|| format!("{CONFIG}: no kit `{name}`"))?;
    // A kit with `extends = "<kit>"` is that kit with its own keys put over it.
    let table = value
        .as_table_mut()
        .with_context(|| format!("{CONFIG}: kit `{name}` is not a table"))?;
    if let Some(base) = table.remove("extends") {
        let base = base
            .as_str()
            .with_context(|| format!("{CONFIG}: `extends` of kit `{name}` is not a string"))?
            .to_owned();
        let mut merged = t
            .kit
            .get(&base)
            .and_then(toml::Value::as_table)
            .cloned()
            .with_context(|| format!("{CONFIG}: kit `{name}` extends `{base}`, which is no kit"))?;
        if merged.contains_key("extends") {
            bail!("{CONFIG}: kit `{base}` extends another kit, which `{name}` does not take");
        }
        for (k, v) in std::mem::take(table) {
            merged.insert(k, v);
        }
        value = toml::Value::Table(merged);
    }
    value
        .try_into()
        .with_context(|| format!("{CONFIG}: kit `{name}`"))
}

/// Builds the compiled libraries of `kit` with `siliconcraft` and returns its files.
pub(crate) fn prepare(root: &Path, kit: Kit, sc: &Path) -> Result<KitFiles> {
    let text = std::fs::read_to_string(root.join(CONFIG)).with_context(|| CONFIG.to_owned())?;
    match kit {
        Kit::Sky130 => {
            let hd = env_dir("SC_SKY130_HD")?;
            let cfg: Config = toml::from_str(&text).with_context(|| format!("bad {CONFIG}"))?;
            let lib = cfg
                .library
                .get("sky130_hd")
                .with_context(|| format!("{CONFIG}: no library `sky130_hd`"))?;
            let sclib = crate::ref_designs::build_sclib(root, &hd, sc)?;
            let liberty = hd.join(&lib.liberty);
            Ok(KitFiles {
                library: stem(&liberty),
                libertys: vec![liberty.clone()],
                sclibs: vec![sclib],
                dont_use: lib.dont_use.clone(),
                synth_dont_use: lib.dont_use.clone(),
                buffering: BufferingKit {
                    reference: Some(reference(&liberty, lib, kit.cap_unit_pf())?),
                    tap: Some(tap_kit(&text, kit)?),
                    ..BufferingKit::new(
                        "sky130_hd",
                        &lib.buffers,
                        lib.site.as_deref(),
                        IoLayers::of(
                            "sky130_hd",
                            &lib.io_layers_horizontal,
                            &lib.io_layers_vertical,
                        )?,
                        crate::place_eval::flow_wire(&text, kit)?,
                        lib.place_density,
                    )?
                },
            })
        }
        Kit::Asap7 | Kit::Asap7Mvt => {
            let e = entry(&text, kit.entry_name())?;
            let dir = env_dir("SC_ASAP7")?;
            if e.liberty.is_empty() {
                bail!("{CONFIG}: kit `{}` has no Liberty file", kit.entry_name());
            }
            let tech = dir.join(&e.tech_lef);
            let cells: Vec<PathBuf> = e.cell_lefs.iter().map(|c| dir.join(c)).collect();
            let libertys: Vec<PathBuf> = e.liberty.iter().map(|l| dir.join(l)).collect();
            let sclibs = vec![build_kit(
                root,
                match kit {
                    Kit::Asap7Mvt => "asap7sc7p5t_mvt_tt",
                    _ => "asap7sc7p5t_rvt_tt",
                },
                &libertys,
                &tech,
                &cells,
                (&e.layer_rc, &e.via_rc, &e.vt_classes),
                sc,
            )?];
            Ok(KitFiles {
                library: libertys
                    .iter()
                    .map(|l| stem(l))
                    .collect::<Vec<_>>()
                    .join("+"),
                libertys,
                sclibs,
                buffering: BufferingKit {
                    tap: Some(tap_kit(&text, kit)?),
                    ..BufferingKit::new(
                        "asap7",
                        &e.buffers,
                        e.site.as_deref(),
                        IoLayers::of("asap7", &e.io_layers_horizontal, &e.io_layers_vertical)?,
                        crate::place_eval::WireRc::of("kit `asap7`", e.wire_signal, e.wire_clock)?,
                        e.place_density,
                    )?
                },
                synth_dont_use: synth_dont_use(&e)?,
                dont_use: e.dont_use,
            })
        }
    }
}

/// The reference cells of a library entry, with the load read from its Liberty file: `fanout`
/// times the capacitance of the input pin of the reference inverter, in the capacitance unit of
/// the kit (`kit_cap_pf` pF). The unit of the file is read from its `capacitive_load_unit`.
fn reference(
    liberty: &Path,
    lib: &crate::ref_synth::Library,
    kit_cap_pf: f64,
) -> Result<Reference> {
    let r = lib
        .reference
        .as_ref()
        .with_context(|| format!("{CONFIG}: library `sky130_hd` has no `reference`"))?;
    let bytes = std::fs::read(liberty).with_context(|| liberty.display().to_string())?;
    let (l, _) = sc_liberty::read(&bytes, &liberty.display().to_string())
        .map_err(|d| anyhow::anyhow!("{}: {d:?}", liberty.display()))?;
    let unit = l
        .capacitive_load_unit
        .as_ref()
        .with_context(|| format!("{}: no capacitive_load_unit", liberty.display()))?;
    let (n, name) = &unit.value;
    let per_unit_pf = n.value
        * match name.to_ascii_lowercase().as_str() {
            "pf" => 1.0,
            "ff" => 0.001,
            other => bail!(
                "{}: capacitive_load_unit {other} is not known",
                liberty.display()
            ),
        };
    let cell = l
        .cells
        .iter()
        .find(|c| c.name == r.cell)
        .with_context(|| format!("{}: no cell {}", liberty.display(), r.cell))?;
    let cap = cell
        .pins
        .iter()
        .find(|p| p.name == r.input_pin)
        .and_then(|p| p.capacitance.as_ref())
        .with_context(|| {
            format!(
                "{}: no capacitance of {} {}",
                liberty.display(),
                r.cell,
                r.input_pin
            )
        })?
        .value;
    Ok(Reference {
        driving_cell: r.cell.clone(),
        driving_pin: r.output_pin.clone(),
        input_pin: r.input_pin.clone(),
        fanout: r.fanout,
        load: f64::from(r.fanout) * cap * per_unit_pf / kit_cap_pf,
    })
}

/// The `siliconcraft lib build` arguments of the wire RC of `kit`, for a library that joins the kit library:
/// the libraries of a set have equal layers.
pub(crate) fn rc_args(text: &str, kit: Kit) -> Result<Vec<String>> {
    let mut args = Vec::new();
    if kit == Kit::Sky130 {
        // The kit library takes the via resistance of the platform (`build_sclib_of`).
        args.extend(crate::ref_designs::via_rc_args(text)?);
    }
    if kit != Kit::Sky130 {
        let e = entry(text, kit.entry_name())?;
        args.extend(["--layer-rc".into(), serde_json::to_string(&e.layer_rc)?]);
        args.extend(["--via-rc".into(), serde_json::to_string(&e.via_rc)?]);
    }
    Ok(args)
}

/// The wire RC of [`rc_args`] as the [`sc_libbuild::TechRc`] of an in-process build
/// (`sc_libbuild::build_files_multi`), so a library built here has the layers of the kit library.
///
/// # Errors
/// The kit data of `text` is missing or a row does not read.
pub(crate) fn tech_rc(text: &str, kit: Kit) -> Result<sc_libbuild::TechRc> {
    #[derive(serde::Deserialize)]
    struct Via {
        layer: String,
        resistance_kohm: f64,
    }
    #[derive(serde::Deserialize)]
    struct LayerRow {
        layer: String,
        resistance_kohm_per_um: f64,
        capacitance_ff_per_um: f64,
    }
    let mut rc = sc_libbuild::TechRc::default();
    let args = rc_args(text, kit)?;
    for pair in args.chunks(2) {
        match pair {
            [flag, json] if flag == "--via-rc" => {
                let rows: Vec<Via> = serde_json::from_str(json)?;
                rc.vias.extend(rows.into_iter().map(|v| sc_libbuild::ViaRc {
                    layer: v.layer,
                    resistance_kohm: v.resistance_kohm,
                }));
            }
            [flag, json] if flag == "--layer-rc" => {
                let rows: Vec<LayerRow> = serde_json::from_str(json)?;
                rc.layers
                    .extend(rows.into_iter().map(|l| sc_libbuild::LayerRc {
                        layer: l.layer,
                        resistance_kohm_per_um: l.resistance_kohm_per_um,
                        capacitance_ff_per_um: l.capacitance_ff_per_um,
                    }));
            }
            other => anyhow::bail!("unexpected wire RC arguments {other:?}"),
        }
    }
    Ok(rc)
}

/// The ASAP7 library of the three Vt classes built from the `_ccs_` Liberty files of
/// `SC_ASAP7_CCS` (the files of `[kit.asap7_mvt]` with `_nldm_` replaced by `_ccs_`; the LEF files,
/// the Vt classes and the wire RC are the kit's; it holds the RVT cells of `[kit.asap7]` too), in
/// this process, as `out/designs/asap7sc7p5t_mvt_tt_ccs.sclib`. The NLDM tables of those files
/// are those of the NLDM files, so the library differs by the current waveforms only.
///
/// # Errors
/// `SC_ASAP7` or `SC_ASAP7_CCS` is not set, a file is missing or the build fails.
pub(crate) fn asap7_ccs_sclib(root: &Path) -> Result<PathBuf> {
    let text = std::fs::read_to_string(root.join(CONFIG)).with_context(|| CONFIG.to_owned())?;
    let e = entry(&text, Kit::Asap7Mvt.entry_name())?;
    let base = env_dir("SC_ASAP7")?;
    let ccs = env_dir("SC_ASAP7_CCS")?;
    let libertys: Vec<PathBuf> = e
        .liberty
        .iter()
        .map(|l| {
            if !l.contains("_nldm_") {
                bail!("{CONFIG}: `{l}` has no `_nldm_` to replace by `_ccs_`");
            }
            Ok(ccs.join(l.replace("_nldm_", "_ccs_")))
        })
        .collect::<Result<_>>()?;
    let (first, more) = libertys.split_first().context("no Liberty file")?;
    let cells: Vec<PathBuf> = e.cell_lefs.iter().map(|c| base.join(c)).collect();
    let dir = root.join("out/designs");
    std::fs::create_dir_all(&dir)?;
    let out = dir.join("asap7sc7p5t_mvt_tt_ccs.sclib");
    sc_libbuild::build_files_multi(
        first,
        more,
        &base.join(&e.tech_lef),
        &cells,
        &out,
        &sc_libbuild::FitKnobs::default(),
        &tech_rc(&text, Kit::Asap7Mvt)?,
        &e.vt_classes,
        env!("CARGO_PKG_VERSION"),
    )
    .map_err(|d| {
        anyhow::anyhow!(
            "building {}: {}",
            out.display(),
            d.iter()
                .map(|d| format!("{} {}", d.code().as_str(), d.message))
                .collect::<Vec<_>>()
                .join("; ")
        )
    })?;
    Ok(out)
}

/// `siliconcraft lib build` of the Liberty files of a kit (the first as `--liberty`, the others as
/// `--extra-liberty`, one library) with its LEF files into `out/designs/<name>.sclib`.
fn build_kit(
    root: &Path,
    name: &str,
    libertys: &[PathBuf],
    tech: &Path,
    cells: &[PathBuf],
    (layer_rc, via_rc, vt_classes): (&[LayerRcRow], &[ViaRcRow], &[String]),
    sc: &Path,
) -> Result<PathBuf> {
    let dir = root.join("out/designs");
    std::fs::create_dir_all(&dir)?;
    let out = dir.join(format!("{name}.sclib"));
    let (first, more) = libertys.split_first().context("no Liberty file")?;
    if out.exists() {
        std::fs::remove_file(&out)?;
    }
    let mut args: Vec<String> = vec![
        "lib".into(),
        "build".into(),
        "--liberty".into(),
        first.display().to_string(),
    ];
    if !more.is_empty() {
        args.push("--extra-liberty".into());
        args.extend(more.iter().map(|p| p.display().to_string()));
    }
    args.extend([
        "--tech-lef".into(),
        tech.display().to_string(),
        "--cell-lefs".into(),
    ]);
    args.extend(cells.iter().map(|p| p.display().to_string()));
    // The technology file has no layer RC; the rows of the kit entry are the parameters.
    if !layer_rc.is_empty() {
        args.extend(["--layer-rc".into(), serde_json::to_string(layer_rc)?]);
    }
    if !vt_classes.is_empty() {
        args.push("--vt-classes".into());
        args.extend(vt_classes.iter().cloned());
    }
    if !via_rc.is_empty() {
        args.extend(["--via-rc".into(), serde_json::to_string(via_rc)?]);
    }
    args.extend(["--out".into(), out.display().to_string()]);
    crate::ref_designs::sc(sc, &args)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A library that joins the kit library has the layers of the kit library, whose cut
    /// layers carry the via resistance of the config: both builds get the same arguments.
    #[test]
    fn a_macro_view_gets_the_via_rc_of_the_kit_library() {
        let text = std::fs::read_to_string(crate::workspace_root().join(CONFIG)).unwrap();
        let args = rc_args(&text, Kit::Sky130).unwrap();
        assert_eq!(args, crate::ref_designs::via_rc_args(&text).unwrap());
        assert_eq!(args.first().map(String::as_str), Some("--via-rc"));
    }

    /// The in-process builds (the stub views and the I/O cells of rtl-bench) get the same wire
    /// RC as the `siliconcraft lib build` of the kit library: every via row, and the layer rows on ASAP7.
    #[test]
    fn an_in_process_build_gets_the_wire_rc_of_the_kit_library() {
        let text = std::fs::read_to_string(crate::workspace_root().join(CONFIG)).unwrap();
        let sky = tech_rc(&text, Kit::Sky130).unwrap();
        let rows: Vec<serde_json::Value> =
            serde_json::from_str(&rc_args(&text, Kit::Sky130).unwrap()[1]).unwrap();
        assert_eq!(sky.vias.len(), rows.len());
        assert!(!sky.vias.is_empty() && sky.layers.is_empty());
        assert_eq!(sky.vias[0].layer, rows[0]["layer"].as_str().unwrap());
        assert_eq!(
            sky.vias[0].resistance_kohm,
            rows[0]["resistance_kohm"].as_f64().unwrap()
        );
        let asap7 = tech_rc(&text, Kit::Asap7).unwrap();
        assert!(!asap7.layers.is_empty() && !asap7.vias.is_empty());
    }

    #[test]
    fn the_targets_and_units_follow_the_kit() {
        assert_eq!(Kit::Sky130.target(), "sc-synth-sky130");
        assert_eq!(Kit::Asap7.target(), "sc-synth-asap7");
        assert_eq!(Kit::Asap7.equiv_target(), "sc-synth-equiv-asap7");
        assert!((Kit::Asap7.time_unit_ns() - 0.001).abs() < 1e-15);
        assert!((Kit::Asap7.cap_unit_pf() - 0.001).abs() < 1e-15);
        assert!((Kit::Sky130.cap_unit_pf() - 1.0).abs() < 1e-15);
    }

    #[test]
    fn the_sky130_reference_load_is_four_input_capacitances_of_the_inverter() {
        let text = std::fs::read_to_string(crate::xtask_dir().join("..").join(CONFIG)).unwrap();
        let cfg: Config = toml::from_str(&text).unwrap();
        let lib = &cfg.library["sky130_hd"];
        let file = sc_testdata::sky130_hd().join(&lib.liberty);
        let r = reference(&file, lib, Kit::Sky130.cap_unit_pf()).unwrap();
        assert_eq!(r.driving_cell, "sky130_fd_sc_hd__inv_1");
        assert_eq!((r.driving_pin.as_str(), r.input_pin.as_str()), ("Y", "A"));
        assert_eq!(r.fanout, 4);
        // inv_1 pin A is 0.002302 pF in the Liberty file.
        assert!((r.load - 4.0 * 0.002_302).abs() < 1e-12, "{}", r.load);
        // The same load in fF is 1000 times the number.
        let ff = reference(&file, lib, 0.001).unwrap();
        assert!((ff.load / r.load - 1000.0).abs() < 1e-6);
    }

    #[test]
    fn the_sky130_library_has_its_buffering_knobs() {
        let text = std::fs::read_to_string(crate::xtask_dir().join("..").join(CONFIG)).unwrap();
        let cfg: Config = toml::from_str(&text).unwrap();
        let lib = &cfg.library["sky130_hd"];
        let c = BufferingKit::new(
            "sky130_hd",
            &lib.buffers,
            lib.site.as_deref(),
            IoLayers::of(
                "sky130_hd",
                &lib.io_layers_horizontal,
                &lib.io_layers_vertical,
            )
            .unwrap(),
            crate::place_eval::flow_wire(&text, Kit::Sky130).unwrap(),
            lib.place_density,
        )
        .unwrap();
        // The reference layers (`IO_PLACER_H = met3`, `IO_PLACER_V = met2`) and met4, free of the
        // power grid at the die edge.
        assert_eq!(c.site.as_str(), "unithd");
        assert_eq!(
            (
                c.io_layers.horizontal.as_slice(),
                c.io_layers.vertical.as_slice()
            ),
            (
                &["met3".to_owned()][..],
                &["met2".to_owned(), "met4".to_owned()][..]
            )
        );
        assert_eq!(c.buffers.len(), 7);
        let sets = c.sets().unwrap();
        assert_eq!(
            sets[1],
            r#"opt.buffers=["sky130_fd_sc_hd__buf_1","sky130_fd_sc_hd__buf_2","sky130_fd_sc_hd__buf_4","sky130_fd_sc_hd__buf_6","sky130_fd_sc_hd__buf_8","sky130_fd_sc_hd__buf_12","sky130_fd_sc_hd__buf_16"]"#
        );
        assert_eq!(sets[3], r#"synth.wire.site=["unithd"]"#);
        assert_eq!(c.place_density, 0.6);
        let plain = c.sets_without_density().unwrap();
        assert!(
            plain.iter().all(|a| !a.contains("target_density")),
            "{plain:?}"
        );
        assert_eq!(sets[..plain.len()], plain[..]);
        assert_eq!(sets.last().unwrap(), "place.global.target_density=0.6");
        assert_eq!(sets[5], r#"synth.wire.io_layers_horizontal=["met3"]"#);
        assert_eq!(sets[7], r#"synth.wire.io_layers_vertical=["met2","met4"]"#);
        // The wire RC of the flow: the setRC of the reference platform (met1 for signal nets,
        // met3 for the clock), never the mean of the tech LEF, with the signal capacitance
        // calibrated to routed extraction (`flow_wire_signal`).
        assert_eq!(
            &sets[8..16],
            [
                "--set",
                "wire.signal_r_kohm_per_um=0.00120565",
                "--set",
                "wire.signal_c_ff_per_um=0.224",
                "--set",
                "wire.clock_r_kohm_per_um=0.000166281",
                "--set",
                "wire.clock_c_ff_per_um=0.214962",
            ]
        );
        assert!(
            sets.iter()
                .all(|s| !s.starts_with("wire.signal_layer_range"))
        );
        assert_eq!(sets.len(), 18, "{sets:?}");
        // With the tap cells of the kit the trial floorplan has them too, as in the corpus
        // placement flow; sky130 has no end cap.
        let c = BufferingKit {
            tap: Some(tap_kit(&text, Kit::Sky130).unwrap()),
            ..c
        };
        let sets = c.sets().unwrap();
        assert_eq!(
            &sets[16..20],
            [
                "--set",
                r#"synth.wire.tap_master=["sky130_fd_sc_hd__tapvpwrvgnd_1"]"#,
                "--set",
                "synth.wire.tap_distance_um=14.0",
            ]
        );
        let text_a = text.clone();
        let a = BufferingKit {
            tap: Some(tap_kit(&text_a, Kit::Asap7).unwrap()),
            ..c
        };
        let sets = a.sets().unwrap();
        assert_eq!(
            &sets[18..22],
            [
                "--set",
                "synth.wire.tap_distance_um=25.0",
                "--set",
                r#"synth.wire.tap_endcap_master=["TAPCELL_ASAP7_75t_R"]"#,
            ]
        );
    }

    #[test]
    fn a_kit_without_buffering_data_is_refused() {
        let l = || IoLayers::of("k", &["h".into()], &["v".into()]).unwrap();
        let row = WireRcRow {
            resistance_kohm_per_um: 0.001,
            capacitance_ff_per_um: 0.2,
        };
        let w = || crate::place_eval::WireRc::of("kit `k`", Some(row), Some(row)).unwrap();
        let err = BufferingKit::new("k", &[], Some("s"), l(), w(), Some(0.5)).unwrap_err();
        assert!(format!("{err}").contains("no `buffers`"), "{err}");
        let err = BufferingKit::new("k", &["b".into()], None, l(), w(), Some(0.5)).unwrap_err();
        assert!(format!("{err}").contains("no `site`"), "{err}");
        let err = BufferingKit::new("k", &["b".into()], Some("s"), l(), w(), None).unwrap_err();
        assert!(format!("{err}").contains("no `place_density`"), "{err}");
        let err =
            BufferingKit::new("k", &["b".into()], Some("s"), l(), w(), Some(1.5)).unwrap_err();
        assert!(
            format!("{err}").contains("`place_density` outside (0, 1]"),
            "{err}"
        );
        let err = crate::place_eval::WireRc::of("kit `k`", None, Some(row)).unwrap_err();
        assert!(
            format!("{err}").contains("kit `k` has no `wire_signal`"),
            "{err}"
        );
        let err = crate::place_eval::WireRc::of("kit `k`", Some(row), None).unwrap_err();
        assert!(
            format!("{err}").contains("kit `k` has no `wire_clock`"),
            "{err}"
        );
        let err = IoLayers::of("k", &[], &["v".into()]).unwrap_err();
        assert!(
            format!("{err}").contains("no `io_layers_horizontal`"),
            "{err}"
        );
        let err = IoLayers::of("k", &["h".into()], &[]).unwrap_err();
        assert!(
            format!("{err}").contains("no `io_layers_vertical`"),
            "{err}"
        );
    }

    #[test]
    fn the_track_rules_are_those_of_the_platform_scripts() {
        let root = crate::xtask_dir().join("..");
        assert_eq!(track_rules(&root, Kit::Sky130).unwrap().len(), 0);
        let t = track_rules(&root, Kit::Asap7).unwrap();
        // make_tracks.tcl of the asap7 platform: 16 lines, seven of them for `M2`.
        assert_eq!(t.len(), 16);
        assert_eq!(t.iter().filter(|r| r.layer == "M2").count(), 7);
        let m4 = t.iter().find(|r| r.layer == "M4").unwrap();
        assert_eq!(
            (m4.x_offset_um, m4.x_pitch_um, m4.y_offset_um, m4.y_pitch_um),
            (0.009, 0.036, 0.012, 0.048)
        );
        assert_eq!(t[0].layer, "Pad");
        assert_eq!(t[15].layer, "M1");
    }

    #[test]
    fn the_timer_error_of_a_kit_is_read_and_a_missing_or_bad_value_is_an_error() {
        let text = std::fs::read_to_string(crate::xtask_dir().join("..").join(CONFIG)).unwrap();
        let row = text
            .lines()
            .find(|l| l.starts_with("datapath_timer_error_ps = "))
            .unwrap()
            .to_owned();
        let with = |r: &str| text.replace(&row, r);
        assert_eq!(
            datapath_timer_error_ps(&with("datapath_timer_error_ps = 42.5"), Kit::Sky130).unwrap(),
            42.5
        );
        let e = datapath_timer_error_ps(&with(""), Kit::Sky130).unwrap_err();
        assert!(
            format!("{e}").contains("no `datapath_timer_error_ps`"),
            "{e}"
        );
        let e = datapath_timer_error_ps(&with("datapath_timer_error_ps = -1.0"), Kit::Sky130)
            .unwrap_err();
        assert!(format!("{e}").contains("below 0"), "{e}");
    }

    #[test]
    fn the_sky130_kit_value_is_the_default_of_the_knob_and_asap7_has_none_yet() {
        let text = std::fs::read_to_string(crate::xtask_dir().join("..").join(CONFIG)).unwrap();
        let ps = datapath_timer_error_ps(&text, Kit::Sky130).unwrap();
        let knob = sc_synth::DatapathKnobs::default().timer_error;
        assert_eq!(ps, knob);
        assert!(datapath_timer_error_ps(&text, Kit::Asap7).is_err());
    }

    #[test]
    fn the_asap7_entry_of_the_configuration_is_read() {
        let text = std::fs::read_to_string(crate::xtask_dir().join("..").join(CONFIG)).unwrap();
        let e = entry(&text, "asap7").unwrap();
        assert_eq!(e.liberty.len(), 5);
        assert!(e.liberty.iter().any(|l| l.contains("_SEQ_")));
        // The integrated clock gates stay usable: no pattern names them.
        assert!(e.dont_use.iter().all(|p| !p.starts_with("ICG")));
        assert!(entry(&text, "gt2n").is_err());
        let c = BufferingKit::new(
            "asap7",
            &e.buffers,
            e.site.as_deref(),
            IoLayers::of("asap7", &e.io_layers_horizontal, &e.io_layers_vertical).unwrap(),
            crate::place_eval::kit_wire(&text, Kit::Asap7).unwrap(),
            e.place_density,
        )
        .unwrap();
        // The reference layers (`IO_PLACER_H = M4`, `IO_PLACER_V = M5`) and M7, free of the
        // power grid at the die edge.
        assert_eq!(c.site.as_str(), "asap7sc7p5t");
        assert_eq!(
            (
                c.io_layers.horizontal.as_slice(),
                c.io_layers.vertical.as_slice()
            ),
            (
                &["M4".to_owned()][..],
                &["M5".to_owned(), "M7".to_owned()][..]
            )
        );
        assert!(
            c.buffers
                .iter()
                .all(|b| b.starts_with("BUFx") && b.ends_with("_ASAP7_75t_R"))
        );
        // The dont_use patterns keep none of the buffers out.
        assert!(
            c.buffers
                .iter()
                .all(|b| !b.contains("x1p") && !b.contains("xp"))
        );
        // The wire RC is that of setRC.tcl at 64939f3: nine metal layers, nine via layers.
        assert_eq!(e.layer_rc.len(), 9);
        assert_eq!(e.layer_rc[1].layer, "M2");
        assert_eq!(e.layer_rc[1].resistance_kohm_per_um, 2.97127E-02);
        assert_eq!(e.layer_rc[8].capacitance_ff_per_um, 9.28446E-02);
        assert_eq!(e.via_rc.len(), 9);
        assert_eq!(e.via_rc[8].resistance_kohm, 6.30E-03);
        assert_eq!(c.place_density, 0.7);
        assert_eq!(
            c.sets().unwrap().last().unwrap(),
            "place.global.target_density=0.7"
        );
        // The stage `buffer` takes the `set_wire_rc` estimate of the same file, as the sign-off timers do.
        let sets = c.sets().unwrap();
        assert_eq!(
            &sets[8..16],
            [
                "--set",
                "wire.signal_r_kohm_per_um=0.0265684",
                "--set",
                "wire.signal_c_ff_per_um=0.16579",
                "--set",
                "wire.clock_r_kohm_per_um=0.0214161",
                "--set",
                "wire.clock_c_ff_per_um=0.145426",
            ]
        );
        // The estimate is the `set_wire_rc` lines of the same file.
        let (signal, clock) = (e.wire_signal.unwrap(), e.wire_clock.unwrap());
        assert_eq!(signal.resistance_kohm_per_um, 2.65684E-02);
        assert_eq!(signal.capacitance_ff_per_um, 1.65790E-01);
        assert_eq!(clock.resistance_kohm_per_um, 2.14161E-02);
        assert_eq!(clock.capacitance_ff_per_um, 1.45426E-01);
    }

    #[test]
    fn the_kit_taps_are_those_of_the_reference_platform() {
        let text = std::fs::read_to_string(crate::xtask_dir().join("..").join(CONFIG)).unwrap();
        let s = tap_kit(&text, Kit::Sky130).unwrap();
        assert_eq!(s.master, "sky130_fd_sc_hd__tapvpwrvgnd_1");
        assert_eq!(s.distance_um, 14.0);
        assert_eq!(s.endcap_master, None);
        let a = tap_kit(&text, Kit::Asap7).unwrap();
        assert_eq!(a.master, "TAPCELL_ASAP7_75t_R");
        assert_eq!(a.distance_um, 25.0);
        assert_eq!(a.endcap_master.as_deref(), Some("TAPCELL_ASAP7_75t_R"));
        let p = a.params();
        assert_eq!(p["endcap_master"], "TAPCELL_ASAP7_75t_R");
        assert_eq!(s.params().get("endcap_master"), None);
    }

    #[test]
    fn the_macro_grid_of_asap7_is_the_strategy_for_blocks() {
        let text = std::fs::read_to_string(crate::xtask_dir().join("..").join(CONFIG)).unwrap();
        let k = pdn_kit(&text, Kit::Asap7).unwrap().unwrap();
        let strap = |p: &serde_json::Value, name: &str| {
            let s = p["patterns"]
                .as_array()
                .unwrap()
                .iter()
                .find(|s| s["name"] == name)
                .unwrap()
                .clone();
            (
                s["pitch_um"].as_f64(),
                s["offset_um"].as_f64(),
                s["width_um"].as_f64(),
            )
        };
        // BLOCKS_grid_strategy.tcl for a design with macros, the plain strategy without.
        let m = k.for_macros();
        assert_eq!(
            strap(&m.plan, "straps_m5"),
            (Some(2.16), Some(1.5), Some(0.12))
        );
        assert_eq!(
            strap(&m.plan, "straps_m6"),
            (Some(4.32), Some(1.504), Some(0.288))
        );
        assert_eq!(
            strap(&k.plan, "straps_m5"),
            (Some(5.4), Some(0.3), Some(0.12))
        );
        assert_eq!(
            strap(&k.plan, "straps_m6"),
            (Some(5.4), Some(0.513), Some(0.288))
        );
        // sky130 has no such table: its plan stays.
        let s = pdn_kit(&text, Kit::Sky130).unwrap().unwrap();
        assert_eq!(s.for_macros().plan, s.plan);
    }

    #[test]
    fn the_multi_vt_kit_is_the_rvt_kit_with_three_classes_of_files() {
        let text = std::fs::read_to_string(crate::xtask_dir().join("..").join(CONFIG)).unwrap();
        let rvt = entry(&text, "asap7").unwrap();
        let mvt = entry(&text, Kit::Asap7Mvt.entry_name()).unwrap();
        // One declared class for each Liberty file, in file order; the RVT kit declares none.
        assert_eq!(rvt.vt_classes, Vec::<String>::new());
        assert_eq!(mvt.vt_classes.len(), mvt.liberty.len());
        for (class, file) in mvt.vt_classes.iter().zip(&mvt.liberty) {
            let tag = match class.as_str() {
                "R" => "_RVT_",
                "L" => "_LVT_",
                "SL" => "_SLVT_",
                other => panic!("{other}"),
            };
            assert!(file.contains(tag), "{class} {file}");
        }
        assert_eq!(mvt.liberty.len(), 15);
        for class in ["RVT", "LVT", "SLVT"] {
            assert_eq!(
                mvt.liberty
                    .iter()
                    .filter(|l| l.contains(&format!("_{class}_")))
                    .count(),
                5,
                "{class}"
            );
        }
        assert_eq!(mvt.cell_lefs.len(), 3);
        // Everything else is the RVT kit's, so its numbers move only by the library.
        assert_eq!(mvt.dont_use, rvt.dont_use);
        // The buffers are those of the RVT kit in each of the three classes, so that a Vt move
        // finds two classes among them.
        for class in ["R", "L", "SL"] {
            let of_class: Vec<String> = mvt
                .buffers
                .iter()
                .filter(|b| b.ends_with(&format!("_75t_{class}")))
                .map(|b| b.replace(&format!("_75t_{class}"), "_75t_R"))
                .collect();
            assert_eq!(of_class, rvt.buffers, "{class}");
        }
        assert_eq!(mvt.buffers.len(), 3 * rvt.buffers.len());
        // Synthesis maps to R only; the repair steps keep the base list.
        assert_eq!(mvt.synth_vt_classes, ["R"]);
        let list = synth_dont_use(&mvt).unwrap();
        assert_eq!(list[..mvt.dont_use.len()], mvt.dont_use[..]);
        assert_eq!(list[mvt.dont_use.len()..], ["*_75t_L", "*_75t_SL"]);
        assert_eq!(synth_dont_use(&rvt).unwrap(), rvt.dont_use);
        assert_eq!(mvt.tracks, rvt.tracks);
        assert_eq!(mvt.layer_rc.len(), rvt.layer_rc.len());
        assert_eq!(mvt.cts_cells, rvt.cts_cells);
        assert_eq!(mvt.place_density, rvt.place_density);
        assert_eq!(Kit::Asap7Mvt.technology(), "asap7");
        // The timer error of the arithmetic regions is the RVT kit's (the entry extends it):
        // the RVT kit has none yet, so both are refused, each naming its own kit.
        let rvt_err = datapath_timer_error_ps(&text, Kit::Asap7)
            .unwrap_err()
            .to_string();
        let mvt_err = datapath_timer_error_ps(&text, Kit::Asap7Mvt)
            .unwrap_err()
            .to_string();
        assert!(
            rvt_err.contains("kit `asap7` has no `datapath_timer_error_ps`"),
            "{rvt_err}"
        );
        assert!(
            mvt_err.contains("kit `asap7_mvt` has no `datapath_timer_error_ps`"),
            "{mvt_err}"
        );
        // A kit that extends a kit that extends another is refused.
        let bad = format!("{text}\n[kit.asap7_two]\nextends = \"asap7_mvt\"\n");
        let e = entry(&bad, "asap7_two").unwrap_err().to_string();
        assert!(e.contains("extends another kit"), "{e}");
    }

    #[test]
    fn synth_vt_classes_are_checked_against_the_declared_classes() {
        let text = std::fs::read_to_string(crate::xtask_dir().join("..").join(CONFIG)).unwrap();
        let mut e = entry(&text, Kit::Asap7Mvt.entry_name()).unwrap();
        e.synth_vt_classes = vec!["XL".into()];
        let m = synth_dont_use(&e).unwrap_err().to_string();
        assert!(
            m.contains("names `XL`, which `vt_classes` does not declare"),
            "{m}"
        );
        e.synth_vt_classes = vec!["R".into(), "L".into()];
        let list = synth_dont_use(&e).unwrap();
        assert_eq!(list.last().map(String::as_str), Some("*_75t_SL"));
        assert!(!list.iter().any(|p| p == "*_75t_L"), "{list:?}");
        e.vt_cell_pattern = None;
        let m = synth_dont_use(&e).unwrap_err().to_string();
        assert!(m.contains("needs a `vt_cell_pattern`"), "{m}");
    }

    #[test]
    fn a_kit_without_tap_data_is_refused() {
        let e = TapKit::of("k", None, Some(1.0), None).unwrap_err();
        assert!(format!("{e}").contains("no `tap_master`"), "{e}");
        let e = TapKit::of("k", Some("t"), None, None).unwrap_err();
        assert!(format!("{e}").contains("no `tap_distance_um`"), "{e}");
        let e = TapKit::of("k", Some("t"), Some(0.0), None).unwrap_err();
        assert!(format!("{e}").contains("not above 0"), "{e}");
    }
}
