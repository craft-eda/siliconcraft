//! The detour factor of signal nets by their number of sinks.
//!
//! The estimate of a placed net is built on its minimum-length Steiner tree. The routed tree of
//! the same net is longer, and the more sinks the net has the more: the router shares tracks
//! with other nets and reaches each pin at an access point, not at the place the tree assumes.
//! A correction of the estimated length by the pin count of the net is the published form
//! (`[@cheng94]` on the design page "Extraction"). The factor of a net is the routed length
//! over the Steiner length, pooled over the routed nets of its sink class; the estimate
//! multiplies the Steiner length of a data net by it before the length becomes resistance and
//! capacitance. A class whose routed nets are shorter than their trees has a factor below 1.
//!
//! The rows are data: the kit's are in its table file (`data/wire_c_<kit>.json`, key `detour`,
//! written by `cargo xtask wire-fit`), a user's are the knob `wire.signal_detour_by_sinks`. A
//! row holds from its sink count up to the next row. Clock nets never read the factor.

use craft_api::diag::Diagnostic;
use serde_json::Value;

use crate::codes::WIRE_DETOUR_ROW;

/// One row: the factor of the nets with at least `sinks` sinks, up to the next row.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DetourRow {
    /// The lowest sink count of the class.
    pub sinks: u32,
    /// Routed length over Steiner length of the class.
    pub factor: f64,
}

/// The detour factors of one kit, or of a knob.
#[derive(Clone, Debug, PartialEq)]
pub struct Detour {
    /// The rows by increasing sink count; the first is at one sink.
    pub rows: Vec<DetourRow>,
}

impl Detour {
    /// The factor of a net of `sinks` sinks: the row of the largest sink count at or below it
    /// (the first row for a net without a sink). One search over the few rows, so a constant
    /// cost per net whatever the design.
    #[must_use]
    pub fn factor(&self, sinks: usize) -> f64 {
        let n = u32::try_from(sinks).unwrap_or(u32::MAX);
        let i = self.rows.partition_point(|r| r.sinks <= n);
        self.rows.get(i.saturating_sub(1)).map_or(1.0, |r| r.factor)
    }

    /// The rows as text, for a note.
    #[must_use]
    pub fn text(&self) -> String {
        self.rows
            .iter()
            .map(|r| format!("{}:{}", r.sinks, r.factor))
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// Checks the rows: the first at one sink, the counts increasing, the factors finite and
    /// above 0.
    fn checked(rows: Vec<DetourRow>) -> Result<Detour, String> {
        for (i, r) in rows.iter().enumerate() {
            if !r.factor.is_finite() || r.factor <= 0.0 {
                return Err(format!(
                    "row {i}: the factor must be a finite number above 0"
                ));
            }
            let want_first = i == 0 && r.sinks != 1;
            if want_first || i.checked_sub(1).is_some_and(|p| rows[p].sinks >= r.sinks) {
                return Err(format!(
                    "row {i}: the sink counts must start at 1 and increase from row to row"
                ));
            }
        }
        if rows.is_empty() {
            return Err("no row".to_owned());
        }
        Ok(Detour { rows })
    }

    /// The factors of a list knob `knob` of rows `SINKS:FACTOR`, `None` for no row.
    ///
    /// # Errors
    /// `TIM0450` naming the first row that is not a whole number and a finite number split by
    /// `:`, a first row that is not at one sink, sink counts that do not increase, or a factor
    /// that is not above 0.
    pub fn by_sinks(knob: &str, rows: &[String]) -> Result<Option<Detour>, Diagnostic> {
        if rows.is_empty() {
            return Ok(None);
        }
        let mut out = Vec::with_capacity(rows.len());
        for (i, text) in rows.iter().enumerate() {
            let parsed = text.split_once(':').and_then(|(s, f)| {
                Some(DetourRow {
                    sinks: s.trim().parse::<u32>().ok()?,
                    factor: f.trim().parse::<f64>().ok()?,
                })
            });
            let Some(row) = parsed else {
                return Err(Diagnostic::new(
                    WIRE_DETOUR_ROW,
                    format!(
                        "`{knob}` row {i} `{text}`: expected SINKS:FACTOR, a whole number and a number"
                    ),
                ));
            };
            out.push(row);
        }
        Detour::checked(out)
            .map(Some)
            .map_err(|e| Diagnostic::new(WIRE_DETOUR_ROW, format!("`{knob}` {e}")))
    }

    /// Reads the factors of a kit table file: the array `detour` of objects with `sinks` and
    /// `factor`; other fields (the sources of the row) are ignored. `None` for a file without
    /// the key.
    ///
    /// # Errors
    /// A message naming what is wrong, as [`Detour::by_sinks`].
    pub fn parse(file: &Value) -> Result<Option<Detour>, String> {
        let Some(list) = file.get("detour") else {
            return Ok(None);
        };
        let list = list.as_array().ok_or("`detour` is not an array")?;
        let mut rows = Vec::with_capacity(list.len());
        for (i, r) in list.iter().enumerate() {
            let sinks = r
                .get("sinks")
                .and_then(Value::as_u64)
                .and_then(|v| u32::try_from(v).ok())
                .ok_or(format!("detour row {i}: `sinks` is not a whole number"))?;
            let factor = r
                .get("factor")
                .and_then(Value::as_f64)
                .ok_or(format!("detour row {i}: `factor` is not a number"))?;
            rows.push(DetourRow { sinks, factor });
        }
        Detour::checked(rows)
            .map(Some)
            .map_err(|e| format!("detour {e}"))
    }
}

#[cfg(test)]
#[allow(clippy::float_cmp, reason = "hand values in numeric tests")]
mod tests {
    use super::*;

