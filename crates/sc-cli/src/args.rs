//! The clap command tree, generated from the registry.
//!
//! Each registry command becomes a nested subcommand (`db.stats` is `sc db stats`). Its
//! options come from the top-level `properties` of the parameter schema.

use std::collections::BTreeMap;

use clap::builder::{BoolishValueParser, PossibleValuesParser, ValueParser};
use clap::{Arg, ArgAction, ArgMatches, Command, ValueHint, value_parser};
use sc_api::command::ErasedCommand;
use sc_api::diag::Diagnostic;
use sc_app::{BuildId, Registry};
use sc_kernel::Ctx;
use serde_json::{Map, Value};

/// A scalar parameter type.
#[derive(Debug, Clone, PartialEq)]
enum Scalar {
    Bool,
    /// An integer; `unsigned` if the schema says it is not negative.
    Int {
        unsigned: bool,
    },
    Num,
    /// A string, with its allowed values if the schema lists them.
    Str(Vec<String>),
}

/// How a parameter is given on the command line.
#[derive(Debug, Clone, PartialEq)]
enum Kind {
    One(Scalar),
    /// One or more values of a scalar that is not a boolean.
    List(Scalar),
    /// Any other type: a JSON text.
    Json,
}

/// A parameter of a command.
struct Param {
    name: String,
    kind: Kind,
    required: bool,
    help: String,
}

/// The command ID of a clap parameter, so it cannot clash with a global option.
fn arg_id(name: &str) -> String {
    format!("param:{name}")
}

/// Follows `$ref`s and drops `null` from unions, so an optional `T` reads as `T`.
fn simplify(root: &Value, s: &Value, depth: u32) -> Value {
    if depth > 8 {
        return s.clone();
    }
    if let Some(target) = s["$ref"]
        .as_str()
        .and_then(|r| r.strip_prefix('#'))
        .and_then(|p| root.pointer(p))
    {
        return simplify(root, target, depth + 1);
    }
    for key in ["anyOf", "oneOf"] {
        if let Some(branches) = s[key].as_array() {
            let rest: Vec<&Value> = branches.iter().filter(|b| b["type"] != "null").collect();
            if rest.len() == 1 && branches.len() == 2 {
                return simplify(root, rest[0], depth + 1);
            }
        }
    }
    if let Some(types) = s["type"].as_array() {
        let rest: Vec<&Value> = types.iter().filter(|t| **t != "null").collect();
        if rest.len() == 1 {
            let mut o = s.clone();
            o["type"] = rest[0].clone();
            return o;
        }
    }
    s.clone()
}

fn scalar(s: &Value) -> Option<Scalar> {
    if let Some(values) = s["enum"].as_array() {
        let names: Vec<String> = values
            .iter()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect();
        return (!names.is_empty()).then_some(Scalar::Str(names));
    }
    if let Some(branches) = s["oneOf"].as_array() {
        let names: Option<Vec<String>> = branches
            .iter()
            .map(|b| b["const"].as_str().map(str::to_owned))
            .collect();
        return names.map(Scalar::Str);
    }
    match s["type"].as_str()? {
        "boolean" => Some(Scalar::Bool),
        "integer" => Some(Scalar::Int {
            unsigned: s["minimum"].as_f64().is_some_and(|m| m >= 0.0),
        }),
        "number" => Some(Scalar::Num),
        "string" => Some(Scalar::Str(Vec::new())),
        _ => None,
    }
}

fn kind_of(root: &Value, prop: &Value) -> Kind {
    let s = simplify(root, prop, 0);
    if s["type"] == "array" {
        let items = simplify(root, &s["items"], 0);
        return match scalar(&items) {
            Some(Scalar::Bool) | None => Kind::Json,
            Some(item) => Kind::List(item),
        };
    }
    scalar(&s).map_or(Kind::Json, Kind::One)
}

fn params_of(schema: &Value) -> Vec<Param> {
    let required: Vec<&str> = schema["required"]
        .as_array()
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let Some(props) = schema["properties"].as_object() else {
        return Vec::new();
    };
    props
        .iter()
        .map(|(name, prop)| Param {
            name: name.clone(),
            kind: kind_of(schema, prop),
            required: required.contains(&name.as_str()),
            help: prop["description"].as_str().unwrap_or_default().to_owned(),
        })
        .collect()
}

fn parse_f64(s: &str) -> Result<f64, String> {
    match s.parse::<f64>() {
        Ok(v) if v.is_finite() => Ok(v),
        Ok(_) => Err("nan and inf are not allowed".to_owned()),
        Err(e) => Err(e.to_string()),
    }
}

fn parse_json(s: &str) -> Result<Value, String> {
    serde_json::from_str(s).map_err(|e| format!("not valid JSON: {e}"))
}

