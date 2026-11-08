//! The fitted profile of the abstract SRAM views: the coefficients of the model, the rows of
//! the Apache-2.0 efabless macros they were fitted to and the fit errors. The file is
//! `xtask-stack/data/sram/sky130-openram-v1.toml`, written by `cargo xtask sram fit`.

use serde::{Deserialize, Serialize};

/// The profile file, built into the binary.
pub const PROFILE_TOML: &str = include_str!("../../data/sram/sky130-openram-v1.toml");

/// The profile of the views with the rules of `FakeRAM2.0`, built into the binary.
pub const FAKERAM_TOML: &str = include_str!("../../data/sram/asap7-fakeram2-v1.toml");

/// The fitted profile.
#[allow(
    clippy::struct_field_names,
    reason = "the TOML table is called `profile`"
)]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Profile {
    /// Name, corner and process.
    pub profile: Meta,
    /// The sizes the fit data cover.
    pub envelope: Envelope,
    /// Layers and pin pitch of the technology the profile is for.
    pub tech: Tech,
    /// Area and height model.
    #[serde(default)]
    pub area: Area,
    /// Timing model.
    pub timing: Timing,
    /// Leakage model.
    pub leakage: Leakage,
    /// Table axes of the Liberty views.
    pub tables: Tables,
    /// Fit errors per quantity.
    #[serde(default)]
    pub fit: Vec<FitError>,
    /// The efabless rows the fit used.
    #[serde(default)]
    pub efabless: Vec<DataRow>,
    /// The further rows the area, height, clock-to-q and leakage fits used.
    #[serde(default)]
    pub further: Vec<FurtherRow>,
    /// The rules of `FakeRAM2.0`, which replace the area model and the pin layout.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fakeram: Option<Fakeram>,
    /// The published macros the rules of `fakeram` reproduce.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub published: Vec<PublishedRow>,
}

/// The rules of `FakeRAM2.0` (`utils/area.py`, `utils/create_lef.py`) with the values of its
/// configuration file.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Fakeram {
    /// `metal_layer`: the layer of the signal and supply pins.
    pub metal_layer: String,
    /// The layers of the obstruction over the whole macro: the layers up to the pin layer.
    pub obstruction_layers: Vec<String>,
    /// `pin_width_nm`.
    pub pin_width_nm: i64,
    /// `pin_pitch_nm`.
    pub pin_pitch_nm: i64,
    /// `contacted_poly_pitch_nm`; a bit cell is two wide.
    pub contacted_poly_pitch_nm: i64,
    /// `fin_pitch_nm`; a bit cell is ten high.
    pub fin_pitch_nm: i64,
    /// `snap_width_nm`.
    pub snap_width_nm: i64,
    /// `snap_height_nm`.
    pub snap_height_nm: i64,
}

/// One macro of the `FakeRAM2.0` views of the reference platform, read from its LEF and Liberty
/// files.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PublishedRow {
    /// The macro name.
    pub name: String,
    /// The file the numbers were read from.
    pub source: String,
    /// Words.
    pub words: u32,
    /// Bits per word.
    pub bits: u32,
    /// `banks` of the LEF `PROPERTY`: the words per array row.
    pub banks: u32,
    /// The height snap of the configuration of this macro, in nanometres.
    pub snap_height_nm: i64,
    /// LEF width in microns.
    pub width_um: f64,
    /// LEF height in microns.
    pub height_um: f64,
}

/// Name and corner.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Meta {
    /// The profile name, also in the `sc_abstract` property.
    pub name: String,
    /// The corner of every number.
    pub corner: String,
    /// The licence of the rows below.
    pub data_licence: String,
    /// Where the rows come from.
    pub data_source: String,
    /// Which points the coefficients were fitted on.
    pub provenance: String,
}

