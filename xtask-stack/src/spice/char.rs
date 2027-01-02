//! Characterisation of a cell arc from its own netlist (`self` mode).
//!
//! The sky130 cell netlists have no layout parasitics, so the cell is faster than its Liberty
//! tables and a comparison against SPICE would mostly measure that. In `self` mode the arc is
//! simulated on capacitors at every point of the grid of its Liberty tables (7 x 7), once, and
//! the timer side is fed those tables: what is left between the timer and SPICE is the driver
//! model and the interpolation. The tables are cached by a digest of what decides them (the
//! netlist, the models, the deck text, the simulator).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use craft_db::library::TableVar;
use sc_timing::Rf;
use sc_timing::delay::{PackedLib, PinThr, TableRef};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// The arc and the state it is characterised in.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Key {
    /// The Liberty cell.
    pub cell: String,
    /// The switching input pin.
    pub from: String,
    /// The output pin.
    pub to: String,
    /// The edge at the input pin.
    pub in_rise: bool,
    /// The edge at the output pin.
    pub out_rise: bool,
    /// The other inputs, 0 or 1.
    pub side: BTreeMap<String, u8>,
}

impl Key {
    /// A text form for the digest and the file name.
    #[must_use]
    pub fn text(&self) -> String {
        let side: Vec<String> = self.side.iter().map(|(k, v)| format!("{k}={v}")).collect();
        format!(
            "{} {}>{} {}>{} [{}]",
            self.cell,
            self.from,
            self.to,
            if self.in_rise { "r" } else { "f" },
            if self.out_rise { "r" } else { "f" },
            side.join(",")
        )
    }
}

/// The characterised tables of one arc: values on the grid, row-major, input slew by load.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Table {
    /// The input slews in ps.
    pub slews: Vec<f64>,
    /// The loads in fF.
    pub loads: Vec<f64>,
    /// The delay in ps.
    pub delay: Vec<f64>,
    /// The output slew in ps.
    pub slew: Vec<f64>,
}

/// The grid of the delay table of arc `arc` for output edge `out`: the input slews and the
/// loads.
///
/// # Errors
/// The table is not a table of input slew by load, or the slew table has other axes.
pub fn axes(lib: &PackedLib, arc: usize, out: Rf) -> Result<(Vec<f64>, Vec<f64>)> {
    let a = &lib.arcs[arc];
    let d = a.delay[out.idx()].as_ref().context("no delay table")?;
    let s = a.slew[out.idx()].as_ref().context("no slew table")?;
    for t in [d, s] {
        if t.var1 != Some(TableVar::InputSlewPs) || t.var2 != Some(TableVar::LoadFf) {
            bail!("the table is not input slew by load");
        }
    }
    let ax = |t: &TableRef| {
        (
            lib.data[t.i1.start as usize..t.i1.end as usize].to_vec(),
            lib.data[t.i2.start as usize..t.i2.end as usize].to_vec(),
        )
    };
    let (da, sa) = (ax(d), ax(s));
    if da != sa {
        bail!("the delay and slew tables have different axes");
    }
    Ok(da)
}

/// The version of the code that decides a characterisation (the deck, the measures, the
/// table layout). It is part of every digest: a change of that code bumps it, so a table
/// of the old code is never read back.
pub const CODE_VERSION: u32 = 2;

/// The digest of what decides a characterisation: the code version, the key, the text of the
/// models and netlist of the cell, the text of a deck of the grid with every value of its two
/// axes, and the simulator.
#[must_use]
pub fn digest(key: &Key, data_text: &str, deck_text: &str, simulator: &str) -> String {
    let mut h = Sha256::new();
    let version = CODE_VERSION.to_string();
    for part in [
        version.as_str(),
        key.text().as_str(),
        data_text,
        deck_text,
        simulator,
    ] {
        h.update((part.len() as u64).to_le_bytes());
        h.update(part.as_bytes());
    }
    hex(&h.finalize())
}

/// The lower case hexadecimal text of `bytes`.
#[must_use]
pub fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// The cache file of a digest.
#[must_use]
pub fn path(dir: &Path, digest: &str) -> PathBuf {
    dir.join(format!("{digest}.json"))
}

