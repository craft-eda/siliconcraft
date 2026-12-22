---
title: Simulation kernel
description: "The shared bit-parallel simulation kernel: the word layout, the evaluation of a levelled graph in parallel, the counts of ones and toggles, the run-time choice of vector instructions, the number of words per row, and which crates may use it."
---

## Decision

The crate `sc-sim` evaluates a levelled graph of logic nodes on rows of words. It depends on `sc-kernel` and on `multiversion`, and on nothing else: no database, no Bit IR. The proof engine `sc-prove` and the self-checks of `sc-check` run on it. Its lanes can also be cycles, for a replay of an RTL trace with library cells. There is no second simulator.

- **Layout.** One row of `W` words of 64 lanes for every node. The lanes of a row are patterns (`sc-check`) or cycles (a replay). Lanes never depend on each other, so a row of `W` words is the same as `W` rows of one word.
- **Nodes.** An input, a zero row, AND, XOR, a multiplexer, or a truth table of up to 6 inputs, each fanin with a complement flag. A truth table is the function of a library cell.
- **Evaluation.** The nodes are sorted by level when the graph is built (by the kernel, or by the caller who has the levels already). An evaluation runs the levels in order; a level is cut by the cost of its nodes into tasks that run in parallel, and the values are the same at any thread count.
- **Counts.** Ones and toggles per row for blocks of lanes that are cycles, with the last lane carried from one block to the next.
- **Vector instructions.** `multiversion` compiles the two hot loops once for AVX-512, AVX2 and SSE4.2 and picks the best at run time. The loops are plain Rust. Builds name no target CPU.
- **Words per row.** `W` is 16 for lanes as cycles (1024 cycles per block); the measurement is below.
- **Sequential runs.** A `Seq` is a graph with inputs and registers: the rows of the registers are filled from the state at each step and the next state is read back after the evaluation. A `Stimulus` makes the input words on the fly from a counter-based `Source`, and `run` steps batches of words from their initial state and shows a sink the values of each step.
- **Who may use it.** `sc-prove`, `sc-check`, and the search of the equivalence group for its own sequential model (see the end of the page).

## Layout and evaluation

A graph is made in one of three ways. A `Builder` takes the nodes in dependency order (every fanin was added before its node), gives each node a level (inputs and zero rows are level 0, any other node is one above its deepest fanin, a table with no input is level 1) and sorts them with a stable counting sort; it is the way for tables and for small graphs. `Graph::placed` is for a caller that has the levels already (`sc-check` gets them in the walk that orders the nodes): it takes the number of nodes per level and a function from a slot to its node (an input, a zero row, AND, XOR or a multiplexer, with the fanins as slots), and makes the nodes in parallel in chunks of 4096. Its check that every fanin is on an earlier level, and the scan for the prefix sums of the costs, are parallel chunks too. `Graph::ordered` is for a graph that is one task anyway: the nodes stay in the order given and run in that order on the calling thread, with no levels and no costs. Graphs of at most 32 768 nodes are made on the calling thread, so a small graph never wakes the pool.

A `prev` node is the value of its fanin in the cycle before: lane `l` of its row is lane `l - 1` of the fanin, and lane 0 of a block is the last cycle of the block before, which `Values::finish_block` stores for every row after each block (one byte per row, written in parallel). The first cycle of a run has no cycle before it and reads its own value, so a toggle `x ^ prev(x)` and a rise `x & !prev(x)` are 0 there, as the toggles of `Counts` are. A `prev` node reads a complete row of an earlier level, so levels, tasks and the result do not change; it is the one node whose lanes read another lane. An event that depends on two cycles (an output that rises while an input was at 0 the cycle before) is a few nodes over a row and its `prev`, counted by the ones of its row.

The row of a node is its slot, so the rows of one level are next to each other and the rows of a level only read rows of lower levels. An evaluation splits the value array at the start of the level: the rows below are shared and read only, the rows of the level are cut into the tasks, each task has its own rows. Nothing is locked, nothing is atomic, and a task writes the same bytes whichever thread runs it. A node is 20 bytes with its fanins inline (a table keeps its fanins in a side array).

