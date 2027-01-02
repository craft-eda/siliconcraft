//! The generator: a spec and a profile in, a LEF and a Liberty file out.
//!
//! The views have the pin names and sides of the `OpenRAM` sky130 macros and are written from the
//! LEF and Liberty references, see the design page `sram-abstract-views`. Everything is computed in integer database units or rounded to
//! fixed decimals, so the same input gives the same bytes.

use std::fmt::Write as _;
use std::path::Path;

use anyhow::{Context, Result, anyhow, bail};
use serde::Deserialize;
use sha2::{Digest, Sha256};

use super::fakeram;
use super::profile::Profile;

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
    /// The name of a built-in profile.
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
#[derive(Clone, Debug, PartialEq, Deserialize)]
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
    /// wide, the rule that the `OpenRAM` logs of the calibration macros show.
    #[serde(default)]
    pub mux: Option<u32>,
    /// The ports.
    pub ports: Ports,
    /// Bits per write mask lane; 0 for a memory without a write mask. When it does not divide
    /// `bits`, the last lane holds the bits that remain.
    pub write_mask: u32,
    /// The names of the pins of port 0, for a `1rw` memory whose instances name them so.
    /// Without it the pins have the `OpenRAM` names (`clk0`, `csb0`, `web0`, `addr0`, `din0`,
    /// `dout0`, `wmask0`).
    #[serde(default)]
    pub pin_names: Option<PinNames>,
}

/// The pin names of port 0 of a `1rw` memory. The views carry no logic function, so the
/// active level of a pin (`csb0` is active low, a select named here may be active high) is
/// not in them.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PinNames {
    /// The clock (`clk0`).
    pub clk: String,
    /// The chip select (`csb0`).
    pub select: String,
    /// The write enable (`web0`).
    pub write_enable: String,
    /// The address bus (`addr0`).
    pub addr: String,
    /// The write data bus (`din0`).
    pub din: String,
    /// The read data bus (`dout0`).
    pub dout: String,
    /// The write mask bus (`wmask0`), needed when `write_mask` is not 0.
    #[serde(default)]
    pub wmask: Option<String>,
    /// More input pins on the edge of the clock, with the input capacitance of the profile and
    /// no timing arc: inputs of the instances that the memory does not use, such as a reset.
    #[serde(default)]
    pub extra_inputs: Vec<String>,
    /// The power pin (`vccd1`).
    #[serde(default)]
    pub power: Option<String>,
    /// The ground pin (`vssd1`).
    #[serde(default)]
    pub ground: Option<String>,
}

/// The write mask lanes: `bits / write_mask` rounded up, 0 without a write mask.
pub(super) fn mask_lanes(spec: &MacroSpec) -> u32 {
    if spec.write_mask == 0 {
        0
    } else {
        spec.bits.div_ceil(spec.write_mask)
    }
}

/// The names that the views use, from the spec.
pub(super) struct Names {
    pub clk: String,
    pub select: String,
    pub write_enable: String,
    pub addr: String,
    pub din: String,
    pub dout: String,
    pub wmask: String,
    pub extra_inputs: Vec<String>,
    pub power: String,
    pub ground: String,
}

