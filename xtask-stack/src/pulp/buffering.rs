//! The buffering columns of a synthesis row: the design-rule violations before and after
//! the stage `buffer` in both wire views, the buffers and their area, and the size of the netlist
//! that the stage `uniquify` makes.
//!
//! The view without wires is the output of `timing.drc` (`timing.wire = none`) before and after
//! the buffers. The view with the trial wires is the pair of counts that the stage `buffer` reports on
//! its own trial placement (the view the repair works on; owner decision N7). Times and memory
//! of the stage `buffer` and `uniquify` are the rows of their steps.

use std::collections::BTreeMap;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

/// Violations per class.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Violations {
    pub transition: u64,
    pub capacitance: u64,
    pub fanout: u64,
}

/// The counts in the two wire views.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DrcViews {
    /// `timing.drc` with `timing.wire = none`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub no_wire: Option<Violations>,
    /// The trial placement of the stage `buffer`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trial: Option<Violations>,
}

/// The buffering columns of one row.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct BufferingRow {
    /// `full` or `off` (the size of the netlist only); `delay-map` in a stored row.
    pub mode: String,
    pub drc_before: DrcViews,
    pub drc_after: DrcViews,
    /// The buffers inserted, their area in um2 and as a percentage of the cell area of the
    /// written netlist.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub buffers: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub buffer_area_um2: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub buffer_area_percent: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nets_selected: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nets_buffered: Option<u64>,
    /// In older recorded sweeps only; a new row leaves it out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nets_given_up: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_levels: Option<u64>,
    /// The `OPT` diagnostics of the stage `buffer` by code, counted in its log.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub codes: BTreeMap<String, u64>,
    /// Bytes and modules of the written netlist (the cost of the copies of the stage `uniquify`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub netlist_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub netlist_modules: Option<u64>,
}

/// The outputs and the log that a row is made of; a part the flow did not run is `None`.
#[derive(Debug, Default)]
pub(crate) struct Parts {
    pub drc_before: Option<String>,
    pub buffer: Option<String>,
    pub buffer_log: Option<String>,
    pub drc_after: Option<String>,
}

fn json(text: &str, what: &str) -> Result<serde_json::Value> {
    // The text of a step output may be followed by more lines; the first value is the output.
    serde_json::Deserializer::from_str(text)
        .into_iter()
        .next()
        .with_context(|| format!("{what}: no JSON"))?
        .with_context(|| format!("{what}: not JSON"))
}

fn count(v: &serde_json::Value, path: &[&str]) -> Result<u64> {
    let mut at = v;
    for k in path {
        at = at
            .get(k)
            .with_context(|| format!("no field {}", path.join(".")))?;
    }
    at.as_u64()
        .with_context(|| format!("{} is no count", path.join(".")))
}

/// The violations of the output of `timing.drc`.
pub(crate) fn drc_counts(text: &str) -> Result<Violations> {
    let v = json(text, "timing.drc output")?;
    Ok(Violations {
        transition: count(&v, &["transition", "violations"])?,
        capacitance: count(&v, &["capacitance", "violations"])?,
        fanout: count(&v, &["fanout", "violations"])?,
    })
}

/// The trial counts of one side of the output of the stage `buffer` (`null`: no wire model).
fn trial(v: &serde_json::Value, side: &str) -> Result<Option<Violations>> {
    match v.get(side) {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(c) => Ok(Some(Violations {
            transition: count(c, &["transition"])?,
            capacitance: count(c, &["capacitance"])?,
            fanout: count(c, &["fanout"])?,
        })),
    }
}

/// The `OPT` diagnostic codes of a log and how often each occurs. A code is `OPT` and four
/// digits that no letter or digit touches.
pub(crate) fn opt_codes(log: &str) -> BTreeMap<String, u64> {
    let mut out = BTreeMap::new();
    let b = log.as_bytes();
    let mut i = 0;
    while i + 7 <= b.len() {
        if &b[i..i + 3] == b"OPT"
            && b[i + 3..i + 7].iter().all(u8::is_ascii_digit)
            && (i == 0 || !b[i - 1].is_ascii_alphanumeric())
            && b.get(i + 7).is_none_or(|c| !c.is_ascii_alphanumeric())
        {
            *out.entry(log[i..i + 7].to_owned()).or_insert(0) += 1;
            i += 7;
        } else {
            i += 1;
        }
    }
    out
}

