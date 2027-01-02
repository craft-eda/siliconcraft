//! Reads the calibration data from the efabless sky130 SRAM macro files (`SC_SKY130_SRAM`,
//! `nix/sky130-sram.nix`) with the repository's own readers, plus a small scan for what the
//! Liberty reader does not keep (the cell leakage) and for the `OpenRAM` log (array shape).

use std::path::Path;

use anyhow::{Context, Result, anyhow, bail};
use craft_liberty::{Cell, TableKind};

use super::profile::FurtherRow;

/// The three efabless macros, in the order of the profile rows.
pub const MACROS: [&str; 3] = [
    "sky130_sram_1kbyte_1rw1r_32x256_8",
    "sky130_sram_1kbyte_1rw1r_8x1024_8",
    "sky130_sram_2kbyte_1rw1r_32x512_8",
];

/// The repository and commit of the pinned data (`nix/sky130-sram.nix`).
pub const SOURCE: &str =
    "github.com/efabless/sky130_sram_macros@ebfbf5775c8cd433ad38a4d825e46c2275231511";

/// One calibration point, from any source.
#[derive(Clone, Debug, PartialEq)]
pub struct Point {
    /// Name.
    pub name: String,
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
    /// Liberty area.
    pub area_um2: f64,
    /// Clock to output at the smallest load.
    pub tcq_ns: f64,
    /// Cell leakage in mW.
    pub leakage_mw: f64,
}

impl Point {
    /// Array rows.
    #[must_use]
    pub fn rows(&self) -> f64 {
        f64::from(self.words / self.mux)
    }

    /// Array columns.
    #[must_use]
    pub fn cols(&self) -> f64 {
        f64::from(self.bits * self.mux)
    }

    /// Stored bits.
    #[must_use]
    pub fn total_bits(&self) -> f64 {
        f64::from(self.words) * f64::from(self.bits)
    }
}

/// Everything read from one efabless macro.
#[derive(Clone, Debug, PartialEq)]
pub struct Macro {
    /// The calibration point.
    pub point: Point,
    /// Array rows from the `OpenRAM` log.
    pub rows: u32,
    /// Array columns from the `OpenRAM` log.
    pub cols: u32,
    /// `cell_rise` at the smallest slew for the three loads.
    pub delay_ns: [f64; 3],
    /// `rise_transition` at the smallest slew for the three loads.
    pub transition_ns: [f64; 3],
    /// The load axis.
    pub load_pf: [f64; 3],
    /// The input threshold, the output threshold, the lower and the upper slew threshold of
    /// the tables, in percent.
    pub thresholds_pct: [f64; 4],
    /// Setup of a data input.
    pub setup_ns: f64,
    /// Hold of a data input.
    pub hold_ns: f64,
    /// Capacitance of the data input bus.
    pub input_cap_pf: f64,
    /// Capacitance of the clock pin.
    pub clock_cap_pf: f64,
    /// Minimum clock period.
    pub min_period_ns: f64,
    /// Minimum pulse width.
    pub min_pulse_ns: f64,
    /// The supply voltage of the library `voltage_map` entry of the power pin.
    pub supply_v: f64,
}

fn first(v: &[craft_text::num::Num]) -> Result<f64> {
    v.first()
        .map(|n| n.value)
        .ok_or_else(|| anyhow!("empty table"))
}

fn three(v: &[craft_text::num::Num]) -> Result<[f64; 3]> {
    match v {
        [a, b, c] => Ok([a.value, b.value, c.value]),
        _ => bail!("expected three numbers, found {}", v.len()),
    }
}

/// `words` and `bits` from a name such as `sky130_sram_1kbyte_1rw1r_32x256_8` (bits `x`
/// words, then the write size).
fn shape(name: &str) -> Result<(u32, u32)> {
    let part = name
        .split('_')
        .find(|p| p.contains('x') && p.chars().next().is_some_and(|c| c.is_ascii_digit()))
        .ok_or_else(|| anyhow!("no NxM in {name}"))?;
    let (b, w) = part
        .split_once('x')
        .ok_or_else(|| anyhow!("no NxM in {name}"))?;
    Ok((w.parse()?, b.parse()?))
}

