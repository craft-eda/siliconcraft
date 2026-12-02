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

## Structural hashing

The merge of equal gates, the folds and the recovery of XOR shapes are a pass of their own (`strash`) on the stored body of a module. The pass runs where a pipeline lists it and is not in the default pipeline; the sweeper does not call it, so it sees a hashed network only when `strash` ran before it. The pass is described on [Structural hashing](/design/frontend-and-synthesis/structural-hashing/): two parallel passes over the session of the Bit IR, the same result at any thread count, the roles of the datapath regions kept. The sweeper does not repeat the merges and folds of `strash`: it merges only what a solver proved.

