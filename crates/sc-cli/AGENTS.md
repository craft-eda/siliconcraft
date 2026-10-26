# sc-cli

## Purpose

Layer 5, the top of the stack. Owns the `sc` command line: the clap command tree generated from the registry (`args.rs`), the output and exit codes, `sc explain` and the flow entry point (`lib.rs`, `main.rs`).

- May depend on `sc-api`, `sc-app`, `sc-io` and `sc-kernel`.
- Nothing may depend on it except `xtask`, which is not layer-checked.
- It holds no engine or command logic. A command is added to the registry in `sc-app`, and the CLI picks it up.

## Invariants

- Each registry command becomes a nested subcommand (`db.stats` is `sc db stats`). Options come from the top-level `properties` of the params schema, so the CLI never has a hand-written option for a command.
- `run` takes the registry, the build id, the arguments and the two output streams, so tests inject all of them. Do not read the terminal, `NO_COLOR` or the real streams inside it. `main_with` and `main.rs` do that.
- Diagnostics are printed with their codes. An unknown code to `sc explain` is an error.
- `--hermetic` rejects Python hooks (`hermetic_rejects_python_hook` in `tests/cli.rs`).

## Recurring mistakes

- Diagnostics reach the user with their codes and spans. Do not turn an error into a plain string.
- Do not add a defaulted value in the CLI that the command does not publish. A value not given stays absent.
- Tests must be able to fail. Write them first and see them fail, or prove them with a mutation. Assert codes, exit codes and message details, not only that output is non-empty.

## Commands

- Tests: `nix develop -c cargo nextest run -p sc-cli`
- Full gate: `nix develop -c cargo xtask ci`
