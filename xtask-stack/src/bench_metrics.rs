//! The metric registry of the benchmark pages (`bench/metrics.toml`) and the flattening of the
//! step outputs of a corpus row into numbers.
//!
//! A registry entry names a number by a key, `<step>.<json path>` for a leaf of the printed
//! output of a flow step (`pulp/step_output.rs`) or `cost.<step>.<measure>` for the cost of a
//! step. A `*` segment matches one segment of the key; as the last segment it matches the rest
//! of the key (the keys of a map, which may hold dots). An entry with `ignore = true` names
//! leaves that are not metrics (coordinates, per-cell histograms); it needs no more fields.
//! When several entries match a key, the one with the fewest `*` wins, then the first in the
//! file.
//!
//! Only JSON numbers are leaves. Arrays, strings, booleans and nulls are not flattened. A
//! number that replaced a long array (`step_output`) is a leaf like any other. A leaf with no
//! entry is an error that names its key, so a number a step starts to print cannot go unseen.
//!
//! The cost of a step comes from the runs of the row: `wall_s`, `cpu_s` and `max_rss_mib` of
//! the run at the largest thread count, the efficiency `cpu_s / (wall_s * threads)` of that run
//! and the speedup `wall_s` at 1 thread over `wall_s` at that count, when both runs exist.

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::pulp::pnr;

/// The registry file, relative to the workspace root.
pub(crate) const REGISTRY_FILE: &str = "bench/metrics.toml";

/// The stages of the benchmark pages that own metrics.
const STAGES: [&str; 4] = ["synth", "placement", "cts", "routing"];

/// The measures of the cost of a step.
const COST_MEASURES: [&str; 5] = ["wall_s", "cpu_s", "max_rss_mib", "efficiency", "speedup"];

/// Which direction of a metric is the good one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Better {
    Lower,
    Higher,
    None,
}

/// How far a metric must move in the worse direction to be a change.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Limit {
    /// In the unit of the metric.
    Abs(f64),
    /// In percent of the value before.
    Pct(f64),
}

/// One metric of the registry, as the benchmark pages see it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct Metric {
    pub key: String,
    pub stage: String,
    pub label: String,
    pub unit: String,
    pub digits: u8,
    pub better: Better,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub change: Option<Limit>,
    pub host_bound: bool,
    pub stage_timing: bool,
}

/// An entry as the file has it.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    key: String,
    stage: Option<String>,
    label: Option<String>,
    unit: Option<String>,
    digits: Option<u8>,
    better: Option<Better>,
    change: Option<Limit>,
    #[serde(default)]
    host_bound: bool,
    #[serde(default)]
    stage_timing: bool,
    #[serde(default)]
    ignore: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    #[serde(default)]
    metric: Vec<Raw>,
}

/// What a key is registered as.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Hit {
    /// An entry of [`Registry::metrics`], by index.
    Metric(usize),
    Ignored,
}

/// What a key is registered as, for a reader of the registry.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Registered<'a> {
    Metric(&'a Metric),
    Ignored,
}

/// The cost of one step in one run.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct StepCost {
    pub step: String,
    /// `run.threads` of the run the step ran in.
    pub threads: u32,
    pub wall_s: f64,
    pub cpu_s: f64,
    pub max_rss_mib: f64,
}

/// The registry: the metrics in file order, and every pattern (also the ignored ones) in lookup
/// form.
#[derive(Debug, Default)]
pub(crate) struct Registry {
    metrics: Vec<Metric>,
    /// Keys without a `*`.
    exact: BTreeMap<String, Hit>,
    /// Keys with a `*`: the pattern's segments, the number of stars and the hit, in file order.
    globs: Vec<(Vec<String>, usize, Hit)>,
}