impl Names {
    /// The names of `spec`; without `pin_names` the default names of the profile.
    pub(super) fn of(spec: &MacroSpec, p: &Profile) -> Names {
        if p.fakeram.is_some() {
            return fakeram::names(spec);
        }
        match &spec.pin_names {
            Some(p) => Names {
                clk: p.clk.clone(),
                select: p.select.clone(),
                write_enable: p.write_enable.clone(),
                addr: p.addr.clone(),
                din: p.din.clone(),
                dout: p.dout.clone(),
                wmask: p.wmask.clone().unwrap_or_default(),
                extra_inputs: p.extra_inputs.clone(),
                power: p.power.clone().unwrap_or_else(|| "vccd1".to_owned()),
                ground: p.ground.clone().unwrap_or_else(|| "vssd1".to_owned()),
            },
            None => Names {
                clk: "clk0".to_owned(),
                select: "csb0".to_owned(),
                write_enable: "web0".to_owned(),
                addr: "addr0".to_owned(),
                din: "din0".to_owned(),
                dout: "dout0".to_owned(),
                wmask: "wmask0".to_owned(),
                extra_inputs: Vec::new(),
                power: "vccd1".to_owned(),
                ground: "vssd1".to_owned(),
            },
        }
    }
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
        // The rules of the profile snap the size and place the pins.
        if profile.fakeram.is_some() {
            return Ok(Tech {
                site_w: 0,
                row_h: 0,
                vertical: (0, 0),
                horizontal: (0, 0),
            });
        }
        let bytes = std::fs::read(path).with_context(|| path.display().to_string())?;
        let (lef, _) = craft_lef::read(&bytes, &path.display().to_string())
            .map_err(|d| anyhow!("{}: {d:?}", path.display()))?;
        if lef.dbu_per_micron.as_ref().map(|d| d.value) != Some(1000) {
            bail!("the technology LEF must have DATABASE MICRONS 1000");
        }
        #[allow(clippy::cast_possible_truncation, reason = "a rounded layer pitch")]
        let dbu = |v: f64| -> Result<i64> {
            let r = (v * 1000.0).round();
            if (r - v * 1000.0).abs() > 1e-6 {
                bail!("{v} is not a whole number of database units");
            }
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
/// The TOML does not parse, has an unknown key, or names a profile that is not built in.
pub fn parse_spec(text: &str) -> Result<(SpecFile, Profile)> {
    let s: SpecFile = toml::from_str(text).context("the spec does not parse")?;
    let profile = Profile::named(&s.profile.name)?;
    if s.macros.is_empty() {
        bail!("the spec has no [[macro]]");
    }
    Ok((s, profile))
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

/// The first name that `names` holds twice, in name order.
pub fn first_repeat<'a>(names: &[&'a str]) -> Option<&'a str> {
    let mut sorted = names.to_vec();
    sorted.sort_unstable();
    sorted.windows(2).find_map(|w| match w {
        [a, b] if a == b => Some(*a),
        _ => None,
    })
}

/// Checks the pin names of a spec: a `1rw` memory, `wmask` exactly when there is a write mask,
/// identifiers, no name twice.
fn check_pin_names(spec: &MacroSpec) -> Result<()> {
    let n = &spec.name;
    if let Some(pn) = &spec.pin_names {
        if spec.ports != Ports::OneRw {
            bail!("{n}: pin_names is only for a 1rw memory");
        }
        if spec.write_mask != 0 && pn.wmask.is_none() {
            bail!("{n}: pin_names needs wmask for a memory with a write mask");
        }
        if spec.write_mask == 0 && pn.wmask.is_some() {
            bail!("{n}: pin_names has wmask for a memory without a write mask");
        }
        let mut all: Vec<&str> = vec![
            &pn.clk,
            &pn.select,
            &pn.write_enable,
            &pn.addr,
            &pn.din,
            &pn.dout,
        ];
        all.extend(pn.wmask.as_deref());
        all.extend(pn.extra_inputs.iter().map(String::as_str));
        all.extend(pn.power.as_deref());
        all.extend(pn.ground.as_deref());
        for name in &all {
            if !is_identifier(name) {
                bail!("{n}: pin name `{name}` is not an identifier");
            }
        }
        if let Some(name) = first_repeat(&all) {
            bail!("{n}: pin name `{name}` is given twice");
        }
    }
    Ok(())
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
    if spec.write_mask != 0 && spec.write_mask > spec.bits {
        bail!(
            "{n}: write_mask is {}, it must be 0 or at most bits ({})",
            spec.write_mask,
            spec.bits
        );
    }
    check_pin_names(spec)?;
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
                "{n}: extrapolated, {what} {v} is outside the envelope {lo} to {hi}"
            ));
        }
        if v * 2 < lo || v > hi * 2 {
            let why = format!(
                "{n}: {what} {v} is more than a factor of two outside the envelope {lo} to {hi}"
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
pub(super) fn dec(v: f64, decimals: usize) -> String {
    let s = format!("{v:.decimals$}");
    let s = if s.contains('.') {
        s.trim_end_matches('0').trim_end_matches('.').to_owned()
    } else {
        s
    };
    if s == "-0" { "0".to_owned() } else { s }
}

/// Database units as microns with up to three decimals.
pub(super) fn um(v: i64) -> String {
    let sign = if v < 0 { "-" } else { "" };
    let a = v.abs();
    let s = format!("{sign}{}.{:03}", a / DBU, a % DBU);
    s.trim_end_matches('0').trim_end_matches('.').to_owned()
}

pub(super) fn ceil_div(a: i64, b: i64) -> i64 {
    (a + b - 1) / b
}

/// The size of the macro in DBU, snapped up to whole sites and whole rows.
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    reason = "a macro is far below 2^52 database units"
)]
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