The cost of a node is the work for one word: 2 for an AND or XOR, 4 for a multiplexer, and for a table 2, plus the inputs, plus the length of its program. A level is cut with `cost_ranges_by` of `sc-kernel` into tasks of about `TASK_COST / W` units, so a task is the same amount of work (tens of microseconds) for any `W`, and there are many more tasks than threads, so the pool balances them by stealing. A level that fits one task runs on the calling thread and wakes no pool. The tasks of the wide levels are made on the first evaluation for a number of words and kept in the graph, so a replay of many blocks does not cut again.

A truth table is compiled when the node is added. The table is expanded on its last input, `f = s ? hi : lo`; a cofactor that is all zeros or all ones is folded, a cofactor that is the complement of the other is one operation, and a general multiplexer is `((hi ^ lo) & s) ^ lo`, three operations. The result is a short straight-line program over registers of lanes. A task runs the program over 8, 4 or 1 words at once, with the registers on the stack, so a table of 3 inputs is about 7 vector operations per 8 words and the same program serves every `W`. The register file is 20 registers of 8 words, 1280 bytes of stack for a task.

What is serial: the sort of a `Builder` (one pass; a caller with many nodes uses `Graph::placed`), the loop over levels (two loads per narrow level), a level of one task, and an ordered graph. A graph of levels narrower than a task has no parallelism by construction; the evaluations of a replay have a second source of it, the blocks of cycles, which the replay can run on a graph each. The bound is stated in the code and in `AGENTS.md`: values `nodes x W x 8` bytes, counts 24 bytes per row, the graph 24 bytes per node (20 for the node, 4 for the cost prefix) and one entry per kept task, 1280 bytes of stack for each running task. Nothing else grows with the graph or with the number of blocks.

## Counts

For a row of cycles, lane `l` of word `j` is cycle `64 j + l` of the block. The ones are the popcounts of the words. The toggles are the popcounts of `x ^ (x << 1 | c)`, where `c` is the last lane of the word before (bit 63) and, for the first word, the last lane of the block before. The first cycle of a run has no cycle before it and is not a toggle. The lanes of a short last block above its length are masked. The counts are integers, so they are the same at any thread count and for any split of the cycles into blocks; the tests compare each against the count of the whole stream. Rows are counted in parallel in chunks of rows cut by cost.

## Vector instructions

The loops are bitwise AND, XOR, NOT and popcount over arrays of words, which the compiler vectorises once the target features are on. Our builds name no target CPU, so the baseline for x86-64 is SSE2, which has no population count instruction: `count_ones` is a sequence of shifts and masks. The missing piece is the choice of the instruction set at run time.

Candidates (versions of 2026-11-20; `cargo deny` on the workspace):

| Candidate | Licence | Dependencies it adds | Result |
|---|---|---|---|
| none (baseline) | | | The loops as written, for SSE2. |
| `multiversion` 0.9.2 (2026-10-22) | MIT or Apache-2.0 | proc macros only: `multiversion-macros` and `rustversion`; `syn`, `quote` and `proc-macro2` were in the tree | Chosen. |
| `pulp` 0.22.3 (2026-06-20) | MIT | `paste` (unmaintained, advisory RUSTSEC-2024-0436, so `cargo deny` fails), `raw-cpuid`, `bytemuck`, `num-complex`, `reborrow`, `libm` | Same speed as `multiversion`; its dependencies fail the advisory check. Not used. |
| `wide` 1.7.1 | Zlib, Apache-2.0 or MIT | | Fixed-width types with the features fixed at compile time: no run-time dispatch, which is the missing piece. Not measured. |
| `std::simd` | | | Nightly only. Out. |

