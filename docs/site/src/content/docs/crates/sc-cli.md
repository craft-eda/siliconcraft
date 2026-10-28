---
title: sc-cli
description: The sc command line.
---

Layer 5.

`sc-cli` owns the `sc` command line:

- the clap command tree, generated from the registry,
- output and exit codes,
- `sc explain`,
- the flow entry point (`sc flow run`),
- `sc watch`, a terminal dashboard (feature `tui`),
- `sc shell`, an interactive console (feature `shell`).

It holds no engine or command logic. A command is added to the registry in [sc-app](/crates/sc-app/), and the CLI picks it up. The [command reference](/reference/sc/) is generated from the same registry.

## Watching a run

Build with `cargo build -p sc-cli --features tui`, start a flow with `--run-dir <dir>`, and in a second terminal run `sc watch <dir>`. The dashboard follows `events.jsonl` of the run directory: step status, diagnostics with a severity filter (`f`) and scrolling, and a line in the list for every line it cannot read. It only reads the run directory, so it cannot slow the run. Quit with `q`. Metrics and job budgets are not in the events, so it does not show them.

## The interactive shell

Build with `cargo build -p sc-cli --features shell` and run `sc shell` in a terminal. Each line is one registry command with its options, as in `sc <command>`, for example `io.read_bookshelf --nodes a.nodes --nets a.nets --pl a.pl --scl a.scl --sclib a.sclib` and then `db.stats`. Tab completes command ids, options, enumerated values, knob names and file names, and shows the first sentence of the command doc; `help <command>` lists the options. `set NAME=VALUE` sets a knob for the lines that follow. `undo` and `redo` move the last line out of and back into the session, and `save FILE` writes the lines as a flow file that `sc flow run` replays to the same step hashes. The line history is kept in `$XDG_STATE_HOME/siliconcraft/shell-history` (or under `~/.local/state`); `--no-history` keeps none. Ctrl-C while a command runs cancels it; the temporary folder of the session is removed on exit, SIGTERM and SIGHUP, and the session keeps at most 200 lines. The shell writes no run directory of yours, refuses `--hermetic`, `--set`, `--run-dir` and `--sarif`, and does not attach to a running job.

Design pages: [interactive shell](/design/tools-and-ui/interactive-shell/), [terminal dashboard](/design/tools-and-ui/terminal-dashboard/), [flows and step hashes](/design/tools-and-ui/flows-and-step-hashes/) and [run directory and resume](/design/tools-and-ui/run-directory-and-resume/). To try it, see [Getting started](/guide/getting-started/).