fn scalar_parser(s: &Scalar) -> ValueParser {
    match s {
        Scalar::Bool => BoolishValueParser::new().into(),
        Scalar::Int { unsigned: true } => value_parser!(u64).into(),
        Scalar::Int { unsigned: false } => value_parser!(i64).into(),
        Scalar::Num => ValueParser::new(parse_f64),
        Scalar::Str(values) if values.is_empty() => value_parser!(String),
        Scalar::Str(values) => PossibleValuesParser::new(values.clone()).into(),
    }
}

fn is_numeric(s: &Scalar) -> bool {
    matches!(s, Scalar::Int { .. } | Scalar::Num)
}

fn param_arg(p: &Param, io: Option<&str>) -> Arg {
    let mut help = p.help.clone();
    if let Some(what) = io {
        help = if help.is_empty() {
            format!("({what} file)")
        } else {
            format!("{help} ({what} file)")
        };
    }
    let mut arg = Arg::new(arg_id(&p.name))
        .long(p.name.replace('_', "-"))
        .value_name(p.name.to_uppercase())
        .required(p.required);
    if !help.is_empty() {
        arg = arg.help(help);
    }
    if io.is_some() {
        arg = arg.value_hint(ValueHint::FilePath);
    }
    match &p.kind {
        Kind::One(Scalar::Bool) => arg
            .action(ArgAction::Set)
            .num_args(0..=1)
            .default_missing_value("true")
            .value_parser(BoolishValueParser::new()),
        Kind::One(s) => arg
            .action(ArgAction::Set)
            .allow_negative_numbers(is_numeric(s))
            .value_parser(scalar_parser(s)),
        Kind::List(s) => arg
            .action(ArgAction::Append)
            .num_args(1..)
            .allow_negative_numbers(is_numeric(s))
            .value_parser(scalar_parser(s)),
        Kind::Json => arg
            .action(ArgAction::Set)
            .value_name("JSON")
            .value_parser(parse_json),
    }
}

/// The commands as a tree on the dot-separated parts of their IDs.
enum Node<'a> {
    Leaf(&'a dyn ErasedCommand<Ctx>),
    Branch(BTreeMap<String, Node<'a>>),
}

fn insert<'a>(
    tree: &mut BTreeMap<String, Node<'a>>,
    parts: &[&str],
    cmd: &'a dyn ErasedCommand<Ctx>,
) {
    let Some((first, rest)) = parts.split_first() else {
        return;
    };
    if rest.is_empty() {
        tree.insert((*first).to_owned(), Node::Leaf(cmd));
    } else if let Node::Branch(sub) = tree
        .entry((*first).to_owned())
        .or_insert_with(|| Node::Branch(BTreeMap::new()))
    {
        insert(sub, rest, cmd);
    }
}

fn node_command(name: &str, prefix: &str, node: &Node<'_>) -> Command {
    match node {
        Node::Leaf(cmd) => {
            let meta = cmd.meta();
            let mut c = Command::new(name.to_owned())
                .about(meta.summary)
                .long_about(meta.description);
            for p in params_of(&cmd.params_schema()) {
                let io = if meta.inputs.contains(&p.name.as_str()) {
                    Some("input")
                } else if meta.outputs.contains(&p.name.as_str()) {
                    Some("output")
                } else {
                    None
                };
                c = c.arg(param_arg(&p, io));
            }
            c
        }
        Node::Branch(sub) => {
            let mut c = Command::new(name.to_owned())
                .about(format!("The `{prefix}` commands"))
                .subcommand_required(true)
                .arg_required_else_help(true);
            for (n, child) in sub {
                c = c.subcommand(node_command(n, &format!("{prefix}.{n}"), child));
            }
            c
        }
    }
}

fn flow_command() -> Command {
    Command::new("flow")
        .about("Work with flows")
        .subcommand_required(true)
        .arg_required_else_help(true)
        .subcommand(
            Command::new("run")
                .about("Run a flow file")
                .arg(
                    Arg::new("file")
                        .value_name("FILE")
                        .value_hint(ValueHint::FilePath)
                        .required(true)
                        .help("The flow file (TOML)"),
                )
                .arg(
                    Arg::new("from")
                        .long("from")
                        .value_name("STEP")
                        .help("Start at this step"),
                )
                .arg(
                    Arg::new("to")
                        .long("to")
                        .value_name("STEP")
                        .help("Stop after this step"),
                )
                .arg(
                    Arg::new("print_output")
                        .long("print-output")
                        .action(ArgAction::SetTrue)
                        .help(
                            "Print the output of the last step as JSON, like a single command does",
                        ),
                )
                .arg(
                    Arg::new("input_run")
                        .long("input-run")
                        .value_name("DIR")
                        .value_hint(ValueHint::DirPath)
                        .help("The run directory to resume from"),
                ),
        )
}