The three that can dispatch were measured on the same kernel: the loop of a task and the counting of a chunk of rows, each compiled once for the baseline, once as a `multiversion` function with the targets AVX-512 (with `avx512vpopcntdq`), AVX2 with POPCNT and BMI, and SSE4.2 with POPCNT, and once inside the `vectorize` region of `pulp`'s best set. The kernel is the same code in the three; only the dispatch differs. The graph is generated: 400 000 library-cell-like tables (1 to 5 inputs, weighted 2 to 4), 101 levels of 4000, each node reading the level before or the one before that; 65 536 cycles in blocks of `64 W`; the values and counts are checked equal across candidates and thread counts (a checksum of all toggles). Host: Intel Core i7-14700 (AVX2, no AVX-512), 28 hardware threads, release build, N = 16 threads. The seconds are the total over the 65 536 cycles; the best of two rounds.

| Dispatch | W | Threads | Evaluation s | Counting s | Wall s |
|---|---:|---:|---:|---:|---:|
| none | 4 | 1 | 4.63 | 0.71 | 5.35 |
| `multiversion` | 4 | 1 | 4.20 | 0.44 | 4.65 |
| `pulp` | 4 | 1 | 4.36 | 0.42 | 4.79 |
| none | 16 | 1 | 2.86 | 0.80 | 3.67 |
| `multiversion` | 16 | 1 | 2.15 | 0.34 | 2.49 |
| `pulp` | 16 | 1 | 2.13 | 0.34 | 2.48 |
| none | 16 | 16 | 0.36 | 0.075 | 0.44 |
| `multiversion` | 16 | 16 | 0.31 | 0.065 | 0.38 |
| `pulp` | 16 | 16 | 0.31 | 0.066 | 0.38 |

Efficiency was 0.97 to 0.98 at 16 threads for all three, and at most one busy thread for 1 to 2 percent of the wall time. The load average was 3.0 to 3.7 at the start of every run; the two rounds differ by under 1 percent.

The vector popcount and the wider registers show where the work is a plain loop: the counting is 1.6 to 2.4 times faster with either dispatch, and the evaluation 9 to 25 percent. `multiversion` and `pulp` are the same within the noise of a shared host, so the choice is made by what each costs: `multiversion` is a macro on a function with the loop written as ordinary Rust, and has no dependency that fails the advisory check. The AVX-512 clone compiles but has not run: this host has no AVX-512, so only the AVX2 and SSE4.2 sets are measured. On aarch64 NEON is part of the baseline and no clone is needed; the same measure on an Apple M1 (4 performance and 4 efficiency cores, 8 threads, wall time only, no run-time dispatch) is in the table of `W`, so the arm64 row of the dispatch measure has no entry: there is nothing to choose between.

## Words per row

`W` words per row is `64 W` cycles per block. A larger `W` amortises the walk over the nodes, the fanin lookups and the per-level synchronisation over more lanes, and costs memory: `nodes x W x 8` bytes.

| W | Cycles per block | Threads | Wall s (65 536 cycles) | Efficiency | Peak RSS of the process |
|---|---:|---:|---:|---:|---:|
| 1 | 64 | 1 | 15.6 | 1.00 | 43 MiB |
| 1 | 64 | 16 | 4.91 | 0.42 | 48 MiB |
| 4 | 256 | 1 | 4.67 | 1.00 | 52 MiB |
| 4 | 256 | 16 | 0.77 | 0.98 | 54 MiB |
| 8 | 512 | 1 | 2.78 | 1.01 | 66 MiB |
| 8 | 512 | 16 | 0.50 | 0.98 | 66 MiB |
| 16 | 1024 | 1 | 2.50 | 1.00 | 90 MiB |
| 16 | 1024 | 16 | 0.39 | 0.98 | 90 MiB |

The graph is the one above (404 000 nodes, 101 levels), the Intel host with `multiversion`; at least one busy thread for 98 percent or more of the wall time at 16 threads except for `W` of 1. The times are from one process with all `W`, load average 2.6 to 3.4; the peak memory is from one process for each `W` (a run under higher load). The memory model gives `nodes x W x 8` bytes of values (52 MB at 16) plus 24 bytes per row of counts (10 MB) plus the graph and the generator, which is the 90 MiB. On an Apple M1 (arm64, 8 threads, quiet host, wall time only): 18.98 s at `W` of 1, 6.25 s at 4, 4.09 s at 8 and 3.69 s at 16 on one thread; 8.96 s, 2.00 s, 1.29 s and 1.24 s on 8 threads. The order of the `W` is the same on both CPUs.

