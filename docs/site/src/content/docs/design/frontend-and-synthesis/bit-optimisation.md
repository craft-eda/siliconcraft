---
title: Bit optimisation
description: The parallel SAT sweeper of the Bit IR network, how its candidate pairs are cut into shards, what stays serial, and the memory bound.
---

## Decision

The parallel SAT sweeper (`sc_logic::par_fraig`) merges the nodes of a network that compute the same function, on the whole flat body. It is the port of ABC `&fraig -x` cut into rounds of shards, so that the proofs run on all threads. The result does not depend on the number of threads.

- **Source.** The flow, the defaults and the guided simulation are ABC `Cec4_ManPerformSweeping` and the functions it calls in `src/proof/cec/cecSatG2.c` (`berkeley-abc/abc`, commit `bd23a971519f70b1a8dbb8d0a2c0574eeb69af69`); the command `&fraig -x` is `Abc_CommandAbc9Fraig` in `src/base/abci/abc.c` of the same commit. The sweep is the one of [@mishchenko05; @mishchenko06c]. The serial port is `sc_logic::fraig`; the mockturtle `functional_reduction` (`include/mockturtle/algorithms/functional_reduction.hpp`, `lsils/mockturtle` at commit `a3f817de4005ee6ae12b4dd1ffcf4a4f910691d7`) is `sc_logic::functional_reduction`. The shards are ours: neither tool shards the proofs.
- **One solver per shard, one encoder.** A shard has its own `sc-sat` solver and makes the clauses of the cones it asks for with `sc_sat::gates`; there is no encoder or solver of our own in the sweeper. A pair that a shard proves is added to its solver as two clauses, so the later pairs of the shard use it.
- **Only a solver merges.** A call that the conflict budget leaves open is counted in `open` and the pair is kept apart. The budget is a number of conflicts, never a time, and it is not raised to avoid an open pair.

## The rounds

1. The simulation stage of `fraig` makes the classes: random simulation, then guided patterns. The representative of a class is its lowest node.
2. A round takes every node that has a representative and no verdict as a pair (representative, node), in the key order (representative, node).
3. The pairs are cut into shards. The cost of a pair is the saturated size of the two cones, estimated in one pass over the nodes (`1 + cost(fanin0) + cost(fanin1)`, cut at 4096). A shard ends when the next pair would take it over `shard_cost`. The cut depends on the costs, the keys and `shard_cost` only, never on the thread count, so every thread count has the same shards, the same solver runs and the same merges. A class larger than one shard is cut by cost like the rest.
4. The shards run in parallel, the costliest first (`sc_kernel::try_map_costed`).
5. The results are applied at the round end, serially, in shard order and then pair order: a proof is a merge, a counter-example is a pattern bit, an open pair is a count. The classes that had a counter-example are simulated again over the cones of their members only (`sc_sim::Graph::evaluate_slots`) and split; their proved members leave the class. The next round takes the pairs of the new classes.
6. When no pair is left, the reduced network is built in node order in a hashed network: a merged node takes the value of its representative, with the phase of the two.

A pair that a shard proves can be proved again by another shard of the same round, when the other shard has merged part of its cone (`reproved` counts the pairs whose representative was itself merged). The merges of other shards reach a shard in the next round only.

## Departure: `cex_cap` and its memory bound

A shard stops after `cex_cap` counter-examples (64 by default) and leaves its other pairs to the next round (`deferred`). Counter-examples are applied at the round end, so a round holds them all; without the cap, a round of a design with many false candidates holds one per disproved pair. With it, a round holds at most `cex_cap` per shard, each as the cone inputs (4 bytes each) and their values (1 bit each). Every round makes progress: a shard either ends all its pairs or ends a counter-example, and a counter-example splits its pair, so the sweep ends.

The memory of the sweep is the network and its simulation rows (words times 8 bytes per node), the class and verdict arrays (about 20 bytes per node), the shards in flight (one solver each, with the cones of at most `shard_cost` estimated nodes of pairs, dropped when over the variable limit as in `fraig`) and the counter-examples of the round. The first three are threads times the largest unit or the size of the design; the last grows with the shard count, not the thread count, and is measured below.

## What is serial

- The cost estimate: one pass over the nodes, a few operations each.
- The levels and slots of the simulation graph (`sc_sim::Graph::levelled`): one pass, once.
- The guided patterns of the simulation stage: one random generator, taken in order; each pattern walks the cone of one node.
- The application of a round and the build of the reduced network: proportional to the pairs of the round and to the nodes, a hashed build is ordered.

