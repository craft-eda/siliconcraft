//! The metric registry of the benchmark pages (`bench/metrics.toml`) and the flattening of the
//! step outputs of a corpus row into numbers.
//!
//! A registry entry names a number by a key, `<step>.<json path>` for a leaf of the printed
//! output of a flow step (`pulp/step_output.rs`) or `cost.<step>.<measure>` for the cost of a
//! step. A `*` segment matches one segment of the key; as the last segment it matches the rest
//! of the key (the keys of a map, which may hold dots). A key that no entry matches that way
//! may have a name with dots in the place of a `*` (a clock `clk.core`). An entry with `ignore = true` names
//! leaves that are not metrics (coordinates, per-cell histograms); it needs no more fields.
//! When several entries match a key, the one with the fewest `*` wins, then the first in the
//! file.
//!
//! Only JSON numbers are leaves. Strings, booleans and nulls are not flattened. An array is
//! flattened only when every element is an object with a string in one of the key fields
//! ([`KEY_FIELDS`], the first one present): the element is keyed by that string, as a map key
//! (`droute.rules.short.count`). Any other array is not a leaf. A number that replaced a long
//! array (`step_output`) is a leaf like any other. A leaf with no entry is an error that names
//! its key, so a number a step starts to print cannot go unseen.
//!
//! A cost entry `cost.*.<measure>` has no stage of its own: the stage of a key is that of its
//! step ([`pnr::stage_of`]), and a step the flow does not know is an error that names it.
//! [`Registry::listed`] writes such an entry once for every step of the rows.
//!
//! The cost of a step comes from the runs of the row: `wall_s`, `cpu_s` and `max_rss_mib` of
//! the run at the largest thread count, `output_bytes` (the size of its checkpoint, when the
//! run kept it), the efficiency `cpu_s / (wall_s * threads)` of that run
//! and the speedup `wall_s` at 1 thread over `wall_s` at that count, when both runs exist.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::pulp::pnr;

/// The registry file, relative to the workspace root.
pub(crate) const REGISTRY_FILE: &str = "bench/metrics.toml";

/// The stages of the benchmark pages that own metrics.
const STAGES: [&str; 5] = ["elaborate", "synth", "placement", "cts", "routing"];

/// The fields that name an element of an array of objects, the first present wins.
const KEY_FIELDS: [&str; 7] = [
    "name", "rule", "layer", "clock", "step", "scenario", "group",
];

/// The measures of the cost of a step.
const COST_MEASURES: [&str; 6] = [
    "wall_s",
    "cpu_s",
    "max_rss_mib",
    "output_bytes",
    "efficiency",
    "speedup",
];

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
    /// Absent in an entry `cost.*.<measure>`: the stage of its step.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stage: Option<String>,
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

/// The numbers of a row and their keys in recorded order.
#[derive(Default)]
struct Flat {
    values: BTreeMap<String, f64>,
    order: Vec<String>,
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
    /// The size of the checkpoint of the step in bytes, when the run kept it.
    pub output_bytes: Option<f64>,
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
        let mut seen = BTreeSet::new();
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
    #[cfg(test)]
    pub(crate) fn metrics(&self) -> &[Metric] {
        &self.metrics
    }

    /// The metrics as the pages list them: the entries in file order, an entry
    /// `cost.*.<measure>` once for every step of `steps` (in order) with the stage of the step
    /// and the step in its label, and any other entry with a `*` once for every key of `keys`
    /// (the keys of the rows, in the order they were recorded) that it matches, with the matched
    /// parts in its label. The keys of one entry go by their numeric parts as numbers and by
    /// their named parts in the order they were first recorded. An entry no key matches is left
    /// out.
    pub(crate) fn listed(&self, steps: &BTreeSet<String>, keys: &[String]) -> Result<Vec<Metric>> {
        let mut out = Vec::new();
        for m in &self.metrics {
            if m.stage.is_some() && !m.key.contains('*') {
                out.push(m.clone());
                continue;
            }
            if m.stage.is_some() {
                out.extend(self.expanded(m, keys));
                continue;
            }
            for step in steps {
                let stage = pnr::stage_of(step).with_context(|| {
                    format!(
                        "the step {step} of {} is not a step of the flow: it has no stage",
                        m.key
                    )
                })?;
                out.push(Metric {
                    key: m.key.replacen('*', step, 1),
                    stage: Some(stage.to_owned()),
                    label: format!("{step}: {}", m.label),
                    ..m.clone()
                });
            }
        }
        Ok(out)
    }

