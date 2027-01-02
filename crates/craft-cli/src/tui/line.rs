//! Registry and full-help adapter for the shared pure line parser.

use super::catalog::Catalog;
pub(crate) use craft_api::command_line::{BUILTINS, Line, LineError};
use craft_api::command_line::{PreparedLine, parse_registry_line, prepare_line};

pub(crate) fn parse(cat: &Catalog, text: &str) -> Result<Line, LineError> {
    match prepare_line(cat.ids(), text)? {
        PreparedLine::Action(action) => Ok(action),
        PreparedLine::Command { id, args } => {
            let cmd = cat
                .command(&id)
                .ok_or_else(|| LineError(format!("unknown command `{id}`")))?;
            let help = cat.help(&id);
            parse_registry_line(cat.root(), &cmd.id, &cmd.schema, &args, help.as_deref()).map_err(
                |error| {
                    LineError(error.0.replace(
                        "does not apply in the shell",
                        "belongs to the whole run; give it to `siliconcraft run`",
                    ))
                },
            )
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use craft_cmd_base::BuildId;
    use sc_app::Registry;
    use serde_json::json;

    #[derive(serde::Deserialize, schemars::JsonSchema)]
    enum Mode {
        Fast,
        Slow,
    }

    #[derive(serde::Deserialize, schemars::JsonSchema)]
    #[allow(dead_code, reason = "only the fixture schema is used")]
    struct Config {
        n: u32,
    }

    #[derive(serde::Deserialize, schemars::JsonSchema)]
    #[allow(dead_code, reason = "only the fixture schema is used")]
    struct TypedParams {
        /// The mode.
        mode: Mode,
        /// A signed count.
        neg: Option<i64>,
        /// An unsigned count.
        count: Option<u64>,
        /// A ratio.
        ratio: Option<f64>,
        /// A switch.
        on: Option<bool>,
        /// An output path.
        out: Option<String>,
        /// Names in order.
        names: Option<Vec<String>>,
        /// An explicit JSON object.
        cfg: Option<Config>,
    }

    struct TypedCmd;

    impl craft_api::command::Command<craft_kernel::Ctx> for TypedCmd {
        type Params = TypedParams;
        type Output = ();

        fn meta(&self) -> craft_api::command::CommandMeta {
            use craft_api::command::{CommandKind, CommandMeta, Stability};
            CommandMeta::new(
                "test.describe",
                "A typed fixture.",
                CommandKind::Query,
                Stability::Experimental,
                &[],
                &[],
            )
            .with_outputs(&["out"])
            .with_plain_strings(&["names"])
            .with_stub_help()
        }

        fn run(
            &self,
            _: &mut craft_kernel::Ctx,
            _: TypedParams,
        ) -> Result<(), craft_api::diag::Diagnostic> {
            Ok(())
        }
    }

    fn typed_catalog() -> (Catalog, clap::Command) {
        use craft_api::command::Registry as _;
        use craft_api::command_line::{CommandDescriptor, command_root, registry_path};
        let build = BuildId::from_parts("0.0.0", Some("0123456789ab"), false);
        let mut reg = Registry::standard(&build).unwrap();
        reg.add(Box::new(TypedCmd));
        let reg = std::sync::Arc::new(reg.finish().unwrap());
        let cat = Catalog::new(&reg, &build);
        let cmd = reg
            .commands()
            .find(|c| c.meta().id == "test.describe")
            .unwrap();
        let schema = cmd.params_schema();
        let meta = cmd.meta();
        let single = registry_path(
            command_root(),
            CommandDescriptor {
                id: meta.id,
                summary: meta.summary,
                description: meta.description,
                params_schema: &schema,
                inputs: meta.inputs,
                outputs: meta.outputs,
            },
        );
        (cat, single)
    }

    #[test]
    fn cli_and_discovered_leaf_semantics_match() {
        use craft_api::command_line::{lex, params_from_matches};
        let (cat, single) = typed_catalog();
        let cmd = cat.command("test.describe").unwrap();
        let schema = &cmd.schema;
        for (text, want) in [
            ("--mode Fast", json!({"mode": "Fast"})),
            (
                "--mode Slow --neg -5 --count 7 --ratio -1.5 --on false",
                json!({"mode": "Slow", "neg": -5, "count": 7, "ratio": -1.5, "on": false}),
            ),
            (
                "--mode Fast --on --out 'é ü.def' --names a,b c --names d",
                json!({"mode": "Fast", "on": true, "out": "é ü.def", "names": ["a,b", "c", "d"]}),
            ),
            (
                r#"--mode Fast --cfg '{"n":7}'"#,
                json!({"mode": "Fast", "cfg": {"n": 7}}),
            ),
        ] {
            let args: Vec<String> = lex(text).words.into_iter().map(|w| w.text).collect();
            let command_line = [
                vec!["siliconcraft".into(), "test".into(), "describe".into()],
                args.clone(),
            ]
            .concat();
            let matches = cat
                .root()
                .clone()
                .try_get_matches_from(command_line)
                .unwrap();
            let leaf = matches.subcommand().unwrap().1.subcommand().unwrap().1;
            assert_eq!(params_from_matches(schema, leaf).unwrap(), want, "{text}");
            let want = Line::Run {
                id: "test.describe".into(),
                params: want,
            };
            assert_eq!(
                parse(&cat, &format!("test.describe {text}")).unwrap(),
                want,
                "{text}"
            );
            assert_eq!(
                parse(&cat, &format!("test describe {text}")).unwrap(),
                want,
                "{text}"
            );
            assert_eq!(
                parse_registry_line(&single, &cmd.id, schema, &args, None).unwrap(),
                want,
                "{text}"
            );
        }
        for flag in ["-h", "--help"] {
            assert_eq!(
                parse(&cat, &format!("test.describe {flag}")).unwrap(),
                Line::Text(cat.help("test.describe").unwrap())
            );
        }
    }

    #[test]
    fn cli_and_discovered_leaf_failures_match() {
        use craft_api::command_line::lex;
        let (cat, single) = typed_catalog();
        let cmd = cat.command("test.describe").unwrap();
        let schema = &cmd.schema;
        for (text, detail) in [
            ("", "--mode"),
            ("--mode wrong", "wrong"),
            ("--mode Fast --cfg '{bad}'", "not valid JSON"),
            ("--mode Fast --unknown x", "--unknown"),
            ("--mode Fast --count -1", "--count"),
            ("--mode Fast --on maybe", "maybe"),
        ] {
            let args: Vec<String> = lex(text).words.into_iter().map(|w| w.text).collect();
            let command_line = [
                vec!["siliconcraft".into(), "test".into(), "describe".into()],
                args.clone(),
            ]
            .concat();
            let full = cat
                .root()
                .clone()
                .try_get_matches_from(command_line.clone())
                .unwrap_err();
            let one = single
                .clone()
                .try_get_matches_from(command_line)
                .unwrap_err();
            assert_eq!(full.kind(), one.kind(), "{text}");
            assert!(full.to_string().contains(detail), "{full}");
            assert!(one.to_string().contains(detail), "{one}");
            let shell = parse(&cat, &format!("test.describe {text}")).unwrap_err();
            let discovered =
                parse_registry_line(&single, &cmd.id, schema, &args, None).unwrap_err();
            assert_eq!(shell, discovered, "{text}");
            assert!(
                shell.0.contains(detail)
                    && shell
                        .0
                        .ends_with("(`help test.describe` shows the options)"),
                "{}",
                shell.0
            );
        }
        for text in ["--run-dir x", "--hermetic", "--set run.seed=7", "--sarif x"] {
            let args: Vec<String> = lex(&format!("--mode Fast {text}"))
                .words
                .into_iter()
                .map(|w| w.text)
                .collect();
            let shell = parse(&cat, &format!("test.describe --mode Fast {text}")).unwrap_err();
            assert_eq!(
                parse_registry_line(&single, &cmd.id, schema, &args, None)
                    .unwrap_err()
                    .0
                    .replace(
                        "does not apply in the shell",
                        "belongs to the whole run; give it to `siliconcraft run`",
                    ),
                shell.0
            );
            assert!(
                shell
                    .0
                    .ends_with("belongs to the whole run; give it to `siliconcraft run`"),
                "{}",
                shell.0
            );
        }
    }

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
        // The topic words are those of `siliconcraft help`.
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
                assert_eq!(params, json!({"def_version": "5.8", "out": "a b.def"}));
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
            msg("db.stats --trace debug"),
            "`--trace` belongs to the whole run; give it to `siliconcraft run`"
        );
        assert_eq!(
            msg("db.stats --sarif report.json"),
            "`--sarif` belongs to the whole run; give it to `siliconcraft run`"
        );
        assert_eq!(
            msg("db.stats --sarif report.json --set run.seed=1 --hermetic --run-dir x"),
            "`--run-dir` belongs to the whole run; give it to `siliconcraft run`"
        );
        for color in ["auto", "always", "never"] {
            assert_eq!(
                parse(&catalog(), &format!("db.stats --color {color}")).unwrap(),
                Line::Run {
                    id: "db.stats".into(),
                    params: json!({})
                }
            );
        }
        assert_eq!(
            msg("db.stats --set run.seed=1"),
            "`--set` belongs to the whole run; give it to `siliconcraft run`"
        );
        assert_eq!(
            msg("db.stats --hermetic"),
            "`--hermetic` belongs to the whole run; give it to `siliconcraft run`"
        );
        assert_eq!(
            msg("db.stats --run-dir x"),
            "`--run-dir` belongs to the whole run; give it to `siliconcraft run`"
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
