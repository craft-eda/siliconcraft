//! The capacitance per micron of signal wires by the Steiner length of the net, one table per
//! kit.
//!
//! The extracted capacitance per micron of a data net rises with its Steiner length (short
//! nets are mostly pin stubs on the lowest layer, long nets run on the upper layers), so one
//! flat value overcharges short nets and undercharges long ones. A table gives the rate of a
//! net from its own Steiner length: one row per length bin with the length-weighted mean
//! Steiner length of the nets of the bin (the anchor) and the pooled rate of the bin. The rate
//! is piecewise linear in the logarithm of the length between the anchors and constant beyond
//! the first and the last one, so no decision flips at a bin edge.
//!
//! The numbers of the file are read with `serde_json` with `float_roundtrip` (set by the
//! `Cargo.toml` of this crate): without it the parser can round a decimal one unit in the last
//! place off, and a build in which another crate of the workspace turns the feature on reads
//! other bits than one that does not, which a placement that weights nets by slack turns into
//! another placement.
//!
//! The rows are data (`data/wire_c_<kit>.json`, written by `cargo xtask wire-fit`, with the
//! runs each row was fitted on). The design page "Extraction" gives the decision and when to
//! refit. The table is for the data nets only; the estimate of the clock nets never reads it.
//!
//! The same table form, with a resistance per um as its rate, is the resistance of signal wires
//! by Steiner length that a user gives in `wire.signal_r_by_length` ([`CTable::by_length`]): a
//! kit's values stay in the flow of the site, not in the crate.

use sc_api::diag::Diagnostic;
use serde_json::Value;

use super::detour::Detour;
use crate::codes::{INVARIANT, WIRE_BY_LENGTH_ROW};

/// The tables stored with the crate, one per kit.
const TABLES: [&str; 2] = [
    include_str!("../../data/wire_c_sky130_hd.json"),
    include_str!("../../data/wire_c_asap7.json"),
];

/// One row: the rate at the anchor length.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Row {
    /// The length-weighted mean Steiner length in um of the nets of the bin.
    pub anchor_um: f64,
    /// The rate per um of Steiner length at the anchor: the capacitance in fF (the extracted
    /// capacitance pooled over the nets of the bin, key `c_ff_per_um` of the file) or, for a
    /// table of the resistance, kOhm.
    pub rate: f64,
}

/// A table of a rate per um by Steiner length: of the capacitance of one kit, or of the
/// resistance given by a knob.
#[derive(Clone, Debug, PartialEq)]
pub struct CTable {
    /// The kit: a library whose name starts with this text uses the table. For a table of a
    /// knob, the name of the knob.
    pub library: String,
    /// The rows by increasing anchor.
    pub rows: Vec<Row>,
}

impl CTable {
    /// The rate per um of a data net of Steiner length `length_um`. One search over the few
    /// rows of the table, so a constant cost per net whatever the design.
    #[must_use]
    pub fn rate(&self, length_um: f64) -> f64 {
        let (lo, hi, t) = self.interpolation(length_um);
        match (self.rows.get(lo), self.rows.get(hi)) {
            (Some(a), Some(b)) => a.rate + t * (b.rate - a.rate),
            _ => 0.0,
        }
    }

    /// How [`CTable::rate`] reads the rows at `length_um`: the rate is that of row `lo` plus `t`
    /// times the step to row `hi` (`t` in `[0, 1]`, linear in the logarithm of the length between
    /// the anchors; `lo == hi` and `t == 0` at or beyond the first or the last anchor, and for a
    /// NaN, which takes the first row). The fit of a table (`cargo xtask wire-rc-fit`) reads the
    /// same weights, so the rows it fits are the ones the estimate applies.
    #[must_use]
    pub fn interpolation(&self, length_um: f64) -> (usize, usize, f64) {
        let rows = &self.rows;
        let (Some(first), Some(last)) = (rows.first(), rows.last()) else {
            return (0, 0, 0.0);
        };
        if length_um.is_nan() || length_um <= first.anchor_um {
            return (0, 0, 0.0);
        }
        if length_um >= last.anchor_um {
            return (rows.len() - 1, rows.len() - 1, 0.0);
        }
        let hi = rows.partition_point(|r| r.anchor_um <= length_um);
        let (a, b) = (rows[hi - 1], rows[hi]);
        let t = (length_um / a.anchor_um).ln() / (b.anchor_um / a.anchor_um).ln();
        (hi - 1, hi, t)
    }

