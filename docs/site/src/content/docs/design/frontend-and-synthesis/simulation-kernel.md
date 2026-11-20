---
title: Simulation kernel
description: The shared bit-parallel simulation kernel: the word layout, the evaluation of a levelled graph in parallel, the counts of ones and toggles, the run-time choice of vector instructions, the number of words per row, and which crates may use it.
---

## Decision

The crate `sc-sim` evaluates a levelled graph of logic nodes on rows of words. It depends on `sc-kernel` and on `multiversion`, and on nothing else: no database, no Bit IR. The self-checks of `sc-check` run on it, and the replay of an RTL trace (lanes are cycles) will run on it with library cells. There is no second simulator.

- **Layout.** One row of `W` words of 64 lanes for every node. The lanes of a row are patterns (`sc-check`) or cycles (a replay). Lanes never depend on each other, so a row of `W` words is the same as `W` rows of one word.
- **Nodes.** An input, a zero row, AND, XOR, a multiplexer, or a truth table of up to 6 inputs, each fanin with a complement flag. A truth table is the function of a library cell.
- **Evaluation.** The nodes are sorted by level when the graph is built. An evaluation runs the levels in order; a level is cut by the cost of its nodes into tasks that run in parallel, and the values are the same at any thread count.
- **Counts.** Ones and toggles per row for blocks of lanes that are cycles, with the last lane carried from one block to the next.
- **Vector instructions.** `multiversion` compiles the two hot loops once for AVX-512, AVX2 and SSE4.2 and picks the best at run time. The loops are plain Rust. Builds name no target CPU.
- **Words per row.** `W` is 16 for lanes as cycles (1024 cycles per block); the measurement is below.
- **Who may use it.** `sc-check` does. The equivalence group does not name it (see the end of the page).

## Layout and evaluation

A `Builder` takes the nodes in dependency order: every fanin was added before its node. `build` gives each node a level (inputs and zero rows are level 0, any other node is one above its deepest fanin, a table with no input is level 1), sorts the nodes by level with a stable counting sort, and keeps for every level the prefix sums of the costs of its nodes. The row of a node is its slot, so the rows of one level are next to each other and the rows of a level only read rows of lower levels. An evaluation splits the value array at the start of the level: the rows below are shared and read only, the rows of the level are cut into the tasks, each task has its own rows. Nothing is locked, nothing is atomic, and a task writes the same bytes whichever thread runs it.

The cost of a node is the work for one word: 2 for an AND or XOR, 4 for a multiplexer, and for a table 2, plus the inputs, plus the length of its program. A level is cut with `cost_ranges_by` of `sc-kernel` into tasks of about `TASK_COST / W` units, so a task is the same amount of work (tens of microseconds) for any `W`, and there are many more tasks than threads, so the pool balances them by stealing. A level that fits one task runs on the calling thread and wakes no pool.

A truth table is compiled when the node is added. The table is expanded on its last input, `f = s ? hi : lo`; a cofactor that is all zeros or all ones is folded, a cofactor that is the complement of the other is one operation, and a general multiplexer is `((hi ^ lo) & s) ^ lo`, three operations. The result is a short straight-line program over registers of lanes. A task runs the program over 8, 4 or 1 words at once, with the registers on the stack, so a table of 3 inputs is about 7 vector operations per 8 words and the same program serves every `W`. The register file is 20 registers of 8 words, 1280 bytes of stack for a task.

What is serial: the build of the graph (one pass over the nodes, plus the sort; it is made once per graph and is edit-sized next to the many evaluations of a replay, and next to the simulations of one check), the loop over levels, and a level of one task. A graph of levels narrower than a task has no parallelism by construction; the evaluations of a replay have a second source of it, the blocks of cycles, which the replay can run on a graph each. The bound is stated in the code and in `AGENTS.md`: values `nodes x W x 8` bytes, counts 24 bytes per row, the graph about 40 bytes per node, 1280 bytes of stack for each running task. Nothing else grows with the graph or with the number of blocks.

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

## The move of `sc-check`

`sc-check` keeps its patterns, its cut and the checks of the cut. The simulation of a module (`SimGraph`) builds a kernel graph once for a module and a cut, and `run` evaluates it under a set of patterns; a check builds one graph per side and runs it for the first simulation and for every later batch of counterexamples (the refinement of the classes and the replay of the differences). The values are the same as before the move: the measure hashes the value of every node and every word, and the hash is equal on both trees for every module and every `W`.

