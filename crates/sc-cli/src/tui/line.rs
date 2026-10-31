//! The line parser: one line is one built-in or one registry command with typed params.
//!
//! Params are parsed by the clap tree of `sc` (see [`crate::args`]), so a line takes exactly
//! the options that `sc <command>` takes, with the same types and checks. A bad line is an
//! `Err` with a message, never a panic. No terminal code.

use clap::error::ErrorKind;
use clap::parser::ValueSource;
use serde_json::Value;

use super::catalog::Catalog;
use super::lex::lex;

/// A built-in: name, usage and what it does.
pub(crate) const BUILTINS: &[(&str, &str, &str)] = &[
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
        "write the steps as a flow file for `sc run`",
    ),
    ("explain", "explain CODE", "explain a diagnostic code"),
    ("quit", "quit", "end the session"),
    ("exit", "exit", "end the session"),
];

/// What a line asks for.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Line {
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
pub(crate) struct LineError(pub String);

fn err<T>(msg: impl Into<String>) -> Result<T, LineError> {
    Err(LineError(msg.into()))
}

/// The options of `sc` that make no sense on a line: they belong to the whole run.
const GLOBAL: [&str; 5] = ["run_dir", "hermetic", "set", "sarif", "trace"];

/// Parses one line.
pub(crate) fn parse(cat: &Catalog, line: &str) -> Result<Line, LineError> {
    let lexed = lex(line);
    if lexed.open {
        return err("the line ends inside a quote or after a backslash");
    }
    let words = &lexed.words;
    let Some(head) = words.first() else {
        return Ok(Line::Empty);
    };
    let args: Vec<String> = words[1..].iter().map(|w| w.text.clone()).collect();
    if BUILTINS.iter().any(|(n, _, _)| *n == head.text) {
        return builtin(&head.text, &args);
    }
    let Some((cmd, used)) = cat.find(words) else {
        let near: Vec<&str> = cat
            .cmds()
            .filter(|c| c.id.starts_with(&head.text))
            .map(|c| c.id.as_str())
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
    let rest: Vec<String> = words[used..].iter().map(|w| w.text.clone()).collect();
    let matches = match cat.parse_args(&cmd.id, &rest) {
        Ok(m) => m,
        Err(e) => {
            return if matches!(e.kind(), ErrorKind::DisplayHelp | ErrorKind::DisplayVersion) {
                Ok(Line::Text(
                    cat.help(&cmd.id).unwrap_or_else(|| e.to_string()),
                ))
            } else {
                err(clean(&e.render().to_string(), &cmd.id))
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
                "`--{}` belongs to the whole run; give it to `sc run`",
                g.replace('_', "-")
            ));
        }
    }
    match crate::args::params_from_matches(&cmd.schema, leaf) {
        Ok(params) => Ok(Line::Run {
            id: cmd.id.clone(),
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

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use sc_app::{BuildId, Registry};
    use serde_json::json;

    pub(crate) fn catalog() -> Catalog {
        let build = BuildId::from_parts("0.0.0", Some("0123456789ab"), false);
        let reg = Registry::standard(&build).unwrap();
        Catalog::new(&std::sync::Arc::new(reg), &build)
    }

    fn msg(line: &str) -> String {
        parse(&catalog(), line).unwrap_err().0
    }

    #[test]
    fn empty_and_blank_lines() {
        assert_eq!(parse(&catalog(), "").unwrap(), Line::Empty);
        assert_eq!(parse(&catalog(), "   \t").unwrap(), Line::Empty);
    }

    #[test]
    fn builtins_and_their_arity() {
        let c = catalog();
        assert_eq!(parse(&c, "undo").unwrap(), Line::Undo);
        assert_eq!(
            parse(&c, "save f.toml").unwrap(),
            Line::Save("f.toml".into())
        );
        assert_eq!(
            parse(&c, "help db.stats").unwrap(),
            Line::Help(vec!["db.stats".into()])
        );
        assert_eq!(parse(&c, "exit").unwrap(), Line::Quit);
        assert_eq!(msg("undo now"), "`undo` takes no argument");
        assert_eq!(msg("save"), "`save` takes one file name");
        // The topic words are those of `sc help`.
        assert_eq!(
            parse(&c, "help knob run.seed").unwrap(),
            Line::Help(vec!["knob".into(), "run.seed".into()])
        );
        assert_eq!(
            parse(&c, "help place legalize").unwrap(),
            Line::Help(vec!["place".into(), "legalize".into()])
        );
    }

    #[test]
    fn set_forms() {
        let c = catalog();
        let want = Line::Set {
            name: "run.seed".into(),
            text: "7".into(),
        };
        assert_eq!(parse(&c, "set run.seed=7").unwrap(), want);
        assert_eq!(parse(&c, "set run.seed 7").unwrap(), want);
        assert_eq!(parse(&c, "set run.seed = 7").unwrap(), want);
        assert_eq!(msg("set run.seed"), "`set` needs NAME=VALUE");
        assert_eq!(msg("set =3"), "`set` needs NAME=VALUE");
    }

    #[test]
    fn registry_command_with_typed_params() {
        let c = catalog();
        let l = parse(&c, "io.write_def --def-version 5.8 --out 'a b.def'");
        // The exact params depend on the command; the point is typed values by name.
        match l {
            Ok(Line::Run { id, params }) => {
                assert_eq!(id, "io.write_def");
                assert_eq!(params["def_version"], json!("5.8"));
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(
            parse(&c, "db.stats").unwrap(),
            Line::Run {
                id: "db.stats".into(),
                params: json!({})
            }
        );
    }

    #[test]
    fn space_form_names_the_same_command() {
        let c = catalog();
        assert_eq!(
            parse(&c, "db stats").unwrap(),
            parse(&c, "db.stats").unwrap()
        );
    }

    #[test]
    fn errors_are_messages_not_panics() {
        assert!(msg("db.nope").starts_with("unknown command `db.nope`"));
        assert!(
            msg("db").contains("did you mean db.migrate, db.stats"),
            "{}",
            msg("db")
        );
        assert_eq!(
            msg("db.stats \"open"),
            "the line ends inside a quote or after a backslash"
        );
        assert!(
            msg("db.stats --nope 1").contains("--nope"),
            "{}",
            msg("db.stats --nope 1")
        );
        assert!(msg("db.stats --nope 1").ends_with("(`help db.stats` shows the options)"));
    }

    #[test]
    fn wrong_type_and_missing_required_are_reported() {
        let c = catalog();
        // `--def-version` takes a choice.
        let e = parse(&c, "io.write_def --def-version banana")
            .unwrap_err()
            .0;
        assert!(e.contains("banana"), "{e}");
        let e = parse(&c, "io.read_bookshelf").unwrap_err().0;
        assert!(e.contains("--nodes"), "{e}");
    }

    #[test]
    fn global_options_are_refused() {
        assert_eq!(
            msg("db.stats --set run.seed=1"),
            "`--set` belongs to the whole run; give it to `sc run`"
        );
        assert_eq!(
            msg("db.stats --hermetic"),
            "`--hermetic` belongs to the whole run; give it to `sc run`"
        );
        assert_eq!(
            msg("db.stats --run-dir x"),
            "`--run-dir` belongs to the whole run; give it to `sc run`"
        );
    }

    #[test]
    fn help_flag_gives_text() {
        match parse(&catalog(), "db.stats --help").unwrap() {
            Line::Text(t) => assert!(t.contains("db.stats"), "{t}"),
            other => panic!("{other:?}"),
        }
    }
}
