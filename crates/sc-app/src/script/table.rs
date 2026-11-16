//! The call table: every registry command with its parameters, from its parameter schema.

use std::collections::BTreeMap;

use sc_api::diag::Diagnostic;
use serde_json::Value as Json;

use super::value::Value;
use crate::codes;
use crate::registry::Registry;

/// The parameter every call takes: it sets the last part of the step path.
pub const LABEL: &str = "label";

/// The type of a parameter, from its schema.
#[derive(Debug, Clone, PartialEq)]
pub enum ParamType {
    /// A bool.
    Bool,
    /// An integer.
    Integer,
    /// A number: an integer or a float.
    Number,
    /// A string (a file path is a string).
    String,
    /// One of a closed set of names.
    Choice(Vec<String>),
    /// A list of values of one type.
    List(Box<ParamType>),
    /// Any value, which the command reads as JSON (an object or a union).
    Json,
}

impl ParamType {
    /// The type as text, for messages.
    #[must_use]
    pub fn text(&self) -> String {
        match self {
            ParamType::Bool => "a bool".to_owned(),
            ParamType::Integer => "an integer".to_owned(),
            ParamType::Number => "a number".to_owned(),
            ParamType::String => "a string".to_owned(),
            ParamType::Choice(c) => format!("one of {}", c.join(", ")),
            ParamType::List(t) => format!("a list of {}", t.text()),
            ParamType::Json => "a value".to_owned(),
        }
    }

    /// Whether `v` has this type.
    fn fits(&self, v: &Value) -> bool {
        match (self, v) {
            (ParamType::Bool, Value::Bool(_))
            | (ParamType::Integer, Value::Int(_))
            | (ParamType::Number, Value::Int(_) | Value::Float(_))
            | (ParamType::String, Value::Str(_))
            | (ParamType::Json, _) => true,
            (ParamType::Choice(c), Value::Str(s)) => c.contains(s),
            (ParamType::List(t), Value::List(items)) => items.iter().all(|x| t.fits(x)),
            _ => false,
        }
    }
}

/// One parameter of a call table entry.
#[derive(Debug, Clone, PartialEq)]
pub struct Param {
    /// The name.
    pub name: String,
    /// The type.
    pub ty: ParamType,
    /// True if `null` is a value of the parameter (an optional parameter).
    pub nullable: bool,
    /// True if a call must give it: it has no default and is not optional.
    pub required: bool,
    /// The default of the schema, if it states one.
    pub default: Option<Value>,
    /// The help text.
    pub help: String,
}

/// One command of the call table.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    /// The command name, such as `place.global`.
    pub name: String,
    /// The one-line summary of the command.
    pub summary: String,
    /// The parameters in name order, then [`LABEL`].
    pub params: Vec<Param>,
}

impl Entry {
    /// The parameter `name`.
    #[must_use]
    pub fn param(&self, name: &str) -> Option<&Param> {
        self.params.iter().find(|p| p.name == name)
    }
}

/// Every registry command, by name.
#[derive(Debug, Clone, PartialEq)]
pub struct CallTable {
    entries: BTreeMap<String, Entry>,
}

fn resolve<'a>(root: &'a Json, s: &'a Json) -> &'a Json {
    let mut cur = s;
    for _ in 0..8 {
        match cur["$ref"]
            .as_str()
            .and_then(|r| r.strip_prefix('#'))
            .and_then(|p| root.pointer(p))
        {
            Some(t) => cur = t,
            None => break,
        }
    }
    cur
}

/// The schema without `null` in a union of two, and whether `null` was in it.
fn non_null<'a>(root: &'a Json, s: &'a Json) -> (&'a Json, bool) {
    let s = resolve(root, s);
    if s["type"]
        .as_array()
        .is_some_and(|t| t.iter().any(|x| x == "null"))
    {
        return (s, true);
    }
    for key in ["anyOf", "oneOf"] {
        if let Some(b) = s[key].as_array() {
            let rest: Vec<&Json> = b.iter().filter(|x| x["type"] != "null").collect();
            if rest.len() == 1 && b.len() == 2 {
                return (non_null(root, rest[0]).0, true);
            }
        }
    }
    (s, false)
}

/// The type a value of schema `s` takes.
fn type_of(root: &Json, s: &Json) -> ParamType {
    let (s, _) = non_null(root, s);
    if let Some(values) = s["enum"].as_array()
        && let Some(names) = values
            .iter()
            .map(|v| v.as_str().map(str::to_owned))
            .collect::<Option<Vec<_>>>()
    {
        return ParamType::Choice(names);
    }
    if let Some(branches) = s["oneOf"].as_array()
        && let Some(names) = branches
            .iter()
            .map(|b| b["const"].as_str().map(str::to_owned))
            .collect::<Option<Vec<_>>>()
    {
        return ParamType::Choice(names);
    }
    let ty = match &s["type"] {
        Json::Array(t) => {
            let rest: Vec<&Json> = t.iter().filter(|x| *x != "null").collect();
            match rest.as_slice() {
                [one] => one.as_str(),
                _ => None,
            }
        }
        t => t.as_str(),
    };
    match ty {
        Some("boolean") => ParamType::Bool,
        Some("integer") => ParamType::Integer,
        Some("number") => ParamType::Number,
        Some("string") => ParamType::String,
        Some("array") => ParamType::List(Box::new(type_of(root, &s["items"]))),
        _ => ParamType::Json,
    }
}