`W` = 16 is the default for lanes as cycles. At 1 thread it is 10 percent faster than 8 and 1.9 times faster than 4; at 16 threads it is 22 percent faster than 8, and the gain comes from the tasks: with `W` of 1 a level of 4000 nodes is a few tasks and the sync per level dominates (efficiency 0.42), from `W` of 4 on a level has enough work for 16 threads (0.98). A knob of the replay lowers `W` when `nodes x W x 8` is above the memory it may use; below 4 the parallel efficiency falls. A pattern check of `sc-check` takes its own number of words (`check.sim_words`, 16 by default), and a replay of one counterexample batch takes 1.

## The simulation of `sc-check`

`sc-check` keeps its cut and the checks of the cut. The simulation of a module (`SimGraph`) builds a kernel graph once for a module and a cut, and `run` evaluates it under a set of patterns. It serves `simulate`, the cones of the clock gating and the replay of the differences of a check. `SimGraph` borrows the circuit, so a circuit cannot change while a graph of it is in use. The sweep simulates its own copy of the cones (`sc-prove`, `sim.rs`): one kernel graph for both sides, run for the first simulation and for every later batch of counterexamples (the refinement of the classes), with the same rule for a small or narrow graph.

The walk that orders the nodes (`topo_in`) also gives the level of every node and, for every gate, its two fanins as local numbers: when every fanin has a lower number than its gate (a module built in one go) it is one pass over the numbers; a module with a gate that reads a higher number is walked depth first. The build then needs no walk of the circuit: one pass over the order gives every node its row (a counting sort by level, 12 bytes per local number), and the kernel makes the nodes in parallel. A module of at most 512 nodes, or whose widest level has at most 512 nodes (a chain has levels of one), is one task at the usual 16 words however it is cut, so it is an ordered graph and runs on the calling thread.

Simulation of generated Bit IR modules of one million AND and XOR gates (`measure_simulate`, which uses the public `simulate` and so runs on any checkout), milliseconds per call, release build, mean of two rounds, `origin/main` and this tree back to back, one process each; the load average was 6.3 to 8.4 (another job built on the host). "First" is the first simulation of a check (the order, the graph and the values); "repeat" the mean of the calls after it. `broad` has 50 levels of 20 000 gates, `deep` one chain with fanins from the last 6 nodes, `small` is 5064 nodes (the size of a replay of counterexamples). The hash of every word of every node is equal on both trees in every row.

| Module | Words | Threads | First: main | First: here | Repeat: main | Repeat: here |
|---|---:|---:|---:|---:|---:|---:|
| broad | 16 | 1 | 89.2 | 80.7 | 90.9 | 75.4 |
| broad | 16 | 16 | 92.0 | 35.8 | 88.3 | 43.2 |
| broad | 1 | 1 | 42.8 | 48.4 | 36.4 | 34.1 |
| broad | 1 | 16 | 44.4 | 31.5 | 36.6 | 25.6 |
| deep | 16 | 1 | 70.9 | 75.0 | 71.0 | 69.0 |
| deep | 16 | 16 | 81.4 | 66.8 | 69.9 | 64.2 |
| deep | 1 | 1 | 40.4 | 50.6 | 35.9 | 36.8 |
| deep | 1 | 16 | 52.9 | 37.9 | 36.6 | 30.2 |
| small | 16 | 1 | 0.595 | 0.568 | 0.220 | 0.156 |
| small | 16 | 16 | 0.592 | 0.493 | 0.212 | 0.151 |
| small | 1 | 1 | 0.364 | 0.281 | 0.173 | 0.140 |
| small | 1 | 16 | 0.365 | 0.351 | 0.173 | 0.139 |

The first simulation of a large module at one word on one thread is slower than the serial simulation (13 percent on `broad`, 25 percent on `deep`); everywhere else it is the same or faster, up to 2.6 times at 16 threads and 16 words. That case is where the build, which is mostly serial work per node, is the largest part of the call.