/// The voltage of `voltage_map (name, value)` in the library text; the Liberty reader does not
/// keep it.
fn voltage_map(lib_text: &str, name: &str) -> Result<f64> {
    for line in lib_text.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("voltage_map") {
            let inner = rest
                .trim_start()
                .trim_start_matches('(')
                .split(')')
                .next()
                .unwrap_or("");
            let mut parts = inner.split(',').map(str::trim);
            if parts.next() == Some(name)
                && let Some(v) = parts.next()
            {
                return v.parse().context("voltage_map value");
            }
        }
    }
    bail!("no voltage_map for {name}")
}

fn cell_leakage(lib_text: &str) -> Result<f64> {
    for line in lib_text.lines() {
        if let Some(rest) = line.trim().strip_prefix("cell_leakage_power") {
            let v = rest
                .trim_start_matches([' ', ':'])
                .trim_end_matches(';')
                .trim();
            return v.parse().context("cell_leakage_power");
        }
    }
    bail!("no cell_leakage_power")
}

/// Rows and columns of the bit cell array, and the words per row, from the `OpenRAM` log.
fn log_shape(log: &str) -> Result<(u32, u32, u32)> {
    let mut array = None;
    let mut mux = None;
    for line in log.lines() {
        if array.is_none()
            && let Some(rest) = line
                .split("bitcell_array/__init__]: Creating bitcell_array ")
                .nth(1)
        {
            let (r, c) = rest
                .split_once(" x ")
                .ok_or_else(|| anyhow!("array line"))?;
            array = Some((r.trim().parse()?, c.trim().parse()?));
        }
        if mux.is_none()
            && let Some(rest) = line.strip_prefix("Words per row: ")
        {
            mux = Some(rest.trim().parse()?);
        }
    }
    let ((r, c), m) = array
        .zip(mux)
        .ok_or_else(|| anyhow!("array shape not in the log"))?;
    Ok((r, c, m))
}

fn pin<'a>(cell: &'a Cell, bus: &str) -> Result<&'a craft_liberty::Bus> {
    cell.buses
        .iter()
        .find(|b| b.attrs.name == bus)
        .ok_or_else(|| anyhow!("no bus {bus}"))
}

