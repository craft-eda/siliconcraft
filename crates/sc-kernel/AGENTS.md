# sc-kernel

## Purpose

Layer 2, see `xtask/layers.toml`. Owns the compute kernels and their runtime: `Job` (work budget, progress, cancellation), thread pools, the deterministic building blocks (`try_map`, `for_chunks_mut`, `tree_reduce`, `exclusive_scan`, `sort_by`, `csr_from_pairs` (the table type is `sc_db::Csr`, re-exported), in `rows.rs` the split by cost (`cost_ranges`, `TASK_COST`, `for_ranges_mut`) and the tables made a row at a time (`row_offsets`, `fill_rows`, `csr_by_rows`, `compact`, `map_range`, `scatter`, `min_into`), in `levels.rs` the wave passes (`levels`, `reach`), in `scc.rs` the components that hold a cycle (`cyclic_components`: parallel trim, then `tarjan` on the core), in `waves.rs` the waves of a levelled graph run in batches of chunks split by cost (`Waves`, `run_waves`), fixed-point sums, `commit_round`, the counter-based `Rng`), `View`, `Backend` selection and `Ctx` and `Env`.

- Codes use the prefix `KRN`, in `CODES` (`src/codes.rs`).

## Invariants

- The same input, semantic knobs, seed and identity tuple give bit-identical results at any thread count. Work is partitioned by data, never by thread count. `determinism_check` runs a kernel at several thread counts.
- Engines use only the building blocks of this crate for parallel work.
- `serial(f)` runs five building blocks (`try_map`, `map_range`, `sort_by` and `sort_by_key`, `for_chunks_mut`, `for_ranges_mut`) on the calling thread inside `f`, in index order: a rule check of a few shapes from inside a parallel task would otherwise wake the pool for nothing. The other blocks are not covered and a debug build panics when one runs inside a scope. Tests: `every_covered_block_runs_on_the_calling_thread_inside_a_serial_scope`, `the_scope_is_left_after_a_panic_and_nests`, `the_values_are_the_same_inside_a_serial_scope`, `a_block_a_serial_scope_does_not_cover_is_refused_in_a_debug_build`.
- A split follows the cost of the items, not their count: `cost_ranges` cuts a prefix sum of the costs into tasks of about `TASK_COST` units, a data constant far below the work of a thread, so the pool balances them by stealing. An atomic is allowed only where the result does not depend on the order of the operations (integer counts, `fetch_min`, one claim of a bit or of a place that a later step puts in order).
- `/clippy.toml` is workspace-wide. It bans the `rayon` and `std::thread` calls whose result depends on the split, the thread count or completion order (`sum`, `reduce`, `fold`, `spawn`, `scope`, `broadcast`, `available_parallelism` and the like), and `Instant::now` and `SystemTime::now`. Clippy rejects them in the gate.
- Work is counted in work units with `Job::charge` at serial points, never in wall-clock time.
- `Env` remains Send+Sync.
- `Env::pipeline` is the plan of the `pipeline` key of the step; a command reads it with `pipeline_plan` (the default order without a key) and takes the knob values of a pass with `pass_knobs`, which `unread_option` checks after the command.
- Every kernel has a CPU reference backend. A backend fallback warns, and under `--hermetic` it is the error `KRN0008`.

## Recurring mistakes

- Do not collect a parallel iterator into `Result` or `Option`. The collect returns whichever error or `None` a thread hit first, and clippy cannot ban that one impl, so reviewers do. Use `try_map`, which reports the lowest-index error.
- Place results from tasks by task key, never by completion order.
- Sum floats with the fixed-point building blocks.
