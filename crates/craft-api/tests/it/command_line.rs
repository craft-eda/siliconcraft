//! Pure contracts for a single described command, without a registry or executor.
#![cfg(feature = "command_line")]
#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]

use craft_api::command_line::{
    CommandDescriptor, Line, PreparedLine, command_root, find_command, lex, params_from_matches,
    parse_registry_line, prepare_line, quote, registry_path,
};
use serde_json::{Value, json};

fn schema() -> Value {
    json!({"type": "object", "required": ["mode"], "properties": {
        "mode": {"enum": ["Fast", "Slow"]},
        "neg": {"type": "integer"}, "count": {"type": "integer", "minimum": 0},
        "ratio": {"type": "number"}, "on": {"type": ["boolean", "null"]},
        "out": {"type": "string"}, "missing": {"type": "integer", "default": 99},
        "names": {"type": "array", "items": {"type": "string"}},
        "numbers": {"type": "array", "items": {"type": "integer"}},
        "modes": {"type": "array", "items": {"enum": ["Fast", "Slow"]}},
        "cfg": {"type": "object"},
        "bools": {"type": "array", "items": {"type": "boolean"}},
        "nested": {"type": "array", "items": {"type": "array"}},
        "optional": {"anyOf": [{"type": "null"}, {"$ref": "#/$defs/Name"}]},
        "one_optional": {"oneOf": [{"type": "null"}, {"type": "string"}]},
        "choice": {"oneOf": [{"const": "low"}, {"const": "high"}]}
    }, "$defs": {"Name": {"type": "string"}}})
}

fn descriptor<'a>(id: &'a str, schema: &'a Value) -> CommandDescriptor<'a> {
    CommandDescriptor {
        id,
        summary: "A discovered command",
        description: "Full description.",
        params_schema: schema,
        inputs: &[],
        outputs: &["out"],
    }
}

fn parse(text: &str) -> Result<Line, craft_api::command_line::LineError> {
    let schema = schema();
    let PreparedLine::Command { id, args } = prepare_line(["test.describe"].into_iter(), text)?
    else {
        panic!("expected command");
    };
    let root = registry_path(command_root(), descriptor(&id, &schema));
    parse_registry_line(&root, &id, &schema, &args, None)
}

