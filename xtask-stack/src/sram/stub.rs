//! Stub views: a LEF macro and a Liberty cell for a module that is not modelled as a memory,
//! or that is cheaper to stand for by its ports.
//!
//! The pins are the ports of one elaboration of the module, as the exchange of the slang worker
//! lists them, a bus bit by bit as `p[k]` and a one-bit port as `p`, which is how the
//! `black_boxes` of `elaborate` bind them. Size and timing are our choice and come from the
//! spec (the data file of the corpus), with a reason; the profile of the kit gives the units, the
//! tables, the capacitance and the pin layers. A value the spec lacks is an error, never a
//! default. Everything is computed in integer database units or rounded to fixed decimals, so
//! the same input gives the same bytes. The views are for synthesis and the first
//! placement; they have no supply rings and no blockages.

use std::collections::BTreeSet;
use std::fmt::Write as _;

use anyhow::{Context, Result, bail};
use craft_liberty::COMB_INPUTS;
use serde::Deserialize;
use sha2::{Digest, Sha256};

use super::profile::Profile;
use super::views::{Out, Tech, ceil_div, dec, timing, um};

/// The direction of a port.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PortDir {
    /// An input.
    In,
    /// An output.
    Out,
    /// A bidirectional port.
    InOut,
}

/// A port of the module: a packed vector of `width` bits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StubPort {
    /// The port name.
    pub name: String,
    /// The direction.
    pub dir: PortDir,
    /// The width in bits, at least 1.
    pub width: u32,
}

/// The spec of the stub views of one module, written in the data file.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StubSpec {
    /// Why the values are what they are.
    pub reason: String,
    /// The area of every parameter set, in square microns.
    pub fixed_um2: f64,
    /// More area per stored bit, in square microns; 0 for a module that stores nothing.
    pub per_bit_um2: f64,
    /// The factors of the stored bits: `param:NAME` (an integer parameter), `pow2:PORT` (two to
    /// the width of a port, the words of an address), `width:PORT`, `count:PREFIX` (the number of
    /// one-bit ports whose name is `PREFIX` and digits, a bus of single bits) or
    /// `pow2count:PREFIX` (two to that number). The bits are their product; no factor is 0
    /// bits.
    pub bits: Vec<String>,
    /// The leakage of the cell in milliwatts.
    pub leakage_mw: f64,
    /// The clock input. Without it the cell has no timing arc.
    #[serde(default)]
    pub clock: Option<String>,
    /// More clock inputs. They are clock pins without arcs; every arc is against `clock`.
    #[serde(default)]
    pub more_clocks: Vec<String>,
    /// Setup of every other input against the clock, in ns; with `clock` only.
    #[serde(default)]
    pub setup_ns: Option<f64>,
    /// Hold of every other input against the clock, in ns; with `clock` only.
    #[serde(default)]
    pub hold_ns: Option<f64>,
    /// Clock to output of every output, in ns; with `clock` only.
    #[serde(default)]
    pub clk_to_out_ns: Option<f64>,
    /// Combinational arcs between one-bit ports (a pad: the pad to the data it gives, the data
    /// and its enable to the pad), each positive unate with a fixed delay.
    #[serde(default)]
    pub through: Vec<StubArc>,
    /// The inputs that outputs read in the same step, as the source of the module has it. It is
    /// no timing: the view gives it as the attribute `sc_comb_inputs` of the output, which the loop
    /// check of the equivalence check reads. An output that no entry names has no such attribute
    /// and counts as reading every input, unless its timing says otherwise.
    #[serde(default)]
    pub reads: Vec<StubReads>,
}

/// Outputs of a stub that read the same inputs in the same step.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StubReads {
    /// The output ports.
    pub outputs: Vec<String>,
    /// The input ports that they read without a clock edge in between (through logic, a
    /// transparent latch or an asynchronous set or reset); empty for a constant and for a
    /// register without such a reset.
    pub inputs: Vec<String>,
}

/// A combinational arc of a stub.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StubArc {
    /// The input or bidirectional port the arc starts at.
    pub from: String,
    /// The output or bidirectional port it ends at.
    pub to: String,
    /// The delay in ns, for both edges and every load.
    pub delay_ns: f64,
}

