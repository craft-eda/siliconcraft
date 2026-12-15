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

use sc_api::diag::Diagnostic;
use serde_json::Value;

use crate::codes::INVARIANT;

/// The tables stored with the crate, one per kit.
const TABLES: [&str; 1] = [include_str!("../../data/wire_c_sky130_hd.json")];

/// One row: the rate at the anchor length.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Row {
    /// The length-weighted mean Steiner length in um of the nets of the bin.
    pub anchor_um: f64,
    /// The extracted capacitance in fF per um of Steiner length, pooled over the nets of the bin.
    pub c_ff_per_um: f64,
}

/// The table of one kit.
#[derive(Clone, Debug, PartialEq)]
pub struct CTable {
    /// The kit: a library whose name starts with this text uses the table.
    pub library: String,
    /// The rows by increasing anchor.
    pub rows: Vec<Row>,
}

impl CTable {
    /// The capacitance in fF per um of a data net of Steiner length `length_um`. One search
    /// over the few rows of the table, so a constant cost per net whatever the design.
    #[must_use]
    pub fn rate(&self, length_um: f64) -> f64 {
        let rows = &self.rows;
        let (Some(first), Some(last)) = (rows.first(), rows.last()) else {
            return 0.0;
        };
        // A NaN takes the first row.
        if length_um.is_nan() || length_um <= first.anchor_um {
            return first.c_ff_per_um;
        }
        if length_um >= last.anchor_um {
            return last.c_ff_per_um;
        }
        let hi = rows.partition_point(|r| r.anchor_um <= length_um);
        let (a, b) = (rows[hi - 1], rows[hi]);
        let t = (length_um / a.anchor_um).ln() / (b.anchor_um / a.anchor_um).ln();
        a.c_ff_per_um + t * (b.c_ff_per_um - a.c_ff_per_um)
    }

    /// The table of the kit of a library named `library`, if one is stored.
    ///
    /// # Errors
    /// An invariant error when a stored table is malformed (a test of the crate rules it out).
    pub fn for_library(library: &str) -> Result<Option<&'static CTable>, Diagnostic> {
        Ok(stored()?.iter().find(|t| library.starts_with(&t.library)))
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
                c_ff_per_um: num("c_ff_per_um")?,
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

/// The stored tables, read once.
fn stored() -> Result<&'static [CTable], Diagnostic> {
    static STORED: std::sync::OnceLock<Result<Vec<CTable>, String>> = std::sync::OnceLock::new();
    STORED
        .get_or_init(|| {
            TABLES
                .iter()
                .enumerate()
                .map(|(i, t)| CTable::parse(t).map_err(|e| format!("stored table {i}: {e}")))
                .collect()
        })
        .as_deref()
        .map_err(|e| Diagnostic::new(INVARIANT, format!("the wire capacitance table: {e}")))
}

#[cfg(test)]
#[allow(clippy::float_cmp, reason = "hand values in numeric tests")]
mod tests {
    use super::*;

    fn row(anchor_um: f64, c_ff_per_um: f64) -> Row {
        Row {
            anchor_um,
            c_ff_per_um,
        }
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
            assert_eq!(t.rate(r.anchor_um), r.c_ff_per_um);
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
        let text = TABLES[0];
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
            assert_eq!(r.c_ff_per_um.to_bits(), c.to_bits());
        }
    }

    #[test]
    fn the_stored_tables_are_well_formed_and_found_by_library_name() {
        let t = CTable::for_library("sky130_fd_sc_hd__tt_025C_1v80")
            .unwrap()
            .unwrap();
        assert_eq!(t.library, "sky130_fd_sc_hd");
        assert!(
            CTable::for_library("asap7sc7p5t_INVBUF_RVT_TT")
                .unwrap()
                .is_none()
        );
    }
}