Parallel: the evaluation of the simulation rows level by level, the scan for the members that differ from their representative, the split of the classes by their values (a stable parallel sort), the candidate scan of a round, the sort of the pairs and the shards.

## Evidence

Inputs: a generated XAG of 862,433 gates (blocks of 2,000 gates with planted redundancy: re-associated copies of gates and wide ANDs next to the same AND without one operand), default parameters, release build, `measure_par_sweep` in `crates/sc-logic/tests/it/par_sweep.rs`. 
The host had 16 cores and a load average of 79 (16 threads) and 106 (1 thread) from other jobs, so the wall times are those of a contended host; CPU time, peak RSS and the shares are the stable columns. Peak RSS is the high-water mark of the whole test process, so it includes the runs before.

| threads | wall (s) | CPU (s) | peak RSS (MB) | parallel efficiency | samples with one thread busy |
|---|---|---|---|---|---|
| 1 | 52.4 | 18.9 | 511 | 0.36 | 1.00 |
| 16 | 19.6 | 19.2 | 430 | 0.06 | 0.11 |

The CPU time is the same at 1 and 16 threads (the sweep does the same work), and the share of samples with one thread busy is 0.11 to 0.15 over three runs at 16 threads. The efficiency is low because the host was oversubscribed, not because threads idle. The phases at 16 threads, in seconds of wall time: graph and levels 0.17, first classes 0.37, random rounds 3.8, guided rounds 9.9 (the guided patterns 3.0, serial; the simulation and class split 6.7), shards 4.2, application of the rounds 0.3, build of the reduced network 0.4.

Tests: the result and the counts are identical at 1, 8 and 16 threads on generated networks of 11,000 to 26,000 nodes; the network is isomorphic to the one of `fraig` on the 9 recorded rows of ABC, also with a shard cost of 4 and a cap of 1; an open pair is never merged; a pair that differs is never merged; a mutation that cuts the shards by the thread count, one that merges an open pair and one that merges a disproved pair each fail a test.

## What would change it

- A measured share of the wall time in the guided simulation that stays above a few percent at the sizes of the target designs: the generator would then be split per class, each with its own seed.
- Counter-examples that dominate the memory of a round at the target size: the cap would become a total by cost.
- A sign-off that finds a merge the solver path accepted: the encoder is shared with `synth.check`, so an independent check of the merges (proofs checked by an external tool) would be added before the first release candidate.

## Node passes on the stored body

Decision. `rewrite` (`sc_logic::rwr::rewrite_in`) runs on the session of a Bit IR module (`BitNet`) as it runs on an `IncAig`: one copy of the pass, generic over `Storage`, and a command list runs in one open and one commit. The result on the parity inputs is node for node the output of ABC `rewrite`, `rewrite -z` and the script of the recorded rows [@mishchenko06], and the same as the `IncAig` port. The source is ABC `src/opt/rwr` and `src/bool/dec/decAbc.c` (`berkeley-abc/abc`, commit `bd23a971519f70b1a8dbb8d0a2c0574eeb69af69`); the rules below are our own, because ABC has no XOR rows, regions or roles, and each is a no-op on an `IncAig`.

