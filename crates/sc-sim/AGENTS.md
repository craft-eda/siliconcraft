# sc-sim

## Purpose

Layer 2, see `xtask/layers.toml`. The shared bit-parallel simulation kernel. Depends on `sc-kernel` and `multiversion` only: no `sc-db`, no `sc-bit`. It owns:

- the word layout: a row of `W` words of 64 lanes for every node; lanes are patterns (`sc-check`) or cycles (a replay of a trace);
- the graph (`graph.rs`): `Builder` takes nodes in dependency order (`input`, `zero`, `and`, `xor`, `mux`, `prev`, `table` of up to 6 inputs, fanins `Edge` with a complement flag) and `build` sorts them by level into a `Graph`; a row is addressed by its slot (`Graph::slot`). A caller with many nodes has the levels already and uses `Graph::placed` (nodes per level and `spec(slot)`, made in parallel, tables included with shared programs), `Graph::levelled` for nodes given in dependency order that the kernel sorts by level (one serial pass for the levels and slots, then the placed fill; it returns the slot of every node), or, for a graph of one task, `Graph::ordered` (run in order on the calling thread); a fanin that is not on an earlier level is `BuildError::NotBefore`;
- the evaluation (`eval.rs`): `Graph::evaluate` fills `Values` level by level, a level cut by cost into tasks (`cost_ranges_by`, made on the first call for a number of words and kept in the graph) run in parallel; a level that is one task runs on the calling thread. A truth table is compiled when it is added (`prog.rs`) into a short straight-line program over registers of lanes (Shannon expansion on the last input, constant cofactors folded, a mux as three operations);
- `prev` (`Builder::prev`, `Spec::Prev`) reads the lane before in the same row (the cycle before): lane 0 of a block reads the last cycle of the block before, which `Values::finish_block(valid)` stores for every row after each block; the first cycle of a run reads its own value, so `x ^ prev(x)` and `x & !prev(x)` are 0 there. A caller with `prev` nodes calls `finish_block` after every block;
- the counts (`count.rs`): `Counts::add` adds ones and toggles per row for a block of lanes that are cycles, with the last lane carried from block to block;
- the sequential layer: `seq.rs` (`Seq`: a graph whose first rows are the inputs and then the registers; `SeqBuilder` over `Builder`, `Seq::placed` over `Graph::placed`; `Seq::step` fills the input rows, copies the state into the register rows, evaluates and reads the next state, in parallel in chunks of rows), `stim.rs` (`Source`, `Counter` with the `keyed_word`/`keyed_row` formula that `sc_check::patterns::keyed` calls, `Stimulus` with reset inputs and a minority lane mask, `lane_bits` for the replay of one lane), `run.rs` (`Schedule`, `run` over batches of words with a sink that sees every step from `sample_from`, the batch ends and can stop, `words_for`). Every lane of a `Seq` is an independent run;
- the dispatch (`simd.rs`): `multiversion` compiles the two hot loops (a task of the evaluation, the counting of a chunk of rows) for AVX-512, AVX2 and SSE4.2 and picks the best at run time. The loops stay plain Rust.

- Design page: `design/frontend-and-synthesis/simulation-kernel.md` (word layout, bound, SIMD choice and numbers, `W`, isolation).
- Test: `nix develop -c cargo nextest run -p sc-sim`. The measure tests are ignored and run in release: `cargo nextest run --release -p sc-sim --run-ignored only --no-capture measure_w` (knobs in the file).

## Invariants

- A zero-word `Values` has empty rows and `evaluate` does nothing.
- Values are the same at any thread count and for any `W`: a task writes rows of its own level and reads rows of earlier levels, and lanes depend on each other only through `prev` (the lane before, carried across words and blocks). Counts are integers.
- Memory of one evaluation: `nodes x W x 8` bytes of values plus 24 bytes per row of counts; the graph is 24 bytes per node (20 for the node, 4 for the cost prefix) and the kept tasks one entry per task. Nothing else grows with the graph or the number of blocks.
- A run (`run`) gives the same words at any thread count and any batch size: word `w` is the `w`-th word of the run, and `words_for` only groups them. The caller sets the byte budget, never the host. `Source::input_row` must give the words of `Source::input`; `Counter` makes `mix(key)` once per row.
- Memory of a sequential model and run: the graph 24 bytes per node (20 for the node, 4 for the cost prefix), 16 bytes per input and 24 per register; the caller's map from its own nodes to slots (4 bytes per node for `sc-equiv-search`). A build with `SeqBuilder` (give it the node count) peaks at about 24 bytes per node above the graph (the sort of `Builder::build`); `Seq::placed` peaks at 8 bytes per node while the costs are scanned, plus what the caller holds to place the nodes (levels and the gates by slot, 8 bytes per node in `sc-equiv-search`). A run holds `nodes x W x 8` bytes of values and `registers x W x 8` of state, at most two batch sizes alive; `words_for(nodes, total, budget)` takes `W` from the budget.
- Serial parts of a run: the sort of `SeqBuilder` (once per model; a caller with many nodes places them with `Seq::placed`, whose fill is parallel and whose level pass is the caller's, one ordered pass), the loop over steps; the fill, the copy and the evaluation of a step are parallel.
- `Role::Reset`, `Stimulus::reset_steps` and `minority` and the re-export `GOLDEN` are used by the x-source simulation (`reset_steps`), by the two runs of the candidate simulations (`scorr/sim.rs`, `sc-equiv-search` `simulate.rs`) and by the tests: the run that draws the reset at random sets `minority` to `!0` (every lane random, the words of a free input), the run that holds it sets `reset_steps` and `minority` 0; the lane mask is for a caller that wants some lanes random.
- A level with an input or zero node at level 0 is never written by `evaluate`; a table with no inputs is a node above level 0 and is computed.
- Serial parts: the sort of `Builder::build` (one pass; callers with many nodes use `Graph::placed`, whose fill, check and cost scan are parallel in chunks of 4096 nodes), the loop over levels, a level of one task, an ordered graph. A graph of one chunk never touches the pool. Everything else is parallel.
- The target features of the dispatch are named in `simd.rs`; builds name no target CPU. A loop that is not in `simd.rs` runs for the baseline CPU.

## Recurring mistakes

- Do not call a loop body from outside the `multiversion` function and expect it to use the wide instructions: only code inlined into the clone does (`#[inline(always)]` on the bodies).
- The first cycle of a run has no cycle before it and is not a toggle. Carry the last lane across blocks, never reset it.
