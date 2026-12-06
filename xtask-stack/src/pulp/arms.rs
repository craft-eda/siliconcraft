//! `bench corpus pnr-arms`: the comparison of two arms of a measurement of the timing
//! optimisation.
//!
//! An arm is the run folder of one sweep of `bench corpus pnr --front-at ... --run-dir DIR`, in
//! practice a `--search-from` run of one binary or one `--set` list (see the page "Corpus
//! floorplan and placement, method"). The folders are read from their `rows.jsonl`. Rows are
//! paired by design and target; the figures are the judged ones (`outputs.front` of the row).
//!
//! The decision is one rule, so two builds are compared the same way every time:
//!
//! - The band of a design is what the null arm (the base build run again, or any change that must
//!   change nothing) moved: the absolute change of the worst slack with a floor of
//!   [`WNS_FLOOR_PS`], and the relative change of power and of area with a floor of
//!   [`REL_FLOOR`]. Without a null arm the bands are the floors.
//! - The deciding metric of a design is the worst slack when either arm misses the target, else
//!   power, and when power is within its band, area. The design is worse when the candidate is
//!   outside the band on its deciding metric in the wrong direction.
//! - The candidate wins when no design is worse, every design has a result and either the summed
//!   normalised gain of the worst slack exceeds the summed normalised band (the sums run over
//!   the designs where either arm misses the target), or, when no design misses in either arm,
//!   at least one design is better beyond its band on its deciding metric (power, then area).

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;

use anyhow::{Context, Result, bail};

use super::pnr::Row;
use super::results::Status;

/// The smallest band of the worst slack in ps.
pub(crate) const WNS_FLOOR_PS: f64 = 2.0;
/// The smallest band of power and of area, as a share of the base value (0.2 %).
pub(crate) const REL_FLOOR: f64 = 0.002;

/// The judged figures of one design at one target in one arm.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Point {
    pub period_ps: u64,
    /// The worst slack in ps, at most 0 (clipped).
    pub wns_ps: f64,
    pub tns_ps: f64,
    pub violators: u64,
    pub power_w: f64,
    pub area_um2: f64,
    /// The counts of slew, capacitance and fanout violations.
    pub drv: [u64; 3],
    pub cpu_s: f64,
    pub wall_s: f64,
}

/// The figures of one arm by design and target, or why a row has none.
pub(crate) type ArmRows = BTreeMap<(String, u64), Result<Point, String>>;

/// A figure the row of a judged run has to carry.
fn figure(f: &serde_json::Value, key: &str) -> Result<f64> {
    f.get(key)
        .and_then(serde_json::Value::as_f64)
        .with_context(|| format!("the judged point has no `{key}`"))
}

/// A count the row of a judged run has to carry.
fn count(f: &serde_json::Value, key: &str) -> Result<u64> {
    f.get(key)
        .and_then(serde_json::Value::as_u64)
        .with_context(|| format!("the judged point has no `{key}`"))
}

impl Point {
    /// The figures of a judged row.
    ///
    /// # Errors
    /// The row did not end `ok`, or its judged point lacks a figure.
    pub(crate) fn of(row: &Row) -> Result<Point> {
        if row.status != Status::Ok {
            bail!(
                "{} at `{}`: {}",
                row.status.as_str(),
                row.failed_step.as_deref().unwrap_or("-"),
                row.first_error.as_deref().unwrap_or("-")
            );
        }
        let f = row
            .outputs
            .get("front")
            .context("the row has no judged point")?;
        let run = row.runs.last().context("the row has no run")?;
        Ok(Point {
            period_ps: count(f, "period_ps")?,
            wns_ps: figure(f, "wns_ps")?,
            tns_ps: figure(f, "tns_ps")?,
            violators: count(f, "violators")?,
            power_w: figure(f, "power_w")?,
            area_um2: figure(f, "area_um2")?,
            drv: [
                count(f, "slew_violations")?,
                count(f, "cap_violations")?,
                count(f, "fanout_violations")?,
            ],
            cpu_s: run.cpu_s,
            wall_s: run.wall_s,
        })
    }

    /// Whether the run misses its target.
    fn misses(&self) -> bool {
        self.wns_ps < 0.0
    }

