# sc-app

## Purpose

Layer 4, see `xtask/layers.toml`. Owns the concrete command registry (`registry.rs`, `builtin.rs`, `io/`, with `io.read_bookshelf`, `io.write_bookshelf` and the Verilog commands, and `synth/` with `rtl.read`, `synth.elaborate` and `synth.insert_ties`, `floorplan.rs` with `floorplan.init`, and `place/` with `place.check`, `place.global`, `place.legalize` and `place.detailed`), the app knobs, flows with their step hashes and contracts (`flow.rs`, `config.rs`, `contract.rs`, `prepare.rs`, `resolve.rs`), the session and flow runner (`session.rs`, `run.rs`), the step store and run directory (`store.rs`, `rundir.rs`), the diagnostic sinks (`sink/`), the severity policy, the build id, the code tables (`codes.rs`) and the section registry of the IR extensions (`sections.rs`: `bit`, `rtl`, `word`, `word.golden`).

- Nothing here reads the command line; `sc-cli` does.
- Codes use the prefix `APP`. `codes::registered()` lists the codes of every crate that has codes.
- Features: `parquet` (default) is the `metrics.parquet` sink; `tracy` is profiling. The gate checks `--no-default-features` and `--features tracy`.
- The binary `sc-app-fake-slang` is the source of `sc-fake-slang`, built here because `CARGO_BIN_EXE_*` names only the binaries of the test's own package; the tests of `rtl.read` and `synth.elaborate` pin it as `slang`.
- Design pages: `rtl-frontend.md`, `flows-and-step-hashes.md`, `step-contracts.md`, `run-directory-and-resume.md`, `bookshelf-masters.md`, `def-import.md`, `tie-cells.md`, `floorplan-init.md`.

## Invariants

- The registry is the single table of commands. The CLI and the docs are generated from it. A bad registration gives `APP0001` to `APP0019` and is not registered.
- A step's checkpoint hash covers the knobs of the namespaces its command declares, `run.seed`, `diag.*`, params, hooks and digests of the declared input files, nested ones included (`param_path.rs` reads the field paths). Not the tool version.
- `prepare` checks the facts of the whole flow before any step runs (`APP0701`, `APP0702`). Tests are in `contract.rs`.
- Resume checks the stored hash, build, worker pins and facts (`APP0602`, `APP0603`, `APP0605`, `APP0704`). The checkpoint `tool_version` is `store::tool_version(build, workers)`; `sc-cli` is the only reader of `SC_WORKERS`. Under `--hermetic`, an unknown build id is `APP0307` (`APP0302` is the note without it); another build is `APP0605` (`APP0603` is the note).
- Owned checkpoints are written only inside the run directory: `CheckpointStore::save` requires the resolved `checkpoints` folder to be exactly `<run>/checkpoints` and writes to that resolved path (`APP0504`; `APP0505` if a path cannot be resolved). A link at the file path is replaced, not followed. Every other checkpoint is read by copy-then-map.
- A query step (no Python hook) writes `<step>.alias`, not a checkpoint, if the database is unchanged (same database by pointer, epoch, high-water marks, name count) and its input is held by this run (`StepStore::alias`). A step has a checkpoint or an alias, never both. A damaged alias is `APP0604`. Tools that open a step use `store::resolve_step`. Tests are in `tests/query_steps.rs`.
- Every checkpoint read and `db.migrate` use `sections::section_registry()`, never `SectionRegistry::core()`.
- `Identity.workers` and the checkpoint tool version carry the worker pins. Absolute paths never reach `events.jsonl` or other run outputs.
- Deterministic sinks (`events.jsonl`, `metrics.parquet`, `report/`) carry no wall-clock time, progress or host data.
- The severity policy changes warnings and notes only; errors stay errors. It is the only caller of `Diagnostic::with_severity`: the code keeps its registered severity, and a diagnostic carries the policy's choice.
- `xtask/src/codes.rs` checks that every code constant is registered once, the prefixes, that the last sentence of each explanation names the severity of the code, that every `Code::<severity>("X")` literal in non-test code has the registered severity, and that only the policy calls `with_severity`.
- A code has one severity. A case that is raised at another severity gets its own code: `APP0302` and `APP0307`, `APP0603` and `APP0605` are the note and the `--hermetic` error of the same condition.
- `rtl.read` stores logical paths only (a named root `NAME=DIR` maps a path under `DIR` to `NAME/<rest>`); every message names the logical path, never a host path.