Build and run apart (`measure_graph` in the library tests), one thread and 16 threads, milliseconds per call, load average 10 (over the limit, so only the order of size is stated): the build of a million-node graph is 10 to 19 ms on one thread and 6 to 8 ms at 16 threads for the graphs by level; a run is 4 to 5 ms at one word and 31 to 53 ms at 16 words on one thread, 42 to 71 ms at 16 words and 16 threads on a loaded host. For `small` the build is 0.03 ms and a run 0.02 to 0.05 ms.

CPU time is the same as before at one thread; at 16 threads a call uses more CPU than the serial simulation (broad at 16 words: 0.59 s for three calls against 0.27 s), which is the price of the parallel levels. The parallel efficiency and the share of wall time with one thread busy are measured on the kernel's own graph (`measure_w`, table of `W`); they were not measured for `sc-check` on a shared host.

Peak resident memory of the process, MiB, from a module of 36 MiB: 297 (main) and 346 (here) at 16 words on `broad`, 297 and 359 on `deep`; 69 and 118 to 126 at one word on `broad`, 69 and 126 to 133 on `deep`. The graph and the tables of the build cost about 50 to 60 bytes per node while they live, next to `nodes x W x 8` bytes of values; at 16 words that is a sixth more, at one word it is twice as much as the values.

The simulation is not where a check spends its time: `check_comb` on a pair of 4000-gate circuits with 16 words and the sweep on (`measure_check`, a rewritten copy against the original, so the sweep proves 828 pairs) takes 2.2 s, at one and at 16 threads (the solver is serial), with the same merged, hashed and asked counts on both trees. The simulations of that check take well under 1 ms.

## Sequential runs

A `Seq` is a graph whose first rows are the inputs and then the registers (the rows of a register are input rows of the graph). A step fills the input rows by a function of the input and the row, copies the state into the register rows, evaluates the graph and reads the next state from the row of each register's next-state edge, with its complement flag. Every lane is an independent run, so a row of `W` words is `W` runs side by side, and the registers keep `W` words each. The fill and the copy of a step run in parallel in chunks of rows, so the values are the same at any thread count.

The words of the inputs come from a `Source` that is asked for a key, a step and a word index: `Counter` is the `SplitMix64` generator keyed by seed, key and step [@steele14], so a word does not depend on the order in which it is asked and nothing grows with inputs times steps. The formula is the one of `sc_check::patterns::keyed`, which calls it. A `Stimulus` adds the roles of the inputs: a reset input is active in all lanes for the reset steps and then inactive, except in the lanes of a minority mask where it stays random; a register starts at its reset value or, when it has none, at a source word. `lane_bits` gives the bits of one lane, for the replay of a lane as a trace.

`run` cuts the words of a run into batches. A batch starts at the initial state, steps `steps` times and shows the sink the values of each step from `sample_from` on, and the end of the batch. A word is the same word of the run whatever batch it falls in, so the batch size only changes the grouping, never which lanes and steps run; `words_for` takes it from a byte budget that the caller fixes (not from the host). A sink can stop the run.

Memory. The graph is 24 bytes per node (20 for the node and 4 for the cost prefix), a `Seq` adds 16 bytes per input and 24 per register, and a caller that maps its own nodes to slots adds that map (4 bytes per node in `sc-equiv-search`, so its model is 28 bytes per node). A model made with `SeqBuilder` peaks at about 24 bytes per node above the graph while `Builder::build` sorts; one made with `Seq::placed` peaks at 8 bytes per node for the scan of the costs plus what the caller holds to place the nodes (8 bytes per node in `sc-equiv-search`: the levels and the gates by slot). A run holds `nodes x W x 8` bytes of values and `registers x W x 8` of state, with at most two batch sizes alive. `sc-equiv-search` caps a batch at 8 words (`BATCH_WORDS`; measured on the cva6 miter at 1 thread with 64 rounds: the simulation of the cover AIG took 14.6 s at 8 words, 17.7 s at 16 and 20.5 s at 54, and the candidates of the search AIG 71 s, 77 s and 79 s, because a larger batch has a working set no cache holds) and the values of a batch at 256 MiB (`VALUES_BUDGET`): a batch of 8 words is 64 bytes per node, so the budget holds a model of 4 million nodes (the target designs have millions of gates), and a larger one runs in smaller batches with the same words. The size is a bound chosen from that arithmetic, not a measured optimum: on the cva6 miter at 16 threads the whole run (candidates, covering clauses, lanes) peaked at 5.2 GiB resident against 4.9 GiB for the code before, so the values of the batch are a small part of it. Serial: the loop over steps and levels, the sort of a `SeqBuilder` and the level pass of a caller of `Seq::placed` (one ordered pass over the nodes, once per model). Everything else is parallel.

