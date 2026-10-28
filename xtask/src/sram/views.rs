//! The generator: a spec and a profile in, a LEF and a Liberty file out.
//!
//! The views follow the OpenRAM sky130 macros (names, buses, sides, tables), see the design
//! page `sram-abstract-views`. Everything is computed in integer database units or rounded to
//! fixed decimals, so the same input gives the same bytes.

use std::fmt::Write as _;
use std::path::Path;

use anyhow::{Context, Result, anyhow, bail};
use serde::Deserialize;
use sha2::{Digest, Sha256};

use super::profile::{PROFILE_TOML, Profile};

/// Database units per micron of the generated LEF.
pub const DBU: i64 = 1000;

/// The spec file.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpecFile {
    /// The profile the spec asks for.
    pub profile: SpecProfile,
    /// The macros to generate.
    #[serde(rename = "macro")]
    pub macros: Vec<MacroSpec>,
}

/// The `[profile]` table of a spec.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpecProfile {
    /// The profile name; only the built-in profile exists.
    pub name: String,
}

/// The ports of the memory.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
pub enum Ports {
    /// One read and write port.
    #[serde(rename = "1rw")]
    OneRw,
    /// One read and write port and one read port.
    #[serde(rename = "1rw1r")]
    OneRwOneR,
}

/// One macro of a spec.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MacroSpec {
    /// The cell name: the LEF `MACRO` and the Liberty `cell`.
    pub name: String,
    /// Words, a power of two.
    pub words: u32,
    /// Bits per word.
    pub bits: u32,
    /// Words per array row, a power of two that divides `words`. Without it the generator
    /// takes the smallest value whose array is at most `mux_max_aspect` times taller than
    /// wide, the rule that the OpenRAM logs of the calibration macros show.
    #[serde(default)]
    pub mux: Option<u32>,
    /// The ports.
    pub ports: Ports,
    /// Bits per write mask lane; 0 for a memory without a write mask.
    pub write_mask: u32,
}

/// What the generator needs from the technology LEF.
#[derive(Clone, Debug)]
pub struct Tech {
    /// Site width in DBU.
    pub site_w: i64,
    /// Row height (site height) in DBU.
    pub row_h: i64,
    /// Pitch and offset of the layer of the bottom and top pins, in DBU.
    pub vertical: (i64, i64),
    /// Pitch and offset of the layer of the left and right pins, in DBU.
    pub horizontal: (i64, i64),
}

impl Tech {
    /// Reads the technology LEF named by the profile.
    ///
    /// # Errors
    /// The file does not read, has another `DATABASE MICRONS`, or lacks the site or a layer.
    pub fn from_lef(path: &Path, profile: &Profile) -> Result<Tech> {
        let bytes = std::fs::read(path).with_context(|| path.display().to_string())?;
        let (lef, _) = sc_io::lef::read(&bytes, &path.display().to_string())
            .map_err(|d| anyhow!("{}: {d:?}", path.display()))?;
        if lef.dbu_per_micron.as_ref().map(|d| d.value) != Some(1000) {
            bail!("the technology LEF must have DATABASE MICRONS 1000");
        }
        let dbu = |v: f64| -> Result<i64> {
            let r = (v * 1000.0).round();
            if (r - v * 1000.0).abs() > 1e-6 {
                bail!("{v} is not a whole number of database units");
            }
            #[allow(clippy::cast_possible_truncation, reason = "a rounded layer pitch")]
            Ok(r as i64)
        };
        let site = lef
            .sites
            .iter()
            .find(|s| s.name == profile.tech.site)
            .ok_or_else(|| anyhow!("the technology has no site {}", profile.tech.site))?;
        let layer = |name: &str| -> Result<(i64, i64)> {
            let l = lef
                .layers
                .iter()
                .find(|l| l.name == name)
                .ok_or_else(|| anyhow!("the technology has no layer {name}"))?;
            let p = l
                .pitch
                .ok_or_else(|| anyhow!("layer {name} has no PITCH"))?;
            let o = l.offset.unwrap_or((p.0 / 2.0, p.1 / 2.0));
            // A vertical layer has its tracks along x, a horizontal one along y.
            let dir = l.direction.as_deref().unwrap_or("");
            Ok(if dir == "VERTICAL" {
                (dbu(p.0)?, dbu(o.0)?)
            } else {
                (dbu(p.1)?, dbu(o.1)?)
            })
        };
        Ok(Tech {
            site_w: dbu(site.size.0)?,
            row_h: dbu(site.size.1)?,
            vertical: layer(&profile.tech.vertical_pin_layer)?,
            horizontal: layer(&profile.tech.horizontal_pin_layer)?,
        })
    }
}

