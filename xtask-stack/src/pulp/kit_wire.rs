//! The wire estimate and the routing grid of a kit, from `bench/reference/synth.toml`: the unit
//! RC of signal and clock wires ([`WireRc`], [`kit_wire`], [`flow_wire`]), the knobs of the
//! timing steps that carry it ([`step_knobs`]) and the routing grid of `place.congestion`
//! ([`route_grid`]).

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use super::kit::{Kit, WireRcRow};
use super::kit_table::CONFIG;

/// The routing grid of a kit: the tile side and the routing layers of `place.congestion`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct RouteGrid {
    pub tile_um: f64,
    pub min_layer: String,
    pub max_layer: String,
    /// The capacity reserve of the kit (`route.estimate.reserve_*`); none: the knobs keep
    /// their registered defaults.
    #[serde(default)]
    pub reserve: Option<ReserveKit>,
}

/// The capacity reserve of a kit in `bench/reference/synth.toml` (`route_reserve`): the shape
/// of the share of free tracks the global router plans with and the layers it applies to. A
/// field left out keeps the registered default of its knob.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReserveKit {
    pub max: Option<f64>,
    pub min: Option<f64>,
    pub mid: Option<f64>,
    pub slope: Option<f64>,
    pub rudy_weight: Option<f64>,
    #[serde(default)]
    pub layers: Vec<String>,
}

impl ReserveKit {
    /// The `route.estimate.reserve_*` knobs this row sets.
    pub(crate) fn knobs(&self) -> serde_json::Map<String, serde_json::Value> {
        let mut m = serde_json::Map::new();
        for (k, v) in [
            ("max", self.max),
            ("min", self.min),
            ("mid", self.mid),
            ("slope", self.slope),
            ("rudy_weight", self.rudy_weight),
        ] {
            if let Some(v) = v {
                m.insert(format!("route.estimate.reserve_{k}"), serde_json::json!(v));
            }
        }
        if !self.layers.is_empty() {
            m.insert(
                "route.estimate.reserve_layers".into(),
                serde_json::json!(self.layers),
            );
        }
        m
    }
}

/// The routing grid of `kit`, or `None` for a kit without one (its rows have no routing
/// numbers). sky130: tiles of 6.9 um, the `GCell` that `OpenROAD` `global_route` takes on the
/// sky130hd platform (15 pitches of `met2`, 0.46 um; 72 by 72 `GCell`s on the 496.81 um die of
/// the `serial_link` placements), so both maps share one grid; the routing layers `met1` to
/// `met5` are `MIN_ROUTING_LAYER` and `MAX_ROUTING_LAYER` of the platform `config.mk`, which
/// the `OpenROAD` check reads and compares. asap7 has its own row in that file.
pub(crate) fn route_grid(kit: Kit) -> Option<RouteGrid> {
    crate::pulp::kit::route_kit(include_str!("../../../bench/reference/synth.toml"), kit)
        .ok()
        .flatten()
}

/// The unit RC of the signal and the clock wires, in kOhm and fF per um.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct WireRc {
    pub signal: WireRcRow,
    pub clock: WireRcRow,
    /// The capacitance of signal wires is the kit's table by net length, not `signal`'s value:
    /// the flow sets the resistance only and `wire.signal_c_ff_per_um` stays unset. The
    /// capacitance of `signal` is then the platform value, which the comparisons with the
    /// reference tools and the clock tree data still read.
    #[serde(default)]
    pub signal_c_by_table: bool,
}

impl WireRc {
    /// The estimate of a kit from its rows `wire_signal` and `wire_clock`; `name` names the kit
    /// in the error for a missing row.
    ///
    /// # Errors
    /// A missing row.
    pub(crate) fn of(
        name: &str,
        signal: Option<WireRcRow>,
        clock: Option<WireRcRow>,
    ) -> Result<WireRc> {
        Ok(WireRc {
            signal: signal.with_context(|| format!("{CONFIG}: {name} has no `wire_signal`"))?,
            clock: clock.with_context(|| format!("{CONFIG}: {name} has no `wire_clock`"))?,
            signal_c_by_table: false,
        })
    }

    /// The knobs of the estimate and their values: the one place that names them.
    /// The signal capacitance is left out when the kit's table gives it.
    pub(crate) fn knobs(&self) -> Vec<(&'static str, f64)> {
        let mut k = vec![(
            "wire.signal_r_kohm_per_um",
            self.signal.resistance_kohm_per_um,
        )];
        if !self.signal_c_by_table {
            k.push(("wire.signal_c_ff_per_um", self.signal.capacitance_ff_per_um));
        }
        k.push((
            "wire.clock_r_kohm_per_um",
            self.clock.resistance_kohm_per_um,
        ));
        k.push(("wire.clock_c_ff_per_um", self.clock.capacitance_ff_per_um));
        k
    }
}

