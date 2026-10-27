---
title: Timing engine crate
---

## Decision

The timer is the crate `sc-timing` (layer 3). It depends on `sc-api`, `sc-core`, `sc-db`, `sc-io` and `sc-kernel` and on no engine. It holds the core types (IDs, early/late and rise/fall indices, the scenario), the delay calculation (see "Delay calculation"), the timing sources and the levelised graph (see "Timing graph"), the Steiner trees of net wiring (see [Steiner trees](/design/steiner-trees/)), the knobs `timing.grain`, `timing.delay_calc`, `timing.pd_degree` and `timing.pd_alpha`, and the codes `TIM0001` (internal invariant broken), `TIM0002` (timer state belongs to another design generation), `TIM0101` to `TIM0108` (graph and sources), `TIM0302` to `TIM0306` (delay calculation) and `TIM0402` (FLUTE table data malformed). Values are plain `f64` in ps, fF and kOhm, the units of `.sclib`.

Parallel work is split into chunks of `timing.grain` items and uses only `sc-kernel` building blocks. `sc_kernel::for_chunks_mut(out, grain, f)` calls `f(start, chunk)` on `out.chunks_mut(grain)` in parallel. Each element has one writer, and the cut depends on the grain and never on the thread count. `f` must be grain-invariant (each element depends on its own index only), so the result is the same at any grain too. Reductions use `tree_reduce` with its fixed grain, never `timing.grain`.

`timing.grain` is 1024, `proposed`, and not semantic; it has not been measured.

`kernel.backend.sta` is registered in `sc-app` with the default `cpu`. No command reads it yet.

## Evidence

Maintained crates checked on 2026-10-27:

| Need | Candidate | Verdict |
|---|---|---|
| Steiner trees | `steiner-tree` 0.0.5 (GPL-3.0-or-later) | fails cargo-deny |
| STA | `klayout-sta` 0.0.1 (GPL-3.0-only) | fails cargo-deny |
| Graph | `petgraph` 0.8.3 (MIT OR Apache-2.0) | no level-renumbered CSR or structure-of-arrays values |
| 2-D interpolation | `ndarray-interp` 0.6.0 (MIT), `interp` 2.1.2 (MIT OR Apache-2.0) | the first pulls in `ndarray`, the second is 1-D only |
| Sparse matrices | `sprs` 0.11.6 (MIT OR Apache-2.0) | Elmore delay is two tree passes; not needed |
| Union-find | `union-find` 0.4.4 (MIT OR Apache-2.0) | a rank-based root cannot give the joined net the lowest ID |
| Wildcards | `globset` 0.4.20 (Unlicense OR MIT) | path-oriented |

The result of `for_chunks_mut` is tested at grains 1, 7, 1024, 10 000 and 20 000, and at 1, 2 and 8 threads.

## Revisit when

A maintained crate with a compatible licence offers a levelised timing graph with structure-of-arrays values, or a benchmark shows 1024 is a poor chunk size.
