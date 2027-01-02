//! Pure line classification followed by parsing one resolved command schema.

use super::{Word, lex, params_from_matches};
use clap::error::ErrorKind;
use clap::parser::ValueSource;
use serde_json::Value;

/// A built-in: name, usage and what it does.
pub const BUILTINS: &[(&str, &str, &str)] = &[
    (
        "help",
        "help [COMMAND]",
        "show this list, or the options of a command",
    ),
    (
        "commands",
        "commands [PREFIX]",
        "list the registry commands",
    ),
    (
        "knobs",
        "knobs [PREFIX]",
        "list the knobs and the values set in this session",
    ),
    (
        "set",
        "set NAME=VALUE",
        "set a knob for the lines that follow",
    ),
    ("unset", "unset NAME", "drop a knob set with `set`"),
    ("log", "log", "list the lines run so far"),
    ("undo", "undo", "take back the last step"),
    ("redo", "redo", "put back the line that `undo` took back"),
    (
        "save",
        "save FILE",
        "write the steps as a flow file for `siliconcraft run`",
    ),
    ("explain", "explain CODE", "explain a diagnostic code"),
    ("quit", "quit", "end the session"),
    ("exit", "exit", "end the session"),
];

/// What a line asks for.
#[derive(Debug, Clone, PartialEq)]
pub enum Line {
    Empty,
    /// `help` with the topic words: a command (`db.stats` or `db stats`), `knob NAME`, or a
    /// built-in. No words lists the built-ins.
    Help(Vec<String>),
    Commands(Option<String>),
    Knobs(Option<String>),
    Set {
        name: String,
        text: String,
    },
    Unset(String),
    Log,
    Undo,
    Redo,
    Save(String),
    Explain(String),
    Quit,
    /// A registry command with its params.
    Run {
        id: String,
        params: Value,
    },
    /// Text to show as it is (the help of a command).
    Text(String),
}

/// Why a line cannot be run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineError(pub String);

fn err<T>(msg: impl Into<String>) -> Result<T, LineError> {
    Err(LineError(msg.into()))
}

/// The options of `siliconcraft` that make no sense on a line: the shell owns the run.
const GLOBAL: [&str; 5] = ["run_dir", "hermetic", "set", "sarif", "trace"];

/// The first phase: an owned built-in action, or a selected ID and lexical arguments.
#[derive(Debug, Clone, PartialEq)]
pub enum PreparedLine {
    Action(Line),
    Command { id: String, args: Vec<String> },
}

/// Find the longest ID spelled by at most four words, joined with dots.
///
/// IDs must be the complete admitted command-name set, unique and in ascending lexical
/// order, stable across cloned iteration. A partial discovery page is not a catalog.
#[allow(
    clippy::needless_pass_by_value,
    reason = "the iterator is replayed for each candidate spelling"
)]
pub fn find_command<'a>(
    ids: impl Iterator<Item = &'a str> + Clone,
    words: &[Word],
) -> Option<(&'a str, usize)> {
    (1..=words.len().min(4)).rev().find_map(|n| {
        let id = words[..n]
            .iter()
            .map(|w| w.text.as_str())
            .collect::<Vec<_>>()
            .join(".");
        ids.clone()
            .find(|candidate| *candidate == id)
            .map(|id| (id, n))
    })
}

/// Classify words and built-ins without loading any parameter schema.
///
/// IDs must be the complete admitted command-name set, unique and in ascending lexical
/// order, stable across cloned iteration. The caller must finish and validate discovery
/// admission before passing IDs; this function does not fetch schemas or execute actions.
///
/// # Errors
/// Returns the existing line error for unfinished quoting, unknown IDs or built-in arity.
pub fn prepare_line<'a>(
    ids: impl Iterator<Item = &'a str> + Clone,
    text: &str,
) -> Result<PreparedLine, LineError> {
    let lexed = lex(text);
    if lexed.open {
        return err("the line ends inside a quote or after a backslash");
    }
    let words = &lexed.words;
    let Some(head) = words.first() else {
        return Ok(PreparedLine::Action(Line::Empty));
    };
    let args: Vec<String> = words[1..].iter().map(|w| w.text.clone()).collect();
    if BUILTINS.iter().any(|(n, _, _)| *n == head.text) {
        return builtin(&head.text, &args).map(PreparedLine::Action);
    }
    let Some((id, used)) = find_command(ids.clone(), words) else {
        let near: Vec<&str> = ids
            .filter(|id| id.starts_with(&head.text))
            .take(5)
            .collect();
        return if near.is_empty() {
            err(format!(
                "unknown command `{}`; `commands` lists them",
                head.text
            ))
        } else {
            err(format!(
                "unknown command `{}`; did you mean {}?",
                head.text,
                near.join(", ")
            ))
        };
    };
    Ok(PreparedLine::Command {
        id: id.to_owned(),
        args: words[used..].iter().map(|w| w.text.clone()).collect(),
    })
}

