---
title: Flow scripts
description: A flow as a script that runs commands in one process, with a language-neutral core and front ends per language.
---

A flow can be a script. The script calls registry commands one after the other in one process, reads their outputs and decides what to run next: retries, sweeps, decisions per design. TOML flows stay the main way to write a flow. A script is for what a TOML flow cannot express.

There are two layers. The **core** (`sc_app::script`) knows no language. It runs a command on the design in memory, names the step, returns the output as a value and maps errors. A **front end** binds one language to the core. It reads the call table, turns each command call of the script into a core call, and converts values to and from the types of its language.

```mermaid
flowchart TD
  script["Script file"] --> fe["Front end (one per language)"]
  fe -->|"call: command, arguments, procedures, position"| core["Core: call table, step paths, values"]
  core -->|"one checked step"| session["Session: step span, phases, policy, contracts, record"]
  session -->|"output JSON"| core
  core -->|"value or script error"| fe
```

## Decisions

### Where the core lives

The core is the module `script` of `sc-app`. It needs the private step entry point of the session (`Session::run_checked_step`) and the accepted design state of the session, which a separate crate could not reach without making them public. Front ends live in crates of their own and use only the public API of the module.

### One script is one run

`sc run <file>` picks the front end by the file extension (`.tcl` for Tcl); any other file is a TOML flow. A build without the front end of the extension gives `APP1301`, naming the extension and the cargo feature that enables it. No front end is built in yet.

A script is one run: one run id, one session, one run directory, no child process, no journal and no step cache. `--from`, `--to`, `--input-run` and `-i` select or resume the steps of a TOML flow and are `APP1302` with a script.

### Every call is a checked step

Each command call is a one-step flow, prepared from the facts and the checkpoint hash of the design in memory, as an interactive line is. It runs through `run_checked_step`, the one place that opens the step span, so a call has the phases, the trace, the severity policy, the contract check and the record of a flow step. The core opens no span and writes no live event of its own. The thread pool is built once per run from the global knobs, since a script cannot change them between calls.

The hash of a call is the step hash of a flow: the hash of the design before it, the command, the step path, the knobs and the input files. A script whose calls have the same commands, parameters and step paths as a TOML flow gives the same step hashes, outputs and design.

### No checkpoint between calls

The store of a script session saves nothing: `run_checked_step` records the hash and the facts of the call as the accepted state, and the design stays in memory. A failed call puts the design back from a command checkpoint in memory ([Accepted command recovery](/design/platform/command-recovery/)), so a front end that catches the error goes on from the design before the call. If that fails, the call gives `APP1314` and so does every later call.

`checkpoint.save name` writes the design in memory to `checkpoints/<name>.sckpt` of the run directory, with its hash and facts. `checkpoint.load path` replaces the design in memory with a checkpoint file. These are the only resume: a run that loads the checkpoint goes on with the same design hash, so its next calls have the hashes they had in the run that saved it.

### The call table

The call table has one entry per registry command, generated from the command's parameter schema: each parameter with its type (bool, integer, number, string, one of a set of names, a list, or a value the command reads as JSON), whether it is required or may be null, its default and its help. A new command needs no binding code in any front end.

The core checks each call against its entry, with the position the front end passes in: an unknown command is `APP1303`, an unknown parameter `APP1304`, a value that does not fit the type of the entry `APP1305` (also a float that is not finite, or a map that holds a name twice), a missing required parameter `APP1306` and a parameter given twice `APP1307`. Then the command checks its parameters itself, and a value it refuses gives its own code, the code a flow step with the same parameters fails with (`API0001`).

The core reserves the names of its own functions, which a front end binds besides the call table: `checkpoint.save`, `checkpoint.load`, `knob`, `source` and `print`. The registry refuses a command with one of these names (`APP0037`).

### Step paths

Each call is a step whose path is unique in the run. The path is the names of the user procedures the call is in (outermost first, as the front end reports them), then the command: `repair.opt.repair_timing`. A path that is taken gets `_2`, `_3`, ... on its last segment, the first that is free: `repair.opt.repair_timing_2`.

