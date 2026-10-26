# xtask

## Purpose

Repository tooling, run as `cargo xtask <command>`. It is not a platform crate, and `layers.toml` here does not check its dependencies. It uses `sc-api`, `sc-app`, `sc-cli`, `sc-db`, `sc-io`, `sc-kernel` and `sc-libbuild` to generate docs, check registries and run the benchmarks.

- `layers.toml` holds the layer of each platform crate. A new crate gets a layer and, if needed, a `same-layer` entry.
- Gate: `nix develop -c cargo xtask ci`.
- `oracle bookshelf`, `bench ispd2005` and `ispd2005-stats` need the ISPD 2005 benchmarks (`nix develop .#bench`). They are not part of CI, and CI does not fetch the benchmarks.
- `cache --gcroots` roots what CI needs (sky130). `--bench` also roots the ISPD 2005 benchmarks and Limbo.

## Invariants

- `cargo xtask ci` is what CI runs: taplo and rustfmt checks, clippy with `-D warnings` (all features, then `sc-app` without default features), `cargo check` of the `tracy` features, rustdoc with `-D warnings`, `cargo-machete`, the workspace tests with `PROPTEST_RNG_SEED=20261025`, the `sc-app` tests without default features, `cargo deny`, the layer check, parser coverage, the `sc-mmap` lint table check and the docs build.
- Property tests use the fixed seed. Exploration belongs in `cargo xtask fuzz`, which is not part of CI.
- Layers: a crate depends only on lower layers, or on its own layer if listed under `same-layer`. A `sc-*` crate that is not listed is a violation; other crates are not checked.
- `src/codes.rs` tests: every `pub` or `pub(crate)` `const X: Code = Code::new(...)` is registered once (`API` codes are registered inline), each crate uses its own prefixes (`API`, `KRN`, `BKS`/`IO`/`LEF`/`LIB`/`SDC`/`VLG`, `SCL`/`DB`, `LB`, `APP`), and `APP` and `DB` explanations end with a severity line.
- Pages under `docs/site/.../reference/` are generated, ignored by git and never edited by hand.

## Recurring mistakes

- A new crate with codes needs its prefix in the table in `src/codes.rs` and an entry in `sc_app::codes::registered()`.
- A new reader with an inventory needs `Format` entries in both `xtask/src/coverage.rs` and `crates/sc-io/tests/keywords.rs`. A reader without an inventory gets a `TABLE_ONLY` entry in `xtask/src/coverage.rs` instead, with its reference and tracking issue.
- Do not weaken a check to make a change pass. Fix the change, or record the decision.