/// The cached table, if the file exists and holds a table of the same grid size.
#[must_use]
pub fn read(dir: &Path, digest: &str) -> Option<Table> {
    let t: Table = serde_json::from_slice(&std::fs::read(path(dir, digest)).ok()?).ok()?;
    let n = t.slews.len() * t.loads.len();
    (t.delay.len() == n && t.slew.len() == n).then_some(t)
}

/// Writes the table to the cache, through a temporary file so that a reader never sees half
/// of one.
///
/// # Errors
/// The file cannot be written.
pub fn write(dir: &Path, digest: &str, t: &Table) -> Result<()> {
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join(format!("{digest}.tmp{}", std::process::id()));
    std::fs::write(&tmp, serde_json::to_vec_pretty(t)?)?;
    std::fs::rename(&tmp, path(dir, digest))?;
    Ok(())
}

/// The thresholds of the output pin as the fit of the library build takes them.
fn thresholds(thr: &PinThr) -> craft_db::library::Thresholds {
    craft_db::library::Thresholds {
        input_rise_pct: thr.input[0],
        input_fall_pct: thr.input[1],
        output_rise_pct: thr.output[0],
        output_fall_pct: thr.output[1],
        slew_lower_rise_pct: thr.slew_lower[0],
        slew_lower_fall_pct: thr.slew_lower[1],
        slew_upper_rise_pct: thr.slew_upper[0],
        slew_upper_fall_pct: thr.slew_upper[1],
        slew_derate: thr.derate,
    }
}