/// The signal pins of a macro: names of `OpenRAM`, on the sides of `OpenRAM`.
fn pin_groups(spec: &MacroSpec, p: &Profile) -> Vec<(Side, Vec<(String, bool)>)> {
    let abits = spec.words.ilog2();
    let bus = |base: &str, n: u32, out: bool| -> Vec<(String, bool)> {
        (0..n).map(|i| (format!("{base}[{i}]"), out)).collect()
    };
    let nmask = mask_lanes(spec);
    let names = Names::of(spec, p);
    let mut bottom = bus(&names.din, spec.bits, false);
    bottom.extend(bus(&names.wmask, nmask, false));
    bottom.extend(bus(&names.dout, spec.bits, true));
    let mut left = vec![
        (names.select.clone(), false),
        (names.write_enable.clone(), false),
        (names.clk.clone(), false),
    ];
    left.extend(names.extra_inputs.iter().map(|e| (e.clone(), false)));
    left.extend(bus(&names.addr, abits, false));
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
#[allow(
    clippy::cast_possible_truncation,
    clippy::many_single_char_names,
    reason = "a margin in microns times 1000"
)]
fn place_pins(spec: &MacroSpec, w: i64, h: i64, p: &Profile, tech: &Tech) -> Result<Vec<PinOut>> {
    let margin = (p.tech.pin_margin_um * 1000.0).round() as i64;
    let stub_w = 380;
    let stub_l = 1060;
    let mut out = Vec::new();
    for (side, pins) in pin_groups(spec, p) {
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
        // The pins of the long edges (data and its port) spread over the whole edge between the
        // margins, in order, on every n-th track, as the published macros put them at the pitch
        // of their bit columns; the control pins of a short edge stay together.
        let step = if matches!(side, Side::Bottom | Side::Top) {
            let n = i64::try_from(pins.len()).unwrap_or(i64::MAX).max(1);
            let room = (len - 2 * margin - stub_w).max(0) / n;
            step.max(room / pitch * pitch)
        } else {
            step
        };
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
    if p.fakeram.is_some() {
        return format!(
            "{} abstract estimate: rules and sample values of FakeRAM2.0, values not realistic",
            p.profile.name
        );
    }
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

fn content_hash(spec: &MacroSpec, mux: u32, ports: &str, p: &Profile) -> String {
    let mut h = Sha256::new();
    h.update(p.text().as_bytes());
    h.update(
        format!(
            "{}|{}|{}|{}|{}|{}",
            spec.name, spec.words, spec.bits, mux, ports, spec.write_mask
        )
        .as_bytes(),
    );
    // The default names add nothing, so the views of a spec without `pin_names` keep their
    // hash.
    if let Some(p) = &spec.pin_names {
        h.update(
            format!(
                "|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}",
                p.clk,
                p.select,
                p.write_enable,
                p.addr,
                p.din,
                p.dout,
                p.wmask.as_deref().unwrap_or(""),
                p.extra_inputs.join(","),
                p.power.as_deref().unwrap_or(""),
                p.ground.as_deref().unwrap_or("")
            )
            .as_bytes(),
        );
    }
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
    let period = t.min_period_ns.unwrap_or(t.period_per_tcq * tcq);
    Numbers {
        tcq,
        leakage: p
            .leakage
            .per_macro_mw
            .unwrap_or_else(|| p.leakage.per_bit_mw * f64::from(spec.words) * f64::from(spec.bits)),
        period,
        pulse: t.pulse_per_period * period,
    }
}

/// Generates the views of one macro.
///
/// # Errors
/// The spec is invalid, is more than a factor of two outside the profile envelope (without
/// `force`), or the pins do not fit on the edges.
#[allow(clippy::cast_precision_loss, reason = "an area for printing")]
pub fn generate(spec: &MacroSpec, p: &Profile, tech: &Tech, force: bool) -> Result<Views> {
    let (mux, mut warnings) = resolve(spec, p, force)?;
    let (w, h) = match &p.fakeram {
        Some(rules) => fakeram::size(spec, mux, rules, rules.snap_height_nm),
        None => size(spec, mux, p, tech),
    };
    let n = numbers(spec, p);
    let ports = match spec.ports {
        Ports::OneRw => "1rw",
        Ports::OneRwOneR => "1rw1r",
    };
    let hash = content_hash(spec, mux, ports, p);
    let area_um2 = (w as f64) * (h as f64) / 1e6;
    let prop = property_text(p);
    let header = format!(
        "Generated by `cargo xtask sram gen` (profile {}, content hash {hash}).\n\
         {} words x {} bits, {} words per row, ports {ports}, write mask {} bits.\n\
         An abstract estimated view, not a layout: {prop}.",
        p.profile.name, spec.words, spec.bits, mux, spec.write_mask
    );
    let (lef, lib, pin_count) = if let Some(rules) = &p.fakeram {
        let (lef, pin_count) = fakeram::lef_text(spec, rules, w, h, &prop, &header)?;
        let area = dec(fakeram::raw_area_um2(spec, mux, rules), 3);
        (lef, lib_text(spec, p, &n, &area, &header), pin_count)
    } else {
        let pins = place_pins(spec, w, h, p, tech)?;
        let lef = lef_text(spec, p, &pins, w, h, &prop, &header);
        let area = format!("{}.{:06}", (w * h) / 1_000_000, (w * h) % 1_000_000);
        let area = area.trim_end_matches('0').trim_end_matches('.').to_owned();
        (lef, lib_text(spec, p, &n, &area, &header), pins.len())
    };
    let summary = format!(
        "{}: {} x {} um, area {} um2, clock to q {} ns, leakage {} mW, {} pins",
        spec.name,
        um(w),
        um(h),
        dec(area_um2, 3),
        dec(n.tcq, 4),
        dec(n.leakage, 6),
        pin_count + 2
    );
    warnings.sort();
    Ok(Views {
        lef,
        lib,
        summary,
        warnings,
    })
}

#[allow(clippy::many_single_char_names, reason = "x, y, w, h in geometry code")]
fn lef_text(
    spec: &MacroSpec,
    profile: &Profile,
    pins: &[PinOut],
    w: i64,
    h: i64,
    prop: &str,
    header: &str,
) -> String {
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
    // The supply rings: ground outside, power inside, on met3 and met4 like the OpenRAM macros.
    let names = Names::of(spec, profile);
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
    s.push_str(&ring(&names.power, "POWER", 4760, 1740));
    s.push_str(&ring(&names.ground, "GROUND", 1360, 1740));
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

/// A writer of nested groups, two spaces per level.
pub(super) struct Out {
    pub(super) text: String,
    pub(super) depth: usize,
}

impl Out {
    pub(super) fn line(&mut self, t: &str) {
        for _ in 0..self.depth {
            self.text.push_str("  ");
        }
        self.text.push_str(t);
        self.text.push('\n');
    }

    pub(super) fn open(&mut self, head: &str) {
        self.line(&format!("{head} {{"));
        self.depth += 1;
    }

    pub(super) fn close(&mut self) {
        self.depth -= 1;
        self.line("}");
    }

    pub(super) fn attr(&mut self, name: &str, value: &str) {
        self.line(&format!("{name} : {value} ;"));
    }
}

/// One timing group with the `values` of its tables written by `tables`.
pub(super) fn timing(
    o: &mut Out,
    related: &str,
    kind: &str,
    sense: Option<&str>,
    tables: &[(&str, &str, String)],
) {
    o.open("timing ()");
    o.attr("related_pin", &format!("\"{related}\""));
    o.attr("timing_type", kind);
    if let Some(s) = sense {
        o.attr("timing_sense", s);
    }
    for (group, template, values) in tables {
        o.open(&format!("{group} ({template})"));
        o.line(&format!("values (\"{values}\") ;"));
        o.close();
    }
    o.close();
}

/// The Liberty file. Only the attributes the views need are written, with the units, the
/// thresholds and the numbers of the profile; an attribute that the Liberty Reference Manual
/// (R-2020.09) gives a default is left out. The layout is our own: one level of indentation per
/// group, one attribute per line.
#[allow(
    clippy::too_many_lines,
    reason = "the text of the Liberty file, in order"
)]
#[allow(
    clippy::many_single_char_names,
    reason = "w and h are the size, o the writer"
)]
fn lib_text(spec: &MacroSpec, p: &Profile, n: &Numbers, area: &str, header: &str) -> String {
    let t = &p.timing;
    let nmask = mask_lanes(spec);
    let abits = spec.words.ilog2();
    // ps and fF, or the ns and pF of the profile.
    let scale = if p.tables.small_units == Some(true) {
        1000.0
    } else {
        1.0
    };
    let loads = p.tables.load_pf.map(|v| dec(v * scale, 7)).join(", ");
    let by_load = |vals: [f64; 3]| vals.map(|v| dec(v * scale, 4)).join(", ");
    let delay = [0, 1, 2]
        .map(|j| n.tcq + t.load_slope_ns_per_pf * (p.tables.load_pf[j] - p.tables.load_pf[0]));
    let (delay, transition) = (by_load(delay), by_load(t.transition_ns));
    let (setup, hold) = (dec(t.setup_ns * scale, 4), dec(t.hold_ns * scale, 4));
    let cap = dec(t.input_cap_pf * scale, 6);

    let mut o = Out {
        text: String::new(),
        depth: 0,
    };
    o.line("/*");
    for line in header.lines() {
        o.line(&format!(" * {line}"));
    }
    o.line(" */");
    o.open(&format!("library ({}_lib)", spec.name));
    o.attr("delay_model", "table_lookup");
    if scale > 1.0 {
        o.attr("time_unit", "\"1ps\"");
        o.line("capacitive_load_unit (1, ff) ;");
    } else {
        o.attr("time_unit", "\"1ns\"");
        o.line("capacitive_load_unit (1, pf) ;");
    }
    o.attr("leakage_power_unit", "\"1mW\"");
    for edge in ["rise", "fall"] {
        o.attr(
            &format!("input_threshold_pct_{edge}"),
            &dec(p.tables.input_threshold_pct, 1),
        );
        o.attr(
            &format!("output_threshold_pct_{edge}"),
            &dec(p.tables.output_threshold_pct, 1),
        );
        o.attr(
            &format!("slew_lower_threshold_pct_{edge}"),
            &dec(p.tables.slew_lower_pct, 1),
        );
        o.attr(
            &format!("slew_upper_threshold_pct_{edge}"),
            &dec(p.tables.slew_upper_pct, 1),
        );
    }
    // Each power pin names a voltage of the library `voltage_map` (Reference Manual p209).
    let (supply, ground) = p
        .tables
        .voltage_names
        .as_ref()
        .map_or(("VCCD1", "VSSD1"), |[v, g]| (v.as_str(), g.as_str()));
    o.line(&format!(
        "voltage_map ({supply}, {}) ;",
        dec(p.tables.supply_v, 3)
    ));
    o.line(&format!("voltage_map ({ground}, 0) ;"));
    // The supply voltage of the library: `power.report` needs it (`nom_voltage`, with the unit
    // it is in).
    o.attr("voltage_unit", "\"1V\"");
    o.attr("nom_voltage", &dec(p.tables.supply_v, 3));
    o.open("lu_table_template (by_load)");
    o.attr("variable_1", "total_output_net_capacitance");
    o.line(&format!("index_1 (\"{loads}\") ;"));
    o.close();
    let types: Vec<(&str, u32)> = [("data", spec.bits), ("addr", abits), ("wmask", nmask)]
        .into_iter()
        .filter(|t| t.1 > 0)
        .collect();
    for (name, width) in &types {
        o.open(&format!("type ({name})"));
        o.attr("base_type", "array");
        o.attr("data_type", "bit");
        o.attr("bit_width", &width.to_string());
        o.attr("bit_from", &(width - 1).to_string());
        o.attr("bit_to", "0");
        o.close();
    }

    o.open(&format!("cell ({})", spec.name));
    o.attr("area", area);
    o.attr("dont_use", "true");
    o.attr("interface_timing", "true");
    o.attr("cell_leakage_power", &dec(n.leakage, 6));
    let names = Names::of(spec, p);
    o.open(&format!("pg_pin ({})", names.power));
    o.attr("voltage_name", supply);
    o.attr("pg_type", "primary_power");
    o.close();
    o.open(&format!("pg_pin ({})", names.ground));
    o.attr("voltage_name", ground);
    o.attr("pg_type", "primary_ground");
    o.close();

    let setup_hold = |o: &mut Out, clk: &str| {
        let scalar = |v: &str| {
            vec![
                ("rise_constraint", "scalar", v.to_owned()),
                ("fall_constraint", "scalar", v.to_owned()),
            ]
        };
        timing(o, clk, "setup_rising", None, &scalar(&setup));
        timing(o, clk, "hold_rising", None, &scalar(&hold));
    };
    let input_bus = |o: &mut Out, name: &str, ty: &str, width: u32, clk: &str| {
        o.open(&format!("bus ({name})"));
        o.attr("bus_type", ty);
        o.attr("direction", "input");
        o.attr("capacitance", &cap);
        o.open(&format!("pin ({name}[{}:0])", width - 1));
        setup_hold(o, clk);
        o.close();
        o.close();
    };
    let input_pin = |o: &mut Out, name: &str, clk: &str| {
        o.open(&format!("pin ({name})"));
        o.attr("direction", "input");
        o.attr("capacitance", &cap);
        setup_hold(o, clk);
        o.close();
    };
    let output_bus = |o: &mut Out, name: &str, clk: &str| {
        o.open(&format!("bus ({name})"));
        o.attr("bus_type", "data");
        o.attr("direction", "output");
        o.attr("max_capacitance", &dec(p.tables.load_pf[2] * scale, 7));
        o.open(&format!("pin ({name}[{}:0])", spec.bits - 1));
        timing(
            o,
            clk,
            t.output_edge.as_deref().unwrap_or("falling_edge"),
            Some("non_unate"),
            &[
                ("cell_rise", "by_load", delay.clone()),
                ("cell_fall", "by_load", delay.clone()),
                ("rise_transition", "by_load", transition.clone()),
                ("fall_transition", "by_load", transition.clone()),
            ],
        );
        o.close();
        o.close();
    };
    let clock_cap = dec(t.clock_cap_pf.unwrap_or(t.input_cap_pf) * scale, 6);
    let clock_pin = |o: &mut Out, name: &str| {
        o.open(&format!("pin ({name})"));
        o.attr("clock", "true");
        o.attr("direction", "input");
        o.attr("capacitance", &clock_cap);
        for (kind, v) in [("min_pulse_width", n.pulse), ("minimum_period", n.period)] {
            if v <= 0.0 {
                continue;
            }
            let v = dec(v * scale, 4);
            timing(
                o,
                name,
                kind,
                None,
                &[
                    ("rise_constraint", "scalar", v.clone()),
                    ("fall_constraint", "scalar", v),
                ],
            );
        }
        o.close();
    };
    let names = Names::of(spec, p);
    let clk = names.clk.as_str();
    input_bus(&mut o, &names.din, "data", spec.bits, clk);
    output_bus(&mut o, &names.dout, clk);
    input_bus(&mut o, &names.addr, "addr", abits, clk);
    if nmask > 0 {
        input_bus(&mut o, &names.wmask, "wmask", nmask, clk);
    }
    input_pin(&mut o, &names.select, clk);
    input_pin(&mut o, &names.write_enable, clk);
    for e in &names.extra_inputs {
        o.open(&format!("pin ({e})"));
        o.attr("direction", "input");
        o.attr("capacitance", &cap);
        o.close();
    }
    clock_pin(&mut o, clk);
    if spec.ports == Ports::OneRwOneR {
        output_bus(&mut o, "dout1", "clk1");
        input_bus(&mut o, "addr1", "addr", abits, "clk1");
        input_pin(&mut o, "csb1", "clk1");
        clock_pin(&mut o, "clk1");
    }
    o.close();
    o.close();
    o.text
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
            pin_names: None,
        }
    }

    fn tc_names() -> PinNames {
        PinNames {
            clk: "clk_i".to_owned(),
            select: "req_i".to_owned(),
            write_enable: "we_i".to_owned(),
            addr: "addr_i".to_owned(),
            din: "wdata_i".to_owned(),
            dout: "rdata_o".to_owned(),
            wmask: Some("be_i".to_owned()),
            extra_inputs: vec!["rst_ni".to_owned()],
            power: None,
            ground: None,
        }
    }

    /// The library of a macro view gives the supply voltage (`nom_voltage`), and the library
    /// build of `siliconcraft` stores it: `power.report` raises `PWR0017` for a cell of a library without
    /// it, so a variant with macro views would fail its power step. Needs `SC_SKY130_HD`
    /// (`nix develop`).
    #[test]
    fn the_library_of_a_macro_view_has_the_supply_voltage_that_the_power_report_needs() {
        let p = Profile::builtin();
        let v = generate(&spec(256, 32), &p, &tech(), false).unwrap();
        assert!(v.lib.contains("voltage_unit : \"1V\" ;"), "{}", v.lib);
        assert!(v.lib.contains("nom_voltage : 1.8 ;"), "{}", v.lib);
        let hd = std::env::var_os("SC_SKY130_HD").expect("SC_SKY130_HD is not set");
        let tlef =
            std::fs::read(std::path::Path::new(&hd).join("sky130_fd_sc_hd__nom.tlef")).unwrap();
        let built = sc_libbuild::build(
            &sc_libbuild::LibInputs {
                liberty: sc_libbuild::SourceFile {
                    path: "m.lib".to_owned(),
                    bytes: v.lib.into_bytes(),
                },
                tech_lef: sc_libbuild::SourceFile {
                    path: "t.tlef".to_owned(),
                    bytes: tlef,
                },
                cell_lefs: vec![sc_libbuild::SourceFile {
                    path: "m.lef".to_owned(),
                    bytes: v.lef.into_bytes(),
                }],
            },
            "test",
        )
        .unwrap_or_else(|d| panic!("{:?}", d.first().map(|x| x.message.clone())));
        assert_eq!(built.library.nom_voltage_v, Some(1.8));
    }

    #[test]
    fn supply_pin_names_rename_the_rings_and_the_pg_pins() {
        let p = Profile::builtin();
        let mut s = spec(256, 32);
        s.ports = Ports::OneRw;
        let mut n = tc_names();
        n.power = Some("VPWR".to_owned());
        n.ground = Some("VGND".to_owned());
        s.pin_names = Some(n);
        let v = generate(&s, &p, &tech(), false).unwrap();
        assert!(v.lef.contains("PIN VPWR") && v.lef.contains("PIN VGND"));
        assert!(v.lib.contains("pg_pin (VPWR)") && v.lib.contains("pg_pin (VGND)"));
        assert!(!v.lef.contains("vccd1") && !v.lib.contains("vssd1"));
        // Without them the OpenRAM names stay.
        s.pin_names = Some(tc_names());
        let v = generate(&s, &p, &tech(), false).unwrap();
        assert!(v.lef.contains("PIN vccd1") && v.lib.contains("pg_pin (vssd1)"));
    }

    #[test]
    fn pin_names_rename_every_pin_and_keep_the_geometry() {
        let p = Profile::builtin();
        let mut a = spec(256, 32);
        a.ports = Ports::OneRw;
        let mut b = a.clone();
        b.pin_names = Some(tc_names());
        let va = generate(&a, &p, &tech(), false).unwrap();
        let vb = generate(&b, &p, &tech(), false).unwrap();
        for (old, new) in [
            ("din0", "wdata_i"),
            ("dout0", "rdata_o"),
            ("addr0", "addr_i"),
            ("wmask0", "be_i"),
            ("csb0", "req_i"),
            ("web0", "we_i"),
            ("clk0", "clk_i"),
        ] {
            assert!(!vb.lef.contains(old) && !vb.lib.contains(old), "{old}");
            assert!(vb.lef.contains(&format!("PIN {new}")), "{new}");
            assert!(va.lef.contains(&format!("PIN {old}")), "{old}");
        }
        assert!(vb.lib.contains("related_pin : \"clk_i\""));
        assert!(vb.lib.contains("bus (be_i)"));
        // The extra input is a pin with a capacitance and no timing group.
        let at = vb.lib.find("pin (rst_ni)").unwrap();
        let group = &vb.lib[at..at + vb.lib[at..].find('}').unwrap()];
        assert!(
            group.contains("capacitance") && !group.contains("timing"),
            "{group}"
        );
        assert!(vb.lef.contains("PIN rst_ni"));
        // The size is the same; the summary counts the one more pin.
        let size = |lef: &str| lef.lines().find(|l| l.contains("SIZE")).map(str::to_owned);
        assert_eq!(size(&va.lef), size(&vb.lef));
    }

    #[test]
    fn a_last_partial_lane_counts() {
        let mut s = spec(256, 45);
        s.ports = Ports::OneRw;
        assert_eq!(mask_lanes(&s), 6);
        let v = generate(&s, &Profile::builtin(), &tech(), false).unwrap();
        assert!(v.lef.contains("PIN wmask0[5]") && !v.lef.contains("PIN wmask0[6]"));
        s.write_mask = 0;
        assert_eq!(mask_lanes(&s), 0);
    }

    #[test]
    fn pin_names_are_checked() {
        let p = Profile::builtin();
        let mut s = spec(256, 32);
        s.pin_names = Some(tc_names());
        let e = resolve(&s, &p, false).unwrap_err().to_string();
        assert!(e.contains("only for a 1rw memory"), "{e}");
        s.ports = Ports::OneRw;
        let mut n = tc_names();
        n.wmask = None;
        s.pin_names = Some(n);
        let e = resolve(&s, &p, false).unwrap_err().to_string();
        assert!(e.contains("needs wmask"), "{e}");
        s.write_mask = 0;
        let mut n = tc_names();
        n.extra_inputs = vec!["clk_i".to_owned()];
        n.wmask = None;
        s.pin_names = Some(n);
        let e = resolve(&s, &p, false).unwrap_err().to_string();
        assert!(e.contains("`clk_i` is given twice"), "{e}");
        let mut n = tc_names();
        n.wmask = Some("be_i".to_owned());
        s.pin_names = Some(n);
        let e = resolve(&s, &p, false).unwrap_err().to_string();
        assert!(e.contains("has wmask for a memory without"), "{e}");
    }

    #[test]
    fn the_default_mux_follows_the_openram_rule() {
        // The three efabless macros with logs: 256x32 -> 2, 1024x8 -> 8, 512x32 -> 4.
        assert_eq!(default_mux(256, 32, 2.0), 2);
        assert_eq!(default_mux(1024, 8, 2.0), 8);
        assert_eq!(default_mux(512, 32, 2.0), 4);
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
        s.write_mask = 9;
        let e = resolve(&s, &p, false).unwrap_err().to_string();
        assert!(e.contains("write_mask is 9"), "{e}");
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
        // The envelope is 64 to 4096 words: 8192 is outside but within a factor of two.
        let (_, w) = resolve(&spec(8192, 16), &p, false).unwrap();
        assert!(
            w.iter().any(|m| m.contains("extrapolated, words 8192")),
            "{w:?}"
        );
        let e = resolve(&spec(16384, 16), &p, false)
            .unwrap_err()
            .to_string();
        assert!(e.contains("more than a factor of two"), "{e}");
    }

    #[test]
    #[allow(clippy::many_single_char_names, reason = "w and h are the size")]
    fn too_many_pins_for_an_edge_is_an_error() {
        let p = Profile::builtin();
        let s = spec(64, 128);
        let (w, h) = (100_000, 100_000);
        let e = place_pins(&s, w, h, &p, &tech()).unwrap_err().to_string();
        assert!(e.contains("pins on one edge"), "{e}");
    }
}
