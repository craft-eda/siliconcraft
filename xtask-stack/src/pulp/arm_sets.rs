//! The `--set` list of a `--search-from` arm.
//!
//! The hash of a step holds the knobs of the namespaces its command declares, so a `--set` that
//! a step before the freeze declares changes that step's hash and with it the hash of the
//! checkpoint the arm resumes from (`APP0602`). An arm sorts every `--set` that the freeze did not
//! have:
//!
//! - No step before the freeze can read the knob: it stays a `--set`.
//! - Only steps that run phases which never read it can (a table below names those): it becomes a
//!   step knob of the steps from the first search step on, which can read it. The steps before
//!   keep the hash of the freeze, and the knob has its value from the first step after it.
//! - Any other case is an error naming the knob and the step: the checkpoint was made with the
//!   other value, and the arm cannot take it back.
//!
//! A `--set` the freeze had stays a `--set`; one the freeze had and the arm lacks is an error.

use anyhow::{Context, Result, bail};
use sc_app::Registry;
use sc_app::flow::Flow;

/// Knob namespaces that only some phases of `optimize` and the passes of `pass.run` read: the
/// phases that read them. A step of `optimize` that runs none of these phases and a step of
/// another command (which declare the namespace `opt`, and with it these, for the knobs of their
/// own) do not read the knobs of the namespace. The phase `setup` and `hold` read `opt.repair_timing`
/// (`OptRepairTimingKnobs` has no other reader), the phase `rebuffer` reads `opt.rebuffer`.
const PHASE_READERS: [(&str, &[&str]); 2] = [
    ("opt.repair_timing", &["setup", "hold"]),
    ("opt.rebuffer", &["rebuffer"]),
];

/// The phases `optimize` runs when a step gives none (the preset of its stage).
const DEFAULT_PHASES: [&str; 2] = ["design_rules", "setup"];

/// A knob a step of the flow takes from the arm.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct StepKnob {
    /// The step path.
    pub step: String,
    /// The knob name.
    pub name: String,
    /// The value.
    pub value: toml::Value,
}

/// The `--set` list of an arm, sorted.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct ArmSets {
    /// The `--set` texts that become step knobs.
    pub moved: Vec<String>,
    /// The step knobs.
    pub knobs: Vec<StepKnob>,
}

/// The phases the step of `optimize` runs.
fn phases_of(step: &sc_app::flow::Step) -> Vec<String> {
    match step.params.get("phases").and_then(|p| p.as_array()) {
        Some(list) => list
            .iter()
            .filter_map(|p| p.as_str().map(str::to_owned))
            .collect(),
        None => DEFAULT_PHASES.iter().map(|p| (*p).to_owned()).collect(),
    }
}

/// Why the frozen `step` cannot be left with the old value of the knob `name`, or none when it
/// does not read it.
fn frozen_read(step: &sc_app::flow::Step, name: &str) -> Option<String> {
    let Some((ns, readers)) = PHASE_READERS
        .iter()
        .find(|(ns, _)| sc_api::knob::in_namespace(name, ns))
    else {
        return Some(format!("its command `{}` declares the knob", step.command));
    };
    if step.command == "optimize" {
        return phases_of(step)
            .iter()
            .find(|p| readers.contains(&p.as_str()))
            .map(|p| format!("its phase `{p}` reads the namespace `{ns}`"));
    }
    // The other commands declare `opt` for its own knobs, which holds these namespaces too, but
    // read them only through the passes of a pipeline (`pass.run`).
    step.command.starts_with("pass.").then(|| {
        format!(
            "its command `{}` runs passes that read `{ns}`",
            step.command
        )
    })
}

