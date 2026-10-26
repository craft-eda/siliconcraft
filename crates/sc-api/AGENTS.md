# sc-api

## Purpose

Layer 0. Owns the typed interface shared by the registry, the CLI, bindings and the GUI: `Command` and `CommandMeta` (`command.rs`), diagnostics and the `Code` type (`diag.rs`), events (`event.rs`), design facts (`fact.rs`), knob definitions and provenance (`knob.rs`, `knob_macro.rs`) and the JSON helpers (`json.rs`).

- May depend on `sc-core` (same layer, listed in `xtask/layers.toml`), `serde`, `schemars` and `serde_json`.
- May not depend on `sc-db`, `sc-io`, `sc-kernel` or anything above layer 0.
- Holds no command implementations and no registry table. The table is in `sc-app`.

## Invariants

- Serialised enums use `snake_case` names.
- A diagnostic code is two to four upper-case letters and four digits (`Code::is_valid`). The API codes use the prefix `API` and are registered in `diag::CODES`.
- The `Fact` vocabulary is fixed here. Contract rules are checked by the registry in `sc-app` (`APP0013` to `APP0015`).
- Every knob has a `Provenance`: `literature:<citation>`, `measured:<benchmark>` or `proposed`. Parsing rejects anything else.
- Command `inputs` and `outputs` name top-level params that are file paths. Other schema shapes are not supported.

## Recurring mistakes

- One meaning per diagnostic code. Never widen a code's explanation to cover a new case; add a code.
- Algorithms and defaults cite a publication or our own measurement. No vendor names in docs or messages; use `GLOSSARY.md`.
- IDs are plain `u32` newtypes. Optional references in stored data use a sentinel, not `Option`.
- Tests must be able to fail. Assert codes and message details, not only that a diagnostic exists.
- A change to a public type changes the generated JSON schemas and the reference pages. Check the docs build in the gate.

## Commands

- Tests: `nix develop -c cargo nextest run -p sc-api`
- Full gate: `nix develop -c cargo xtask ci`
