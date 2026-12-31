//! The CPU budget of each stage of the `bench corpus pnr` flow (`bench/corpus/pnr-budgets.toml`).
//!
//! The flow is split into stages, each named by its first step; a stage runs up to the step
//! before the next stage's first step. Each stage of a variant has a CPU budget, the measured
//! CPU time of a stated run times a margin, with the source of the measurement in the file. A
//! variant takes the budget of its own entry (`[kit.<kit>.variant."<id>".<stage>]`) or else the
//! default of the kit (`[kit.<kit>.default.<stage>]`); a stage that the flow runs and that has
//! neither is an error naming both levers. No budget is ever made up by the harness.
//!
//! The stages are also the stops of a run (`--to <stage>`, `bench/corpus/nightly.toml`): a run
//! to a stage ends with the last step of the stage, the step before the first step of the next
//! one. The stages are listed in the order of the flow.

use std::collections::BTreeMap;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

/// The data file, relative to the workspace root.
pub(crate) const BUDGETS: &str = "bench/corpus/pnr-budgets.toml";

/// The text of [`BUDGETS`], compiled in.
const BUDGETS_TOML: &str = include_str!("../../../bench/corpus/pnr-budgets.toml");

/// The first stage of the flow that has a floorplan: the stages before it need no die, no macro
/// placement and no chip floorplan.
pub(crate) const PLACEMENT: &str = "placement";

/// One stage: its name and its first step.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Stage {
    pub name: String,
    pub first: String,
}

/// One budget and the measurement it comes from.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Source {
    /// The commit the measurement ran on.
    pub commit: String,
    /// The day of the measurement, `YYYY-MM-DD`.
    pub date: String,
    /// The 1-minute load average at the start and end of the run, `start/end`.
    pub loadavg: String,
    /// The variant measured.
    pub design: String,
    /// The CPU time of the stage in that run, in s.
    pub measured_cpu_s: f64,
    /// The factor on the measured CPU time; at least 1.
    pub margin: f64,
    /// A remark on the budget, such as an approval.
    #[serde(default)]
    pub note: Option<String>,
}

impl Source {
    /// The budget: the measured CPU time times the margin, rounded up to a whole second.
    pub(crate) fn cpu_s(&self) -> u64 {
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "a positive number of seconds, checked by `parse`"
        )]
        let s = (self.measured_cpu_s * self.margin).ceil() as u64;
        s
    }
}

/// The budgets of one kit.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct KitBudgets {
    /// By stage.
    #[serde(default)]
    pub default: BTreeMap<String, Source>,
    /// By variant, then by stage.
    #[serde(default)]
    pub variant: BTreeMap<String, BTreeMap<String, Source>>,
}

/// The whole file.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Budgets {
    pub stage: Vec<Stage>,
    #[serde(default)]
    pub kit: BTreeMap<String, KitBudgets>,
}

/// The stage of a run with its budget, as the run uses it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Plan {
    pub name: String,
    pub first: String,
    pub cpu_s: u64,
    /// Where the budget comes from: `default` or `variant` of the file, or `--cpu-limit`.
    pub from: &'static str,
}

/// One stage of a run in the row: its CPU and wall time against its budget.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct StageRow {
    pub stage: String,
    /// The first step of the stage.
    pub first_step: String,
    pub cpu_s: f64,
    pub wall_s: f64,
    pub budget_cpu_s: u64,
    /// The steps of the stage that ran.
    pub steps: usize,
}

impl Budgets {
    /// The compiled-in [`BUDGETS`].
    pub(crate) fn load() -> Result<Budgets> {
        Budgets::parse(BUDGETS_TOML)
    }