fn params_of(schema: &Json) -> Vec<Param> {
    let required: Vec<&str> = schema["required"]
        .as_array()
        .map(|a| a.iter().filter_map(Json::as_str).collect())
        .unwrap_or_default();
    let mut out: Vec<Param> = schema["properties"]
        .as_object()
        .into_iter()
        .flat_map(|p| p.iter())
        .map(|(name, prop)| {
            let (s, nullable) = non_null(schema, prop);
            let default = prop
                .get("default")
                .or_else(|| s.get("default"))
                .and_then(|d| Value::from_json(d).ok());
            Param {
                name: name.clone(),
                ty: type_of(schema, prop),
                nullable,
                required: required.contains(&name.as_str()) && !nullable,
                default,
                help: prop["description"]
                    .as_str()
                    .or_else(|| s["description"].as_str())
                    .unwrap_or_default()
                    .trim()
                    .to_owned(),
            }
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out.push(Param {
        name: LABEL.to_owned(),
        ty: ParamType::String,
        nullable: false,
        required: false,
        default: None,
        help: "The last part of the step path of this call, in place of the command name."
            .to_owned(),
    });
    out
}

/// The error of a call, at `at`.
fn call_error(code: sc_api::diag::Code, message: String) -> Diagnostic {
    Diagnostic::new(code, message)
}

impl CallTable {
    /// The call table of `reg`.
    #[must_use]
    pub fn new(reg: &Registry) -> CallTable {
        let entries = reg
            .commands()
            .map(|c| {
                let meta = c.meta();
                let name = meta.id.to_owned();
                let entry = Entry {
                    name: name.clone(),
                    summary: meta.summary.to_owned(),
                    params: params_of(&c.params_schema()),
                };
                (name, entry)
            })
            .collect();
        CallTable { entries }
    }

    /// The entry of the command `name`.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&Entry> {
        self.entries.get(name)
    }

    /// The entries in name order.
    pub fn entries(&self) -> impl Iterator<Item = &Entry> {
        self.entries.values()
    }

    /// Checks the arguments of a call of `command` and makes its parameters (a JSON
    /// object, without `label`) and its label.
    ///
    /// # Errors
    /// `APP1303` for an unknown command, `APP1304` for an unknown parameter, `APP1307` for a
    /// parameter given twice, `APP1305` for a value of the wrong type and `APP1306` for a
    /// required parameter left out.
    pub(crate) fn params(
        &self,
        command: &str,
        args: &[(String, Value)],
    ) -> Result<(Json, Option<String>), Diagnostic> {
        let entry = self.get(command).ok_or_else(|| {
            call_error(
                codes::SCRIPT_UNKNOWN_COMMAND,
                format!("`{command}` is not a command"),
            )
        })?;
        let mut params = serde_json::Map::new();
        let mut label = None;
        for (i, (name, value)) in args.iter().enumerate() {
            let param = entry.param(name).ok_or_else(|| {
                call_error(
                    codes::SCRIPT_UNKNOWN_PARAM,
                    format!("`{command}` has no parameter `{name}`"),
                )
            })?;
            if args[..i].iter().any(|(n, _)| n == name) {
                return Err(call_error(
                    codes::SCRIPT_PARAM_TWICE,
                    format!("the call of `{command}` passes `{name}` twice"),
                ));
            }
            let wrong = || {
                call_error(
                    codes::SCRIPT_PARAM_TYPE,
                    format!(
                        "parameter `{name}` of `{command}` takes {}, not {}",
                        param.ty.text(),
                        value.kind()
                    ),
                )
            };
            let null_ok = param.nullable && *value == Value::Null;
            if !null_ok && !param.ty.fits(value) {
                return Err(wrong());
            }
            if name == LABEL {
                if let Value::Str(s) = value {
                    label = Some(s.clone());
                }
                continue;
            }
            let json = value.to_json().map_err(|why| {
                call_error(
                    codes::SCRIPT_PARAM_TYPE,
                    format!("parameter `{name}` of `{command}` cannot take the value: {why}"),
                )
            })?;
            params.insert(name.clone(), json);
        }
        if let Some(p) = entry
            .params
            .iter()
            .find(|p| p.required && !params.contains_key(&p.name))
        {
            return Err(call_error(
                codes::SCRIPT_PARAM_MISSING,
                format!(
                    "the call of `{command}` leaves out the required parameter `{}`",
                    p.name
                ),
            ));
        }
        Ok((Json::Object(params), label))
    }
}