/// The generated files and a summary line.
pub struct Views {
    /// The LEF text.
    pub lef: String,
    /// The Liberty text.
    pub lib: String,
    /// One line for the console: size, area, the numbers.
    pub summary: String,
    /// Warnings (`extrapolated` and similar), one per line.
    pub warnings: Vec<String>,
}

/// Parses a spec file.
///
/// # Errors
/// The TOML does not parse, has an unknown key, or names another profile.
pub fn parse_spec(text: &str, profile: &Profile) -> Result<SpecFile> {
    let s: SpecFile = toml::from_str(text).context("the spec does not parse")?;
    if s.profile.name != profile.profile.name {
        bail!(
            "profile {} is not available; the built-in profile is {}",
            s.profile.name,
            profile.profile.name
        );
    }
    if s.macros.is_empty() {
        bail!("the spec has no [[macro]]");
    }
    Ok(s)
}

fn is_identifier(s: &str) -> bool {
    let mut c = s.chars();
    c.next()
        .is_some_and(|f| f.is_ascii_alphabetic() || f == '_')
        && c.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// The mux when the spec gives none: the smallest power of two whose array is at most
/// `max_aspect` times taller than wide.
fn default_mux(words: u32, bits: u32, max_aspect: f64) -> u32 {
    let mut mux = 1;
    while mux < words && f64::from(words / mux) / f64::from(bits * mux) > max_aspect {
        mux *= 2;
    }
    mux
}

/// Checks a macro spec and fills in the mux.
fn resolve(spec: &MacroSpec, p: &Profile, force: bool) -> Result<(u32, Vec<String>)> {
    let mut warnings = Vec::new();
    let n = &spec.name;
    if !is_identifier(n) {
        bail!(
            "macro name `{n}` is not an identifier (letters, digits and `_`, not starting with a digit)"
        );
    }
    if spec.words < 2 || !spec.words.is_power_of_two() {
        bail!(
            "{n}: words is {}, it must be a power of two of at least 2",
            spec.words
        );
    }
    if spec.bits == 0 || spec.bits > 4096 {
        bail!("{n}: bits is {}, it must be between 1 and 4096", spec.bits);
    }
    if spec.write_mask != 0
        && (spec.write_mask > spec.bits || !spec.bits.is_multiple_of(spec.write_mask))
    {
        bail!(
            "{n}: write_mask is {}, it must be 0 or divide bits ({})",
            spec.write_mask,
            spec.bits
        );
    }
    let mux = if let Some(m) = spec.mux {
        if m == 0 || !m.is_power_of_two() || !spec.words.is_multiple_of(m) {
            bail!(
                "{n}: mux is {m}, it must be a power of two that divides words ({})",
                spec.words
            );
        }
        m
    } else {
        let m = default_mux(spec.words, spec.bits, p.area.mux_max_aspect);
        warnings.push(format!(
            "{n}: mux not given, using {m} (the smallest with array rows at most {} times the columns)",
            p.area.mux_max_aspect
        ));
        m
    };
    // The envelope: warn outside, refuse past a factor of two.
    let e = &p.envelope;
    let total = u64::from(spec.words) * u64::from(spec.bits);
    let checks = [
        (
            "words",
            u64::from(spec.words),
            u64::from(e.words_min),
            u64::from(e.words_max),
        ),
        (
            "bits",
            u64::from(spec.bits),
            u64::from(e.bits_min),
            u64::from(e.bits_max),
        ),
        (
            "total bits",
            total,
            u64::from(e.total_bits_min),
            u64::from(e.total_bits_max),
        ),
    ];
    for (what, v, lo, hi) in checks {
        if v < lo || v > hi {
            warnings.push(format!(
                "{n}: extrapolated, {what} {v} is outside the fitted range {lo} to {hi}"
            ));
        }
        if v * 2 < lo || v > hi * 2 {
            let why = format!(
                "{n}: {what} {v} is more than a factor of two outside the fitted range {lo} to {hi}"
            );
            if !force {
                bail!("{why}; pass --force to generate anyway");
            }
            warnings.push(format!("{why}, generated with --force"));
        }
    }
    Ok((mux, warnings))
}

/// Rounds to `decimals` places and prints without trailing zeros.
fn dec(v: f64, decimals: usize) -> String {
    let s = format!("{v:.decimals$}");
    let s = if s.contains('.') {
        s.trim_end_matches('0').trim_end_matches('.').to_owned()
    } else {
        s
    };
    if s == "-0" { "0".to_owned() } else { s }
}

/// Database units as microns with up to three decimals.
fn um(v: i64) -> String {
    let sign = if v < 0 { "-" } else { "" };
    let a = v.abs();
    let s = format!("{sign}{}.{:03}", a / DBU, a % DBU);
    s.trim_end_matches('0').trim_end_matches('.').to_owned()
}

fn ceil_div(a: i64, b: i64) -> i64 {
    (a + b - 1) / b
}

/// The size of the macro in DBU, snapped up to whole sites and whole rows.
fn size(spec: &MacroSpec, mux: u32, p: &Profile, tech: &Tech) -> (i64, i64) {
    let rows = f64::from(spec.words / mux);
    let height_um = p.area.row_um * rows + p.area.base_um;
    #[allow(
        clippy::cast_possible_truncation,
        reason = "a macro is far below 2^53 DBU"
    )]
    let h0 = (height_um * 1000.0).round() as i64;
    let h = ceil_div(h0.max(1), tech.row_h) * tech.row_h;
    let area_um2 = p.area.bit_um2 * f64::from(spec.words) * f64::from(spec.bits)
        + p.area.bit_column_um2 * f64::from(spec.bits);
    #[allow(
        clippy::cast_possible_truncation,
        reason = "a macro is far below 2^53 DBU^2"
    )]
    let w0 = (area_um2 * 1e6 / h as f64).round() as i64;
    let w = ceil_div(w0.max(1), tech.site_w) * tech.site_w;
    (w, h)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Side {
    Bottom,
    Left,
    Top,
    Right,
}

