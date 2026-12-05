//! The period sweep of `bench synth-compare --sweep`: both flows at several target periods, the
//! two area against achieved period curves (Pareto points) and the two bar figures of issue 1205.
//!
//! The target periods are the design period times the factors of the command line (no default
//! list). The achieved period of a netlist is its critical path delay from the one timer (the
//! constraint text has a 10 us clock, so the delay is the logic delay from the launch edge, as in
//! the plain table; the setup time of the capturing flop is not in it). A netlist meets a target
//! when its achieved period is at most the target, so both sides are judged alike.

use std::fmt::Write as _;

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};

use super::Side;
use crate::pulp::front;
use crate::pulp::grade::{self, Margins};

/// One target period of the sweep with both sides.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Point {
    /// The factor of the design period.
    pub factor: f64,
    /// The target both flows got, ps.
    pub period_ps: u64,
    pub ours: Side,
    pub reference: Side,
    /// What the timing remap of our flow did at this target; absent when the flow printed no
    /// remap output (the step did not run or failed before it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remap: Option<RemapOutcome>,
}

/// The outcome of the stage `remap` of `synthesize` at one point of the sweep.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RemapOutcome {
    /// The reason the step stopped (`stop` of its output, for example `no_gate`).
    pub stop: String,
    pub kept_rounds: u64,
    pub undone_rounds: u64,
    /// The worst setup slack of the step's timer (ps) before and after.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_wns_ps: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_wns_ps: Option<f64>,
}

impl RemapOutcome {
    /// The outcome from the `remap` output of the flow (`remap.output.json`).
    pub(crate) fn from_output(v: &serde_json::Value) -> Option<RemapOutcome> {
        Some(RemapOutcome {
            stop: v.get("stop")?.as_str()?.to_owned(),
            kept_rounds: v.get("kept_rounds")?.as_u64()?,
            undone_rounds: v
                .get("undone_rounds")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0),
            start_wns_ps: v
                .pointer("/start/wns_ps")
                .and_then(serde_json::Value::as_f64),
            end_wns_ps: v.pointer("/end/wns_ps").and_then(serde_json::Value::as_f64),
        })
    }
}

/// A point of an area against achieved period curve.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CurvePoint {
    /// The target period of the run that gave the point, ps.
    pub target_ps: u64,
    pub achieved_ns: f64,
    pub area_um2: f64,
}

/// Figure (a): the area ratio at the design period.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct AreaBar {
    pub period_ns: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ours_meets: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference_meets: Option<bool>,
    /// Ours over reference, from the two areas of the design period run; absent when either
    /// side has no usable number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub area_ratio: Option<f64>,
    /// `both meet`, `ours misses`, `reference misses`, `both miss` or `no result`. The ratio is
    /// the bar only when both meet.
    pub verdict: String,
}

/// Figure (b): the shortest achieved period of each side over the sweep.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct BestBar {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ours_ns: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference_ns: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ratio: Option<f64>,
}

/// The sweep of one design.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Sweep {
    pub factors: Vec<f64>,
    pub points: Vec<Point>,
    pub pareto_ours: Vec<CurvePoint>,
    pub pareto_reference: Vec<CurvePoint>,
    pub area_at_design_period: AreaBar,
    pub best_period: BestBar,
    /// The grade of the two fronts: margins, hypervolumes and non-monotone points.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grade: Option<SweepGrade>,
}

/// The grade of the fronts of a sweep (periods in ns, areas in um2).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SweepGrade {
    /// The shared reference point of the hypervolumes: [`front::REFERENCE_FACTOR`] times the
    /// largest target or achieved period and times the largest area of both sides.
    pub reference_point: (f64, f64),
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ours_hypervolume: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference_hypervolume: Option<f64>,
    /// Our front against the reference front (G1); absent when either side has no point.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub margins: Option<Margins>,
    /// Pairs of targets (ps) in which a tighter target gave the larger achieved period.
    pub inversions_ours: Vec<(u64, u64)>,
    pub inversions_reference: Vec<(u64, u64)>,
    /// Pairs (met target, missed larger target), ps.
    pub non_monotone_ours: Vec<(u64, u64)>,
    pub non_monotone_reference: Vec<(u64, u64)>,
}

