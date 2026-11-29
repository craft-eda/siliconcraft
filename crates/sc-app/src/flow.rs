//! Flow files: an ordered list of steps in TOML.
//!
//! A flow is a tree. Each step works on the output of one earlier step: the previous one,
//! or the one named by `after`. File order is therefore a valid run order.
//!
//! A disabled step is skipped, and its children take the input of the disabled step
//! (pass-through). [`Flow::select`] still includes disabled steps.

use std::collections::BTreeMap;

use sc_api::diag::{Diagnostic, Location};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::codes;
use crate::registry::Registry;

fn default_true() -> bool {
    true
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde passes a reference"
)]
fn is_true(b: &bool) -> bool {
    *b
}

/// The flow file as written.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FlowFile {
    /// Knob values for the whole flow.
    #[serde(default, skip_serializing_if = "toml::Table::is_empty")]
    #[schemars(with = "serde_json::Map<String, serde_json::Value>")]
    pub knobs: toml::Table,
    /// The steps, in run order.
    #[serde(default, rename = "step")]
    pub steps: Vec<StepDef>,
}

/// One step as written.
///
/// A disabled step (`enabled = false`) is skipped, and its children take the input of the
/// disabled step (pass-through).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StepDef {
    /// The step path, which names its directory in the run directory.
    pub path: String,
    /// The command to run.
    pub command: String,
    /// Parameters of the command. TOML dates, times and non-finite floats are not allowed.
    #[serde(default, skip_serializing_if = "toml::Table::is_empty")]
    #[schemars(with = "serde_json::Map<String, serde_json::Value>")]
    pub params: toml::Table,
    /// Knob values for this step.
    #[serde(default, skip_serializing_if = "toml::Table::is_empty")]
    #[schemars(with = "serde_json::Map<String, serde_json::Value>")]
    pub knobs: toml::Table,
    /// The passes the command runs in this step, as text: an anchor and a list of passes with
    /// options, such as `bit(clock_gating{min_width=2})`. Only commands with a default pipeline
    /// take it (`sc help <command>` shows it). Absent, the command runs its default pipeline.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pipeline: Option<String>,
    /// False skips the step but keeps it in the tree. Its children take its input.
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub enabled: bool,
    /// The earlier step whose output this step works on. Default: the previous step.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
    /// Hooks that run before the step.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pre: Vec<HookDef>,
    /// Hooks that run after the step.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub post: Vec<HookDef>,
}

/// A hook as written: either `command` (with optional `params`) or `python`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HookDef {
    /// The command to run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// Parameters of the command. Only with `command`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<serde_json::Map<String, serde_json::Value>>")]
    pub params: Option<toml::Table>,
    /// Python code. Not with `command`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub python: Option<String>,
}

impl HookDef {
    /// Checks the shape of the hook: exactly one of `command` and `python`, and `params`
    /// only with `command`. `step` names the step in messages.
    fn check(&self, step: &str, file: &str) -> Result<Hook, Diagnostic> {
        let bad = |why: &str| {
            Err(Diagnostic::new(
                codes::FLOW_READ,
                format!("cannot read flow file {file}: a hook of step `{step}` {why}"),
            )
            .with_step(Some(step.to_owned())))
        };
        match (&self.command, &self.python, &self.params) {
            (Some(_), Some(_), _) => bad("sets both `command` and `python`; set one"),
            (None, None, _) => bad("sets neither `command` nor `python`; set one"),
            (None, Some(_), Some(_)) => {
                bad("sets `params` with `python`; `params` needs `command`")
            }
            (Some(c), None, p) => Ok(Hook::Command {
                command: c.clone(),
                params: match p {
                    Some(t) => table_to_json(t, step, file)?,
                    None => Map::new(),
                },
            }),
            (None, Some(py), None) => Ok(Hook::Python { python: py.clone() }),
        }
    }

    fn from_hook(h: &Hook, step: &str) -> Result<HookDef, Diagnostic> {
        Ok(match h {
            Hook::Command { command, params } => HookDef {
                command: Some(command.clone()),
                params: if params.is_empty() {
                    None
                } else {
                    Some(map_to_toml(params, step)?)
                },
                python: None,
            },
            Hook::Python { python } => HookDef {
                command: None,
                params: None,
                python: Some(python.clone()),
            },
        })
    }
}

