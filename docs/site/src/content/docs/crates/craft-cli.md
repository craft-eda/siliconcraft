---
title: craft-cli
description: The siliconcraft command line.
---

Layer 6. The program `siliconcraft` is `main` of the package [siliconcraft](/crates/siliconcraft/); this crate is its library.

`craft-cli` owns the `siliconcraft` command line:

- the clap command tree, generated from the registry,
- output and exit codes,
- `siliconcraft explain`,
- `siliconcraft run`, the entry point for flow files and the interactive session,
- `siliconcraft watch`, the live view of a run directory,
- the terminal UI (default feature `tui`).

It holds no engine or command logic. A command is added to the registry in [sc-app](/crates/sc-app/), and the CLI picks it up. The [command reference](/reference/siliconcraft/) is generated from the same registry.

## Running a flow

`siliconcraft run FLOW` runs a flow file and exits with its status. In a terminal the run is drawn live; with standard output redirected it prints one plain result line per step with its diagnostics. Every run writes a run directory, `--run-dir DIR` or the next number under `./.sc/runs/`. `--from`, `--to`, `--input-run` and `--print-output` select steps, resume and print the output of the last step. `--library-folder DIR` (repeatable) names a folder that `source` and `glob` of a flow script may read besides the folder of the script. A run also writes `phases.json` with the time of every step phase; `--no-phases` leaves it out ([phase recording](/design/platform/phase-recording/)).

## The interactive session

`siliconcraft run` without a flow, in a terminal, starts an interactive session; `siliconcraft run -i FLOW` runs the flow first. Each line is one registry command with its options, as in `siliconcraft <command>`, for example `io.read_bookshelf --nodes a.nodes --nets a.nets --pl a.pl --scl a.scl --sclib a.sclib` and then `db.stats`, and runs as the next step `sN` of the run. Tab completes command ids, options, enumerated values, knob names and file names. `set NAME=VALUE` sets a knob for the lines that follow. `undo` and `redo` move the last step out of and back into the session, and `save FILE` writes the steps as a flow file that `siliconcraft run FILE` replays to the same step hashes. A line typed while a step runs is queued. `Esc` or `Ctrl-C` cancels the running step, `Ctrl-T` shows the trace pane, `Ctrl-D` quits.

## Watching a run

Run `siliconcraft watch <dir>` in a second terminal on the run directory of a running or finished run. It follows `events.jsonl` and `stream.jsonl` and draws the same view as `siliconcraft run`. It only reads the run directory, so it cannot slow the run.

Design pages: [terminal UI](/design/tools-and-ui/terminal-ui/), [flows and step hashes](/design/tools-and-ui/flows-and-step-hashes/) and [run directory and resume](/design/tools-and-ui/run-directory-and-resume/). To try it, see [Getting started](/guide/getting-started/).
