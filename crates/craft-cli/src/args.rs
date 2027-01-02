//! The clap command tree, generated from the registry.
//!
//! Registry options and global definitions use the shared optional API parser.
//! This module owns process commands and the actual build version.

use std::collections::BTreeMap;
use std::ffi::OsString;

use clap::{Arg, ArgAction, ArgMatches, Command, ValueHint, value_parser};
use craft_api::command_line::{
    CommandDescriptor, STATUS_NOTICE, command_root, registry_branch, registry_leaf,
};
use craft_cmd_base::BuildId;
use sc_app::Registry;

pub use craft_api::command_line::params_from_matches;

/// The registry checks that a command ID never prefixes another command ID.
enum Node {
    Leaf(Box<Command>),
    Branch(BTreeMap<String, Node>),
}

fn insert(tree: &mut BTreeMap<String, Node>, parts: &[&str], cmd: Command) {
    let Some((first, rest)) = parts.split_first() else {
        return;
    };
    if rest.is_empty() {
        tree.insert((*first).to_owned(), Node::Leaf(Box::new(cmd)));
    } else if let Node::Branch(sub) = tree
        .entry((*first).to_owned())
        .or_insert_with(|| Node::Branch(BTreeMap::new()))
    {
        insert(sub, rest, cmd);
    }
}

fn node_command(name: &str, prefix: &str, node: Node) -> Command {
    match node {
        Node::Leaf(cmd) => *cmd,
        Node::Branch(sub) => registry_branch(
            name,
            prefix,
            sub.into_iter()
                .map(|(n, child)| node_command(&n, &format!("{prefix}.{n}"), child)),
        ),
    }
}

/// `siliconcraft run`: a flow file in batch, or the interactive session.
fn run_command() -> Command {
    let flow = Arg::new("flow")
        .value_name("FLOW")
        .value_hint(ValueHint::FilePath)
        .help("The flow file (TOML)");
    // Without the terminal UI there is no interactive session, so a flow is required.
    let flow = flow.required(!cfg!(feature = "tui"));
    let mut c = Command::new("run")
        .about("Run a flow file, or work interactively")
        .long_about(
            "Run a flow file and exit with its status: with a terminal the run is drawn live, \
             without one the result lines are printed as plain text. Without a flow, `siliconcraft run` \
             starts an interactive session: each line is a registry command with its options, \
             run as the next step of the run's flow; `undo`, `redo` and `save FILE` are built \
             in. `-i FLOW` runs the flow and then stays at the prompt. Every mode writes a run \
             directory, `./.sc/runs/<NNN>` unless `--run-dir` names one.",
        )
        .arg(flow)
        .arg(
            Arg::new("from")
                .long("from")
                .value_name("STEP")
                .requires("flow")
                .help("Start at this step"),
        )
        .arg(
            Arg::new("to")
                .long("to")
                .value_name("STEP")
                .requires("flow")
                .help("Stop after this step"),
        )
        .arg(
            Arg::new("print_output")
                .long("print-output")
                .action(ArgAction::SetTrue)
                .requires("flow")
                .help("Print the output of the last step as JSON, like a single command does"),
        )
        .arg(
            Arg::new("no_phases")
                .long("no-phases")
                .action(ArgAction::SetTrue)
                .help("Do not record the time of the step phases in `phases.json`"),
        )
        .arg(
            Arg::new("input_run")
                .long("input-run")
                .value_name("DIR")
                .value_hint(ValueHint::DirPath)
                .requires("flow")
                .help("The run directory to resume from"),
        )
        .arg(
            Arg::new("library_folder")
                .long("library-folder")
                .value_name("DIR")
                .value_hint(ValueHint::DirPath)
                .action(ArgAction::Append)
                .requires("flow")
                .help("A folder that `source` and `glob` of a flow script may read besides the folder of the script (repeatable)"),
        );
    if cfg!(feature = "tui") {
        c = c.arg(
            Arg::new("interactive")
                .short('i')
                .long("interactive")
                .action(ArgAction::SetTrue)
                .requires("flow")
                .conflicts_with("print_output")
                .help("Run the flow, then stay at the prompt with its steps in the session"),
        );
    }
    c
}

