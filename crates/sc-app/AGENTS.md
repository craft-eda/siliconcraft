# sc-app

## Purpose

Layer 4. Owns the concrete command registry (`registry.rs`, `builtin.rs`, `io/`), the app knobs, flows and their step hashes and contracts (`flow.rs`, `config.rs`, `contract.rs`, `prepare.rs`, `resolve.rs`), the session and flow runner (`session.rs`, `run.rs`), the step store and run directory (`store.rs`, `rundir.rs`), the diagnostic sinks (`sink/`), the severity policy, the build id and the code tables (`codes.rs`).

- May depend on `sc-api`, `sc-db`, `sc-io`, `sc-kernel` and `sc-libbuild`.
- May not depend on `sc-cli`. Nothing here reads the command line.
- Its codes use the prefix `APP`. `codes::registered()` lists the codes of every crate.
- Features: `parquet` (default) is the `metrics.parquet` sink; `tracy` is profiling. Both must keep building (`cargo xtask ci` checks `--no-default-features` and `--features tracy`).

## Invariants

- The registry is the single table of commands. The CLI, the docs and bindings are generated from it. A bad registration gives `APP0001` to `APP0015` and is not registered.
- A step's checkpoint hash covers the knobs of the namespaces its command declares, `run.seed`, `diag.*`, params, hooks and digests of the declared input files. Not the tool version.
- `prepare` checks the facts of the whole flow before any step runs (`APP0701`, `APP0702`). The tests are in `contract.rs`.
- Resume checks the stored hash, build and facts (`APP0602`, `APP0603`, `APP0704`). `--hermetic` makes an unknown build id `APP0302`.
- Deterministic sinks (`events.jsonl`, `metrics.parquet`, `report/`) carry no wall-clock time, progress or host data.
- Explanations of `APP` codes end with `Severity: <error|warning|note>.` `xtask/src/codes.rs` checks it, the prefixes and that each code is registered once.
- Severity policy changes warnings and notes only; errors stay errors.

## Recurring mistakes

- Command `meta` and contracts (`knobs`, `inputs`, `outputs`, `requires`, `provides`, `invalidates`) match what the command does. Input and output files and semantic knobs are declared, so the step hash covers them. Tests in `config.rs` (`input_file_changes_hash`) show how to prove it.
- Diagnostics from a command reach the step with their codes and spans. Notes are folded.
- `APP0801` (`LIB_BUILD_SILENT`) is only for a command that failed without an error diagnostic. Never use it to wrap a diagnostic that exists.
- A failed command leaves the design untouched. Checks run before the first `Txn` call; on `Err` the transaction is dropped, never committed. Tests assert the epoch and undo, not only `content_eq`.
- `Txn::design()` names are stale until commit (#140). Read names interned in the same transaction from the `Db`.
- No silent defaults or silent changes. A value not given is `None` or a published default with a note.
- One meaning per diagnostic code. Add a code instead of widening an explanation.
- Algorithms and defaults cite a publication or our own measurement (`literature:`, `measured:`, `proposed`).
- Determinism: no `HashMap` iteration order in any output; use `BTreeMap` or sorted keys.
- Tests must be able to fail. Write them first and see them fail, or prove them with a mutation. Assert codes and message details.

## Commands

- Tests: `nix develop -c cargo nextest run -p sc-app`
- Full gate: `nix develop -c cargo xtask ci`