    /// The entry `m` (a key with a `*`) once for every key of `keys` it is the entry of.
    fn expanded(&self, m: &Metric, keys: &[String]) -> Vec<Metric> {
        let pattern: Vec<String> = m.key.split('.').map(str::to_owned).collect();
        let mut found: Vec<(&String, Vec<String>)> = Vec::new();
        for k in keys {
            let segs: Vec<&str> = k.split('.').collect();
            let Some(parts) = capture_any(&pattern, &segs) else {
                continue;
            };
            // Only the keys this entry is the entry of: a more specific entry takes the others.
            if self.lookup(k) != Some(Registered::Metric(m)) {
                continue;
            }
            found.push((k, parts));
        }
        // The named parts by the order they first appear, per position.
        let mut names: Vec<Vec<String>> = Vec::new();
        for (_, parts) in &found {
            for (i, p) in parts.iter().enumerate() {
                if names.len() <= i {
                    names.push(Vec::new());
                }
                if !names[i].contains(p) {
                    names[i].push(p.clone());
                }
            }
        }
        let rank = |parts: &[String]| -> Vec<(u8, u64)> {
            parts
                .iter()
                .enumerate()
                .map(|(i, p)| match p.parse::<u64>() {
                    Ok(n) => (0, n),
                    Err(_) => (1, names[i].iter().position(|x| x == p).unwrap_or(0) as u64),
                })
                .collect()
        };
        found.sort_by_key(|(_, parts)| rank(parts));
        found
            .into_iter()
            .map(|(k, parts)| Metric {
                key: k.clone(),
                label: format!("{} ({})", m.label, parts.join(", ")),
                ..m.clone()
            })
            .collect()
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
        // A `*` is one segment; only a key no entry matches that way may have a name with dots.
        [false, true].into_iter().find_map(|multi| {
            self.globs
                .iter()
                .filter(|(p, _, _)| capture(p, &segs, multi).is_some())
                .min_by_key(|(_, stars, _)| *stars)
                .map(|(_, _, h)| *h)
        })
    }

    /// The numbers of a row: every numeric leaf of `outputs` (by step), and the cost of
    /// `steps`. `threads` is the thread count of the run the cost columns are of (0: not
    /// known, no efficiency and no speedup).
    #[cfg(test)]
    pub(crate) fn flatten(
        &self,
        outputs: &BTreeMap<String, Value>,
        steps: &[StepCost],
        threads: u32,
    ) -> Result<BTreeMap<String, f64>> {
        Ok(self.flatten_ordered(outputs, steps, threads)?.0)
    }

    /// The numbers of a row (as `flatten`, which tests use) and the keys in the order the outputs have them (an array in its
    /// order, the steps by name), the cost last.
    pub(crate) fn flatten_ordered(
        &self,
        outputs: &BTreeMap<String, Value>,
        steps: &[StepCost],
        threads: u32,
    ) -> Result<(BTreeMap<String, f64>, Vec<String>)> {
        let mut out = Flat::default();
        for (step, value) in outputs {
            self.leaves(step, step, value, &mut out)?;
        }
        for (step, key, v) in cost_values(steps, threads) {
            self.put(&step, &key, v, &mut out)?;
        }
        Ok((out.values, out.order))
    }