/// A checked hook.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Hook {
    /// Runs a registered command.
    Command {
        /// The command to run.
        command: String,
        /// Parameters of the command.
        params: Map<String, Value>,
    },
    /// Runs Python code.
    Python {
        /// The code.
        python: String,
    },
}

/// A checked step path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StepPath(String);

impl<'de> Deserialize<'de> for StepPath {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let path = String::deserialize(deserializer)?;
        Self::parse(&path).map_err(|error| serde::de::Error::custom(error.message))
    }
}

impl StepPath {
    /// Checks a step path: one or more dot-separated `[a-z][a-z0-9_]*` segments.
    ///
    /// # Errors
    /// `APP0102` if the path is not valid.
    pub fn parse(s: &str) -> Result<StepPath, Diagnostic> {
        let ok = s.split('.').all(|seg| {
            let b = seg.as_bytes();
            b.first().is_some_and(u8::is_ascii_lowercase)
                && b.iter()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'_')
        });
        if ok {
            Ok(StepPath(s.to_owned()))
        } else {
            Err(Diagnostic::new(
                codes::STEP_PATH,
                format!(
                    "step path `{s}` is not valid: use dot-separated segments of lower-case \
                         letters, digits and underscores, each starting with a letter"
                ),
            )
            .with_step(Some(s.to_owned())))
        }
    }

    /// The path as text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A checked step.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Step {
    /// The step path.
    pub path: StepPath,
    /// The command.
    pub command: String,
    /// The command parameters, a JSON object.
    pub params: Value,
    /// Knob values for this step.
    pub knobs: toml::Table,
    /// The canonical text of the `pipeline` key, checked against the command, or `None`
    /// for a step that runs the default pipeline of its command.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pipeline: Option<String>,
    /// False if the step is skipped. Its children take its input.
    pub enabled: bool,
    /// The index of the step whose output this step works on.
    pub input: Option<usize>,
    /// Hooks before the step.
    pub pre: Vec<Hook>,
    /// Hooks after the step.
    pub post: Vec<Hook>,
}

/// A checked flow.
#[derive(Debug, Clone, PartialEq)]
pub struct Flow {
    /// Knob values for the whole flow.
    pub knobs: toml::Table,
    /// The steps, in run order.
    pub steps: Vec<Step>,
}

fn step_error(code: sc_api::diag::Code, step: &str, message: String) -> Diagnostic {
    Diagnostic::new(code, message).with_step(Some(step.to_owned()))
}

/// Converts params to JSON. A date, a time or a non-finite float is an `APP0101` error.
fn table_to_json(
    t: &toml::Table,
    step: &str,
    file: &str,
) -> Result<Map<String, Value>, Diagnostic> {
    fn conv(v: &toml::Value, key: &str, step: &str, file: &str) -> Result<Value, Diagnostic> {
        let bad = |what: &str| {
            Err(step_error(
                codes::FLOW_READ,
                step,
                format!(
                    "cannot read flow file {file}: step `{step}` has {what} at param `{key}`; \
                     params take no TOML dates, times or non-finite floats"
                ),
            ))
        };
        Ok(match v {
            toml::Value::String(s) => Value::String(s.clone()),
            toml::Value::Integer(i) => Value::from(*i),
            toml::Value::Float(f) => match serde_json::Number::from_f64(*f) {
                Some(n) => Value::Number(n),
                None => return bad("a non-finite float"),
            },
            toml::Value::Boolean(b) => Value::Bool(*b),
            toml::Value::Datetime(_) => return bad("a date or time"),
            toml::Value::Array(a) => Value::Array(
                a.iter()
                    .map(|v| conv(v, key, step, file))
                    .collect::<Result<_, _>>()?,
            ),
            toml::Value::Table(t) => Value::Object(
                t.iter()
                    .map(|(k, v)| Ok((k.clone(), conv(v, k, step, file)?)))
                    .collect::<Result<_, Diagnostic>>()?,
            ),
        })
    }
    t.iter()
        .map(|(k, v)| Ok((k.clone(), conv(v, k, step, file)?)))
        .collect()
}