/// The wire estimate of the kit in `bench/reference/synth.toml` (`wire_signal`, `wire_clock`);
/// a kit without both is an error.
pub(crate) fn kit_wire(config_text: &str, kit: Kit) -> Result<WireRc> {
    let d = crate::pulp::kit::data(config_text, kit)?;
    WireRc::of(&d.what(), d.wire_signal, d.wire_clock)
}

/// The wire estimate of the corpus flow on `kit`: the rows `flow_wire_signal` and
/// `flow_wire_clock` of `bench/reference/synth.toml` where the kit has them, else the platform
/// rows of [`kit_wire`]. A `flow_wire_signal` row without a capacitance leaves the capacitance
/// of signal wires to the table of the kit (`signal_c_by_table`). The comparisons
/// with the reference tools use [`kit_wire`], so both timers see the platform RC.
pub(crate) fn flow_wire(config_text: &str, kit: Kit) -> Result<WireRc> {
    let platform = kit_wire(config_text, kit)?;
    let d = crate::pulp::kit::data(config_text, kit)?;
    let (flow_signal, flow_clock) = (d.flow_wire_signal, d.flow_wire_clock);
    let (signal, by_table) = match flow_signal {
        Some(r) => (
            WireRcRow {
                resistance_kohm_per_um: r.resistance_kohm_per_um,
                capacitance_ff_per_um: r
                    .capacitance_ff_per_um
                    .unwrap_or(platform.signal.capacitance_ff_per_um),
            },
            r.capacitance_ff_per_um.is_none(),
        ),
        None => (platform.signal, false),
    };
    Ok(WireRc {
        signal,
        clock: flow_clock.unwrap_or(platform.clock),
        signal_c_by_table: by_table,
    })
}

/// The wire estimate of the corpus flow on `kit`, or none for a kit that says `wire_layers =
/// true`: the timer then takes the mean over the routing layers of the library
/// (`wire.signal_layer_range` unset). A kit with `wire_layers` and a wire row, or with neither,
/// is an error; otherwise the kit is held to [`flow_wire`].
pub(crate) fn flow_wire_or_layers(config_text: &str, kit: Kit) -> Result<Option<WireRc>> {
    let d = crate::pulp::kit::data(config_text, kit)?;
    let rows = d.wire_signal.is_some()
        || d.wire_clock.is_some()
        || d.flow_wire_signal.is_some()
        || d.flow_wire_clock.is_some();
    match (d.wire_layers, rows) {
        (true, false) => Ok(None),
        (true, true) => bail!(
            "{}: has `wire_layers = true` and wire rows; a kit takes the RC of the library layers or the rows, not both",
            d.what()
        ),
        (false, false) => bail!(
            "{}: has no wire rows (`wire_signal`, `wire_clock`) and no `wire_layers = true`; say which RC the timer takes",
            d.what()
        ),
        (false, true) => flow_wire(config_text, kit).map(Some),
    }
}

/// The knob of the detour factor of signal nets by sink count.
pub(crate) const DETOUR_KNOB: &str = "wire.signal_detour_by_sinks";

/// The row of [`DETOUR_KNOB`] for the factor 1: an explicit capacitance of a platform is a
/// rate per um of Steiner length, and a reference tool that reads the same pair applies no
/// factor, so a comparison with it must not take the factors of the kit.
pub(crate) const STEINER_LENGTH: &str = "1:1";

/// The knobs of the timing steps: the placement wire estimate with the unit RC of the kit and
/// the delay calculation from the Liberty tables.
fn timer_knobs(w: Option<&WireRc>) -> serde_json::Value {
    let mut m = serde_json::Map::new();
    m.insert("timing.delay_calc".into(), "correlate".into());
    m.insert("timing.wire".into(), "steiner".into());
    // A kit without wire rows leaves the unit RC to the timer (the mean over the routing layers).
    if let Some(w) = w {
        for (k, v) in w.knobs() {
            m.insert(k.into(), v.into());
        }
        if !w.signal_c_by_table {
            m.insert(DETOUR_KNOB.into(), vec![STEINER_LENGTH].into());
        }
    }
    serde_json::Value::Object(m)
}

/// The `knobs = ...` line of a timed step: [`timer_knobs`] as TOML, ended by a newline. The
/// pnr flow of the corpus puts it on its repair and design-rule steps.
pub(crate) fn step_knobs(w: &WireRc) -> Result<String> {
    step_knobs_of(Some(w))
}