#[derive(Debug)]
struct PinOut {
    name: String,
    output: bool,
    side: Side,
    /// `[x0, y0, x1, y1]` in DBU.
    rect: [i64; 4],
}

/// The signal pins of a macro: names of OpenRAM, on the sides of OpenRAM.
fn pin_groups(spec: &MacroSpec) -> Vec<(Side, Vec<(String, bool)>)> {
    let abits = spec.words.ilog2();
    let bus = |base: &str, n: u32, out: bool| -> Vec<(String, bool)> {
        (0..n).map(|i| (format!("{base}[{i}]"), out)).collect()
    };
    let nmask = spec.bits.checked_div(spec.write_mask).unwrap_or(0);
    let mut bottom = bus("din0", spec.bits, false);
    bottom.extend(bus("wmask0", nmask, false));
    bottom.extend(bus("dout0", spec.bits, true));
    let mut left = vec![
        ("csb0".to_owned(), false),
        ("web0".to_owned(), false),
        ("clk0".to_owned(), false),
    ];
    left.extend(bus("addr0", abits, false));
    let mut groups = vec![(Side::Bottom, bottom), (Side::Left, left)];
    if spec.ports == Ports::OneRwOneR {
        groups.push((Side::Top, bus("dout1", spec.bits, true)));
        let mut right = vec![("csb1".to_owned(), false), ("clk1".to_owned(), false)];
        right.extend(bus("addr1", abits, false));
        groups.push((Side::Right, right));
    }
    groups
}

/// Places the pins on the tracks of their layer.
fn place_pins(spec: &MacroSpec, w: i64, h: i64, p: &Profile, tech: &Tech) -> Result<Vec<PinOut>> {
    let margin = (p.tech.pin_margin_um * 1000.0).round() as i64;
    let stub_w = 380;
    let stub_l = 1060;
    let mut out = Vec::new();
    for (side, pins) in pin_groups(spec) {
        let (len, (pitch, offset)) = match side {
            Side::Bottom | Side::Top => (w, tech.vertical),
            Side::Left | Side::Right => (h, tech.horizontal),
        };
        let step = pitch * i64::from(p.tech.pin_pitch_tracks);
        // First track at or after the margin.
        let first = offset + ceil_div((margin - offset).max(0), pitch) * pitch;
        let last_needed = first + step * (i64::try_from(pins.len()).unwrap_or(i64::MAX) - 1);
        if last_needed + stub_w / 2 + margin > len {
            bail!(
                "{}: {} pins on one edge of {} microns need {} microns at {} microns apart, with a margin of {} microns",
                spec.name,
                pins.len(),
                um(len),
                um(last_needed + margin),
                um(step),
                um(margin)
            );
        }
        for (k, (name, output)) in pins.into_iter().enumerate() {
            let c = first + step * i64::try_from(k).unwrap_or(0);
            let rect = match side {
                Side::Bottom => [c - stub_w / 2, 0, c + stub_w / 2, stub_l],
                Side::Top => [c - stub_w / 2, h - stub_l, c + stub_w / 2, h],
                Side::Left => [0, c - stub_w / 2, stub_l, c + stub_w / 2],
                Side::Right => [w - stub_l, c - stub_w / 2, w, c + stub_w / 2],
            };
            out.push(PinOut {
                name,
                output,
                side,
                rect,
            });
        }
    }
    Ok(out)
}