    /// The worst slack as a share of the period.
    #[allow(clippy::cast_precision_loss, reason = "a period in ps")]
    fn wns_norm(&self) -> f64 {
        self.wns_ps / self.period_ps as f64
    }
}

/// What the null arm moved on one design: the width of the noise.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Band {
    pub wns_ps: f64,
    pub power_rel: f64,
    pub area_rel: f64,
}

/// A relative change, the base value being the reference.
fn relative(base: f64, other: f64) -> f64 {
    if base == 0.0 {
        if other == 0.0 { 0.0 } else { f64::INFINITY }
    } else {
        ((other - base) / base).abs()
    }
}

/// The band of a design: what the null arm moved against the base, at least the floors.
pub(crate) fn band(base: &Point, null: Option<&Point>) -> Band {
    let (w, p, a) = null.map_or((0.0, 0.0, 0.0), |n| {
        (
            (n.wns_ps - base.wns_ps).abs(),
            relative(base.power_w, n.power_w),
            relative(base.area_um2, n.area_um2),
        )
    });
    Band {
        wns_ps: w.max(WNS_FLOOR_PS),
        power_rel: p.max(REL_FLOOR),
        area_rel: a.max(REL_FLOOR),
    }
}

/// The metric that decides a design.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Metric {
    Wns,
    Power,
    Area,
    /// No metric moved beyond its band.
    None,
}

impl Metric {
    fn name(self) -> &'static str {
        match self {
            Metric::Wns => "wns",
            Metric::Power => "power",
            Metric::Area => "area",
            Metric::None => "-",
        }
    }
}

/// How the candidate stands on the deciding metric of a design.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stand {
    Better,
    Worse,
    Tied,
}

/// The deciding metric of a design and how the candidate stands on it.
pub(crate) fn decide(base: &Point, cand: &Point, band: &Band) -> (Metric, Stand) {
    if base.misses() || cand.misses() {
        let d = cand.wns_ps - base.wns_ps;
        return if d < -band.wns_ps {
            (Metric::Wns, Stand::Worse)
        } else if d > band.wns_ps {
            (Metric::Wns, Stand::Better)
        } else {
            (Metric::Wns, Stand::Tied)
        };
    }
    for (metric, b, c, limit) in [
        (Metric::Power, base.power_w, cand.power_w, band.power_rel),
        (Metric::Area, base.area_um2, cand.area_um2, band.area_rel),
    ] {
        let rel = if b == 0.0 {
            if c == 0.0 { 0.0 } else { f64::INFINITY }
        } else {
            (c - b) / b
        };
        if rel > limit {
            return (metric, Stand::Worse);
        }
        if rel < -limit {
            return (metric, Stand::Better);
        }
    }
    (Metric::None, Stand::Tied)
}

/// One design at one target, compared.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Line {
    pub design: String,
    pub base: Point,
    pub cand: Point,
    pub band: Band,
    pub metric: Metric,
    pub stand: Stand,
}

/// The decision over all designs.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Verdict {
    /// The summed normalised gain of the worst slack, over the designs where either arm misses.
    pub gain: f64,
    /// The summed normalised band of those designs.
    pub band: f64,
    /// The designs the candidate is worse on, and the designs without a result in some arm.
    pub failures: Vec<String>,
    pub accept: bool,
}

/// The rule over the compared designs and the designs that could not be compared (`missing`, each
/// with its reason).
pub(crate) fn verdict(lines: &[Line], missing: &[String]) -> Verdict {
    let mut failures: Vec<String> = missing.to_vec();
    let (mut gain, mut band_sum) = (0.0, 0.0);
    for l in lines {
        if l.stand == Stand::Worse {
            failures.push(format!("{}: worse on {}", l.design, l.metric.name()));
        }
        if l.base.misses() || l.cand.misses() {
            gain += l.cand.wns_norm() - l.base.wns_norm();
            #[allow(clippy::cast_precision_loss, reason = "a period in ps")]
            {
                band_sum += l.band.wns_ps / l.base.period_ps as f64;
            }
        }
    }
    // When some design misses in either arm the worst slack decides; when none does, one design
    // better beyond its band on power (then area) is the win.
    let any_miss = lines.iter().any(|l| l.base.misses() || l.cand.misses());
    let won = if any_miss {
        gain > band_sum + 1e-12
    } else {
        lines.iter().any(|l| l.stand == Stand::Better)
    };
    Verdict {
        gain,
        band: band_sum,
        accept: failures.is_empty() && won,
        failures,
    }
}

