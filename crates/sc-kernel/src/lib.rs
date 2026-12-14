//! Compute kernels and their runtime.
//!
//! - Jobs and pools: [`Job`] carries the work budget, progress and cancellation; [`pool()`]
//!   and [`run_at()`] build and use thread pools.
//! - Deterministic building blocks: [`try_map`], [`try_map_deps`], [`for_chunks_mut`], [`tree_reduce`], [`exclusive_scan`],
//!   [`sort_by`], [`csr_from_pairs`], [`csr_by_rows`], [`compact`], [`cost_ranges`], [`levels()`], [`cyclic_components`], [`fixed_add`] and [`FixedAccum`], [`commit_round`]
//!   and the counter-based [`Rng`].
//! - Views: [`View`] exports a snapshot as arrays cut to what one kernel needs.
//! - Backends: [`Backend`] and [`select_backend`] choose the implementation per kernel.
//! - Context: [`Ctx`] and [`Env`] hold the state a command runs with.
//!
//! # Which runner to use
//!
//! - Coarse units with explicit dependency edges (a module that waits for the modules it reads,
//!   a net that waits for the nets before it) use [`try_map_deps`]: one task per item, no
//!   barrier, an error of the lowest failing index.
//! - Fine items that a graph puts in levels (millions of nodes, each a few operations, each
//!   reading only earlier levels) use [`run_waves`] over the [`Waves`] of [`levels()`]: a wave
//!   at a time, cut by cost into chunks ([`cost_ranges_by`]), a batch of chunks at once, one
//!   serial append of each batch in chunk order, and a wave that fits one chunk on the calling
//!   thread. The closures of a chunk cannot fail; a caller that needs an error returns it in
//!   the output of the chunk and reports the lowest index in `append`. Both runners give the
//!   same result at any thread count, and their tests use [`determinism_check`].
//!
//! # Determinism rules
//!
//! The same input, semantic knobs, seed and identity tuple must give bit-identical
//! results at any thread count. Work is partitioned by data, never by thread count.
//! Engines use only the building blocks of this crate for parallel work.
//!
//! - Do not call the `rayon` methods listed in `clippy.toml`. Clippy rejects them.
//! - Do not collect a parallel iterator into `Result<_, _>` or `Option<_>`. The
//!   collect returns whichever error or `None` a thread hit first, so it depends on
//!   timing. Clippy cannot ban one `FromParallelIterator` impl by path, so reviewers
//!   enforce this rule. Use `try_map` instead, which reports the lowest-index error.
//! - Do not use `rayon::spawn`, `spawn_fifo`, `scope`, `scope_fifo`, `broadcast` or
//!   `spawn_broadcast` in engines. Tasks they start finish in no fixed order, so
//!   results must be placed by task key, never by completion order.
//! - Count work in work units with [`Job::charge`] at serial points, never in wall-clock
//!   time.
#![allow(
    unreachable_pub,
    reason = "ratchet in xtask/ratchet.toml: make the item pub(crate) or re-export it"
)]

pub mod analysis;
pub mod backend;
pub mod chunks;
pub mod codes;
pub mod commit;
pub mod csr;
pub mod ctx;
pub mod fixed;
pub mod job;
pub mod levels;
pub mod map;
pub mod pool;
pub mod provided;
pub mod reduce;
pub mod rng;
pub mod rows;
pub mod scan;
pub mod scc;
pub mod self_check;
pub mod sort;
#[cfg(test)]
mod testing;
pub use sc_db::union_find;
pub mod view;
pub mod waves;
#[cfg(test)]
mod work_tests;

pub use analysis::{
    Analyses, Analysis, Key, Lease, Mark, Refresh, Rollback, Stats, StepEnd, Synced, put_back, take,
};
pub use backend::{Backend, backend_knob, opt_out_knob, select_backend};
pub use chunks::for_chunks_mut;
pub use codes::CODES;
pub use commit::{CommitKey, Round, commit_round};
pub use csr::csr_from_pairs;
pub use ctx::{Ctx, Cx, Env, QueryLimits, fail, fail_in, split_failure};
pub use fixed::{FixedAccum, FixedScale, fixed_add, round_dbu};
pub use job::{Job, JobChargeError, Progress, guard};
pub use levels::{INLINE_WAVE, Levels, levels, reach};
pub use map::{try_map, try_map_costed, try_map_deps};
pub use pool::{determinism_check, pool, run_at, serial, threads};
pub use reduce::{GRAIN, tree_reduce};
pub use rng::{Rng, philox4x32_10};
pub use rows::{
    TASK_COST, compact, cost_ranges, cost_ranges_by, csr_by_rows, fill_rows, for_ranges_mut,
    map_range, min_into, row_offsets, scatter,
};
pub use sc_api::event::TaskKey;
pub use sc_db::Csr;
pub use scan::exclusive_scan;
pub use scc::{Cyclic, cyclic_components, tarjan};
pub use self_check::{RunSelfCheck, self_check_on, self_check_requested};
pub use sort::{sort_by, sort_by_key};
pub use view::{Chunked, View};
pub use waves::{BATCH_CHUNKS_PER_THREAD, WaveStats, Waves, run_waves};