/// The text of the property that marks the view, with the error bounds of the profile.
fn property_text(p: &Profile) -> String {
    let bound = |q: &str| p.error(q).map_or(0.0, |e| e.loo_max_pct.ceil());
    let timing = [
        "clock_to_q",
        "setup",
        "hold",
        "input_cap",
        "load_slope",
        "min_period",
    ]
    .iter()
    .map(|q| bound(q))
    .fold(0.0_f64, f64::max);
    format!(
        "{} abstract estimate: area +-{}%, timing +-{}%, leakage +-{}% (leave-one-out)",
        p.profile.name,
        dec(bound("area").max(bound("height")), 0),
        dec(timing, 0),
        dec(bound("leakage"), 0)
    )
}

fn content_hash(spec: &MacroSpec, mux: u32, ports: &str) -> String {
    let mut h = Sha256::new();
    h.update(PROFILE_TOML.as_bytes());
    h.update(
        format!(
            "{}|{}|{}|{}|{}|{}",
            spec.name, spec.words, spec.bits, mux, ports, spec.write_mask
        )
        .as_bytes(),
    );
    h.finalize().iter().take(8).fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// The numbers of the model for one macro.
struct Numbers {
    tcq: f64,
    leakage: f64,
    period: f64,
    pulse: f64,
}

fn numbers(spec: &MacroSpec, p: &Profile) -> Numbers {
    let t = &p.timing;
    let tcq = t.tcq_offset_ns
        + t.tcq_per_log2_words_ns * f64::from(spec.words).log2()
        + t.tcq_per_log2_bits_ns * f64::from(spec.bits).log2();
    let period = t.period_per_tcq * tcq;
    Numbers {
        tcq,
        leakage: p.leakage.per_bit_mw * f64::from(spec.words) * f64::from(spec.bits),
        period,
        pulse: t.pulse_per_period * period,
    }
}

/// Generates the views of one macro.
///
/// # Errors
/// The spec is invalid, is more than a factor of two outside the profile envelope (without
/// `force`), or the pins do not fit on the edges.
pub fn generate(spec: &MacroSpec, p: &Profile, tech: &Tech, force: bool) -> Result<Views> {
    let (mux, mut warnings) = resolve(spec, p, force)?;
    let (w, h) = size(spec, mux, p, tech);
    let pins = place_pins(spec, w, h, p, tech)?;
    let n = numbers(spec, p);
    let ports = match spec.ports {
        Ports::OneRw => "1rw",
        Ports::OneRwOneR => "1rw1r",
    };
    let hash = content_hash(spec, mux, ports);
    let area_um2 = (w as f64) * (h as f64) / 1e6;
    let prop = property_text(p);
    let header = format!(
        "Generated by `cargo xtask sram gen` (profile {}, content hash {hash}).\n\
         {} words x {} bits, {} words per row, ports {ports}, write mask {} bits.\n\
         An abstract estimated view, not a layout: {prop}.",
        p.profile.name, spec.words, spec.bits, mux, spec.write_mask
    );
    let lef = lef_text(spec, &pins, w, h, &prop, &header);
    let lib = lib_text(spec, p, &n, w, h, &header);
    let summary = format!(
        "{}: {} x {} um, area {} um2, clock to q {} ns, leakage {} mW, {} pins",
        spec.name,
        um(w),
        um(h),
        dec(area_um2, 3),
        dec(n.tcq, 4),
        dec(n.leakage, 6),
        pins.len() + 2
    );
    warnings.sort();
    Ok(Views {
        lef,
        lib,
        summary,
        warnings,
    })
}

fn lef_text(spec: &MacroSpec, pins: &[PinOut], w: i64, h: i64, prop: &str, header: &str) -> String {
    let mut s = String::new();
    for line in header.lines() {
        let _ = writeln!(s, "# {line}");
    }
    s.push_str("VERSION 5.8 ;\nBUSBITCHARS \"[]\" ;\nDIVIDERCHAR \"/\" ;\n");
    s.push_str("UNITS\n  DATABASE MICRONS 1000 ;\nEND UNITS\n");
    s.push_str("PROPERTYDEFINITIONS\n  MACRO sc_abstract STRING ;\nEND PROPERTYDEFINITIONS\n");
    let _ = writeln!(s, "MACRO {}", spec.name);
    s.push_str("  CLASS BLOCK ;\n  ORIGIN 0 0 ;\n");
    let _ = writeln!(s, "  SIZE {} BY {} ;", um(w), um(h));
    s.push_str("  SYMMETRY X Y R90 ;\n");
    let _ = writeln!(s, "  PROPERTY sc_abstract \"{prop}\" ;");
    for p in pins {
        let layer = match p.side {
            Side::Bottom | Side::Top => "met4",
            Side::Left | Side::Right => "met3",
        };
        let _ = writeln!(s, "  PIN {}", p.name);
        let _ = writeln!(
            s,
            "    DIRECTION {} ;",
            if p.output { "OUTPUT" } else { "INPUT" }
        );
        s.push_str("    USE SIGNAL ;\n    PORT\n");
        let _ = writeln!(s, "      LAYER {layer} ;");
        let _ = writeln!(
            s,
            "        RECT {} {} {} {} ;",
            um(p.rect[0]),
            um(p.rect[1]),
            um(p.rect[2]),
            um(p.rect[3])
        );
        s.push_str("    END\n");
        let _ = writeln!(s, "  END {}", p.name);
    }
    // The supply rings: vssd1 outside, vccd1 inside, on met3 and met4 like the OpenRAM macros.
    let ring = |name: &str, usage: &str, outer: i64, wd: i64| {
        let (a, b) = (outer, outer + wd);
        let mut r = String::new();
        let _ = writeln!(r, "  PIN {name}");
        r.push_str("    DIRECTION INOUT ;\n");
        let _ = writeln!(r, "    USE {usage} ;");
        r.push_str("    SHAPE ABUTMENT ;\n    PORT\n");
        for (layer, rect) in [
            ("met4", [a, a, b, h - a]),
            ("met4", [w - b, a, w - a, h - a]),
            ("met3", [a, a, w - a, b]),
            ("met3", [a, h - b, w - a, h - a]),
        ] {
            let _ = writeln!(r, "      LAYER {layer} ;");
            let _ = writeln!(
                r,
                "        RECT {} {} {} {} ;",
                um(rect[0]),
                um(rect[1]),
                um(rect[2]),
                um(rect[3])
            );
        }
        r.push_str("    END\n");
        let _ = writeln!(r, "  END {name}");
        r
    };
    s.push_str(&ring("vccd1", "POWER", 4760, 1740));
    s.push_str(&ring("vssd1", "GROUND", 1360, 1740));
    // Blockages: met1 and met2 over the macro, met3 and met4 inside the rings and pins.
    s.push_str("  OBS\n");
    let obs = |layer: &str, inset: i64| {
        format!(
            "    LAYER {layer} ;\n      RECT {} {} {} {} ;\n",
            um(inset),
            um(inset),
            um(w - inset),
            um(h - inset)
        )
    };
    s.push_str(&obs("met1", 620));
    s.push_str(&obs("met2", 620));
    s.push_str(&obs("met3", 7000));
    s.push_str(&obs("met4", 7000));
    s.push_str("  END\n");
    let _ = writeln!(s, "END {}", spec.name);
    s.push_str("END LIBRARY\n");
    s
}

#[allow(
    clippy::too_many_lines,
    reason = "the text of the Liberty file, in order"
)]
fn lib_text(spec: &MacroSpec, p: &Profile, n: &Numbers, w: i64, h: i64, header: &str) -> String {
    let t = &p.timing;
    let nmask = spec.bits.checked_div(spec.write_mask).unwrap_or(0);
    let abits = spec.words.ilog2();
    let area = format!("{}.{:06}", (w * h) / 1_000_000, (w * h) % 1_000_000);
    let area = area.trim_end_matches('0').trim_end_matches('.').to_owned();
    let cap = dec(t.input_cap_pf, 6);
    let slews = p.tables.slew_ns.map(|v| dec(v, 6)).join(", ");
    let loads = p.tables.load_pf.map(|v| dec(v, 7)).join(", ");
    let table = |vals: [f64; 3], decimals: usize| -> String {
        let row = vals.map(|v| dec(v, decimals)).join(", ");
        let rows = [row.clone(), row.clone(), row];
        format!(
            "values(\"{}\",\\\n                   \"{}\",\\\n                   \"{}\");",
            rows[0], rows[1], rows[2]
        )
    };
    let delay = [0, 1, 2]
        .map(|j| n.tcq + t.load_slope_ns_per_pf * (p.tables.load_pf[j] - p.tables.load_pf[0]));
    let constraint = |v: f64| table([v, v, v], 4);

    let mut s = String::new();
    s.push_str("/*\n");
    for line in header.lines() {
        let _ = writeln!(s, " * {line}");
    }
    s.push_str(" */\n");
    let _ = writeln!(
        s,
        "library ({}_{}_lib) {{",
        spec.name,
        p.profile.corner.to_uppercase()
    );
    s.push_str(
        "    delay_model : \"table_lookup\";\n    time_unit : \"1ns\" ;\n    voltage_unit : \"1V\" ;\n    \
         current_unit : \"1mA\" ;\n    resistance_unit : \"1kohm\" ;\n    capacitive_load_unit(1, pF) ;\n    \
         leakage_power_unit : \"1mW\" ;\n    pulling_resistance_unit :\"1kohm\" ;\n",
    );
    s.push_str(
        "    operating_conditions(OC) {\n    process : 1.0 ;\n    voltage : 1.8 ;\n    temperature : 25;\n    }\n\n",
    );
    s.push_str(
        "    input_threshold_pct_fall       :  50.0 ;\n    output_threshold_pct_fall      :  50.0 ;\n    \
         input_threshold_pct_rise       :  50.0 ;\n    output_threshold_pct_rise      :  50.0 ;\n    \
         slew_lower_threshold_pct_fall  :  10.0 ;\n    slew_upper_threshold_pct_fall  :  90.0 ;\n    \
         slew_lower_threshold_pct_rise  :  10.0 ;\n    slew_upper_threshold_pct_rise  :  90.0 ;\n\n",
    );
    s.push_str(
        "    nom_voltage : 1.8;\n    nom_temperature : 25;\n    nom_process : 1.0;\n    \
         default_cell_leakage_power    : 0.0 ;\n    default_leakage_power_density : 0.0 ;\n    \
         default_input_pin_cap    : 1.0 ;\n    default_inout_pin_cap    : 1.0 ;\n    \
         default_output_pin_cap   : 0.0 ;\n    default_max_transition   : 0.5 ;\n    \
         default_fanout_load      : 1.0 ;\n    default_max_fanout   : 4.0 ;\n    \
         default_connection_class : universal ;\n\n",
    );
    s.push_str("    voltage_map ( VCCD1, 1.8 );\n    voltage_map ( VSSD1, 0 );\n\n");
    let _ = write!(
        s,
        "    lu_table_template(CELL_TABLE) {{\n        variable_1 : input_net_transition;\n        \
         variable_2 : total_output_net_capacitance;\n        index_1(\"{slews}\");\n        \
         index_2(\"{loads}\");\n    }}\n\n"
    );
    let _ = write!(
        s,
        "    lu_table_template(CONSTRAINT_TABLE) {{\n        variable_1 : related_pin_transition;\n        \
         variable_2 : constrained_pin_transition;\n        index_1(\"{slews}\");\n        \
         index_2(\"{slews}\");\n    }}\n\n    default_operating_conditions : OC;\n\n"
    );
    let ty = |name: &str, width: u32| {
        format!(
            "    type ({name}) {{\n    base_type : array;\n    data_type : bit;\n    bit_width : {width};\n    \
             bit_from : {};\n    bit_to : 0;\n    }}\n\n",
            width - 1
        )
    };
    s.push_str(&ty("data", spec.bits));
    s.push_str(&ty("addr", abits));
    if nmask > 0 {
        s.push_str(&ty("wmask", nmask));
    }
    let _ = write!(
        s,
        "    cell ({}) {{\n    memory() {{\n    type : ram;\n    address_width : {abits};\n    word_width : {};\n    }}\n    \
         interface_timing : true;\n    dont_use : true;\n    map_only : true;\n    dont_touch : true;\n    \
         area : {area};\n\n    pg_pin(vccd1) {{\n         voltage_name : VCCD1;\n         pg_type : primary_power;\n    }}\n\n    \
         pg_pin(vssd1) {{\n         voltage_name : VSSD1;\n         pg_type : primary_ground;\n    }}\n\n    \
         leakage_power () {{\n      value : {};\n    }}\n    cell_leakage_power : {};\n",
        spec.name,
        spec.bits,
        dec(n.leakage, 6),
        dec(n.leakage, 6)
    );

    let setup_hold = |indent: &str| {
        let body = format!(
            "timing() {{\n    timing_type : setup_rising;\n    related_pin : \"CLK\";\n    rise_constraint(CONSTRAINT_TABLE) {{\n    {}\n    }}\n    \
             fall_constraint(CONSTRAINT_TABLE) {{\n    {}\n    }}\n}}\ntiming() {{\n    timing_type : hold_rising;\n    related_pin : \"CLK\";\n    \
             rise_constraint(CONSTRAINT_TABLE) {{\n    {}\n    }}\n    fall_constraint(CONSTRAINT_TABLE) {{\n    {}\n    }}\n}}\n",
            constraint(t.setup_ns),
            constraint(t.setup_ns),
            constraint(t.hold_ns),
            constraint(t.hold_ns)
        );
        body.lines().fold(String::new(), |mut acc, l| {
            let _ = writeln!(acc, "{indent}{l}");
            acc
        })
    };
    let input_bus = |s: &mut String, name: &str, ty: &str, width: u32, clk: &str| {
        let _ = write!(
            s,
            "    bus({name}) {{\n        bus_type : {ty};\n        direction : input;\n        capacitance : {cap};\n        max_transition : 0.04;\n        \
             pin({name}[{}:0]) {{\n{}        }}\n    }}\n",
            width - 1,
            setup_hold("        ").replace("\"CLK\"", &format!("\"{clk}\""))
        );
    };
    let input_pin = |s: &mut String, name: &str, clk: &str| {
        let _ = write!(
            s,
            "    pin({name}) {{\n        direction : input;\n        capacitance : {cap};\n{}    }}\n",
            setup_hold("        ").replace("\"CLK\"", &format!("\"{clk}\""))
        );
    };
    let output_bus = |s: &mut String, name: &str, clk: &str| {
        let _ = write!(
            s,
            "    bus({name}) {{\n        bus_type : data;\n        direction : output;\n        max_capacitance : {};\n        \
             min_capacitance : {};\n        pin({name}[{}:0]) {{\n            timing() {{\n                timing_sense : non_unate;\n                \
             related_pin : \"{clk}\";\n                timing_type : falling_edge;\n                cell_rise(CELL_TABLE) {{\n                {}\n                }}\n                \
             cell_fall(CELL_TABLE) {{\n                {}\n                }}\n                rise_transition(CELL_TABLE) {{\n                {}\n                }}\n                \
             fall_transition(CELL_TABLE) {{\n                {}\n                }}\n            }}\n        }}\n    }}\n",
            dec(p.tables.load_pf[2], 7),
            dec(p.tables.load_pf[0], 7),
            spec.bits - 1,
            table(delay, 4),
            table(delay, 4),
            table(t.transition_ns, 4),
            table(t.transition_ns, 4)
        );
    };
    let clock_pin = |s: &mut String, name: &str| {
        let _ = write!(
            s,
            "    pin({name}) {{\n        clock : true;\n        direction : input;\n        capacitance : {cap};\n        \
             timing() {{\n            timing_type : \"min_pulse_width\";\n            related_pin : {name};\n            \
             rise_constraint(scalar) {{\n                values(\"{}\");\n            }}\n            fall_constraint(scalar) {{\n                values(\"{}\");\n            }}\n        }}\n        \
             timing() {{\n            timing_type : \"minimum_period\";\n            related_pin : {name};\n            \
             rise_constraint(scalar) {{\n                values(\"{}\");\n            }}\n            fall_constraint(scalar) {{\n                values(\"{}\");\n            }}\n        }}\n    }}\n",
            dec(n.pulse, 4),
            dec(n.pulse, 4),
            dec(n.period, 4),
            dec(n.period, 4)
        );
    };
    input_bus(&mut s, "din0", "data", spec.bits, "clk0");
    output_bus(&mut s, "dout0", "clk0");
    input_bus(&mut s, "addr0", "addr", abits, "clk0");
    if nmask > 0 {
        input_bus(&mut s, "wmask0", "wmask", nmask, "clk0");
    }
    input_pin(&mut s, "csb0", "clk0");
    input_pin(&mut s, "web0", "clk0");
    clock_pin(&mut s, "clk0");
    if spec.ports == Ports::OneRwOneR {
        output_bus(&mut s, "dout1", "clk1");
        input_bus(&mut s, "addr1", "addr", abits, "clk1");
        input_pin(&mut s, "csb1", "clk1");
        clock_pin(&mut s, "clk1");
    }
    s.push_str("    }\n}\n");
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tech() -> Tech {
        Tech {
            site_w: 460,
            row_h: 2720,
            vertical: (920, 460),
            horizontal: (680, 340),
        }
    }

    fn spec(words: u32, bits: u32) -> MacroSpec {
        MacroSpec {
            name: "m".to_owned(),
            words,
            bits,
            mux: None,
            ports: Ports::OneRwOneR,
            write_mask: 8,
        }
    }

    #[test]
    fn the_default_mux_follows_the_openram_rule() {
        // The four calibration macros with logs: 256x32 -> 2, 1024x8 -> 8, 512x32 -> 4, 256x128 -> 1.
        assert_eq!(default_mux(256, 32, 2.0), 2);
        assert_eq!(default_mux(1024, 8, 2.0), 8);
        assert_eq!(default_mux(512, 32, 2.0), 4);
        assert_eq!(default_mux(256, 128, 2.0), 1);
    }

    #[test]
    fn decimals_are_trimmed_and_zero_is_unsigned() {
        assert_eq!(dec(0.339, 4), "0.339");
        assert_eq!(dec(2.0, 3), "2");
        assert_eq!(dec(-0.00001, 3), "0");
        assert_eq!(um(479_780), "479.78");
        assert_eq!(um(1_060), "1.06");
        assert_eq!(um(400_000), "400");
    }

    #[test]
    fn identifiers_are_checked() {
        assert!(is_identifier("sc_sram_256x32"));
        assert!(!is_identifier("2sram"));
        assert!(!is_identifier("a-b"));
        assert!(!is_identifier(""));
    }

    #[test]
    fn size_snaps_to_site_and_row() {
        let p = Profile::builtin();
        let (w, h) = size(&spec(256, 32), 2, &p, &tech());
        assert_eq!(w % 460, 0);
        assert_eq!(h % 2720, 0);
    }

    #[test]
    fn a_bad_spec_names_the_problem() {
        let p = Profile::builtin();
        let mut s = spec(100, 8);
        let e = resolve(&s, &p, false).unwrap_err().to_string();
        assert!(e.contains("words is 100"), "{e}");
        s = spec(256, 8);
        s.write_mask = 3;
        let e = resolve(&s, &p, false).unwrap_err().to_string();
        assert!(e.contains("write_mask is 3"), "{e}");
        s = spec(256, 8);
        s.mux = Some(3);
        let e = resolve(&s, &p, false).unwrap_err().to_string();
        assert!(e.contains("mux is 3"), "{e}");
        s = spec(256, 8);
        s.name = "1x".to_owned();
        let e = resolve(&s, &p, false).unwrap_err().to_string();
        assert!(e.contains("not an identifier"), "{e}");
    }

    #[test]
    fn outside_the_envelope_warns_and_far_outside_refuses() {
        let p = Profile::builtin();
        // 2048 words is outside 64..1024 but within a factor of two.
        let (_, w) = resolve(&spec(2048, 16), &p, false).unwrap();
        assert!(
            w.iter().any(|m| m.contains("extrapolated, words 2048")),
            "{w:?}"
        );
        let e = resolve(&spec(8192, 16), &p, false).unwrap_err().to_string();
        assert!(e.contains("more than a factor of two"), "{e}");
    }

    #[test]
    fn too_many_pins_for_an_edge_is_an_error() {
        let p = Profile::builtin();
        let s = spec(64, 128);
        let (w, h) = (100_000, 100_000);
        let e = place_pins(&s, w, h, &p, &tech()).unwrap_err().to_string();
        assert!(e.contains("pins on one edge"), "{e}");
    }
}