/// Sorts the `--set` list `sets` of an arm that resumes from step number `start` of `flow`.
/// `frozen` is the list the freeze was made with, `is_timing` tells the sets that the flow gives
/// to a step before the freeze as knobs (`place.timing.*`).
///
/// # Errors
/// A `--set` that the freeze did not have and a step before the freeze reads, a `--set` of the
/// freeze that the arm lacks, a knob that no step from the first search step on reads, a `--set`
/// that is no knob value.
pub(crate) fn classify(
    reg: &Registry,
    flow: &Flow,
    start: usize,
    sets: &[String],
    frozen: &[String],
    is_timing: fn(&str) -> bool,
) -> Result<ArmSets> {
    if let Some(lost) = frozen.iter().find(|f| !sets.contains(f)) {
        bail!(
            "the freeze was made with `--set {lost}`: give it to the arm too, the checkpoint holds its result"
        );
    }
    let mut out = ArmSets::default();
    for x in sets {
        if frozen.contains(x) || super::scan::is_switch(x) || x.starts_with("run.threads=") {
            continue;
        }
        let (name, _) = x
            .split_once('=')
            .with_context(|| format!("`--set {x}` has no value"))?;
        let name = name.trim();
        if is_timing(x) {
            bail!(
                "`--set {name}`: the step `global`, before the freeze, takes it as a knob; give it to --freeze-search"
            );
        }
        let readers = sc_app::resolve::readers(reg, flow, name);
        let (before, after): (Vec<usize>, Vec<usize>) = readers.iter().partition(|&&i| i < start);
        if before.is_empty() {
            continue;
        }
        for &i in &before {
            let step = &flow.steps[i];
            if let Some(why) = frozen_read(step, name) {
                bail!(
                    "`--set {name}`: the step `{}`, before the freeze, reads it ({why}), so the frozen checkpoint holds its result; give it to --freeze-search",
                    step.path.as_str()
                );
            }
        }
        if after.is_empty() {
            bail!("`--set {name}`: no step from the first search step on reads it");
        }
        let (n, kv) = sc_cmd_base::parse_set(x).map_err(|d| anyhow::anyhow!("{}", d.message))?;
        let value = toml::Value::try_from(&kv)?;
        out.moved.push(x.clone());
        for &i in &after {
            out.knobs.push(StepKnob {
                step: flow.steps[i].path.as_str().to_owned(),
                name: n.clone(),
                value: value.clone(),
            });
        }
    }
    Ok(out)
}