/// The factors of `--sweep` (comma separated): each finite and above 0, no repeat, and one of
/// them is 1 (the design period, which the plain row and the area bar use).
///
/// # Errors
/// A factor that is not a number above 0, a repeat, or no factor 1.
pub(crate) fn parse_factors(text: &str) -> Result<Vec<f64>> {
    let mut out: Vec<f64> = Vec::new();
    for t in text.split(',') {
        let f: f64 = t
            .trim()
            .parse()
            .map_err(|_| anyhow::anyhow!("--sweep: `{t}` is not a number"))?;
        if !f.is_finite() || f <= 0.0 {
            bail!("--sweep: factor {t} is not above 0");
        }
        if out.contains(&f) {
            bail!("--sweep: factor {t} is listed twice");
        }
        out.push(f);
    }
    if !out.contains(&1.0) {
        bail!("--sweep: the factors must include 1 (the design period)");
    }
    Ok(out)
}

/// The target periods in ps of the factors of a design period, in the order of the factors.
///
/// # Errors
/// A target that rounds to 0 or to the same ps as another.
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "periods are far below 2^52 ps and the factors are positive"
)]
pub(crate) fn targets(design_ps: u64, factors: &[f64]) -> Result<Vec<u64>> {
    let mut out: Vec<u64> = Vec::new();
    for f in factors {
        let ps = (design_ps as f64 * f).round() as u64;
        if ps == 0 || out.contains(&ps) {
            bail!("--sweep: factor {f} of {design_ps} ps gives {ps} ps, 0 or a repeat");
        }
        out.push(ps);
    }
    Ok(out)
}

/// The area and the achieved period (ns) of a side whose run has both numbers and no failed step.
fn usable(s: &Side) -> Option<(f64, f64)> {
    if !s.failed.is_empty() {
        return None;
    }
    Some((s.area_um2?, s.critical_path_ns?))
}

/// The points that no other point beats: no larger achieved period with no smaller area, and not
/// equal in both. Sorted by achieved period, then area. `(target_ps, achieved_ns, area_um2)` in.
pub(crate) fn pareto(points: &[(u64, f64, f64)]) -> Vec<CurvePoint> {
    let mut keep: Vec<CurvePoint> = Vec::new();
    for (i, &(t, a, area)) in points.iter().enumerate() {
        let dominated = points.iter().enumerate().any(|(j, &(_, a2, area2))| {
            let no_worse = a2 <= a && area2 <= area;
            let better = a2 < a || area2 < area;
            // Equal points: the first one stays.
            no_worse && (better || j < i)
        });
        if !dominated {
            keep.push(CurvePoint {
                target_ps: t,
                achieved_ns: a,
                area_um2: area,
            });
        }
    }
    keep.sort_by(|x, y| {
        x.achieved_ns
            .total_cmp(&y.achieved_ns)
            .then(x.area_um2.total_cmp(&y.area_um2))
    });
    keep
}

fn curve(points: &[Point], side: impl Fn(&Point) -> &Side) -> Vec<CurvePoint> {
    let all: Vec<(u64, f64, f64)> = points
        .iter()
        .filter_map(|p| usable(side(p)).map(|(area, a)| (p.period_ps, a, area)))
        .collect();
    pareto(&all)
}

/// The usable points of a side as (target ps, achieved ns, area um2).
fn usable_points(points: &[Point], side: impl Fn(&Point) -> &Side) -> Vec<(u64, f64, f64)> {
    points
        .iter()
        .filter_map(|p| usable(side(p)).map(|(area, a)| (p.period_ps, a, area)))
        .collect()
}

/// The pairs of targets in ps as whole numbers.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "targets in ps are whole numbers far below 2^52"
)]
fn ps_pairs(v: Vec<(f64, f64)>) -> Vec<(u64, u64)> {
    v.into_iter().map(|(a, b)| (a as u64, b as u64)).collect()
}

/// Pairs of targets in ps.
type Pairs = Vec<(u64, u64)>;

