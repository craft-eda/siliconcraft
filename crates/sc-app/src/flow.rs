//! Flow files: an ordered list of steps in TOML.
//!
//! A flow is a tree. Each step works on the output of one earlier step: the previous one,
//! or the one named by `after`. File order is therefore a valid run order.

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
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StepDef {
    /// The step path, which names its directory in the run directory.
    pub path: String,
    /// The command to run.
    pub command: String,
    /// Parameters of the command.
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub params: Map<String, Value>,
    /// Knob values for this step.
    #[serde(default, skip_serializing_if = "toml::Table::is_empty")]
    #[schemars(with = "serde_json::Map<String, serde_json::Value>")]
    pub knobs: toml::Table,
    /// False skips the step but keeps it in the tree.
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub enabled: bool,
    /// The earlier step whose output this step works on. Default: the previous step.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
    /// Hooks that run before the step.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pre: Vec<Hook>,
    /// Hooks that run after the step.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub post: Vec<Hook>,
}

/// A hook: a command or a Python snippet.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged, from = "HookRaw")]
pub enum Hook {
    /// Runs a registered command.
    Command {
        /// The command to run.
        command: String,
        /// Parameters of the command.
        #[serde(default, skip_serializing_if = "Map::is_empty")]
        params: Map<String, Value>,
    },
    /// Runs Python code.
    Python {
        /// The code.
        python: String,
    },
}

/// The hook as read. A variant cannot carry `deny_unknown_fields`, so each form is a
/// struct that does.
#[derive(Deserialize, JsonSchema)]
#[serde(untagged)]
enum HookRaw {
    Command(CommandHook),
    Python(PythonHook),
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct CommandHook {
    command: String,
    #[serde(default)]
    params: Map<String, Value>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct PythonHook {
    python: String,
}

impl From<HookRaw> for Hook {
    fn from(raw: HookRaw) -> Hook {
        match raw {
            HookRaw::Command(h) => Hook::Command {
                command: h.command,
                params: h.params,
            },
            HookRaw::Python(h) => Hook::Python { python: h.python },
        }
    }
}

/// A checked step path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepPath(String);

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
            Err(Diagnostic::error(
                codes::STEP_PATH,
                format!(
                    "step path `{s}` is not valid: use dot-separated segments of lower-case \
                     letters, digits and underscores, each starting with a letter"
                ),
            ))
        }
    }

    /// The path as text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A checked step.
