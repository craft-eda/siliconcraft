//! The technology kits of `bench corpus synth`: sky130 HD and ASAP7.
//!
//! A kit is the Liberty files, the compiled library built from all of them with the LEF files
//! of the kit (`sc lib build`, one library in `out/designs/`), the `dont_use` list of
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
}

impl Kit {
    /// The target of a synthesis sweep.
    pub(crate) fn target(self) -> &'static str {
        match self {
            Kit::Sky130 => "sc-synth-sky130",
            Kit::Asap7 => "sc-synth-asap7",
        }
    }

    /// The target of a sweep that also checks each netlist (`--equiv`).
    pub(crate) fn equiv_target(self) -> &'static str {
        match self {
            Kit::Sky130 => "sc-synth-equiv-sky130",
            Kit::Asap7 => "sc-synth-equiv-asap7",
        }
    }

    /// The time unit of the Liberty files, in ns: the unit `OpenSTA` reports in and the unit
    /// in which the constraint file is read.
    pub(crate) fn time_unit_ns(self) -> f64 {
        match self {
            Kit::Sky130 => 1.0,
            Kit::Asap7 => 0.001,
        }
    }

    /// The capacitance unit of the Liberty files, in pF: the unit in which the constraint file is
    /// read (`capacitive_load_unit`: 1 pF for sky130 HD, 1 fF for ASAP7).
    pub(crate) fn cap_unit_pf(self) -> f64 {
        match self {
            Kit::Sky130 => 1.0,
            Kit::Asap7 => 0.001,
        }
    }
}

/// The ASAP7 entry of `bench/reference/synth.toml` (`[kit.asap7]`).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct KitEntry {
    /// The Liberty files, relative to the kit folder, in load order.
    pub liberty: Vec<String>,
    pub tech_lef: String,
    pub cell_lefs: Vec<String>,
    pub dont_use: Vec<String>,
    /// The buffers of stage C (`opt.buffers`).
    #[serde(default)]
    pub buffers: Vec<String>,
    /// The row site of the trial placement of stage C (`synth.wire.site`).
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
        Kit::Asap7 => {
            let text =
                std::fs::read_to_string(root.join(CONFIG)).with_context(|| CONFIG.to_owned())?;
            let e = entry(&text, "asap7")?;
            if e.tracks.is_empty() {
                bail!("{CONFIG}: kit `asap7` has no `tracks`");
            }
            Ok(e.tracks)
        }
    }
}

/// A wire estimate of `bench/reference/synth.toml`: kOhm and fF per um.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize, serde::Serialize)]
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
#[derive(Debug, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ViaRcRow {
    pub layer: String,
    pub resistance_kohm: f64,
}

#[derive(Debug, Deserialize)]
struct KitTable {
    #[serde(default)]
    kit: BTreeMap<String, KitEntry>,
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
        })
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
        }
        Kit::Asap7 => {
            let e = entry(text, "asap7")?;
            TapKit::of(
                "asap7",
                e.tap_master.as_deref(),
                e.tap_distance_um,
                e.tap_endcap_master.as_deref(),
            )
        }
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
        Kit::Asap7 => {
            let e = entry(text, "asap7")?;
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

/// The routing grid of `kit` in the text of the configuration (`route_tile_um`,
/// `route_min_layer`, `route_max_layer`); none when the kit lists no `route_tile_um`. A tile not
/// above 0, or a tile without both layers, is an error.
pub(crate) fn route_kit(text: &str, kit: Kit) -> Result<Option<crate::place_eval::RouteGrid>> {
    let (name, tile, lo, hi) = match kit {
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
            )
        }
        Kit::Asap7 => {
            let e = entry(text, "asap7")?;
            (
                "asap7",
                e.route_tile_um,
                e.route_min_layer,
                e.route_max_layer,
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
    }))
}

