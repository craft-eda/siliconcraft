//! The stage delays of the worst path of every endpoint, `siliconcraft` against `OpenSTA`, bucketed by
//! the wire length of the stage's net: how the driver model (`timing.net_model`) errs as nets
//! get longer.
//!
//! A stage is a cell input pin `I`, the output pin `O` of the same instance and the next pin
//! `S` on the path, a sink of the net `O` drives. Its delay is the arrival at `S` minus the
//! arrival at `I`: the cell arc and the wire to the sink, each tool with its own input slew at
//! `I`. A stage is compared when both tools have it, with the same three pins, on the path of
//! the same endpoint. The length of a net is its wire capacitance in our SPEF divided by the
//! mean of the horizontal and the vertical unit capacitance; the two differ by 7 percent on
//! sky130, so a length is good to 3.5 percent, enough for a bucket.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use anyhow::{Context, Result};
use serde::Deserialize;

use super::correlate::{Point, plain};
use super::stats::median;

/// The upper ends of the length buckets in um; the last bucket has no end.
pub const BUCKETS_UM: [f64; 4] = [10.0, 30.0, 100.0, 300.0];

/// One stage: (endpoint, input pin, output pin, sink pin) and its net.
type Key = (String, String, String, String);

/// The stages of the worst path of each endpoint, with the net and the delay in ps.
pub type Stages = BTreeMap<Key, (String, f64)>;

/// The instance of a cell pin `inst/pin`; `None` for a port.
fn instance(pin: &str) -> Option<&str> {
    pin.rsplit_once('/').map(|(i, _)| i)
}

/// The stages of a list of path pins `(pin, net driven or reached, arrival in ps)`.
fn stages_of(endpoint: &str, pins: &[(String, String, f64)], out: &mut Stages) {
    for w in pins.windows(3) {
        let (i, o, s) = (&w[0], &w[1], &w[2]);
        let (Some(ii), Some(oi)) = (instance(&i.0), instance(&o.0)) else {
            continue;
        };
        if ii != oi || instance(&s.0) == Some(oi) {
            continue;
        }
        out.insert(
            (endpoint.to_owned(), i.0.clone(), o.0.clone(), s.0.clone()),
            (o.1.clone(), s.2 - i.2),
        );
    }
}

/// The stages of `siliconcraft`'s paths: pin points in order, the net of an output pin from the net
/// point after it.
pub fn sc_stages(paths: &BTreeMap<String, Vec<Point>>) -> Stages {
    let mut out = Stages::new();
    for (ep, points) in paths {
        let mut pins: Vec<(String, String, f64)> = Vec::new();
        for p in points {
            if p.kind == "net" {
                if let Some(last) = pins.last_mut() {
                    last.1.clone_from(&p.name);
                }
            } else {
                pins.push((p.name.clone(), String::new(), p.at));
            }
        }
        stages_of(ep, &pins, &mut out);
    }
    out
}

#[derive(Deserialize)]
struct StaFile {
    checks: Vec<StaCheck>,
}

#[derive(Deserialize)]
struct StaCheck {
    endpoint: String,
    #[serde(default)]
    source_clock_path: Vec<StaPoint>,
    source_path: Vec<StaPoint>,
}

#[derive(Deserialize)]
struct StaPoint {
    pin: String,
    #[serde(default)]
    net: Option<String>,
    arrival: f64,
}

/// The stages of `OpenSTA`'s `report_checks -format json` (arrivals in seconds). The last pin
/// of the clock path (the clock pin of the launching register) starts the data path.
///
/// # Errors
/// A file that is not that JSON.
pub fn sta_stages(json: &str) -> Result<Stages> {
    let f: StaFile = serde_json::from_str(json).context("OpenSTA path JSON")?;
    let mut out = Stages::new();
    for c in &f.checks {
        let pins: Vec<(String, String, f64)> = c
            .source_clock_path
            .last()
            .into_iter()
            .chain(&c.source_path)
            .map(|p| {
                (
                    plain(&p.pin),
                    p.net.as_deref().map(plain).unwrap_or_default(),
                    p.arrival * 1e12,
                )
            })
            .collect();
        stages_of(&plain(&c.endpoint), &pins, &mut out);
    }
    Ok(out)
}

/// One row of the bucket table: the stages in the bucket, the median `OpenSTA` delay, and per
/// mode the median error (`sc - OpenSTA`) and the median absolute error, in ps.
#[derive(Debug, PartialEq)]
pub struct Row {
    pub stages: usize,
    pub sta_median: f64,
    pub err: Vec<(f64, f64)>,
}

/// The bucket of a length in um.
pub fn bucket(um: f64) -> usize {
    BUCKETS_UM
        .iter()
        .position(|&e| um < e)
        .unwrap_or(BUCKETS_UM.len())
}

