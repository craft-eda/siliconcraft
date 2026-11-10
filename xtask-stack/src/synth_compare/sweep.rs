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
    Sweep {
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

/// The sweep of a design as text: the points, the two Pareto curves and the two figures.
pub(crate) fn table(design: &str, s: &Sweep) -> String {
    let mut t = String::new();
    let num = |x: Option<f64>, w: usize, d: usize| {
        x.map_or_else(|| format!("{:>w$}", "-"), |v| format!("{v:>w$.d$}"))
    };
    let _ = writeln!(
        t,
        "{design}: period sweep\n  factor  target ns | area ours  path ours  md cpu s  md rss MiB | area ref   path ref"
    );
    for p in &s.points {
        #[allow(
            clippy::cast_precision_loss,
            reason = "a period in ps is far below 2^52"
        )]
        let target = p.period_ps as f64 / 1000.0;
        let _ = writeln!(
            t,
            "  {:>6.2} {target:>9.3} | {} {} {} {} | {} {}",
            p.factor,
            num(p.ours.area_um2, 9, 0),
            num(p.ours.critical_path_ns, 10, 3),
            num(p.ours.map_delay_cpu_s, 9, 1),
            num(super::rss(&p.ours), 11, 0),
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
}
