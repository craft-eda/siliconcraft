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
use sc_db::library::TableVar;
use sc_timing::Rf;
use sc_timing::delay::{PackedLib, TableRef};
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

/// A library whose arc `arc`, for output edge `out`, has the tables `t` on the axes it had.
/// The new values are appended to the data, so a table another arc shares is not touched.
///
/// # Errors
/// The grid of `t` is not the grid of the arc.
pub fn patch(lib: &PackedLib, arc: usize, out: Rf, t: &Table) -> Result<PackedLib> {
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
            kind: sc_db::library::ArcKind::Combinational,
            sense: sc_db::library::Sense::Positive,
            when: false,
            delay: [Some(t.clone()), Some(t.clone())],
            slew: [Some(t.clone()), Some(t)],
            constraint: [None, None],
            fit: None,
            wave: [None, None],
            wave_why: [None, None],
            from_cap_ff: 1.0,
            family_cap_ff: 1.0,
            unit_ps: None,
        });
        lib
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
        let p = patch(&lib, 0, Rf::Rise, &t).unwrap();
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
        assert!(patch(&lib, 0, Rf::Rise, &bad).is_err());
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
