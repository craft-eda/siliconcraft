# Pinned rayon-core source

This directory is rayon-core 1.13.0 from the crates.io release archive:
<https://crates.io/api/v1/crates/rayon-core/1.13.0/download>.

- Archive SHA256: `22e18b0f0062d30d4230b2e85ff77fdfe4326feb054b9783a3460d8435c8ab91`.
- Upstream commit: `7af20d7692d5decbcb4adcaa079cd607e3e50814`, path `rayon-core`, as recorded in `.cargo_vcs_info.json`.
- Upstream source: <https://github.com/rayon-rs/rayon/tree/7af20d7692d5decbcb4adcaa079cd607e3e50814/rayon-core>.
- License: MIT OR Apache-2.0. Original copyright and both license files are retained.
- The archive has 42 files. Its hash identifies the original archive, not this patched tree.

## Local delta

- `src/sleep/mod.rs` initializes each worker sleep condition variable through
  `notify_all` during construction, before workers start. On the pinned Darwin
  standard library this creates its lazy backing during pool setup. There is
  no new public API, feature or scheduler hook.
- The same file has an isolated private constructor allocation regression.
  It constructs actual sleep states at 1, 2 and 8 workers, then notifies their
  exact condition variables under Dispatch. No workers or timing assumptions
  are involved. `craft-alloc-probe` is a test-only path dependency.
- `Cargo.toml` adds that dev-dependency and an empty standalone workspace;
  repository TOML formatting places its existing keywords on one line.
  `Cargo.lock` adds that package and updates only crossbeam-epoch 0.9.18 to
  0.9.21 and rand 0.9.2 to 0.9.3 under the original manifest constraints.
  These compatible versions address RUSTSEC-2026-0204 and RUSTSEC-2026-0097;
  no advisory or license-policy exception is applied.
- `AGENTS.md`, `CLAUDE.md` and this provenance note describe this foreign crate.

The root workspace excludes this directory and patches crates.io rayon-core
to this path. `cargo xtask ci` explicitly runs its isolated regression with
the root target directory. There is no Cargo cache modification or source
download patching step.

The local copy keeps the repair reviewable and reproducible without publishing
a fork. Replace it with an approved immutable upstream source when that source
initializes these same sleep condition variables before algorithm dispatch and
passes the direct allocation regression and existing kernel ownership tests.
Compiler, target and runtime source changes require a new source audit.
