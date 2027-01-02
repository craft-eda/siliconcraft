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

`siliconcraft run <file>` picks the front end by the file extension (`.tcl` for Tcl); any other file is a TOML flow.

A script is one run: one run id, one session, one run directory, no child process, no journal and no step cache. `--from`, `--to`, `--input-run` and `-i` select or resume the steps of a TOML flow and are `APP1302` with a script.

### Every call is a checked step

Each command call is a one-step flow, prepared from the facts and the checkpoint hash of the design in memory, as an interactive line is. It runs through `run_checked_step`, the one place that opens the step span, so a call has the phases, the trace, the severity policy, the contract check and the record of a flow step. The core opens no span and writes no live event of its own. The thread pool is built once per run from the global knobs, before the script starts, so a script cannot set a knob of the whole run (below).

The hash of a call is the step hash of a flow: the hash of the design before it, the command, the step path, the knobs and the input files. A script whose calls have the same commands, parameters, knobs and step paths as a TOML flow gives the same step hashes, outputs and design.

### No checkpoint between calls

The store of a script session saves nothing: `run_checked_step` records the hash and the facts of the call as the accepted state, and the design stays in memory. A failed call puts the design back from a command checkpoint in memory ([Accepted command recovery](/design/platform/command-recovery/)), so a front end that catches the error goes on from the design before the call. If that fails, the call gives `APP1314` and so does every later call.

`checkpoint.save name` writes the design in memory to `checkpoints/<name>.sckpt` of the run directory, with its hash and facts. `checkpoint.load path` replaces the design in memory with a checkpoint file. These are the only resume: a run that loads the checkpoint goes on with the same design hash, so its next calls have the hashes they had in the run that saved it.

### The call table

The call table has one entry per registry command, generated from the command's parameter schema: each parameter with its type (bool, integer, number, string, one of a set of names, a list, a map with named fields, or a value the command reads as JSON), whether it is required or may be null, its default and its help. A map with named fields is an object schema with `properties` and no other keys allowed; each field has its own type, so the types nest: a list of maps of strings, numbers, bools and lists. A union or an open map stays a value the command reads as JSON. A new command needs no binding code in any front end.

The core checks each call against its entry, with the position the front end passes in: an unknown command is `APP1303`, an unknown parameter `APP1304`, a value that does not fit the type of the entry `APP1305` (also a float that is not finite, or a map that holds a name twice), a missing required parameter `APP1306` and a parameter given twice `APP1307`. Inside a list or a map, `APP1305` names the item (counted from 1) and the field: `parameter nets of floorplan.supply_nets, item 2, field use, takes one of power, ground, not sideways`; a field the map does not have and a required field left out are `APP1305` too. Then the command checks its parameters itself, and a value it refuses gives its own code, the code a flow step with the same parameters fails with (`API0001`).

The core reserves the names of its own functions, which a front end binds besides the call table: `checkpoint.save`, `checkpoint.load`, `knob`, `source` and `print`. The registry refuses a command with one of these names (`APP0037`). Every call also takes knobs of its own (below), so the registry refuses a command parameter named `knobs` (`APP0060`), as it refuses `label` (`APP0036`).

### Step paths

Each call is a step whose path is unique in the run. The path is the names of the user procedures the call is in (outermost first, as the front end reports them), then the command: `repair.optimize`. A path that is taken gets `_2`, `_3`, ... on its last segment, the first that is free: `repair.optimize_2`.

`label` on any call replaces the command in the path: a call with `label place` in procedure `flow` is the step `flow.place`. The core adds `label` to every entry of the call table, and the registry refuses a command that declares a parameter `label` (`APP0036`). Flows whose numbers are tracked over time set `label` on every call.

Script paths are step paths of the flow grammar: dot-separated segments of lower-case letters, digits and underscores, each starting with a letter. A procedure name or a label is one segment; anything else is `APP1308`. So a step path of a script can be written in a TOML flow, and the stores, scratch folders, `phases.json` and the run-time page need nothing new.

### Values