#[derive(Debug, Clone, PartialEq)]
pub struct Step {
    /// The step path.
    pub path: StepPath,
    /// The command.
    pub command: String,
    /// The command parameters, a JSON object.
    pub params: Value,
    /// Knob values for this step.
    pub knobs: toml::Table,
    /// False if the step is skipped.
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

impl Flow {
    /// Reads and checks a flow file. `file` names the file in diagnostics.
    ///
    /// # Errors
    /// `APP0101` to `APP0105`.
    pub fn parse(text: &str, file: &str, reg: &Registry) -> Result<Flow, Diagnostic> {
        let def: FlowFile = toml::from_str(text).map_err(|e| {
            let d = Diagnostic::error(
                codes::FLOW_READ,
                format!("cannot read flow file {file}: {}", e.message()),
            );
            match e.span() {
                Some(r) => d.at(Location::Span {
                    file: file.to_owned(),
                    start: u32::try_from(r.start).unwrap_or(u32::MAX),
                    end: u32::try_from(r.end).unwrap_or(u32::MAX),
                }),
                None => d,
            }
        })?;
        let mut steps: Vec<Step> = Vec::with_capacity(def.steps.len());
        let mut index: BTreeMap<String, usize> = BTreeMap::new();
        for (i, sd) in def.steps.into_iter().enumerate() {
            let path = StepPath::parse(&sd.path)?;
            let named = |d: Diagnostic| Diagnostic {
                step: Some(sd.path.clone()),
                ..d
            };
            if index.contains_key(&sd.path) {
                return Err(named(Diagnostic::error(
                    codes::STEP_DUPLICATE,
                    format!("step path `{}` is used twice", sd.path),
                )));
            }
            if let Some(key) = date_in_params(&sd.params)
                .or_else(|| sd.pre.iter().chain(&sd.post).find_map(hook_date))
            {
                return Err(named(Diagnostic::error(
                    codes::FLOW_READ,
                    format!(
                        "cannot read flow file {file}: step `{}` has a date or time in its \
                         params or hooks (`{key}`); params take no TOML dates or times",
                        sd.path
                    ),
                )));
            }
            for cmd in std::iter::once(&sd.command)
                .chain(sd.pre.iter().chain(&sd.post).filter_map(hook_command))
            {
                if reg.command(cmd).is_none() {
                    return Err(named(Diagnostic::error(
                        codes::STEP_COMMAND,
                        format!("step `{}` names the unknown command `{cmd}`", sd.path),
                    )));
                }
            }
            let input = match &sd.after {
                Some(name) => match index.get(name) {
                    Some(&j) => Some(j),
                    None => {
                        return Err(named(Diagnostic::error(
                            codes::STEP_AFTER,
                            format!(
                                "step `{}` has `after = \"{name}\"`, which is not an earlier step",
                                sd.path
                            ),
                        )));
                    }
                },
                None => i.checked_sub(1),
            };
            index.insert(sd.path.clone(), i);
            steps.push(Step {
                path,
                command: sd.command,
                params: Value::Object(sd.params),
                knobs: sd.knobs,
                enabled: sd.enabled,
                input,
                pre: sd.pre,
                post: sd.post,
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
    /// `APP0106` if a param holds `null`.
    pub fn to_toml(&self) -> Result<String, Diagnostic> {
        let mut steps = Vec::with_capacity(self.steps.len());
        for (i, st) in self.steps.iter().enumerate() {
            let fail = |why: String| Diagnostic {
                step: Some(st.path.as_str().to_owned()),
                ..Diagnostic::error(
                    codes::FLOW_WRITE,
                    format!("cannot write step `{}` as TOML: {why}", st.path.as_str()),
                )
            };
            let params = match &st.params {
                Value::Object(m) => m.clone(),
                other => return Err(fail(format!("params are not an object: {other}"))),
            };
            let hooks = st.pre.iter().chain(&st.post);
            let null = null_in_map(&params).or_else(|| {
                hooks.into_iter().find_map(|h| match h {
                    Hook::Command { params, .. } => null_in_map(params),
                    Hook::Python { .. } => None,
                })
            });
            if let Some(key) = null {
                return Err(fail(format!(
                    "param `{key}` is null, and TOML has no null; omit the key instead"
                )));
            }
            let after = match st.input {
                Some(j) if Some(j) != i.checked_sub(1) => {
                    Some(self.steps[j].path.as_str().to_owned())
                }
                _ => None,
            };
            steps.push(StepDef {
                path: st.path.as_str().to_owned(),
                command: st.command.clone(),
                params,
                knobs: st.knobs.clone(),
                enabled: st.enabled,
                after,
                pre: st.pre.clone(),
                post: st.post.clone(),
            });
        }
        let file = FlowFile {
            knobs: self.knobs.clone(),
            steps,
        };
        toml::to_string(&file).map_err(|e| {
            Diagnostic::error(
                codes::FLOW_WRITE,
                format!("cannot write the flow as TOML: {e}"),
            )
        })
    }

    /// The indices of the steps between `from` and `to`, in file order.
    ///
    /// With `from = S`, a step is kept if it is `S` or its input chain reaches `S`.
    /// With `to = T`, a step is kept if it is `T` or on the input chain of `T`.
    ///
    /// # Errors
    /// `APP0107` for an unknown step, `APP0108` if no step is selected.
    pub fn select(&self, from: Option<&str>, to: Option<&str>) -> Result<Vec<usize>, Diagnostic> {
        let find = |flag: &str, name: &str| {
            self.steps
                .iter()
                .position(|s| s.path.as_str() == name)
                .ok_or_else(|| {
                    Diagnostic::error(
                        codes::SELECT_UNKNOWN,
                        format!("`{flag} {name}` names no step of the flow"),
                    )
                })
        };
        let from = from.map(|n| find("--from", n)).transpose()?;
        let to = to.map(|n| find("--to", n)).transpose()?;
        let mut on_chain = vec![to.is_none(); self.steps.len()];
        let mut cur = to;
        while let Some(i) = cur {
            on_chain[i] = true;
            cur = self.steps[i].input;
        }
        let kept: Vec<usize> = (0..self.steps.len())
            .filter(|&i| on_chain[i] && from.is_none_or(|s| self.chain(i).any(|j| j == s)))
            .collect();
        if kept.is_empty() {
            return Err(Diagnostic::error(
                codes::SELECT_EMPTY,
                "`--from` and `--to` select no step: the `--to` step does not depend on the `--from` step",
            ));
        }
        Ok(kept)
    }

    /// The step `i` and the steps its input chain reaches.
    fn chain(&self, i: usize) -> impl Iterator<Item = usize> + '_ {
        std::iter::successors(Some(i), |&j| self.steps[j].input)
    }
}

fn hook_command(h: &Hook) -> Option<&String> {
    match h {
        Hook::Command { command, .. } => Some(command),
        Hook::Python { .. } => None,
    }
}

fn hook_date(h: &Hook) -> Option<String> {
    match h {
        Hook::Command { params, .. } => date_in_params(params),
        Hook::Python { .. } => None,
    }
}

/// The key of the first TOML date or time in `params`. A date read into a JSON value
/// becomes an object with this private key.
fn date_in_params(params: &Map<String, Value>) -> Option<String> {
    fn find(key: &str, v: &Value) -> Option<String> {
        match v {
            Value::Object(m) if m.contains_key(DATE_KEY) => Some(key.to_owned()),
            Value::Object(m) => m.iter().find_map(|(k, v)| find(k, v)),
            Value::Array(a) => a.iter().find_map(|v| find(key, v)),
            _ => None,
        }
    }
    params.iter().find_map(|(k, v)| find(k, v))
}

/// The key `toml` gives a date or time when it is read as a generic value.
const DATE_KEY: &str = "$__toml_private_datetime";

/// The key of the first `null` in `params`.
fn null_in_map(params: &Map<String, Value>) -> Option<String> {
    fn find(key: &str, v: &Value) -> Option<String> {
        match v {
            Value::Null => Some(key.to_owned()),
            Value::Object(m) => m.iter().find_map(|(k, v)| find(k, v)),
            Value::Array(a) => a.iter().find_map(|v| find(key, v)),
            _ => None,
        }
    }
    params.iter().find_map(|(k, v)| find(k, v))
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
        r.unwrap_err().code.as_str().to_owned()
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
        assert_eq!(d.code.as_str(), "APP0101");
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
        assert_eq!(d.code.as_str(), "APP0101");
        assert!(d.message.contains('a'), "{}", d.message);
        assert_eq!(d.step.as_deref(), Some("a"));
        let hook = "[[step]]\npath = \"a\"\ncommand = \"db.stats\"\n\
                    [[step.pre]]\ncommand = \"db.stats\"\nparams = { at = 12:30:00 }\n";
        assert_eq!(code(Flow::parse(hook, "f", &reg())), "APP0101");
    }

    #[test]
    fn datetime_knob_allowed() {
        let text = "[knobs]\nwhen = 1979-05-27\n";
        assert!(Flow::parse(text, "f", &reg()).is_ok());
    }

    #[test]
    fn bad_step_path() {
        let d = Flow::parse(&step("../x", ""), "f", &reg()).unwrap_err();
        assert_eq!(d.code.as_str(), "APP0102");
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
        assert_eq!(d.code.as_str(), "APP0104");
        assert_eq!(d.step.as_deref(), Some("a"));
        let hook = "[[step]]\npath = \"a\"\ncommand = \"db.stats\"\n\
                    [[step.post]]\ncommand = \"no.such\"\n";
        assert_eq!(code(Flow::parse(hook, "f", &reg())), "APP0104");
        let py = "[[step]]\npath = \"a\"\ncommand = \"db.stats\"\n\
                  [[step.post]]\npython = \"print(1)\"\n";
        assert!(Flow::parse(py, "f", &reg()).is_ok());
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
            assert_eq!(d.code.as_str(), "APP0102", "{bad}");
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
        assert_eq!(d.code.as_str(), "APP0106");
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
        assert_eq!(
            f.select(Some("b"), Some("d")).unwrap_err().code.as_str(),
            "APP0108"
        );
        assert_eq!(
            f.select(Some("x"), None).unwrap_err().code.as_str(),
            "APP0107"
        );
        assert_eq!(
            f.select(None, Some("x")).unwrap_err().code.as_str(),
            "APP0107"
        );
    }
}
