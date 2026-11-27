//! `--explain` of the grade comparison (`bench corpus pnr --front-summary --explain`): for each
//! target point of the change, the first step whose results differ between the control run and
//! the change run, with that step's numbers for both.
//!
//! A step is compared by its metrics (`metrics.parquet` of its run folder, without the host
//! measurements `identity::excluded_metric` names) and, when the metrics are equal, by the
//! digest of its checkpoint (the manifest without the tool version, or the alias file of a query
//! step). So two runs that differ in a result the step does not record as a metric still show
//! the step. The steps are taken in the order of the flow. A step whose run folder is not kept in
//! both runs is not compared (`--keep-steps` keeps them); the report counts them.
//!
//! This is the point-by-point debug of every number that got worse: the step it names is where
//! the two arms part.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;

use anyhow::Result;

/// What a step of a run holds that is compared.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct StepView {
    pub step: String,
    /// The digest of the checkpoint (or alias).
    pub checkpoint: String,
    /// The metrics `(name, iteration, nth of the name and iteration) -> value`.
    pub metrics: BTreeMap<(String, Option<u32>, usize), f64>,
}

/// The metric rows of a step as a keyed map, without the excluded ones. A name that repeats
/// with one iteration is told apart by its position.
pub(crate) fn keyed(
    rows: &[(String, Option<u32>, f64)],
) -> BTreeMap<(String, Option<u32>, usize), f64> {
    let mut seen: BTreeMap<(String, Option<u32>), usize> = BTreeMap::new();
    let mut out = BTreeMap::new();
    for (name, iter, v) in rows {
        if super::identity::excluded_metric(name) {
            continue;
        }
        let n = seen.entry((name.clone(), *iter)).or_default();
        // `-0.0` is `0.0`.
        out.insert((name.clone(), *iter, *n), if *v == 0.0 { 0.0 } else { *v });
        *n += 1;
    }
    out
}

/// The steps of `run_dir` (the folder that holds the `run-<step>` folders) that exist, in the
/// order of `steps`.
///
/// # Errors
/// A folder that exists and cannot be read.
pub(crate) fn read_steps(
    root: &Path,
    run_dir: &Path,
    steps: &[String],
    scratch: &Path,
) -> Result<Vec<StepView>> {
    // Each run is normalised against its own folder, so two runs of one point in different
    // folders give the same digest for the same content.
    let folders = super::identity::Folders::of(run_dir, root);
    let mut out = Vec::new();
    for s in steps {
        let dir = run_dir.join(format!("run-{s}"));
        if !dir.is_dir() {
            continue;
        }
        let checkpoint = super::identity::checkpoint_digest_of(&dir, s, scratch, &folders)?;
        let rows = crate::place::ispd::metrics(&dir)?;
        out.push(StepView {
            step: s.clone(),
            checkpoint,
            metrics: keyed(&rows),
        });
    }
    Ok(out)
}

/// One metric of the first differing step: its name and its value in each run.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Delta {
    pub name: String,
    pub control: Option<f64>,
    pub change: Option<f64>,
}

/// What `--explain` found at one point.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Difference {
    /// The first step whose metrics differ; `differing` is how many metrics of it differ.
    Metrics {
        step: String,
        deltas: Vec<Delta>,
        differing: usize,
    },
    /// The metrics of the step are equal and its checkpoints are not.
    Checkpoint {
        step: String,
        control: String,
        change: String,
    },
    /// Nothing differs in the steps both runs kept.
    None { compared: usize },
}

/// The deltas listed for a step.
const LISTED: usize = 10;

/// The first step, in the order of `order`, that differs between `control` and `change`. A step
/// that only one run kept is skipped and is counted by the caller.
pub(crate) fn first_difference(
    order: &[String],
    control: &[StepView],
    change: &[StepView],
) -> Difference {
    let mut compared = 0;
    for s in order {
        let (Some(before), Some(after)) = (
            control.iter().find(|v| &v.step == s),
            change.iter().find(|v| &v.step == s),
        ) else {
            continue;
        };
        compared += 1;
        let keys: std::collections::BTreeSet<_> =
            before.metrics.keys().chain(after.metrics.keys()).collect();
        let deltas: Vec<Delta> = keys
            .into_iter()
            .filter_map(|k| {
                let (was, now) = (
                    before.metrics.get(k).copied(),
                    after.metrics.get(k).copied(),
                );
                (was.map(f64::to_bits) != now.map(f64::to_bits)).then(|| Delta {
                    name: match k.1 {
                        Some(iter) => format!("{}[{iter}]", k.0),
                        None => k.0.clone(),
                    },
                    control: was,
                    change: now,
                })
            })
            .collect();
        if !deltas.is_empty() {
            let differing = deltas.len();
            return Difference::Metrics {
                step: s.clone(),
                deltas: deltas.into_iter().take(LISTED).collect(),
                differing,
            };
        }
        if before.checkpoint != after.checkpoint {
            return Difference::Checkpoint {
                step: s.clone(),
                control: before.checkpoint.clone(),
                change: after.checkpoint.clone(),
            };
        }
    }
    Difference::None { compared }
}

fn num(v: Option<f64>) -> String {
    v.map_or_else(|| "-".to_owned(), |x| format!("{x}"))
}

