//! The `pipeline` key of a flow step: the check of its text against the registry, its canonical
//! form, the plan a command runs and the checks that need the knob values of the step.
//!
//! The text is read by `craft_pass::Pipeline`. This module knows the passes of the commands
//! (`passes.rs`), so it can say whether a pass exists, whether the command of the step runs it
//! and whether each option fits its knob. A step without the key runs the default pipeline of
//! its command and is hashed as before.

use craft_api::diag::{Code, Diagnostic};
use craft_api::fact::FrameFacts;
use craft_api::knob::{KnobValue, KnobValues};
use craft_api::pipeline::{PassPlan, PipelinePlan};
use craft_pass::{Derived, IrKind, Item, PassMeta, Pipeline, Units, walk};

use crate::codes;
use crate::passes::pipelines;
use crate::registry::Registry;

/// The passes of `command` in the order it runs them, over all of its stages, if it runs any.
/// A command that changes the IR (`synthesize`) lists passes of several IRs; its pipeline text
/// has one segment for each IR, and the pass that hands the IR over ends its segment.
pub(crate) fn hosted(command: &str) -> Option<Vec<&'static PassMeta>> {
    let passes: Vec<&'static PassMeta> = pipelines()
        .filter(|p| p.command == command)
        .flat_map(|p| p.passes.iter())
        .collect();
    (!passes.is_empty()).then_some(passes)
}

/// The meta of the pass called `name`, whichever command runs it.
fn pass_meta(name: &str) -> Option<&'static PassMeta> {
    pipelines()
        .flat_map(|p| p.passes.iter())
        .find(|m| m.name == name)
}

/// The IR a command starts on: that of the first pass of its default pipeline.
fn command_ir(host: &[&'static PassMeta]) -> IrKind {
    host.first().map_or(IrKind::Bit, |p| p.ir)
}

/// Whether the default pipeline of `command` for `params` leaves out the pass `name`: the pass
/// `scan` of `synthesize` runs only with the param `scan` on, `logical_trees` with `buffering` `logical`
/// and `buffer_trial` with `buffering` `full` (the default).
fn left_out_by_default(command: &str, name: &str, params: &serde_json::Value) -> bool {
    if command != "synthesize" {
        return false;
    }
    let buffering = params
        .get("buffering")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("full");
    match name {
        "scan" => !params
            .get("scan")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false),
        "logical_trees" => buffering != "logical",
        "buffer_trial" => buffering != "full",
        _ => false,
    }
}