    /// Parses and checks a budget file: stage names unique and non-empty, first steps unique,
    /// every budget for a named stage, with a positive measurement and a margin of at least 1.
    pub(crate) fn parse(text: &str) -> Result<Budgets> {
        let b: Budgets = toml::from_str(text).with_context(|| format!("bad {BUDGETS}"))?;
        if b.stage.is_empty() {
            bail!("{BUDGETS}: no `[[stage]]`");
        }
        for (i, s) in b.stage.iter().enumerate() {
            if s.name.is_empty() || s.first.is_empty() {
                bail!("{BUDGETS}: stage {i} has an empty name or first step");
            }
            if b.stage[..i].iter().any(|t| t.name == s.name) {
                bail!("{BUDGETS}: stage `{}` is given twice", s.name);
            }
            if b.stage[..i].iter().any(|t| t.first == s.first) {
                bail!("{BUDGETS}: first step `{}` is given twice", s.first);
            }
        }
        for (kit, k) in &b.kit {
            let all = k
                .default
                .iter()
                .map(|(s, x)| (format!("kit.{kit}.default.{s}"), s, x))
                .chain(k.variant.iter().flat_map(|(v, m)| {
                    m.iter()
                        .map(move |(s, x)| (format!("kit.{kit}.variant.\"{v}\".{s}"), s, x))
                }));
            for (at, stage, x) in all {
                if !b.stage.iter().any(|s| &s.name == stage) {
                    bail!("{BUDGETS}: `[{at}]` names no stage of `[[stage]]`");
                }
                if !(x.measured_cpu_s.is_finite() && x.measured_cpu_s > 0.0) {
                    bail!("{BUDGETS}: `[{at}]` measured_cpu_s must be positive");
                }
                if !(x.margin.is_finite() && x.margin >= 1.0) {
                    bail!("{BUDGETS}: `[{at}]` margin must be at least 1");
                }
                if x.commit.is_empty() || x.date.is_empty() || x.design.is_empty() {
                    bail!("{BUDGETS}: `[{at}]` needs its commit, date and design");
                }
            }
        }
        Ok(b)
    }

    /// The position of the stage `name` in the flow.
    ///
    /// # Errors
    /// No stage of this name; the message lists the names.
    pub(crate) fn rank(&self, name: &str) -> Result<usize> {
        self.stage
            .iter()
            .position(|s| s.name == name)
            .ok_or_else(|| {
                let names: Vec<&str> = self.stage.iter().map(|s| s.name.as_str()).collect();
                anyhow::anyhow!(
                    "`{name}` is no stage of {BUDGETS}; the stages are {}",
                    names.join(", ")
                )
            })
    }

    /// Whether the stage `a` comes before the stage `b` (both are stages of the file).
    pub(crate) fn before(&self, a: &str, b: &str) -> Result<bool> {
        Ok(self.rank(a)? < self.rank(b)?)
    }

    /// The last step of the stage `name` in a flow of `steps`: the step before the first step of
    /// the next stage that the flow has, or the last step of the flow.
    ///
    /// # Errors
    /// No such stage, or the flow does not have its first step.
    pub(crate) fn last_step<'a>(&self, name: &str, steps: &[&'a str]) -> Result<&'a str> {
        let at = self.rank(name)?;
        let first = &self.stage[at].first;
        let Some(start) = steps.iter().position(|s| s == first) else {
            bail!("the flow has no stage `{name}`: it has no step `{first}`");
        };
        let end = self.stage[at + 1..]
            .iter()
            .filter_map(|s| steps.iter().position(|t| *t == s.first))
            .find(|k| *k > start)
            .unwrap_or(steps.len());
        Ok(steps[end - 1])
    }

    /// The last stage that a flow of `steps` has (the stage of its last step), if it has one.
    pub(crate) fn last_stage(&self, steps: &[&str]) -> Option<&str> {
        self.stage
            .iter()
            .rev()
            .find(|s| steps.contains(&s.first.as_str()))
            .map(|s| s.name.as_str())
    }

    /// The stages of a flow of `steps` for `variant` on `kit`, in order, with their budgets:
    /// only the stages whose first step is in the flow. The first step of the flow must be the
    /// first step of a stage, and a stage without a budget is an error naming the levers.
    pub(crate) fn plan(&self, kit: &str, variant: &str, steps: &[&str]) -> Result<Vec<Plan>> {
        if let Some(first) = steps.first()
            && !self.stage.iter().any(|s| s.first == *first)
        {
            bail!("{BUDGETS}: no stage starts at the first step of the flow, `{first}`");
        }
        let k = self.kit.get(kit);
        let mut out = Vec::new();
        for s in &self.stage {
            if !steps.contains(&s.first.as_str()) {
                continue;
            }
            let own = k
                .and_then(|k| k.variant.get(variant))
                .and_then(|m| m.get(&s.name));
            let (src, from) = match (own, k.and_then(|k| k.default.get(&s.name))) {
                (Some(x), _) => (x, "variant"),
                (None, Some(x)) => (x, "default"),
                (None, None) => bail!(
                    "no CPU budget for stage `{}` of `{variant}` on {kit} in {BUDGETS}: add \
                     `[kit.{kit}.default.{}]` or `[kit.{kit}.variant.\"{variant}\".{}]` from a \
                     measurement",
                    s.name,
                    s.name,
                    s.name
                ),
            };
            out.push(Plan {
                name: s.name.clone(),
                first: s.first.clone(),
                cpu_s: src.cpu_s(),
                from,
            });
        }
        // Stages in flow order, so a stage runs to the next one's first step.
        out.sort_by_key(|p| steps.iter().position(|s| *s == p.first));
        Ok(out)
    }
}