/// The inversions and the non-monotone pairs of one side.
fn monotony(pts: &[(u64, f64, f64)]) -> (Pairs, Pairs) {
    #[allow(clippy::cast_precision_loss, reason = "a period in ps")]
    let by_target: Vec<(f64, f64)> = pts.iter().map(|p| (p.0 as f64, p.1 * 1000.0)).collect();
    #[allow(clippy::cast_precision_loss, reason = "a period in ps")]
    let history: Vec<(u64, bool)> = pts
        .iter()
        .map(|p| (p.0, p.1 * 1000.0 <= p.0 as f64 + 1e-6))
        .collect();
    (
        ps_pairs(grade::inversions(&by_target)),
        front::non_monotone(&history),
    )
}

/// The grade of the two fronts of a sweep (G1, G2, G3).
fn grade_of(points: &[Point], design_ps: u64) -> SweepGrade {
    let (ours, reference) = (
        usable_points(points, |p| &p.ours),
        usable_points(points, |p| &p.reference),
    );
    #[allow(clippy::cast_precision_loss, reason = "a period in ps")]
    let largest_period = points
        .iter()
        .map(|p| p.period_ps as f64 / 1000.0)
        .chain(ours.iter().chain(&reference).map(|p| p.1))
        .fold(design_ps as f64 / 1000.0, f64::max);
    let largest_area = ours
        .iter()
        .chain(&reference)
        .map(|p| p.2)
        .fold(0.0, f64::max);
    let reference_point = (
        front::REFERENCE_FACTOR * largest_period,
        front::REFERENCE_FACTOR * largest_area,
    );
    let xy = |v: &[(u64, f64, f64)]| -> Vec<(f64, f64)> { v.iter().map(|p| (p.1, p.2)).collect() };
    let (ours_xy, ref_xy) = (xy(&ours), xy(&reference));
    let hv = |v: &[(f64, f64)]| {
        (!v.is_empty())
            .then(|| front::hypervolume(v, reference_point).ok())
            .flatten()
    };
    let (inversions_ours, non_monotone_ours) = monotony(&ours);
    let (inversions_reference, non_monotone_reference) = monotony(&reference);
    SweepGrade {
        reference_point,
        ours_hypervolume: hv(&ours_xy),
        reference_hypervolume: hv(&ref_xy),
        margins: (!ours_xy.is_empty() && !ref_xy.is_empty())
            .then(|| grade::margins(&ours_xy, &ref_xy)),
        inversions_ours,
        inversions_reference,
        non_monotone_ours,
        non_monotone_reference,
    }
}

/// The curves and the two bar figures of a design. `design_ps` is the design period; the point
/// of factor 1 is its run.
pub(crate) fn summarise(factors: Vec<f64>, points: Vec<Point>, design_ps: u64) -> Sweep {
    #[allow(
        clippy::cast_precision_loss,
        reason = "a period in ps is far below 2^52"
    )]
    let period_ns = design_ps as f64 / 1000.0;
    let at = points.iter().find(|p| p.period_ps == design_ps);
    let ours_at = at.and_then(|p| usable(&p.ours));
    let ref_at = at.and_then(|p| usable(&p.reference));
    let ours_meets = ours_at.map(|(_, a)| a <= period_ns);
    let reference_meets = ref_at.map(|(_, a)| a <= period_ns);
    let verdict = match (ours_meets, reference_meets) {
        (Some(true), Some(true)) => "both meet",
        (Some(false), Some(true)) => "ours misses",
        (Some(true), Some(false)) => "reference misses",
        (Some(false), Some(false)) => "both miss",
        _ => "no result",
    };
    let area_ratio = match (ours_at, ref_at) {
        (Some((o, _)), Some((r, _))) => super::ratio(Some(o), Some(r)),
        _ => None,
    };
    let best = |side: fn(&Point) -> &Side| {
        points
            .iter()
            .filter_map(|p| usable(side(p)).map(|(_, a)| a))
            .min_by(f64::total_cmp)
    };
    let (ours_ns, reference_ns) = (best(|p| &p.ours), best(|p| &p.reference));
    let pareto_ours = curve(&points, |p| &p.ours);
    let pareto_reference = curve(&points, |p| &p.reference);
    let grade = Some(grade_of(&points, design_ps));
    Sweep {
        grade,
        factors,
        pareto_ours,
        pareto_reference,
        area_at_design_period: AreaBar {
            period_ns,
            ours_meets,
            reference_meets,
            area_ratio,
            verdict: verdict.to_owned(),
        },
        best_period: BestBar {
            ours_ns,
            reference_ns,
            ratio: super::ratio(ours_ns, reference_ns),
        },
        points,
    }
}