/// Converts params to TOML. `null` and integers beyond `i64` are `APP0106` errors.
fn map_to_toml(m: &Map<String, Value>, step: &str) -> Result<toml::Table, Diagnostic> {
    fn conv(v: &Value, key: &str, step: &str) -> Result<toml::Value, Diagnostic> {
        let bad = |why: &str| {
            Err(step_error(
                codes::FLOW_WRITE,
                step,
                format!("cannot write step `{step}` as TOML: param `{key}` {why}"),
            ))
        };
        Ok(match v {
            Value::Null => return bad("is null, and TOML has no null; omit the key instead"),
            Value::Bool(b) => toml::Value::Boolean(*b),
            Value::Number(n) => match (n.as_i64(), n.as_f64()) {
                (Some(i), _) => toml::Value::Integer(i),
                (None, Some(f)) if !n.is_u64() => toml::Value::Float(f),
                _ => return bad("is an integer TOML cannot hold"),
            },
            Value::String(s) => toml::Value::String(s.clone()),
            Value::Array(a) => toml::Value::Array(
                a.iter()
                    .map(|v| conv(v, key, step))
                    .collect::<Result<_, _>>()?,
            ),
            Value::Object(m) => toml::Value::Table(
                m.iter()
                    .map(|(k, v)| Ok((k.clone(), conv(v, k, step)?)))
                    .collect::<Result<_, Diagnostic>>()?,
            ),
        })
    }
    m.iter()
        .map(|(k, v)| Ok((k.clone(), conv(v, k, step)?)))
        .collect()
}

/// The path of the step that holds byte `at`, only if that is certain.
///
/// `toml` reports the span of a `[[step]]` entry as its header only. So the region of a
/// step runs from its header to the next step header (or the end). The region counts only
/// if it parses alone as a document with nothing but that one step, which excludes a
/// stray top-level table in it. Headers come from the parser, so a header written with
/// spaces counts and `[[step]]` inside a string does not.
fn step_at(text: &str, at: usize) -> Option<String> {
    #[derive(Deserialize)]
    struct Probe {
        #[serde(default, rename = "step")]
        steps: Vec<toml::Spanned<toml::Value>>,
    }
    let probe: Probe = toml::from_str(text).ok()?;
    let starts: Vec<usize> = probe.steps.iter().map(|s| s.span().start).collect();
    let k = starts.iter().rposition(|&st| st <= at)?;
    let end = starts.get(k + 1).copied().unwrap_or(text.len());
    if at >= end {
        return None;
    }
    let region: toml::Table = text[starts[k]..end].parse().ok()?;
    if region.len() != 1 {
        return None;
    }
    let steps = region.get("step")?.as_array()?;
    if steps.len() != 1 {
        return None;
    }
    steps[0].get("path")?.as_str().map(str::to_owned)
}