## Recurring mistakes

- Build `meta` with `CommandMeta::new` (see `sc-api`). Command `meta` and contracts (`knobs`, `inputs`, `outputs`, `requires`, `provides`, `invalidates`) match what the command does. Declare input and output files and semantic knobs, so the step hash covers them. `input_file_changes_hash` in `config.rs` shows the proof.
- Diagnostics from a command reach the step with codes and spans. Notes are folded.
- `APP0801` (`SILENT_FAILURE`) is only for a command that failed without an error diagnostic.
- A failed command leaves the design untouched. Checks run before the first `Txn` call; on `Err` drop the transaction, never commit. Tests assert the epoch and undo, not only `content_eq`.
- `io/def.rs` has `io.read_def`, `io.read_placed_def` and `io.write_def`. Contracts are static, so `placed` needs its own command (`io.read_placed_def`); the file cannot change what a command provides.
- A parameter cannot have the name of a global option (`APP0016`), so `io.write_def` takes `def_version`, not `version`.
- A string param is classified in `inputs`, `outputs` or `plain_strings`, also behind a `$ref` (a newtype). A string enum is exempt. A `serde_json::Value` param is refused (`APP0019`); give the command a typed param instead.
- `synth.insert_ties` picks the tie cell by function (`tie_pin` in `synth/tie.rs`), never by name. It checks everything on the snapshot first and commits only if there is work, so a second run changes nothing.
- On `Txn::design()`, looking up a name interned in the open transaction can panic (#140). Use `Db::name`.
- `place.check` has a required param `require: legal | report`, a closed enum with no default. `legal` raises one error per violation kind (`PLC0101` to `PLC0105`); `report` raises one note `PLC0107` with the counts per kind and succeeds. The truncation note `PLC0106` and the metrics are the same in both modes. Every caller passes `require`.
- `place.legalize` has a required param `scope: all | illegal`, no knobs. It builds the model and legalises on the snapshot, and opens its transaction only when the result exists, so `PLC0601`, `PLC0602`, `PLC0603`, a spent budget (`KRN0002`) and a cancel (`KRN0003`) leave the epoch. `PLC0604` (the result fails `check`) is raised inside `legalize`, before the command opens its transaction, so it leaves the epoch the same way; no input reaches it, and `lg::verify` is tested on a forced placement in `sc-place`. It commits `Placed` for every movable instance.
- `place.global` has a required param `init: center | current` and the knobs `place.global` (registered by `place/global.rs` from `sc_place::knobs::PlaceGlobalKnobs`) and `kernel.backend.place`. It runs the solver on the snapshot and opens its transaction only after it returns, so `PLC0404`, `PLC0403`, a spent budget (`KRN0002`) and a cancel (`KRN0003`) leave the epoch. It commits rounded positions with status `Placed` and keeps orientations; it provides `placed` and invalidates `legal` and `parasitics`. `tests/place_resume.rs` checks that a flow stopped after it and resumed gives the same checkpoints.
- `place.detailed` has no params and the knobs `place.dp` (registered in `Registry::standard`; `DpKnobs::from_values` reads them and `DpKnobs::check` raises `PLC0703`). It requires `legal`, provides nothing (`legal` stays) and invalidates `parasitics`. It builds the model and runs `detailed` on the snapshot and opens its transaction only when a cell moved, so `PLC0701`, `PLC0702`, `PLC0703`, `KRN0002` and `KRN0003` leave the epoch, and a run that finds nothing leaves it too. It commits `Placed` for the moved cells only. It raises the note `PLC0752` once with the count when matching left sets unmatched. Its metrics are `place.dp.gain.dbu`, `place.hpwl.dbu` and `place.dp.round.hpwl` tagged with the pass.
- `floorplan.init` plans in `sc-floorplan` on the snapshot and opens its transaction only when the plan exists. It has no parameter defaults.
