# xtask

## Purpose

Repository tooling, run as `cargo xtask <command>`. It is not a platform crate and `xtask/layers.toml` does not check its dependencies. It depends on `sc-api`, `sc-app`, `sc-cli`, `sc-db` and `sc-io` to generate docs and check registries.

- Every helper is an xtask command. Do not add one-off shell or Python scripts.
- `layers.toml` here holds the layer of each platform crate. A new crate gets a layer and, if needed, a `same-layer` entry.

## Invariants

- `cargo xtask ci` is what CI runs. It runs: taplo and rustfmt checks, clippy with `-D warnings` (all features, then `sc-app` without default features), `cargo check` of the `tracy` features, rustdoc with `-D warnings`, `cargo-machete`, the workspace tests with `PROPTEST_RNG_SEED=20261025`, the `sc-app` tests without default features, `cargo deny`, the layer check, parser coverage, the `sc-mmap` lint table check and the docs build.
- CI is reproducible. Property tests use the fixed seed. Exploration belongs in `cargo xtask fuzz`, which is not part of CI.
- `layers`: a crate depends only on lower layers, or on its own layer if listed under `same-layer`. A crate not listed is a violation.
- `src/codes.rs` tests: every `pub const X: Code = Code::new(...)` is registered exactly once, each crate uses its own prefixes (`API`, `KRN`, `IO`/`LEF`/`LIB`, `SCL`/`DB`, `LB`, `APP`), and `APP` and `DB` explanations end with `Severity: <error|warning|note>.`.
- `coverage`: every inventory entry has a construct row and the reverse.
- `docs`: pages under `docs/site/.../reference/` are generated, ignored by git and never edited by hand.

## Recurring mistakes

- A new crate with codes needs its prefix in the table in `src/codes.rs` and an entry in `sc_app::codes::registered()`.
- A new reader format needs an inventory and a `Format` entry in `src/coverage.rs`.
- Do not weaken a check to make a change pass. Fix the change, or record the decision.
- Tests must be able to fail. Write them first and see them fail, or prove them with a mutation.
- Run tools through `nix develop`. Do not rely on tools from the host.

## Commands

- Tests: `nix develop -c cargo nextest run -p xtask`
- Full gate: `nix develop -c cargo xtask ci`
