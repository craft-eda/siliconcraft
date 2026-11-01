# sc-cli

## Purpose

Layer 5, see `xtask/layers.toml`. Owns the `sc` command line: the clap command tree generated from the registry (`args.rs`), output and exit codes, `sc explain`, the flow entry point (`lib.rs`, `main.rs`) and Unix checkpoint-serving entry points (`serving.rs`).

- It holds no engine or command logic. A command is added to the registry in `sc-app`, and the CLI picks it up.
- `serve` supplies the actual registry, build and workers to one checked Session owner. Checkpoint mode executes Query commands in a temporary store; explicit `--live --command-run DIR` claims a fresh run and enables mutations. Both preserve source checkpoint bytes and emit the resolved history policy. Signal drain joins the writer before releasing store/discovery ownership.
- Design pages: `design/tools-and-ui/flows-and-step-hashes.mdx`, `design/tools-and-ui/run-directory-and-resume.mdx`, `design/tools-and-ui/terminal-dashboard.mdx`, `design/tools-and-ui/interactive-shell.mdx`, `design/tools-and-ui/command-help.mdx`.

## Invariants

- Each registry command becomes a nested subcommand (`db.stats` is `sc db stats`). Options come from the top-level `properties` of the params schema through `sc-api::command_line`, enabled for ordinary CLI arguments too. `args.rs` owns the registry tree, process commands and real build version; shared builders own root/global and leaf/schema parsing. No command has a hand-written option.
- `run` takes the registry, the build id, the loaded worker manifest (`Workers::from_env()` in `main.rs`; an error fails a run with its code, not help or `sc explain`), `color_auto`, the arguments and the two output streams, so tests inject all of them. `main_with` and `main.rs` read the terminal, `NO_COLOR` and the real streams.
- An unknown code given to `sc explain` is an error (`explain_unknown`).
- `sc help [TOPIC...]` prints the full help of a command (`place.legalize` or `place legalize`), of a knob (`help knob NAME`), or of a built-in command or group from the clap tree; the list of commands and of knobs without a topic. `sc <command> --help` prints the same page as `sc help <command>` (`help_target` in `lib.rs` finds the command before clap parses; `-h` keeps the short clap help). The text comes from `sc_app::help` and is wrapped to the terminal width (at most 100) with bold titles when standard output is a terminal and `NO_COLOR` is unset, else at 80 columns with no escapes. An unknown topic is `APP0414`. `help` in `sc shell` takes the same words (`help knob run.seed`, `help place legalize`), shows the same pages (`shell/catalog.rs`) and raises `APP0414` for an unknown topic.
- `sc flow run FILE --print-output` prints the output of the last step as JSON, as a single command does; it prints nothing if that step produced none (it failed or is disabled), never the output of an earlier step. The help examples use it.
- `--hermetic` rejects Python hooks (`hermetic_rejects_python_hook` in `tests/cli.rs`).
- `tests/sky130.rs` needs `SC_SKY130_HD`, which `nix develop` sets.
- `sc watch` (`src/watch/`, feature `tui`, off by default) is display only: it opens `events.jsonl` read-only, never writes into the run directory, uses no thread and no clock. Reading is capped (line, poll, lists, text); a bad line is a row in the list, never a panic. Keep the model and `tail.rs` free of terminal code. Run its tests with `--features tui`; `cargo xtask ci` does.
- `sc shell` (`src/shell/`, feature `shell`, off by default) is display only: it writes no run directory of the user and no event log; its checkpoints are in one temporary folder, removed on exit, SIGTERM and SIGHUP (`signals.rs`), and at most 200 lines are kept. A line is one registry command parsed by the clap tree of `args.rs` (no hand-written options, no scripting), appended as step `sN` of a growing flow and run alone by `Session::run_flow`; a failed step is dropped. `undo` and `redo` move steps between the flow and a stack; `save` writes `Flow::to_toml` through a temporary file and never replaces a file; path params are made absolute when the line is accepted. A bad line is `APP0406`, never a panic; `sc shell` refuses `--hermetic`, `--set`, `--run-dir` and `--sarif` (`APP0413`). `run` never starts `sc watch` or `sc shell` (`APP0405`); `main_with` passes the real terminal state, so tests are hermetic. Only `term.rs` uses reedline; keep the lexer, parser, catalog, completer and engine free of terminal code. History is outside any run directory (`mod.rs`). Run its tests with `--features shell`; `cargo xtask ci` does (`--features tui,shell`).

## Recurring mistakes

- Diagnostics reach the user with their codes and spans. Do not turn an error into a plain string.
- The shell's lexer imports and line adapter use `sc-api::command_line`; keep one lexer, ID matcher and schema conversion. Catalog, full help, completion, history and terminal ownership stay here.
- Do not add a default in the CLI that the command does not publish. A value not given stays absent.
- Assert exit codes as well as output.
- `serve` and `rpc-proxy` are builtin process entry points. Publication and discovery stay in `sc-app`; wire relay and remote process transport stay in `sc-view`. Protocol bytes use stdout and registered diagnostics use stderr. Flow-only options are refused. `serve` joins and cleans up on SIGINT, SIGTERM or SIGHUP.
- Local command services advertise application protocol 1.6, final command metrics, admitted observations and read-only exact-leased journal rows; fixed framing stays 1.0. Executable/client tests use matching builds and own their exact temporary service children. Observation traffic does not consume an inspection lease or replace a command terminal.
