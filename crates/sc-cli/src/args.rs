//! The clap command tree, generated from the registry.
//!
//! Registry options and global definitions use the shared optional API parser.
//! This module owns process commands and the actual build version.

use std::collections::BTreeMap;

use clap::{Arg, ArgAction, Command, ValueHint, value_parser};
use sc_api::command_line::{CommandDescriptor, command_root, registry_branch, registry_leaf};
use sc_app::{BuildId, Registry};

pub use sc_api::command_line::params_from_matches;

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
    for (n, node) in tree {
        root = root.subcommand(node_command(&n, &n, node));
    }
    root
}
