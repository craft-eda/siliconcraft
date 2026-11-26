//! The grade of our own front: a score per commit that survives the run-to-run chaos of single
//! points, and the comparison of two scores.
//!
//! A grade is built from the judged runs of `bench corpus pnr --front-at` (one point per target
//! period, our flow only). Its numbers:
//!
//! - the hypervolume of the points against a reference point that is fixed per design in
//!   `bench/corpus/pulp-grade.toml`, so the scores of different commits are comparable;
//! - the smallest target the flow met, the smallest achieved period, and the number of target
//!   pairs in which the flow is not monotone;
//! - the stored form, `bench/results/corpus/pulp/grade-<kit>/<stamp>-<design>.json`.
//!
//! The comparison of two grades of one design (control against change) lists the points of the
//! front the change gained and the points of the control front it lost (information), and gives
//! the verdict from the hypervolume: per design `grows`, `same` or `shrinks`, and over the designs
//! of one invocation the change lands when none shrinks and at least one grows.
//!
//! The margin functions (`margins`, G1) and the inversion count (G3) are shared with
//! `bench synth-compare --sweep`: both benches grade a front the same way.

use std::fmt::Write as _;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use super::front::{self, FrontPoint};

/// The stored grades live in a folder of this prefix (plus the kit) below
/// `bench/results/corpus/pulp`.
pub(crate) const STORE_PREFIX: &str = "grade-";

/// The fixed reference points, relative to the workspace root.
pub(crate) const REFERENCES: &str = "bench/corpus/pulp-grade.toml";

// ---------------------------------------------------------------------------------------
// The fixed reference point

/// The reference point of the hypervolume of one design.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Reference {
    pub variant: String,
    /// The target list this reference belongs to, ascending: a list has its own fixed point.
    pub targets: Vec<u64>,
    pub period_ps: u64,
    pub area_um2: f64,
    /// When and from what it was made.
    pub source: String,
}

/// The table of reference points.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct References {
    #[serde(default)]
    pub reference: Vec<Reference>,
}

impl References {
    /// Parses the table: a period and an area above 0, a source that is not empty, a variant
    /// listed once.
    ///
    /// # Errors
    /// A table that does not parse or breaks one of those rules.
    pub(crate) fn parse(text: &str) -> Result<References> {
        let t: References =
            toml::from_str(text).with_context(|| format!("parsing {REFERENCES}"))?;
        let mut seen = std::collections::BTreeSet::new();
        for r in &t.reference {
            if r.targets.is_empty() || r.targets.windows(2).any(|w| w[0] >= w[1]) {
                bail!(
                    "{REFERENCES}: the targets of {} must be a list in ascending order without repeats",
                    r.variant
                );
            }
            if !seen.insert((r.variant.as_str(), r.targets.as_slice())) {
                bail!(
                    "{REFERENCES}: variant {} is listed twice for the targets {:?}",
                    r.variant,
                    r.targets
                );
            }
            if r.period_ps == 0 || !(r.area_um2.is_finite() && r.area_um2 > 0.0) {
                bail!(
                    "{REFERENCES}: the reference of {} needs a period and an area above 0",
                    r.variant
                );
            }
            if r.source.trim().is_empty() || r.source.contains(['"', '\n', '\\']) {
                bail!(
                    "{REFERENCES}: the source of {} is empty or has a quote, backslash or line break",
                    r.variant
                );
            }
        }
        Ok(t)
    }

    /// The reference of `variant` for the target list `targets` (ascending).
    pub(crate) fn get(&self, variant: &str, targets: &[u64]) -> Option<&Reference> {
        self.reference
            .iter()
            .find(|r| r.variant == variant && r.targets == targets)
    }
}

/// The reference point of a design that has none yet: [`front::REFERENCE_FACTOR`] times the
/// largest target or achieved period and times the largest area of `points`, each rounded up to
/// a whole number. It is written once and then never changes.
pub(crate) fn new_reference(points: &[FrontPoint]) -> Option<(u64, f64)> {
    if points.is_empty() {
        return None;
    }
    #[allow(clippy::cast_precision_loss, reason = "a period in ps")]
    let period = points
        .iter()
        .map(|p| (p.period_ps as f64).max(p.achieved_ps.unwrap_or(0.0)))
        .fold(0.0, f64::max);
    let area = points.iter().map(|p| p.area_um2).fold(0.0, f64::max);
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a period in ps is far below 2^52"
    )]
    Some((
        (front::REFERENCE_FACTOR * period).ceil() as u64,
        (front::REFERENCE_FACTOR * area).ceil(),
    ))
}