/// `siliconcraft help`, the full text of a command or a knob.
fn help_command() -> Command {
    Command::new("help")
        .about("Show the full help of a command or a knob")
        .long_about(
            "Show the help of a command (`siliconcraft help place.legalize` or `siliconcraft help place legalize`), \
             of a knob (`siliconcraft help knob place.global.max_iters`) or of a pass \
             (`siliconcraft help pass clock_gate`). Without a topic it lists the commands; `siliconcraft help \
             knob` lists the knobs and `siliconcraft help pass` the passes. The text is the same as `siliconcraft <command> \
             --help` and the generated command reference.",
        )
        .arg(
            Arg::new("topic")
                .value_name("TOPIC")
                .num_args(0..)
                .help("A command, `knob` and a knob name, `pass` and a pass name, or a built-in command such as `run`"),
        )
}

/// The matches of the subcommand that runs, with the `--set` values of the whole line.
pub(crate) struct Leaf<'a> {
    matches: &'a ArgMatches,
    /// The `--set` values, see [`sets_of_every_level`].
    pub(crate) set: Vec<String>,
}

impl<'a> Leaf<'a> {
    /// `matches` are those of the last subcommand of `line`.
    #[allow(clippy::expect_used, reason = "both trees accept the same lines")]
    pub(crate) fn new(
        matches: &'a ArgMatches,
        reg: &Registry,
        build: &BuildId,
        line: &[OsString],
    ) -> Self {
        let set = if matches.contains_id("set") {
            sets_of_every_level(command(reg, build), line).expect("the line parsed before")
        } else {
            Vec::new()
        };
        Self { matches, set }
    }
}

impl std::ops::Deref for Leaf<'_> {
    type Target = ArgMatches;

    fn deref(&self) -> &ArgMatches {
        self.matches
    }
}

/// The `--set` values of `args`, in the order of the line: those before a subcommand, then those
/// after it, so the later one wins. clap keeps the values of one level only for a global
/// argument, so this reads the line again with one `--set` per level of the tree `cmd`. `None`
/// if the line does not parse.
fn sets_of_every_level(cmd: Command, args: &[OsString]) -> Option<Vec<String>> {
    let set = cmd
        .get_arguments()
        .find(|a| a.get_id() == "set")?
        .clone()
        .global(false);
    let matches = set_per_level(cmd.mut_arg("set", |a| a.global(false)), &set)
        .try_get_matches_from(args)
        .ok()?;
    let mut out = Vec::new();
    let mut level = Some(&matches);
    while let Some(m) = level {
        out.extend(m.get_many::<String>("set").into_iter().flatten().cloned());
        level = m.subcommand().map(|(_, sub)| sub);
    }
    Some(out)
}

/// Gives every subcommand below `cmd` its own `set`.
fn set_per_level(cmd: Command, set: &Arg) -> Command {
    let names: Vec<String> = cmd
        .get_subcommands()
        .map(|c| c.get_name().to_owned())
        .collect();
    names.into_iter().fold(cmd, |cmd, name| {
        cmd.mut_subcommand(name, |c| set_per_level(c.arg(set.clone()), set))
    })
}