A call returns the command's output, the same JSON as `--print-output`, as a value: null, bool, integer, float, string, list, or a map that keeps the field order of the output. The output is converted in memory, never through text, so a float keeps its bits; `-0.0` becomes `0.0`. An integer of the output above $2^{63} - 1$ is `APP1313`.

### Knobs and the record

A script sets knobs in two ways, the two knob tables of a TOML flow:

- `knob set name value` sets the knob for every call after it, as the flow `[knobs]` table sets it for every step. The core keeps these values and gives each call the ones its command can read (every knob that is not semantic, and the semantic knobs in the namespaces of the command).
- The knobs of one call (`-knobs` in Tcl) are the step `knobs` table of that call alone, over the values of `knob set`.

The two together are the `knobs` table of the step of the call, so the preparation of the step checks them as it checks a step table of a flow, with the same codes: an unknown knob `APP0201`, a knob twice `APP0204`, a knob of the whole run `APP0205`, a semantic knob outside the namespaces of the command `APP0206` and a value that does not fit `API0004`. `knob set` checks its value at once: an unknown knob is `APP1326`, a value that is no knob value `APP0203` and one that does not fit `API0004`. `--set` wins over both, as it wins over the knob tables of a flow, and `knob name` gives the value the next call gets (`APP1310` for an unknown knob).

A knob of the whole run (`run.threads`, the list `RUN_SCOPED` that also forbids it in a step table) cannot change while the run goes on, because the run builds its thread pool once, before the script starts. `knob set` of such a knob is always `APP1327`, also before the first call, so a script reads the same wherever the line stands; it is given with `--set`.

The knobs are part of the hash of each call. At the end of the run, `config.lock` is written again with every call as a step and the knobs that step read, so a script and a TOML flow with the same knobs and steps give the same `config.lock` steps. `script.json` records the script file and its digest, every file the script sourced with its digest, every `glob` with its patterns and the paths it returned, and the front end with its version.

A script sources files only under its own folder and the library folders named on the command line with `siliconcraft run --library-folder DIR` (repeatable; `APP1311` for another folder, `APP1333` for the option without a script). A relative path is relative to the folder of the file that sources it. A line the script prints goes to the run log as the note `APP1316`.

### Files from a pattern

`glob` lists the files and folders whose names match patterns. It reads only under the folder of the script and the library folders, the rule of `source`: every folder it reads and every path it returns is checked after its links are resolved, so a link out of the folders is `APP1329`. A relative pattern is relative to the current folder, as the file paths of command parameters are, so its result can be passed to a command as it is. The result is sorted in byte order, each path once, so it is the same on every file system. A pattern takes `*`, `?` and `\`, matched one folder level at a time with the matcher of `craft-text`, which the SDC reader and the DEF loader share; a name that starts with `.` matches only a pattern part that starts with `.`, as in Tcl. Brackets and braces of Tcl's patterns are `APP1330`, as is an option other than the ones a front end takes. One call returns at most 10 000 paths and reads at most 100 000 folder entries (`APP1331`), so a pattern over a large tree ends early. No match is `APP1332`, as Tcl's `glob` fails then; a front end can ask for an empty list instead. The run records every call in `script.json`, so a run shows which files a script found.

### Errors and limits

A failed command is a script error with the diagnostic code, the message and the step path; its error diagnostics in the record carry the position of the call. The front end's own error handling catches it; the core adds none. An error that ends the script and is not a failed command (a refused call) goes to the record as a diagnostic of the run. An error that the script catches and raises again is recorded once: the core knows the errors of the failed steps and does not record the same diagnostic again at the end.

A step whose events a sink refuses still ran: the design in memory is its output, and the step is in the report and in `config.lock`. The call then returns the error of the sink.

Some errors are fatal: a cancelled run (`APP1317`, for example after Ctrl-C), the call limit (`APP1309`) and a lost design (`APP1314`). `ScriptError::fatal` says so, and a front end does not let the script catch them. The core also refuses every later call with the same error, so a script that catches them anyway makes no more calls. A call whose step ends well while the cancel is asked for (a step that keeps what it reached, like `route.detailed`) saves the design in memory as the checkpoint of its step path in the run folder (`checkpoints/<step>.sckpt`, the note `APP1334` names the file), as the run of a TOML flow stores such a step; no other call of a script writes a checkpoint, and `checkpoint.load` reads it.

The core counts calls: commands, `checkpoint.save` and `checkpoint.load`. More than the limit of the run is the fatal `APP1309`; the limit is one million calls unless the caller sets another, which stops a script that loops without end. A front end adds its own limits (recursion, memory), each with its own code.

### Determinism

The same script, inputs, knobs and build give the same calls in the same order: the core has no clock, random source or host query, and nothing it returns depends on hash order. A front end removes these from its language.

## The Tcl front end

Tcl is the first front end: the crate `craft-tcl`, linked into every build of `siliconcraft`.

### The interpreter

The interpreter is `molt-forked`, a Tcl interpreter in Rust: no C library and no Tcl install, `#![forbid(unsafe_code)]`, an embedding API with an application context (`Interp<Ctx>`) and a static command table. It targets the portable language of Tcl 8.6.18 and leaves out the host services (files, processes, sockets, channels, event loop, loading), which is the sandbox flow scripts need. Other crates checked: `molt`, which it forks, has had no release since 2020; `tcl` and `tcl-sys` bind the C library, which the `siliconcraft` binary would then have to carry; `tclrs` compiles Tcl to another virtual machine and has few users.