/// The index into `plan` of the stage of each step of `steps`.
pub(crate) fn stage_of(plan: &[Plan], steps: &[&str]) -> Vec<usize> {
    let mut cur = 0;
    steps
        .iter()
        .map(|s| {
            if let Some(i) = plan.iter().position(|p| p.first == *s) {
                cur = i;
            }
            cur
        })
        .collect()
}

/// The message of a stage over its budget.
pub(crate) fn over_message(p: &Plan, spent: f64) -> String {
    let from = match p.from {
        "default" | "variant" => format!("{} budget in {BUDGETS}", p.from),
        f if f.ends_with("(designs run beside it)") => format!("{f}; {BUDGETS}"),
        other => other.to_owned(),
    };
    format!(
        "stage `{}` over its CPU budget of {} s ({spent:.1} s; {from})",
        p.name, p.cpu_s
    )
}

/// The factor of the budgets of a design that shares the machine (`--jobs` above 1 and a design
/// that is not alone in the schedule): two hardware threads on one core get about half of it each,
/// so the same work takes up to twice the CPU seconds. The budget guards against a run that does
/// not end; it is not a measurement. The class of the design decides, never what happens to run
/// beside it, so the budget does not depend on timing.
pub(crate) const SHARED_FACTOR: u64 = 2;

/// Where the budget of a shared design comes from: the file, times [`SHARED_FACTOR`].
const SHARED_DEFAULT: &str = "default";
const SHARED_VARIANT: &str = "variant";