    /// The table of a list knob `knob` of rows `LENGTH:RATE` (Steiner length in um, rate per
    /// um), `None` for no row.
    ///
    /// # Errors
    /// `TIM0445` naming the first row that is not two finite numbers split by `:`, or has a
    /// length that is not above 0 and above the length of the row before it, or a negative rate.
    pub fn by_length(knob: &str, rows: &[String]) -> Result<Option<CTable>, Diagnostic> {
        if rows.is_empty() {
            return Ok(None);
        }
        let mut out: Vec<Row> = Vec::with_capacity(rows.len());
        for (i, text) in rows.iter().enumerate() {
            let bad = |why: &str| {
                Diagnostic::new(
                    WIRE_BY_LENGTH_ROW,
                    format!("`{knob}` row {i} `{text}`: {why}"),
                )
            };
            let (l, r) = text
                .split_once(':')
                .ok_or_else(|| bad("expected LENGTH:RATE"))?;
            let num = |v: &str| v.trim().parse::<f64>().ok().filter(|x| x.is_finite());
            let (Some(anchor_um), Some(rate)) = (num(l), num(r)) else {
                return Err(bad("the length and the rate must be finite numbers"));
            };
            if anchor_um <= 0.0 || out.last().is_some_and(|p| p.anchor_um >= anchor_um) {
                return Err(bad(
                    "the lengths must be above 0 and increase from row to row",
                ));
            }
            if rate < 0.0 {
                return Err(bad("the rate must be at least 0"));
            }
            out.push(Row { anchor_um, rate });
        }
        Ok(Some(CTable {
            library: knob.to_owned(),
            rows: out,
        }))
    }

    /// The table of the kit of a library named `library`, if one is stored.
    ///
    /// # Errors
    /// An invariant error when a stored table is malformed (a test of the crate rules it out).
    pub fn for_library(library: &str) -> Result<Option<&'static CTable>, Diagnostic> {
        Ok(stored()?
            .iter()
            .map(|k| &k.table)
            .find(|t| library.starts_with(&t.library)))
    }

    /// The detour factors by sink count of the kit of a library named `library`, if its table
    /// file holds them.
    ///
    /// # Errors
    /// As [`CTable::for_library`].
    pub fn detour_for_library(library: &str) -> Result<Option<&'static Detour>, Diagnostic> {
        Ok(stored()?
            .iter()
            .find(|k| library.starts_with(&k.table.library))
            .and_then(|k| k.detour.as_ref()))
    }

    /// Reads a table from its JSON text: `library` and `rows`, each row with `anchor_um` and
    /// `c_ff_per_um`; other fields (the sources of the row) are ignored.
    ///
    /// # Errors
    /// A message naming what is wrong: a missing field, a value that is not a finite number of
    /// at least 0, anchors that are not positive and increasing, or no row.
    pub fn parse(text: &str) -> Result<CTable, String> {
        let v: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
        let library = v
            .get("library")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or("no `library`")?
            .to_owned();
        let list = v
            .get("rows")
            .and_then(Value::as_array)
            .filter(|a| !a.is_empty())
            .ok_or("no `rows`")?;
        let mut rows: Vec<Row> = Vec::with_capacity(list.len());
        for (i, r) in list.iter().enumerate() {
            let num = |k: &str| {
                r.get(k)
                    .and_then(Value::as_f64)
                    .filter(|x| x.is_finite() && *x >= 0.0)
                    .ok_or(format!(
                        "row {i}: `{k}` is not a finite number of at least 0"
                    ))
            };
            let row = Row {
                anchor_um: num("anchor_um")?,
                rate: num("c_ff_per_um")?,
            };
            if row.anchor_um <= 0.0 || rows.last().is_some_and(|p| p.anchor_um >= row.anchor_um) {
                return Err(format!(
                    "row {i}: the anchors are not positive and increasing"
                ));
            }
            rows.push(row);
        }
        Ok(CTable { library, rows })
    }
}