/// The area by class of cell of both sides at one point (G5), by Liberty function: where an
/// area gap sits.
fn class_table(p: &Point) -> String {
    let names: std::collections::BTreeSet<&String> = p
        .ours
        .classes
        .keys()
        .chain(p.reference.classes.keys())
        .collect();
    if names.is_empty() {
        return String::new();
    }
    let mut t = format!(
        "  area by class at {} ps (cells, um2; ours | reference | ours over reference)\n",
        p.period_ps
    );
    for n in names {
        let o = p.ours.classes.get(n.as_str());
        let r = p.reference.classes.get(n.as_str());
        let part = |c: Option<&super::ClassArea>| {
            c.map_or("-".to_owned(), |c| format!("{} {:.0}", c.cells, c.area_um2))
        };
        let ratio = match (o, r) {
            (Some(o), Some(r)) if r.area_um2 > 0.0 => format!("{:.3}", o.area_um2 / r.area_um2),
            _ => "-".to_owned(),
        };
        let _ = writeln!(t, "    {n:<26} {} | {} | {ratio}", part(o), part(r));
    }
    t
}

/// The lines of the grade of a sweep: hypervolumes, non-monotone counts and the margins.
fn grade_lines(g: &SweepGrade) -> String {
    let mut t = String::new();
    let hv = |x: Option<f64>| x.map_or("-".to_owned(), |v| format!("{v:.3}"));
    let _ = writeln!(
        t,
        "  hypervolume (reference point {:.3} ns, {:.0} um2): ours {}, reference {}",
        g.reference_point.0,
        g.reference_point.1,
        hv(g.ours_hypervolume),
        hv(g.reference_hypervolume)
    );
    let _ = writeln!(
        t,
        "  non-monotone: ours {} inversions, {} met-then-missed; reference {} and {}",
        g.inversions_ours.len(),
        g.non_monotone_ours.len(),
        g.inversions_reference.len(),
        g.non_monotone_reference.len()
    );
    if let Some(m) = &g.margins {
        let _ = writeln!(
            t,
            "  margins against the reference front (ours over reference, below 1 wins): worst {}",
            m.grade()
        );
        for (name, list, unit) in [
            ("area at its period", &m.area, "ns"),
            ("period at its area", &m.period, "um2"),
        ] {
            let parts: Vec<String> = list
                .iter()
                .map(|x| {
                    format!(
                        "{:.3} {unit}: {}",
                        x.at,
                        x.ratio.map_or("n/a".to_owned(), |r| format!("{r:.3}"))
                    )
                })
                .collect();
            let _ = writeln!(t, "    {name}: {}", parts.join("; "));
        }
    }
    t
}

