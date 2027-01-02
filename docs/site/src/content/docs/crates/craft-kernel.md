---
title: craft-kernel
description: Compute kernels and their runtime.
---

Layer 2.

`craft-kernel` owns the compute kernels and their runtime:

- `Job`: a work budget, progress and cancellation,
- thread pools,
- the deterministic building blocks: `try_map`, `tree_reduce`, `exclusive_scan`, `sort_by`, `csr_from_pairs`, fixed-point sums, `commit_round` and the counter-based `Rng`,
- `View`,
- `Backend` selection,
- `Ctx` and `Env`,
- `Analyses` and `Analysis`: the derived views of the database that a step keeps (a timer, the gate lists of a rewrite), with a key, an epoch, a lease for one holder and a hook that goes back with the journal, in `Env::analyses` ([Pass infrastructure](/design/platform/pass-infrastructure/)).

The table type of `csr_from_pairs` is `craft_db::Csr`, re-exported. Codes use the prefix `KRN`.

The test-only [allocation ownership witness](/design/platform/kernel-allocation/) records requested layouts across worker threads under an explicit audited test pool configuration.