/// The file of one kit: its table and, when fitted, its detour factors.
struct Kit {
    /// The capacitance by length.
    table: CTable,
    /// The detour factors by sink count.
    detour: Option<Detour>,
}

/// Reads the file of a kit.
fn kit(text: &str) -> Result<Kit, String> {
    let v: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
    Ok(Kit {
        table: CTable::parse(text)?,
        detour: Detour::parse(&v)?,
    })
}

/// The stored kit files, read once.
fn stored() -> Result<&'static [Kit], Diagnostic> {
    static STORED: std::sync::OnceLock<Result<Vec<Kit>, String>> = std::sync::OnceLock::new();
    STORED
        .get_or_init(|| {
            TABLES
                .iter()
                .enumerate()
                .map(|(i, t)| kit(t).map_err(|e| format!("stored table {i}: {e}")))
                .collect()
        })
        .as_deref()
        .map_err(|e| Diagnostic::new(INVARIANT, format!("the wire capacitance table: {e}")))
}

#[cfg(test)]
#[allow(clippy::float_cmp, reason = "hand values in numeric tests")]
mod tests {
    use super::*;

    fn row(anchor_um: f64, rate: f64) -> Row {
        Row { anchor_um, rate }
    }

    fn table() -> CTable {
        CTable {
            library: "kit".to_owned(),
            rows: vec![row(4.0, 0.10), row(16.0, 0.20), row(256.0, 0.30)],
        }
    }

    #[test]
    fn the_rate_at_an_anchor_is_the_row() {
        let t = table();
        for r in &t.rows {
            assert_eq!(t.rate(r.anchor_um), r.rate);
        }
    }

    #[test]
    fn the_rate_is_linear_in_the_log_of_the_length_between_anchors() {
        let t = table();
        // 8 is the geometric middle of 4 and 16; 64 is that of 16 and 256.
        assert!((t.rate(8.0) - 0.15).abs() < 1e-12, "{}", t.rate(8.0));
        assert!((t.rate(64.0) - 0.25).abs() < 1e-12, "{}", t.rate(64.0));
    }

    #[test]
    fn the_rate_is_constant_beyond_the_ends() {
        let t = table();
        assert_eq!(t.rate(0.0), 0.10);
        assert_eq!(t.rate(1.0), 0.10);
        assert_eq!(t.rate(1e6), 0.30);
        assert_eq!(t.rate(f64::NAN), 0.10);
    }

    #[test]
    fn the_rate_has_no_step_and_never_falls_for_a_rising_table() {
        let t = table();
        let mut prev = t.rate(0.5);
        let mut l = 0.5;
        while l < 1000.0 {
            l *= 1.001;
            let r = t.rate(l);
            assert!(r >= prev - 1e-15 && r - prev < 1e-3, "{l}: {prev} -> {r}");
            prev = r;
        }
    }