/// `sc help`, the full text of a command or a knob.
fn help_command() -> Command {
    Command::new("help")
        .about("Show the full help of a command or a knob")
        .long_about(
            "Show the help of a command (`sc help place.legalize` or `sc help place legalize`) \
             or of a knob (`sc help knob place.global.max_iters`). Without a topic it lists \
             the commands; `sc help knob` lists the knobs. The text is the same as `sc <command> \
             --help` and the generated command reference.",
        )
        .arg(
            Arg::new("topic")
                .value_name("TOPIC")
                .num_args(0..)
                .help("A command, `knob` and a knob name, or a built-in command such as `flow`"),
        )
}

/// `sc shell`, the interactive console.
#[cfg(feature = "shell")]
fn shell_command() -> Command {
    Command::new("shell")
        .about("Run registry commands one line at a time in an interactive console")
        .long_about(
            "An interactive console on a checkpoint-backed session. Each line is a \
             registry command with its options; `undo`, `redo` and `save FILE` \
             (a flow file for `sc flow run`) are built in. It needs a terminal.",
        )
        .arg(
            Arg::new("history")
                .long("history")
                .value_name("FILE")
                .value_hint(ValueHint::FilePath)
                .conflicts_with("no_history")
                .help("Keep the line history in this file"),
        )
        .arg(
            Arg::new("no_history")
                .long("no-history")
                .action(ArgAction::SetTrue)
                .help("Keep no line history"),
        )
}

#[cfg(unix)]
fn service_commands(root: Command) -> Command {
    root.subcommand(
        Command::new("serve")
            .about("Serve checked registry commands and views from a checkpoint")
            .arg(
                Arg::new("live")
                    .long("live")
                    .action(ArgAction::SetTrue)
                    .requires("command_run")
                    .help("Enable mutation commands in an explicit command run"),
            )
            .arg(
                Arg::new("command_run")
                    .long("command-run")
                    .value_name("DIRECTORY")
                    .requires("live")
                    .help("New owned run directory for live command checkpoints"),
            )
            .arg(
                Arg::new("history_commands")
                    .long("history-commands")
                    .value_parser(value_parser!(usize))
                    .help("Maximum accepted commands; omitted shared policy is reported"),
            )
            .arg(
                Arg::new("checkpoint")
                    .required(true)
                    .value_name("CHECKPOINT"),
            )
            .arg(
                Arg::new("run")
                    .long("run")
                    .required(true)
                    .value_name("DIRECTORY")
                    .help("Existing owner-controlled discovery directory"),
            )
            .arg(
                Arg::new("limits")
                    .long("limits")
                    .value_name("FILE")
                    .help("JSON view-limit overrides; omitted values are reported"),
            )
            .arg(
                Arg::new("timing_config")
                    .long("timing-config")
                    .value_name("FILE")
                    .help("Complete explicit timing, wire and STA backend knobs as JSON"),
            )
            .arg(
                Arg::new("poll_ms")
                    .long("poll-ms")
                    .value_parser(value_parser!(u64))
                    .help("Service poll interval in milliseconds; omitted value is reported"),
            )
            .arg(
                Arg::new("cancel_requests")
                    .long("cancel-requests")
                    .value_parser(value_parser!(usize))
                    .help("Prepaid cancellation slots; omitted value is reported"),
            ),
    )
    .subcommand(
        Command::new("rpc-proxy")
            .about("Relay framed protocol bytes to a discovered local session")
            .arg(Arg::new("run").required(true).value_name("DIRECTORY")),
    )
}