/// The knobs of stage C that depend on the kit: the buffers it may insert, the site and the
/// I/O pin layers of its trial placement, and the routing layers of the wire estimate of signal
/// nets.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct StageCKit {
    pub buffers: Vec<String>,
    pub site: String,
    pub io_layers: IoLayers,
    /// `wire.signal_layer_range`: none (every routing layer, the knob is not set) or the
    /// lowest and the highest layer.
    pub signal_layer_range: Vec<String>,
    /// The driving cell and the load that replace those of the corpus constraint files; none:
    /// the files are read as written (ASAP7).
    pub reference: Option<Reference>,
}

impl StageCKit {
    /// The kit data of the configuration; a missing field is an error (no silent default).
    pub(crate) fn new(
        kit: &str,
        buffers: &[String],
        site: Option<&str>,
        io_layers: IoLayers,
    ) -> Result<StageCKit> {
        let miss = |what: &str| anyhow::anyhow!("{CONFIG}: kit `{kit}` has no {what} for stage C");
        if buffers.is_empty() {
            return Err(miss("`buffers`"));
        }
        Ok(StageCKit {
            buffers: buffers.to_vec(),
            site: site.ok_or_else(|| miss("`site`"))?.to_owned(),
            io_layers,
            signal_layer_range: Vec::new(),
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

    /// The `--set` arguments of the knobs; `wire.signal_layer_range` only when the kit names a
    /// range.
    pub(crate) fn sets(&self) -> Result<Vec<String>> {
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
        if !self.signal_layer_range.is_empty() {
            out.extend(one(
                "wire.signal_layer_range",
                serde_json::to_string(&self.signal_layer_range)?,
            ));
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
    pub stage_c: StageCKit,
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
    t.kit
        .into_iter()
        .find(|(k, _)| k == name)
        .map(|(_, e)| e)
        .with_context(|| format!("{CONFIG}: no kit `{name}`"))
}

/// Builds the compiled libraries of `kit` with `sc` and returns its files.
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
                stage_c: StageCKit {
                    reference: Some(reference(&liberty, lib, kit.cap_unit_pf())?),
                    ..StageCKit::new(
                        "sky130_hd",
                        &lib.buffers,
                        lib.site.as_deref(),
                        IoLayers::of(
                            "sky130_hd",
                            &lib.io_layers_horizontal,
                            &lib.io_layers_vertical,
                        )?,
                    )?
                },
            })
        }
        Kit::Asap7 => {
            let dir = env_dir("SC_ASAP7")?;
            let e = entry(&text, "asap7")?;
            if e.liberty.is_empty() {
                bail!("{CONFIG}: kit `asap7` has no Liberty file");
            }
            let tech = dir.join(&e.tech_lef);
            let cells: Vec<PathBuf> = e.cell_lefs.iter().map(|c| dir.join(c)).collect();
            let libertys: Vec<PathBuf> = e.liberty.iter().map(|l| dir.join(l)).collect();
            let sclibs = vec![build_kit(
                root,
                "asap7sc7p5t_rvt_tt",
                &libertys,
                &tech,
                &cells,
                (&e.layer_rc, &e.via_rc),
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
                stage_c: StageCKit {
                    signal_layer_range: rc_range(&e.layer_rc, &routing_stack(&tech)?)?,
                    ..StageCKit::new(
                        "asap7",
                        &e.buffers,
                        e.site.as_deref(),
                        IoLayers::of("asap7", &e.io_layers_horizontal, &e.io_layers_vertical)?,
                    )?
                },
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
    let (l, _) = sc_io::liberty::read(&bytes, &liberty.display().to_string())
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

/// The routing layers of the tech LEF `path`, from the lowest, as the timer orders them.
fn routing_stack(path: &Path) -> Result<Vec<String>> {
    let name = path.display().to_string();
    let bytes = std::fs::read(path).with_context(|| name.clone())?;
    let (lef, _) = sc_io::lef::read(&bytes, &name).map_err(|d| anyhow::anyhow!("{name}: {d:?}"))?;
    Ok(lef
        .layers
        .into_iter()
        .filter(|l| l.kind == "ROUTING")
        .map(|l| l.name)
        .collect())
}

/// The routing layers of the wire estimate of a kit whose tech LEF has no layer RC: the lowest
/// and the highest routing layer of `stack` (the routing layers of the LEF, from the lowest)
/// that a `layer_rc` row names, so that every layer in use has the RC of a row and no layer
/// without one (above or below them) is in use. The order of the rows does not matter. None
/// for a kit without rows: every routing layer, whose RC the tech LEF gives.
///
/// # Errors
/// A row that names no routing layer of the stack, or a routing layer between the lowest and
/// the highest row that no row names.
fn rc_range(rows: &[LayerRcRow], stack: &[String]) -> Result<Vec<String>> {
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let mut at = Vec::with_capacity(rows.len());
    for r in rows {
        let i = stack.iter().position(|l| *l == r.layer).with_context(|| {
            format!(
                "{CONFIG}: `layer_rc` row `{}` is not a routing layer of the tech LEF (routing \
                 layers from the lowest: {})",
                r.layer,
                stack.join(", ")
            )
        })?;
        at.push(i);
    }
    let (lo, hi) = (
        at.iter().copied().min().unwrap_or(0),
        at.iter().copied().max().unwrap_or(0),
    );
    if let Some(gap) = (lo..=hi).find(|i| !at.contains(i)) {
        bail!(
            "{CONFIG}: routing layer `{}` is between `{}` and `{}` and has no `layer_rc` row",
            stack[gap],
            stack[lo],
            stack[hi]
        );
    }
    Ok(vec![stack[lo].clone(), stack[hi].clone()])
}

/// `sc lib build` of the Liberty files of a kit (the first as `--liberty`, the others as
/// `--extra-liberty`, one library) with its LEF files into `out/designs/<name>.sclib`.
fn build_kit(
    root: &Path,
    name: &str,
    libertys: &[PathBuf],
    tech: &Path,
    cells: &[PathBuf],
    (layer_rc, via_rc): (&[LayerRcRow], &[ViaRcRow]),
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
        let file = sc_io::testdata::sky130_hd().join(&lib.liberty);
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
    fn the_sky130_library_has_its_stage_c_knobs() {
        let text = std::fs::read_to_string(crate::xtask_dir().join("..").join(CONFIG)).unwrap();
        let cfg: Config = toml::from_str(&text).unwrap();
        let lib = &cfg.library["sky130_hd"];
        let c = StageCKit::new(
            "sky130_hd",
            &lib.buffers,
            lib.site.as_deref(),
            IoLayers::of(
                "sky130_hd",
                &lib.io_layers_horizontal,
                &lib.io_layers_vertical,
            )
            .unwrap(),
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
        assert_eq!(sets[5], r#"synth.wire.io_layers_horizontal=["met3"]"#);
        assert_eq!(sets[7], r#"synth.wire.io_layers_vertical=["met2","met4"]"#);
        // The tech LEF gives the RC of every routing layer: no range, every layer in use.
        assert_eq!(c.signal_layer_range, Vec::<String>::new());
        assert_eq!(sets.len(), 8, "{sets:?}");
    }

    #[test]
    fn a_kit_without_stage_c_data_is_refused() {
        let l = || IoLayers::of("k", &["h".into()], &["v".into()]).unwrap();
        let err = StageCKit::new("k", &[], Some("s"), l()).unwrap_err();
        assert!(format!("{err}").contains("no `buffers`"), "{err}");
        let err = StageCKit::new("k", &["b".into()], None, l()).unwrap_err();
        assert!(format!("{err}").contains("no `site`"), "{err}");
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
    fn the_asap7_entry_of_the_configuration_is_read() {
        let text = std::fs::read_to_string(crate::xtask_dir().join("..").join(CONFIG)).unwrap();
        let e = entry(&text, "asap7").unwrap();
        assert_eq!(e.liberty.len(), 5);
        assert!(e.liberty.iter().any(|l| l.contains("_SEQ_")));
        // The integrated clock gates stay usable: no pattern names them.
        assert!(e.dont_use.iter().all(|p| !p.starts_with("ICG")));
        assert!(entry(&text, "gt2n").is_err());
        let c = StageCKit::new(
            "asap7",
            &e.buffers,
            e.site.as_deref(),
            IoLayers::of("asap7", &e.io_layers_horizontal, &e.io_layers_vertical).unwrap(),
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
        // The range of the wire estimate is that of the RC rows: M1 to M9, so `Pad` is not in
        // use.
        // The real tech LEF: ten routing layers, `M1` to `M9` and `Pad`.
        let stack = routing_stack(&sc_io::testdata::asap7().join(&e.tech_lef)).unwrap();
        assert_eq!(stack.len(), 10);
        assert_eq!(stack.last().map(String::as_str), Some("Pad"));
        let range = rc_range(&e.layer_rc, &stack).unwrap();
        assert_eq!(range, ["M1", "M9"]);
        let c = StageCKit {
            signal_layer_range: range,
            ..c
        };
        let sets = c.sets().unwrap();
        assert_eq!(
            &sets[8..],
            ["--set", r#"wire.signal_layer_range=["M1","M9"]"#]
        );
        assert_eq!(rc_range(&[], &stack).unwrap(), Vec::<String>::new());
        // The estimate is the `set_wire_rc` lines of the same file.
        let (signal, clock) = (e.wire_signal.unwrap(), e.wire_clock.unwrap());
        assert_eq!(signal.resistance_kohm_per_um, 2.65684E-02);
        assert_eq!(signal.capacitance_ff_per_um, 1.65790E-01);
        assert_eq!(clock.resistance_kohm_per_um, 2.14161E-02);
        assert_eq!(clock.capacitance_ff_per_um, 1.45426E-01);
    }

    #[test]
    fn the_rc_range_follows_the_stack_order_and_refuses_gaps() {
        let stack: Vec<String> = ["M1", "M2", "M3", "Pad"]
            .iter()
            .map(|s| (*s).to_owned())
            .collect();
        let row = |l: &str| LayerRcRow {
            layer: l.to_owned(),
            resistance_kohm_per_um: 0.1,
            capacitance_ff_per_um: 0.1,
        };
        // The rows in reverse give the same range: the stack orders them.
        let rows = [row("M3"), row("M2"), row("M1")];
        assert_eq!(rc_range(&rows, &stack).unwrap(), ["M1", "M3"]);
        // A range may start above the lowest layer.
        assert_eq!(
            rc_range(&[row("M3"), row("M2")], &stack).unwrap(),
            ["M2", "M3"]
        );
        // A layer between two rows without a row of its own is refused.
        let err = rc_range(&[row("M1"), row("M3")], &stack).unwrap_err();
        assert!(
            format!("{err}")
                .contains("routing layer `M2` is between `M1` and `M3` and has no `layer_rc` row"),
            "{err}"
        );
        // A row that names no routing layer is refused.
        let err = rc_range(&[row("V1")], &stack).unwrap_err();
        assert!(
            format!("{err}").contains(
                "`layer_rc` row `V1` is not a routing layer of the tech LEF (routing layers from \
                 the lowest: M1, M2, M3, Pad)"
            ),
            "{err}"
        );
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
    fn a_kit_without_tap_data_is_refused() {
        let e = TapKit::of("k", None, Some(1.0), None).unwrap_err();
        assert!(format!("{e}").contains("no `tap_master`"), "{e}");
        let e = TapKit::of("k", Some("t"), None, None).unwrap_err();
        assert!(format!("{e}").contains("no `tap_distance_um`"), "{e}");
        let e = TapKit::of("k", Some("t"), Some(0.0), None).unwrap_err();
        assert!(format!("{e}").contains("not above 0"), "{e}");
    }
}
