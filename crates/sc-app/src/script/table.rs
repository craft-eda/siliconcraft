//! The call table: every registry command with its parameters, from its parameter schema.

use std::collections::BTreeMap;

use craft_api::diag::Diagnostic;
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
    /// A map with named fields, from an object schema with `properties`.
    Object(Vec<Field>),
    /// Any value, which the command reads as JSON (a union or an open map).
    Json,
}

/// One field of an [`ParamType::Object`].
#[derive(Debug, Clone, PartialEq)]
pub struct Field {
    /// The name.
    pub name: String,
    /// The type.
    pub ty: ParamType,
    /// True if `null` is a value of the field.
    pub nullable: bool,
    /// True if a value must give it.
    pub required: bool,
}

/// Where and how a value does not fit a type: the items and fields on the way, then what is
/// wrong there.
#[derive(Debug, Clone, PartialEq)]
struct Mismatch {
    at: Vec<String>,
    what: String,
}

impl Mismatch {
    fn new(what: String) -> Mismatch {
        Mismatch {
            at: Vec::new(),
            what,
        }
    }

    /// The mismatch inside `place` (an item or a field).
    fn inside(mut self, place: String) -> Mismatch {
        self.at.insert(0, place);
        self
    }
}

/// How `v` is named in a message: a string or a name by its text, else by its kind.
fn got(v: &Value) -> String {
    match v {
        Value::Str(s) => format!("`{s}`"),
        _ => v.kind().to_owned(),
    }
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
            ParamType::Object(fields) => {
                let names: Vec<&str> = fields.iter().map(|f| f.name.as_str()).collect();
                format!("a map with the fields {}", names.join(", "))
            }
            ParamType::Json => "a value".to_owned(),
        }
    }

    /// Checks that `v` has this type; the mismatch names the item and the field it is in.
    fn check(&self, v: &Value) -> Result<(), Mismatch> {
        let wrong = || Mismatch::new(format!("takes {}, not {}", self.text(), got(v)));
        match (self, v) {
            (ParamType::Bool, Value::Bool(_))
            | (ParamType::Integer, Value::Int(_))
            | (ParamType::Number, Value::Int(_) | Value::Float(_))
            | (ParamType::String, Value::Str(_))
            | (ParamType::Json, _) => Ok(()),
            (ParamType::Choice(c), Value::Str(s)) if c.contains(s) => Ok(()),
            (ParamType::List(t), Value::List(items)) => {
                for (i, x) in items.iter().enumerate() {
                    t.check(x)
                        .map_err(|m| m.inside(format!("item {}", i + 1)))?;
                }
                Ok(())
            }
            (ParamType::Object(fields), Value::Map(m)) => {
                for (k, x) in m {
                    let Some(f) = fields.iter().find(|f| f.name == *k) else {
                        let names: Vec<&str> = fields.iter().map(|f| f.name.as_str()).collect();
                        return Err(Mismatch::new(format!(
                            "has no field `{k}`; the fields are {}",
                            names.join(", ")
                        )));
                    };
                    if !(f.nullable && *x == Value::Null) {
                        f.ty.check(x)
                            .map_err(|e| e.inside(format!("field `{k}`")))?;
                    }
                }
                if let Some(f) = fields
                    .iter()
                    .find(|f| f.required && !m.iter().any(|(k, _)| *k == f.name))
                {
                    return Err(Mismatch::new(format!(
                        "leaves out the required field `{}`",
                        f.name
                    )));
                }
                Ok(())
            }
            _ => Err(wrong()),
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
        Some("object") => object_of(root, s),
        _ => ParamType::Json,
    }
}

/// The type of an object schema: its fields when it names them and allows no others, else any
/// value.
fn object_of(root: &Json, s: &Json) -> ParamType {
    let Some(props) = s["properties"].as_object().filter(|p| !p.is_empty()) else {
        return ParamType::Json;
    };
    if s.get("additionalProperties")
        .is_some_and(|a| a != &Json::Bool(false))
    {
        return ParamType::Json;
    }
    let required: Vec<&str> = s["required"]
        .as_array()
        .map(|a| a.iter().filter_map(Json::as_str).collect())
        .unwrap_or_default();
    let fields = props
        .iter()
        .map(|(name, prop)| {
            let (_, nullable) = non_null(root, prop);
            Field {
                name: name.clone(),
                ty: type_of(root, prop),
                nullable,
                required: required.contains(&name.as_str()) && !nullable,
            }
        })
        .collect();
    ParamType::Object(fields)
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
fn call_error(code: craft_api::diag::Code, message: String) -> Diagnostic {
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
            let null_ok = param.nullable && *value == Value::Null;
            if !null_ok && let Err(m) = param.ty.check(value) {
                let at = if m.at.is_empty() {
                    String::new()
                } else {
                    format!(", {},", m.at.join(", "))
                };
                return Err(call_error(
                    codes::SCRIPT_PARAM_TYPE,
                    format!("parameter `{name}` of `{command}`{at} {}", m.what),
                ));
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