impl Flow {
    /// Reads and checks a flow file. `file` names the file in diagnostics.
    ///
    /// # Errors
    /// `APP0101` to `APP0105`.
    pub fn parse(text: &str, file: &str, reg: &Registry) -> Result<Flow, Diagnostic> {
        let def: FlowFile = toml::from_str(text).map_err(|e| {
            let mut d = Diagnostic::new(
                codes::FLOW_READ,
                format!("cannot read flow file {file}: {}", e.message()),
            );
            if let Some(r) = e.span() {
                d.step = step_at(text, r.start);
                if let Some(step) = &d.step {
                    d.message = format!("{} (in step `{step}`)", d.message);
                }
                d = d.at(Location::Span {
                    file: file.to_owned(),
                    start: u32::try_from(r.start).unwrap_or(u32::MAX),
                    end: u32::try_from(r.end).unwrap_or(u32::MAX),
                });
            }
            d
        })?;
        let mut steps: Vec<Step> = Vec::with_capacity(def.steps.len());
        let mut index: BTreeMap<String, usize> = BTreeMap::new();
        for (i, sd) in def.steps.into_iter().enumerate() {
            let path = StepPath::parse(&sd.path)?;
            let name = sd.path.as_str();
            if index.contains_key(name) {
                return Err(step_error(
                    codes::STEP_DUPLICATE,
                    name,
                    format!("step path `{name}` is used twice"),
                ));
            }
            let params = Value::Object(table_to_json(&sd.params, name, file)?);
            let pre = sd
                .pre
                .iter()
                .map(|h| h.check(name, file))
                .collect::<Result<Vec<_>, _>>()?;
            let post = sd
                .post
                .iter()
                .map(|h| h.check(name, file))
                .collect::<Result<Vec<_>, _>>()?;
            for cmd in
                std::iter::once(&sd.command).chain(pre.iter().chain(&post).filter_map(
                    |h| match h {
                        Hook::Command { command, .. } => Some(command),
                        Hook::Python { .. } => None,
                    },
                ))
            {
                if reg.command(cmd).is_none() {
                    return Err(step_error(
                        codes::STEP_COMMAND,
                        name,
                        format!(
                            "step `{name}` names the unknown command `{cmd}`{}",
                            sc_pass::names::renamed_hint(cmd)
                        ),
                    ));
                }
            }
            let pipeline = match &sd.pipeline {
                Some(text) => {
                    Some(crate::pipeline::check(reg, name, &sd.command, text)?.canonical())
                }
                None => None,
            };
            let input = match &sd.after {
                Some(after) => match index.get(after) {
                    Some(&j) => Some(j),
                    None => {
                        return Err(step_error(
                            codes::STEP_AFTER,
                            name,
                            format!(
                                "step `{name}` has `after = \"{after}\"`, which is not an earlier step"
                            ),
                        ));
                    }
                },
                None => i.checked_sub(1),
            };
            index.insert(sd.path.clone(), i);
            steps.push(Step {
                path,
                command: sd.command,
                params,
                knobs: sd.knobs,
                pipeline,
                enabled: sd.enabled,
                input,
                pre,
                post,
            });
        }
        Ok(Flow {
            knobs: def.knobs,
            steps,
        })
    }

    /// Writes the flow as TOML.
    ///
    /// # Errors
    /// `APP0106` if a param holds `null` or an integer TOML cannot hold, or if the step
    /// inputs are not a tree in file order (an input must come earlier, and only the
    /// first step may have none).
    pub fn to_toml(&self) -> Result<String, Diagnostic> {
        let mut steps = Vec::with_capacity(self.steps.len());
        for (i, st) in self.steps.iter().enumerate() {
            let name = st.path.as_str();
            let fail = |why: String| {
                step_error(
                    codes::FLOW_WRITE,
                    name,
                    format!("cannot write step `{name}` as TOML: {why}"),
                )
            };
            match st.input {
                Some(j) if j >= i => {
                    return Err(fail(format!("its input is step {j}, which is not earlier")));
                }
                None if i > 0 => {
                    return Err(fail("only the first step may have no input".to_owned()));
                }
                _ => {}
            }
            let params = match &st.params {
                Value::Object(m) => map_to_toml(m, name)?,
                other => return Err(fail(format!("params are not an object: {other}"))),
            };
            let hooks = |hs: &[Hook]| {
                hs.iter()
                    .map(|h| HookDef::from_hook(h, name))
                    .collect::<Result<Vec<_>, _>>()
            };
            let after = match st.input {
                Some(j) if Some(j) != i.checked_sub(1) => {
                    Some(self.steps[j].path.as_str().to_owned())
                }
                _ => None,
            };
            steps.push(StepDef {
                path: name.to_owned(),
                command: st.command.clone(),
                params,
                knobs: st.knobs.clone(),
                pipeline: st.pipeline.clone(),
                enabled: st.enabled,
                after,
                pre: hooks(&st.pre)?,
                post: hooks(&st.post)?,
            });
        }
        let file = FlowFile {
            knobs: self.knobs.clone(),
            steps,
        };
        toml::to_string(&file).map_err(|e| {
            Diagnostic::new(
                codes::FLOW_WRITE,
                format!("cannot write the flow as TOML: {e}"),
            )
        })
    }