`label` on any call replaces the command in the path: a call with `label place` in procedure `flow` is the step `flow.place`. The core adds `label` to every entry of the call table, and the registry refuses a command that declares a parameter `label` (`APP0036`). Flows whose numbers are tracked over time set `label` on every call.

Script paths are step paths of the flow grammar: dot-separated segments of lower-case letters, digits and underscores, each starting with a letter. A procedure name or a label is one segment; anything else is `APP1308`. So a step path of a script can be written in a TOML flow, and the stores, scratch folders, `phases.json` and the run-time page need nothing new.

### Values

A call returns the command's output, the same JSON as `--print-output`, as a value: null, bool, integer, float, string, list, or a map that keeps the field order of the output. The output is converted in memory, never through text, so a float keeps its bits; `-0.0` becomes `0.0`. An integer of the output above $2^{63} - 1$ is `APP1313`.

### Knobs and the record

Knobs are set as for a flow (`--set`, the defaults) and `config.lock` records them. A script reads one with `knob name` (`APP1310` for an unknown knob) and passes values as call parameters. At the end of the run, `config.lock` is written again with every call as a step. `script.json` records the script file and its digest, every file the script sourced with its digest, and the front end with its version.

A script sources files only under its own folder and the library folders named on the command line (`APP1311` otherwise). A relative path is relative to the folder of the file that sources it. A line the script prints goes to the run log as the note `APP1316`.

### Errors and limits

A failed command is a script error with the diagnostic code, the message and the step path; its error diagnostics in the record carry the position of the call. The front end's own error handling catches it; the core adds none. An error that ends the script and is not a failed command (a refused call) goes to the record as a diagnostic of the run. An error that the script catches and raises again is recorded once: the core knows the errors of the failed steps and does not record the same diagnostic again at the end.

A step whose events a sink refuses still ran: the design in memory is its output, and the step is in the report and in `config.lock`. The call then returns the error of the sink.

Some errors are fatal: a cancelled run (`APP1317`, for example after Ctrl-C), the call limit (`APP1309`) and a lost design (`APP1314`). `ScriptError::fatal` says so, and a front end does not let the script catch them. The core also refuses every later call with the same error, so a script that catches them anyway makes no more calls.

The core counts calls: commands, `checkpoint.save` and `checkpoint.load`. More than the limit of the run is the fatal `APP1309`; the limit is one million calls unless the caller sets another, which stops a script that loops without end. A front end adds its own limits (recursion, memory), each with its own code.

### Determinism

The same script, inputs, knobs and build give the same calls in the same order: the core has no clock, random source or host query, and nothing it returns depends on hash order. A front end removes these from its language.

### The Tcl front end

Tcl is the first front end: the crate `sc-tcl` on the Tcl interpreter `molt-forked`, behind the cargo feature `tcl` of `sc-cli`.

## Evidence

The tests of the core (`crates/sc-app/tests/it/script.rs`) drive it with a front end made of Rust calls, so they need no language:

- A script and the TOML flow with the same steps give the same report, the same step hashes and input digests in `config.lock`, and the same design; the same script twice gives the same `events.jsonl`.
- A script call has the phases of the same flow step, under the same step path.
- Default paths, labels, a loop and nested procedures get the paths above.
- A failed command stops the script with its code and step path; a caught failure leaves the design and its hash as they were.
- `checkpoint.save`, then `checkpoint.load` in a new run, gives the same design hash and design as the run that went on.
- Every call error above gives its code at the position of the call; a parameter the command refuses gives the code of the same flow step.
- A script that catches every error stops at the first call after a cancel, with `APP1317`.
- An error caught and raised again is in `events.jsonl` once.
- A step whose events a sink refuses is in the report and in `config.lock`.

## What would change it

- A front end that needs per-call state the session holds (an undo history, as the interactive session has): the call would then record undo state.
- Step paths that must show procedure names outside the step path grammar (upper case, namespaces): the grammar of step paths would change for flows and scripts together.
- Calls whose run time is small next to the cost of a one-step preparation (knob resolution, input digests): the preparation would be cached across calls.