/// The canonical text of the default pipeline of `command` for the `params` of its step: the
/// passes in order with the options of the default pipeline, one segment for each run of passes on one IR.
pub(crate) fn default_text(command: &str, params: &serde_json::Value) -> Option<String> {
    hosted(command)?;
    // Each entry with the options its pipeline gives it.
    let host: Vec<(&'static PassMeta, Vec<(String, KnobValue)>)> = pipelines()
        .filter(|p| p.command == command)
        .flat_map(|p| {
            p.passes.iter().enumerate().map(move |(i, m)| {
                let options = p
                    .default_specs(i)
                    .into_iter()
                    .map(|(n, v)| (n.to_owned(), v))
                    .collect();
                (m, options)
            })
        })
        .filter(|(m, _)| !m.gate_off_by_default && !left_out_by_default(command, m.name, params))
        .collect();
    let spec = |p: &PassMeta, options: &[(String, KnobValue)]| {
        Item::Pass(craft_pass::PassSpec {
            name: p.name.to_owned(),
            options: options.to_vec(),
            column: 0,
        })
    };
    let mut segments: Vec<(IrKind, Vec<Item>)> = Vec::new();
    for (p, options) in &host {
        match segments.last_mut() {
            Some((ir, items)) if *ir == p.ir => items.push(spec(p, options)),
            _ => segments.push((p.ir, vec![spec(p, options)])),
        }
    }
    let mut segments = segments.into_iter();
    let (anchor, items) = segments.next()?;
    Some(
        Pipeline {
            anchor,
            items,
            next: segments
                .map(|(anchor, items)| craft_pass::Segment {
                    anchor,
                    items,
                    column: 0,
                })
                .collect(),
        }
        .canonical(),
    )
}

/// A pipeline checked against its command: the passes exist, are run by the command and fit
/// their options, whose values are the checked values of their knobs.
#[derive(Debug, Clone)]
pub(crate) struct Checked {
    command: String,
    pipeline: Pipeline,
    /// The metas of the passes in the order they run.
    metas: Vec<&'static PassMeta>,
}

fn err(code: Code, step: &str, message: String) -> Diagnostic {
    let d = Diagnostic::new(code, message);
    if step.is_empty() {
        d
    } else {
        d.with_step(Some(step.to_owned()))
    }
}

/// The pipeline of `text` for `command`, the passes the command hosts and the IR the command
/// starts on: the pipeline parses and is anchored on that IR.
fn parse_anchored(
    step: &str,
    command: &str,
    text: &str,
) -> Result<(Vec<&'static PassMeta>, Pipeline, IrKind), Diagnostic> {
    let Some(host) = hosted(command) else {
        return Err(err(
            codes::PIPELINE_NONE,
            step,
            format!("step `{step}` has a `pipeline` key, but command `{command}` runs no pipeline"),
        ));
    };
    let pipeline = Pipeline::parse(text).map_err(|e| {
        err(
            codes::PIPELINE_SYNTAX,
            step,
            format!(
                "pipeline of step `{step}`, column {}: {}",
                e.column, e.message
            ),
        )
    })?;
    let ir = command_ir(&host);
    if pipeline.anchor != ir {
        return Err(err(
            codes::PIPELINE_ANCHOR,
            step,
            format!(
                "pipeline of step `{step}` is anchored on `{}`, but command `{command}` works on `{}`",
                pipeline.anchor.anchor(),
                ir.anchor()
            ),
        ));
    }
    Ok((host, pipeline, ir))
}

/// Checks the `pipeline` text of a step that runs `command`. `step` names the step in the
/// messages (empty for none).
///
/// # Errors
/// `APP0109` to `APP0119`, `APP0124` to `APP0126`, and `API0004` for a value that does not fit the knob
/// of an option.
pub(crate) fn check(
    reg: &Registry,
    step: &str,
    command: &str,
    text: &str,
) -> Result<Checked, Diagnostic> {
    let (host, mut pipeline, ir) = parse_anchored(step, command, text)?;
    let mut metas = Vec::new();
    // The IR the pipeline is on: each segment starts on the IR that the one before handed over.
    let mut at = ir;
    let segments = 1 + pipeline.next.len();
    for k in 0..segments {
        let (anchor, list, column) = if k == 0 {
            (pipeline.anchor, &mut pipeline.items, 1)
        } else {
            let seg = &mut pipeline.next[k - 1];
            (seg.anchor, &mut seg.items, seg.column)
        };
        if anchor != at {
            return Err(err(
                codes::PIPELINE_SEGMENT,
                step,
                format!(
                    "pipeline of step `{step}`, column {column}: the segment is anchored on `{}`, but the pipeline is on `{}` there",
                    anchor.anchor(),
                    at.anchor()
                ),
            ));
        }
        let first = metas.len();
        items(
            reg,
            step,
            command,
            &host,
            list,
            Place {
                nested: false,
                ir: anchor,
            },
            &mut metas,
        )?;
        let segment = &metas[first..];
        if let Some(i) = segment.iter().position(|m| m.produces.is_some())
            && i + 1 != segment.len()
        {
            return Err(err(
                codes::PIPELINE_HANDOVER,
                step,
                format!(
                    "pipeline of step `{step}`: pass `{}` hands the `{}` IR over, so it ends its segment",
                    segment[i].name,
                    segment[i].ir_after().anchor()
                ),
            ));
        }
        at = segment.last().map_or(anchor, |m| m.ir_after());
    }
    if let Some(d) = check_twice(step, &metas) {
        return Err(d);
    }
    for (i, m) in metas.iter().enumerate() {
        for a in m.after {
            if metas[i + 1..].iter().any(|o| o.name == *a) {
                return Err(err(
                    codes::PIPELINE_AFTER,
                    step,
                    format!(
                        "pipeline of step `{step}` runs pass `{}` before `{a}`, which it consumes",
                        m.name
                    ),
                ));
            }
        }
    }
    // A pass that changes the IR cannot be skipped: what follows it needs the IR it makes.
    if let Some(m) = host
        .iter()
        .find(|m| m.produces.is_some() && !metas.iter().any(|n| n.name == m.name))
    {
        return Err(err(
            codes::PIPELINE_HANDOVER_OMITTED,
            step,
            format!(
                "pipeline of step `{step}` leaves out pass `{}`, which hands the `{}` IR over and cannot be skipped",
                m.name,
                m.ir_after().anchor()
            ),
        ));
    }
    let checked = Checked {
        command: command.to_owned(),
        pipeline,
        metas,
    };
    if let Some(meta) = reg
        .command(command)
        .map(craft_api::command::ErasedCommand::meta)
        && let Some(d) = checked.fact_order(step, &meta.prologue, &meta.epilogue)
    {
        return Err(d);
    }
    Ok(checked)
}

/// Where a list stands: in a nest or not, and the IR of its segment.
#[derive(Clone, Copy)]
struct Place {
    nested: bool,
    ir: IrKind,
}

#[allow(
    clippy::too_many_lines,
    reason = "one check for each case of a pass in the list"
)]
fn items(
    reg: &Registry,
    step: &str,
    command: &str,
    host: &[&'static PassMeta],
    list: &mut [Item],
    place: Place,
    metas: &mut Vec<&'static PassMeta>,
) -> Result<(), Diagnostic> {
    let Place { nested, ir } = place;
    for item in list {
        match item {
            Item::Nest(n) => {
                if !ir.unit_kinds().contains(&n.unit.as_str()) {
                    return Err(err(
                        codes::PIPELINE_UNIT,
                        step,
                        format!(
                            "pipeline of step `{step}`, column {}: the `{}` IR has no unit kind `{}`; it has {}",
                            n.column,
                            ir.anchor(),
                            n.unit,
                            ir.unit_kinds().join(", ")
                        ),
                    ));
                }
                items(
                    reg,
                    step,
                    command,
                    host,
                    &mut n.items,
                    Place { nested: true, ir },
                    metas,
                )?;
            }
            Item::Pass(p) => {
                let Some(meta) = pass_meta(&p.name) else {
                    return Err(err(
                        codes::PIPELINE_PASS_UNKNOWN,
                        step,
                        format!(
                            "pipeline of step `{step}`, column {}: `{}` is not a pass",
                            p.column, p.name
                        ),
                    ));
                };
                if meta.ir != ir {
                    return Err(err(
                        codes::PIPELINE_PASS_IR,
                        step,
                        format!(
                            "pipeline of step `{step}`, column {}: pass `{}` works on the `{}` IR, not on `{}`",
                            p.column,
                            meta.name,
                            meta.ir.anchor(),
                            ir.anchor()
                        ),
                    ));
                }
                if !host.iter().any(|m| m.name == meta.name) {
                    let have: Vec<&str> = host.iter().map(|m| m.name).collect();
                    return Err(err(
                        codes::PIPELINE_NOT_HOSTED,
                        step,
                        format!(
                            "pipeline of step `{step}`, column {}: command `{command}` does not run pass `{}`; it runs {}",
                            p.column,
                            meta.name,
                            have.join(", ")
                        ),
                    ));
                }
                if nested && meta.units == Units::Whole {
                    return Err(err(
                        codes::PIPELINE_NEST,
                        step,
                        format!(
                            "pipeline of step `{step}`, column {}: pass `{}` works on the whole subject and cannot run in a nest",
                            p.column, meta.name
                        ),
                    ));
                }
                for (name, value) in &mut p.options {
                    let Some((_, knob)) = meta.options.iter().find(|(o, _)| o == name) else {
                        let have: Vec<&str> = meta.options.iter().map(|(o, _)| *o).collect();
                        return Err(err(
                            codes::PIPELINE_OPTION,
                            step,
                            format!(
                                "pipeline of step `{step}`: pass `{}` has no option `{name}`; it has {}",
                                meta.name,
                                if have.is_empty() {
                                    "none".to_owned()
                                } else {
                                    have.join(", ")
                                }
                            ),
                        ));
                    };
                    let Some(def) = reg.knob(knob) else {
                        return Err(err(
                            codes::PASS_OPTION_KNOB,
                            step,
                            format!(
                                "option `{name}` of pass `{}` sets unknown knob `{knob}`",
                                meta.name
                            ),
                        ));
                    };
                    *value = def
                        .check(value)
                        .map_err(|d| d.with_step((!step.is_empty()).then(|| step.to_owned())))?;
                }
                metas.push(meta);
            }
        }
    }
    Ok(())
}

impl Checked {
    /// The canonical text of the pipeline.
    pub(crate) fn canonical(&self) -> String {
        self.pipeline.canonical()
    }

    /// The knob namespaces of the passes, which the step reads besides those of its command.
    pub(crate) fn namespaces(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.metas.iter().flat_map(|m| m.knobs.iter().copied())
    }

    /// The knobs that pass options set, by full name.
    pub(crate) fn option_knobs(&self) -> Vec<&'static str> {
        let mut out = Vec::new();
        for (m, p) in self.metas.iter().zip(self.pipeline.passes()) {
            for (name, _) in &p.options {
                if let Some((_, knob)) = m.options.iter().find(|(o, _)| o == name) {
                    out.push(*knob);
                }
            }
        }
        out
    }

    /// The plan a command runs: the passes in order with the checked options by knob name. The
    /// options of an entry are those written on it, so a pass named twice has two entries.
    pub(crate) fn plan(&self) -> PipelinePlan {
        plan_of(&self.metas, &self.pipeline.passes())
    }

    /// True when the command runs its passes in stages with steps between them (`synthesize`).
    /// The walk over the passes cannot see those steps, so the contract of such a command is its
    /// own and each stage is checked against its own contract in `Registry::finish`.
    pub(crate) fn staged(&self) -> bool {
        pipelines().any(|p| p.command == self.command && !p.stage.is_empty())
    }

    /// The facts of the step command: the walk over its prologue, the passes and its epilogue.
    pub(crate) fn facts(&self, prologue: &FrameFacts, epilogue: &FrameFacts) -> Derived {
        let mut parts = vec![*prologue];
        parts.extend(self.metas.iter().map(|m| m.facts));
        parts.push(*epilogue);
        walk(&parts)
    }

    /// The stages of a staged command, each with the names of its passes.
    fn stages(&self) -> impl Iterator<Item = &'static [PassMeta]> + '_ {
        pipelines()
            .filter(|p| p.command == self.command && !p.stage.is_empty())
            .map(|p| p.passes)
    }

    /// `APP0124` when a pass needs a fact that an earlier part of the step broke. A staged
    /// command has steps between its stages, which the walk cannot see, so the walk runs over
    /// the passes of each stage on their own.
    pub(crate) fn fact_order(
        &self,
        step: &str,
        prologue: &FrameFacts,
        epilogue: &FrameFacts,
    ) -> Option<Diagnostic> {
        if self.staged() {
            return self.stages().find_map(|passes| {
                let parts: Vec<FrameFacts> = self
                    .metas
                    .iter()
                    .filter(|m| passes.iter().any(|p| p.name == m.name))
                    .map(|m| m.facts)
                    .collect();
                walk(&parts).unsatisfiable.iter().next().map(|f| {
                    err(
                        codes::PIPELINE_FACTS,
                        step,
                        format!(
                            "pipeline of step `{step}` needs fact `{}` after an earlier pass broke it",
                            f.name()
                        ),
                    )
                })
            });
        }
        let got = self.facts(prologue, epilogue);
        got.unsatisfiable.iter().next().map(|f| {
            err(
                codes::PIPELINE_FACTS,
                step,
                format!(
                    "pipeline of step `{step}` needs fact `{}` after an earlier pass broke it",
                    f.name()
                ),
            )
        })
    }

    /// Checks the passes of the pipeline against the enable knobs of the step: a pass whose
    /// knob is off must not be named, and a pass whose knob is on must be.
    ///
    /// # Errors
    /// `APP0120` and `APP0121`.
    pub(crate) fn check_gates(&self, step: &str, values: &KnobValues) -> Result<(), Diagnostic> {
        let Some(host) = hosted(&self.command) else {
            return Ok(());
        };
        for m in &host {
            let Some(gate) = m.gate else { continue };
            let on = matches!(values.get(gate), Some(KnobValue::Bool(true)));
            let named = self.metas.iter().any(|n| n.name == m.name);
            if named && !on {
                return Err(err(
                    codes::PIPELINE_GATE_OFF,
                    step,
                    format!(
                        "pipeline of step `{step}` names pass `{}`, but knob `{gate}` is off for the step",
                        m.name
                    ),
                ));
            }
            if !named && on {
                return Err(err(
                    codes::PIPELINE_GATE_ON,
                    step,
                    format!(
                        "pipeline of step `{step}` leaves out pass `{}`, but knob `{gate}` is on for the step",
                        m.name
                    ),
                ));
            }
        }
        Ok(())
    }
}

/// The plan of passes `metas` with the options written on each entry, by position: entry `i`
/// carries the options of `specs[i]` as knobs (the pass option table), sorted by knob name.
pub(crate) fn plan_of(
    metas: &[&'static PassMeta],
    specs: &[&craft_pass::PassSpec],
) -> PipelinePlan {
    let mut passes = Vec::new();
    for (m, p) in metas.iter().zip(specs) {
        let options = m.knob_options(p.options.iter().map(|(n, v)| (n.as_str(), v.clone())));
        passes.push(PassPlan {
            name: m.name.to_owned(),
            options,
            defaults: Vec::new(),
        });
    }
    PipelinePlan { passes }
}

/// `APP0118` when a pass that is not repeatable is named twice.
fn check_twice(step: &str, metas: &[&'static PassMeta]) -> Option<Diagnostic> {
    metas.iter().enumerate().find_map(|(i, m)| {
        (!m.repeatable && metas[..i].iter().any(|o| o.name == m.name)).then(|| {
            err(
                codes::PIPELINE_TWICE,
                step,
                format!("pipeline of step `{step}` names pass `{}` twice", m.name),
            )
        })
    })
}

#[cfg(test)]
mod tests;