/// Reads one macro from the data directory.
///
/// # Errors
/// A file is missing or does not have the shape of an `OpenRAM` output.
#[allow(
    clippy::many_single_char_names,
    clippy::too_many_lines,
    reason = "one block per file read"
)]
pub fn read_macro(dir: &Path, name: &str) -> Result<Macro> {
    let rd = |ext: &str| {
        std::fs::read(dir.join(format!("{name}{ext}"))).with_context(|| format!("{name}{ext}"))
    };
    let lef_bytes = rd(".lef")?;
    let lib_bytes = rd("_TT_1p8V_25C.lib")?;
    let log = String::from_utf8(rd(".log")?)?;
    let (lef, _) = craft_lef::read(&lef_bytes, name).map_err(|d| anyhow!("{name}.lef: {d:?}"))?;
    let (lib, _) =
        craft_liberty::read(&lib_bytes, name).map_err(|d| anyhow!("{name} lib: {d:?}"))?;
    let m = lef.macros.first().ok_or_else(|| anyhow!("no macro"))?;
    let (w, h) = m.size.ok_or_else(|| anyhow!("no SIZE"))?;
    let cell = lib.cells.first().ok_or_else(|| anyhow!("no cell"))?;
    let (words, bits) = shape(name)?;
    let (rows, cols, mux) = log_shape(&log)?;
    if rows * mux != words || cols != bits * mux {
        bail!(
            "{name}: log array {rows} x {cols} with {mux} words per row does not match {words} x {bits}"
        );
    }
    let dout = pin(cell, "dout0")?;
    let table = |kind: TableKind| -> Result<(Vec<craft_text::num::Num>, String)> {
        let t = dout.pins[0]
            .timing
            .first()
            .and_then(|t| t.tables.iter().find(|x| x.0 == kind))
            .ok_or_else(|| anyhow!("no table"))?;
        Ok((t.1.values.clone(), t.1.template.clone()))
    };
    let (rise, template) = table(TableKind::CellRise)?;
    let (tran, _) = table(TableKind::RiseTransition)?;
    let tpl = lib
        .templates
        .iter()
        .find(|t| t.name == template)
        .ok_or_else(|| anyhow!("no template {template}"))?;
    let load_pf = three(&tpl.index[1])?;
    // The tables are flat in the input slew: the three rows are the same.
    let row = |v: &[craft_text::num::Num]| -> Result<[f64; 3]> {
        let rows: Vec<[f64; 3]> = v.chunks(3).map(three).collect::<Result<_>>()?;
        let first = *rows.first().ok_or_else(|| anyhow!("empty table"))?;
        if rows.len() != 3
            || rows
                .iter()
                .any(|r| r.map(f64::to_bits) != first.map(f64::to_bits))
        {
            bail!("{name}: a table is not flat in the input slew");
        }
        Ok(first)
    };
    let delay_ns = row(&rise)?;
    let transition_ns = row(&tran)?;
    let pct = |rise: &Option<craft_format::Spanned<craft_text::num::Num>>,
               fall: &Option<craft_format::Spanned<craft_text::num::Num>>,
               what: &str|
     -> Result<f64> {
        match (rise, fall) {
            (Some(r), Some(f)) if r.value.value.to_bits() == f.value.value.to_bits() => {
                Ok(r.value.value)
            }
            _ => bail!("{name}: {what} is missing or differs between rise and fall"),
        }
    };
    let th = &lib.thresholds;
    // `slew_derate_from_library` must be absent or 1, its published default (Liberty RM
    // R-2020.09 p24): the tables are then in the slew thresholds written below.
    if let Some(d) = &th.slew_derate
        && d.value.value.to_bits() != 1.0_f64.to_bits()
    {
        bail!(
            "{name}: slew_derate_from_library is {}, the profile assumes the default 1",
            d.value.text
        );
    }
    let thresholds_pct = [
        pct(&th.input_rise, &th.input_fall, "input_threshold_pct")?,
        pct(&th.output_rise, &th.output_fall, "output_threshold_pct")?,
        pct(
            &th.slew_lower_rise,
            &th.slew_lower_fall,
            "slew_lower_threshold_pct",
        )?,
        pct(
            &th.slew_upper_rise,
            &th.slew_upper_fall,
            "slew_upper_threshold_pct",
        )?,
    ];
    let din = pin(cell, "din0")?;
    let constraint = |kind: &str| -> Result<f64> {
        let t = din.pins[0]
            .timing
            .iter()
            .find(|t| t.timing_type.as_deref() == Some(kind))
            .ok_or_else(|| anyhow!("no {kind}"))?;
        first(&t.tables[0].1.values)
    };
    let clk = cell
        .pins
        .iter()
        .find(|p| p.name == "clk0")
        .ok_or_else(|| anyhow!("no clk0"))?;
    let scalar = |kind: &str| -> Result<f64> {
        let t = clk
            .timing
            .iter()
            .find(|t| t.timing_type.as_deref() == Some(kind))
            .ok_or_else(|| anyhow!("no {kind}"))?;
        first(&t.tables[0].1.values)
    };
    Ok(Macro {
        point: Point {
            name: name.to_owned(),
            words,
            bits,
            mux,
            width_um: w,
            height_um: h,
            area_um2: cell.area.as_ref().ok_or_else(|| anyhow!("no area"))?.value,
            tcq_ns: delay_ns[0],
            leakage_mw: cell_leakage(&String::from_utf8_lossy(&lib_bytes))?,
        },
        rows,
        cols,
        delay_ns,
        transition_ns,
        load_pf,
        thresholds_pct,
        setup_ns: constraint("setup_rising")?,
        hold_ns: constraint("hold_rising")?,
        input_cap_pf: din
            .attrs
            .capacitance
            .as_ref()
            .ok_or_else(|| anyhow!("no capacitance"))?
            .value,
        clock_cap_pf: clk
            .capacitance
            .as_ref()
            .ok_or_else(|| anyhow!("no clock capacitance"))?
            .value,
        min_period_ns: scalar("minimum_period")?,
        min_pulse_ns: scalar("min_pulse_width")?,
        supply_v: voltage_map(&String::from_utf8_lossy(&lib_bytes), "VCCD1")?,
    })
}