The workspace pins our fork `silicon-org/molt-forked` at rev `9875d8d44636bec011ff363250720f73cb2f5138`: upstream 0.6.0 with three fixes. The licence field of the crate is `BSD-3-Clause`, the licence of its `LICENSE.txt` (upstream metadata said MIT). Arrays, variables and procedures keep a stable order: upstream keeps arrays in a `HashMap` with a random seed, so `array names`, `array get` and `parray` gave another order in every process. With the fix the order is the order of creation, and `unset` moves the last element into the place it frees; a test runs the same script in two processes and compares the order. The third bounds the nesting of a script and the size of values (below). The first two are offered upstream. `deny.toml` allows this one git source by name. The pin moves to the crates.io release once upstream has released the fixes.

The interpreter has two profiles, slim and `full`. At this rev the slim profile has no `try`, `switch`, `eval`, `subst`, `apply`, `upvar`, `uplevel`, `lassign`, `lrange`, `linsert`, `lreplace`, `lrepeat`, `lreverse`, `lmap`, `split` or `concat`, although the compatibility document of the fork lists most of them under slim. Flow scripts need `try` and the list commands, so `craft-tcl` uses `full`. `full` adds the crates `num-bigint` and `num-traits` and makes the integers of `expr` arbitrary precision; an integer outside the 64-bit range that goes to a call is `APP1321`, naming the parameter.

`craft-tcl` dispatches every command itself (below). For that it uses `CommandSet::new`, `__private::execute_builtin`, `Interp::has_proc` and `Interp::try_execute_proc`, which the crate exports but hides from its documentation. The pin keeps them as they are; a new rev needs a check that they did not change.

### Commands and values

Each entry of the call table is a Tcl command of the same name: `place.global -init center -label place`. Every parameter is `-name value`, and a bool parameter also takes a bare `-name` for true. A word that is not an option, or an option with no value, is `APP1322`. The text of a value becomes a script value by the type of the parameter: an integer, a number (an integer if it reads as one, else a float), a bool, a string, a Tcl list of the item type, a Tcl dict for a map with named fields (each value by the type of its field), or JSON text for a parameter the command reads as JSON. A map with named fields also takes JSON text, so `-nets {{name VPWR use power pins {VPWR VPB}}}` and `-nets {{{"name": "VPWR", "use": "power", "pins": ["VPWR", "VPB"]}}}` are the same call. Text that does not read as the type stays a string, so the call table gives `APP1305` with the type it wants. The core functions `checkpoint.save`, `checkpoint.load`, `knob`, `source` and `print` are Tcl commands too; `puts` writes its line to the run log as `print` does, and takes only the channels `stdout` and `stderr`.