/// The text of the table with `r` added at the end. The grader refuses a list without an entry
/// and prints the text to add; the tests build tables with this.
///
/// # Errors
/// The variant has an entry already, or the result does not parse.
#[cfg(test)]
pub(crate) fn add_reference(text: &str, r: &Reference) -> Result<String> {
    let mut out = text.trim_end().to_owned();
    let _ = write!(
        out,
        "\n\n[[reference]]\nvariant = \"{}\"\ntargets = {:?}\nperiod_ps = {}\narea_um2 = {}\nsource = \"{}\"\n",
        r.variant, r.targets, r.period_ps, r.area_um2, r.source
    );
    let parsed = References::parse(&out)?;
    if parsed
        .reference
        .iter()
        .filter(|x| x.variant == r.variant && x.targets == r.targets)
        .count()
        != 1
    {
        bail!(
            "{REFERENCES}: {} has an entry for these targets already",
            r.variant
        );
    }
    Ok(out)
}

// ---------------------------------------------------------------------------------------
// The grade

/// The grade of the front of our flow on one design.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct FrontGrade {
    pub design: String,
    pub kit: String,
    pub commit: String,
    /// The fixed reference point (period ps, area um2) of the hypervolume.
    pub reference: (f64, f64),
    /// The points, by target period.
    pub points: Vec<FrontPoint>,
    pub hypervolume: f64,
    /// The smallest target the flow met.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub best_met_ps: Option<u64>,
    /// The smallest achieved period.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub best_achieved_ps: Option<f64>,
    /// The pairs (met target, missed larger target) of the points.
    pub non_monotone: usize,
    /// The pairs of targets in which the tighter target gave the larger achieved period.
    pub inversions: usize,
}

/// Whether a point met its target.
fn met(p: &FrontPoint) -> Option<bool> {
    #[allow(clippy::cast_precision_loss, reason = "a period in ps")]
    p.achieved_ps.map(|x| x <= p.period_ps as f64 + 1e-6)
}

impl FrontGrade {
    /// Builds the grade of `points` against the fixed `reference`.
    ///
    /// # Errors
    /// No point, a target twice, or a point without an achieved period (named by its target).
    pub(crate) fn new(
        design: &str,
        kit: &str,
        commit: &str,
        reference: (f64, f64),
        mut points: Vec<FrontPoint>,
    ) -> Result<FrontGrade> {
        if points.is_empty() {
            bail!("{design}: a grade needs at least one point");
        }
        points.sort_by_key(|p| p.period_ps);
        if let Some(w) = points.windows(2).find(|w| w[0].period_ps == w[1].period_ps) {
            bail!("{design}: target {} ps twice", w[0].period_ps);
        }
        let hypervolume = front::front_hypervolume(&points, reference)
            .with_context(|| format!("{design}: the front"))?;
        let history: Vec<(u64, bool)> = points
            .iter()
            .map(|p| (p.period_ps, met(p).unwrap_or(false)))
            .collect();
        let best_met_ps = front::min_met(&history);
        let best_achieved_ps = points.iter().filter_map(|p| p.achieved_ps).reduce(f64::min);
        #[allow(clippy::cast_precision_loss, reason = "a period in ps")]
        let targets: Vec<(f64, f64)> = points
            .iter()
            .filter_map(|p| Some((p.period_ps as f64, p.achieved_ps?)))
            .collect();
        Ok(FrontGrade {
            design: design.to_owned(),
            kit: kit.to_owned(),
            commit: commit.to_owned(),
            reference,
            non_monotone: front::non_monotone(&history).len(),
            inversions: inversions(&targets).len(),
            hypervolume,
            best_met_ps,
            best_achieved_ps,
            points,
        })
    }