/// Parse one resolved command with the supplied tree, schema and optional full help.
///
/// The caller keeps the tree, schema and help consistent with `id`. All scratch and schema
/// backing remain caller-owned. The returned action owns its ID and JSON params.
///
/// # Errors
/// Returns the existing line error for clap failures, forbidden line globals or a typed
/// value inconsistent with the supplied schema. No command is executed.
pub fn parse_registry_line(
    root: &clap::Command,
    id: &str,
    schema: &Value,
    args: &[String],
    full_help: Option<&str>,
) -> Result<Line, LineError> {
    let mut command_line = vec!["siliconcraft".to_owned()];
    command_line.extend(id.split('.').map(str::to_owned));
    command_line.extend_from_slice(args);
    let matches = match root.clone().try_get_matches_from(command_line) {
        Ok(m) => m,
        Err(e) => {
            return if matches!(e.kind(), ErrorKind::DisplayHelp | ErrorKind::DisplayVersion) {
                Ok(Line::Text(
                    full_help.map_or_else(|| e.to_string(), str::to_owned),
                ))
            } else {
                err(clean(&e.render().to_string(), id))
            };
        }
    };
    let mut leaf = &matches;
    while let Some((_, sub)) = leaf.subcommand() {
        leaf = sub;
    }
    for g in GLOBAL {
        if leaf.value_source(g) == Some(ValueSource::CommandLine) {
            return err(format!(
                "`--{}` does not apply in the shell",
                g.replace('_', "-")
            ));
        }
    }
    match params_from_matches(schema, leaf) {
        Ok(params) => Ok(Line::Run {
            id: id.to_owned(),
            params,
        }),
        Err(d) => err(d.message),
    }
}

/// The message of a clap error without the `error:` prefix and the usage block.
fn clean(rendered: &str, id: &str) -> String {
    let first = rendered.split("\n\n").next().unwrap_or(rendered).trim();
    let first = first.strip_prefix("error: ").unwrap_or(first);
    format!("{first} (`help {id}` shows the options)")
}

fn builtin(name: &str, args: &[String]) -> Result<Line, LineError> {
    let one = |what: &str| -> Result<String, LineError> {
        match args {
            [a] => Ok(a.clone()),
            _ => err(format!("`{name}` takes one {what}")),
        }
    };
    let none = |l: Line| -> Result<Line, LineError> {
        if args.is_empty() {
            Ok(l)
        } else {
            err(format!("`{name}` takes no argument"))
        }
    };
    let optional = || -> Result<Option<String>, LineError> {
        match args {
            [] => Ok(None),
            [a] => Ok(Some(a.clone())),
            _ => err(format!("`{name}` takes at most one argument")),
        }
    };
    match name {
        "help" => Ok(Line::Help(args.to_vec())),
        "commands" => optional().map(Line::Commands),
        "knobs" => optional().map(Line::Knobs),
        "set" => {
            // `set NAME=VALUE`, or `set NAME VALUE`.
            let joined = args.join(" ");
            let (n, v) = match args {
                [a] => a.split_once('=').map(|(n, v)| (n.to_owned(), v.to_owned())),
                [n, v] => Some((n.clone(), v.clone())),
                _ => None,
            }
            .or_else(|| {
                joined
                    .split_once('=')
                    .map(|(n, v)| (n.trim().to_owned(), v.trim().to_owned()))
            })
            .filter(|(n, _)| !n.is_empty())
            .ok_or_else(|| LineError("`set` needs NAME=VALUE".to_owned()))?;
            Ok(Line::Set { name: n, text: v })
        }
        "unset" => one("knob name").map(Line::Unset),
        "log" => none(Line::Log),
        "undo" => none(Line::Undo),
        "redo" => none(Line::Redo),
        "save" => one("file name").map(Line::Save),
        "explain" => one("code").map(Line::Explain),
        _ => none(Line::Quit),
    }
}
