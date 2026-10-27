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
- `sc watch`, a terminal dashboard (feature `tui`).

It holds no engine or command logic. A command is added to the registry in [sc-app](/crates/sc-app/), and the CLI picks it up. The [command reference](/reference/sc/) is generated from the same registry.

## Watching a run

Build with `cargo build -p sc-cli --features tui`, start a flow with `--run-dir <dir>`, and in a second terminal run `sc watch <dir>`. The dashboard follows `events.jsonl` of the run directory: step status, diagnostics with a severity filter (`f`) and scrolling, and a line in the list for every line it cannot read. It only reads the run directory, so it cannot slow the run. Quit with `q`. Metrics and job budgets are not in the events, so it does not show them.

Design pages: [terminal dashboard](/design/terminal-dashboard/), [flows and step hashes](/design/flows-and-step-hashes/) and [run directory and resume](/design/run-directory-and-resume/). To try it, see [Getting started](/guide/getting-started/).