    /// The points as (achieved period, area).
    fn xy(&self) -> Vec<(f64, f64)> {
        self.points
            .iter()
            .filter_map(|p| Some((p.achieved_ps?, p.area_um2)))
            .collect()
    }

    /// The score row: one line.
    pub(crate) fn score_line(&self) -> String {
        let n = |x: Option<f64>| x.map_or("-".to_owned(), |v| format!("{v:.1}"));
        format!(
            "{}: hypervolume {:.1} (reference {:.0} ps, {:.0} um2), best met {} ps, best achieved {} ps, non-monotone {}, inversions {}, {} points, commit {}",
            self.design,
            self.hypervolume,
            self.reference.0,
            self.reference.1,
            self.best_met_ps.map_or("-".to_owned(), |m| m.to_string()),
            n(self.best_achieved_ps),
            self.non_monotone,
            self.inversions,
            self.points.len(),
            self.commit
        )
    }

    /// The file name below the store: `<stamp>-<design>.json`.
    pub(crate) fn file_name(&self, stamp: &str) -> String {
        format!("{stamp}-{}.json", self.design)
    }
}

/// The pairs of targets `(tight, loose)` in which the tighter target gave the larger achieved
/// period: the flow should give a design at least as fast for a tighter target. `(target,
/// achieved)` in, any order.
pub(crate) fn inversions(points: &[(f64, f64)]) -> Vec<(f64, f64)> {
    let mut out = Vec::new();
    for a in points {
        for b in points {
            if a.0 < b.0 && a.1 > b.1 {
                out.push((a.0, b.0));
            }
        }
    }
    out.sort_by(|x, y| x.partial_cmp(y).unwrap_or(std::cmp::Ordering::Equal));
    out
}

/// Checks a stored grade file (`corpus/pulp/grade-<kit>/<stamp>-<design>.json`, the part of the
/// path inside `corpus/pulp`): it parses, its name is its stamp and design, its kit is the
/// folder's, and its numbers are those of its points and reference.
///
/// # Errors
/// The file does not read, does not match its name, or its numbers are not those of its points.
pub(crate) fn validate(inside: &std::path::Path, text: &str) -> Result<()> {
    let parts: Vec<&str> = inside.iter().filter_map(|p| p.to_str()).collect();
    let [folder, name] = parts.as_slice() else {
        bail!("a stored grade lives in {STORE_PREFIX}<kit>/<stamp>-<design>.json");
    };
    let kit = folder
        .strip_prefix(STORE_PREFIX)
        .context("not a grade folder")?;
    let g: FrontGrade = serde_json::from_str(text).context("not a stored grade")?;
    if g.kit != kit {
        bail!("the kit {} is not the folder's {kit}", g.kit);
    }
    if name.get(17..) != Some(&format!("{}.json", g.design)[..]) {
        bail!("the file name is not <stamp>-{}.json", g.design);
    }
    let again = FrontGrade::new(&g.design, &g.kit, &g.commit, g.reference, g.points.clone())?;
    if again != g {
        bail!("the numbers of the grade are not those of its points and reference");
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------
// The comparison

/// A point of a front, (achieved period, area), with the target it came from.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Spot {
    pub target_ps: u64,
    pub achieved_ps: f64,
    pub area_um2: f64,
}

/// What a change does to the front of a design.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Comparison {
    pub design: String,
    pub control_commit: String,
    pub change_commit: String,
    pub control_hypervolume: f64,
    pub change_hypervolume: f64,
    /// Points of the change front that no point of the control front reaches: the front moved
    /// outward there.
    pub outward: Vec<Spot>,
    /// Points of the control front that no point of the change front reaches: the front moved
    /// inward there.
    pub inward: Vec<Spot>,
    /// Per target of the change, the control point of the same target: `(target, achieved
    /// change - control, area change - control)`.
    pub same_target: Vec<(u64, f64, f64)>,
}

/// The relative change of the hypervolume that still counts as unchanged.
pub(crate) const SAME_WITHIN: f64 = 0.003;

/// What the hypervolume of one design did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Change {
    /// It grew by more than [`SAME_WITHIN`].
    Grows,
    /// It moved by no more than [`SAME_WITHIN`].
    Same,
    /// It shrank by more than [`SAME_WITHIN`].
    Shrinks,
}

