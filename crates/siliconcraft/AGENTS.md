# siliconcraft

## Purpose

Layer 7, see `xtask/layers.toml`. The package that releases build: `dist` archives it (`siliconcraft-<target>.tar.xz`, `[package.metadata.dist]`), `nix/siliconcraft.nix` and `cargo build -p siliconcraft` build it. It holds `main` (`src/main.rs`) and the calls `main` needs: the global allocator, the build id (`SC_GIT_COMMIT`, `SC_GIT_DIRTY`, read here only), the worker manifest (`Workers::from_env()`) and `craft_cli::main_with`. The name, options, output and exit codes of the program are those of `craft-cli`; nothing of them is here.

## Invariants

- No command, option or output code here. It goes to `craft-cli` (the command line) or `sc-app` (the registry).
- Features: `tui` and `highlight` hand on to `craft-cli`; `tracy` and `tracy-alloc` (the Tracy memory profile replaces the allocator) are here, because only `main` reads them.
- `tests/it/` holds the tests that start the program as a process (`CARGO_BIN_EXE_siliconcraft`): version, allocator, run directory, `siliconcraft serve`. Tests of the command line through `craft_cli::run` stay in `craft-cli`.
- The archive name comes from this package name. `installer/install.sh` reads this name and the older `sc-cli-<target>.tar.xz` of earlier releases, by asking the release which one it offers (tested with a fake `curl` in `xtask/src/release.rs`).