    fn leaves(&self, step: &str, key: &str, v: &Value, out: &mut Flat) -> Result<()> {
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
            Value::Array(items) => {
                let Some(names) = element_names(items) else {
                    return Ok(());
                };
                let mut seen = std::collections::BTreeSet::new();
                for (name, item) in names.iter().zip(items) {
                    if !seen.insert(*name) {
                        bail!("the array {key} of step {step} has the key {name} twice");
                    }
                    self.leaves(step, &format!("{key}.{name}"), item, out)?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn put(&self, step: &str, key: &str, v: f64, out: &mut Flat) -> Result<()> {
        match self.hit(key) {
            // A step the flow does not have (one that an older recorded file has and a later
            // flow dropped): what it has no entry for, or no stage for, is left out, so the
            // row has no value for it.
            None if pnr::stage_of(step).is_none() => {}
            None => bail!("the output leaf {key} of step {step} has no entry in {REGISTRY_FILE}"),
            Some(Hit::Ignored) => {}
            Some(Hit::Metric(i)) => {
                if self.metrics[i].stage.is_none() && pnr::stage_of(step).is_none() {
                    return Ok(());
                }
                if out
                    .values
                    .insert(key.to_owned(), if v == 0.0 { 0.0 } else { v })
                    .is_none()
                {
                    out.order.push(key.to_owned());
                }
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
            stage: self.stage.clone(),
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
    stage: Option<String>,
    label: String,
    unit: String,
    digits: u8,
    better: Better,
    change: Option<Limit>,
    host_bound: bool,
    stage_timing: bool,
}

fn metric(f: Full) -> Result<Metric> {
    let segs: Vec<&str> = f.key.split('.').collect();
    let cost_wildcard = segs[0] == "cost" && segs.get(1) == Some(&"*");
    match &f.stage {
        Some(_) if cost_wildcard => {
            bail!("{}: the stage of a cost entry comes from its step", f.key)
        }
        Some(stage) if !STAGES.contains(&stage.as_str()) => {
            bail!("{}: the stage {stage} is not one of {STAGES:?}", f.key)
        }
        None if !cost_wildcard => bail!("{}: stage is missing", f.key),
        _ => {}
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
    // A step with a stage of its own must agree with the stage of the entry.
    let step = if segs[0] == "cost" {
        segs.get(1).copied()
    } else {
        Some(segs[0])
    };
    if let Some(step) = step
        && step != "*"
        && let Some(stage) = pnr::stage_of(step)
        && f.stage.as_deref().is_some_and(|s| s != stage)
    {
        bail!(
            "{}: the step {step} is in the stage {stage}, not {}",
            f.key,
            f.stage.as_deref().unwrap_or_default()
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

/// The names of the elements of an array of objects: the first of [`KEY_FIELDS`] each one has,
/// which must be a string. `None` for an empty array and for one with an element that has no
/// such field.
fn element_names(items: &[Value]) -> Option<Vec<&str>> {
    if items.is_empty() {
        return None;
    }
    items
        .iter()
        .map(|item| {
            let m = item.as_object()?;
            let field = KEY_FIELDS.iter().find(|f| m.contains_key(**f))?;
            m[*field].as_str()
        })
        .collect()
}

/// The parts of the key that the `*` of the pattern match, in order: a `*` matches one segment
/// (`multi` false) or one segment or more (a name with dots), a last `*` the rest of the key.
fn capture(pattern: &[String], key: &[&str], multi: bool) -> Option<Vec<String>> {
    match (pattern.split_first(), key.split_first()) {
        (None, None) => Some(Vec::new()),
        (Some((p, [])), Some(_)) if p == "*" => Some(vec![key.join(".")]),
        (Some((p, ps)), Some(_)) if p == "*" => {
            let longest = if multi { key.len() } else { 1 };
            (1..=longest).find_map(|n| {
                let mut rest = capture(ps, &key[n.min(key.len())..], multi)?;
                rest.insert(0, key[..n].join("."));
                Some(rest)
            })
        }
        (Some((p, ps)), Some((k, ks))) => {
            if p == k {
                capture(ps, ks, multi)
            } else {
                None
            }
        }
        _ => None,
    }
}

/// [`capture`] the way [`Registry::lookup`] matches: one segment per `*` first, a name with
/// dots only when that finds nothing.
fn capture_any(pattern: &[String], key: &[&str]) -> Option<Vec<String>> {
    capture(pattern, key, false).or_else(|| capture(pattern, key, true))
}

fn cost_values(steps: &[StepCost], threads: u32) -> Vec<(String, String, f64)> {
    let mut out = Vec::new();
    let at = |t: u32| steps.iter().filter(move |s| s.threads == t);
    for s in at(threads) {
        let key = |m: &str| format!("cost.{}.{m}", s.step);
        out.push((s.step.clone(), key("wall_s"), s.wall_s));
        out.push((s.step.clone(), key("cpu_s"), s.cpu_s));
        out.push((s.step.clone(), key("max_rss_mib"), s.max_rss_mib));
        if let Some(b) = s.output_bytes {
            out.push((s.step.clone(), key("output_bytes"), b));
        }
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
key = "cost.*.output_bytes"
label = "Checkpoint size"
unit = "B"
digits = 0
better = "lower"
change = { pct = 5 }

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
            output_bytes: Some(2048.0),
        }
    }

    #[test]
    fn a_step_the_flow_does_not_have_is_left_out_and_a_known_step_is_still_checked() {
        let reg = Registry::parse(
            r#"
[[metric]]
key = "uniquify.copies"
stage = "synth"
label = "copies"
unit = ""
digits = 0
better = "none"
"#,
        )
        .unwrap();
        // An older file: a step the flow no longer has, with an output and a cost that the
        // registry has no entry for. The row has no value for them.
        let old = outs(json!({"gone_step": {"copies": 2}}));
        let steps = [cost("gone_step", 1, 1.0, 1.0)];
        let flat = reg.flatten(&old, &steps, 1).unwrap();
        assert!(flat.is_empty(), "{flat:?}");
        // The step of the current flow is there.
        let new = outs(json!({"uniquify": {"copies": 2}}));
        assert_eq!(reg.flatten(&new, &[], 1).unwrap()["uniquify.copies"], 2.0);
        // A step of the flow with a leaf that has no entry is still refused.
        let bad = outs(json!({"uniquify": {"surprise": 2}}));
        let e = reg.flatten(&bad, &[], 1).unwrap_err().to_string();
        assert!(e.contains("uniquify.surprise"), "{e}");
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
    fn the_clock_gating_report_has_an_entry_for_every_number_of_its_output() {
        let reg = Registry::load(&crate::workspace_root()).unwrap();
        let out = outs(json!({"clock_report": {
            "flop_bits": 16, "gated_bits": 12, "gated_share": 0.75, "gates": 2, "max_level": 2,
            "levels": {"1": 8, "2": 4},
            "flops_per_gate": {"min": 4, "median": 6.0, "max": 8},
            "not_traced_bits": 0, "unanalysed_bits": 0, "undecided_nets": 0,
            "reasons_recorded": true,
            "ungated_reasons": [{"name": "no_enable", "bits": 3}]
        }}));
        let flat = reg.flatten(&out, &[], 1).unwrap();
        for k in [
            "clock_report.gated_share",
            "clock_report.levels.2",
            "clock_report.flops_per_gate.median",
            "clock_report.ungated_reasons.no_enable.bits",
        ] {
            assert!(flat.contains_key(k), "{k} not in {flat:?}");
        }
    }

    #[test]
    fn the_power_report_is_keyed_by_scenario_and_group_and_says_how_it_is_estimated() {
        let reg = Registry::load(&crate::workspace_root()).unwrap();
        let group = |g: &str, v: f64| {
            json!({"group": g, "leakage_nw": v, "internal_nw": v + 1.0,
                "switching_nw": v + 2.0, "total_nw": v + 3.0})
        };
        let out = outs(json!({"power": {
            "activity_share": {"default": 0.5, "clock": 0.1, "propagated": 0.4, "user": 0.0,
                "uniform": 0.0, "constant": 0.0},
            "scenarios": [{"scenario": "typ",
                "groups": [group("clock network", 1.0), group("I/O", 2.0)],
                "total": {"leakage_nw": 3.0, "internal_nw": 4.0, "switching_nw": 5.0,
                    "total_nw": 6.0},
                "instances": []}]
        }}));
        let flat = reg.flatten(&out, &[], 1).unwrap();
        let get = |k: &str| *flat.get(k).unwrap_or_else(|| panic!("{k} not in {flat:?}"));
        assert!((get("power.scenarios.typ.groups.I/O.internal_nw") - 3.0).abs() < 1e-12);
        assert!((get("power.scenarios.typ.total.total_nw") - 6.0).abs() < 1e-12);
        assert!((get("power.activity_share.default") - 0.5).abs() < 1e-12);
        let Some(Registered::Metric(m)) =
            reg.lookup("power.scenarios.typ.groups.registers.switching_nw")
        else {
            panic!("not a metric");
        };
        assert_eq!(m.better, Better::Lower);
        assert_eq!(m.change, Some(Limit::Pct(5.0)));
        assert_eq!(m.unit, "nW");
        assert!(m.label.contains("vectorless"), "{}", m.label);
        assert!(!m.label.contains("stage"), "{}", m.label);
        let Some(Registered::Metric(s)) = reg.lookup("power.activity_share.clock") else {
            panic!("not a metric");
        };
        assert_eq!(s.better, Better::None);
        assert!(s.label.contains("vectorless"), "{}", s.label);
        assert!(!s.label.contains("stage"), "{}", s.label);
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
    fn the_checkpoint_size_is_a_cost_when_the_run_kept_it() {
        let mut c = cost("global", 4, 10.0, 30.0);
        let m = reg().flatten(&BTreeMap::new(), &[c.clone()], 4).unwrap();
        assert_eq!(m["cost.global.output_bytes"], 2048.0);
        c.output_bytes = None;
        let m = reg().flatten(&BTreeMap::new(), &[c], 4).unwrap();
        assert!(!m.contains_key("cost.global.output_bytes"));
    }

    #[test]
    fn an_unregistered_cost_names_its_key() {
        let e = reg()
            .flatten(&BTreeMap::new(), &[cost("droute", 1, 1.0, 1.0)], 1)
            .unwrap_err();
        // The leaves are checked in key order of the measures: wall, CPU, memory, efficiency.
        assert_eq!(
            e.to_string(),
            "the output leaf cost.droute.efficiency of step droute has no entry in bench/metrics.toml"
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
stage = "placement"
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
                "[[metric]]\nkey = \"load.cells\"\nstage = \"placement\"\nlabel = \"L\"\nunit = \"\"\ndigits = 0\n{body}"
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
    fn an_array_of_named_objects_is_keyed_by_name() {
        let r = Registry::parse(
            r#"
[[metric]]
key = "droute.rules.*.count"
stage = "routing"
label = "Violations"
unit = ""
digits = 0
better = "lower"
change = { pct = 5 }

[[metric]]
key = "droute.rules.*.layers.*"
stage = "routing"
label = "By layer"
unit = ""
digits = 0
better = "lower"
change = { pct = 5 }

[[metric]]
key = "groute.layers.*.demand_um"
stage = "routing"
label = "Demand"
unit = "um"
digits = 1
better = "none"

[[metric]]
key = "io_latency.clocks.*.median_ps"
stage = "cts"
label = "Median"
unit = "ps"
digits = 1
better = "none"
"#,
        )
        .unwrap();
        let m = r
            .flatten(
                &outs(json!({
                    "droute": {"rules": [
                        {"code": "DRC0001", "rule": "short", "count": 11,
                            "layers": {"met1": 7, "met2": 4}},
                        {"code": "DRC0002", "rule": "spacing", "count": 2, "layers": {"met1": 2}}
                    ]},
                    "groute": {"layers": [
                        {"name": "met1", "direction": "horizontal", "demand_um": 1.5},
                        {"name": "met2", "direction": "vertical", "demand_um": 2.5}
                    ]},
                    "io_latency": {"clocks": [{"clock": "clk", "median_ps": 1413.5, "old_ps": null}]}
                })),
                &[],
                4,
            )
            .unwrap();
        assert_eq!(
            m.into_iter().collect::<Vec<_>>(),
            [
                ("droute.rules.short.count".to_owned(), 11.0),
                ("droute.rules.short.layers.met1".to_owned(), 7.0),
                ("droute.rules.short.layers.met2".to_owned(), 4.0),
                ("droute.rules.spacing.count".to_owned(), 2.0),
                ("droute.rules.spacing.layers.met1".to_owned(), 2.0),
                ("groute.layers.met1.demand_um".to_owned(), 1.5),
                ("groute.layers.met2.demand_um".to_owned(), 2.5),
                ("io_latency.clocks.clk.median_ps".to_owned(), 1413.5),
            ]
        );
        // The first key field present names the element: `name` before `layer`.
        let r = Registry::parse("[[metric]]\nkey = \"x.a.*.n\"\nignore = true\n").unwrap();
        let e = r
            .flatten(
                &outs(json!({"x": {"a": [{"layer": "l1", "name": "b", "n": 1},
                    {"name": "b", "n": 2}]}})),
                &[],
                1,
            )
            .unwrap_err();
        assert_eq!(e.to_string(), "the array x.a of step x has the key b twice");
    }

    #[test]
    fn an_array_without_a_key_field_is_not_a_leaf() {
        let m = reg()
            .flatten(
                &outs(json!({"droute": {
                    "nets": 1,
                    "plain": [1, 2, 3],
                    "objects": [{"count": 4}, {"count": 5}],
                    "partly": [{"name": "a", "count": 4}, {"count": 5}],
                    "numeric_name": [{"name": 3, "count": 4}],
                    "empty": []
                }})),
                &[],
                4,
            )
            .unwrap();
        assert_eq!(
            m.into_iter().collect::<Vec<_>>(),
            [("droute.nets".to_owned(), 1.0)]
        );
    }

    #[test]
    fn a_cost_wildcard_takes_the_stage_of_its_step() {
        let r = reg();
        let steps = [
            cost("global", 0, 40.0, 40.0),
            cost("droute", 0, 8.0, 8.0),
            cost("timing_correlate", 0, 1.0, 1.0),
        ];
        let m = r.flatten(&BTreeMap::new(), &steps, 0).unwrap();
        assert_eq!(m["cost.droute.wall_s"], 8.0);
        let Some(Registered::Metric(w)) = r.lookup("cost.droute.wall_s") else {
            panic!("a metric");
        };
        assert_eq!(
            (w.key.as_str(), w.stage.as_deref()),
            ("cost.*.wall_s", None)
        );
        let names: BTreeSet<String> = ["droute", "global", "timing_correlate"]
            .iter()
            .map(|s| (*s).to_owned())
            .collect();
        let listed: Vec<(String, Option<String>, String)> = r
            .listed(&names, &[])
            .unwrap()
            .into_iter()
            .filter(|m| m.key.ends_with(".wall_s"))
            .map(|m| (m.key, m.stage, m.label))
            .collect();
        let want = |k: &str, st: &str, l: &str| (k.to_owned(), Some(st.to_owned()), l.to_owned());
        assert_eq!(
            listed,
            [
                want("cost.droute.wall_s", "routing", "droute: Wall time"),
                want("cost.global.wall_s", "placement", "global: Wall time"),
                want(
                    "cost.timing_correlate.wall_s",
                    "synth",
                    "timing_correlate: Wall time"
                ),
            ]
        );
        // A step the flow does not have (one that an older recorded file has) is left out of
        // the row; a page that lists it is an error that names it.
        let m = r
            .flatten(&BTreeMap::new(), &[cost("nonesuch", 0, 1.0, 1.0)], 0)
            .unwrap();
        assert!(m.is_empty(), "{m:?}");
        let names: BTreeSet<String> = ["nonesuch".to_owned()].into();
        let e = r.listed(&names, &[]).unwrap_err();
        assert!(
            e.to_string()
                .starts_with("the step nonesuch of cost.*.wall_s"),
            "{e}"
        );
        // A cost entry with a stage of its own is refused.
        let e = Registry::parse(
            "[[metric]]\nkey = \"cost.*.wall_s\"\nstage = \"cts\"\nlabel = \"L\"\nunit = \"\"\ndigits = 0\nbetter = \"none\"\n",
        )
        .unwrap_err();
        assert_eq!(
            format!("{e:#}"),
            "cost.*.wall_s: the stage of a cost entry comes from its step"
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
            "timing_correlate",
            "timing_correlate_design",
            "timing_opensta",
        ]);
        for step in steps {
            assert!(pnr::stage_of(step).is_some(), "{step}");
            for m in COST_MEASURES {
                let key = format!("cost.{step}.{m}");
                let Some(Registered::Metric(found)) = reg.lookup(&key) else {
                    panic!("{key} is not a metric");
                };
                assert_eq!(found.key, format!("cost.*.{m}"));
                assert_eq!(found.stage, None, "{key}");
                // A size in bytes belongs to the design, not to the host.
                assert_eq!(found.host_bound, m != "output_bytes", "{key}");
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
            .map(|m| (m.stage.as_deref().unwrap_or_default(), m.key.as_str()))
            .collect();
        let mut want: Vec<(String, String)> = Vec::new();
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
        for leaf in [
            "setup_wns_ps",
            "setup_tns_ps",
            "violating",
            "hold_wns_ps",
            "hold_violating",
            "hold_tns_ps",
        ] {
            // The step prints the figures of the design, not a start and an end.
            want.push(("routing".to_owned(), format!("timing_route.{leaf}")));
        }
        let got: Vec<(String, String)> = shown
            .iter()
            .map(|(a, b)| ((*a).to_owned(), (*b).to_owned()))
            .collect();
        assert_eq!(got, want);
    }

    /// Every array path of a schema, as `<step>.<path>`: a name of a map or of an element of a
    /// keyed array is `_`.
    fn array_paths(
        root: &Value,
        node: &Value,
        path: &str,
        seen: &mut Vec<String>,
        out: &mut BTreeSet<String>,
    ) {
        if let Some(r) = node.get("$ref").and_then(Value::as_str) {
            let name = r.rsplit('/').next().unwrap_or(r).to_owned();
            if seen.contains(&name) {
                return;
            }
            let Some(def) = root.get("$defs").and_then(|d| d.get(&name)) else {
                panic!("the schema has no definition {name}");
            };
            seen.push(name);
            array_paths(root, def, path, seen, out);
            seen.pop();
            return;
        }
        for k in ["anyOf", "oneOf", "allOf"] {
            for n in node.get(k).and_then(Value::as_array).into_iter().flatten() {
                array_paths(root, n, path, seen, out);
            }
        }
        let is = |t: &str| match node.get("type") {
            Some(Value::String(s)) => s == t,
            Some(Value::Array(a)) => a.iter().any(|x| x == t),
            _ => false,
        };
        if is("array") {
            out.insert(path.to_owned());
            if let Some(items) = node.get("items") {
                array_paths(root, items, &format!("{path}._"), seen, out);
            }
        }
        for (k, n) in node
            .get("properties")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
        {
            array_paths(root, n, &format!("{path}.{k}"), seen, out);
        }
        if let Some(n) = node.get("additionalProperties").filter(|n| n.is_object()) {
            array_paths(root, n, &format!("{path}._"), seen, out);
        }
    }

    /// The schema of the output of a step and the node of it that the row keeps: the whole
    /// schema for a command, the property of its stage for a stage of `synthesize` (the row
    /// keeps the output of the stage, `stage_record::split`).
    fn step_schema(commands: &sc_app::Registry, step: &str, command: &str) -> (Value, Value) {
        let (id, stage) = match command.strip_prefix(crate::pulp::stage_record::STAGE_PREFIX) {
            Some(s) => ("synthesize", Some(s)),
            None => (command, None),
        };
        let c = commands
            .commands()
            .find(|c| c.meta().id == id)
            .unwrap_or_else(|| panic!("the step {step} has no command {command}"));
        let schema = c.output_schema();
        let node = match stage {
            Some(s) => schema["properties"][s].clone(),
            // `optimize` keeps the report of its phase, `timing_gp` also that of `restructure`
            // and every setup step that of `recovery`.
            None if id == crate::pulp::step_output::OPTIMIZE => {
                crate::pulp::step_output::optimize_step_schema(&schema, step)
            }
            None => schema.clone(),
        };
        (schema, node)
    }

    #[test]
    fn every_array_of_a_step_output_has_an_entry() {
        // A long array is stored as its length (`step_output`), a number the registry must name.
        let build = craft_cmd_base::BuildId::from_parts(env!("CARGO_PKG_VERSION"), None, false);
        let commands = sc_app::Registry::standard(&build).unwrap();
        let reg = Registry::load(&crate::workspace_root()).unwrap();
        let mut missing = Vec::new();
        for (step, command) in pnr::all_step_commands() {
            let (schema, node) = step_schema(&commands, step, command);
            let mut paths = BTreeSet::new();
            array_paths(&schema, &node, step, &mut Vec::new(), &mut paths);
            for p in paths {
                if reg.lookup(&p).is_none() {
                    missing.push(format!("{p} ({command})"));
                }
            }
        }
        assert!(
            missing.is_empty(),
            "arrays without an entry in {REGISTRY_FILE}:\n{}",
            missing.join("\n")
        );
    }

    /// Whether an array element of this schema is an object with a key field, so the flattening
    /// names it (`element_names`); other arrays have no leaves of their own.
    fn is_keyed(root: &Value, node: &Value, seen: &mut Vec<String>) -> bool {
        if let Some(r) = node.get("$ref").and_then(Value::as_str) {
            let name = r.rsplit('/').next().unwrap_or(r).to_owned();
            if seen.contains(&name) {
                return false;
            }
            let Some(def) = root.get("$defs").and_then(|d| d.get(&name)) else {
                panic!("the schema has no definition {name}");
            };
            seen.push(name);
            let r = is_keyed(root, def, seen);
            seen.pop();
            return r;
        }
        let direct = node
            .get("properties")
            .and_then(Value::as_object)
            .is_some_and(|p| KEY_FIELDS.iter().any(|f| p.contains_key(*f)));
        direct
            || ["anyOf", "oneOf", "allOf"].iter().any(|k| {
                node.get(k)
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .any(|n| is_keyed(root, n, seen))
            })
    }

    /// Every number or integer leaf of a schema, as `<step>.<path>`, with the walk rules of
    /// `array_paths`. An array is walked only when its elements are keyed (the flattening skips
    /// the others); its element name is `_`.
    fn leaf_paths(
        root: &Value,
        node: &Value,
        path: &str,
        seen: &mut Vec<String>,
        out: &mut BTreeSet<String>,
    ) {
        if let Some(r) = node.get("$ref").and_then(Value::as_str) {
            let name = r.rsplit('/').next().unwrap_or(r).to_owned();
            if seen.contains(&name) {
                return;
            }
            let Some(def) = root.get("$defs").and_then(|d| d.get(&name)) else {
                panic!("the schema has no definition {name}");
            };
            seen.push(name);
            leaf_paths(root, def, path, seen, out);
            seen.pop();
            return;
        }
        for k in ["anyOf", "oneOf", "allOf"] {
            for n in node.get(k).and_then(Value::as_array).into_iter().flatten() {
                leaf_paths(root, n, path, seen, out);
            }
        }
        let is = |t: &str| match node.get("type") {
            Some(Value::String(s)) => s == t,
            Some(Value::Array(a)) => a.iter().any(|x| x == t),
            _ => false,
        };
        if is("number") || is("integer") {
            out.insert(path.to_owned());
        }
        if is("array")
            && let Some(items) = node.get("items")
            && is_keyed(root, items, &mut Vec::new())
        {
            leaf_paths(root, items, &format!("{path}._"), seen, out);
        }
        for (k, n) in node
            .get("properties")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
        {
            leaf_paths(root, n, &format!("{path}.{k}"), seen, out);
        }
        if let Some(n) = node.get("additionalProperties").filter(|n| n.is_object()) {
            leaf_paths(root, n, &format!("{path}._"), seen, out);
        }
    }

    #[test]
    fn every_number_of_a_step_output_has_an_entry() {
        let build = craft_cmd_base::BuildId::from_parts(env!("CARGO_PKG_VERSION"), None, false);
        let commands = sc_app::Registry::standard(&build).unwrap();
        let reg = Registry::load(&crate::workspace_root()).unwrap();
        let mut missing = Vec::new();
        for (step, command) in pnr::all_step_commands() {
            let (schema, node) = step_schema(&commands, step, command);
            let mut paths = BTreeSet::new();
            leaf_paths(&schema, &node, step, &mut Vec::new(), &mut paths);
            for p in paths {
                if reg.lookup(&p).is_none() {
                    missing.push(format!("{p} ({command})"));
                }
            }
        }
        assert!(
            missing.is_empty(),
            "number leaves without an entry in {REGISTRY_FILE}:\n{}",
            missing.join("\n")
        );
    }

    const STARS: &str = r#"
[[metric]]
key = "droute.violations_per_pass.*"
stage = "routing"
label = "droute: violations after pass"
unit = ""
digits = 0
better = "lower"
change = { pct = 5 }

[[metric]]
key = "groute.layers.*.vias"
stage = "routing"
label = "groute: layer vias"
unit = ""
digits = 0
better = "none"

[[metric]]
key = "io_latency.clocks.*.median_ps"
stage = "cts"
label = "io_latency: clock median latency"
unit = "ps"
digits = 1
better = "none"
"#;

    fn keys(k: &[&str]) -> Vec<String> {
        k.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn a_starred_entry_is_listed_once_per_key_of_the_rows() {
        let r = Registry::parse(STARS).unwrap();
        // Passes in string order, layers in the order of the first row.
        let k = keys(&[
            "droute.violations_per_pass.1",
            "droute.violations_per_pass.10",
            "droute.violations_per_pass.2",
            "groute.layers.zz.vias",
            "groute.layers.aa.vias",
            "groute.layers.zz.other",
        ]);
        let got: Vec<(String, String, Option<String>)> = r
            .listed(&BTreeSet::new(), &k)
            .unwrap()
            .into_iter()
            .map(|m| (m.key, m.label, m.stage))
            .collect();
        let want = |k: &str, l: &str, s: &str| (k.to_owned(), l.to_owned(), Some(s.to_owned()));
        assert_eq!(
            got,
            [
                want(
                    "droute.violations_per_pass.1",
                    "droute: violations after pass (1)",
                    "routing"
                ),
                want(
                    "droute.violations_per_pass.2",
                    "droute: violations after pass (2)",
                    "routing"
                ),
                want(
                    "droute.violations_per_pass.10",
                    "droute: violations after pass (10)",
                    "routing"
                ),
                want(
                    "groute.layers.zz.vias",
                    "groute: layer vias (zz)",
                    "routing"
                ),
                want(
                    "groute.layers.aa.vias",
                    "groute: layer vias (aa)",
                    "routing"
                ),
            ]
        );
    }

    #[test]
    fn a_dotted_name_matches_a_star_in_the_middle() {
        let r = Registry::parse(STARS).unwrap();
        let m = r
            .flatten(
                &outs(json!({"io_latency": {"clocks": [
                    {"clock": "clk.core", "median_ps": 12.5},
                    {"clock": "clk", "median_ps": 7.0}
                ]}})),
                &[],
                0,
            )
            .unwrap();
        assert_eq!(m["io_latency.clocks.clk.core.median_ps"], 12.5);
        assert_eq!(m["io_latency.clocks.clk.median_ps"], 7.0);
        let k: Vec<String> = m.keys().cloned().collect();
        let got: Vec<String> = r
            .listed(&BTreeSet::new(), &k)
            .unwrap()
            .into_iter()
            .map(|m| m.label)
            .collect();
        assert_eq!(
            got,
            [
                "io_latency: clock median latency (clk.core)",
                "io_latency: clock median latency (clk)"
            ]
        );
    }

    #[test]
    fn the_keys_of_a_row_keep_the_order_of_the_output() {
        let r = Registry::parse(STARS).unwrap();
        let (m, order) = r
            .flatten_ordered(
                &outs(json!({"groute": {"layers": [
                    {"layer": "zz", "vias": 1},
                    {"layer": "aa", "vias": 2}
                ]}})),
                &[],
                0,
            )
            .unwrap();
        assert_eq!(m.len(), 2);
        assert_eq!(order, ["groute.layers.zz.vias", "groute.layers.aa.vias"]);
    }
}
