# craft-tclcore

## Purpose

Layer 1, see `xtask/layers.toml`. The sandboxed Tcl interpreter that flow scripts (`craft-tcl`) and UPF files (`sc-upf`) share: the interpreter `molt-forked` (pinned by rev in the workspace `Cargo.toml`, profile `full`) with no host services, its limits, the typed errors of the limits, the values that need no database, and the table of Tcl 8.6 commands. It depends only on `craft-api` and `molt-forked` (`craft-format` is allowed, unused so far). Design page: `design/platform/flow-scripts.md`.

## Invariants

- No host service is reachable: files, processes, clock, environment, event loop, output channels and `source` are refused, and `env` starts empty. A command of the interpreter that has no row in `TCL_COMMANDS` and is not in `HOST_OUTPUT` fails `every_command_of_the_interpreter_is_classified`, so a new command of a new pin cannot slip through. `HOST_FILES` (`glob`) are file commands that are not in the interpreter and that a caller may provide in a bounded form (`craft-tcl` does); the plain sandbox refuses them, and the test fails if the interpreter gets one.
- `Sandbox::new` (the plain sandbox, for readers) dispatches every command itself: it counts the nesting of commands (`TclLimitError::Depth`), calls the host table, refuses host services and runs the standard commands and procedures. `Sandbox::with_commands` (flow scripts) takes the command set of the caller and sets only the limits and the empty `env`.
- `Sandbox::with_observer` tells a host about every refusal of the dispatch (refused service, unknown command, reserved name, depth limit) when it happens, also when the script catches it; `sc-upf` keeps them so a caught refusal still fails its read. Limits of the interpreter itself (`MOLT LIMIT NESTING`, `SIZE`) are not observed.
- The interpreter's recursion limit is `LEVELS_PER_COMMAND` times `Limits::max_depth`, so a plain recursion meets the nesting limit first. The stack of the thread is `Limits::stack_bytes` (`run_on_stack`).
- Errors are typed (`TclError`); this crate has no diagnostic codes. The callers map the errors to the codes of their area (`APP13xx` in `craft-tcl`, `UPF*` in `sc-upf`).
- Loops are not bounded by time or count here; a host that needs a cancel registers its own `for` and `while` in its command table (`LOOPS`), as `craft-tcl` does. The interpreter keeps no line numbers; a host that needs them reads the text itself. The context type is `'static` (molt); a host that borrows owns `Arc`s instead.

## Recurring mistakes

- Do not use `Interp::eval` for a nested evaluation inside a command; use `eval_value` so `break`, `continue` and `return` keep their codes.
- Tests: `./dev cargo nextest run -p craft-tclcore`.