    fn rows(text: &[&str]) -> Vec<String> {
        text.iter().map(|s| (*s).to_owned()).collect()
    }

    fn detour() -> Detour {
        Detour::by_sinks("k", &rows(&["1:0.95", " 2 : 1.05", "9:1.10"]))
            .unwrap()
            .unwrap()
    }

    #[test]
    fn a_net_takes_the_row_of_its_sink_class() {
        let d = detour();
        for (sinks, want) in [
            (0, 0.95),
            (1, 0.95),
            (2, 1.05),
            (8, 1.05),
            (9, 1.10),
            (5000, 1.10),
            (usize::MAX, 1.10),
        ] {
            assert_eq!(d.factor(sinks), want, "{sinks}");
        }
    }

    #[test]
    fn no_row_is_no_detour_table() {
        assert!(Detour::by_sinks("k", &[]).unwrap().is_none());
        assert!(
            Detour::parse(&serde_json::json!({"rows": []}))
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn a_malformed_knob_row_is_tim0450_naming_the_row() {
        for (text, want) in [
            (vec!["1"], "row 0 `1`: expected SINKS:FACTOR"),
            (vec!["1.5:1"], "row 0 `1.5:1`: expected SINKS:FACTOR"),
            (vec!["1:x"], "row 0 `1:x`: expected SINKS:FACTOR"),
            (vec!["2:1.0"], "row 0: the sink counts must start at 1"),
            (
                vec!["1:1.0", "1:1.1"],
                "row 1: the sink counts must start at 1 and increase",
            ),
            (
                vec!["1:0"],
                "row 0: the factor must be a finite number above 0",
            ),
            (
                vec!["1:inf"],
                "row 0: the factor must be a finite number above 0",
            ),
            (
                vec!["1:NaN"],
                "row 0: the factor must be a finite number above 0",
            ),
        ] {
            let e = Detour::by_sinks("wire.signal_detour_by_sinks", &rows(&text)).unwrap_err();
            assert_eq!(*e.code(), WIRE_DETOUR_ROW);
            assert!(
                e.message.starts_with("`wire.signal_detour_by_sinks` "),
                "{}",
                e.message
            );
            assert!(e.message.contains(want), "{}", e.message);
        }
    }

    #[test]
    fn a_kit_file_gives_its_rows_and_names_a_bad_one() {
        let v = serde_json::json!({"detour": [
            {"sinks": 1, "factor": 0.95, "nets": 3.0},
            {"sinks": 2, "factor": 1.05},
            {"sinks": 9, "factor": 1.10},
        ]});
        assert_eq!(Detour::parse(&v).unwrap().unwrap(), detour());
        for (v, want) in [
            (serde_json::json!({"detour": 1}), "`detour` is not an array"),
            (serde_json::json!({"detour": []}), "detour no row"),
            (
                serde_json::json!({"detour": [{"sinks": 1.5, "factor": 1.0}]}),
                "detour row 0: `sinks` is not a whole number",
            ),
            (
                serde_json::json!({"detour": [{"sinks": 1}]}),
                "detour row 0: `factor` is not a number",
            ),
            (
                serde_json::json!({"detour": [{"sinks": 3, "factor": 1.0}]}),
                "detour row 0: the sink counts must start at 1",
            ),
        ] {
            let e = Detour::parse(&v).unwrap_err();
            assert!(e.contains(want), "{e}");
        }
    }

    #[test]
    fn the_text_of_the_rows_is_what_a_knob_reads() {
        let d = detour();
        assert_eq!(d.text(), "1:0.95 2:1.05 9:1.1");
        let again: Vec<String> = d.text().split(' ').map(str::to_owned).collect();
        assert_eq!(Detour::by_sinks("k", &again).unwrap().unwrap(), d);
    }
}
