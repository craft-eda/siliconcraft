# sc-api

## Purpose

Layer 0, see `xtask/layers.toml`; may use `sc-core`, its same-layer exception. Owns the typed interface shared by the registry and the CLI: `Command` and `CommandMeta` (`command.rs`), diagnostics and `Code` (`diag.rs`), events (`event.rs`), design facts (`fact.rs`), knob definitions and provenance (`knob.rs`, `knob_macro.rs`) and the JSON helpers (`json.rs`).

- Holds no command implementations and no registry table. The table is in `sc-app`.
- Optional feature `command_line` exposes the pure lexer, two-phase line parsing and schema-backed clap builders in `command_line/`. It is off by default and adds only the existing clap dependency. Command IDs and one resolved descriptor/schema are borrowed; builders own clap data and the returned action owns its values. Catalogs, execution, terminal code and filesystem access stay outside this module.
- Design page: `design/tools-and-ui/step-contracts.mdx`.

## Invariants

- Serialised enums use `snake_case` names.
- `EventBuf::diag_with_token` returns the receiving buffer's task/sequence identity; `diag` still returns unit. Append preserves existing receiver tokens and assigns fresh tokens to incoming diagnostics. Tokens add no serialized event fields.
- A code is two to four upper-case letters and four digits (`Code::is_valid`). API codes use the prefix `API` and are registered in `diag::CODES`.
- A `Code` made by `Code::error`, `Code::warning` or `Code::note` carries the severity it is raised with, and `CodeInfo::severity()` reads it. `Diagnostic::new(code, message)` takes its severity from the code and panics for a code read from JSON, which has none. No call site passes a severity. `Diagnostic::code` and `Diagnostic::severity` are private with getters, so a code cannot be swapped while its severity is kept; `with_severity` is for the severity policy in `sc-app` only (`xtask-stack/src/codes.rs` checks that). The last sentence of an explanation states the same severity (checked in `xtask-stack`).
- A knob value is a bool, an integer, a float, a string, a table of strings (`Map`) or a list of strings (`List`, a TOML array of strings, the order kept). A list knob has no constraint; the command that reads it checks the entries.
- The API codes are the constants `API0001` to `API0005` in `diag.rs`; raise them by constant, not by a new literal.
- The `Fact` vocabulary is fixed here. The registry in `sc-app` checks contracts (`APP0013` to `APP0015`).
- Every knob has a `Provenance`: `literature:<citation>`, `measured:<benchmark>` or `proposed`. Parsing rejects anything else.
- Declare a command with `CommandMeta::new(id, summary, kind, stability, knobs, inputs)`. The knobs and inputs are required because the step hash covers them. `undoable` and `cancellable` start false, and `outputs` and the facts start empty; set them with `with_undoable`, `with_cancellable`, `with_outputs` and `with_facts`. Do not build the struct by field.
- The help of a command is part of its meta: `summary` (one line), `description` (paragraphs separated by a blank line), `examples` (`Example::command` for one `sc` command line, `Example::flow` for a flow body; the output is never written here, `cargo xtask help-examples --bless` records it), `see_also` (command ids) and `diagnostics` (registered codes). Set them with `with_description`, `with_examples` (inside `const { &[...] }`, so the slice is `'static`), `with_see_also` and `with_diagnostics`. The registry refuses a command without a description or an example, with a parameter that has no doc comment, or with an unknown code or related command (`APP0020` to `APP0030`, one code per case; `APP0025` is a knob without a doc).
- A command lists the phases it opens with `Live::phase` (`with_phases`; `with_optional_phases` for phases only some runs open, which the terminal view shows once they open; no name twice, also across the two lists: `APP0031`) and the metrics shown on its result line (`with_summary`, no name twice: `APP0032`) and the unit of the progress a phase reports (`with_progress`, `Live::progress(done, total)` at serial points; the terminal bar is drawn from it only, never from job work units; a phase not listed in `phases` or `optional_phases` is `APP0033`). Both start empty. `Live::new` and `Live::unlistened` take the phase list (`Live::with_optional` adds the optional ones), and in debug builds an unlisted phase panics, listened or not. Phases open and close at serial points only, like `Job::charge`: a `PhaseGuard` is not `Send`. Live calls return nothing a pass can read.
- Command `inputs`, `outputs` and `plain_strings` name params by field path: `path`, `design.sdc`, `libs[].path` (see `CommandMeta`). The last field is a string, an optional string or a list of strings. A param that holds a string below a map, a tuple, a list of lists, an enum with fields, a recursive type or an open schema (`serde_json::Value`) is refused (`APP0019`). A string behind a `$ref` (a newtype) is a string to classify; a string enum is not.

## Recurring mistakes

- A change to a public type changes the generated JSON schemas and reference pages. Check the docs build in the gate.