/// Where the further rows come from, for the profile.
pub const FURTHER_SOURCE: &str = "The-OpenROAD-Project/OpenROAD-flow-scripts, flow/platforms/sky130ram: the LEF SIZE and the Liberty area, cell_rise at the smallest load and cell_leakage_power of the macro";

/// How the words per row of a further row were obtained.
pub const FURTHER_MUX_NOTE: &str = "not in the files; the smallest power of two with array rows at most twice the columns, the rule the efabless logs show";

impl From<&FurtherRow> for Point {
    fn from(r: &FurtherRow) -> Point {
        Point {
            name: r.name.clone(),
            words: r.words,
            bits: r.bits,
            mux: r.mux,
            width_um: r.width_um,
            height_um: r.height_um,
            area_um2: r.area_um2,
            tcq_ns: r.tcq_ns,
            leakage_mw: r.leakage_mw,
        }
    }
}

/// Reads further rows from a tab separated file: `name words bits mux width_um height_um
/// area_um2 tcq_ns leakage_mw`, a header line, then one row per line. `#` lines are skipped.
///
/// # Errors
/// A line has the wrong number of fields or a number that does not parse.
pub fn read_extra(text: &str) -> Result<Vec<FurtherRow>> {
    let mut out = Vec::new();
    for (n, line) in text.lines().enumerate() {
        if line.starts_with('#') || line.starts_with("name\t") || line.trim().is_empty() {
            continue;
        }
        let f: Vec<&str> = line.split('\t').collect();
        if f.len() < 9 {
            bail!("line {}: expected 9 fields", n + 1);
        }
        out.push(FurtherRow {
            name: f[0].to_owned(),
            source: FURTHER_SOURCE.to_owned(),
            mux_note: FURTHER_MUX_NOTE.to_owned(),
            words: f[1].parse()?,
            bits: f[2].parse()?,
            mux: f[3].parse()?,
            width_um: f[4].parse()?,
            height_um: f[5].parse()?,
            area_um2: f[6].parse()?,
            tcq_ns: f[7].parse()?,
            leakage_mw: f[8].parse()?,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shape_reads_bits_then_words() {
        assert_eq!(
            shape("sky130_sram_1kbyte_1rw1r_32x256_8").unwrap(),
            (256, 32)
        );
        assert_eq!(
            shape("sky130_sram_1kbyte_1rw1r_8x1024_8").unwrap(),
            (1024, 8)
        );
    }

    #[test]
    fn log_shape_reads_the_array_and_the_mux() {
        let log = "x\n[bitcell_base_array/__init__]: Creating replica_bitcell_array 128 x 64\n\
                   [bitcell_array/__init__]: Creating bitcell_array 128 x 64\nWords per row: 2\n";
        assert_eq!(log_shape(log).unwrap(), (128, 64, 2));
        assert!(log_shape("nothing").is_err());
    }

    #[test]
    fn the_supply_comes_from_the_voltage_map() {
        let t = "    voltage_map ( VCCD1, 1.8 );\n    voltage_map ( VSSD1, 0 );\n";
        assert_eq!(
            voltage_map(t, "VCCD1").unwrap().to_bits(),
            1.8_f64.to_bits()
        );
        assert_eq!(
            voltage_map(t, "VSSD1").unwrap().to_bits(),
            0.0_f64.to_bits()
        );
        assert!(voltage_map(t, "VDD").is_err());
    }

    #[test]
    fn leakage_is_the_cell_attribute() {
        let t = "    leakage_power () {\n      value : 0.5;\n    }\n    cell_leakage_power : 0.009517;\n";
        assert_eq!(cell_leakage(t).unwrap().to_bits(), 0.009_517_f64.to_bits());
    }

    #[test]
    fn extra_points_parse() {
        let t = "name\twords\tbits\tmux\twidth_um\theight_um\tarea_um2\ttcq_ns\tleakage_mw\n\
                 a\t64\t40\t1\t100.5\t50.25\t5050.125\t0.25\t0.001\n";
        let p = read_extra(t).unwrap();
        assert_eq!(p.len(), 1);
        assert_eq!((p[0].words, p[0].bits, p[0].mux), (64, 40, 1));
        assert_eq!(p[0].source, FURTHER_SOURCE);
        assert_eq!(p[0].width_um.to_bits(), 100.5_f64.to_bits());
        assert!(read_extra("a\t1\n").is_err());
    }
}