/// The bucket table: for each bucket, the stages that `OpenSTA` and every mode of `modes` have,
/// with the length of their net from `len_um`. A stage whose net has no length (no wire) is
/// left out.
pub fn table(sta: &Stages, modes: &[&Stages], len_um: &BTreeMap<String, f64>) -> Vec<Row> {
    let mut rows: Vec<(Vec<f64>, Vec<Vec<f64>>)> =
        vec![(Vec::new(), vec![Vec::new(); modes.len()]); BUCKETS_UM.len() + 1];
    for (k, (net, d)) in sta {
        let Some(&um) = len_um.get(net) else {
            continue;
        };
        let got: Option<Vec<f64>> = modes.iter().map(|m| m.get(k).map(|x| x.1)).collect();
        let Some(got) = got else {
            continue;
        };
        let r = &mut rows[bucket(um)];
        r.0.push(*d);
        for (i, g) in got.iter().enumerate() {
            r.1[i].push(g - d);
        }
    }
    rows.into_iter()
        .map(|(sta, errs)| Row {
            stages: sta.len(),
            sta_median: median(&sta).unwrap_or(f64::NAN),
            err: errs
                .iter()
                .map(|e| {
                    let abs: Vec<f64> = e.iter().map(|x| x.abs()).collect();
                    (
                        median(e).unwrap_or(f64::NAN),
                        median(&abs).unwrap_or(f64::NAN),
                    )
                })
                .collect(),
        })
        .collect()
}

/// The text of the table, one line per bucket.
pub fn render(rows: &[Row], modes: &[&str]) -> String {
    let mut s = String::new();
    let _ = write!(
        s,
        "    {:<12} {:>7} {:>10}",
        "length um", "stages", "OpenSTA"
    );
    for m in modes {
        let _ = write!(s, "  {:>22}", format!("{m}: median / |median|"));
    }
    s.push('\n');
    for (i, r) in rows.iter().enumerate() {
        let lo = if i == 0 { 0.0 } else { BUCKETS_UM[i - 1] };
        let range = BUCKETS_UM.get(i).map_or_else(
            || format!("{lo:.0} and up"),
            |hi| format!("{lo:.0} to {hi:.0}"),
        );
        let _ = write!(s, "    {range:<12} {:>7} {:>10.2}", r.stages, r.sta_median);
        for (e, a) in &r.err {
            let _ = write!(s, "  {:>22}", format!("{e:.2} / {a:.2}"));
        }
        s.push('\n');
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pt(kind: &str, name: &str, at: f64) -> Point {
        Point {
            kind: kind.to_owned(),
            name: name.to_owned(),
            cell: None,
            slew: None,
            incr: 0.0,
            at,
        }
    }

    #[test]
    fn stages_of_both_tools_meet() {
        // sc: r/CLK -> r/Q (net n1) -> u/A -> u/Y (net n2) -> e/D.
        let mut sc = BTreeMap::new();
        sc.insert(
            "e/D".to_owned(),
            vec![
                pt("pin", "r/CLK", 0.0),
                pt("pin", "r/Q", 100.0),
                pt("net", "n1", 100.0),
                pt("pin", "u/A", 110.0),
                pt("pin", "u/Y", 200.0),
                pt("net", "n2", 200.0),
                pt("pin", "e/D", 230.0),
            ],
        );
        let s = sc_stages(&sc);
        assert_eq!(s.len(), 2);
        let k = |i: &str, o: &str, t: &str| {
            ("e/D".to_owned(), i.to_owned(), o.to_owned(), t.to_owned())
        };
        assert_eq!(s[&k("r/CLK", "r/Q", "u/A")], ("n1".to_owned(), 110.0));
        assert_eq!(s[&k("u/A", "u/Y", "e/D")], ("n2".to_owned(), 120.0));

        let json = r#"{"checks": [{"endpoint": "e/D",
            "source_clock_path": [{"pin": "clk", "arrival": 0.0},
                                  {"pin": "r/CLK", "net": "clk", "arrival": 0.0}],
            "source_path": [{"pin": "r/Q", "net": "n1", "arrival": 1.0e-10},
                            {"pin": "u/A", "net": "n1", "arrival": 1.2e-10},
                            {"pin": "u/Y", "net": "n2", "arrival": 2.0e-10},
                            {"pin": "e/D", "net": "n2", "arrival": 2.5e-10}]}]}"#;
        let t = sta_stages(json).unwrap();
        assert_eq!(t.len(), 2);
        assert!((t[&k("r/CLK", "r/Q", "u/A")].1 - 120.0).abs() < 1e-9);
        assert_eq!(t[&k("u/A", "u/Y", "e/D")].0, "n2");

        // n1 is 5 um (bucket 0), n2 is 50 um (bucket 2).
        let len: BTreeMap<String, f64> = [("n1".to_owned(), 5.0), ("n2".to_owned(), 50.0)]
            .into_iter()
            .collect();
        let rows = table(&t, &[&s], &len);
        assert_eq!(rows.len(), 5);
        assert_eq!(rows[0].stages, 1);
        assert!((rows[0].err[0].0 + 10.0).abs() < 1e-9);
        assert!((rows[2].err[0].0 - (120.0 - 130.0)).abs() < 1e-9);
        assert!((rows[2].err[0].1 - 10.0).abs() < 1e-9);
        assert_eq!(rows[1].stages, 0);
        assert!(render(&rows, &["ceff"]).contains("300 and up"));
    }

    #[test]
    fn buckets_split_at_their_ends() {
        assert_eq!(bucket(0.0), 0);
        assert_eq!(bucket(9.99), 0);
        assert_eq!(bucket(10.0), 1);
        assert_eq!(bucket(299.0), 3);
        assert_eq!(bucket(300.0), 4);
    }
}