impl StubSpec {
    /// Checks the spec on its own.
    ///
    /// # Errors
    /// A number is negative or not finite, the reason is empty, or the clock and its three
    /// timing values do not go together.
    pub fn check(&self) -> Result<()> {
        if self.reason.trim().is_empty() {
            bail!("a stub has no reason");
        }
        for (name, v) in [
            ("fixed_um2", self.fixed_um2),
            ("per_bit_um2", self.per_bit_um2),
            ("leakage_mw", self.leakage_mw),
        ] {
            if !(v.is_finite() && v >= 0.0) {
                bail!("a stub has {name} {v}, which is not a number from 0 up");
            }
        }
        let times = [self.setup_ns, self.hold_ns, self.clk_to_out_ns];
        if let Some(c) = &self.clock {
            for (name, v) in [
                ("setup_ns", self.setup_ns),
                ("hold_ns", self.hold_ns),
                ("clk_to_out_ns", self.clk_to_out_ns),
            ] {
                match v {
                    None => bail!("a stub with the clock `{c}` has no {name}"),
                    Some(v) if !(v.is_finite() && v >= 0.0) => {
                        bail!("a stub has {name} {v}, which is not a number from 0 up")
                    }
                    Some(_) => {}
                }
            }
        } else {
            if !self.more_clocks.is_empty() {
                bail!("a stub without a clock has more_clocks");
            }
            if times.iter().any(Option::is_some) {
                bail!("a stub without a clock has setup_ns, hold_ns or clk_to_out_ns");
            }
        }
        if self.per_bit_um2 > 0.0 && self.bits.is_empty() {
            bail!("a stub has per_bit_um2 and no bits factor");
        }
        for a in &self.through {
            if !(a.delay_ns.is_finite() && a.delay_ns >= 0.0) {
                bail!(
                    "the arc `{}` to `{}` has delay_ns {}, which is not a number from 0 up",
                    a.from,
                    a.to,
                    a.delay_ns
                );
            }
        }
        Ok(())
    }

    /// The stored bits of one parameter set.
    ///
    /// # Errors
    /// A factor is malformed, names a parameter or port the module lacks, or overflows.
    pub fn stored_bits(&self, params: &[(String, String)], ports: &[StubPort]) -> Result<u64> {
        if self.bits.is_empty() {
            return Ok(0);
        }
        let port = |n: &str| {
            ports
                .iter()
                .find(|p| p.name == n)
                .with_context(|| format!("bits factor: the module has no port `{n}`"))
        };
        let mut total: u64 = 1;
        for f in &self.bits {
            let v: u64 = if let Some(n) = f.strip_prefix("param:") {
                let (_, text) = params.iter().find(|(k, _)| k == n).with_context(|| {
                    let have: Vec<&str> = params.iter().map(|(k, _)| k.as_str()).collect();
                    format!(
                        "bits factor: the module has no parameter `{n}` (it has: {})",
                        have.join(", ")
                    )
                })?;
                parse_int(text)
                    .with_context(|| format!("bits factor: parameter `{n}` is `{text}`"))?
            } else if let Some(n) = f.strip_prefix("pow2:") {
                let w = port(n)?.width;
                1u64.checked_shl(w)
                    .with_context(|| format!("bits factor: 2^{w} of port `{n}` is too large"))?
            } else if let Some(n) = f.strip_prefix("width:") {
                u64::from(port(n)?.width)
            } else if let Some(n) = f.strip_prefix("count:") {
                bus_count(n, ports)?
            } else if let Some(n) = f.strip_prefix("pow2count:") {
                let c = bus_count(n, ports)?;
                u32::try_from(c)
                    .ok()
                    .and_then(|c| 1u64.checked_shl(c))
                    .with_context(|| format!("bits factor: 2^{c} of the bus `{n}` is too large"))?
            } else {
                bail!(
                    "bits factor `{f}` is not param:NAME, pow2:PORT, width:PORT, count:PREFIX or pow2count:PREFIX"
                );
            };
            total = total
                .checked_mul(v)
                .with_context(|| format!("the stored bits overflow at `{f}`"))?;
        }
        Ok(total)
    }
}

