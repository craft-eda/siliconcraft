# xtask

## Purpose

Repository tooling, run as `cargo xtask <command>`. It is not a platform crate, and `layers.toml` here does not check its dependencies. It uses `sc-api`, `sc-app`, `sc-cli`, `sc-db`, `sc-io`, `sc-kernel` and `sc-libbuild` to generate docs, check registries and run the benchmarks.

- `layers.toml` holds the layer of each platform crate. A new crate gets a layer and, if needed, a `same-layer` entry.
- Gate: `nix develop -c cargo xtask ci`.
- `oracle bookshelf`, `bench ispd2005` and `ispd2005-stats` need the ISPD 2005 benchmarks (`nix develop .#bench`). They are not part of CI, and CI does not fetch the benchmarks.
- `cache --gcroots` roots what CI needs (sky130). `--bench` also roots the ISPD 2005 benchmarks and Limbo. `--ref` also roots OpenSTA and OpenROAD (`nix develop .#ref`). `--synth` also roots the pinned workers (`.#sc-workers`) and the RTL corpus (`.#ibex-src`, `.#epfl`, `.#sv-tests`).
- `bench ref-tools` runs OpenSTA (`SC_OPENSTA`, GPL-3.0) and OpenROAD (`SC_OPENROAD`) from `nix develop .#ref` on the sky130 Liberty file and a one-buffer netlist and checks that both print the same, positive setup slack, equal to the expected `9.948`. The tools are only run as processes, never linked. Not part of CI.
- `frontend kinds` writes `workers/slang/src/kinds.inc` from `kinds.tsv`; a CI test checks that it is current. `frontend record [--case X]` (which also writes `tests/word/<case>.word`), `check` and `corpus [--design ibex|epfl|sv-tests] [--bless]` (the manifests and `sv-tests.tsv` of `bench/frontend`, see `src/corpus.rs`; `--bless` rewrites the tsv) run the pinned slang worker from `SC_WORKERS` and need `nix develop .#synth`. They are not part of CI, which never builds or runs slang. The worker denies itself every file access with Landlock and exits with 4 without it, so the host that runs `frontend record|check|corpus`, and the self-hosted nightly runner, need Linux 5.13 or later with `landlock` in the active LSM list (`cat /sys/kernel/security/lsm`). `frontend cite-check` needs the local text of IEEE 1800-2023.

## Invariants

- `cargo xtask ci` is what CI runs: taplo and rustfmt checks, clippy with `-D warnings` (all features, then `sc-app` without default features), `cargo check` of the `tracy` features, rustdoc with `-D warnings`, `cargo-machete`, the workspace tests with `PROPTEST_RNG_SEED=20261025`, the `sc-app` tests without default features, `cargo deny`, the layer check, parser coverage, the `sc-mmap` lint table check, the guide examples and the docs build.
- `src/examples.rs` (`cargo xtask examples [--bless] [--only <page>]`) runs the `sh run` blocks of `docs/site/src/content/docs/guide/` and compares each with its `out` block. Its module documentation holds the block syntax, the accident guard and the output filter (`normalise`), the only place where unstable text is replaced; add to it, with a test, rather than editing a page. Output blocks are generated, never typed. It needs `SC_SKY130_HD`.
- Property tests use the fixed seed. Exploration belongs in `cargo xtask fuzz`, which is not part of CI.
- Layers: a crate depends only on lower layers, or on its own layer if listed under `same-layer`. A `sc-*` crate that is not listed is a violation; other crates are not checked.
- `src/codes.rs` tests: every `pub` or `pub(crate)` `const X: Code = Code::error(...)` (or `warning`, `note`) is registered once, each crate uses its own prefixes (`API`, `KRN`, `BKS`/`IO`/`LEF`/`LIB`/`SDC`/`VLG`, `SCL`/`DB`, `LB`, `APP`), every explanation ends with its severity as the last sentence, that sentence names the severity of the code, every code literal in non-test code has the registered severity (so a code is written once), and only the severity policy calls `Diagnostic::with_severity`. The scans cut a file at a column-0 `#[cfg(test)]` line followed by a `mod` line and have unit tests on synthetic source.
- Pages under `docs/site/.../reference/` and `docs/site/.../coverage/` are generated, ignored by git and never edited by hand. The coverage pages are `coverage/index` (the definitions of the four levels and one table row per `FORMATS` entry) and one page per format. They use inline HTML classes (`cov-status`, `cov-bar`, `cov-filter`) that `docs/site/src/styles/coverage.css` styles and `docs/site/public/coverage-filter.js` wires. Codes in notes link to the anchors (`<a id="CODE">`) that the codes page writes in the summary cell of each code.

## Recurring mistakes

- A new crate with codes needs its prefix in the table in `src/codes.rs` and an entry in `sc_app::codes::registered()`.
- A new reader needs a `Format` entry in `xtask/src/coverage.rs`, and for the sc-io readers also one in `crates/sc-io/tests/keywords.rs`. The `SystemVerilog` inventory of `sc-frontend` is checked by that crate's own tests and by xtask (`coverage`, `frontend cite-check`), not by `sc-io/tests/keywords.rs`. Every reader has an inventory; one that cannot get one must not be added.
- Do not weaken a check to make a change pass. Fix the change, or record the decision.