Simulation of generated Bit IR modules of one million AND and XOR gates (`measure_simulate`), one thread, milliseconds per call, release build, the best of two rounds. "Before" is `origin/main` (the serial simulation), "build and run" is the first simulation of a check, "run" a later one on the graph that is already built, "build" the graph alone. `broad` has 50 levels of 20 000 gates, `deep` one chain with fanins from the last 6 nodes, `small` is 5064 nodes (the case of a replay of counterexamples).

| Module | Words | Before | Build and run | Run | Build |
|---|---:|---:|---:|---:|---:|
| broad | 16 | 68.1 | 74.0 | 49.8 | 30.8 |
| broad | 1 | 12.9 | 31.2 | 4.7 | 29.4 |
| deep | 16 | 48.5 | 69.1 | 36.7 | 35.4 |
| deep | 1 | 12.8 | 43.6 | 7.9 | 35 to 62 |
| small | 16 | 0.108 | 0.224 | 0.060 | 0.13 |
| small | 1 | 0.059 | 0.179 | 0.032 | 0.13 |

At 16 threads `broad` at 16 words takes 15.3 ms to run (3.2 times faster than at one thread; CPU 0.47 s for three calls, efficiency 0.64 on a loaded host) and 42.7 ms for build and run, against 72.6 ms before, which is serial. A chain has levels of one node, so it does not speed up and does not slow down. This run shared the host with other jobs (load average 33 to 37), the earlier runs of the same file at load 3 to 4 gave 46 to 48 ms before and 63 ms for build and run on a module of 500 levels of 2000 gates. The values are identical on both trees in every row: the hash of every word of every node is equal.

The graph is a cost: its build is one serial pass of 26 to 32 ns per node at low load, about as much as the old simulation of one word, so the first simulation of a check is 9 to 50 percent slower at one thread and the later ones are 2 to 3 times faster than before (a replay of counterexamples runs one word at a time). It pays back after one or two later simulations, or with threads. The simulation is not where a check spends its time: `check_comb` on a pair of 4000-gate circuits with 16 words and the sweep on (`measure_check`, a rewritten copy against the original, so the sweep proves 828 pairs) takes 2.17 s to 2.25 s on the new tree and 2.17 s to 2.44 s before, at one and at 16 threads (the solver is serial), with the same merged, hashed and asked counts. The simulations of that check take well under 1 ms.

The graph is a cost: its build is one serial pass of 26 to 32 ns per node at low load, about as much as the old simulation of one word, so the first simulation of a check is 9 to 50 percent slower at one thread and the later ones are 2 to 3 times faster than before (a replay of counterexamples runs one word at a time). It pays back after one or two later simulations, or with threads. The simulation is not where a check spends its time: `check_comb` on a pair of 4000-gate circuits with 16 words and the sweep on (`measure_check`, a rewritten copy against the original, so the sweep proves 828 pairs) takes 2.17 s to 2.25 s on the new tree and 2.17 s to 2.44 s before, at one and at 16 threads (the solver is serial), with the same merged, hashed and asked counts. The simulations of that check take well under 1 ms.

## Which crates may use it

The equivalence group (`[isolated.equiv]` in `xtask/layers.toml`) owns the meaning of its verdict and shares only plumbing. The kernel is not plumbing for it: the search keeps its own sequential AIG simulation, whose registers, resets and free values have the semantics of the model, and it never uses the simulation of `sc-check`. The kernel therefore is on no `allow` list, and the group may not name it. The group reaches it only through `sc-check`, of which it uses `patterns` alone; the edge `sc-check` to `sc-sim` is on the `shared` lists (with `multiversion` on the external list), so the check of the rules passes and the rules are not weaker: a group crate that names `sc_sim` still fails.

## Evidence and what would change it

- The tests (`crates/sc-sim/tests/it`): each primitive and each complement against direct evaluation; every table of 1 to 3 inputs; the indexing of a table of 0 to 6 inputs by minterm; a chain of levels; nodes added in a scrambled order of depth; toggles across the boundary of two blocks and of two words, for every split of a stream into blocks; identical values and counts at 1 and 8 threads on levels wide enough to be split, and for `W` of 1, 4, 8 and 16; random levelled graphs from a fixed seed against a scalar reference. Mutations that must fail and do: no carry from block to block, no carry from word to word, the levels in reverse order, the inputs of a table in reverse order.
- The measures are ignored tests (`measure_w` in `sc-sim`; `measure_simulate` in `sc-check`, which runs on a tree without the kernel too, so two trees are compared back to back; `measure_check` for a whole `check_comb`). The first prints wall time, CPU time, the efficiency (CPU over wall times threads), the share of the wall time with at most one busy thread, peak memory and the load average.
- The default `W`, the target list and the choice of `multiversion` change with a measurement on a CPU that has AVX-512 or on arm64, or when `pulp` drops `paste`.