fn params(text: &str) -> Value {
    match parse(text).unwrap() {
        Line::Run { id, params } => {
            assert_eq!(id, "test.describe");
            params
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn discovered_descriptor_needs_only_selected_schema() {
    let line = {
        // The other admitted command has no described schema at all.
        let ids = ["remote.unloaded", "test.describe"];
        let PreparedLine::Command { id, args } = prepare_line(
            ids.into_iter(),
            "test describe --mode Fast --neg -5 --out 'a b.def'",
        )
        .unwrap() else {
            panic!()
        };
        assert_eq!(id, "test.describe");
        let described = schema();
        let root = registry_path(command_root(), descriptor(&id, &described));
        assert!(root.get_version().is_none());
        parse_registry_line(&root, &id, &described, &args, None).unwrap()
    };
    assert_eq!(
        line,
        Line::Run {
            id: "test.describe".into(),
            params: json!({"mode": "Fast", "neg": -5, "out": "a b.def"})
        }
    );
}

#[test]
fn quotes_paths_and_unicode_match_shell() {
    for value in [
        "a b.def",
        "it's",
        "q\"x",
        "back\\slash",
        "",
        "é ü",
        "$HOME",
        "#;*",
    ] {
        let words = lex(&quote(value));
        assert!(!words.open);
        assert_eq!(words.words[0].text, value);
        assert_eq!(
            params(&format!("test.describe --mode Fast --out {}", quote(value))),
            json!({"mode": "Fast", "out": value})
        );
    }
    assert_eq!(
        params(r"test.describe --mode Fast --out a\ b.def"),
        json!({"mode": "Fast", "out": "a b.def"})
    );
    assert_eq!(
        lex(r#""\d+" "a\ b" "q\"r\\s""#)
            .words
            .iter()
            .map(|w| w.text.as_str())
            .collect::<Vec<_>>(),
        [r"\d+", r"a\ b", "q\"r\\s"]
    );
    let text = "é \"ü ö\" 'λ'";
    let words = lex(text).words;
    assert_eq!(
        words
            .iter()
            .map(|w| (&text[w.start..w.end], w.start, w.end))
            .collect::<Vec<_>>(),
        [("é", 0, 2), ("\"ü ö\"", 3, 10), ("'λ'", 11, 15)]
    );
}

#[test]
fn unfinished_lines_preserve_error() {
    for text in [
        "test.describe 'open",
        "test.describe \"open",
        "test.describe x\\",
        "test.describe \"x\\",
    ] {
        assert_eq!(
            parse(text).unwrap_err().0,
            "the line ends inside a quote or after a backslash"
        );
    }
}

#[test]
fn dotted_and_space_ids_and_match_limits() {
    assert_eq!(
        parse("test.describe --mode Fast"),
        parse("test describe --mode Fast")
    );
    let ids = ["a.b", "a.b.c.d", "a.b.c.d.e"];
    assert_eq!(
        find_command(ids.into_iter(), &lex("a b c d e").words),
        Some(("a.b.c.d", 4))
    );
    assert_eq!(
        find_command(ids.into_iter(), &lex("a.b c d e").words),
        Some(("a.b.c.d.e", 4))
    );
    assert_eq!(
        find_command(["a.b.c.d.e"].into_iter(), &lex("a b c d e").words),
        None
    );
    assert_eq!(
        find_command(ids.into_iter(), &lex("a b --out x").words),
        Some(("a.b", 2))
    );
}

#[test]
fn unknown_command_suggestions_are_sorted_and_capped() {
    let complete_sorted_ids = ["db.a", "db.b", "db.c", "db.d", "db.e", "db.f", "other.run"];
    assert_eq!(
        prepare_line(complete_sorted_ids.into_iter(), "db")
            .unwrap_err()
            .0,
        "unknown command `db`; did you mean db.a, db.b, db.c, db.d, db.e?"
    );
    assert_eq!(
        prepare_line(complete_sorted_ids.into_iter(), "absent")
            .unwrap_err()
            .0,
        "unknown command `absent`; `commands` lists them"
    );
}

#[test]
fn typed_optional_and_required_params() {
    assert_eq!(
        params("test.describe --mode Fast --neg -5 --count 7 --ratio -1.5 --on"),
        json!({"mode": "Fast", "neg": -5, "count": 7, "ratio": -1.5, "on": true})
    );
    for value in ["false", "no", "off", "0"] {
        assert_eq!(
            params(&format!("test.describe --mode Slow --on {value}")),
            json!({"mode": "Slow", "on": false})
        );
    }
    assert_eq!(params("test.describe --mode Fast"), json!({"mode": "Fast"}));
    let err = parse("test.describe").unwrap_err().0;
    assert!(err.contains("--mode"), "{err}");
    for (flag, value) in [
        ("mode", "fast"),
        ("count", "-1"),
        ("neg", "1.5"),
        ("ratio", "NaN"),
        ("ratio", "inf"),
        ("ratio", "-inf"),
        ("on", "maybe"),
    ] {
        let text = if flag == "mode" {
            format!("test.describe --mode={value}")
        } else {
            format!("test.describe --mode Fast --{flag}={value}")
        };
        let err = parse(&text).unwrap_err().0;
        assert!(
            err.contains(&format!("--{flag}")) && err.contains(value),
            "{err}"
        );
        assert!(
            err.ends_with("(`help test.describe` shows the options)"),
            "{err}"
        );
    }
    let err = parse("test.describe --mode wrong").unwrap_err().0;
    assert!(
        err.contains("Fast") && err.contains("Slow") && err.contains("wrong"),
        "{err}"
    );
}

#[test]
fn scalar_lists_and_json_fallback() {
    assert_eq!(
        params(
            r#"test.describe --mode Fast --names a,b c --names d --numbers -5 7 --modes Fast Slow --cfg '{"a":1}' --bools '[true,false]' --nested '[[1],[2]]'"#
        ),
        json!({"mode": "Fast", "names": ["a,b", "c", "d"], "numbers": [-5, 7], "modes": ["Fast", "Slow"],
            "cfg": {"a": 1}, "bools": [true, false], "nested": [[1], [2]]})
    );
    let err = parse("test.describe --mode Fast --cfg '{bad}'")
        .unwrap_err()
        .0;
    assert!(
        err.contains("not valid JSON")
            && err.contains("--cfg")
            && err.ends_with("(`help test.describe` shows the options)"),
        "{err}"
    );
}

#[test]
fn optional_refs_preserve_existing_interpretation() {
    assert_eq!(
        params(
            "test.describe --mode Fast --optional name --one-optional other --choice low --on false"
        ),
        json!({"mode": "Fast", "optional": "name", "one_optional": "other", "choice": "low", "on": false})
    );
}

#[test]
fn unknown_flags_and_wrong_types_keep_detail() {
    let err = parse("test.describe --mode Fast --unknown x")
        .unwrap_err()
        .0;
    assert!(
        err.contains("--unknown") && err.ends_with("(`help test.describe` shows the options)"),
        "{err}"
    );
    let matches = clap::Command::new("test")
        .arg(clap::Arg::new("param:neg").long("neg"))
        .try_get_matches_from(["test", "--neg", "wrong storage type"])
        .unwrap();
    let err = params_from_matches(
        &json!({"properties": {"neg": {"type": "integer"}}}),
        &matches,
    )
    .unwrap_err();
    assert_eq!(err.code().as_str(), "API0001");
    assert_eq!(err.severity(), craft_api::diag::Severity::Error);
    assert_eq!(
        err.message,
        "the command line value of `--neg` does not match its parameter type"
    );
}

#[test]
fn line_globals_preserve_policy() {
    for (args, option) in [
        ("--run-dir x", "run-dir"),
        ("--hermetic", "hermetic"),
        ("--set run.seed=1", "set"),
        ("--sarif x", "sarif"),
        ("--trace debug", "trace"),
        (
            "--sarif x --set run.seed=1 --hermetic --run-dir x",
            "run-dir",
        ),
    ] {
        assert_eq!(
            parse(&format!("test.describe --mode Fast {args}"))
                .unwrap_err()
                .0,
            format!("`--{option}` does not apply in the shell")
        );
    }
    for color in ["auto", "always", "never"] {
        assert_eq!(
            params(&format!("test.describe --mode Fast --color {color}")),
            json!({"mode": "Fast"})
        );
    }
    assert_eq!(
        prepare_line(["test.describe"].into_iter(), "--color auto test.describe")
            .unwrap_err()
            .0,
        "unknown command `--color`; `commands` lists them"
    );
    let err = parse("test.describe --mode Fast --live").unwrap_err().0;
    assert!(err.contains("--live"), "{err}");
}

#[test]
fn builtins_and_help_keep_existing_contract() {
    for (text, want) in [
        ("", Line::Empty),
        (" \t", Line::Empty),
        ("undo", Line::Undo),
        ("redo", Line::Redo),
        ("log", Line::Log),
        ("quit", Line::Quit),
        ("exit", Line::Quit),
        ("help", Line::Help(vec![])),
        (
            "help place legalize",
            Line::Help(vec!["place".into(), "legalize".into()]),
        ),
        (
            "help knob run.seed",
            Line::Help(vec!["knob".into(), "run.seed".into()]),
        ),
        ("commands test", Line::Commands(Some("test".into()))),
        ("commands", Line::Commands(None)),
        ("knobs", Line::Knobs(None)),
        ("knobs run", Line::Knobs(Some("run".into()))),
        (
            "set run.seed=7",
            Line::Set {
                name: "run.seed".into(),
                text: "7".into(),
            },
        ),
        (
            "set run.seed 7",
            Line::Set {
                name: "run.seed".into(),
                text: "7".into(),
            },
        ),
        (
            "set run.seed = 7",
            Line::Set {
                name: "run.seed".into(),
                text: "7".into(),
            },
        ),
        ("unset run.seed", Line::Unset("run.seed".into())),
        ("save 'a b.toml'", Line::Save("a b.toml".into())),
        ("explain API0001", Line::Explain("API0001".into())),
    ] {
        assert_eq!(
            prepare_line(["test.describe"].into_iter(), text).unwrap(),
            PreparedLine::Action(want),
            "{text}"
        );
    }
    for (text, want) in [
        ("undo x", "`undo` takes no argument"),
        ("redo x", "`redo` takes no argument"),
        ("log x", "`log` takes no argument"),
        ("quit x", "`quit` takes no argument"),
        ("exit x", "`exit` takes no argument"),
        ("save", "`save` takes one file name"),
        ("unset", "`unset` takes one knob name"),
        ("explain x y", "`explain` takes one code"),
        ("knobs x y", "`knobs` takes at most one argument"),
        ("commands x y", "`commands` takes at most one argument"),
        ("set =7", "`set` needs NAME=VALUE"),
    ] {
        assert_eq!(
            prepare_line(["test.describe"].into_iter(), text)
                .unwrap_err()
                .0,
            want
        );
    }
    let schema = schema();
    let root = registry_path(command_root(), descriptor("test.describe", &schema));
    for flag in ["-h", "--help"] {
        assert_eq!(
            parse_registry_line(
                &root,
                "test.describe",
                &schema,
                &[flag.into()],
                Some("FULL PAGE")
            )
            .unwrap(),
            Line::Text("FULL PAGE".into())
        );
        let Line::Text(text) =
            parse_registry_line(&root, "test.describe", &schema, &[flag.into()], None).unwrap()
        else {
            panic!()
        };
        assert!(text.contains("--mode") && text.contains("--out"), "{text}");
    }
}