/// The rows of a run folder (its `rows.jsonl`, or the file itself) by design and target. A key
/// that occurs twice keeps the last row.
///
/// # Errors
/// The file cannot be read or holds a line that is no row.
pub(crate) fn read_arm(dir: &Path) -> Result<ArmRows> {
    let file = if dir.is_dir() {
        dir.join("rows.jsonl")
    } else {
        dir.to_path_buf()
    };
    let text = std::fs::read_to_string(&file)
        .with_context(|| format!("cannot read {} (a folder of `--run-dir`)", file.display()))?;
    let mut out = BTreeMap::new();
    for (n, l) in text
        .lines()
        .enumerate()
        .filter(|(_, l)| !l.trim().is_empty())
    {
        let row: Row = serde_json::from_str(l)
            .with_context(|| format!("{}: line {} is no row", file.display(), n + 1))?;
        let design = row.design_id.trim_start_matches("pulp/").to_owned();
        let period = row
            .outputs
            .get("front")
            .and_then(|f| f.get("period_ps"))
            .and_then(serde_json::Value::as_u64)
            .or(row.clock_period_ps)
            .with_context(|| format!("{design}: the row has no target period"))?;
        out.insert(
            (design, period),
            Point::of(&row).map_err(|e| format!("{e:#}")),
        );
    }
    Ok(out)
}

/// The compared designs of the arms, and the reasons for the designs that cannot be compared.
pub(crate) fn compare(
    base: &ArmRows,
    cand: &ArmRows,
    null: Option<&ArmRows>,
) -> (Vec<Line>, Vec<String>) {
    let mut lines = Vec::new();
    let mut missing = Vec::new();
    for (key, b) in base {
        let name = format!("{} at {} ps", key.0, key.1);
        let c = cand.get(key);
        let (Ok(b), Some(Ok(c))) = (b, c) else {
            let why = match (b, c) {
                (Err(e), _) => format!("base: {e}"),
                (_, None) => "candidate: no row".to_owned(),
                (_, Some(Err(e))) => format!("candidate: {e}"),
                _ => String::new(),
            };
            missing.push(format!("{name}: {why}"));
            continue;
        };
        let n = match null.map(|m| m.get(key)) {
            Some(Some(Ok(n))) => Some(n),
            Some(Some(Err(e))) => {
                missing.push(format!("{name}: null: {e}"));
                continue;
            }
            Some(None) => {
                missing.push(format!("{name}: null: no row"));
                continue;
            }
            None => None,
        };
        let band = band(b, n);
        let (metric, stand) = decide(b, c, &band);
        lines.push(Line {
            design: name,
            base: b.clone(),
            cand: c.clone(),
            band,
            metric,
            stand,
        });
    }
    for key in cand.keys().filter(|k| !base.contains_key(*k)) {
        missing.push(format!("{} at {} ps: base: no row", key.0, key.1));
    }
    (lines, missing)
}