## Which crates may use it

The equivalence group (`[isolated.equiv]` in `xtask/layers.toml`) owns the meaning of its verdict and shares only plumbing. The search names the kernel for its sequential simulation of the miter AIG, limited to the paths of `[isolated.equiv.paths.sc-sim]`: the registers, the stimulus, the runs and the values. The semantics of the model (reset values, free values, the x rails) are made by the search when it builds its `Seq`, and the kernel decides nothing: the simulation only suggests lemmas, and the certificate checks every answer. The simulation of `sc-check` and its equivalence stay out of reach (`sc_check::patterns` alone). The check of the rules is not weaker: a group crate that names a path of `sc_sim` that is not listed still fails.

Four simulations stay apart on purpose. The monotone fixpoint of the hold step (`seq_constprop/fixpoint.rs`) is a lattice computation, not a run of traces. `sc_equiv_aig::eval` evaluates a trace on the AIG and is the independent oracle that replays witnesses; the lane traces of the kernel are checked against it in the tests. The simulation of the certificate checker (`sc-equiv-cert`, a closed crate) names no workspace crate. The random-word sweep of the step case (`induct/step.rs`) evaluates its own reduced graph with leaves that change per batch. The x-source profile of `sc-equiv-model` makes the dual-encoded model and its watch list and does not simulate: the run is `sc_equiv_search::xsim` on the kernel, and the model crate does not name the kernel.

## Evidence and what would change it

- The tests (`crates/sc-sim/tests/it`): each primitive and each complement against direct evaluation; every table of 1 to 3 inputs; the indexing of a table of 0 to 6 inputs by minterm; a chain of levels; nodes added in a scrambled order of depth; toggles across the boundary of two blocks and of two words, for every split of a stream into blocks; `prev` against a scalar loop for every split into blocks, built and placed, with the carry at a block boundary, the first cycle and 1 and 8 threads; identical values and counts at 1 and 8 threads on levels wide enough to be split, for `W` of 1, 2, 3, 4, 5, 8, 12, 13 and 16, and the counts of every row against a direct count; random levelled graphs from a fixed seed against a scalar reference, built by a `Builder`, placed and ordered; the dispatched loops against the plain ones. Mutations that must fail and do: no carry from block to block, no carry from word to word, the levels in reverse order, the inputs of a table in reverse order, an offset error in the counting of a chunk of rows, a wrong start of a chunk of 4 words, no carry of the last cycle of a block into `prev` (`finish_block` that stores nothing), a cut of a level kept for the wrong number of words, a fanin on the level of its node accepted, the cost scan of a chunk without its start, a dispatched loop that drops a node or a lane.
- The measures are ignored tests (`measure_w` in `sc-sim`; `measure_simulate` in `sc-check`, which uses the public API only and runs on any checkout, so two trees are compared back to back, one case and one thread count per process for the peak memory; `measure_graph` for the build and the run apart; `measure_check` for a whole `check_comb`). The first prints wall time, CPU time, the efficiency (CPU over wall times threads), the share of the wall time with at most one busy thread, peak memory and the load average.
- The default `W`, the target list and the choice of `multiversion` change with a measurement on a CPU that has AVX-512 or on arm64, or when `pulp` drops `paste`.