/// The sweep of a design as text: the points, the two Pareto curves and the two figures.
pub(crate) fn table(design: &str, s: &Sweep) -> String {
    let mut t = String::new();
    let num = |x: Option<f64>, w: usize, d: usize| {
        x.map_or_else(|| format!("{:>w$}", "-"), |v| format!("{v:>w$.d$}"))
    };
    let _ = writeln!(
        t,
        "{design}: period sweep\n  factor  target ns | area ours  path ours | area ref   path ref"
    );
    for p in &s.points {
        #[allow(
            clippy::cast_precision_loss,
            reason = "a period in ps is far below 2^52"
        )]
        let target = p.period_ps as f64 / 1000.0;
        let _ = writeln!(
            t,
            "  {:>6.2} {target:>9.3} | {} {} | {} {}",
            p.factor,
            num(p.ours.area_um2, 9, 0),
            num(p.ours.critical_path_ns, 10, 3),
            num(p.reference.area_um2, 9, 0),
            num(p.reference.critical_path_ns, 10, 3),
        );
    }
    for (who, c) in [("ours", &s.pareto_ours), ("reference", &s.pareto_reference)] {
        let pts: Vec<String> = c
            .iter()
            .map(|p| format!("({:.3} ns, {:.0} um2)", p.achieved_ns, p.area_um2))
            .collect();
        let _ = writeln!(t, "  pareto {who}: {}", pts.join(" "));
    }
    for p in &s.points {
        let over = usable(&p.ours).map(|(_, a)| {
            #[allow(clippy::cast_precision_loss, reason = "a period in ps")]
            let target = p.period_ps as f64 / 1000.0;
            target - a
        });
        let remap = p.remap.as_ref().map_or("-".to_owned(), |r| {
            format!(
                "{} (kept {}, undone {}, wns {} -> {} ps)",
                r.stop,
                r.kept_rounds,
                r.undone_rounds,
                r.start_wns_ps.map_or("-".to_owned(), |x| format!("{x:.0}")),
                r.end_wns_ps.map_or("-".to_owned(), |x| format!("{x:.0}")),
            )
        });
        let _ = writeln!(
            t,
            "  target {} ps: over-delivery {} ns, remap {remap}",
            p.period_ps,
            over.map_or("-".to_owned(), |o| format!("{o:+.3}"))
        );
    }
    if let Some(g) = &s.grade {
        t.push_str(&grade_lines(g));
    }
    if let Some(p) = s.points.iter().find(|p| (p.factor - 1.0).abs() < 1e-12) {
        t.push_str(&class_table(p));
    }
    let a = &s.area_at_design_period;
    let _ = writeln!(
        t,
        "  (a) area ratio at the design period {:.3} ns: {} ({})",
        a.period_ns,
        a.area_ratio.map_or("-".to_owned(), |r| format!("{r:.3}")),
        a.verdict
    );
    let b = &s.best_period;
    let _ = writeln!(
        t,
        "  (b) best achievable period: ours {} ns, reference {} ns, ratio {}",
        b.ours_ns.map_or("-".to_owned(), |x| format!("{x:.3}")),
        b.reference_ns.map_or("-".to_owned(), |x| format!("{x:.3}")),
        b.ratio.map_or("-".to_owned(), |r| format!("{r:.3}")),
    );
    t
}

#[cfg(test)]
mod tests {
    use super::*;

    fn side(area: f64, path: f64) -> Side {
        Side {
            area_um2: Some(area),
            critical_path_ns: Some(path),
            ..Side::default()
        }
    }

    fn point(f: f64, ps: u64, o: Side, r: Side) -> Point {
        Point {
            factor: f,
            period_ps: ps,
            ours: o,
            reference: r,
            remap: None,
        }
    }

    #[test]
    fn factors_are_checked() {
        assert_eq!(parse_factors("0.5, 1,1.5").unwrap(), vec![0.5, 1.0, 1.5]);
        let e = |t: &str| parse_factors(t).unwrap_err().to_string();
        assert!(e("0.5,2").contains("include 1"), "{}", e("0.5,2"));
        assert!(e("1,1").contains("twice"));
        assert!(e("1,0").contains("above 0"));
        assert!(e("1,-2").contains("above 0"));
        assert!(e("1,x").contains("not a number"));
        assert!(e("1,nan").contains("above 0"));
    }

    #[test]
    fn targets_round_and_refuse_repeats() {
        assert_eq!(
            targets(10_000, &[0.5, 1.0, 1.25]).unwrap(),
            vec![5000, 10_000, 12_500]
        );
        let e = targets(10, &[0.04, 0.05]).unwrap_err().to_string();
        assert!(e.contains("0 or a repeat"), "{e}");
    }

    #[test]
    fn pareto_drops_dominated_points_and_keeps_one_of_equals() {
        // (target, achieved, area)
        let p = pareto(&[
            (1, 5.0, 100.0),
            (2, 6.0, 90.0),
            (3, 6.0, 95.0), // dominated by (2)
            (4, 7.0, 90.0), // dominated by (2)
            (5, 8.0, 80.0),
            (6, 8.0, 80.0), // equal to (5)
            (7, 4.0, 200.0),
        ]);
        let ts: Vec<u64> = p.iter().map(|c| c.target_ps).collect();
        assert_eq!(ts, vec![7, 1, 2, 5]);
        assert!(p.windows(2).all(|w| w[0].achieved_ns <= w[1].achieved_ns));
    }

