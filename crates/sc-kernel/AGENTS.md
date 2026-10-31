# sc-kernel

## Purpose

Layer 2, see `xtask/layers.toml`. Owns the compute kernels and their runtime: `Job` (work budget, progress, cancellation), thread pools, the deterministic building blocks (`try_map`, `for_chunks_mut`, `tree_reduce`, `exclusive_scan`, `sort_by`, `csr_from_pairs` (the table type is `sc_db::Csr`, re-exported), fixed-point sums, `commit_round`, the counter-based `Rng`), `View`, `Backend` selection and `Ctx` and `Env`.

- Codes use the prefix `KRN`, in `CODES` (`src/codes.rs`).

## Invariants

- The same input, semantic knobs, seed and identity tuple give bit-identical results at any thread count. Work is partitioned by data, never by thread count. `determinism_check` runs a kernel at several thread counts.
- Engines use only the building blocks of this crate for parallel work.
- `/clippy.toml` is workspace-wide. It bans the `rayon` and `std::thread` calls whose result depends on the split, the thread count or completion order (`sum`, `reduce`, `fold`, `spawn`, `scope`, `broadcast`, `available_parallelism` and the like), and `Instant::now` and `SystemTime::now`. Clippy rejects them in the gate.
- Work is counted in work units with `Job::charge` at serial points, never in wall-clock time.
- `Env` remains Send+Sync. Its optional unique boxed observation relay accepts offers through `&mut self` only; it moves with the root environment. Root `emit` preserves canonical diagnostics regardless of refusal. Shared `&Env` never offers observations. `Job::retained_bytes` reports source-owned Inner/cancellation Arc requested layouts, not clone cost or RSS.
- Every kernel has a CPU reference backend. A backend fallback warns, and under `--hermetic` it is the error `KRN0008`.

## Recurring mistakes

- Do not collect a parallel iterator into `Result` or `Option`. The collect returns whichever error or `None` a thread hit first, and clippy cannot ban that one impl, so reviewers do. Use `try_map`, which reports the lowest-index error.
- Place results from tasks by task key, never by completion order.
- Sum floats with the fixed-point building blocks.
