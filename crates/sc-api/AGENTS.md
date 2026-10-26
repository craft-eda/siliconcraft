# sc-api

## Purpose

Layer 0, see `xtask/layers.toml`; may use `sc-core`, its same-layer exception. Owns the typed interface shared by the registry and the CLI: `Command` and `CommandMeta` (`command.rs`), diagnostics and `Code` (`diag.rs`), events (`event.rs`), design facts (`fact.rs`), knob definitions and provenance (`knob.rs`, `knob_macro.rs`) and the JSON helpers (`json.rs`).

- Holds no command implementations and no registry table. The table is in `sc-app`.
- Design pages: `step-contracts.md`, `flows-and-step-hashes.md`.

## Invariants

- Serialised enums use `snake_case` names.
- A code is two to four upper-case letters and four digits (`Code::is_valid`). API codes use the prefix `API` and are registered in `diag::CODES`.
- The `Fact` vocabulary is fixed here. The registry in `sc-app` checks contracts (`APP0013` to `APP0015`).
- Every knob has a `Provenance`: `literature:<citation>`, `measured:<benchmark>` or `proposed`. Parsing rejects anything else.
- Command `inputs` and `outputs` name top-level params that are file paths. Other schema shapes are not supported.

## Recurring mistakes

- A change to a public type changes the generated JSON schemas and reference pages. Check the docs build in the gate.
