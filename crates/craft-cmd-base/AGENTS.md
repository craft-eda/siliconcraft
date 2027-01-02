# craft-cmd-base

## Purpose

Layer 4 (bottom of the command layer), see `xtask/layers.toml`. Holds the items shared by more than one command crate and by `sc-app`:

- `buildid.rs`: `BuildId`, the tool version with the source commit.
- `served.rs`: `BuildError`, `Lost` and `ServedModel`, the interface of served view models (`JobKey` and its dispatch stay in `sc-app`).
- `set.rs`: `parse_set` and `knob_value`, the parser of `--set name=value` and TOML knob values.
- `codes.rs`: `CODES`, the `APP` codes raised by more than one command crate (`APP0202`, `APP0203`, `APP1412`, `APP1415`, `APP1416`, `APP1418`).
- `testing.rs` (feature `testing` or unit tests): `Runner`, a minimal `craft_api::command::Registry<craft_kernel::Ctx>` for running one command crate's commands in its own tests without `sc-app`.

## Invariants

- Depends only on `craft-api`, `craft-kernel`, `serde_json` and `toml`. Never depends on another layer-4 crate or on `sc-app`.
- Every code in `CODES` is registered in `sc-app/src/codes.rs` (`registered()`) and has a valid `APP` prefix and `Severity:` sentence.
- Test: `./dev cargo nextest run -p craft-cmd-base`.