    /// The indices of the steps between `from` and `to`, in file order.
    ///
    /// With `from = S`, a step is kept if it is `S` or its input chain reaches `S`.
    /// With `to = T`, a step is kept if it is `T` or on the input chain of `T`.
    /// Disabled steps are kept like any other. The runner skips them and gives their
    /// children the input of the disabled step (pass-through).
    ///
    /// # Errors
    /// `APP0107` for an unknown step, `APP0108` if `from` or `to` is given and no step is
    /// selected. A flow with no step and no selection selects nothing.
    pub fn select(&self, from: Option<&str>, to: Option<&str>) -> Result<Vec<usize>, Diagnostic> {
        let find = |flag: &str, name: &str| {
            self.steps
                .iter()
                .position(|s| s.path.as_str() == name)
                .ok_or_else(|| {
                    Diagnostic::new(
                        codes::SELECT_UNKNOWN,
                        format!("`{flag} {name}` names no step of the flow"),
                    )
                })
        };
        let from_i = from.map(|n| find("--from", n)).transpose()?;
        let to_i = to.map(|n| find("--to", n)).transpose()?;
        let mut on_chain = vec![to_i.is_none(); self.steps.len()];
        let mut cur = to_i;
        while let Some(i) = cur {
            on_chain[i] = true;
            cur = self.steps[i].input;
        }
        let kept: Vec<usize> = (0..self.steps.len())
            .filter(|&i| on_chain[i] && from_i.is_none_or(|s| self.chain(i).any(|j| j == s)))
            .collect();
        // A flow without steps and without a selection selects nothing, which is no error:
        // an interactive `sc run` starts from it.
        if kept.is_empty() && (from.is_some() || to.is_some()) {
            return Err(Diagnostic::new(
                codes::SELECT_EMPTY,
                format!(
                    "`--from {}` and `--to {}` select no step: the `--to` step does not depend on the `--from` step",
                    from.unwrap_or(""),
                    to.unwrap_or("")
                ),
            ));
        }
        Ok(kept)
    }

    /// The step `i` and the steps its input chain reaches.
    fn chain(&self, i: usize) -> impl Iterator<Item = usize> + '_ {
        std::iter::successors(Some(i), |&j| self.steps[j].input)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::BuildId;

    fn reg() -> Registry {
        Registry::standard(&BuildId::from_parts("0.0.0", None, false)).unwrap()
    }

    fn step(path: &str, after: &str) -> String {
        let after = if after.is_empty() {
            String::new()
        } else {
            format!("after = \"{after}\"\n")
        };
        format!("[[step]]\npath = \"{path}\"\ncommand = \"db.stats\"\n{after}\n")
    }

    fn code(r: Result<Flow, Diagnostic>) -> String {
        r.unwrap_err().code().as_str().to_owned()
    }

    const EXAMPLE: &str = r#"
[knobs]
"run.seed" = 7

[[step]]
path = "floorplan.init"
command = "db.stats"

[[step]]
path = "place.global"
command = "db.stats"
knobs = { "run.seed" = 9 }

[[step]]
path = "report.wl"
command = "db.stats"
after = "floorplan.init"
enabled = false
"#;

    #[test]
    fn parse_example() {
        let f = Flow::parse(EXAMPLE, "f.toml", &reg()).unwrap();
        assert_eq!(f.steps.len(), 3);
        let inputs: Vec<_> = f.steps.iter().map(|s| s.input).collect();
        assert_eq!(inputs, [None, Some(0), Some(0)]);
        assert!(f.steps[0].enabled && f.steps[1].enabled && !f.steps[2].enabled);
        assert_eq!(f.steps[2].path.as_str(), "report.wl");
        assert_eq!(f.knobs["run.seed"].as_integer(), Some(7));
    }

    #[test]
    fn toml_error_has_span() {
        let d = Flow::parse("[[step]\npath = 1", "my.toml", &reg()).unwrap_err();
        assert_eq!(d.code().as_str(), "APP0101");
        assert!(
            matches!(&d.locations[..], [Location::Span { file, .. }] if file == "my.toml"),
            "{:?}",
            d.locations
        );
    }

