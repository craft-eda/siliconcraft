# sc-kernel

## Purpose

Layer 2. Owns the compute kernels and their runtime: `Job` (work budget, progress, cancellation), thread pools, the deterministic building blocks (`try_map`, `tree_reduce`, `exclusive_scan`, `sort_by`, `csr_from_pairs`, fixed-point sums, `commit_round`, the counter-based `Rng`), `View`, `Backend` selection and `Ctx` and `Env`.

- May depend on `sc-api`, `sc-core`, `sc-db` and `rayon`.
- May not depend on `sc-io`, `sc-libbuild`, `sc-app` or `sc-cli`.
- Its codes use the prefix `KRN` and are in `CODES` (`src/codes.rs`).

## Invariants

- The same input, semantic knobs, seed and identity tuple give bit-identical results at any thread count. Work is partitioned by data, never by thread count. `determinism_check` runs a kernel at several thread counts.
- Engines use only the building blocks of this crate for parallel work.
- `clippy.toml` bans the `rayon` methods whose result depends on the split. Clippy rejects them in the gate.
- Work is counted in work units with `Job::charge` at serial points, never in wall-clock time.
- Every kernel has a CPU reference backend. A backend fallback warns, and under `--hermetic` it is the error `KRN0001`.

## Recurring mistakes

- Do not collect a parallel iterator into `Result` or `Option`. Clippy cannot ban it, so reviewers do. Use `try_map`, which reports the lowest-index error.
- Do not use `rayon::spawn`, `scope`, `broadcast` and the like in engines. Place results by task key, never by completion order.
- Determinism: no `HashMap` iteration order in any output, IDs in creation order, floats summed with the fixed-point building blocks, canonical encodings only.
- One meaning per diagnostic code. Add a code instead of widening an explanation.
- Algorithms and defaults cite a publication or our own measurement (`literature:`, `measured:`, `proposed`). No vendor names.
- Tests must be able to fail. Write them first and see them fail, or prove them with a mutation. Assert codes and message details.

## Commands

- Tests: `nix develop -c cargo nextest run -p sc-kernel`
- Full gate: `nix develop -c cargo xtask ci`