/// The `siliconcraft` command tree: the built-ins `run`, `help`, `explain`, `tiles` and (with the `tui`
/// feature) `watch`, and one subcommand per registry command.
#[must_use]
#[allow(
    clippy::too_many_lines,
    reason = "one tree of built-in and registry commands"
)]
pub fn command(reg: &Registry, build: &BuildId) -> Command {
    let mut tree = BTreeMap::new();
    for cmd in reg.commands() {
        let meta = cmd.meta();
        let schema = cmd.params_schema();
        let parts: Vec<_> = meta.id.split('.').collect();
        let leaf = registry_leaf(
            parts.last().copied().unwrap_or(""),
            CommandDescriptor {
                id: meta.id,
                summary: meta.summary,
                description: meta.description,
                params_schema: &schema,
                inputs: meta.inputs,
                outputs: meta.outputs,
            },
        );
        insert(&mut tree, &parts, leaf);
    }
    let mut root = command_root()
        .version(build.text.clone())
        .long_version(format!("{}\n{}", build.text, STATUS_NOTICE))
        .subcommand(run_command())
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
    root = root.subcommand(
        Command::new("serve")
            .about("Serve the tiles and the inspection queries of a checkpoint over HTTP")
            .long_about(
                "Load a checkpoint, build or reuse its tile pyramid in `DIR/tiles/` and serve \
                 it on `DIR/session.sock` (mode 0600), with `DIR/session.json` for clients. \
                 Stops on SIGINT or SIGTERM and removes the socket and the record.",
            )
            .arg(
                Arg::new("checkpoint")
                    .required(true)
                    .value_name("CHECKPOINT")
                    .value_hint(ValueHint::FilePath),
            )
            .arg(
                Arg::new("run")
                    .long("run")
                    .required(true)
                    .value_name("DIR")
                    .value_hint(ValueHint::DirPath)
                    .help("The run directory: owned by you, not writable by others"),
            )
            .arg(
                Arg::new("threads")
                    .long("threads")
                    .value_parser(value_parser!(usize))
                    .default_value("0")
                    .help("Threads of the pyramid build; 0 uses all cores"),
            )
            .arg(
                Arg::new("on_demand")
                    .long("on-demand")
                    .action(clap::ArgAction::SetTrue)
                    .conflicts_with("live")
                    .help("Build no pyramid: build each tile when a client asks for it and keep the last ones in memory"),
            )
            .arg(
                Arg::new("hermetic")
                    .long("hermetic")
                    .action(clap::ArgAction::SetTrue)
                    .help("Reject a checkpoint written by another build or other worker pins"),
            )
            .arg(
                Arg::new("exit_on_stdin_close")
                    .long("exit-on-stdin-close")
                    .action(clap::ArgAction::SetTrue)
                    .help("Stop when standard input reaches its end (a client that owns this process closes it)"),
            )
            .arg(
                Arg::new("live")
                    .long("live")
                    .action(clap::ArgAction::SetTrue)
                    .requires("work")
                    .help("Run commands on a session (POST /v1/command) and publish the new pyramid after each"),
            )
            .arg(
                Arg::new("work")
                    .long("work")
                    .value_name("DIR")
                    .value_hint(ValueHint::DirPath)
                    .requires("live")
                    .help("The run directory of the session (checkpoints and scratch); it must not exist"),
            )
            .arg(
                Arg::new("history_commands")
                    .long("history-commands")
                    .value_parser(value_parser!(usize))
                    .requires("live")
                    .help("The most accepted commands the session keeps and can undo (200 when not given; a note names the value in use)"),
            ),
    );
    root = root.subcommand(
        Command::new("tiles")
            .about("Build the tile pyramid of a checkpoint")
            .subcommand_required(true)
            .subcommand(
                Command::new("stats")
                    .about("Count vector, raster and raster-with-overlay tiles per level and layer")
                    .arg(
                        Arg::new("archive")
                            .required(true)
                            .value_name("ARCHIVE.sctiles"),
                    ),
            )
            .subcommand(
                Command::new("build")
                    .about("Write the .sctiles archive of a checkpoint and print a JSON report")
                    .arg(
                        Arg::new("checkpoint")
                            .required(true)
                            .value_name("CHECKPOINT"),
                    )
                    .arg(
                        Arg::new("output")
                            .short('o')
                            .long("output")
                            .required(true)
                            .value_name("OUT.sctiles")
                            .value_hint(ValueHint::FilePath),
                    )
                    .arg(
                        Arg::new("threads")
                            .long("threads")
                            .value_parser(value_parser!(usize))
                            .default_value("0")
                            .help("Worker threads; 0 uses all cores"),
                    ),
            ),
    );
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
    for (n, node) in tree {
        root = root.subcommand(node_command(&n, &n, node));
    }
    root
}