/// The sizes the generator accepts without a warning. Outside them it warns, and past a factor
/// of two it refuses unless forced.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Envelope {
    /// How the range was made from the data rows.
    pub rule: String,
    /// Fewest words.
    pub words_min: u32,
    /// Most words.
    pub words_max: u32,
    /// Fewest bits per word.
    pub bits_min: u32,
    /// Most bits per word.
    pub bits_max: u32,
    /// Fewest total bits.
    pub total_bits_min: u32,
    /// Most total bits.
    pub total_bits_max: u32,
}

/// What the profile needs from the technology LEF.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Tech {
    /// The `CORE` site the size snaps to.
    pub site: String,
    /// The layer of the pins on the bottom and top edges.
    pub vertical_pin_layer: String,
    /// The layer of the pins on the left and right edges.
    pub horizontal_pin_layer: String,
    /// Pin spacing in routing tracks of its layer.
    pub pin_pitch_tracks: u32,
    /// Distance of the first pin from the corner in microns.
    pub pin_margin_um: f64,
}

/// Area model: `area = bit_um2 * words * bits + bit_column_um2 * bits`, height
/// `row_um * rows + base_um` with `rows = words / mux`, width from the two.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Area {
    /// Square microns per stored bit.
    pub bit_um2: f64,
    /// Square microns per output bit (sense amplifier, driver and mask logic of a column group).
    pub bit_column_um2: f64,
    /// Height per row in microns.
    pub row_um: f64,
    /// Height at zero rows in microns.
    pub base_um: f64,
    /// The mux rule: the smallest column mux with `rows / columns` at most this.
    pub mux_max_aspect: f64,
}

/// Timing model.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Timing {
    /// Clock to output at the smallest load: `offset + per_log2_words * log2(words) +
    /// per_log2_bits * log2(bits)`.
    pub tcq_offset_ns: f64,
    /// See `tcq_offset_ns`.
    pub tcq_per_log2_words_ns: f64,
    /// See `tcq_offset_ns`.
    pub tcq_per_log2_bits_ns: f64,
    /// Added delay per picofarad of load.
    pub load_slope_ns_per_pf: f64,
    /// Output transition at the three load points.
    pub transition_ns: [f64; 3],
    /// Setup against the clock, for every input.
    pub setup_ns: f64,
    /// Hold against the clock, for every input.
    pub hold_ns: f64,
    /// Capacitance of every input pin.
    pub input_cap_pf: f64,
    /// Minimum clock period over the clock-to-output time.
    pub period_per_tcq: f64,
    /// Minimum pulse width over the minimum period; 0 writes no minimum pulse width.
    pub pulse_per_period: f64,
    /// The minimum clock period, when it is a constant and not `period_per_tcq` times the clock
    /// to output time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_period_ns: Option<f64>,
    /// The capacitance of the clock pin, when it differs from `input_cap_pf`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clock_cap_pf: Option<f64>,
    /// The `timing_type` of the output arcs; absent is `falling_edge`, as the efabless files.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_edge: Option<String>,
}

/// Leakage model.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Leakage {
    /// Milliwatts per stored bit.
    pub per_bit_mw: f64,
    /// Milliwatts per macro.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub per_macro_mw: Option<f64>,
}

/// The load axis of the lookup tables and the thresholds the numbers were characterised with (the sources must have `slew_derate_from_library` absent or 1, the default)
/// (Liberty Reference Manual R-2020.09: the threshold attributes of the library group).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Tables {
    /// Output load axis.
    pub load_pf: [f64; 3],
    /// Input threshold in percent of the supply.
    pub input_threshold_pct: f64,
    /// Output threshold in percent of the supply.
    pub output_threshold_pct: f64,
    /// Lower slew threshold in percent.
    pub slew_lower_pct: f64,
    /// Upper slew threshold in percent.
    pub slew_upper_pct: f64,
    /// The supply voltage of the power pin, for the library `voltage_map` (the `pg_pin` needs
    /// a `voltage_name`, Liberty Reference Manual R-2020.09 p209).
    pub supply_v: f64,
    /// The names of the supply and ground in the `voltage_map`; absent is `VCCD1` and `VSSD1`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voltage_names: Option<[String; 2]>,
    /// The units the Liberty file is written in, those of the kit it joins (a timer refuses
    /// libraries that disagree); absent is ns and pF. The profile itself holds ns and pF.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub small_units: Option<bool>,
}