/// Whether a change lands: no design shrinks and at least one grows.
pub(crate) fn lands(changes: &[Change]) -> bool {
    !changes.contains(&Change::Shrinks) && changes.contains(&Change::Grows)
}

impl Comparison {
    /// The relative change of the hypervolume: change over control minus one. A control of 0 gives
    /// infinity for a larger change and 0 for none.
    pub(crate) fn relative(&self) -> f64 {
        let delta = self.change_hypervolume - self.control_hypervolume;
        if self.control_hypervolume > 0.0 {
            delta / self.control_hypervolume
        } else if delta > 0.0 {
            f64::INFINITY
        } else {
            0.0
        }
    }

    /// What the hypervolume did, within [`SAME_WITHIN`] counting as the same.
    pub(crate) fn change(&self) -> Change {
        let r = self.relative();
        if r > SAME_WITHIN {
            Change::Grows
        } else if r < -SAME_WITHIN {
            Change::Shrinks
        } else {
            Change::Same
        }
    }

    /// The text of the comparison.
    pub(crate) fn report(&self) -> String {
        let mut s = format!(
            "{}: control {} against change {}\n",
            self.design, self.control_commit, self.change_commit
        );
        let delta = self.change_hypervolume - self.control_hypervolume;
        let _ = writeln!(
            s,
            "  hypervolume {:.1} -> {:.1} ({delta:+.1}, {:+.2} %): {}",
            self.control_hypervolume,
            self.change_hypervolume,
            100.0 * self.relative(),
            match self.change() {
                Change::Grows => "grows",
                Change::Same => "same",
                Change::Shrinks => "shrinks",
            }
        );
        for (t, da, dv) in &self.same_target {
            let _ = writeln!(
                s,
                "  target {t} ps: achieved {da:+.1} ps, area {dv:+.1} um2"
            );
        }
        for (name, list) in [("outward", &self.outward), ("inward", &self.inward)] {
            for p in list {
                let _ = writeln!(
                    s,
                    "  {name}: target {} ps, achieved {:.1} ps, area {:.1} um2",
                    p.target_ps, p.achieved_ps, p.area_um2
                );
            }
        }
        s
    }
}

/// Whether `p` is reached by `front`: some point is no worse on both axes.
fn reached(p: (f64, f64), front: &[(f64, f64)]) -> bool {
    front.iter().any(|q| q.0 <= p.0 && q.1 <= p.1)
}

/// The non-dominated spots of `g`.
fn front_spots(g: &FrontGrade) -> Vec<Spot> {
    let xy = g.xy();
    g.points
        .iter()
        .filter_map(|p| {
            let x = (p.achieved_ps?, p.area_um2);
            (!front::dominated(x, &xy)).then_some(Spot {
                target_ps: p.period_ps,
                achieved_ps: x.0,
                area_um2: x.1,
            })
        })
        .collect()
}

/// Compares the grade of a change with that of the control.
///
/// # Errors
/// The grades are of different designs, kits or target lists or have different reference points (their
/// hypervolumes would not compare).
pub(crate) fn compare(control: &FrontGrade, change: &FrontGrade) -> Result<Comparison> {
    if control.design != change.design || control.kit != change.kit {
        bail!(
            "the grades are of {} ({}) and {} ({})",
            control.design,
            control.kit,
            change.design,
            change.kit
        );
    }
    let list = |g: &FrontGrade| g.points.iter().map(|p| p.period_ps).collect::<Vec<_>>();
    if list(control) != list(change) {
        bail!(
            "{}: the grades are on different target lists ({:?} and {:?}): the hypervolumes do not compare",
            control.design,
            list(control),
            list(change)
        );
    }
    if control.reference != change.reference {
        bail!(
            "{}: the reference points differ ({:?} and {:?}): the hypervolumes do not compare",
            control.design,
            control.reference,
            change.reference
        );
    }
    let (cs, hs) = (front_spots(control), front_spots(change));
    let key = |s: &Spot| (s.achieved_ps, s.area_um2);
    let cf: Vec<(f64, f64)> = cs.iter().map(key).collect();
    let hf: Vec<(f64, f64)> = hs.iter().map(key).collect();
    let outward = hs.into_iter().filter(|s| !reached(key(s), &cf)).collect();
    let inward = cs.into_iter().filter(|s| !reached(key(s), &hf)).collect();
    let same_target = change
        .points
        .iter()
        .filter_map(|p| {
            let c = control.points.iter().find(|c| c.period_ps == p.period_ps)?;
            Some((
                p.period_ps,
                p.achieved_ps? - c.achieved_ps?,
                p.area_um2 - c.area_um2,
            ))
        })
        .collect();
    Ok(Comparison {
        design: change.design.clone(),
        control_commit: control.commit.clone(),
        change_commit: change.commit.clone(),
        control_hypervolume: control.hypervolume,
        change_hypervolume: change.hypervolume,
        outward,
        inward,
        same_target,
    })
}