/// Bytes and `module` definitions of a netlist text.
pub(crate) fn netlist_shape(text: &str) -> (u64, u64) {
    let modules = text
        .lines()
        .filter(|l| {
            l.strip_prefix("module")
                .is_some_and(|r| r.starts_with(|c: char| c.is_whitespace()))
        })
        .count();
    (text.len() as u64, modules as u64)
}

/// The row of a flow in `mode`; `area_um2` is the cell area of the written netlist and `shape`
/// its bytes and modules.
///
/// # Errors
/// An output that does not parse.
pub(crate) fn assemble(
    mode: &str,
    parts: &Parts,
    area_um2: Option<f64>,
    shape: Option<(u64, u64)>,
) -> Result<BufferingRow> {
    let mut row = BufferingRow {
        mode: mode.to_owned(),
        drc_before: DrcViews::default(),
        drc_after: DrcViews::default(),
        buffers: None,
        buffer_area_um2: None,
        buffer_area_percent: None,
        nets_selected: None,
        nets_buffered: None,
        nets_given_up: None,
        max_levels: None,
        codes: BTreeMap::new(),
        netlist_bytes: shape.map(|s| s.0),
        netlist_modules: shape.map(|s| s.1),
    };
    if let Some(t) = &parts.drc_before {
        row.drc_before.no_wire = Some(drc_counts(t)?);
    }
    if let Some(t) = &parts.drc_after {
        row.drc_after.no_wire = Some(drc_counts(t)?);
    }
    if let Some(t) = &parts.buffer {
        let v = json(t, "opt.buffer output")?;
        row.drc_before.trial = trial(&v, "drc_before")?;
        row.drc_after.trial = trial(&v, "drc_after")?;
        if row.drc_before.trial.is_some() != row.drc_after.trial.is_some() {
            anyhow::bail!("opt.buffer output: the trial count is there for one side only");
        }
        row.buffers = Some(count(&v, &["buffers"])?);
        row.nets_selected = Some(count(&v, &["nets_selected"])?);
        row.nets_buffered = Some(count(&v, &["nets_buffered"])?);
        row.max_levels = Some(count(&v, &["max_levels"])?);
        let area = v
            .get("buffer_area_um2")
            .and_then(serde_json::Value::as_f64)
            .context("opt.buffer output: no buffer_area_um2")?;
        row.buffer_area_um2 = Some((area * 100.0).round() / 100.0);
        row.buffer_area_percent = area_um2
            .filter(|a| *a > 0.0)
            .map(|a| (area / a * 1e4).round() / 1e2);
    }
    if let Some(l) = &parts.buffer_log {
        row.codes = opt_codes(l);
    }
    Ok(row)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DRC: &str = r#"{"nets":"all","transition":{"checked":10,"violations":3},"capacitance":{"checked":9,"violations":2},"fanout":{"checked":0,"violations":0},"violations":[]}"#;
    const BUFFER: &str = r#"{"nets_selected":5,"nets_buffered":4,"buffers":40,"by_cell":{},"buffer_area_um2":123.456,"max_levels":3,"vg_work":0,"vg_candidates":0,"max_root_load_ff":1.0,"skipped":{},"drc_before":{"transition":7,"capacitance":6,"fanout":0},"drc_after":{"transition":1,"capacitance":0,"fanout":0}}"#;

    #[test]
    fn the_counts_of_timing_drc_are_the_violations() {
        let v = drc_counts(DRC).unwrap();
        assert_eq!((v.transition, v.capacitance, v.fanout), (3, 2, 0));
        let e = drc_counts(r#"{"transition":{"violations":1}}"#).unwrap_err();
        assert!(format!("{e:#}").contains("capacitance.violations"), "{e:#}");
    }

    #[test]
    fn a_row_has_both_wire_views_and_the_buffers() {
        let parts = Parts {
            drc_before: Some(DRC.into()),
            buffer: Some(BUFFER.into()),
            buffer_log: Some("warning OPT0024: x\nnote OPT0032: y\nnote OPT0032: z\n".into()),
            drc_after: Some(DRC.replace("\"violations\":3", "\"violations\":0")),
        };
        let r = assemble("full", &parts, Some(10_000.0), Some((100, 4))).unwrap();
        assert_eq!(r.drc_before.no_wire.unwrap().transition, 3);
        assert_eq!(r.drc_after.no_wire.unwrap().transition, 0);
        assert_eq!(r.drc_before.trial.unwrap().transition, 7);
        assert_eq!(r.drc_after.trial.unwrap().transition, 1);
        assert_eq!(r.drc_after.trial.unwrap().capacitance, 0);
        assert_eq!(
            (r.buffers, r.nets_buffered, r.max_levels),
            (Some(40), Some(4), Some(3))
        );
        assert_eq!(r.buffer_area_um2, Some(123.46));
        assert_eq!(r.buffer_area_percent, Some(1.23));
        assert_eq!(r.codes["OPT0032"], 2);
        assert_eq!(r.codes["OPT0024"], 1);
        assert_eq!((r.netlist_bytes, r.netlist_modules), (Some(100), Some(4)));
        // It survives the file.
        let back: BufferingRow = serde_json::from_str(&serde_json::to_string(&r).unwrap()).unwrap();
        assert_eq!(back, r);
    }

    #[test]
    fn a_trial_count_for_one_side_only_is_an_error() {
        let b = BUFFER.replace(
            r#""drc_before":{"transition":7,"capacitance":6,"fanout":0}"#,
            r#""drc_before":null"#,
        );
        let parts = Parts {
            buffer: Some(b),
            ..Parts::default()
        };
        let e = assemble("full", &parts, None, None).unwrap_err();
        assert!(format!("{e:#}").contains("one side only"), "{e:#}");
    }

    #[test]
    fn no_trial_count_at_all_is_absent_and_a_mode_without_buffers_has_no_buffer_columns() {
        let b = BUFFER
            .replace(
                r#""drc_before":{"transition":7,"capacitance":6,"fanout":0}"#,
                r#""drc_before":null"#,
            )
            .replace(
                r#""drc_after":{"transition":1,"capacitance":0,"fanout":0}"#,
                r#""drc_after":null"#,
            );
        let parts = Parts {
            buffer: Some(b),
            ..Parts::default()
        };
        let r = assemble("full", &parts, None, None).unwrap();
        assert!(r.drc_before.trial.is_none() && r.drc_after.trial.is_none());
        assert!(r.buffer_area_percent.is_none());
        let u = assemble("uniquify", &Parts::default(), None, Some((5, 1))).unwrap();
        assert!(u.buffers.is_none() && u.codes.is_empty());
        let text = serde_json::to_string(&u).unwrap();
        assert!(
            !text.contains("buffers") && !text.contains("trial"),
            "{text}"
        );
    }

    #[test]
    fn equal_sides_are_read_as_equal() {
        // The output of the stage `buffer` on ibex.minimal: its tree went on a net with no violation,
        // so the trial counts do not move (the buffered net had none of the counted violations).
        let side = r#"{"transition":1327,"capacitance":420,"fanout":0}"#;
        let b = BUFFER
            .replace(r#"{"transition":7,"capacitance":6,"fanout":0}"#, side)
            .replace(r#"{"transition":1,"capacitance":0,"fanout":0}"#, side);
        let parts = Parts {
            buffer: Some(b),
            ..Parts::default()
        };
        let r = assemble("full", &parts, None, None).unwrap();
        assert_eq!(r.drc_before.trial, r.drc_after.trial);
        assert_eq!(r.drc_after.trial.unwrap().transition, 1327);
        assert_eq!(r.drc_after.trial.unwrap().capacitance, 420);
    }

    #[test]
    fn text_after_the_output_is_ignored() {
        let v = drc_counts(&format!("{DRC}\nnote: done\n")).unwrap();
        assert_eq!(v.transition, 3);
    }

    #[test]
    fn a_broken_output_is_an_error() {
        let parts = Parts {
            buffer: Some(r#"{"buffers":1}"#.into()),
            ..Parts::default()
        };
        assert!(assemble("full", &parts, None, None).is_err());
        let parts = Parts {
            drc_after: Some("nope".into()),
            ..Parts::default()
        };
        assert!(assemble("full", &parts, None, None).is_err());
    }

    #[test]
    fn codes_are_counted_by_their_exact_form() {
        let c = opt_codes("OPT0006 a, OPT0006; XOPT0007 OPT00061 OPT0007\nOPT0024");
        assert_eq!(c.len(), 3, "{c:?}");
        assert_eq!((c["OPT0006"], c["OPT0007"], c["OPT0024"]), (2, 1, 1));
    }

    #[test]
    fn the_shape_counts_module_definitions_only() {
        let t = "module a (x);\nendmodule\nmodule  b_1 (y);\n  modulex z;\nendmodule\n";
        assert_eq!(netlist_shape(t), (t.len() as u64, 2));
    }
}