Every call also takes `-knobs {name value ...}`, the knobs of that call: `place.global -init center -knobs {place.global.target_density 0.6}`. `knob set name value` sets a knob for the calls after it, and `knob name` reads one. The value is read by the type of the knob: a bool, an integer, a number, a name, a Tcl list for a list knob and a Tcl dict for a map knob (`knob set diag.policy {TIM0304 allow}`). `knob set` keeps the core function `knob` with one more word, so a script reads and sets knobs with one command, and `-knobs` reads like every other option of a call. A value of `-knobs` that is not pairs of names and values is `APP1328`.

A result goes back as Tcl text: a map is a dict in the order of its fields, a list is a list, a bool is `1` or `0`, null is the empty string, an integer is its decimal text and a float is the shortest text that reads back to the same bits, with a `.0` or an exponent so it stays a float (the `Debug` form of a Rust float).

### Errors

A failed call is a Tcl error with `-errorcode {SC <code> <step path>}` (an empty path for a refused call) and the message of the diagnostic, so `catch` and `try ... trap {SC TIM0708}` work as Tcl users expect. The Tcl stack is not in the message. A Tcl error that no call raised (`error`, `throw`, a syntax error, a wrong number of arguments) ends the script as `APP1320` with the Tcl message; its payload holds the Tcl stack (`errorInfo`) and the error code. An unknown command is `APP1303`. A procedure cannot take the name of a command that flow scripts provide (a registry command, a function of the core, or `puts`, `parray`, `glob`, `while`, `for`, `info`, `proc`, `rename`), since the dispatch would never run it: `proc` and `rename` to such a name are `APP1325`.

The front end keeps the newest 32 errors it raised to the script. When an error with the error code `SC` ends the script, the front end finds the error it raised with the same code, step path and message and passes that `ScriptError` to the core, so an error that the script caught and raised again is recorded once. A script raises an error again right after it caught it, so 32 are enough, and the memory stays bounded however many errors a loop catches.