    #[test]
    fn unknown_field_rejected() {
        let text = "[[step]]\npath = \"a\"\ncommand = \"db.stats\"\nbogus = 1\n";
        assert_eq!(code(Flow::parse(text, "f", &reg())), "APP0101");
        assert_eq!(code(Flow::parse("[bogus]\n", "f", &reg())), "APP0101");
    }

    #[test]
    fn datetime_param_rejected() {
        let text = "[[step]]\npath = \"a\"\ncommand = \"db.stats\"\nparams = { at = 1979-05-27 }\n";
        let d = Flow::parse(text, "f", &reg()).unwrap_err();
        assert_eq!(d.code().as_str(), "APP0101");
        assert!(
            d.message.contains("step `a`") && d.message.contains("`at`"),
            "{}",
            d.message
        );
        assert_eq!(d.step.as_deref(), Some("a"));
        let hook = "[[step]]\npath = \"a\"\ncommand = \"db.stats\"\n\
                    [[step.pre]]\ncommand = \"db.stats\"\nparams = { at = 12:30:00 }\n";
        assert_eq!(code(Flow::parse(hook, "f", &reg())), "APP0101");
    }

    #[test]
    fn nonfinite_param_rejected() {
        for v in ["nan", "inf", "-inf"] {
            let text = format!(
                "[[step]]\npath = \"a\"\ncommand = \"db.stats\"\nparams = {{ x = [{{ y = {v} }}] }}\n"
            );
            let d = Flow::parse(&text, "f", &reg()).unwrap_err();
            assert_eq!(d.code().as_str(), "APP0101", "{v}");
            assert_eq!(d.step.as_deref(), Some("a"));
            assert!(d.message.contains("`y`"), "{}", d.message);
        }
    }

    #[test]
    fn unknown_hook_field_rejected() {
        let text = "[[step]]\npath = \"a\"\ncommand = \"db.stats\"\n\
                    [[step.pre]]\ncommand = \"db.stats\"\nbogus = 1\n";
        let d = Flow::parse(text, "f", &reg()).unwrap_err();
        assert_eq!(d.code().as_str(), "APP0101");
        assert_eq!(d.step.as_deref(), Some("a"));
        assert!(d.message.contains("bogus"), "{}", d.message);
    }

    #[test]
    fn hook_shape_rules() {
        let hook = |body: &str| {
            format!("[[step]]\npath = \"a\"\ncommand = \"db.stats\"\n[[step.post]]\n{body}\n")
        };
        for body in [
            "command = \"db.stats\"\npython = \"x\"",
            "",
            "python = \"x\"\nparams = { a = 1 }",
            "params = { a = 1 }",
        ] {
            let d = Flow::parse(&hook(body), "my.toml", &reg()).unwrap_err();
            assert_eq!(d.code().as_str(), "APP0101", "{body}");
            assert_eq!(d.step.as_deref(), Some("a"), "{body}");
            assert!(
                d.message.contains("step `a`") && d.message.contains("my.toml"),
                "{}",
                d.message
            );
        }
    }

    #[test]
    fn schema_error_names_step() {
        let text = format!(
            "{}{}",
            step("a", ""),
            "[[step]]\npath = \"b\"\ncommand = \"db.stats\"\nbogus = 1\n"
        );
        let d = Flow::parse(&text, "f", &reg()).unwrap_err();
        assert_eq!(d.code().as_str(), "APP0101");
        assert_eq!(d.step.as_deref(), Some("b"));
    }