/// [`step_knobs`] for a kit that may have no wire rows ([`flow_wire_or_layers`]).
pub(crate) fn step_knobs_of(w: Option<&WireRc>) -> Result<String> {
    Ok(format!(
        "knobs = {}\n",
        toml::Value::try_from(timer_knobs(w)).context("timing knobs")?
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONFIG_TEXT: &str = r#"
[design]

[library.sky130_hd]
liberty = "hd.lib"
dont_use = []
tiehi = { cell = "conb", pin = "HI" }
tielo = { cell = "conb", pin = "LO" }
driving_cell = "buf"
load_ff = 1.0
wire_signal = { resistance_kohm_per_um = 1.0e-3, capacitance_ff_per_um = 0.17 }
wire_clock = { resistance_kohm_per_um = 2.0e-4, capacitance_ff_per_um = 0.21 }

[kit.asap7]
liberty = ["a.lib"]
tech_lef = "t.lef"
cell_lefs = []
dont_use = []
"#;

    /// The RC comes from the kit entry; a kit without it is an error, never a default.
    #[test]
    fn the_wire_rc_is_the_kit_data() {
        let w = kit_wire(CONFIG_TEXT, Kit::SKY130).unwrap();
        assert_eq!(w.signal.resistance_kohm_per_um, 1.0e-3);
        assert_eq!(w.signal.capacitance_ff_per_um, 0.17);
        assert_eq!(w.clock.resistance_kohm_per_um, 2.0e-4);
        assert_eq!(w.clock.capacitance_ff_per_um, 0.21);
        let e = kit_wire(CONFIG_TEXT, Kit::ASAP7).unwrap_err().to_string();
        assert!(e.contains("kit `asap7` has no `wire_signal`"), "{e}");
    }

    /// The flow takes a calibrated row where the kit has one and the platform row otherwise;
    /// the platform rows stay what the reference tools read.
    #[test]
    fn the_flow_wire_takes_the_calibrated_rows() {
        let text = CONFIG_TEXT.replace(
            "wire_clock =",
            "flow_wire_signal = { resistance_kohm_per_um = 1.0e-3, capacitance_ff_per_um = 0.25 }\nwire_clock =",
        );
        let platform = kit_wire(&text, Kit::SKY130).unwrap();
        let flow = flow_wire(&text, Kit::SKY130).unwrap();
        assert_eq!(platform.signal.capacitance_ff_per_um, 0.17);
        assert_eq!(flow.signal.capacitance_ff_per_um, 0.25);
        assert!(!flow.signal_c_by_table);
        // A row with no capacitance leaves it to the table: only the resistance is a knob.
        let text = CONFIG_TEXT.replace(
            "wire_clock =",
            "flow_wire_signal = { resistance_kohm_per_um = 1.0e-3 }\nwire_clock =",
        );
        let flow = flow_wire(&text, Kit::SKY130).unwrap();
        assert!(flow.signal_c_by_table);
        assert_eq!(flow.signal.resistance_kohm_per_um, 1.0e-3);
        let names: Vec<&str> = flow.knobs().iter().map(|k| k.0).collect();
        assert_eq!(
            names,
            [
                "wire.signal_r_kohm_per_um",
                "wire.clock_r_kohm_per_um",
                "wire.clock_c_ff_per_um"
            ]
        );
        assert_eq!(flow.clock, platform.clock);
        let none = flow_wire(CONFIG_TEXT, Kit::SKY130).unwrap();
        assert_eq!(none, kit_wire(CONFIG_TEXT, Kit::SKY130).unwrap());
    }

    /// The signal capacitance of the corpus flow is the table of the kit (no capacitance knob),
    /// its R and the clock row are the platform's.
    #[test]
    fn the_repository_flow_wire_is_the_calibrated_one() {
        let text = std::fs::read_to_string(crate::workspace_root().join(CONFIG)).unwrap();
        let platform = kit_wire(&text, Kit::SKY130).unwrap();
        let flow = flow_wire(&text, Kit::SKY130).unwrap();
        assert!(flow.signal_c_by_table);
        assert!(
            flow.knobs()
                .iter()
                .all(|k| k.0 != "wire.signal_c_ff_per_um")
        );
        assert_eq!(
            flow.signal.capacitance_ff_per_um,
            platform.signal.capacitance_ff_per_um
        );
        assert_eq!(
            flow.signal.resistance_kohm_per_um,
            platform.signal.resistance_kohm_per_um
        );
        assert_eq!(flow.clock, platform.clock);
        // ASAP7 the same: the resistance and the clock row of the platform, the capacitance
        // of signal wires from the table of the kit.
        let (platform, flow) = (
            kit_wire(&text, Kit::ASAP7).unwrap(),
            flow_wire(&text, Kit::ASAP7).unwrap(),
        );
        assert!(flow.signal_c_by_table && !platform.signal_c_by_table);
        assert_eq!(
            flow.knobs().iter().map(|k| k.0).collect::<Vec<_>>(),
            [
                "wire.signal_r_kohm_per_um",
                "wire.clock_r_kohm_per_um",
                "wire.clock_c_ff_per_um"
            ]
        );
        assert_eq!((flow.signal, flow.clock), (platform.signal, platform.clock));
    }

    #[test]
    fn a_kit_without_wire_rows_leaves_the_unit_rc_to_the_timer() {
        let k = timer_knobs(None);
        let m = k.as_object().unwrap();
        assert_eq!(m["timing.wire"], "steiner");
        assert!(
            m.keys()
                .all(|n| !n.starts_with("wire.") && n != DETOUR_KNOB)
        );
        assert!(step_knobs_of(None).unwrap().starts_with("knobs = {"));
    }
}
