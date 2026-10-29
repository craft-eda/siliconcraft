# workers

## Purpose

Worker binaries: pinned programs that run as separate processes, one job each, built by nix. Not Cargo crates. `slang/` is the slang worker: C++20 against slang v12.1 (`nix/slang.nix`), it reads a request bundle and writes a slang exchange (`crates/sc-frontend/src/exchange/format.md`).

- Build: `nix build .#sc-slang-worker`. `nix build .#sc-workers` writes the manifest `workers.json` (path, version, blake3) that `sc_worker::Workers::from_manifest` reads. `nix develop .#synth` is the default shell plus `SC_WORKERS`.
- `cargo xtask ci` never builds or runs a worker. `cargo xtask frontend record|check|corpus` need `.#synth`.
- `slang/VERSION` is one line, `slang-<12-hex> worker-<n>`. It is compiled in, is the `slang` field of every exchange and the `version` of the manifest.
- `slang/kinds-list.txt` is `sc-slang-worker --list-kinds` (every slang kind the worker classifies, sorted). `slang/kinds.tsv` maps each line to a construct of `sc_frontend::CONSTRUCTS` and says whether exchange version 1 carries it (`yes`) or sends a construct record (`no`). `slang/src/kinds.inc` is generated from it by `cargo xtask frontend kinds`.

## Invariants

- Output is deterministic: declaration order, sorted where slang gives no order, one thread, no time, no environment, no pointers. The same RTL gives a byte-identical exchange, whatever the order of the source files in the request.
- The worker never reads the file system for RTL and cannot: `sandbox.cpp` denies it every file access (Landlock) once it has read the request and opened its output, and it exits with 4 when that fails. Every source and header goes to slang's source manager under its logical path (`assignText`), and `` `include `` resolves through `PreprocessorOptions::additionalIncludePaths` with `setDisableProximatePaths(true)`. Never use `addUserDirectories`. A spelling of an include that names a file of the bundle after normalisation is registered when slang misses it, and the sources are parsed again (`main.cpp`).
- The 12 slang limits come from the request and equal slang's defaults at the pin.
- The slang options come from the request (`options`): `compat` (`default` or `vcs`, set through slang's own `CompatSettings`: its compilation flags, its diagnostic severities, the trailing space of a macro continuation and `SourceManager::setIncDirFirst`), `allow_use_before_declare`, `default_timescale`, `translate_off` (the six comment formats of `read_slang` as `LexerOptions::commentHandlers`) and `synthesis_define` (the predefine `SYNTHESIS=1`, unless the request defines `SYNTHESIS`). With every option off the worker behaves as without them. Each option that is on adds one note without a span (`CompatModeApplied`, `UseBeforeDeclareAllowed`, `DefaultTimeScaleApplied`, `TranslateOffApplied` with the count of regions skipped, `SynthesisDefineApplied` with the defines in effect); the note of compat mode names every flag it set, so a pin that adds a flag changes the fixtures.
- Exit 0 when the exchange is written, also when slang reports errors. Exit 2 with a message on standard error when the request is not valid. The output file exists, empty, before any other work.
- A construct record names a row that is not supported (`useKind` throws otherwise, and `no_record_names_a_supported_row` scans `emit.cpp`); a value with no row is the worker error `UnsupportedByWorker`.
- A module is the pair (definition, parameter values); a type parameter counts by its type with every typedef expanded at every depth (`typeKey`), never by a typedef name. Identical anonymous types of different places may get different keys: that only splits a module, never merges two.
- A static variable of a procedural block is a variable of the module, named by its block path. A subroutine is sent when a call reaches it.
- A `bits` type carries the declared packed dimensions (`packed`, outermost first, left and right bound), so the frontend can name the bits of a register by their declared index. Two variables of one width and different ranges have different type rows.
- A struct member with an initial assignment carries it (`init` of the field); a variable of such a type with no initial value of its own gets the default value of the type as its `init` (IEEE 1800-2023 7.2.2), except a net and an input port.
- A hierarchical name into another instance is the error `HierarchicalReference` with the path (`hierPath`) and a placeholder node. A name through an interface port or instance to a signal is the variable of that signal in the module (`ifacePorts`, `emitModule`), and one to anything else is the construct record `hierarchical name`. Assertion bodies, `initial` and `final` bodies and the arguments of a system task other than the native ones are not walked, so a name in them raises nothing.
- Interfaces are flattened at the port boundary and are not in the exchange. An interface instance is part of the module that declares it (`emitInterfaceInstance`): its variables and nets are variables named `<instance>.<signal>`, its assignments and procedures are the module's. An interface port is one port for each signal of its modport (`ifacePorts`), in place, named `<port>.<signal>` or `<port>[<i>].<signal>`, and the instance side (`emitInstance`) sends one connection for each, from the same function, so both sides agree. The shape key of a module holds the interface that is connected (`connKey`) and its modport. A port with no modport, a generic port, two ports that reach one signal and an interface port of an interface are the worker errors `InterfacePortNoModport`, `GenericInterfacePort`, `InterfacePortAlias` and `InterfaceOfInterface`; slang itself refuses an array or a modport that does not match.
- A construct outside the schema is a construct record; where a node is needed it is an `unsupported` node, and its subtree is not sent. A node that slang marks invalid is a placeholder (constant 0, empty statement); the error is in the diagnostics.
- Any change to the sources under `slang/` bumps `worker-<n>` in `VERSION`, then `cargo xtask frontend record` writes the fixtures again.
- The slang pin is the latest release tag on the day it is changed. The commit and hash are in `nix/slang.nix`; `THIRD_PARTY.md` has the licence.

## Fixtures

- Cases are `crates/sc-frontend/tests/rtl/<case>.sv`, elaborated with the case as top and one compilation unit per file. Sidecar sources are `<case>.<name>.sv` (the stem holds a dot); headers are `tests/rtl/inc/<case>.<name>.svh`, found through the include directory `inc`.
- `tests/exchange/<case>.json` is what the pinned worker wrote. `cargo xtask frontend check` runs the worker twice on each case, compares both with the fixture, runs every case with several sources or headers with both lists reversed, and compares `--list-kinds` and `--version` with their files.

## Recurring mistakes

- A new kind of slang that `--list-kinds` shows needs a row in `kinds.tsv` (`cargo nextest run -p sc-frontend --test fixtures` fails until it has one), then `cargo xtask frontend kinds`.
- A schema `no` row must name a construct that the table does not mark Supported; a Supported construct is always `yes`. A new row of the table for a record needs an attribute in `kAttributes` of `emit.cpp`, a `kinds.tsv` row, `cargo xtask frontend kinds`, a rebuilt worker and `sc-slang-worker --list-kinds > kinds-list.txt`.