Fatal errors (the core's `ScriptError::fatal`: cancel `APP1317`, the call limit `APP1309`, a lost design `APP1314`; and the recursion limit `APP1319` of the front end) cannot be caught. `catch` catches every result code of the interpreter, a custom one too, so a special return code would not get through. Instead every command of the script goes through the dispatch of `craft-tcl`, which keeps a fatal error once it is raised: while it is pending the dispatch refuses every command with it, and every command that returns, `catch` and `try` among them, returns it in place of its own result. The error so passes through every enclosing command to the end of the script. `finally` bodies do not run when a fatal error passes through, as with Tcl's `interp cancel -unwind`, because the core writes the run record itself.

### Step paths

The interpreter has no `info level`, so the dispatch keeps its own stack of the procedures being called: it pushes the name when it calls a procedure and pops it when the procedure returns. A call takes the stack as its procedures. A procedure name that is not one step path segment (upper case, `::`) is the core's `APP1308` at the first call inside it. Code run with `uplevel` keeps the path of the procedure it runs in.

### Coverage

Every command of the Tcl 8.6 manual (the TclCmd pages, the commands of the library page each on their own, and the two namespaces of expression functions and operators) has a row in `craft_tcl::CONSTRUCTS`, and the [coverage page](/coverage/tcl/) is generated from it. A row is supported or an error: 47 commands are supported and 85 are errors, `APP1318` naming the command. The dispatch reads the same table, so the page and the behaviour cannot differ. A test checks the table against the command table of the interpreter: every command of the interpreter has a row, and a supported row is a command of the interpreter or one that flow scripts implement (`puts`, `source`, `parray`, `glob`, `while`, `for`). `glob` is not a command of the interpreter; `craft_tclcore::HOST_FILES` lists it as a file command that a host may provide, which the plain sandbox of the UPF reader refuses, and a test fails if a new pin of the interpreter brings a `glob` of its own. A procedure of the script may take the name of an error row. `info commands` lists the commands a script can run: the supported Tcl commands, the functions of the core, the procedures and the registry commands.

The errors are the host services (files and channels but `glob`, processes and `exit`, the clock with `clock` and `time`, the event loop, loading and packages, child interpreters), the packages, and the commands the interpreter does not have, among them `format`, `scan`, `lsort`, `lsearch`, `lset`, `regexp`, `regsub`, `namespace`, `variable` and `trace`. `info` lacks `level`, `frame` and `script`.

### Sandbox and limits

The interpreter starts with no environment (`env` is not imported) and without `exit`. `source` is the core's: a file under the folder of the script or a library folder, relative to the file that sources it. `glob` is the core's too (above), with the options `-nocomplain`, `-directory`, `-types` with `f` and `d`, and `--`.

Three limits bound the stack, each for what nests in its own way:

- The recursion limit of flow scripts is 1000 nested commands, the default of Tcl's `interp recursionlimit`: every command that runs while another one runs (a procedure call, `if`, `catch`, `eval`) adds one, and more is the fatal `APP1319`. It ends a recursion of procedures.
- The recursion limit of the interpreter counts the nesting that needs no command of its own: nested evaluations, command substitutions and the operators of an expression (parentheses, unary operators, function arguments). `craft-tcl` sets it to four times the limit of flow scripts, 4000, so that a plain recursion of procedures meets `APP1319` first; more is `APP1323`, an error the script can catch.
- The parser of the interpreter reads at most 1000 nested command substitutions in one text, also `APP1323`. It reads a text before it runs it, so its stack is freed before the evaluation of the text nests.

The interpreter runs on a thread of its own with a stack of 32 MiB, so the limits hold on every platform and in the test threads. Nine ways to nest commands (procedure calls, `if`, `expr`, `eval`, `catch` in `try`, `foreach` in `while`, `switch`, `uplevel`, `lmap`), each run to the limit of flow scripts, took 3180 to 4107 bytes of stack per command in the test profile, at most 4.1 MB at the limit. A level of the interpreter takes about 1 KB in an optimised build (the tests of the fork measure where a thread of a given size overflows), so the 4000 levels add at most about 4 MB, and the stack has more than three times what the limits allow together. The tests of `craft-tcl` run 50 000 nested parentheses, 200 000 unary operators and 30 000 nested command substitutions built at run time, and a recursion through deep expressions: each ends with `APP1323` and the process goes on.

The size of a value is bounded by the limits of Tcl 8.6, which keeps the length of a string in an `int`: a string of at most $2^{31} - 1$ bytes, a list of at most as many elements as pointers fit in that ($2^{28} - 1$), an integer of at most $8 \cdot (2^{31} - 1)$ bits. `string repeat`, `lrepeat`, `**` and `<<` on big integers check the size from their arguments before they allocate, and `append`, `lappend`, `string cat`, `concat`, `join` and `dict append` check the size of their result, so a script that doubles a string meets the limit too. More is `APP1324`, an error the script can catch, where an allocation that the host cannot make would abort the process. The bound limits memory, not time: computing a big integer near the bound takes long, and a call of `**` cannot be cancelled while it runs.

There is no count of Tcl commands. The core's call limit counts calls; a plain Tcl loop is stopped by a cancel (Ctrl-C) and by the CPU and wall limits of the run. `while` and `for` are the front end's own, because a loop with an empty body runs no command and would never reach the dispatch: they check for a cancel on every iteration, and so does every command.

### Determinism

The run records the front end `tcl` with the version and rev of the interpreter (`molt-forked 0.6.0 rev 0c960ae...`) in `script.json`; a test checks them against `Cargo.lock`. Dicts and arrays keep their order of creation, the clock is off, and `rand()` of `expr` starts from the same seed in every run.

## Evidence

The tests of the core (`crates/sc-app/tests/it/script.rs`) drive it with a front end made of Rust calls, so they need no language:

- A script and the TOML flow with the same steps give the same report, the same step hashes and input digests in `config.lock`, and the same design; the same script twice gives the same `events.jsonl`.
- A script call has the phases of the same flow step, under the same step path.
- Default paths, labels, a loop and nested procedures get the paths above.
- A failed command stops the script with its code and step path; a caught failure leaves the design and its hash as they were.
- `checkpoint.save`, then `checkpoint.load` in a new run, gives the same design hash and design as the run that went on.
- Every call error above gives its code at the position of the call; a parameter the command refuses gives the code of the same flow step.
- A script with `knob set` and knobs of single calls gives the report and the `config.lock` steps of the TOML flow with the same `[knobs]` and step `knobs`; without them the hash differs. A bad knob gives the code of a flow step table, and `knob set` of an unknown knob, of `run.threads` or with a bad value gives `APP1326`, `APP1327`, `APP0203` or `API0004`.
- A command with a parameter `knobs` is `APP0060`.
- A script that catches every error stops at the first call after a cancel, with `APP1317`.
- An error caught and raised again is in `events.jsonl` once.
- A step whose events a sink refuses is in the report and in `config.lock`.

The tests of the Tcl front end (`crates/craft-tcl/tests/it/`) run Tcl scripts on the same test commands:

- A Tcl script and the TOML flow with the same steps give the same report and the same `config.lock`; the same script twice gives the same `events.jsonl`; `script.json` names the interpreter with the version and rev of `Cargo.lock`.
- Default paths, labels, a loop and nested procedures get the paths above.
- `catch` sees `SC <code> <step path>`, `try ... trap {SC <code>}` traps it, and an error caught and raised again is in `events.jsonl` once.
- A cancel, the call limit and the recursion limit pass through `catch` and `try` (with `on error` and `finally`) and end the script with their codes; `while 1 {}` and `for {} 1 {} {}` stop at a cancel.
- Nesting too deep for the interpreter is `APP1323` and a huge `string repeat` or `lrepeat` is `APP1324`; `catch` sees both and the process goes on.
- `proc` and `rename` to a name that flow scripts provide are `APP1325`; `info commands` lists only commands a script can run.
- `open`, `exec`, `clock`, `time` and `exit` give `APP1318`; `source` outside the folders gives `APP1311`; there is no `env`.
- `glob` returns sorted paths by kind and records them in `script.json`; a folder or a link outside the folders, a relative pattern outside them, an unknown option or type, brackets or braces, no match and more than 10 000 paths give `APP1329` to `APP1332`.
- The knobs of `-knobs` and `knob set` give the `config.lock` steps of the same TOML flow; a value is read by the type of the knob; `--set` wins over `knob set`; `-knobs` that are not pairs are `APP1328`.
- A list of maps takes Tcl dicts and gives the parameters of the JSON form; a bad field names the parameter, the item and the field.
- `siliconcraft run FILE --print-output` prints nothing when the last call failed inside `catch`, whether the call table refused it or its step could not start (`crates/craft-cli/tests/it/cli.rs`).
- A nested output goes through Tcl and back into a call as the same JSON, floats to the bit, fields in their order; an integer outside the 64-bit range is `APP1321`.
- `array names` gives the same order in two processes.

Build of `craft-cli` with the release profile, one run each, on the build host (28 threads, `-j 8`, load average 16 to 18): without the feature the `siliconcraft` binary is 98.9 MB (72.2 MB stripped), with it 100.0 MB (73.0 MB stripped), 1.1 MB more. The build without the feature took 167 s with the dependencies in the compiler cache (sccache); the feature on top of it took 12 s more, for the three crates of the interpreter, `craft-tcl` and the link of `siliconcraft`.

## What would change it

- A front end that needs per-call state the session holds (an undo history, as the interactive session has): the call would then record undo state.
- Step paths that must show procedure names outside the step path grammar (upper case, namespaces): the grammar of step paths would change for flows and scripts together.
- Calls whose run time is small next to the cost of a one-step preparation (knob resolution, input digests): the preparation would be cached across calls.
- An upstream release of `molt-forked` with the licence and order fixes: the pin moves to it. A slim profile with `try` and the list commands: `craft-tcl` drops `full` and its arbitrary-precision integers.
- Scripts that need many of the commands the interpreter lacks (`format`, `lsort`, `regexp`): those commands would be added to the fork, or the C Tcl library built into the binary, which the core would not notice.
- A source position for each command from the interpreter: calls would carry the position of the call, which they do not have now.
- Scripts written by others and run unseen: a bound on time as well as on memory and stack, for example a cancel inside the long arithmetic of big integers.
