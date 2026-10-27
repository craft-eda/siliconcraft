# sc-cli

## Purpose

Layer 5, see `xtask/layers.toml`. Owns the `sc` command line: the clap command tree generated from the registry (`args.rs`), output and exit codes, `sc explain` and the flow entry point (`lib.rs`, `main.rs`).

- It holds no engine or command logic. A command is added to the registry in `sc-app`, and the CLI picks it up.
- Design pages: `flows-and-step-hashes.md`, `run-directory-and-resume.md`, `terminal-dashboard.md`.

## Invariants

- Each registry command becomes a nested subcommand (`db.stats` is `sc db stats`). Options come from the top-level `properties` of the params schema, so no command has a hand-written option.
- `run` takes the registry, the build id, the loaded worker manifest (`Workers::from_env()` in `main.rs`; an error fails a run with its code, not help or `sc explain`), `color_auto`, the arguments and the two output streams, so tests inject all of them. `main_with` and `main.rs` read the terminal, `NO_COLOR` and the real streams.
- An unknown code given to `sc explain` is an error (`explain_unknown`).
- `--hermetic` rejects Python hooks (`hermetic_rejects_python_hook` in `tests/cli.rs`).
- `tests/sky130.rs` needs `SC_SKY130_HD`, which `nix develop` sets.
- `sc watch` (`src/watch/`, feature `tui`, off by default) is display only: it opens `events.jsonl` read-only, never writes into the run directory, uses no thread and no clock. Reading is capped (line, poll, lists, text); a bad line is a row in the list, never a panic. Keep the model and `tail.rs` free of terminal code. Run its tests with `--features tui`; `cargo xtask ci` does.

## Recurring mistakes

- Diagnostics reach the user with their codes and spans. Do not turn an error into a plain string.
- Do not add a default in the CLI that the command does not publish. A value not given stays absent.
- Assert exit codes as well as output.