// ---------------------------------------------------------------------------------------
// The margins of a front against a reference front (G1)

/// One margin: the reference point, what ours reaches on the other axis and their ratio.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Margin {
    /// The period of the reference point for an area margin, its area for a period margin.
    pub at: f64,
    /// Ours at that period (the area) or at that area (the period); absent when ours does not
    /// reach it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ours: Option<f64>,
    /// The reference's own value there.
    pub reference: f64,
    /// Ours over the reference: below 1 is a win; absent: a loss (ours does not reach it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ratio: Option<f64>,
}

/// The margins of our front against a reference front, over every point of the reference front.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Margins {
    /// Our area at the period of each reference point, over its area.
    pub area: Vec<Margin>,
    /// Our period at the area of each reference point, over its period.
    pub period: Vec<Margin>,
    /// The largest ratio of the margins that have one; absent when there is none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worst: Option<f64>,
    /// The margins without a ratio: points of the reference front that ours does not reach.
    pub losses: usize,
}

impl Margins {
    /// The grade: the worst ratio, or `n/a` when ours misses a point of the reference front (a
    /// loss, however good the other margins are).
    pub(crate) fn grade(&self) -> String {
        if self.losses > 0 {
            format!("n/a ({} not reached)", self.losses)
        } else {
            self.worst.map_or("n/a".to_owned(), |w| format!("{w:.3}"))
        }
    }
}