    #[test]
    fn schema_error_step_only_when_certain() {
        let ab = format!("{}{}", step("a", ""), step("b", ""));
        // A stray table after the steps names no step.
        let d = Flow::parse(&format!("{ab}[bogus]\nx = 1\n"), "f", &reg()).unwrap_err();
        assert_eq!(d.code().as_str(), "APP0101");
        assert_eq!(d.step, None);
        // A header with spaces still starts a step.
        let spaced = "[[step]]\npath = \"a\"\ncommand = \"db.stats\"\n\n\
                      [[ step ]]\npath = \"b\"\ncommand = \"db.stats\"\nbogus = 1\n";
        let d = Flow::parse(spaced, "f", &reg()).unwrap_err();
        assert_eq!(d.step.as_deref(), Some("b"));
        // `[[step]]` inside a multi-line string is not a header.
        let text = "[[step]]\npath = \"a\"\ncommand = \"db.stats\"\n\
                    params = { s = \"\"\"\n[[step]]\n\"\"\" }\n\
                    [[step]]\npath = \"b\"\ncommand = \"db.stats\"\nbogus = 1\n";
        let d = Flow::parse(text, "f", &reg()).unwrap_err();
        assert_eq!(d.step.as_deref(), Some("b"));
        let text = "[[step]]\npath = \"a\"\ncommand = \"db.stats\"\nbogus = 1\n\
                    params = { s = \"\"\"\n[[step]]\n\"\"\" }\n";
        let d = Flow::parse(text, "f", &reg()).unwrap_err();
        assert_eq!(d.step.as_deref(), Some("a"));
        // An error in the second step names the second step.
        let d = Flow::parse(&format!("{ab}bogus = 1\n"), "f", &reg()).unwrap_err();
        assert_eq!(d.step.as_deref(), Some("b"));
    }

    #[test]
    fn to_toml_rejects_bad_inputs() {
        let text = format!("{}{}", step("a", ""), step("b", ""));
        let mut flow = Flow::parse(&text, "f", &reg()).unwrap();
        flow.steps[1].input = Some(1);
        assert_eq!(flow.to_toml().unwrap_err().code().as_str(), "APP0106");
        flow.steps[1].input = Some(5);
        assert_eq!(flow.to_toml().unwrap_err().code().as_str(), "APP0106");
        flow.steps[1].input = None;
        assert_eq!(flow.to_toml().unwrap_err().code().as_str(), "APP0106");
        flow.steps[1].input = Some(0);
        flow.steps[0].input = Some(0);
        assert_eq!(flow.to_toml().unwrap_err().code().as_str(), "APP0106");
    }

    #[test]
    fn datetime_knob_allowed() {
        let text = "[knobs]\nwhen = 1979-05-27\n";
        assert!(Flow::parse(text, "f", &reg()).is_ok());
    }

    #[test]
    fn bad_step_path() {
        let d = Flow::parse(&step("../x", ""), "f", &reg()).unwrap_err();
        assert_eq!(d.code().as_str(), "APP0102");
        assert_eq!(d.step.as_deref(), Some("../x"));
        assert!(d.message.contains("../x"));
    }

    #[test]
    fn duplicate_path() {
        let text = format!("{}{}", step("a", ""), step("a", ""));
        assert_eq!(code(Flow::parse(&text, "f", &reg())), "APP0103");
    }

    #[test]
    fn unknown_command() {
        let text = "[[step]]\npath = \"a\"\ncommand = \"no.such\"\n";
        let d = Flow::parse(text, "f", &reg()).unwrap_err();
        assert_eq!(d.code().as_str(), "APP0104");
        assert_eq!(d.step.as_deref(), Some("a"));
        let hook = "[[step]]\npath = \"a\"\ncommand = \"db.stats\"\n\
                    [[step.post]]\ncommand = \"no.such\"\n";
        assert_eq!(code(Flow::parse(hook, "f", &reg())), "APP0104");
        let py = "[[step]]\npath = \"a\"\ncommand = \"db.stats\"\n\
                  [[step.post]]\npython = \"print(1)\"\n";
        assert!(Flow::parse(py, "f", &reg()).is_ok());
    }

    #[test]
    fn synth_inline_is_an_unknown_command() {
        // `synth.lower` does the inlining; the step is gone.
        let text = "[[step]]\npath = \"inline\"\ncommand = \"synth.inline\"\n";
        let d = Flow::parse(text, "f", &reg()).unwrap_err();
        assert_eq!(d.code().as_str(), "APP0104");
        assert!(d.message.contains("`synth.inline`"), "{}", d.message);
        assert!(reg().command("synth.inline").is_none());
    }