/// A library whose arc `arc`, for output edge `out`, has the tables `t` on the axes it had, and,
/// when the arc had a driver waveform, the waveform fitted to those tables by the fit of the
/// library build (`sc_libbuild::fit_tables`, the thresholds `thr` of the output pin, the swing of
/// the old record): the delay, the slew and the waveform of the arc come from one source, never
/// the kit's CCS or its fit of the kit tables. A fit with no solution leaves the arc without a
/// waveform and with the reason, as the library build does. The new values are appended to the
/// data, so a table another arc shares is not touched.
///
/// # Errors
/// The grid of `t` is not the grid of the arc.
pub fn patch(lib: &PackedLib, arc: usize, out: Rf, t: &Table, thr: &PinThr) -> Result<PackedLib> {
    let (slews, loads) = axes(lib, arc, out)?;
    if slews != t.slews || loads != t.loads {
        bail!("the characterised grid is not the grid of the library");
    }
    let mut patched = lib.clone();
    for (which, values) in [(0, &t.delay), (1, &t.slew)] {
        let old = if which == 0 {
            lib.arcs[arc].delay[out.idx()].clone()
        } else {
            lib.arcs[arc].slew[out.idx()].clone()
        }
        .context("no table")?;
        let at = u32::try_from(patched.data.len()).context("the data array is too large")?;
        patched.data.extend_from_slice(values);
        let new = TableRef { v: at, ..old };
        if which == 0 {
            patched.arcs[arc].delay[out.idx()] = Some(new);
        } else {
            patched.arcs[arc].slew[out.idx()] = Some(new);
        }
    }
    if let Some(old) = &lib.arcs[arc].wave[out.idx()] {
        let table = |values: &[f64]| craft_db::library::Table {
            var_1: Some(TableVar::InputSlewPs),
            index_1: t.slews.clone(),
            var_2: Some(TableVar::LoadFf),
            index_2: t.loads.clone(),
            values: values.to_vec(),
        };
        match sc_libbuild::fit_tables(
            &thresholds(thr),
            out == Rf::Rise,
            &table(&t.delay),
            &table(&t.slew),
            || Some(old.swing),
        ) {
            Ok(w) => patched
                .set_wave(arc, out, &w)
                .map_err(anyhow::Error::msg)
                .context("the fitted waveform of the characterised tables")?,
            Err(sc_libbuild::FitFail::NoSolution(i, j)) => {
                patched.arcs[arc].wave[out.idx()] = None;
                patched.arcs[arc].wave_why[out.idx()] =
                    Some(craft_db::library::WaveAbsent::FitNoSolution {
                        slew: u16::try_from(i).unwrap_or(u16::MAX),
                        load: u16::try_from(j).unwrap_or(u16::MAX),
                    });
                patched.id = sc_timing::delay::LibId::default();
            }
            Err(e) => bail!("the characterised tables cannot be fitted: {e:?}"),
        }
    }
    Ok(patched)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key() -> Key {
        Key {
            cell: "c".into(),
            from: "A".into(),
            to: "X".into(),
            in_rise: true,
            out_rise: false,
            side: BTreeMap::from([("B".to_owned(), 1)]),
        }
    }

    /// A library with one arc whose delay and slew tables share one 2 x 2 grid and one set of
    /// values (as a library that deduplicates tables has).
    fn tiny() -> PackedLib {
        let mut lib = PackedLib {
            data: vec![10.0, 20.0, 1.0, 2.0, 5.0, 6.0, 7.0, 8.0],
            ..PackedLib::default()
        };
        let t = TableRef {
            var1: Some(TableVar::InputSlewPs),
            var2: Some(TableVar::LoadFf),
            i1: 0..2,
            i2: 2..4,
            v: 4,
        };
        lib.arcs.push(sc_timing::delay::ArcRec {
            from_pin: 0,
            to_pin: 1,
            kind: craft_db::library::ArcKind::Combinational,
            sense: craft_db::library::Sense::Positive,
            when: false,
            delay: [Some(t.clone()), Some(t.clone())],
            slew: [Some(t.clone()), Some(t)],
            constraint: [None, None],
            fit: None,
            wave: [None, None],
            wave_why: [None, None],
            from_cap_ff: 1.0,
            family_cap_ff: 1.0,
            clock_pass: None,
            unit_ps: None,
        });
        lib
    }

    fn thr() -> PinThr {
        PinThr {
            input: [50.0; 2],
            output: [50.0; 2],
            slew_lower: [20.0; 2],
            slew_upper: [80.0; 2],
            derate: 1.0,
        }
    }

    /// The kit's waveform record of the arc of `tiny`: a CCS record that is not the fit of
    /// any table.
    fn kit_wave() -> craft_db::library::DriverWaves {
        craft_db::library::DriverWaves {
            slew: vec![10.0, 20.0],
            load: vec![1.0, 2.0],
            levels: vec![0.2, 0.5, 0.8],
            time: vec![1.0, 2.0, 3.0, 1.5, 2.5, 3.5, 2.0, 3.0, 4.0, 2.5, 3.5, 4.5],
            current: vec![0.1; 12],
            reference: vec![0.0, 0.0],
            swing: 0.7,
            source: craft_db::library::WaveSource::Ccs,
        }
    }

    /// The record of an arc as the lookup reads it.
    fn wave_of(lib: &PackedLib, arc: usize, out: Rf) -> craft_db::library::DriverWaves {
        let w = lib.arcs[arc].wave[out.idx()].as_ref().unwrap();
        let r = |x: &std::ops::Range<u32>| lib.data[x.start as usize..x.end as usize].to_vec();
        let (slew, load, levels) = (r(&w.slew), r(&w.load), r(&w.levels));
        let n = slew.len() * load.len() * levels.len();
        let at = |s: u32| lib.data[s as usize..s as usize + n].to_vec();
        craft_db::library::DriverWaves {
            reference: r(&w.reference),
            time: at(w.t),
            current: at(w.i),
            slew,
            load,
            levels,
            swing: w.swing,
            source: w.source,
        }
    }

    /// In `self` mode the waveform of the arc is the fit of the characterised tables, whatever
    /// record the kit had, and the library takes a new identity.
    #[test]
    fn a_patched_arc_has_the_waveform_fitted_to_its_new_tables() {
        let mut lib = tiny();
        lib.set_wave(0, Rf::Rise, &kit_wave()).unwrap();
        let t = Table {
            slews: vec![10.0, 20.0],
            loads: vec![1.0, 2.0],
            delay: vec![10.0, 14.0, 12.0, 16.0],
            slew: vec![8.0, 12.0, 9.0, 13.0],
        };
        let p = patch(&lib, 0, Rf::Rise, &t, &thr()).unwrap();
        let table = |values: &[f64]| craft_db::library::Table {
            var_1: Some(TableVar::InputSlewPs),
            index_1: t.slews.clone(),
            var_2: Some(TableVar::LoadFf),
            index_2: t.loads.clone(),
            values: values.to_vec(),
        };
        let want = sc_libbuild::fit_tables(
            &craft_db::library::Thresholds::default(),
            true,
            &table(&t.delay),
            &table(&t.slew),
            || Some(0.7),
        )
        .unwrap();
        let got = wave_of(&p, 0, Rf::Rise);
        assert_eq!(got.source, craft_db::library::WaveSource::Fit);
        assert_eq!(got, want);
        // The kit's record is not the fit, and the old library keeps it.
        assert_ne!(wave_of(&lib, 0, Rf::Rise), want);
        assert_eq!(wave_of(&lib, 0, Rf::Rise), kit_wave());
        assert_ne!(p.id.0, lib.id.0);
        // An edge with no waveform stays without one.
        assert!(p.arcs[0].wave[Rf::Fall.idx()].is_none());
    }

    #[test]
    fn a_patched_arc_reads_the_new_values_and_leaves_the_old_ones() {
        let lib = tiny();
        let (s, l) = axes(&lib, 0, Rf::Rise).unwrap();
        assert_eq!((s.clone(), l.clone()), (vec![10.0, 20.0], vec![1.0, 2.0]));
        let t = Table {
            slews: s,
            loads: l,
            delay: vec![50.0, 60.0, 70.0, 80.0],
            slew: vec![0.5, 0.6, 0.7, 0.8],
        };
        let p = patch(&lib, 0, Rf::Rise, &t, &thr()).unwrap();
        let at = |lib: &PackedLib, table: &Option<TableRef>| {
            sc_timing::delay::nldm::lookup(table.as_ref().unwrap(), &lib.data, 20.0, 2.0)
        };
        // The rising delay and slew are the new corner values.
        assert!((at(&p, &p.arcs[0].delay[Rf::Rise.idx()]) - 80.0).abs() < 1e-12);
        assert!((at(&p, &p.arcs[0].slew[Rf::Rise.idx()]) - 0.8).abs() < 1e-12);
        // The falling tables share the old values and keep them.
        assert!((at(&p, &p.arcs[0].delay[Rf::Fall.idx()]) - 8.0).abs() < 1e-12);
        // A grid that is not the library's is refused.
        let mut bad = t;
        bad.loads = vec![1.0, 3.0];
        assert!(patch(&lib, 0, Rf::Rise, &bad, &thr()).is_err());
    }

    #[test]
    fn the_digest_follows_every_input() {
        let d = digest(&key(), "models", "deck", "ngspice-45");
        assert_eq!(d, digest(&key(), "models", "deck", "ngspice-45"));
        assert_ne!(d, digest(&key(), "models2", "deck", "ngspice-45"));
        assert_ne!(d, digest(&key(), "models", "deck2", "ngspice-45"));
        assert_ne!(d, digest(&key(), "models", "deck", "ngspice-46"));
        let mut k = key();
        k.side.insert("B".into(), 0);
        assert_ne!(d, digest(&k, "models", "deck", "ngspice-45"));
        // The boundary between two parts is part of the digest.
        assert_ne!(
            digest(&key(), "ab", "c", "s"),
            digest(&key(), "a", "bc", "s")
        );
    }

    #[test]
    fn a_table_round_trips_and_a_wrong_size_is_a_miss() {
        let dir = std::env::temp_dir().join(format!("sc-char-test-{}", std::process::id()));
        let t = Table {
            slews: vec![1.0, 2.0],
            loads: vec![1.0, 2.0, 3.0],
            delay: vec![0.5; 6],
            slew: vec![0.25; 6],
        };
        write(&dir, "d1", &t).unwrap();
        assert_eq!(read(&dir, "d1"), Some(t.clone()));
        assert_eq!(read(&dir, "nope"), None);
        let mut bad = t;
        bad.delay.pop();
        write(&dir, "d2", &bad).unwrap();
        assert_eq!(read(&dir, "d2"), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