- **XOR rows are leaves.** An XOR row is an input of the AND algorithms (`BitNet::cut_gate` gives only AND rows). The cuts of its readers have it as a leaf, `reconv_cut` and the windows read gates through the AND view, and `CutStore::compute_recursive_in` gives an XOR row that has no cuts the cut of itself when a computation reaches it, so a row made or changed by an edit needs no seed of its own. XOR rows count as gates in the level rules, so `rewrite -l` does not raise the depth of a module with XOR rows (an XOR row is one level).
- **Regions are walls.** A fanin of another region tag gives only its trivial cut and `leaf_cost` is 999 outside the tag of the root, so a cut stays inside one region. Gates are looked up and made in the tag of the root, with its origin. A root that holds a role is not replaced by a node of another tag. The alternative, cones across regions, gives more freedom and blurs the regions; it is not taken.
- **Roles are pinned.** A node that a role of an arithmetic region names is never freed: the count of a cone does not free it (`mffc_label`), no delete path deletes it, `renumber` keeps an unread pinned node with its cone, and a replacement moves the role to the new node. A node that nothing reads and a role holds is not a root of the loop (`dec::skips_root`): a replacement would only delete its cone. A graph whose gate is the root is refused in `count_new`; this is the rule of ABC (`Dec_GraphToNetworkCount` in `decAbc.c`: `if (Abc_ObjRegular(pAnd) == pRoot) return -1`), not one of ours, and a replacement cannot make the root read itself.
- **Serial and parallel.** The walk over the ids is the loop of ABC and is inherently ordered: a replacement changes the cuts, the levels and the table that the next node reads. It is serial. Its arrays are sized by the local ids of the module, and the rows and cut bytes of a rewrite of one module are the same when another module is added before it (`Probes` in `tests/it/rewrite_session.rs`). Its time is not in proportion to the module: on the random AIG of 399,431 ANDs the first `rewrite` did not finish in 25 minutes (see the measurements). Open and commit are parallel (`BitNet::open`, `commit_with`), and the result is the same at 1, 8 and 16 threads (`BitIr::module_digests`).
- **Measurements.** Inputs: the EPFL `multiplier` (27,062 ANDs) and the seeded random AIG of `network_time` with 99,886 ANDs (`gen:100000`); release build, `recipe_time` in `crates/sc-logic/tests/it/recipe_time.rs`, one process per run, CPU time of the calling thread, a host with a load average of 12 to 117 from other jobs (the wall times are those of a contended host). The 11 commands on an `IncAig`, the code before and after the change, back to back: 1.117 s and 1.103 s of CPU on the multiplier (median of 5 runs, sum of the commands), 20.85 s and 22.65 s on the random AIG (3 runs; `refactor`, which this change does not touch, is 20.1 s and 21.9 s of it, so the difference is the load of the host). On the session, `rewrite` and `rewrite -z` take 0.148 s and 0.156 s on the multiplier (`IncAig`: 0.145 s and 0.146 s, after a `balance`) and 0.88 s and 1.37 s on the random AIG; open and commit take 3 ms and 1 ms on the multiplier and 10 ms and 5 ms on the random AIG, against 61 ms and 312 ms for the six conversions of the old path (`conv` rows of `network_time`). On the random AIG of 399,431 ANDs (`gen:400000`) the first `rewrite` did not finish in 25 minutes on the `IncAig` before the change, after it, or on the session (the cascade of `replace`); open and commit of an unedited session take 27 ms and 3 ms at 1 thread, 18 ms and 1.5 ms at 8 and 23 ms and 2 ms at 16, below the 10 ms tick of the CPU clock, so no parallel efficiency is given for it. On `gen:100000`, release build, host load 4 to 6, mean of 200 runs of an unedited session, the CPU of all threads read from `schedstat` of each thread (`measure_session_efficiency` in `tests/it/rewrite_session.rs`, samples every 0.5 ms): open takes 4.1 ms at 8 and 4.2 ms at 16 threads, with a parallel efficiency (CPU over wall time times threads) of 0.29 and 0.19 and one thread busy in 5 % and 6 % of the busy samples; commit takes 0.70 ms and 0.72 ms, efficiency 0.05 and 0.02, one thread busy in 18 % and 15 % of the busy samples. Both are small next to the walk and do not scale past 8 threads at this size. The flat ibex body was not measured: no figure on this page is for it. Memory: 89 bytes for each id on an `IncAig` and 89 (multiplier) or 96 (random AIG) on the session, and 596 or 468 bytes for each id in the cut sets, which are kept until a node is forgotten, as in ABC.
- **Evidence kept by tests.** Function: simulation and an `sc-sat` miter on random modules with XOR rows, two regions and roles, rewritten twice with and without zero-gain replacements and committed; no loop after the commit; no role dropped. Each rule has a fault in `Faults` that makes its test fail with the message of the rule.

## Structural hashing

The merge of equal gates, the folds and the recovery of XOR shapes are a pass of their own (`strash`) on the stored body of a module. The pass runs where a pipeline lists it and is not in the default pipeline; the sweeper does not call it, so it sees a hashed network only when `strash` ran before it. The pass is described on [Structural hashing](/design/frontend-and-synthesis/structural-hashing/): two parallel passes over the session of the Bit IR, the same result at any thread count, the roles of the datapath regions kept. The sweeper does not repeat the merges and folds of `strash`: it merges only what a solver proved.