/// The margins of `ours` against `reference`, both as (period, area) points. For each
/// non-dominated reference point: our area at its period over its area, and our period at its
/// area over its period. A period slower than all of ours is served by our slowest point (our
/// smallest area), an area larger than all of ours by our fastest point; a period faster than
/// our fastest, or an area smaller than our smallest, is a loss.
pub(crate) fn margins(ours: &[(f64, f64)], reference: &[(f64, f64)]) -> Margins {
    let mut area = Vec::new();
    let mut period = Vec::new();
    for r in front::staircase(reference) {
        let a = front::area_at_period_reach(ours, r.0);
        area.push(Margin {
            at: r.0,
            ours: a,
            reference: r.1,
            ratio: a.map(|x| x / r.1),
        });
        let p = front::period_at_area_reach(ours, r.1);
        period.push(Margin {
            at: r.1,
            ours: p,
            reference: r.0,
            ratio: p.map(|x| x / r.0),
        });
    }
    let all = area.iter().chain(&period);
    let losses = all.clone().filter(|m| m.ratio.is_none()).count();
    let worst = all.filter_map(|m| m.ratio).reduce(f64::max);
    Margins {
        area,
        period,
        worst,
        losses,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pt(target: u64, achieved: f64, area: f64) -> FrontPoint {
        FrontPoint {
            period_ps: target,
            achieved_ps: Some(achieved),
            area_um2: area,
            overflow: None,
        }
    }

    fn grade(commit: &str, points: Vec<FrontPoint>) -> FrontGrade {
        FrontGrade::new("d.v", "sky130", commit, (1000.0, 500.0), points).unwrap()
    }

    #[test]
    fn the_grade_has_the_hypervolume_the_best_periods_and_the_counts() {
        let g = grade(
            "c0",
            vec![
                pt(800, 790.0, 300.0),
                pt(600, 640.0, 400.0),
                pt(700, 650.0, 350.0),
            ],
        );
        // Sorted by target, the best met is 800 (the others missed), the best achieved 640.
        let targets: Vec<u64> = g.points.iter().map(|p| p.period_ps).collect();
        assert_eq!(targets, [600, 700, 800]);
        assert_eq!(g.best_met_ps, Some(700));
        assert_eq!(g.best_achieved_ps, Some(640.0));
        // (600, 640, 400): missed, (700, 650, 350): met. 600 missed below 700 met: no pair
        // (the pair is a met target below a missed larger one); 640 achieved at 600 and 650 at
        // 700: no inversion.
        assert_eq!(g.non_monotone, 0);
        assert_eq!(g.inversions, 0);
        // The staircase against (1000, 500): boxes of (640, 400), (650, 350), (790, 300).
        let v = (1000.0 - 640.0) * (500.0 - 400.0)
            + (1000.0 - 650.0) * (400.0 - 350.0)
            + (1000.0 - 790.0) * (350.0 - 300.0);
        assert!((g.hypervolume - v).abs() < 1e-9, "{}", g.hypervolume);
        assert!(
            g.score_line().contains("best met 700 ps"),
            "{}",
            g.score_line()
        );
    }

    #[test]
    fn a_tighter_target_with_a_worse_period_is_counted() {
        // Target 600 gave 900, targets 700 and 800 gave 650 and 850: two inversions. 700 met, 800 missed: non-monotone.
        let g = grade(
            "c0",
            vec![
                pt(600, 900.0, 300.0),
                pt(700, 650.0, 350.0),
                pt(800, 850.0, 340.0),
            ],
        );
        assert_eq!(g.inversions, 2);
        assert_eq!(g.non_monotone, 1);
        assert_eq!(
            inversions(&[(1.0, 5.0), (2.0, 4.0), (3.0, 6.0)]),
            vec![(1.0, 2.0)]
        );
    }

    #[test]
    fn a_grade_refuses_no_points_a_repeated_target_and_a_point_without_a_period() {
        let r = (1000.0, 500.0);
        assert!(FrontGrade::new("d", "k", "c", r, vec![]).is_err());
        let e = FrontGrade::new("d", "k", "c", r, vec![pt(5, 1.0, 1.0), pt(5, 2.0, 1.0)]);
        assert!(e.unwrap_err().to_string().contains("target 5 ps twice"));
        let mut p = pt(5, 1.0, 1.0);
        p.achieved_ps = None;
        let e = FrontGrade::new("d", "k", "c", r, vec![p]).unwrap_err();
        assert!(format!("{e:#}").contains("no achieved period"), "{e:#}");
    }

    #[test]
    fn the_comparison_lands_on_outward_without_inward_and_names_the_points() {
        let control = grade("c0", vec![pt(600, 640.0, 400.0), pt(800, 790.0, 300.0)]);
        // Faster at the tight end for the same area, the same elsewhere.
        let change = grade("c1", vec![pt(600, 620.0, 400.0), pt(800, 790.0, 300.0)]);
        let c = compare(&control, &change).unwrap();
        assert_eq!(c.change(), Change::Grows);
        assert_eq!(c.outward.len(), 1);
        assert_eq!(c.outward[0].target_ps, 600);
        assert_eq!(c.inward, vec![]);
        assert!(c.change_hypervolume > c.control_hypervolume);
        assert!(c.report().contains(": grows"), "{}", c.report());
        // The same target: 20 ps faster, no area change.
        assert_eq!(c.same_target[0], (600, -20.0, 0.0));
    }

    #[test]
    fn the_comparison_does_not_land_when_a_control_point_is_lost() {
        let control = grade("c0", vec![pt(600, 640.0, 400.0), pt(800, 790.0, 300.0)]);
        // The tight end is faster, the relaxed end is larger: a point of the control front is
        // no longer reached.
        let change = grade("c1", vec![pt(600, 620.0, 400.0), pt(800, 790.0, 320.0)]);
        let c = compare(&control, &change).unwrap();
        assert_eq!(c.change(), Change::Shrinks);
        assert_eq!(c.inward.len(), 1);
        assert_eq!(c.inward[0].target_ps, 800);
        assert_eq!(c.outward.len(), 1);
        assert!(c.report().contains(": shrinks"), "{}", c.report());
    }

    /// The control of the hypervolume tests: the hypervolume against (1000, 500) is 57000.
    fn hv_control() -> FrontGrade {
        grade("c0", vec![pt(600, 640.0, 400.0), pt(800, 790.0, 300.0)])
    }

    #[test]
    fn an_inward_point_with_one_percent_more_hypervolume_lands() {
        let control = hv_control();
        // The tight end is 20 ps faster (+2000), the relaxed end 5 um2 larger (-1050): +1.67 %.
        let change = grade("c1", vec![pt(600, 620.0, 400.0), pt(800, 790.0, 305.0)]);
        let c = compare(&control, &change).unwrap();
        assert_eq!(
            c.inward.len(),
            1,
            "the relaxed end of the control front is lost"
        );
        assert_eq!(c.outward.len(), 1);
        assert_eq!(c.change(), Change::Grows);
        assert!(lands(&[c.change()]));
        assert!(c.report().contains("+1.67 %): grows"), "{}", c.report());
    }

    #[test]
    fn a_hypervolume_within_three_tenths_of_a_percent_is_the_same_and_does_not_land() {
        let control = hv_control();
        // 0.5 um2 more at the relaxed end: 210 * 0.5 = 105 of 57000, -0.18 %.
        let change = grade("c1", vec![pt(600, 640.0, 400.0), pt(800, 790.0, 300.5)]);
        let c = compare(&control, &change).unwrap();
        assert_eq!(c.change(), Change::Same);
        assert!(c.report().contains("-0.18 %): same"), "{}", c.report());
        assert!(!lands(&[c.change()]), "no design grows");
        // The same within on the other side.
        let up = grade("c1", vec![pt(600, 640.0, 400.0), pt(800, 790.0, 299.5)]);
        assert_eq!(compare(&control, &up).unwrap().change(), Change::Same);
    }

    #[test]
    fn a_hypervolume_half_a_percent_smaller_shrinks_and_does_not_land() {
        let control = hv_control();
        // 1.4 um2 more at the relaxed end: 294 of 57000, -0.52 %.
        let change = grade("c1", vec![pt(600, 640.0, 400.0), pt(800, 790.0, 301.4)]);
        let c = compare(&control, &change).unwrap();
        assert_eq!(c.change(), Change::Shrinks);
        assert!(c.report().contains("-0.52 %): shrinks"), "{}", c.report());
        assert!(!lands(&[c.change()]));
    }

    #[test]
    fn the_change_lands_when_no_design_shrinks_and_one_grows() {
        use Change::{Grows, Same, Shrinks};
        assert!(lands(&[Same, Grows]));
        assert!(lands(&[Grows]));
        assert!(!lands(&[Grows, Shrinks]), "one shrinking design blocks");
        assert!(!lands(&[Same, Same]), "nothing grew");
        assert!(!lands(&[]));
    }

    #[test]
    fn two_grades_of_one_commit_compare() {
        let a = hv_control();
        let b = grade("c0", vec![pt(600, 640.0, 400.0), pt(800, 790.0, 280.0)]);
        let c = compare(&a, &b).unwrap();
        assert_eq!(c.change(), Change::Grows);
        assert!(c.report().contains("grows"), "{}", c.report());
    }

    #[test]
    fn equal_fronts_are_unchanged_and_a_move_of_a_dominated_point_is_no_move_of_the_front() {
        let control = grade(
            "c0",
            vec![
                pt(600, 640.0, 400.0),
                pt(800, 790.0, 300.0),
                pt(900, 850.0, 350.0),
            ],
        );
        let same = grade("c1", control.points.clone());
        assert_eq!(compare(&control, &same).unwrap().change(), Change::Same);
        // The third point is dominated by the second and moves; the front does not.
        let mut p = control.points.clone();
        p[2] = pt(900, 880.0, 360.0);
        let moved = grade("c1", p);
        assert_eq!(compare(&control, &moved).unwrap().change(), Change::Same);
    }

    #[test]
    fn grades_with_other_references_or_designs_do_not_compare() {
        let a = grade("c0", vec![pt(600, 640.0, 400.0)]);
        let mut b = a.clone();
        b.commit = "c1".into();
        b.reference = (2000.0, 500.0);
        assert!(
            compare(&a, &b)
                .unwrap_err()
                .to_string()
                .contains("reference points differ")
        );
        let mut c = a.clone();
        c.commit = "c1".into();
        c.design = "other".into();
        assert!(
            compare(&a, &c)
                .unwrap_err()
                .to_string()
                .contains("grades are of")
        );
    }

    #[test]
    fn the_stored_grade_is_checked_against_its_points() {
        let g = grade("c0", vec![pt(600, 640.0, 400.0), pt(800, 790.0, 300.0)]);
        let text = serde_json::to_string(&g).unwrap();
        let inside = std::path::Path::new("grade-sky130/20261123T010203Z-d.v.json");
        validate(inside, &text).unwrap();
        // A hypervolume that is not that of the points is refused.
        let mut bad = g.clone();
        bad.hypervolume += 1.0;
        let e = validate(inside, &serde_json::to_string(&bad).unwrap()).unwrap_err();
        assert!(e.to_string().contains("not those of its points"), "{e}");
        // So is a kit that is not the folder's and a name that is not the design's.
        let e = validate(
            std::path::Path::new("grade-asap7/20261123T010203Z-d.v.json"),
            &text,
        )
        .unwrap_err();
        assert!(e.to_string().contains("not the folder's"), "{e}");
        let e = validate(
            std::path::Path::new("grade-sky130/20261123T010203Z-x.json"),
            &text,
        )
        .unwrap_err();
        assert!(e.to_string().contains("file name"), "{e}");
    }

    #[test]
    fn the_reference_is_a_tenth_above_the_largest_and_written_once() {
        let pts = [pt(8000, 8100.0, 100.0), pt(9000, 8800.0, 90.0)];
        // 1.1 x max(9000, 8800) = 9900, 1.1 x 100 = 110 (up to rounding).
        assert_eq!(new_reference(&pts), Some((9900, 111.0)));
        assert_eq!(new_reference(&[]), None);
        let r = Reference {
            variant: "a.b".into(),
            targets: vec![8000, 9000],
            period_ps: 9900,
            area_um2: 111.0,
            source: "test".into(),
        };
        let t = add_reference("", &r).unwrap();
        let parsed = References::parse(&t).unwrap();
        assert_eq!(parsed.get("a.b", &[8000, 9000]), Some(&r));
        assert_eq!(
            parsed.get("a.b", &[8000, 9500]),
            None,
            "another list has no entry"
        );
        assert!(add_reference(&t, &r).is_err(), "a second entry is refused");
        let other = Reference {
            targets: vec![8000, 9500],
            ..r
        };
        add_reference(&t, &other).unwrap();
        // The table of the repository parses.
        let file = std::fs::read_to_string(crate::xtask_dir().join("..").join(REFERENCES)).unwrap();
        References::parse(&file).unwrap();
    }

    #[test]
    fn margins_are_ratios_at_each_reference_point_and_a_miss_is_a_loss() {
        // Reference: (10, 100), (8, 120). Ours: (9, 90), (7, 130).
        let ours = [(9.0, 90.0), (7.0, 130.0)];
        let reference = [(10.0, 100.0), (8.0, 120.0)];
        let m = margins(&ours, &reference);
        // Area at 10: ours slower than all of ours is served by (9, 90): 0.9. At 8: between
        // (7, 130) and (9, 90): 110, over 120.
        assert!((m.area[1].ratio.unwrap() - 0.9).abs() < 1e-12);
        assert!((m.area[0].ratio.unwrap() - 110.0 / 120.0).abs() < 1e-12);
        assert_eq!(m.losses, 0);
        assert!(m.worst.unwrap() < 1.0);
        // A reference faster than our fastest: no area at that period.
        let m = margins(&ours, &[(6.0, 200.0)]);
        assert_eq!(m.area[0].ours, None);
        assert_eq!(m.losses, 1);
        assert!(m.grade().starts_with("n/a"), "{}", m.grade());
        // A reference with an area below our smallest: no period at that area.
        let m = margins(&ours, &[(20.0, 50.0)]);
        assert_eq!(m.period[0].ours, None);
        assert_eq!(m.losses, 1);
    }
}