/// The number of ports named `prefix` and digits.
fn bus_count(prefix: &str, ports: &[StubPort]) -> Result<u64> {
    let n = ports
        .iter()
        .filter(|p| {
            p.name
                .strip_prefix(prefix)
                .is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()))
        })
        .count();
    if n == 0 {
        bail!("bits factor: the module has no port `{prefix}` and digits");
    }
    Ok(n as u64)
}

/// An integer as slang prints a parameter value: `256`, `32'd256`, `8'h1f`.
/// The width of a supply strip in pitches of the vertical pin layer.
const SUPPLY_STRIP_PITCHES: i64 = 2;

/// The geometry choices of the view that the parameters do not hold, in the content hash: a
/// change of one of them changes the hash of every view. Version 2: the supply strips are two
/// pitches wide.
const GEOMETRY: &str = "geometry-v2 supply-strip-pitches=2 supply-strip-x=quarter,three-quarters";

fn parse_int(text: &str) -> Result<u64> {
    let t = text.trim();
    if let Some((_, rest)) = t.split_once('\'') {
        let rest = rest.trim_start_matches(['s', 'S']);
        let (radix, digits) = match rest.chars().next() {
            Some('d' | 'D') => (10, &rest[1..]),
            Some('h' | 'H') => (16, &rest[1..]),
            Some('b' | 'B') => (2, &rest[1..]),
            Some('o' | 'O') => (8, &rest[1..]),
            _ => bail!("`{text}` is not an integer"),
        };
        return u64::from_str_radix(&digits.replace('_', ""), radix)
            .with_context(|| format!("`{text}` is not an integer"));
    }
    t.parse()
        .with_context(|| format!("`{text}` is not an integer"))
}