impl Registry {
    /// Reads `bench/metrics.toml` under `root`.
    pub(crate) fn load(root: &Path) -> Result<Registry> {
        let path = root.join(REGISTRY_FILE);
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("cannot read {}", path.display()))?;
        Self::parse(&text).with_context(|| REGISTRY_FILE.to_owned())
    }

    /// Reads the text of a registry file.
    pub(crate) fn parse(text: &str) -> Result<Registry> {
        let file: File = toml::from_str(text).context("not a metric registry")?;
        let mut reg = Registry::default();
        let mut seen = std::collections::BTreeSet::new();
        for raw in file.metric {
            if !seen.insert(raw.key.clone()) {
                bail!("the key {} is there twice", raw.key);
            }
            let segs: Vec<String> = raw.key.split('.').map(str::to_owned).collect();
            check_key(&segs)?;
            let hit = if raw.ignore {
                if raw.stage.is_some()
                    || raw.label.is_some()
                    || raw.unit.is_some()
                    || raw.digits.is_some()
                    || raw.better.is_some()
                    || raw.change.is_some()
                    || raw.host_bound
                    || raw.stage_timing
                {
                    bail!("{}: an ignored entry has no other fields", raw.key);
                }
                Hit::Ignored
            } else {
                reg.metrics.push(metric(raw.full()?)?);
                Hit::Metric(reg.metrics.len() - 1)
            };
            let stars = segs.iter().filter(|s| *s == "*").count();
            if stars == 0 {
                reg.exact.insert(segs.join("."), hit);
            } else {
                reg.globs.push((segs, stars, hit));
            }
        }
        Ok(reg)
    }

    /// The metrics of the registry in file order (the ignored entries are left out).
    pub(crate) fn metrics(&self) -> &[Metric] {
        &self.metrics
    }

    /// What `key` is registered as; `None` when it has no entry.
    pub(crate) fn lookup(&self, key: &str) -> Option<Registered<'_>> {
        Some(match self.hit(key)? {
            Hit::Metric(i) => Registered::Metric(&self.metrics[i]),
            Hit::Ignored => Registered::Ignored,
        })
    }

    fn hit(&self, key: &str) -> Option<Hit> {
        if let Some(h) = self.exact.get(key) {
            return Some(*h);
        }
        let segs: Vec<&str> = key.split('.').collect();
        self.globs
            .iter()
            .filter(|(p, _, _)| glob(p, &segs))
            .min_by_key(|(_, stars, _)| *stars)
            .map(|(_, _, h)| *h)
    }

    /// The numbers of a row: every numeric leaf of `outputs` (by step), and the cost of
    /// `steps`. `threads` is the thread count of the run the cost columns are of (0: not
    /// known, no efficiency and no speedup).
    pub(crate) fn flatten(
        &self,
        outputs: &BTreeMap<String, Value>,
        steps: &[StepCost],
        threads: u32,
    ) -> Result<BTreeMap<String, f64>> {
        let mut out = BTreeMap::new();
        for (step, value) in outputs {
            self.leaves(step, step, value, &mut out)?;
        }
        for (step, key, v) in cost_values(steps, threads) {
            self.put(&step, &key, v, &mut out)?;
        }
        Ok(out)
    }

    fn leaves(
        &self,
        step: &str,
        key: &str,
        v: &Value,
        out: &mut BTreeMap<String, f64>,
    ) -> Result<()> {
        match v {
            Value::Number(n) => {
                if let Some(f) = n.as_f64() {
                    self.put(step, key, f, out)?;
                }
            }
            Value::Object(m) => {
                for (k, x) in m {
                    self.leaves(step, &format!("{key}.{k}"), x, out)?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn put(&self, step: &str, key: &str, v: f64, out: &mut BTreeMap<String, f64>) -> Result<()> {
        match self.hit(key) {
            None => bail!("the output leaf {key} of step {step} has no entry in {REGISTRY_FILE}"),
            Some(Hit::Ignored) => {}
            Some(Hit::Metric(_)) => {
                out.insert(key.to_owned(), if v == 0.0 { 0.0 } else { v });
            }
        }
        Ok(())
    }
}

impl Raw {
    fn full(&self) -> Result<Full> {
        let need = |v: &Option<String>, what: &str| {
            v.clone()
                .with_context(|| format!("{}: {what} is missing", self.key))
        };
        Ok(Full {
            key: self.key.clone(),
            stage: need(&self.stage, "stage")?,
            label: need(&self.label, "label")?,
            unit: need(&self.unit, "unit")?,
            digits: self
                .digits
                .with_context(|| format!("{}: digits is missing", self.key))?,
            better: self
                .better
                .with_context(|| format!("{}: better is missing", self.key))?,
            change: self.change,
            host_bound: self.host_bound,
            stage_timing: self.stage_timing,
        })
    }
}

struct Full {
    key: String,
    stage: String,
    label: String,
    unit: String,
    digits: u8,
    better: Better,
    change: Option<Limit>,
    host_bound: bool,
    stage_timing: bool,
}

fn metric(f: Full) -> Result<Metric> {
    if !STAGES.contains(&f.stage.as_str()) {
        bail!("{}: the stage {} is not one of {STAGES:?}", f.key, f.stage);
    }
    match (f.better, f.change) {
        (Better::None, Some(_)) => bail!("{}: a metric with better = none has no change", f.key),
        (Better::Lower | Better::Higher, None) => {
            bail!("{}: a metric with a better direction needs a change", f.key)
        }
        _ => {}
    }
    if let Some(Limit::Abs(x) | Limit::Pct(x)) = f.change
        && !(x.is_finite() && x > 0.0)
    {
        bail!("{}: the change must be above 0", f.key);
    }
    let segs: Vec<&str> = f.key.split('.').collect();
    // A step with a stage of its own must agree with the stage of the entry.
    let step = if segs[0] == "cost" {
        segs.get(1).copied()
    } else {
        Some(segs[0])
    };
    if let Some(step) = step
        && step != "*"
        && let Some(stage) = pnr::stage_of(step)
        && stage != f.stage
    {
        bail!(
            "{}: the step {step} is in the stage {stage}, not {}",
            f.key,
            f.stage
        );
    }
    Ok(Metric {
        key: f.key,
        stage: f.stage,
        label: f.label,
        unit: f.unit,
        digits: f.digits,
        better: f.better,
        change: f.change,
        host_bound: f.host_bound,
        stage_timing: f.stage_timing,
    })
}

fn check_key(segs: &[String]) -> Result<()> {
    let key = segs.join(".");
    if segs.iter().any(String::is_empty) {
        bail!("{key}: the key has an empty segment");
    }
    if segs.iter().any(|s| s.contains('*') && s != "*") {
        bail!("{key}: a * is a segment of its own");
    }
    if segs[0] == "cost" {
        let [_, _, measure] = segs else {
            bail!("{key}: a cost key is cost.<step>.<measure>");
        };
        if !COST_MEASURES.contains(&measure.as_str()) {
            bail!("{key}: the measure {measure} is not one of {COST_MEASURES:?}");
        }
    }
    Ok(())
}

/// Whether the pattern matches the key: a `*` matches one segment, a last `*` the rest.
fn glob(pattern: &[String], key: &[&str]) -> bool {
    match (pattern.split_first(), key.split_first()) {
        (None, None) => true,
        (Some((p, [])), Some(_)) if p == "*" => true,
        (Some((p, ps)), Some((k, ks))) => (p == "*" || p == k) && glob(ps, ks),
        _ => false,
    }
}

/// The cost keys and values of a row: `(step, key, value)` in key order.
fn cost_values(steps: &[StepCost], threads: u32) -> Vec<(String, String, f64)> {
    let mut out = Vec::new();
    let at = |t: u32| steps.iter().filter(move |s| s.threads == t);
    for s in at(threads) {
        let key = |m: &str| format!("cost.{}.{m}", s.step);
        out.push((s.step.clone(), key("wall_s"), s.wall_s));
        out.push((s.step.clone(), key("cpu_s"), s.cpu_s));
        out.push((s.step.clone(), key("max_rss_mib"), s.max_rss_mib));
        if threads > 0 && s.wall_s > 0.0 {
            out.push((
                s.step.clone(),
                key("efficiency"),
                s.cpu_s / (s.wall_s * f64::from(threads)),
            ));
            let one = at(1).find(|o| o.step == s.step);
            if let Some(o) = one.filter(|_| threads != 1) {
                out.push((s.step.clone(), key("speedup"), o.wall_s / s.wall_s));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const REG: &str = r#"
[[metric]]
key = "droute.violations_by_rule.*"
stage = "routing"
label = "Violations by rule"
unit = ""
digits = 0
better = "lower"
change = { pct = 5 }

[[metric]]
key = "droute.nets"
stage = "routing"
label = "Nets"
unit = ""
digits = 0
better = "none"

[[metric]]
key = "*.windows"
ignore = true

[[metric]]
key = "cost.*.wall_s"
stage = "placement"
label = "Wall time"
unit = "s"
digits = 2
better = "lower"
change = { pct = 10 }
host_bound = true

[[metric]]
key = "cost.*.cpu_s"
ignore = true

[[metric]]
key = "cost.*.max_rss_mib"
ignore = true

[[metric]]
key = "cost.global.efficiency"
stage = "placement"
label = "Efficiency"
unit = ""
digits = 2
better = "higher"
change = { abs = 0.05 }
host_bound = true

[[metric]]
key = "cost.global.speedup"
stage = "placement"
label = "Speedup"
unit = ""
digits = 2
better = "higher"
change = { abs = 0.05 }
host_bound = true
"#;

    fn reg() -> Registry {
        Registry::parse(REG).unwrap()
    }

    fn outs(v: Value) -> BTreeMap<String, Value> {
        serde_json::from_value(v).unwrap()
    }

    fn cost(step: &str, threads: u32, wall_s: f64, cpu_s: f64) -> StepCost {
        StepCost {
            step: step.to_owned(),
            threads,
            wall_s,
            cpu_s,
            max_rss_mib: 10.0,
        }
    }

    #[test]
    fn a_wildcard_expands_to_each_rule() {
        let m = reg()
            .flatten(
                &outs(json!({"droute": {"violations_by_rule": {"short": 3, "spacing": 1}}})),
                &[],
                4,
            )
            .unwrap();
        assert_eq!(
            m.into_iter().collect::<Vec<_>>(),
            [
                ("droute.violations_by_rule.short".to_owned(), 3.0),
                ("droute.violations_by_rule.spacing".to_owned(), 1.0),
            ]
        );
    }

    #[test]
    fn a_last_star_takes_a_key_with_dots() {
        let m = reg()
            .flatten(
                &outs(json!({"droute": {"violations_by_rule": {"met1.short": 2}}})),
                &[],
                4,
            )
            .unwrap();
        assert_eq!(m["droute.violations_by_rule.met1.short"], 2.0);
    }

    #[test]
    fn an_unregistered_leaf_names_its_key() {
        let e = reg()
            .flatten(&outs(json!({"droute": {"colours": 5}})), &[], 4)
            .unwrap_err();
        assert_eq!(
            e.to_string(),
            "the output leaf droute.colours of step droute has no entry in bench/metrics.toml"
        );
    }

    #[test]
    fn only_numbers_are_leaves_and_ignored_leaves_are_dropped() {
        let m = reg()
            .flatten(
                &outs(json!({"droute": {
                    "nets": 7, "windows": 62, "rules": [{"count": 1}],
                    "name": "x", "ok": true, "none": null
                }})),
                &[],
                4,
            )
            .unwrap();
        assert_eq!(
            m.into_iter().collect::<Vec<_>>(),
            [("droute.nets".to_owned(), 7.0)]
        );
    }

    #[test]
    fn efficiency_and_speedup_of_a_step() {
        let steps = [cost("global", 1, 40.0, 40.0), cost("global", 4, 10.0, 30.0)];
        let m = reg().flatten(&BTreeMap::new(), &steps, 4).unwrap();
        assert_eq!(m["cost.global.efficiency"], 0.75);
        assert_eq!(m["cost.global.speedup"], 4.0);
        assert_eq!(m["cost.global.wall_s"], 10.0);
        // Without the run at 1 thread there is no speedup; the cost is of the run at 4.
        let m = reg().flatten(&BTreeMap::new(), &steps[1..], 4).unwrap();
        assert!(!m.contains_key("cost.global.speedup"));
        assert_eq!(m["cost.global.efficiency"], 0.75);
    }

    #[test]
    fn an_unregistered_cost_names_its_key() {
        let e = reg()
            .flatten(&BTreeMap::new(), &[cost("other", 1, 1.0, 1.0)], 1)
            .unwrap_err();
        // The leaves are checked in key order of the measures: wall, CPU, memory, efficiency.
        assert_eq!(
            e.to_string(),
            "the output leaf cost.other.efficiency of step other has no entry in bench/metrics.toml"
        );
    }

    #[test]
    fn minus_zero_is_zero() {
        let m = reg()
            .flatten(&outs(json!({"droute": {"nets": -0.0}})), &[], 1)
            .unwrap();
        assert!(m["droute.nets"].is_sign_positive());
    }

    #[test]
    fn the_fewest_stars_win() {
        let r = Registry::parse(
            r#"
[[metric]]
key = "*.a"
ignore = true

[[metric]]
key = "s.*"
stage = "synth"
label = "L"
unit = ""
digits = 0
better = "none"

[[metric]]
key = "s.a"
ignore = true
"#,
        )
        .unwrap();
        assert_eq!(r.lookup("s.a"), Some(Registered::Ignored));
        assert_eq!(r.lookup("t.a"), Some(Registered::Ignored));
        let Some(Registered::Metric(m)) = r.lookup("s.b") else {
            panic!("s.b is a metric");
        };
        assert_eq!(m.label, "L");
        assert_eq!(r.lookup("t.b"), None);
    }

    #[test]
    fn a_bad_registry_is_refused_with_the_key() {
        let one = |body: &str| {
            let text = format!(
                "[[metric]]\nkey = \"load.cells\"\nstage = \"synth\"\nlabel = \"L\"\nunit = \"\"\ndigits = 0\n{body}"
            );
            format!("{:#}", Registry::parse(&text).unwrap_err())
        };
        assert_eq!(
            one("better = \"lower\"\n"),
            "load.cells: a metric with a better direction needs a change"
        );
        assert_eq!(
            one("better = \"none\"\nchange = { abs = 1 }\n"),
            "load.cells: a metric with better = none has no change"
        );
        assert_eq!(
            one("better = \"lower\"\nchange = { abs = 0 }\n"),
            "load.cells: the change must be above 0"
        );
        assert_eq!(
            one("better = \"none\"\nignore = true\n"),
            "load.cells: an ignored entry has no other fields"
        );
        let twice =
            "[[metric]]\nkey = \"a.b\"\nignore = true\n[[metric]]\nkey = \"a.b\"\nignore = true\n";
        assert_eq!(
            format!("{:#}", Registry::parse(twice).unwrap_err()),
            "the key a.b is there twice"
        );
        let wrong_stage = "[[metric]]\nkey = \"droute.nets\"\nstage = \"cts\"\nlabel = \"L\"\nunit = \"\"\ndigits = 0\nbetter = \"none\"\n";
        assert_eq!(
            format!("{:#}", Registry::parse(wrong_stage).unwrap_err()),
            "droute.nets: the step droute is in the stage routing, not cts"
        );
        let bad_cost = "[[metric]]\nkey = \"cost.map.speed\"\nignore = true\n";
        assert!(
            format!("{:#}", Registry::parse(bad_cost).unwrap_err())
                .starts_with("cost.map.speed: the measure speed is not one of"),
        );
    }

    #[test]
    fn the_registry_of_the_repository_has_the_cost_of_every_step() {
        let reg = Registry::load(&crate::workspace_root()).unwrap();
        let mut steps: Vec<&str> = Vec::new();
        for macros in [
            pnr::MacroFlow::None,
            pnr::MacroFlow::Mixed,
            pnr::MacroFlow::Manual,
            pnr::MacroFlow::Auto,
        ] {
            steps.extend(pnr::steps_with(true, true, macros, true));
        }
        steps.extend([
            "setup",
            "timing_estimate",
            "timing_correlate_design",
            "timing_opensta",
        ]);
        for step in steps {
            let stage = pnr::stage_of(step).unwrap_or("synth");
            for m in COST_MEASURES {
                let key = format!("cost.{step}.{m}");
                let Some(Registered::Metric(found)) = reg.lookup(&key) else {
                    panic!("{key} is not a metric");
                };
                assert_eq!(found.stage, stage, "{key}");
                assert!(found.host_bound, "{key}");
            }
        }
    }

    #[test]
    fn the_stage_timing_of_a_stage_is_its_last_timing_step() {
        let reg = Registry::load(&crate::workspace_root()).unwrap();
        let shown: Vec<(&str, &str)> = reg
            .metrics()
            .iter()
            .filter(|m| m.stage_timing)
            .map(|m| (m.stage.as_str(), m.key.as_str()))
            .collect();
        let mut want = Vec::new();
        for (stage, step) in [("placement", "timing_legal"), ("cts", "timing_hold")] {
            for leaf in [
                "setup_wns_ps",
                "setup_tns_ps",
                "violating",
                "hold_wns_ps",
                "hold_tns_ps",
            ] {
                want.push((stage.to_owned(), format!("{step}.end.{leaf}")));
            }
        }
        let got: Vec<(String, String)> = shown
            .iter()
            .map(|(a, b)| ((*a).to_owned(), (*b).to_owned()))
            .collect();
        assert_eq!(got, want);
    }
}