/// The fit error of one quantity.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FitError {
    /// The quantity.
    pub quantity: String,
    /// The model terms, in words.
    pub model: String,
    /// The points the fit used.
    pub points: u32,
    /// Largest relative error on the points themselves, in percent.
    pub in_sample_max_pct: f64,
    /// Largest relative error of the leave-one-out fit, in percent.
    pub loo_max_pct: f64,
    /// The bound the quantity is held to, in percent. The bounds are set by the project
    /// (proposed); no source gives them.
    pub bound_pct: f64,
    /// Whether the leave-one-out error is within the bound.
    pub met: bool,
    /// Where the data miss the bound or cover little.
    pub note: String,
}

/// A further macro of an older `OpenRAM` release, used by the fits of area, height, clock to q
/// and leakage only (its setup, hold and other constants differ from the efabless release).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FurtherRow {
    /// The macro name.
    pub name: String,
    /// Where the numbers were read from.
    pub source: String,
    /// How the words per row were obtained.
    pub mux_note: String,
    /// Words.
    pub words: u32,
    /// Bits per word.
    pub bits: u32,
    /// Words per row.
    pub mux: u32,
    /// LEF width in microns.
    pub width_um: f64,
    /// LEF height in microns.
    pub height_um: f64,
    /// Liberty area in square microns.
    pub area_um2: f64,
    /// Clock to output at the smallest load in ns.
    pub tcq_ns: f64,
    /// Liberty cell leakage in mW.
    pub leakage_mw: f64,
}

/// One efabless macro: the inputs of the fit and the numbers it was read from.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DataRow {
    /// The macro name.
    pub name: String,
    /// The repository, commit and file the numbers were read from.
    pub source: String,
    /// The licence of the source.
    pub licence: String,
    /// Words.
    pub words: u32,
    /// Bits per word.
    pub bits: u32,
    /// Words per row.
    pub mux: u32,
    /// Array rows.
    pub rows: u32,
    /// Array columns.
    pub cols: u32,
    /// LEF width in microns.
    pub width_um: f64,
    /// LEF height in microns.
    pub height_um: f64,
    /// Liberty area in square microns.
    pub area_um2: f64,
    /// Clock to output at the smallest load in ns.
    pub tcq_ns: f64,
    /// Liberty cell leakage in mW.
    pub leakage_mw: f64,
    /// Minimum period in ns.
    pub min_period_ns: f64,
}

impl Profile {
    /// The built-in profile.
    ///
    /// # Panics
    /// If the built-in file does not parse; a test checks it.
    #[must_use]
    #[allow(
        clippy::expect_used,
        reason = "the file is built in and a test parses it"
    )]
    pub fn builtin() -> Profile {
        toml::from_str(PROFILE_TOML).expect("the built-in SRAM profile parses")
    }

    /// The built-in profile named `name`.
    ///
    /// # Errors
    /// No built-in profile has the name.
    pub fn named(name: &str) -> anyhow::Result<Profile> {
        for text in [PROFILE_TOML, FAKERAM_TOML] {
            let p: Profile = toml::from_str(text)?;
            if p.profile.name == name {
                return Ok(p);
            }
        }
        anyhow::bail!(
            "profile {name} is not available; the built-in profiles are sky130-openram-v1 and asap7-fakeram2-v1"
        )
    }

    /// The text of this profile, which the hash of a view covers.
    #[must_use]
    pub fn text(&self) -> &'static str {
        if self.fakeram.is_some() {
            FAKERAM_TOML
        } else {
            PROFILE_TOML
        }
    }

    /// The fit error of a quantity.
    #[must_use]
    pub fn error(&self, quantity: &str) -> Option<&FitError> {
        self.fit.iter().find(|f| f.quantity == quantity)
    }
}
