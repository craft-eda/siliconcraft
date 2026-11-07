//! Complete explicit service configuration, validated by the engine knob definitions.

use sc_api::{
    diag::Diagnostic,
    knob::{KnobDef, KnobValue, KnobValues, Knobs},
};
use sc_timing::{TimingKnobs, WireKnobs};
use sc_view::{
    error::{ErrorKind, ViewError},
    timing::Digest32,
};
use std::collections::BTreeMap;

/// Engine configuration resolved without any default or adjacent file lookup.
#[derive(Clone, Debug)]
pub struct ResolvedTimingConfig {
    timing: TimingKnobs,
    wire: WireKnobs,
    signal_range: FrozenLayerRange,
    clock_range: FrozenLayerRange,
    digest: Digest32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrozenDelayCalculation {
    Estimate,
    Correlate,
    Gain,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrozenNetModel {
    Lumped,
    Ceff,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrozenWireMode {
    None,
    Steiner,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrozenClockMode {
    Sdc,
    Propagated,
    Ideal,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrozenTimingBackend {
    Cpu,
}

/// The longest layer name, in bytes, that a frozen layer range holds.
pub const LAYER_NAME_MAX: usize = 64;

/// A layer range knob (`wire.signal_layer_range`, `wire.clock_layer_range`) held without an
/// allocation: no name, or the lowest and the highest layer, each at most [`LAYER_NAME_MAX`]
/// bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrozenLayerRange {
    set: bool,
    len: [u8; 2],
    bytes: [[u8; LAYER_NAME_MAX]; 2],
}
impl FrozenLayerRange {
    /// The range of the knob `knob` with the value `names`.
    /// # Errors
    /// The timer's code for a number of names other than 0 or 2 (`TIM0415`); a name longer than
    /// [`LAYER_NAME_MAX`] bytes is invalid.
    fn new(knob: &str, names: &[String]) -> Result<Self, Diagnostic> {
        let mut out = Self {
            set: false,
            len: [0; 2],
            bytes: [[0; LAYER_NAME_MAX]; 2],
        };
        let Some((low, high)) = sc_timing::wire::unit_rc::layer_range(knob, names)? else {
            return Ok(out);
        };
        out.set = true;
        for (i, name) in [low, high].into_iter().enumerate() {
            let b = name.as_bytes();
            let len = u8::try_from(b.len())
                .ok()
                .filter(|&n| usize::from(n) <= LAYER_NAME_MAX)
                .ok_or_else(|| {
                    invalid(format!(
                        "layer `{name}` of `{knob}` is longer than {LAYER_NAME_MAX} bytes"
                    ))
                })?;
            out.len[i] = len;
            out.bytes[i][..b.len()].copy_from_slice(b);
        }
        Ok(out)
    }
    /// The names: none, or the lowest and the highest layer.
    #[must_use]
    pub fn names(&self) -> Option<[&str; 2]> {
        let name = |i: usize| {
            std::str::from_utf8(&self.bytes[i][..usize::from(self.len[i])])
                .unwrap_or_else(|_| unreachable!("copied from a string"))
        };
        self.set.then(|| [name(0), name(1)])
    }
}

/// Complete resolved analysis policy, with no owned allocations or execution-knob defaults.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FrozenTimingConfig {
    pub grain: i64,
    pub delay_calc: FrozenDelayCalculation,
    pub gain_target: f64,
    pub pd_degree: i64,
    pub pd_alpha: f64,
    pub net_model: FrozenNetModel,
    pub ceff_iterations: i64,
    pub wire: FrozenWireMode,
    pub paths_per_endpoint: i64,
    pub latch_iterations: i64,
    pub exc_states: i64,
    pub check_full: bool,
    pub level_spare: f64,
    pub overflow_rebuild: f64,
    pub cone_limit: i64,
    pub preset_clear_arcs: bool,
    pub clocks: FrozenClockMode,
    pub wire_signal_layer_range: FrozenLayerRange,
    pub wire_clock_layer_range: FrozenLayerRange,
    pub wire_signal_r_kohm_per_um: f64,
    pub wire_signal_c_ff_per_um: f64,
    pub wire_clock_r_kohm_per_um: f64,
    pub wire_clock_c_ff_per_um: f64,
    pub backend: FrozenTimingBackend,
    pub digest: Digest32,
}
impl FrozenTimingConfig {
    #[must_use]
    pub fn from_resolved(config: &ResolvedTimingConfig) -> Self {
        let t = config.timing();
        Self {
            grain: t.grain,
            delay_calc: match t.delay_calc.as_str() {
                "estimate" => FrozenDelayCalculation::Estimate,
                "correlate" => FrozenDelayCalculation::Correlate,
                "gain" => FrozenDelayCalculation::Gain,
                _ => unreachable!("validated delay_calc"),
            },
            gain_target: t.gain_target,
            pd_degree: t.pd_degree,
            pd_alpha: t.pd_alpha,
            net_model: match t.net_model.as_str() {
                "lumped" => FrozenNetModel::Lumped,
                "ceff" => FrozenNetModel::Ceff,
                _ => unreachable!("validated net_model"),
            },
            ceff_iterations: t.ceff_iterations,
            wire: match t.wire.as_str() {
                "none" => FrozenWireMode::None,
                "steiner" => FrozenWireMode::Steiner,
                _ => unreachable!("validated wire mode"),
            },
            paths_per_endpoint: t.paths_per_endpoint,
            latch_iterations: t.latch_iterations,
            exc_states: t.exc_states,
            check_full: t.check_full,
            level_spare: t.level_spare,
            overflow_rebuild: t.overflow_rebuild,
            cone_limit: t.cone_limit,
            preset_clear_arcs: t.preset_clear_arcs,
            clocks: match t.clocks.as_str() {
                "sdc" => FrozenClockMode::Sdc,
                "propagated" => FrozenClockMode::Propagated,
                "ideal" => FrozenClockMode::Ideal,
                _ => unreachable!("validated clock mode"),
            },
            wire_signal_layer_range: config.signal_range,
            wire_clock_layer_range: config.clock_range,
            wire_signal_r_kohm_per_um: config.wire().signal_r_kohm_per_um,
            wire_signal_c_ff_per_um: config.wire().signal_c_ff_per_um,
            wire_clock_r_kohm_per_um: config.wire().clock_r_kohm_per_um,
            wire_clock_c_ff_per_um: config.wire().clock_c_ff_per_um,
            backend: FrozenTimingBackend::Cpu,
            digest: config.digest(),
        }
    }
}
/// Whether a timing knob selects the buffered-net model. A view times real nets: its timer never
/// builds the model, so these knobs are not part of its configuration and take their defaults.
fn buffered_knob(name: &str) -> bool {
    name.starts_with("timing.buffered")
}
fn definitions() -> Vec<KnobDef> {
    let mut defs = TimingKnobs::defs();
    defs.retain(|d| !buffered_knob(&d.name));
    defs.extend(WireKnobs::defs());
    defs.push(sc_kernel::backend_knob("sta"));
    defs
}
fn invalid(message: impl Into<String>) -> Diagnostic {
    super::service_diagnostic(&ViewError::new(ErrorKind::InvalidParams, message))
}
struct Fields;
impl<'de> serde::de::Visitor<'de> for Fields {
    type Value = BTreeMap<String, KnobValue>;
    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("complete timing configuration object")
    }
    fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut fields = BTreeMap::new();
        while let Some((name, value)) = map.next_entry::<String, KnobValue>()? {
            if fields.contains_key(&name) {
                return Err(serde::de::Error::custom(format!(
                    "duplicate timing configuration field `{name}`"
                )));
            }
            fields.insert(name, value);
        }
        Ok(fields)
    }
}
use serde::Deserializer;
impl ResolvedTimingConfig {
    /// Parse a complete JSON object whose keys are the existing knob names.
    /// # Errors
    /// Missing/unknown fields, unsupported backends and invalid knob values fail explicitly.
    pub fn parse(bytes: &[u8]) -> Result<Self, Diagnostic> {
        if bytes.len() > 65_536 {
            return Err(super::service_diagnostic(&ViewError::new(
                ErrorKind::ResourceExhausted,
                "timing configuration exceeds 65536 bytes",
            )));
        }
        let mut decoder = serde_json::Deserializer::from_slice(bytes);
        let fields = decoder
            .deserialize_map(Fields)
            .and_then(|fields| {
                decoder.end()?;
                Ok(fields)
            })
            .map_err(|e| invalid(format!("invalid timing configuration: {e}")))?;
        Self::resolve(fields)
    }
    /// Validate every current field with its registered definition.
    /// # Errors
    /// Rejects missing/unknown fields and retains the original knob diagnostic on invalid values.
    pub fn resolve(mut fields: BTreeMap<String, KnobValue>) -> Result<Self, Diagnostic> {
        let defs = definitions();
        for name in fields.keys() {
            if !defs.iter().any(|d| &d.name == name) {
                return Err(invalid(format!(
                    "unknown timing configuration field `{name}`"
                )));
            }
        }
        let mut values = KnobValues::new();
        for def in defs {
            let value = fields.remove(&def.name).ok_or_else(|| {
                invalid(format!("missing timing configuration field `{}`", def.name))
            })?;
            values.insert(def.name.clone(), def.check(&value)?);
        }
        if values.get("kernel.backend.sta") != Some(&KnobValue::Str("cpu".into())) {
            return Err(invalid(
                "timing configuration requires kernel.backend.sta=cpu",
            ));
        }
        let canonical = serde_json::json!({"domain":"siliconcraft.view.timing.configuration", "schema":1, "knobs":values});
        let digest = Digest32(*blake3::hash(&sc_api::json::canonical_bytes(&canonical)).as_bytes());
        for def in TimingKnobs::defs() {
            if buffered_knob(&def.name) {
                values.insert(def.name.clone(), def.default.clone());
            }
        }
        let wire = WireKnobs::from_values(&values)?;
        Ok(Self {
            timing: TimingKnobs::from_values(&values)?,
            signal_range: FrozenLayerRange::new(
                "wire.signal_layer_range",
                &wire.signal_layer_range,
            )?,
            clock_range: FrozenLayerRange::new("wire.clock_layer_range", &wire.clock_layer_range)?,
            wire,
            digest,
        })
    }
    #[must_use]
    pub fn digest(&self) -> Digest32 {
        self.digest
    }
    #[must_use]
    pub fn timing(&self) -> &TimingKnobs {
        &self.timing
    }
    #[must_use]
    pub fn wire(&self) -> &WireKnobs {
        &self.wire
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn names(v: &[&str]) -> KnobValue {
        KnobValue::List(v.iter().map(|s| (*s).to_owned()).collect())
    }
    fn list(r: FrozenLayerRange) -> KnobValue {
        names(&r.names().map_or_else(Vec::new, |n| n.to_vec()))
    }
    fn fields() -> BTreeMap<String, KnobValue> {
        serde_json::from_str(r#"{"timing.grain":4,"timing.delay_calc":"estimate","timing.pd_degree":11,"timing.pd_alpha":0.45,"timing.net_model":"ceff","timing.ceff_iterations":8,"timing.wire":"none","timing.paths_per_endpoint":1,"timing.latch_iterations":16,"timing.exc_states":65536,"timing.check_full":false,"timing.gain_target":4.0,"timing.level_spare":0.125,"timing.overflow_rebuild":0.01,"timing.cone_limit":10000,"timing.preset_clear_arcs":false,"timing.clocks":"sdc","wire.signal_layer_range":[],"wire.clock_layer_range":[],"wire.signal_r_kohm_per_um":-1.0,"wire.signal_c_ff_per_um":-1.0,"wire.clock_r_kohm_per_um":-1.0,"wire.clock_c_ff_per_um":-1.0,"kernel.backend.sta":"cpu"}"#).unwrap()
    }
    #[test]
    #[allow(
        clippy::too_many_lines,
        reason = "roundtrip coverage enumerates every current resolved field and finite mode"
    )]
    fn frozen_configuration_roundtrips_every_registered_field_without_owner() {
        fn fields_of(f: &FrozenTimingConfig) -> BTreeMap<String, KnobValue> {
            [
                ("timing.grain", KnobValue::Int(f.grain)),
                (
                    "timing.delay_calc",
                    KnobValue::Str(
                        match f.delay_calc {
                            FrozenDelayCalculation::Estimate => "estimate",
                            FrozenDelayCalculation::Correlate => "correlate",
                            FrozenDelayCalculation::Gain => "gain",
                        }
                        .into(),
                    ),
                ),
                ("timing.gain_target", KnobValue::Float(f.gain_target)),
                ("timing.pd_degree", KnobValue::Int(f.pd_degree)),
                ("timing.pd_alpha", KnobValue::Float(f.pd_alpha)),
                (
                    "timing.net_model",
                    KnobValue::Str(
                        match f.net_model {
                            FrozenNetModel::Lumped => "lumped",
                            FrozenNetModel::Ceff => "ceff",
                        }
                        .into(),
                    ),
                ),
                ("timing.ceff_iterations", KnobValue::Int(f.ceff_iterations)),
                (
                    "timing.wire",
                    KnobValue::Str(
                        match f.wire {
                            FrozenWireMode::None => "none",
                            FrozenWireMode::Steiner => "steiner",
                        }
                        .into(),
                    ),
                ),
                (
                    "timing.paths_per_endpoint",
                    KnobValue::Int(f.paths_per_endpoint),
                ),
                (
                    "timing.latch_iterations",
                    KnobValue::Int(f.latch_iterations),
                ),
                ("timing.exc_states", KnobValue::Int(f.exc_states)),
                ("timing.check_full", KnobValue::Bool(f.check_full)),
                ("timing.level_spare", KnobValue::Float(f.level_spare)),
                (
                    "timing.overflow_rebuild",
                    KnobValue::Float(f.overflow_rebuild),
                ),
                ("timing.cone_limit", KnobValue::Int(f.cone_limit)),
                (
                    "timing.preset_clear_arcs",
                    KnobValue::Bool(f.preset_clear_arcs),
                ),
                (
                    "timing.clocks",
                    KnobValue::Str(
                        match f.clocks {
                            FrozenClockMode::Sdc => "sdc",
                            FrozenClockMode::Propagated => "propagated",
                            FrozenClockMode::Ideal => "ideal",
                        }
                        .into(),
                    ),
                ),
                ("wire.signal_layer_range", list(f.wire_signal_layer_range)),
                ("wire.clock_layer_range", list(f.wire_clock_layer_range)),
                (
                    "wire.signal_r_kohm_per_um",
                    KnobValue::Float(f.wire_signal_r_kohm_per_um),
                ),
                (
                    "wire.signal_c_ff_per_um",
                    KnobValue::Float(f.wire_signal_c_ff_per_um),
                ),
                (
                    "wire.clock_r_kohm_per_um",
                    KnobValue::Float(f.wire_clock_r_kohm_per_um),
                ),
                (
                    "wire.clock_c_ff_per_um",
                    KnobValue::Float(f.wire_clock_c_ff_per_um),
                ),
                (
                    "kernel.backend.sta",
                    KnobValue::Str(
                        match f.backend {
                            FrozenTimingBackend::Cpu => "cpu",
                        }
                        .into(),
                    ),
                ),
            ]
            .into_iter()
            .map(|(name, value)| (name.into(), value))
            .collect()
        }
        for mode in ["estimate", "correlate", "gain"] {
            let alternate = mode != "estimate";
            let mut input = fields();
            if alternate {
                for (name, value) in [
                    ("timing.grain", KnobValue::Int(7)),
                    ("timing.delay_calc", KnobValue::Str("correlate".into())),
                    ("timing.pd_degree", KnobValue::Int(19)),
                    ("timing.pd_alpha", KnobValue::Float(0.123_456_789)),
                    ("timing.net_model", KnobValue::Str("lumped".into())),
                    ("timing.ceff_iterations", KnobValue::Int(17)),
                    ("timing.wire", KnobValue::Str("steiner".into())),
                    ("timing.paths_per_endpoint", KnobValue::Int(5)),
                    ("timing.latch_iterations", KnobValue::Int(23)),
                    ("timing.exc_states", KnobValue::Int(1023)),
                    ("timing.check_full", KnobValue::Bool(true)),
                    ("timing.gain_target", KnobValue::Float(7.5)),
                    ("timing.level_spare", KnobValue::Float(0.3)),
                    ("timing.overflow_rebuild", KnobValue::Float(0.04)),
                    ("timing.cone_limit", KnobValue::Int(20001)),
                    ("timing.preset_clear_arcs", KnobValue::Bool(true)),
                    ("timing.clocks", KnobValue::Str("propagated".into())),
                    ("wire.signal_layer_range", names(&["M1", "M3"])),
                    ("wire.clock_layer_range", names(&["M2", "M4"])),
                    ("wire.signal_r_kohm_per_um", KnobValue::Float(0.5)),
                    ("wire.signal_c_ff_per_um", KnobValue::Float(0.25)),
                    ("wire.clock_r_kohm_per_um", KnobValue::Float(0.75)),
                    ("wire.clock_c_ff_per_um", KnobValue::Float(0.125)),
                ] {
                    input.insert(name.into(), value);
                }
            }
            input.insert("timing.delay_calc".into(), KnobValue::Str(mode.into()));
            let resolved = ResolvedTimingConfig::resolve(input.clone()).unwrap();
            let frozen = FrozenTimingConfig::from_resolved(&resolved);
            let digest = resolved.digest();
            drop(resolved);
            let output = fields_of(&frozen);
            assert_eq!(output, input);
            assert_eq!(
                output.keys().cloned().collect::<Vec<_>>(),
                definitions()
                    .into_iter()
                    .map(|d| d.name)
                    .collect::<std::collections::BTreeSet<_>>()
                    .into_iter()
                    .collect::<Vec<_>>()
            );
            assert_eq!(frozen.digest, digest);
            assert_eq!(
                ResolvedTimingConfig::resolve(output).unwrap().digest(),
                digest
            );
        }
    }
    #[test]
    fn complete_configuration_has_no_implicit_or_unknown_fields() {
        let base = fields();
        assert_eq!(definitions().len(), base.len());
        for name in base.keys() {
            let mut missing = base.clone();
            missing.remove(name);
            let e = ResolvedTimingConfig::resolve(missing).unwrap_err();
            assert_eq!(e.code(), crate::codes::VIEW_PARAMS);
            assert!(
                e.message.contains("missing") && e.message.contains(name),
                "{}",
                e.message
            );
        }
        let mut unknown = base;
        unknown.insert("timing.new".into(), KnobValue::Int(1));
        let e = ResolvedTimingConfig::resolve(unknown).unwrap_err();
        assert_eq!(e.code(), crate::codes::VIEW_PARAMS);
        assert!(e.message.contains("unknown") && e.message.contains("timing.new"));
    }
    #[test]
    fn configuration_duplicate_fields_are_errors() {
        let mut text = serde_json::to_string(&fields()).unwrap();
        text.pop();
        text.push_str(",\"timing.grain\":5}");
        let e = ResolvedTimingConfig::parse(text.as_bytes()).unwrap_err();
        assert_eq!(e.code(), crate::codes::VIEW_PARAMS);
        assert!(e.message.contains("duplicate") && e.message.contains("timing.grain"));
    }
    #[test]
    fn registry_ranges_and_nonfinite_values_are_enforced() {
        for (name, value) in [
            ("timing.grain", KnobValue::Int(0)),
            ("timing.pd_alpha", KnobValue::Float(f64::NAN)),
            ("timing.pd_alpha", KnobValue::Float(f64::INFINITY)),
            ("timing.pd_alpha", KnobValue::Float(1.01)),
            ("wire.signal_layer_range", KnobValue::Int(0)),
        ] {
            let mut f = fields();
            f.insert(name.into(), value);
            let e = ResolvedTimingConfig::resolve(f).unwrap_err();
            assert_eq!(e.code(), sc_api::diag::API0004);
            assert!(e.message.contains(name));
        }
        let mut f = fields();
        f.insert("kernel.backend.sta".into(), KnobValue::Str("gpu".into()));
        let e = ResolvedTimingConfig::resolve(f).unwrap_err();
        assert_eq!(e.code(), crate::codes::VIEW_PARAMS);
        assert!(e.message.contains("requires kernel.backend.sta=cpu"));
    }
    #[test]
    fn layer_ranges_take_none_or_two_names_of_bounded_length() {
        let mut f = fields();
        f.insert("wire.clock_layer_range".into(), names(&["M1"]));
        let e = ResolvedTimingConfig::resolve(f).unwrap_err();
        assert_eq!(e.code().as_str(), "TIM0415");
        assert!(
            e.message.contains("`wire.clock_layer_range` has one name;"),
            "{}",
            e.message
        );
        let long = "M".repeat(LAYER_NAME_MAX + 1);
        let mut f = fields();
        f.insert("wire.signal_layer_range".into(), names(&["M1", &long]));
        let e = ResolvedTimingConfig::resolve(f).unwrap_err();
        assert_eq!(e.code(), crate::codes::VIEW_PARAMS);
        assert!(
            e.message.contains(&format!(
                "layer `{long}` of `wire.signal_layer_range` is longer than 64 bytes"
            )),
            "{}",
            e.message
        );
        // The longest name that fits is held exactly.
        let edge = "M".repeat(LAYER_NAME_MAX);
        let mut f = fields();
        f.insert("wire.signal_layer_range".into(), names(&[&edge, "M9"]));
        let r = ResolvedTimingConfig::resolve(f).unwrap();
        let frozen = FrozenTimingConfig::from_resolved(&r);
        assert_eq!(
            frozen.wire_signal_layer_range.names(),
            Some([edge.as_str(), "M9"])
        );
        assert_eq!(frozen.wire_clock_layer_range.names(), None);
    }
    #[test]
    fn every_current_field_changes_identity_or_has_canonical_equivalence() {
        let base = fields();
        let digest = ResolvedTimingConfig::resolve(base.clone())
            .unwrap()
            .digest();
        for (name, value) in [
            ("timing.grain", KnobValue::Int(5)),
            ("timing.delay_calc", KnobValue::Str("correlate".into())),
            ("timing.pd_degree", KnobValue::Int(12)),
            ("timing.pd_alpha", KnobValue::Float(0.5)),
            ("timing.net_model", KnobValue::Str("lumped".into())),
            ("timing.ceff_iterations", KnobValue::Int(9)),
            ("timing.wire", KnobValue::Str("steiner".into())),
            ("timing.paths_per_endpoint", KnobValue::Int(2)),
            ("timing.latch_iterations", KnobValue::Int(17)),
            ("timing.exc_states", KnobValue::Int(65537)),
            ("timing.check_full", KnobValue::Bool(true)),
            ("wire.signal_layer_range", names(&["M1", "M2"])),
            ("wire.clock_layer_range", names(&["M1", "M2"])),
            ("wire.signal_r_kohm_per_um", KnobValue::Float(0.5)),
            ("wire.signal_c_ff_per_um", KnobValue::Float(0.5)),
            ("wire.clock_r_kohm_per_um", KnobValue::Float(0.5)),
            ("wire.clock_c_ff_per_um", KnobValue::Float(0.5)),
        ] {
            let mut f = base.clone();
            f.insert(name.into(), value);
            assert_ne!(
                ResolvedTimingConfig::resolve(f).unwrap().digest(),
                digest,
                "{name}"
            );
        }
        // CPU is the only supported backend; any other value is refused above.
        let mut zero = base.clone();
        zero.insert("timing.pd_alpha".into(), KnobValue::Float(-0.0));
        let neg = ResolvedTimingConfig::resolve(zero.clone()).unwrap();
        assert!(neg.timing().pd_alpha.is_sign_positive());
        zero.insert("timing.pd_alpha".into(), KnobValue::Int(0));
        assert_eq!(
            neg.digest(),
            ResolvedTimingConfig::resolve(zero).unwrap().digest()
        );
        let text = serde_json::to_vec(&base).unwrap();
        assert_eq!(ResolvedTimingConfig::parse(&text).unwrap().digest(), digest);
        let reversed = serde_json::Value::Object(
            serde_json::to_value(base)
                .unwrap()
                .as_object()
                .unwrap()
                .iter()
                .rev()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
        );
        assert_eq!(
            ResolvedTimingConfig::parse(&serde_json::to_vec(&reversed).unwrap())
                .unwrap()
                .digest(),
            digest
        );
    }
}