/// The generated files of one stub.
#[derive(Debug, PartialEq, Eq)]
pub struct StubViews {
    /// The LEF text.
    pub lef: String,
    /// The Liberty text.
    pub lib: String,
    /// One line for the console.
    pub summary: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Side {
    Left,
    Top,
    Right,
    Bottom,
}

struct Placed {
    name: String,
    dir: PortDir,
    side: Side,
    rect: [i64; 4],
}

fn is_identifier(s: &str) -> bool {
    let mut c = s.chars();
    c.next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && c.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
}

/// How many pins fit on an edge of `len` DBU.
fn capacity(len: i64, step: i64, offset: i64, margin: i64) -> i64 {
    let first = offset + ceil_div((margin - offset).max(0), step.max(1)) * step.max(1);
    if len <= first + margin {
        0
    } else {
        1 + (len - margin - first) / step
    }
}

/// Checks the entries `reads` of `spec` against the ports.
///
/// # Errors
/// An entry without an output, a name that is no output or no input port, an output given twice,
/// or an arc of `through` to an output that starts at a port its entry does not name.
fn check_reads(cell: &str, spec: &StubSpec, ports: &[StubPort]) -> Result<()> {
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    let is = |n: &str, dir: PortDir| ports.iter().any(|q| q.name == n && q.dir == dir);
    for r in &spec.reads {
        if r.outputs.is_empty() {
            bail!("{cell}: an entry of `reads` names no output");
        }
        for i in &r.inputs {
            if !is(i, PortDir::In) {
                bail!("{cell}: `reads` names `{i}`, which is not an input port");
            }
        }
        for o in &r.outputs {
            if !is(o, PortDir::Out) {
                bail!("{cell}: `reads` names `{o}`, which is not an output port");
            }
            if !seen.insert(o) {
                bail!("{cell}: `reads` names the output `{o}` twice");
            }
            if let Some(a) = spec
                .through
                .iter()
                .find(|a| a.to == *o && is(&a.from, PortDir::In) && !r.inputs.contains(&a.from))
            {
                bail!(
                    "{cell}: `reads` of `{o}` lacks `{}`, from which an arc goes to it",
                    a.from
                );
            }
        }
    }
    Ok(())
}

/// Generates the views of the cell `cell` for a module with `ports` and the parameter set
/// `params`.
///
/// # Errors
/// The spec is invalid, names a port that is not an input, a port name is not an identifier,
/// or the profile is of a kit without pin layers (`FakeRAM2.0`).
#[allow(
    clippy::too_many_lines,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::many_single_char_names,
    reason = "the text of the two files, in order; a macro is far below 2^52 database units"
)]
pub fn generate_stub(
    cell: &str,
    spec: &StubSpec,
    ports: &[StubPort],
    params: &[(String, String)],
    p: &Profile,
    tech: &Tech,
    supply: (&str, &str),
) -> Result<StubViews> {
    spec.check()?;
    if p.fakeram.is_some() {
        bail!(
            "profile {} has no pin layers: stub views need a layer-based profile",
            p.profile.name
        );
    }
    if !is_identifier(cell) {
        bail!("cell name `{cell}` is not an identifier");
    }
    if ports.is_empty() {
        bail!("{cell}: the module has no port");
    }
    for q in ports {
        if !is_identifier(&q.name) || q.width == 0 {
            bail!("{cell}: port `{}` has no usable name or width", q.name);
        }
    }
    for c in spec.clock.iter().chain(&spec.more_clocks) {
        let q = ports
            .iter()
            .find(|q| q.name == *c)
            .with_context(|| format!("{cell}: the clock `{c}` is not a port"))?;
        if q.dir != PortDir::In || q.width != 1 {
            bail!("{cell}: the clock `{c}` is not a one-bit input");
        }
    }
    for a in &spec.through {
        let port = |n: &str| {
            ports
                .iter()
                .find(|q| q.name == n)
                .with_context(|| format!("{cell}: the arc names `{n}`, which is not a port"))
        };
        let (from, to) = (port(&a.from)?, port(&a.to)?);
        if from.dir == PortDir::Out || to.dir == PortDir::In || from.width != 1 || to.width != 1 {
            bail!(
                "{cell}: the arc `{}` to `{}` must go from a one-bit input or bidirectional \
                 port to a one-bit output or bidirectional port",
                a.from,
                a.to
            );
        }
    }
    check_reads(cell, spec, ports)?;
    let bits = spec.stored_bits(params, ports)?;
    let area_um2 = spec.fixed_um2 + spec.per_bit_um2 * bits as f64;
    // The pins in order: inputs, outputs, inouts, bit by bit.
    let mut pins: Vec<(String, PortDir)> = Vec::new();
    for dir in [PortDir::In, PortDir::Out, PortDir::InOut] {
        for q in ports.iter().filter(|q| q.dir == dir) {
            if q.width == 1 {
                pins.push((q.name.clone(), dir));
            } else {
                pins.extend((0..q.width).map(|k| (format!("{}[{k}]", q.name), dir)));
            }
        }
    }
    let margin = (p.tech.pin_margin_um * 1000.0).round() as i64;
    let (vp, vo) = tech.vertical;
    let (hp, ho) = tech.horizontal;
    let (vstep, hstep) = (
        vp * i64::from(p.tech.pin_pitch_tracks),
        hp * i64::from(p.tech.pin_pitch_tracks),
    );
    // A square of the area, snapped up to whole sites and rows, grown until the pins fit.
    let mut side = ((area_um2 * 1e6).sqrt()).ceil() as i64;
    let n = i64::try_from(pins.len()).unwrap_or(i64::MAX);
    let (w, h) = loop {
        let w = ceil_div(side, tech.site_w) * tech.site_w;
        let h = ceil_div(side, tech.row_h) * tech.row_h;
        let total = 2 * capacity(w, vstep, vo, margin) + 2 * capacity(h, hstep, ho, margin);
        if total >= n {
            break (w, h);
        }
        side += 1000;
    };
    let stub_w = (vp / 2).max(2);
    let stub_l = stub_w * 3;
    let mut placed = Vec::new();
    let mut next = 0usize;
    for edge in [Side::Left, Side::Top, Side::Right, Side::Bottom] {
        let (len, step, off) = match edge {
            Side::Top | Side::Bottom => (w, vstep, vo),
            Side::Left | Side::Right => (h, hstep, ho),
        };
        let cap = usize::try_from(capacity(len, step, off, margin)).unwrap_or(0);
        let first = off + ceil_div((margin - off).max(0), step) * step;
        for k in 0..cap {
            let Some((name, dir)) = pins.get(next) else {
                break;
            };
            next += 1;
            let c = first + step * i64::try_from(k).unwrap_or(0);
            let rect = match edge {
                Side::Bottom => [c - stub_w / 2, 0, c + stub_w / 2, stub_l],
                Side::Top => [c - stub_w / 2, h - stub_l, c + stub_w / 2, h],
                Side::Left => [0, c - stub_w / 2, stub_l, c + stub_w / 2],
                Side::Right => [w - stub_l, c - stub_w / 2, w, c + stub_w / 2],
            };
            placed.push(Placed {
                name: name.clone(),
                dir: *dir,
                side: edge,
                rect,
            });
        }
    }
    let area = format!("{}.{:06}", (w * h) / 1_000_000, (w * h) % 1_000_000);
    let area = area.trim_end_matches('0').trim_end_matches('.').to_owned();
    let mut h256 = Sha256::new();
    h256.update(format!("{spec:?}{ports:?}{params:?}{GEOMETRY}{}", p.text()));
    let hash: String = h256
        .finalize()
        .iter()
        .take(8)
        .fold(String::new(), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        });
    let header = format!(
        "Generated by `cargo xtask sram` as a stub view (profile {}, content hash {hash}).\n\
         {} ports, {} pins, {bits} stored bits, area from the data file: {}.\n\
         An abstract estimated view, not a layout: for synthesis and a first placement.",
        p.profile.name,
        ports.len(),
        pins.len(),
        spec.reason.replace('\n', " ")
    );
    let lef = lef_text(cell, &placed, w, h, supply, p, tech, &header);
    let lib = lib_text(cell, spec, ports, &area, p, supply, &header);
    let summary = format!(
        "{cell}: {} x {} um, area {} um2, {} pins, {bits} bits",
        um(w),
        um(h),
        dec((w * h) as f64 / 1e6, 3),
        pins.len()
    );
    Ok(StubViews { lef, lib, summary })
}

