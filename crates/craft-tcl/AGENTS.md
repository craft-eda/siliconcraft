# craft-tcl

## Purpose

Layer 6, see `xtask/layers.toml`. The Tcl front end of flow scripts: `siliconcraft run flow.tcl`, linked into every build of `craft-cli`. It binds the sandboxed interpreter of `craft-tclcore` (`molt-forked`, pinned by rev in the workspace `Cargo.toml`, profile `full`; its limits, its Tcl command table and its typed errors) to the language-neutral core `sc_app::script`. Design page: `design/platform/flow-scripts.md`; coverage page: `coverage/tcl.md` (generated from `CONSTRUCTS`).

## Invariants

- Every command of a script goes through `dispatch::execute`. It refuses every command while a fatal error is pending and returns that error after each command (also after `catch` and `try`), so no script catches a fatal error (`ScriptError::fatal`, and `APP1319`).
- The dispatch reads `coverage::CONSTRUCTS`: an `Error` row is `APP1318`. A new command of the interpreter needs a row (`the_table_is_the_command_table_of_the_interpreter`).
- `while` and `for` are ours so a loop that calls no command still stops at a cancel. No host service (files, processes, clock, environment, event loop) is reachable (the sandbox guarantees are in `craft-tclcore`); the interpreter starts with an empty `env`.
- A failed call is a Tcl error with `-errorcode {SC <code> <step path>}` and the message of the diagnostic only; the Tcl stack goes into the payload of `APP1320`. An error the script raises again is matched to the kept `ScriptError`, so the record holds it once.
- Values: maps are dicts in key order, floats the shortest text that reads back to the same bits (`convert.rs`). Text becomes a value by the parameter type (a map with named fields from a Tcl dict, field by field, or from JSON text); an integer outside i64 is `APP1321`.
- Knobs: `knob set name value` (`ScriptRun::set_knob`) and `-knobs {name value ...}` on every call (`Call::knobs`; not pairs is `APP1328`); the text of a value is read by the type of the knob (`convert::knob_from_tcl`). The core checks them; the front end only reads text.
- `glob` is ours (`cmd_glob`): it parses `-nocomplain`, `-directory`, `-types f|d` and `--` (others `APP1330`) and calls `ScriptRun::glob`, which reads the folders, checks them, sorts, bounds and records.
- The interpreter runs on a thread of its own with `STACK_BYTES` of stack (`execute`). Our limit bounds nested commands (`APP1319`, fatal); the interpreter's recursion limit (`LEVELS_PER_COMMAND` times ours) bounds substitutions and expression operators and its parser bounds nested brackets per text (`MOLT LIMIT NESTING`, mapped to `APP1323`); its size checks (`MOLT LIMIT SIZE`) map to `APP1324`. The dispatch maps both where a command returns them, so `catch` sees the `SC` code.
- A procedure cannot take a name the dispatch handles or a registry command (`APP1325`); `info commands` is ours and lists only runnable commands.

## Recurring mistakes

- Do not use `molt_forked::Interp::eval` at the top level for a nested evaluation; inside a command use `eval_value` so `break`, `continue` and `return` keep their codes.
- Tests: `./dev cargo nextest run -p craft-tcl`. The integration tests include the test commands of `sc-app` by path (`tests/it/main.rs`).