    #[test]
    fn the_bars_are_ratios_at_the_design_period_and_of_the_best_periods() {
        let s = summarise(
            vec![0.5, 1.0],
            vec![
                point(0.5, 5000, side(120.0, 6.0), side(100.0, 5.5)),
                point(1.0, 10_000, side(90.0, 9.0), side(100.0, 9.5)),
            ],
            10_000,
        );
        let a = &s.area_at_design_period;
        assert_eq!(a.verdict, "both meet");
        assert_eq!(a.area_ratio, Some(0.9));
        assert_eq!((a.ours_meets, a.reference_meets), (Some(true), Some(true)));
        // Best periods: ours 6.0, reference 5.5.
        assert_eq!(s.best_period.ours_ns, Some(6.0));
        assert_eq!(s.best_period.reference_ns, Some(5.5));
        let r = s.best_period.ratio.unwrap();
        assert!((r - 6.0 / 5.5).abs() < 1e-12, "{r}");
        // Ours: the faster point is larger, both stay. Reference: the slow point has the same
        // area as the fast one and is dominated.
        assert_eq!(s.pareto_ours.len(), 2);
        assert_eq!(s.pareto_reference.len(), 1);
        assert_eq!(s.pareto_reference[0].target_ps, 5000);
    }

    #[test]
    fn a_side_that_misses_the_design_period_is_named() {
        let s = summarise(
            vec![1.0],
            vec![point(1.0, 10_000, side(90.0, 10.5), side(100.0, 9.5))],
            10_000,
        );
        assert_eq!(s.area_at_design_period.verdict, "ours misses");
        assert_eq!(s.area_at_design_period.ours_meets, Some(false));
    }

    #[test]
    fn a_failed_point_has_no_number_and_no_curve_point() {
        let mut bad = side(50.0, 1.0);
        bad.failed.push("equiv: differs".into());
        let s = summarise(
            vec![0.5, 1.0],
            vec![
                point(0.5, 5000, bad, side(100.0, 5.5)),
                point(1.0, 10_000, side(90.0, 9.0), side(100.0, 9.5)),
            ],
            10_000,
        );
        // The failed run does not give the best period of ours.
        assert_eq!(s.best_period.ours_ns, Some(9.0));
        assert_eq!(s.pareto_ours.len(), 1);
        // Without the design point run, there is no verdict.
        let s = summarise(
            vec![1.0],
            vec![point(1.0, 10_000, Side::default(), side(1.0, 1.0))],
            10_000,
        );
        assert_eq!(s.area_at_design_period.verdict, "no result");
        assert_eq!(s.area_at_design_period.area_ratio, None);
    }

    #[test]
    fn the_table_shows_points_curves_and_both_figures() {
        let s = summarise(
            vec![1.0],
            vec![point(1.0, 10_000, side(90.0, 9.0), side(100.0, 9.5))],
            10_000,
        );
        let t = table("x.y", &s);
        assert!(t.contains("x.y: period sweep"), "{t}");
        assert!(t.contains("pareto ours: (9.000 ns, 90 um2)"), "{t}");
        assert!(
            t.contains("(a) area ratio at the design period 10.000 ns: 0.900 (both meet)"),
            "{t}"
        );
        assert!(
            t.contains(
                "(b) best achievable period: ours 9.000 ns, reference 9.500 ns, ratio 0.947"
            ),
            "{t}"
        );
    }

    #[test]
    fn the_sweep_grade_has_hypervolumes_margins_and_a_loss_for_an_unreached_point() {
        let s = summarise(
            vec![0.5, 1.0],
            vec![
                point(0.5, 5000, side(120.0, 6.0), side(100.0, 5.5)),
                point(1.0, 10_000, side(90.0, 9.0), side(100.0, 9.5)),
            ],
            10_000,
        );
        let g = s.grade.unwrap();
        // Reference point: 1.1 times 10 ns and 1.1 times 120 um2.
        assert!((g.reference_point.0 - 11.0).abs() < 1e-9);
        assert!((g.reference_point.1 - 132.0).abs() < 1e-9);
        // Ours: (6, 120) and (9, 90): 5 x 12 + 2 x 30. Reference: (5.5, 100) alone: 5.5 x 32.
        assert!((g.ours_hypervolume.unwrap() - 120.0).abs() < 1e-9);
        assert!((g.reference_hypervolume.unwrap() - 176.0).abs() < 1e-9);
        // The reference point at 5.5 ns is faster than all of ours: a loss, however good the
        // rest; the period at its area is 8.0 ns over 5.5.
        let m = g.margins.unwrap();
        assert_eq!(m.losses, 1);
        assert_eq!(m.area[0].ours, None);
        assert!((m.period[0].ratio.unwrap() - 8.0 / 5.5).abs() < 1e-9);
        assert!(m.grade().starts_with("n/a"), "{}", m.grade());
    }