    #[test]
    fn a_malformed_table_names_the_row() {
        for (text, want) in [
            ("{", "EOF"),
            (
                r#"{"rows":[{"anchor_um":1,"c_ff_per_um":1}]}"#,
                "no `library`",
            ),
            (r#"{"library":"k","rows":[]}"#, "no `rows`"),
            (
                r#"{"library":"k","rows":[{"anchor_um":1,"c_ff_per_um":-1}]}"#,
                "row 0: `c_ff_per_um` is not a finite number",
            ),
            (
                r#"{"library":"k","rows":[{"anchor_um":2,"c_ff_per_um":1},{"anchor_um":2,"c_ff_per_um":1}]}"#,
                "row 1: the anchors are not positive and increasing",
            ),
        ] {
            let e = CTable::parse(text).unwrap_err();
            assert!(e.contains(want), "{e}");
        }
    }

    /// The rows read from the text are the nearest numbers to it, as `str::parse` gives them.
    #[test]
    fn the_numbers_of_the_stored_table_are_read_to_the_nearest_value() {
        for text in TABLES {
            let t = CTable::parse(text).unwrap();
            let of = |key: &str| -> Vec<f64> {
                text.lines()
                    .filter_map(|l| l.trim().strip_prefix(&format!("\"{key}\": ")))
                    .map(|v| v.trim_end_matches(',').parse::<f64>().unwrap())
                    .collect()
            };
            let (anchors, rates) = (of("anchor_um"), of("c_ff_per_um"));
            assert_eq!(anchors.len(), t.rows.len());
            for ((r, a), c) in t.rows.iter().zip(anchors).zip(rates) {
                assert_eq!(r.anchor_um.to_bits(), a.to_bits());
                assert_eq!(r.rate.to_bits(), c.to_bits());
            }
        }
    }

    #[test]
    fn the_stored_tables_are_well_formed_and_found_by_library_name() {
        let t = CTable::for_library("sky130_fd_sc_hd__tt_025C_1v80")
            .unwrap()
            .unwrap();
        assert_eq!(t.library, "sky130_fd_sc_hd");
        let a = CTable::for_library("asap7sc7p5t_INVBUF_RVT_TT")
            .unwrap()
            .unwrap();
        assert_eq!(a.library, "asap7sc7p5t");
        assert!(CTable::for_library("another_kit").unwrap().is_none());
        for lib in ["sky130_fd_sc_hd__tt_025C_1v80", "asap7sc7p5t_INVBUF_RVT_TT"] {
            let d = CTable::detour_for_library(lib).unwrap().unwrap();
            assert!(
                d.factor(1) < d.factor(4) && d.factor(4) < d.factor(40),
                "{lib}: {d:?}"
            );
        }
        assert!(CTable::detour_for_library("another_kit").unwrap().is_none());
    }

    #[test]
    fn a_knob_table_reads_its_rows_and_rates_like_the_kit_table() {
        let rows: Vec<String> = ["4:0.10", " 16 : 0.20", "256:0.30"]
            .iter()
            .map(|s| (*s).to_owned())
            .collect();
        let t = CTable::by_length("wire.signal_r_by_length", &rows)
            .unwrap()
            .unwrap();
        assert_eq!(t.rows, table().rows);
        assert_eq!(t.library, "wire.signal_r_by_length");
        assert!((t.rate(8.0) - 0.15).abs() < 1e-12, "{}", t.rate(8.0));
        assert!(CTable::by_length("k", &[]).unwrap().is_none());
    }

    #[test]
    fn a_malformed_knob_row_is_tim0445_naming_the_row() {
        for (rows, want) in [
            (vec!["4"], "row 0 `4`: expected LENGTH:RATE"),
            (
                vec!["4:x"],
                "row 0 `4:x`: the length and the rate must be finite",
            ),
            (vec!["4:inf"], "must be finite"),
            (vec!["0:0.1"], "row 0 `0:0.1`: the lengths must be above 0"),
            (
                vec!["4:0.1", "4:0.2"],
                "row 1 `4:0.2`: the lengths must be above 0 and increase",
            ),
            (
                vec!["4:-0.1"],
                "row 0 `4:-0.1`: the rate must be at least 0",
            ),
        ] {
            let rows: Vec<String> = rows.iter().map(|s| (*s).to_owned()).collect();
            let e = CTable::by_length("wire.signal_r_by_length", &rows).unwrap_err();
            assert_eq!(*e.code(), WIRE_BY_LENGTH_ROW);
            assert!(
                e.message.starts_with("`wire.signal_r_by_length` "),
                "{}",
                e.message
            );
            assert!(e.message.contains(want), "{}", e.message);
        }
    }

    #[test]
    fn the_interpolation_gives_the_rate() {
        let t = table();
        for l in [0.5, 4.0, 6.0, 16.0, 40.0, 256.0, 1e5] {
            let (lo, hi, w) = t.interpolation(l);
            let want = t.rows[lo].rate + w * (t.rows[hi].rate - t.rows[lo].rate);
            assert_eq!(t.rate(l).to_bits(), want.to_bits(), "{l}");
            assert!((0.0..=1.0).contains(&w));
        }
        assert_eq!(t.interpolation(8.0).0, 0);
        assert_eq!(t.interpolation(8.0).1, 1);
    }
}