/// The text for one point.
pub(crate) fn render(design: &str, target_ps: u64, d: &Difference, not_kept: usize) -> String {
    let mut t = format!("  explain {design} at {target_ps} ps: ");
    match d {
        Difference::Metrics {
            step,
            deltas,
            differing,
        } => {
            let _ = writeln!(
                t,
                "first difference at step `{step}` ({differing} metrics differ)"
            );
            for x in deltas {
                let _ = writeln!(t, "    {}: {} -> {}", x.name, num(x.control), num(x.change));
            }
        }
        Difference::Checkpoint {
            step,
            control,
            change,
        } => {
            let _ = writeln!(
                t,
                "first difference at step `{step}`: the metrics are equal and the checkpoints differ (control {}, change {})",
                &control[..control.len().min(12)],
                &change[..change.len().min(12)]
            );
        }
        Difference::None { compared } => {
            let _ = writeln!(t, "no difference in the {compared} steps both runs kept");
        }
    }
    if not_kept > 0 {
        let _ = writeln!(
            t,
            "    {not_kept} steps are not kept in both runs and are not compared; run both with `--keep-steps`"
        );
    }
    t
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(step: &str, ckpt: &str, m: &[(&str, f64)]) -> StepView {
        StepView {
            step: step.to_owned(),
            checkpoint: ckpt.to_owned(),
            metrics: keyed(
                &m.iter()
                    .map(|(n, v)| ((*n).to_owned(), None, *v))
                    .collect::<Vec<_>>(),
            ),
        }
    }

    fn order() -> Vec<String> {
        ["synth", "global", "repair"].map(String::from).to_vec()
    }

    fn run(global_hpwl: f64, repair_slack: f64, global_ckpt: &str) -> Vec<StepView> {
        vec![
            view("synth", "s0", &[("synth.cells", 100.0)]),
            view("global", global_ckpt, &[("place.hpwl.dbu", global_hpwl)]),
            view("repair", "r0", &[("timing.wns", repair_slack)]),
        ]
    }

    #[test]
    fn the_first_differing_step_is_named_with_both_numbers() {
        // Both `global` and `repair` differ: `global` is first.
        let d = first_difference(&order(), &run(10.0, -1.0, "g"), &run(11.0, -2.0, "g"));
        let Difference::Metrics {
            step,
            deltas,
            differing,
        } = d
        else {
            panic!("{d:?}");
        };
        assert_eq!((step.as_str(), differing), ("global", 1));
        assert_eq!(
            deltas,
            [Delta {
                name: "place.hpwl.dbu".to_owned(),
                control: Some(10.0),
                change: Some(11.0)
            }]
        );
        let text = render(
            "ibex",
            13000,
            &Difference::Metrics {
                step,
                deltas,
                differing,
            },
            0,
        );
        assert!(
            text.contains("step `global`") && text.contains("place.hpwl.dbu: 10 -> 11"),
            "{text}"
        );
    }

    #[test]
    fn equal_runs_have_no_difference() {
        let d = first_difference(&order(), &run(10.0, -1.0, "g"), &run(10.0, -1.0, "g"));
        assert_eq!(d, Difference::None { compared: 3 });
    }

    #[test]
    fn a_checkpoint_that_differs_with_equal_metrics_names_the_step_by_hash() {
        let d = first_difference(&order(), &run(10.0, -1.0, "g1"), &run(10.0, -1.0, "g2"));
        assert_eq!(
            d,
            Difference::Checkpoint {
                step: "global".to_owned(),
                control: "g1".to_owned(),
                change: "g2".to_owned()
            }
        );
    }

    #[test]
    fn a_metric_one_run_lacks_is_a_difference_and_a_step_one_run_lacks_is_skipped() {
        let mut b = run(10.0, -1.0, "g");
        b[1].metrics
            .insert(("place.extra".to_owned(), None, 0), 1.0);
        let d = first_difference(&order(), &run(10.0, -1.0, "g"), &b);
        let Difference::Metrics { deltas, .. } = d else {
            panic!()
        };
        assert_eq!(deltas[0].control, None);
        // `global` is not kept in the change: the first step both kept is compared.
        let mut c = run(10.0, -5.0, "g");
        c.remove(1);
        let d = first_difference(&order(), &run(10.0, -1.0, "g"), &c);
        let Difference::Metrics { step, .. } = d else {
            panic!()
        };
        assert_eq!(step, "repair");
    }

    #[test]
    fn host_measurements_are_not_differences() {
        let a = view("s", "c", &[("opt.wall_ns", 1.0), ("x", 1.0)]);
        let b = view("s", "c", &[("opt.wall_ns", 2.0), ("x", 1.0)]);
        assert_eq!(
            first_difference(&["s".to_owned()], &[a], &[b]),
            Difference::None { compared: 1 }
        );
    }

    #[test]
    fn a_repeated_metric_is_told_apart_by_position() {
        let rows = vec![
            ("a".to_owned(), Some(1), 1.0),
            ("a".to_owned(), Some(1), 2.0),
            ("a".to_owned(), Some(2), 3.0),
        ];
        let k = keyed(&rows);
        assert_eq!(k.len(), 3);
        assert_eq!(k[&("a".to_owned(), Some(1), 1)], 2.0);
    }

    /// Two fake run folders with the alias file of a query step: equal bytes give equal digests
    /// and a byte of difference gives another, so a step that differs only there is named by it.
    #[test]
    fn the_checkpoint_digest_of_an_alias_follows_its_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let make = |name: &str, bytes: &[u8]| {
            let d = dir.path().join(name).join("run-check").join("checkpoints");
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(d.join("check.alias"), bytes).unwrap();
            dir.path().join(name).join("run-check")
        };
        let (a, b, c) = (make("a", b"one"), make("b", b"one"), make("c", b"two"));
        let folders = super::super::identity::Folders::of(dir.path(), dir.path());
        let digest = |d: &Path| {
            super::super::identity::checkpoint_digest_of(d, "check", dir.path(), &folders).unwrap()
        };
        assert_eq!(digest(&a), digest(&b));
        assert_ne!(digest(&a), digest(&c));
        assert!(
            super::super::identity::checkpoint_digest_of(
                &dir.path().join("none"),
                "check",
                dir.path(),
                &folders
            )
            .is_err()
        );
    }
}