/// The table: one row per design and target, each figure as `base>candidate`.
pub(crate) fn table(lines: &[Line], v: &Verdict, with_null: bool) -> String {
    let mut s = String::new();
    let _ = writeln!(
        s,
        "{:<28} {:>13} {:>15} {:>9} {:>13} {:>15} {:>13} {:>9} {:>13} {:>5} {:>13} {:>13}",
        "design at target",
        "wns %T",
        "tns ps",
        "viol",
        "power mW",
        "area um2",
        "slew/cap/fan",
        "cpu s",
        "wall s",
        "by",
        "band ps",
        "stand"
    );
    for l in lines {
        let (b, c) = (&l.base, &l.cand);
        let pair = |x: String, y: String| format!("{x}>{y}");
        let _ = writeln!(
            s,
            "{:<28} {:>13} {:>15} {:>9} {:>13} {:>15} {:>13} {:>9} {:>13} {:>5} {:>13} {:>13}",
            l.design,
            pair(
                format!("{:.2}", b.wns_norm() * 100.0),
                format!("{:.2}", c.wns_norm() * 100.0)
            ),
            pair(format!("{:.0}", b.tns_ps), format!("{:.0}", c.tns_ps)),
            pair(b.violators.to_string(), c.violators.to_string()),
            pair(
                format!("{:.3}", b.power_w * 1e3),
                format!("{:.3}", c.power_w * 1e3)
            ),
            pair(format!("{:.0}", b.area_um2), format!("{:.0}", c.area_um2)),
            format!(
                "{}/{}/{}>{}/{}/{}",
                b.drv[0], b.drv[1], b.drv[2], c.drv[0], c.drv[1], c.drv[2]
            ),
            pair(format!("{:.0}", b.cpu_s), format!("{:.0}", c.cpu_s)),
            pair(format!("{:.0}", b.wall_s), format!("{:.0}", c.wall_s)),
            l.metric.name(),
            format!("{:.1}", l.band.wns_ps),
            match l.stand {
                Stand::Better => "better",
                Stand::Worse => "WORSE",
                Stand::Tied => "tied",
            }
        );
    }
    let _ = writeln!(
        s,
        "bands: {}",
        if with_null {
            "from the null arm, with floors of 2 ps and 0.2 %"
        } else {
            "no null arm: the floors of 2 ps and 0.2 %"
        }
    );
    let _ = writeln!(
        s,
        "summed normalised wns gain {:+.5}, summed band {:.5}",
        v.gain, v.band
    );
    for f in &v.failures {
        let _ = writeln!(s, "fails: {f}");
    }
    let _ = writeln!(s, "verdict: {}", if v.accept { "accept" } else { "reject" });
    s
}