    #[test]
    fn a_tighter_target_with_a_larger_period_is_an_inversion_and_a_missed_looser_target_is_not_met()
    {
        let s = summarise(
            vec![0.5, 0.6, 1.0],
            vec![
                point(0.5, 5000, side(100.0, 9.0), side(100.0, 5.5)),
                point(0.6, 6000, side(100.0, 6.5), side(100.0, 6.5)),
                point(1.0, 10_000, side(90.0, 10.5), side(90.0, 9.5)),
            ],
            10_000,
        );
        let g = s.grade.unwrap();
        // Ours: 9.0 ns at 5 ns, 6.5 ns at 6 ns: inverted; 6.5 is a miss and the 10.5 at 10 ns
        // is a miss too. Pairs of (met, missed larger): none met.
        assert_eq!(g.inversions_ours, vec![(5000, 6000)]);
        assert_eq!(g.inversions_reference, vec![]);
        assert_eq!(g.non_monotone_ours, vec![]);
        // The reference: met at 5000 (5.5 > 5.0 is a miss), 6000 (6.5 miss), 10000 (9.5 met).
        // No met target below a missed larger one.
        assert_eq!(g.non_monotone_reference, vec![]);
    }

    #[test]
    fn a_met_target_below_a_missed_one_is_non_monotone() {
        let s = summarise(
            vec![0.5, 1.0],
            vec![
                point(0.5, 5000, side(100.0, 4.9), side(100.0, 4.9)),
                point(1.0, 10_000, side(90.0, 10.5), side(90.0, 9.5)),
            ],
            10_000,
        );
        let g = s.grade.unwrap();
        assert_eq!(g.non_monotone_ours, vec![(5000, 10_000)]);
        assert_eq!(g.non_monotone_reference, vec![]);
    }

    #[test]
    fn the_remap_outcome_is_read_from_the_step_output() {
        let v = serde_json::json!({
            "enabled": true,
            "start": {"wns_ps": -6210.5, "area_um2": 1.0},
            "end": {"wns_ps": -6000.0},
            "kept_rounds": 2,
            "undone_rounds": 1,
            "stop": "no_gate"
        });
        let r = RemapOutcome::from_output(&v).unwrap();
        assert_eq!(r.stop, "no_gate");
        assert_eq!((r.kept_rounds, r.undone_rounds), (2, 1));
        assert_eq!(
            (r.start_wns_ps, r.end_wns_ps),
            (Some(-6210.5), Some(-6000.0))
        );
        // An output without a stop reason is no outcome.
        assert!(RemapOutcome::from_output(&serde_json::json!({"kept_rounds": 1})).is_none());
    }

    #[test]
    fn the_table_shows_remap_over_delivery_grade_and_class_areas() {
        let mut o = side(90.0, 9.0);
        o.classes.insert(
            "flop".into(),
            super::super::ClassArea {
                cells: 2,
                area_um2: 40.0,
            },
        );
        let mut r = side(100.0, 9.5);
        r.classes.insert(
            "flop".into(),
            super::super::ClassArea {
                cells: 2,
                area_um2: 50.0,
            },
        );
        let mut p = point(1.0, 10_000, o, r);
        p.remap = Some(RemapOutcome {
            stop: "no_gate".into(),
            kept_rounds: 0,
            undone_rounds: 0,
            start_wns_ps: Some(-5.0),
            end_wns_ps: Some(-5.0),
        });
        let t = table("x.y", &summarise(vec![1.0], vec![p], 10_000));
        assert!(
            t.contains("over-delivery +1.000 ns, remap no_gate (kept 0"),
            "{t}"
        );
        assert!(t.contains("flop"), "{t}");
        assert!(t.contains("2 40 | 2 50 | 0.800"), "{t}");
        assert!(t.contains("hypervolume (reference point"), "{t}");
        assert!(t.contains("margins against the reference front"), "{t}");
    }
}