    #[test]
    fn bad_after() {
        let later = format!("{}{}", step("a", "b"), step("b", ""));
        assert_eq!(code(Flow::parse(&later, "f", &reg())), "APP0105");
        let own = step("a", "a");
        assert_eq!(code(Flow::parse(&own, "f", &reg())), "APP0105");
        let none = step("a", "zz");
        assert_eq!(code(Flow::parse(&none, "f", &reg())), "APP0105");
    }

    #[test]
    fn step_path_rules() {
        for ok in ["a", "a.b_2"] {
            assert!(StepPath::parse(ok).is_ok(), "{ok}");
        }
        for bad in ["A", "a..b", "a.", "../x", "", ".a", "a/b", "2a", "a b"] {
            let d = StepPath::parse(bad).unwrap_err();
            assert_eq!(d.code().as_str(), "APP0102", "{bad}");
        }
    }

    #[test]
    fn toml_roundtrip() {
        let flow = Flow::parse(EXAMPLE, "f", &reg()).unwrap();
        let text = flow.to_toml().unwrap();
        assert_eq!(Flow::parse(&text, "f", &reg()).unwrap(), flow);

        let rich = "[knobs]\nwhen = 1979-05-27\n\n\
            [[step]]\npath = \"a\"\ncommand = \"db.stats\"\n\
            params = { p = \"x\", n = [1, 2], t = { k = true } }\n\
            knobs = { \"run.seed\" = 3 }\n\
            [[step.pre]]\ncommand = \"db.stats\"\nparams = { q = 1.5 }\n\
            [[step.post]]\npython = \"x = 1\"\n\n\
            [[step]]\npath = \"b\"\ncommand = \"db.stats\"\n\n\
            [[step]]\npath = \"c\"\ncommand = \"db.stats\"\nafter = \"a\"\n";
        let flow = Flow::parse(rich, "f", &reg()).unwrap();
        let text = flow.to_toml().unwrap();
        assert_eq!(Flow::parse(&text, "f", &reg()).unwrap(), flow, "{text}");
        assert_eq!(flow.steps[2].input, Some(0));
    }

    #[test]
    fn to_toml_rejects_null() {
        let mut flow = Flow::parse(&step("a", ""), "f", &reg()).unwrap();
        flow.steps[0].params = serde_json::json!({ "k": { "z": null } });
        let d = flow.to_toml().unwrap_err();
        assert_eq!(d.code().as_str(), "APP0106");
        assert_eq!(d.step.as_deref(), Some("a"));
    }

    #[test]
    fn select_from_to() {
        let text = format!(
            "{}{}{}{}",
            step("a", ""),
            step("b", ""),
            step("c", ""),
            step("d", "a")
        );
        let f = Flow::parse(&text, "f", &reg()).unwrap();
        assert_eq!(f.select(None, None).unwrap(), [0, 1, 2, 3]);
        assert_eq!(f.select(Some("b"), None).unwrap(), [1, 2]);
        assert_eq!(f.select(Some("a"), None).unwrap(), [0, 1, 2, 3]);
        assert_eq!(f.select(None, Some("c")).unwrap(), [0, 1, 2]);
        assert_eq!(f.select(None, Some("d")).unwrap(), [0, 3]);
        assert_eq!(f.select(Some("b"), Some("c")).unwrap(), [1, 2]);
        let e = f.select(Some("b"), Some("d")).unwrap_err();
        assert_eq!(e.code().as_str(), "APP0108");
        assert!(e.message.contains("--from b") && e.message.contains("--to d"));
        // A flow with no step selects nothing, which is no error without a selection.
        let empty = Flow {
            knobs: toml::Table::new(),
            steps: Vec::new(),
        };
        assert_eq!(empty.select(None, None).unwrap(), Vec::<usize>::new());
        assert_eq!(
            empty.select(Some("a"), None).unwrap_err().code().as_str(),
            "APP0107"
        );
        assert_eq!(
            f.select(Some("x"), None).unwrap_err().code().as_str(),
            "APP0107"
        );
        assert_eq!(
            f.select(None, Some("x")).unwrap_err().code().as_str(),
            "APP0107"
        );
    }
}