/// Compares the arms and prints the table and the verdict.
///
/// # Errors
/// A folder cannot be read, or no design is compared.
pub(crate) fn run(base: &Path, cand: &Path, null: Option<&Path>) -> Result<bool> {
    let (b, c) = (read_arm(base)?, read_arm(cand)?);
    let n = null.map(read_arm).transpose()?;
    let (lines, missing) = compare(&b, &c, n.as_ref());
    if lines.is_empty() {
        bail!(
            "no design is in both arms with a result: {}",
            missing.join("; ")
        );
    }
    let v = verdict(&lines, &missing);
    print!("{}", table(&lines, &v, n.is_some()));
    Ok(v.accept)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pt(wns: f64, power: f64, area: f64) -> Point {
        Point {
            period_ps: 10_000,
            wns_ps: wns,
            tns_ps: wns * 3.0,
            violators: 3,
            power_w: power,
            area_um2: area,
            drv: [0, 0, 0],
            cpu_s: 1.0,
            wall_s: 1.0,
        }
    }

    fn line(base: Point, cand: Point, band: Band) -> Line {
        let (metric, stand) = decide(&base, &cand, &band);
        Line {
            design: "d at 10000 ps".to_owned(),
            base,
            cand,
            band,
            metric,
            stand,
        }
    }

    const FLOORS: Band = Band {
        wns_ps: WNS_FLOOR_PS,
        power_rel: REL_FLOOR,
        area_rel: REL_FLOOR,
    };

    #[test]
    fn the_band_is_what_the_null_arm_moved_with_floors() {
        let base = pt(-50.0, 1.0, 1000.0);
        let b = band(&base, None);
        assert_eq!(b, FLOORS);
        // The null arm moved the slack by 7 ps, power by 1 % and area by 0.1 %.
        let b = band(&base, Some(&pt(-57.0, 1.01, 1001.0)));
        assert!((b.wns_ps - 7.0).abs() < 1e-9);
        assert!((b.power_rel - 0.01).abs() < 1e-9);
        // Below its floor the area band is the floor.
        assert!((b.area_rel - REL_FLOOR).abs() < 1e-12);
        // A null arm that moved the slack by 1 ps gives the floor.
        assert!((band(&base, Some(&pt(-51.0, 1.0, 1000.0))).wns_ps - 2.0).abs() < 1e-9);
    }

    #[test]
    fn a_miss_in_either_arm_is_decided_by_the_slack() {
        let base = pt(0.0, 1.0, 1000.0);
        // The candidate misses by 5 ps (band 2 ps): worse on wns, however good power is.
        let l = line(base.clone(), pt(-5.0, 0.5, 500.0), FLOORS);
        assert_eq!((l.metric, l.stand), (Metric::Wns, Stand::Worse));
        // A miss of the base that the candidate removes is better.
        let l = line(pt(-5.0, 1.0, 1000.0), pt(0.0, 2.0, 2000.0), FLOORS);
        assert_eq!((l.metric, l.stand), (Metric::Wns, Stand::Better));
        // Within the band the slack ties, and power is not looked at.
        let l = line(pt(-5.0, 1.0, 1000.0), pt(-6.5, 2.0, 1000.0), FLOORS);
        assert_eq!((l.metric, l.stand), (Metric::Wns, Stand::Tied));
        // The band edge is inside the band.
        let l = line(pt(-5.0, 1.0, 1000.0), pt(-7.0, 1.0, 1000.0), FLOORS);
        assert_eq!(l.stand, Stand::Tied);
    }

    #[test]
    fn when_both_meet_power_decides_then_area() {
        let base = pt(0.0, 1.0, 1000.0);
        let l = line(base.clone(), pt(0.0, 1.01, 900.0), FLOORS);
        assert_eq!((l.metric, l.stand), (Metric::Power, Stand::Worse));
        let l = line(base.clone(), pt(0.0, 0.99, 1100.0), FLOORS);
        assert_eq!((l.metric, l.stand), (Metric::Power, Stand::Better));
        // Power within its band (0.1 %): the area decides.
        let l = line(base.clone(), pt(0.0, 1.001, 1010.0), FLOORS);
        assert_eq!((l.metric, l.stand), (Metric::Area, Stand::Worse));
        let l = line(base.clone(), pt(0.0, 1.0, 990.0), FLOORS);
        assert_eq!((l.metric, l.stand), (Metric::Area, Stand::Better));
        let l = line(base, pt(0.0, 1.001, 1001.0), FLOORS);
        assert_eq!((l.metric, l.stand), (Metric::None, Stand::Tied));
    }

    #[test]
    fn a_wider_band_hides_a_difference() {
        let wide = Band {
            wns_ps: 20.0,
            ..FLOORS
        };
        let l = line(pt(-5.0, 1.0, 1000.0), pt(-20.0, 1.0, 1000.0), wide);
        assert_eq!(l.stand, Stand::Tied);
        let l = line(pt(-5.0, 1.0, 1000.0), pt(-30.0, 1.0, 1000.0), wide);
        assert_eq!(l.stand, Stand::Worse);
    }

    #[test]
    fn the_verdict_needs_no_worse_design_and_a_gain_above_the_band() {
        // Gains of 30 ps and 40 ps on a 10000 ps period are 0.007 against a band of 0.0004.
        let good = [
            line(pt(-100.0, 1.0, 1000.0), pt(-70.0, 1.0, 1000.0), FLOORS),
            line(pt(-100.0, 1.0, 1000.0), pt(-60.0, 1.0, 1000.0), FLOORS),
        ];
        let v = verdict(&good, &[]);
        assert!(v.accept, "{v:?}");
        assert!((v.gain - 0.007).abs() < 1e-9);
        assert!((v.band - 0.0004).abs() < 1e-9);
        // One design worse on its deciding metric (power, both meet) rejects, whatever the gain.
        let mut bad = good.to_vec();
        bad.push(line(pt(0.0, 1.0, 1000.0), pt(0.0, 1.5, 1000.0), FLOORS));
        let v = verdict(&bad, &[]);
        assert!(!v.accept);
        assert_eq!(v.failures, ["d at 10000 ps: worse on power"]);
        // A gain below the band rejects: 1.5 ps gain against a 2 ps band at each of two designs.
        let small = [
            line(pt(-100.0, 1.0, 1000.0), pt(-98.5, 1.0, 1000.0), FLOORS),
            line(pt(-100.0, 1.0, 1000.0), pt(-98.5, 1.0, 1000.0), FLOORS),
        ];
        let v = verdict(&small, &[]);
        assert!(!v.accept, "a gain below the band does not win: {v:?}");
        // A design with no result rejects.
        let v = verdict(&good, &["x at 1 ps: candidate: no row".to_owned()]);
        assert!(!v.accept);
        assert_eq!(v.failures, ["x at 1 ps: candidate: no row"]);
    }

    #[test]
    fn when_every_design_meets_a_power_or_area_gain_beyond_the_band_wins() {
        let met = |p: f64, a: f64| line(pt(0.0, 1.0, 1000.0), pt(0.0, p, a), FLOORS);
        // Power 5 % lower on one design, the other tied: accepted.
        let v = verdict(&[met(0.95, 1000.0), met(1.0, 1000.0)], &[]);
        assert!(v.accept, "{v:?}");
        // Area alone, power within its band.
        assert!(verdict(&[met(1.0, 950.0)], &[]).accept);
        // Everything tied: no win.
        assert!(!verdict(&[met(1.0, 1000.0)], &[]).accept);
        // A gain on one design and a loss on another: rejected.
        assert!(!verdict(&[met(0.95, 1000.0), met(1.05, 1000.0)], &[]).accept);
        // A missing result rejects.
        assert!(
            !verdict(
                &[met(0.95, 1000.0)],
                &["x at 1 ps: candidate: no row".to_owned()]
            )
            .accept
        );
    }

    #[test]
    fn designs_that_both_arms_meet_add_neither_gain_nor_band() {
        let met = line(pt(0.0, 1.0, 1000.0), pt(0.0, 0.9, 1000.0), FLOORS);
        let missed = line(pt(-100.0, 1.0, 1000.0), pt(-90.0, 1.0, 1000.0), FLOORS);
        let v = verdict(&[met, missed], &[]);
        assert!((v.band - 0.0002).abs() < 1e-9, "{v:?}");
        assert!((v.gain - 0.001).abs() < 1e-9);
        assert!(v.accept);
    }

    #[test]
    fn compare_pairs_by_design_and_target_and_names_what_is_missing() {
        let key = |d: &str, t: u64| (d.to_owned(), t);
        let mut base = BTreeMap::new();
        base.insert(key("a", 100), Ok(pt(-10.0, 1.0, 1000.0)));
        base.insert(key("b", 100), Ok(pt(-10.0, 1.0, 1000.0)));
        base.insert(key("c", 100), Err("error at `x`: boom".to_owned()));
        let mut cand = BTreeMap::new();
        cand.insert(key("a", 100), Ok(pt(-5.0, 1.0, 1000.0)));
        cand.insert(key("c", 100), Ok(pt(-5.0, 1.0, 1000.0)));
        cand.insert(key("d", 100), Ok(pt(-5.0, 1.0, 1000.0)));
        let (lines, missing) = compare(&base, &cand, None);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].design, "a at 100 ps");
        assert_eq!(
            missing,
            [
                "b at 100 ps: candidate: no row",
                "c at 100 ps: base: error at `x`: boom",
                "d at 100 ps: base: no row"
            ]
        );
        // A null arm that moved the slack of `a` by 9 ps widens its band to 9 ps.
        let mut null = BTreeMap::new();
        null.insert(key("a", 100), Ok(pt(-19.0, 1.0, 1000.0)));
        let (lines, _) = compare(&base, &cand, Some(&null));
        assert!((lines[0].band.wns_ps - 9.0).abs() < 1e-9);
        assert_eq!(lines[0].stand, Stand::Tied);
    }

    #[test]
    fn the_table_has_a_row_per_design_and_the_verdict() {
        let l = line(pt(-100.0, 1.0, 1000.0), pt(-70.0, 1.0, 1000.0), FLOORS);
        let v = verdict(std::slice::from_ref(&l), &[]);
        let t = table(&[l], &v, false);
        assert!(t.contains("d at 10000 ps"), "{t}");
        assert!(t.contains("-1.00>-0.70"), "{t}");
        assert!(t.contains("verdict: accept"), "{t}");
        assert!(t.contains("no null arm"), "{t}");
    }
}