/// The `sc` command tree: the built-ins `flow run`, `explain`, Unix `serve`/`rpc-proxy` and (with the `tui` feature)
/// `watch` and `shell`, and one subcommand per registry command.
#[must_use]
pub fn command(reg: &Registry, build: &BuildId) -> Command {
    let mut tree = BTreeMap::new();
    for cmd in reg.commands() {
        let id = cmd.meta().id;
        insert(&mut tree, &id.split('.').collect::<Vec<_>>(), cmd);
    }
    let mut root = Command::new("sc")
        .bin_name("sc")
        .disable_help_subcommand(true)
        .version(build.text.clone())
        .about("SiliconCraft")
        .subcommand_required(true)
        .arg_required_else_help(true)
        .arg(
            Arg::new("run_dir")
                .long("run-dir")
                .value_name("DIR")
                .value_hint(ValueHint::DirPath)
                .global(true)
                .help("Write the run directory here"),
        )
        .arg(
            Arg::new("hermetic")
                .long("hermetic")
                .action(ArgAction::SetTrue)
                .global(true)
                .help(
                    "Reject determinism opt-outs, Python hooks and an unknown build id; \
                     a missing device is an error.",
                ),
        )
        .arg(
            Arg::new("set")
                .long("set")
                .value_name("NAME=VALUE")
                .action(ArgAction::Append)
                .global(true)
                .help("Set a knob (repeatable)"),
        )
        .arg(
            Arg::new("color")
                .long("color")
                .value_name("WHEN")
                .value_parser(PossibleValuesParser::new(["auto", "always", "never"]))
                .default_value("auto")
                .global(true)
                .help("Colour the output: auto, always or never"),
        )
        .arg(
            Arg::new("sarif")
                .long("sarif")
                .value_name("FILE")
                .value_hint(ValueHint::FilePath)
                .global(true)
                .help("Write the diagnostics as a SARIF log"),
        )
        .subcommand(flow_command())
        .subcommand(help_command())
        .subcommand(
            Command::new("explain")
                .about("Explain a diagnostic code")
                .arg(
                    Arg::new("code")
                        .value_name("CODE")
                        .help("The diagnostic code, such as DB0001")
                        .required(true),
                ),
        );
    #[cfg(unix)]
    {
        root = service_commands(root);
    }
    #[cfg(feature = "tui")]
    {
        root = root.subcommand(
            Command::new("watch")
                .about("Show a dashboard of a run: steps, diagnostics and malformed lines")
                .long_about(
                    "Follow `events.jsonl` of a run directory in a terminal dashboard. It only \
                     reads the run directory and never slows the run.",
                )
                .arg(
                    Arg::new("run")
                        .value_name("RUN")
                        .value_hint(ValueHint::DirPath)
                        .required(true)
                        .help("The run directory"),
                ),
        );
    }
    #[cfg(feature = "shell")]
    {
        root = root.subcommand(shell_command());
    }
    for (n, node) in &tree {
        root = root.subcommand(node_command(n, n, node));
    }
    root
}

fn mismatch(name: &str) -> Diagnostic {
    Diagnostic::new(
        sc_api::diag::API0001,
        format!("the command line value of `--{name}` does not match its parameter type"),
    )
}

fn scalar_value(
    s: &Scalar,
    m: &ArgMatches,
    id: &str,
    name: &str,
) -> Result<Option<Value>, Diagnostic> {
    macro_rules! one {
        ($t:ty, $f:expr) => {
            m.try_get_one::<$t>(id)
                .map_err(|_| mismatch(name))?
                .map(|v| $f(v.clone()))
        };
    }
    Ok(match s {
        Scalar::Bool => one!(bool, Value::Bool),
        Scalar::Int { unsigned: true } => one!(u64, Value::from),
        Scalar::Int { unsigned: false } => one!(i64, Value::from),
        Scalar::Num => match one!(f64, serde_json::Number::from_f64) {
            Some(Some(n)) => Some(Value::Number(n)),
            Some(None) => return Err(mismatch(name)),
            None => None,
        },
        Scalar::Str(_) => one!(String, Value::String),
    })
}

fn list_value(
    s: &Scalar,
    m: &ArgMatches,
    id: &str,
    name: &str,
) -> Result<Option<Value>, Diagnostic> {
    macro_rules! many {
        ($t:ty, $f:expr) => {
            m.try_get_many::<$t>(id)
                .map_err(|_| mismatch(name))?
                .map(|vs| vs.map(|v| $f(v.clone())).collect::<Vec<Value>>())
        };
    }
    let items = match s {
        Scalar::Bool => None,
        Scalar::Int { unsigned: true } => many!(u64, Value::from),
        Scalar::Int { unsigned: false } => many!(i64, Value::from),
        Scalar::Num => {
            let vs = m.try_get_many::<f64>(id).map_err(|_| mismatch(name))?;
            match vs {
                None => None,
                Some(vs) => Some(
                    vs.map(|v| serde_json::Number::from_f64(*v).map(Value::Number))
                        .collect::<Option<Vec<Value>>>()
                        .ok_or_else(|| mismatch(name))?,
                ),
            }
        }
        Scalar::Str(_) => many!(String, Value::String),
    };
    Ok(items.map(Value::Array))
}

/// Builds the JSON parameter object of a command from its parsed options. A parameter that
/// was not given is left out.
///
/// # Errors
/// `API0001` if a parsed value does not fit the type the schema gives, which a command
/// tree made by [`command`] does not produce.
pub fn params_from_matches(schema: &Value, m: &ArgMatches) -> Result<Value, Diagnostic> {
    let mut out = Map::new();
    for p in params_of(schema) {
        let id = arg_id(&p.name);
        let v = match &p.kind {
            Kind::One(s) => scalar_value(s, m, &id, &p.name)?,
            Kind::List(s) => list_value(s, m, &id, &p.name)?,
            Kind::Json => m
                .try_get_one::<Value>(&id)
                .map_err(|_| mismatch(&p.name))?
                .cloned(),
        };
        if let Some(v) = v {
            out.insert(p.name, v);
        }
    }
    Ok(Value::Object(out))
}