#[allow(
    clippy::too_many_arguments,
    clippy::many_single_char_names,
    reason = "the LEF text of one macro: name, pins, size, supply, profile, header"
)]
fn lef_text(
    cell: &str,
    pins: &[Placed],
    w: i64,
    h: i64,
    supply: (&str, &str),
    p: &Profile,
    tech: &Tech,
    header: &str,
) -> String {
    let mut s = String::new();
    for line in header.lines() {
        let _ = writeln!(s, "# {line}");
    }
    s.push_str("VERSION 5.8 ;\nBUSBITCHARS \"[]\" ;\nDIVIDERCHAR \"/\" ;\n");
    s.push_str("UNITS\n  DATABASE MICRONS 1000 ;\nEND UNITS\n");
    s.push_str("PROPERTYDEFINITIONS\n  MACRO sc_abstract STRING ;\nEND PROPERTYDEFINITIONS\n");
    let _ = writeln!(s, "MACRO {cell}");
    s.push_str("  CLASS BLOCK ;\n  ORIGIN 0 0 ;\n");
    let _ = writeln!(s, "  SIZE {} BY {} ;", um(w), um(h));
    s.push_str("  SYMMETRY X Y R90 ;\n");
    let _ = writeln!(
        s,
        "  PROPERTY sc_abstract \"stub view, profile {}\" ;",
        p.profile.name
    );
    for q in pins {
        let layer = match q.side {
            Side::Bottom | Side::Top => &p.tech.vertical_pin_layer,
            Side::Left | Side::Right => &p.tech.horizontal_pin_layer,
        };
        let dir = match q.dir {
            PortDir::In => "INPUT",
            PortDir::Out => "OUTPUT",
            PortDir::InOut => "INOUT",
        };
        let _ = writeln!(s, "  PIN {}\n    DIRECTION {dir} ;", q.name);
        let _ = writeln!(s, "    USE SIGNAL ;\n    PORT\n      LAYER {layer} ;");
        let _ = writeln!(
            s,
            "        RECT {} {} {} {} ;\n    END\n  END {}",
            um(q.rect[0]),
            um(q.rect[1]),
            um(q.rect[2]),
            um(q.rect[3]),
            q.name
        );
    }
    // One strip each for power and ground on the vertical pin layer, along the middle of the
    // macro, where no signal pin of a bottom or top edge is (the first pin is a margin from
    // the corner; the strips sit at a quarter and three quarters of the width). A strip is two
    // track pitches wide (our choice), wide enough for the cut and the enclosures of the via to
    // the layer above: a strip of half a pitch is narrower than the cut and no strap can join it.
    let strip = (tech.vertical.0 * SUPPLY_STRIP_PITCHES).max(2);
    for (name, usage, x) in [(supply.0, "POWER", w / 4), (supply.1, "GROUND", 3 * w / 4)] {
        let _ = writeln!(
            s,
            "  PIN {name}\n    DIRECTION INOUT ;\n    USE {usage} ;\n    SHAPE ABUTMENT ;\n    PORT"
        );
        let _ = writeln!(
            s,
            "      LAYER {} ;\n        RECT {} {} {} {} ;\n    END\n  END {name}",
            p.tech.vertical_pin_layer,
            um(x - strip / 2),
            um(h / 4),
            um(x + strip / 2),
            um(3 * h / 4)
        );
    }
    let _ = writeln!(s, "END {cell}\nEND LIBRARY");
    s
}