/// The flow text `text` with the step knobs added to the knob tables of their steps.
///
/// # Errors
/// The text is no flow, or a knob of the arm is set twice on a step.
pub(crate) fn with_step_knobs(text: &str, knobs: &[StepKnob]) -> Result<String> {
    let mut table: toml::Table = toml::from_str(text).context("the flow")?;
    let steps = table
        .get_mut("step")
        .and_then(toml::Value::as_array_mut)
        .context("the flow has no steps")?;
    for step in steps {
        let step = step.as_table_mut().context("a step is not a table")?;
        let path = step
            .get("path")
            .and_then(toml::Value::as_str)
            .unwrap_or("")
            .to_owned();
        for k in knobs.iter().filter(|k| k.step == path) {
            let table = step
                .entry("knobs")
                .or_insert_with(|| toml::Value::Table(toml::Table::new()))
                .as_table_mut()
                .context("`knobs` of a step is not a table")?;
            table.insert(k.name.clone(), k.value.clone());
        }
    }
    toml::to_string(&table).context("the flow")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reg() -> Registry {
        Registry::standard(&sc_cmd_base::BuildId::from_parts("0", None, false)).unwrap()
    }

    /// A frozen step that runs `unbuffer`, the first search step and a later setup step.
    fn flow(reg: &Registry) -> Flow {
        let text = r#"
[[step]]
path = "lower"
command = "synthesize"
params = { stage = "lower" }
[[step]]
path = "unbuffer"
command = "optimize"
params = { phases = ["unbuffer"] }
[[step]]
path = "drc_coarse"
command = "optimize"
params = { phases = ["design_rules"] }
[[step]]
path = "rebuffer_coarse"
command = "optimize"
params = { phases = ["rebuffer"] }
[[step]]
path = "timing_gp"
command = "optimize"
params = { phases = ["setup"] }
"#;
        Flow::parse(text, "flow.toml", reg).unwrap()
    }

    fn timing(x: &str) -> bool {
        x.starts_with("place.timing.")
    }

    fn sets(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    /// The case of the arms of the search measurement: the knob of the setup phase is declared
    /// by the frozen steps of `optimize`, but none of them runs the phase.
    #[test]
    fn a_knob_the_frozen_phases_do_not_read_becomes_a_knob_of_the_later_steps() {
        let r = reg();
        let f = flow(&r);
        let name = "opt.repair_timing.setup_margin";
        // The registry says the frozen steps hold it in their hash: this is the APP0602 case.
        assert_eq!(sc_app::resolve::readers(&r, &f, name), vec![0, 1, 2, 3, 4]);
        let got = classify(&r, &f, 3, &sets(&[&format!("{name}=1")]), &[], timing).unwrap();
        assert_eq!(got.moved, vec![format!("{name}=1")]);
        let steps: Vec<&str> = got.knobs.iter().map(|k| k.step.as_str()).collect();
        assert_eq!(steps, vec!["rebuffer_coarse", "timing_gp"]);
        assert_eq!(got.knobs[0].value, toml::Value::Integer(1));
    }

    #[test]
    fn a_knob_a_frozen_phase_reads_is_refused_with_its_step() {
        let r = reg();
        let f = flow(&r);
        for name in [
            "opt.buffer.dp_sinks",
            "opt.repair_design.max_wire_length_um",
        ] {
            let e = classify(&r, &f, 3, &sets(&[&format!("{name}=3")]), &[], timing)
                .unwrap_err()
                .to_string();
            assert!(e.contains(&format!("`--set {name}`")), "{e}");
            assert!(e.contains("the step `lower`"), "{e}");
        }
        // The whole freeze of the arm runs the phase `setup` before the search: refused.
        let mut g = flow(&r);
        g.steps[1].params = serde_json::json!({"phases": ["setup"]});
        let e = classify(
            &r,
            &g,
            3,
            &sets(&["opt.repair_timing.setup_margin=1"]),
            &[],
            timing,
        )
        .unwrap_err()
        .to_string();
        assert!(
            e.contains("`unbuffer`") && e.contains("phase `setup`"),
            "{e}"
        );
    }

    #[test]
    fn the_sets_of_the_freeze_stay_and_a_missing_one_is_refused() {
        let r = reg();
        let f = flow(&r);
        let frozen = sets(&["opt.buffer.dp_sinks=3"]);
        let got = classify(&r, &f, 3, &frozen, &frozen, timing).unwrap();
        assert_eq!(got, ArmSets::default());
        let e = classify(&r, &f, 3, &[], &frozen, timing)
            .unwrap_err()
            .to_string();
        assert!(e.contains("`--set opt.buffer.dp_sinks=3`"), "{e}");
    }

    #[test]
    fn a_timing_set_is_a_knob_of_a_frozen_step() {
        let r = reg();
        let f = flow(&r);
        let e = classify(&r, &f, 3, &sets(&["place.timing.x=1"]), &[], timing)
            .unwrap_err()
            .to_string();
        assert!(e.contains("`global`"), "{e}");
    }

    #[test]
    fn step_knobs_join_the_knob_table_of_their_step() {
        let text = "[[step]]\npath = \"a\"\ncommand = \"x\"\nknobs = { \"k.a\" = 1 }\n[[step]]\npath = \"b\"\ncommand = \"x\"\n";
        let add = [
            StepKnob {
                step: "a".into(),
                name: "k.b".into(),
                value: toml::Value::Float(0.5),
            },
            StepKnob {
                step: "b".into(),
                name: "k.b".into(),
                value: toml::Value::Float(0.5),
            },
        ];
        let out = with_step_knobs(text, &add).unwrap();
        let t: toml::Table = toml::from_str(&out).unwrap();
        let steps = t["step"].as_array().unwrap();
        assert_eq!(steps[0]["knobs"]["k.a"].as_integer(), Some(1));
        assert_eq!(steps[0]["knobs"]["k.b"].as_float(), Some(0.5));
        assert_eq!(steps[1]["knobs"]["k.b"].as_float(), Some(0.5));
    }
}