/// The `from` text of a scaled budget.
fn scaled_from(from: &'static str) -> &'static str {
    match from {
        SHARED_DEFAULT => "default budget times 2 (designs run beside it)",
        SHARED_VARIANT => "variant budget times 2 (designs run beside it)",
        _ => "--cpu-limit times 2 (designs run beside it)",
    }
}

/// `plan` for a design that shares the machine: every budget times [`SHARED_FACTOR`]. The row
/// records the budget that applied.
pub(crate) fn shared(plan: Vec<Plan>) -> Vec<Plan> {
    plan.into_iter()
        .map(|p| Plan {
            cpu_s: p.cpu_s.saturating_mul(SHARED_FACTOR),
            from: scaled_from(p.from),
            ..p
        })
        .collect()
}

/// The one stage of a run with a CPU limit for the whole flow (`--cpu-limit`) instead of the
/// stage budgets.
pub(crate) fn whole(first: &str, cpu_s: u64) -> Vec<Plan> {
    vec![Plan {
        name: "all".to_owned(),
        first: first.to_owned(),
        cpu_s,
        from: "--cpu-limit",
    }]
}

/// A stage that has spent more than its budget fails: the message, else `None`.
pub(crate) fn over(p: &Plan, spent: f64) -> Option<String> {
    #[allow(clippy::cast_precision_loss, reason = "a budget in whole seconds")]
    (spent > p.cpu_s as f64).then(|| over_message(p, spent))
}

/// The stage rows of a run: the CPU and wall time of the steps of each stage that ran, by the
/// step names of `rows` (`(step, cpu, wall)`).
pub(crate) fn stage_rows(
    plan: &[Plan],
    steps: &[&str],
    rows: &[(&str, f64, f64)],
) -> Vec<StageRow> {
    let of = stage_of(plan, steps);
    let mut out: Vec<StageRow> = plan
        .iter()
        .map(|p| StageRow {
            stage: p.name.clone(),
            first_step: p.first.clone(),
            cpu_s: 0.0,
            wall_s: 0.0,
            budget_cpu_s: p.cpu_s,
            steps: 0,
        })
        .collect();
    for (step, cpu, wall) in rows {
        if let Some(i) = steps.iter().position(|s| s == step) {
            let r = &mut out[of[i]];
            r.cpu_s += cpu;
            r.wall_s += wall;
            r.steps += 1;
        }
    }
    for r in &mut out {
        r.cpu_s = (r.cpu_s * 10.0).round() / 10.0;
        r.wall_s = (r.wall_s * 10.0).round() / 10.0;
    }
    out.retain(|r| r.steps > 0);
    out
}

/// The stage rows as one table cell: `name cpu/budget` per stage, or `-`.
pub(crate) fn cell(rows: &[StageRow]) -> String {
    if rows.is_empty() {
        return "-".to_owned();
    }
    rows.iter()
        .map(|r| format!("{} {:.0}/{}", r.stage, r.cpu_s, r.budget_cpu_s))
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = r#"
[[stage]]
name = "place"
first = "load"
[[stage]]
name = "cts"
first = "cts_check"
[[stage]]
name = "route"
first = "groute"

[kit.sky130.default.place]
commit = "abc"
date = "2026-11-08"
loadavg = "1.0/2.0"
design = "ibex.full"
measured_cpu_s = 100.0
margin = 1.5

[kit.sky130.default.cts]
commit = "abc"
date = "2026-11-08"
loadavg = "1.0/2.0"
design = "ibex.full"
measured_cpu_s = 10.2
margin = 2.0

[kit.sky130.variant."big.one".cts]
commit = "abc"
date = "2026-11-08"
loadavg = "1.0/2.0"
design = "big.one"
measured_cpu_s = 50.0
margin = 1.2
"#;

    const STEPS: [&str; 7] = ["load", "x", "cts_check", "y", "z", "groute", "w"];

    #[test]
    fn parses_and_rounds_up() {
        let b = Budgets::parse(TEXT).unwrap();
        assert_eq!(b.stage.len(), 3);
        let p = b
            .plan("sky130", "ibex.full", &["load", "x", "cts_check", "y"])
            .unwrap();
        assert_eq!(
            p.iter()
                .map(|p| (p.name.as_str(), p.cpu_s, p.from))
                .collect::<Vec<_>>(),
            [("place", 150, "default"), ("cts", 21, "default")]
        );
    }

    #[test]
    fn variant_entry_overrides_the_default() {
        let b = Budgets::parse(TEXT).unwrap();
        let p = b.plan("sky130", "big.one", &["load", "cts_check"]).unwrap();
        assert_eq!((p[1].cpu_s, p[1].from), (60, "variant"));
        assert_eq!((p[0].cpu_s, p[0].from), (150, "default"));
    }

    #[test]
    fn missing_budget_names_the_levers() {
        let b = Budgets::parse(TEXT).unwrap();
        let e = b
            .plan("sky130", "ibex.full", &STEPS)
            .unwrap_err()
            .to_string();
        assert_eq!(
            e,
            "no CPU budget for stage `route` of `ibex.full` on sky130 in \
             bench/corpus/pnr-budgets.toml: add `[kit.sky130.default.route]` or \
             `[kit.sky130.variant.\"ibex.full\".route]` from a measurement"
        );
        let e = b
            .plan("asap7", "ibex.full", &["load"])
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("stage `place`") && e.contains("[kit.asap7.default.place]"),
            "{e}"
        );
    }

    #[test]
    fn refuses_bad_files() {
        let bad = |from: &str, to: &str, want: &str| {
            let t = TEXT.replacen(from, to, 1);
            assert_ne!(t, TEXT, "{from}");
            let e = format!("{:#}", Budgets::parse(&t).unwrap_err());
            assert!(e.contains(want), "{e}");
        };
        bad("margin = 1.5", "margin = 0.9", "margin must be at least 1");
        bad(
            "measured_cpu_s = 100.0",
            "measured_cpu_s = 0.0",
            "must be positive",
        );
        bad("default.cts]", "default.ctz]", "names no stage");
        bad(
            "name = \"cts\"",
            "name = \"place\"",
            "stage `place` is given twice",
        );
        bad(
            "first = \"cts_check\"",
            "first = \"load\"",
            "first step `load` is given twice",
        );
        bad(
            "design = \"ibex.full\"",
            "design = \"\"",
            "needs its commit",
        );
        bad("margin = 1.5", "margin = 1.5\nextra = 1", "unknown field");
        let e = Budgets::parse(TEXT)
            .unwrap()
            .plan("sky130", "ibex.full", &["x", "load"])
            .unwrap_err()
            .to_string();
        assert!(e.contains("first step of the flow, `x`"), "{e}");
    }

    #[test]
    fn steps_belong_to_the_stage_before_the_next_first_step() {
        let b = Budgets::parse(&TEXT.replace("[kit.sky130.variant", "[kit.sky130.default.route]\ncommit = \"a\"\ndate = \"d\"\nloadavg = \"l\"\ndesign = \"x\"\nmeasured_cpu_s = 1.0\nmargin = 1.0\n\n[kit.sky130.variant")).unwrap();
        let p = b.plan("sky130", "ibex.full", &STEPS).unwrap();
        assert_eq!(stage_of(&p, &STEPS), [0, 0, 1, 1, 1, 2, 2]);
        let rows = stage_rows(
            &p,
            &STEPS,
            &[
                ("load", 1.0, 2.0),
                ("x", 3.04, 1.0),
                ("cts_check", 5.0, 0.5),
                ("y", 1.0, 1.0),
            ],
        );
        assert_eq!(
            rows.iter()
                .map(|r| (r.stage.as_str(), r.cpu_s, r.wall_s, r.budget_cpu_s, r.steps))
                .collect::<Vec<_>>(),
            [("place", 4.0, 3.0, 150, 2), ("cts", 6.0, 1.5, 21, 2)]
        );
        assert_eq!(cell(&rows), "place 4/150, cts 6/21");
        assert_eq!(cell(&[]), "-");
    }

    #[test]
    fn over_budget_names_the_stage_and_its_budget() {
        let b = Budgets::parse(TEXT).unwrap();
        let p = &b
            .plan("sky130", "ibex.full", &["load", "cts_check"])
            .unwrap()[1];
        assert_eq!(over(p, 21.0), None);
        assert_eq!(
            over(p, 21.5).as_deref(),
            Some(
                "stage `cts` over its CPU budget of 21 s (21.5 s; default budget in \
                 bench/corpus/pnr-budgets.toml)"
            )
        );
    }

    #[test]
    fn a_shared_design_has_twice_the_budget_and_a_lone_one_keeps_it() {
        let b = Budgets::parse(TEXT).unwrap();
        let lone = b
            .plan("sky130", "ibex.full", &["load", "cts_check"])
            .unwrap();
        let shared = shared(lone.clone());
        for (l, s) in lone.iter().zip(&shared) {
            assert_eq!(s.cpu_s, l.cpu_s * SHARED_FACTOR);
            assert_eq!((&s.name, &s.first), (&l.name, &l.first));
        }
        // Between one and two times the budget: the shared design passes, the lone one stops.
        let spent = f64::from(u32::try_from(lone[1].cpu_s).unwrap()) * 1.5;
        assert!(over(&lone[1], spent).is_some());
        assert_eq!(over(&shared[1], spent), None);
        // Over twice: it stops, and the message names the scaled budget.
        let msg = over(&shared[1], spent * 2.0).unwrap();
        assert!(msg.contains("of 42 s") && msg.contains("times 2"), "{msg}");
        // The row shows the budget that applied.
        let rows = stage_rows(&shared, &["load", "cts_check"], &[("cts_check", 1.0, 1.0)]);
        assert_eq!(
            rows.iter().find(|r| r.stage == "cts").unwrap().budget_cpu_s,
            42
        );
    }

    #[test]
    fn committed_file_parses() {
        Budgets::load().unwrap();
    }

    #[test]
    fn ibex_minimal_has_its_own_placement_and_routing_budgets_and_the_defaults_elsewhere() {
        let b = Budgets::load().unwrap();
        let steps = ["load", "synthesize", "floorplan", "cts_check", "groute"];
        let p = b.plan("sky130", "ibex.minimal", &steps).unwrap();
        // The values are the rows of the file, never numbers of this test.
        let own = &b.kit["sky130"].variant["ibex.minimal"];
        let default = &b.kit["sky130"].default;
        assert_eq!(
            p.iter()
                .map(|p| (p.name.as_str(), p.cpu_s, p.from))
                .collect::<Vec<_>>(),
            [
                ("elaborate", default["elaborate"].cpu_s(), "default"),
                ("synth", default["synth"].cpu_s(), "default"),
                ("placement", own["placement"].cpu_s(), "variant"),
                ("cts", default["cts"].cpu_s(), "default"),
                ("routing", own["routing"].cpu_s(), "variant"),
            ]
        );
    }

    #[test]
    fn the_stages_of_the_committed_file_are_in_the_order_of_the_flow_and_have_defaults() {
        let b = Budgets::load().unwrap();
        let names: Vec<&str> = b.stage.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["elaborate", "synth", "placement", "cts", "routing"]);
        for n in names {
            assert!(
                b.kit["sky130"].default.contains_key(n),
                "no default for {n}"
            );
        }
    }
}