#[allow(
    clippy::too_many_lines,
    reason = "the text of the Liberty file, in order"
)]
fn lib_text(
    cell: &str,
    spec: &StubSpec,
    ports: &[StubPort],
    area: &str,
    p: &Profile,
    supply: (&str, &str),
    header: &str,
) -> String {
    let t = &p.timing;
    let scale = if p.tables.small_units == Some(true) {
        1000.0
    } else {
        1.0
    };
    let loads = p.tables.load_pf.map(|v| dec(v * scale, 7)).join(", ");
    let cap = dec(t.input_cap_pf * scale, 6);
    let clock_cap = dec(t.clock_cap_pf.unwrap_or(t.input_cap_pf) * scale, 6);
    let transition = t.transition_ns.map(|v| dec(v * scale, 4)).join(", ");
    let mut o = Out {
        text: String::new(),
        depth: 0,
    };
    o.line("/*");
    for line in header.lines() {
        o.line(&format!(" * {line}"));
    }
    o.line(" */");
    o.open(&format!("library ({cell}_lib)"));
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
    let (vname, gname) = p
        .tables
        .voltage_names
        .as_ref()
        .map_or(("VCCD1", "VSSD1"), |[v, g]| (v.as_str(), g.as_str()));
    o.line(&format!(
        "voltage_map ({vname}, {}) ;",
        dec(p.tables.supply_v, 3)
    ));
    o.line(&format!("voltage_map ({gname}, 0) ;"));
    // The supply voltage of the library: `power.report` needs it (`nom_voltage`, with the unit
    // it is in).
    o.attr("voltage_unit", "\"1V\"");
    o.attr("nom_voltage", &dec(p.tables.supply_v, 3));
    o.open("lu_table_template (by_load)");
    o.attr("variable_1", "total_output_net_capacitance");
    o.line(&format!("index_1 (\"{loads}\") ;"));
    o.close();
    if !spec.reads.is_empty() {
        for group in ["pin", "bus"] {
            o.line(&format!("define ({COMB_INPUTS}, {group}, string) ;"));
        }
    }
    let mut widths: Vec<u32> = ports.iter().map(|q| q.width).filter(|w| *w > 1).collect();
    widths.sort_unstable();
    widths.dedup();
    for w in &widths {
        o.open(&format!("type (t{w})"));
        o.attr("base_type", "array");
        o.attr("data_type", "bit");
        o.attr("bit_width", &w.to_string());
        o.attr("bit_from", &(w - 1).to_string());
        o.attr("bit_to", "0");
        o.close();
    }
    o.open(&format!("cell ({cell})"));
    o.attr("area", area);
    o.attr("dont_use", "true");
    o.attr("interface_timing", "true");
    o.attr("cell_leakage_power", &dec(spec.leakage_mw, 6));
    o.open(&format!("pg_pin ({})", supply.0));
    o.attr("voltage_name", vname);
    o.attr("pg_type", "primary_power");
    o.close();
    o.open(&format!("pg_pin ({})", supply.1));
    o.attr("voltage_name", gname);
    o.attr("pg_type", "primary_ground");
    o.close();
    let clk = spec.clock.as_deref();
    let (setup, hold) = (
        dec(spec.setup_ns.unwrap_or(0.0) * scale, 4),
        dec(spec.hold_ns.unwrap_or(0.0) * scale, 4),
    );
    let delay = vec![dec(spec.clk_to_out_ns.unwrap_or(0.0) * scale, 4); 3].join(", ");
    let edge = t.output_edge.as_deref().unwrap_or("falling_edge");
    let in_arcs = |o: &mut Out| {
        if let Some(c) = clk {
            for (kind, v) in [("setup_rising", &setup), ("hold_rising", &hold)] {
                timing(
                    o,
                    c,
                    kind,
                    None,
                    &[
                        ("rise_constraint", "scalar", v.clone()),
                        ("fall_constraint", "scalar", v.clone()),
                    ],
                );
            }
        }
    };
    let out_arcs = |o: &mut Out| {
        if let Some(c) = clk {
            timing(
                o,
                c,
                edge,
                Some("non_unate"),
                &[
                    ("cell_rise", "by_load", delay.clone()),
                    ("cell_fall", "by_load", delay.clone()),
                    ("rise_transition", "by_load", transition.clone()),
                    ("fall_transition", "by_load", transition.clone()),
                ],
            );
        }
    };
    for q in ports {
        let dir = match q.dir {
            PortDir::In => "input",
            PortDir::Out => "output",
            PortDir::InOut => "inout",
        };
        let is_clock = clk == Some(q.name.as_str()) || spec.more_clocks.contains(&q.name);
        let max_cap = dec(p.tables.load_pf[2] * scale, 7);
        // The arcs of the spec that end at this pin.
        let through = |o: &mut Out| {
            for a in spec.through.iter().filter(|a| a.to == q.name) {
                let d = vec![dec(a.delay_ns * scale, 4); 3].join(", ");
                timing(
                    o,
                    &a.from,
                    "combinational",
                    Some("positive_unate"),
                    &[
                        ("cell_rise", "by_load", d.clone()),
                        ("cell_fall", "by_load", d),
                        ("rise_transition", "by_load", transition.clone()),
                        ("fall_transition", "by_load", transition.clone()),
                    ],
                );
            }
        };
        let body = |o: &mut Out| match q.dir {
            PortDir::In if is_clock => {}
            PortDir::In => in_arcs(o),
            PortDir::Out => {
                out_arcs(o);
                through(o);
            }
            PortDir::InOut => through(o),
        };
        let attrs = |o: &mut Out| {
            o.attr("direction", dir);
            match q.dir {
                PortDir::Out => o.attr("max_capacitance", &max_cap),
                _ if is_clock => {
                    o.attr("clock", "true");
                    o.attr("capacitance", &clock_cap);
                }
                _ => o.attr("capacitance", &cap),
            }
            if let Some(r) = spec.reads.iter().find(|r| r.outputs.contains(&q.name)) {
                o.attr(COMB_INPUTS, &format!("\"{}\"", r.inputs.join(" ")));
            }
        };
        if q.width == 1 {
            o.open(&format!("pin ({})", q.name));
            attrs(&mut o);
            body(&mut o);
            o.close();
        } else {
            o.open(&format!("bus ({})", q.name));
            o.attr("bus_type", &format!("t{}", q.width));
            attrs(&mut o);
            o.open(&format!("pin ({}[{}:0])", q.name, q.width - 1));
            body(&mut o);
            o.close();
            o.close();
        }
    }
    o.close();
    o.close();
    o.text
}

#[cfg(test)]
mod tests;
