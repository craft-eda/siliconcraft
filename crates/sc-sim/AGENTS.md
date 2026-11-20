# sc-sim

## Purpose

Layer 2, see `xtask/layers.toml`. The shared bit-parallel simulation kernel. Depends on `sc-kernel` and `multiversion` only: no `sc-db`, no `sc-bit`. It owns:

- the word layout: a row of `W` words of 64 lanes for every node; lanes are patterns (`sc-check`) or cycles (a replay of a trace);
- the graph (`graph.rs`): `Builder` takes nodes in dependency order (`input`, `zero`, `and`, `xor`, `mux`, `table` of up to 6 inputs, fanins `Edge` with a complement flag) and `build` sorts them by level into a `Graph`; a row is addressed by its slot (`Graph::slot`);
- the evaluation (`eval.rs`): `Graph::evaluate` fills `Values` level by level, a level cut by cost into tasks (`cost_ranges_by`) run in parallel; a level that is one task runs on the calling thread. A truth table is compiled when it is added (`prog.rs`) into a short straight-line program over registers of lanes (Shannon expansion on the last input, constant cofactors folded, a mux as three operations);
- the counts (`count.rs`): `Counts::add` adds ones and toggles per row for a block of lanes that are cycles, with the last lane carried from block to block;
- the dispatch (`simd.rs`): `multiversion` compiles the two hot loops (a task of the evaluation, the counting of a chunk of rows) for AVX-512, AVX2 and SSE4.2 and picks the best at run time. The loops stay plain Rust.

- Design page: `design/frontend-and-synthesis/simulation-kernel.md` (word layout, bound, SIMD choice and numbers, `W`, isolation).
- Test: `nix develop -c cargo nextest run -p sc-sim`. The measure tests are ignored and run in release: `cargo nextest run --release -p sc-sim --run-ignored only --no-capture measure_w` (knobs in the file).

## Invariants

- Values are the same at any thread count and for any `W`: a task writes rows of its own level and reads rows of earlier levels, and lanes do not depend on each other. Counts are integers.
- Memory of one evaluation: `nodes x W x 8` bytes of values plus 24 bytes per row of counts; the graph is about 40 bytes per node. Nothing else grows with the graph or the number of blocks.
- A level with an input or zero node at level 0 is never written by `evaluate`; a table with no inputs is a node above level 0 and is computed.
- Serial parts: the build of the graph (one pass over the nodes, edit-sized next to the evaluations that follow it), the loop over levels, a level of one task. Everything else is parallel.
- The target features of the dispatch are named in `simd.rs`; builds name no target CPU. A loop that is not in `simd.rs` runs for the baseline CPU.

## Recurring mistakes

- Do not call a loop body from outside the `multiversion` function and expect it to use the wide instructions: only code inlined into the clone does (`#[inline(always)]` on the bodies).
- The first cycle of a run has no cycle before it and is not a toggle. Carry the last lane across blocks, never reset it.
