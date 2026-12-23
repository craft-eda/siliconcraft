---
title: Clock gating
description: How clock_gating puts clock gates in front of registers that share an enable, how the result is checked, and which registers it leaves alone.
---

## Decision

`clock_gating` stage runs on the Bit IR after `logic_opt` stage and before `map` stage. It puts one clock gate in front of every group of rising-edge flops that share a clock and an enable. The method is the one of the published clock gating of Yosys: the enable the RTL already has becomes the enable of a gate, and a group is every set of flops with the same clock and enable of at least `synth.clock_gating.min_width` bits [@yosys-clockgate]. Gates are shared in two ways. Groups whose enables are equal functions, written as different literals, share one gate (S1, by equal function). A group below the width whose enable implies the enable of a gated group of the same clock joins that gate and keeps its own enable (S2, by implication; `synth.clock_gating.implication`). Every equality and implication is proved by SAT, and the pass applies only a relation it proved. The step is on by default (`synth.clock_gating.enable`) with `min_width` 4 and the implication sharing (S2) off. These three defaults are measured (see Evidence). The other two knobs, `implication_conflicts` (1000) and `max_candidates` (8), are proposed values that no measurement has tested. The equality proof of S1 uses `implication_conflicts` too, so its value stays as it is.

The step runs after the logic optimisation so that enables of equal function are already one literal in most cases. It runs on the Bit IR, where every register bit is a node with its clock and enable, and not on the Word IR, whose registers are vectors and whose state ops are paired by name with the golden copy.

## Method

- **`legalize_dff` keeps the enable.** With the knob on, the pass `legalize_dff` (stage `dce`) keeps every register enable on the Bit IR flop (a clock gate counts as a carrier of the enable), so the pass reads it as a literal and not as a multiplexer. A register that no gate takes keeps its enable, and `map` stage builds it like any register with an enable: a pin when a flop has one, else a multiplexer in front of `d`. In `sky130_fd_sc_hd` no flop has an asynchronous reset and an enable, so such a register gets the multiplexer. That logic is built after `logic_opt` stage, so the optimisation never sees it. This is the cost of the knob on the registers that no gate takes, and it applies whenever the knob is on, also without the step in the flow. `legalize_dff` raises `SYN0130` for each module with the register bits whose enable no library flop carries, with the count and the first names.
- **Holds of a slice become enables.** With `synth.clock_gating.data_holds` (on by default), `legalize_dff` also takes the holds that stay in the data of a flop that has an enable (a slice of a register that holds while another slice loads, which one Word IR enable cannot carry) into the enable of the flop, for groups of at least `min_width` flops that get one new enable literal, so each such group is a key of this step and gets its own gate (the rule and its bounds: [Bit lowering](/design/frontend-and-synthesis/bit-lowering/), Holds of a slice).
- **One enable for each row of a memory.** The enable of a flop is the condition under which it loads. A memory written by rows has that condition for each row, but each row holds through the `concat` of all rows, so `elaborate` makes each row hold the enable of its register before it takes the controls (see "Row holds as enables" of the bit lowering page); each row is then one group of this step, with its own gate. The flops keep their names. A memory with a bit mask has one enable for each bit and is not changed, so its flops are in no group.
- **RTL gates first.** The step takes the latches in clock-gate form (`c & latch(!c, en | te)`) as `ClockGate` nodes, with the function of the map (`take_clock_gates_with`). The registers behind an RTL gate then trace to a module input through it. The step raises none of the notes `SYN0419` to `SYN0422`: a latch it refuses stays a latch and is counted and named in the class `SYN1209`, and `map` stage takes again, refuses the same latches and raises each note once. Flows without the step work as before.
- **Keys.** The clock of every flop is followed to a module input through clock gates, library gate cells and buffers. A flop bit is keyed by its module, the clock literal and edge, the chain of gates in front of it, the enable literal (a literal and its complement are two keys) and the synchronous reset when it wins over the enable. A reset that wins over the enable makes the gate enable `en | srst`: one OR node per such group, and the flop keeps its reset. Asynchronous set and reset do not need the clock and are not in the key.
- **Gates.** A key with at least `min_width` flop bits gets one `ClockGate` node, clocked by the clock behind it, with the key enable as its enable and the test enable tied to 0. The flops move behind it and drop their enable. A gate never spans two modules. The step chooses no cell: `map` stage binds each gate to the smallest usable latch-based gate cell (`plan_gate`), as it binds the gates of the RTL. A library without such a cell gets one note and no change.
- **Equal enable functions (S1).** The enable literals of the groups of one family (module, clock, synchronous control) are simulated on 4 words of 64 patterns by the shared cone simulation of the check crate (the union cone of the enables on the simulation kernel, so that an edited Bit IR is read right and the tables follow the cone). A leaf pattern is a function of the seed and the node, so the signatures are the same at any thread count. Groups with unique signatures in their family are done. For modules with colliding classes (two groups or more with equal signatures), one `ConeSim` (including its `LocalIndex`) over the union cone of the colliding enables is built once per module in parallel, and the classes are refined in three stages: 16 words of mixed uniform and sparse-1/sparse-0 biased random patterns (`p = 1/8` and `p = 7/8`), up to 3 rounds of bounded backward guided justification [@mishchenko05; @mishchenko06c] packed with distance-1 neighbors [@mishchenko06c, section 3.1], and SAT rounds. Modules whose colliding classes become empty drop out after biased simulation and after each round. In each SAT round, pairs `(rep, member)` are packed deterministically per active module by cone overlap into batches (`SatCone`, incremental structural-hashed Tseitin encoding on `BatSolver`), and batches across all active modules run together via `try_map_costed`. A proved group merges into `rep`: one gate, and the flops of both move behind it. An `Undecided` pair in a multi-query batch is retried once on a fresh `SatCone`, and if still open stays apart and is counted (`SYN1206`, for both groups of the pair, when merging them would reach the width). For a `Refuted` pair, when a class survives past the first SAT round or a constant-signature member did not flip in the counterexample, a bounded 64-conflict probe asks for the opposite witness so one easy representative cannot shield colliding members. All counterexamples of each active module (with distance-1 neighbors) are simulated in parallel across modules on each cached `ConeSim` in lazy chunks to split every remaining class at once; singleton classes drop out immediately. The width test is made on the merged group, so two groups below the width can reach it together. A merge that does not reach the width is not applied.
- **Implied enables (S2).** With `synth.clock_gating.implication` on, each group below the width looks for gated groups of its family whose enable its own may imply. It looks first at the parts of its own enable (the literals of its AND tree, at most 32 nodes), each found by binary search among the sorted enables of the gated groups of the family. Then it scans the gated groups of the family, ordered by the number of ones in their signature, from the ones of the small group upward (an enable that implies another has at least as many zeros in the implied one, so the implied signature has at least as many ones), for at most 16 entries for each of `synth.clock_gating.max_candidates` and keeping those whose signature contains its own. It encodes its enable once per small-group task into `SatCone`, proves each candidate with decision restriction (`try_map_costed`, retrying an `Undecided` candidate once on a fresh solver if the batch ran prior queries), and joins the gate with the fewest ones in its signature among those proved, ties by group order. Fewest ones is a proxy for the tightest enable: a gate whose enable is true in fewer of the sampled cycles stops the clock more often, and it needs no extra proofs between candidates; it does not prove that one candidate implies another. The flops move behind that gate and keep their own enable, so they load only when it holds. An implication that is not decided leaves the group ungated (`SYN1205`). A group whose search ended at the scan limit without a proved candidate, or whose enable has no ones in its signature and so cannot be searched by it, stays ungated and is counted (`SYN1217`). The fixed scan limit is a bound on cost, not a measured value; a larger one would find more candidates at the cost of more compares.
- **Published reference points.** The group size of Yosys `clockgate` is a set of at least `-min_net_size` flip-flops [@yosys-clockgate], and its source gives the default 0 [@yosys-clockgate-src]. OpenROAD `cgt` gates for at least 10 corresponding registers [@openroad-cgt]. The knob default is 1.

## Proof

1. **Proof of a relation.** An equality or implication is a query on the combinational cone of the two enables with every register and port free, encoded directly into `BatSolver` with structural hashing and constant folding (`SatCone`) under `synth.clock_gating.implication_conflicts` conflicts. Standalone queries (`prove`) and the self-check re-proof use a fresh solver per query; batched queries in S1 and S2 pack deterministic batches and retry any `Undecided` result once on a fresh solver when prior queries ran on that solver, so batching cannot introduce spurious undecideds and the result stays identical at any thread count. A relation that is not proved is never applied.
2. **Self-check of the pass.** The pass records every take, every OR and every gate and move. `ClockGateRefinement` applies the record to a copy of the input and requires the copy to be the result (`content_eq` over all elements and nodes). It requires for each moved flop that the gate has no test enable, the gate clock is the old clock, and the enable along the new clock with the enable the flop keeps is the old enable. A difference fails the step and restores the input (`SYN1211`). The relations of a record are proved again from the Bit IR with a fresh solver within `sat.inproc_conflicts` conflicts, a budget of its own. An open answer is the warning `SYN1212` and a count, and keeps the result; a refutation fails the step.
3. **`synth.check`.** The comparison against the frozen Word IR reads a gated clock as an enable on the netlist side.
4. **Sign-off.** The external checker reads a library clock-gate cell as the model gate `clk & latch(en | te)` from the Liberty clock-gate pins of the cell, and traces the clock of the registers behind it through the gate ([Liberty cells](/design/equivalence-check/liberty-cells/)).

## Classes

Every flop and latch bit is in exactly one class. Notes are one per module and class, in module order.

| Class | Code | Meaning |
|---|---|---|
| gated in a group | `SYN1201` | A new gate shares the enable, as a literal or as an equal function. |
| joined an implied gate | `SYN1202` | The enable implies the gate enable; the flop keeps its own enable. |
| no enable | `SYN1203` | The enable is absent or constant. |
| below the width | `SYN1204` | The group has fewer than `min_width` bits and gets no new gate. |
| search ended at its limit | `SYN1217` | The scan for an implied enable ended at its limit, or the enable has no signature to search by; the group stays ungated. |
| implication not decided | `SYN1205` | The proof of an implication to a gated enable was not decided; the group stays ungated. |
| equality not decided | `SYN1206` | The proof of an equality was not decided; the groups stay apart. The note also counts the bits of these groups that have a gate. |
| falling edge | `SYN1207` | The clock is falling or inverted. |
| clock not traced | `SYN1208` | The clock does not reach a module input through gates and buffers. |
| latch | `SYN1209` | The pass gates flops only. |
| no library gate | `SYN1210` | No usable latch-based gate cell; one note per run. |

A second run of the step on its own output with the same knobs gates nothing. The flops that dropped their enable have none left, so they are in the class "no enable". A flop that joined an implied gate keeps its enable, but its family then has no gated group to join, so it is in a group below the width. A run can gate more only through a merge that the first run did not make.

## Scale and parallel

The element rows are listed by row (`BitIr::seq_count`) and keyed in chunks of 4096 rows that run in parallel. The keyed flops are sorted by (module, key, node), a total order, so the output is the same at any thread count. Groups are cut at the changes of the key in parallel segments. The groups of one family are next to each other in that order, so a family is found by a binary search. Sharing is parallel by group, module, batch and task: initial signatures in chunks of 64 groups, the classes by a parallel sort on (family, signature, group), colliding module setup and biased simulation via `try_map` over colliding modules, guided justification in parallel chunks of 32 to 256 targets across active modules, SAT equality batch packing via `try_map`, the equality batches across all active modules and the implication tasks via `try_map_costed` with incremental cone costs, counterexample refinement in parallel across active modules (`for_ranges_mut`), and the classes counted per group in chunks. Only a family with at least two groups is simulated, and only a module with colliding signature classes builds a shared `ConeSim` (sharing its `LocalIndex`) over the union cone of its colliding enables for biased, guided and counterexample refinement. The search of a small group for implied enables costs at most 32 binary searches over the gated enables of its family, plus the scan limit, plus one proof per candidate, so the product of small and gated groups is never made; the index of the gated groups sorted by ones is built once, in parallel, with one entry per gated group. The later rounds of the equality merge work on the remaining active modules and colliding groups only. The take of the RTL gates is serial over the design: a scan of the nodes of every module for latches and one `BitIr::reads_of` over the latches found. It is the take that `map` stage always ran, so the step adds no cost to a flow: the take of the map then finds no latch left that it can take, and scans for latches only. The serial parts of the pass itself are edit-sized: gathering colliding classes, guided jobs, and batch verdicts, merging the proof answers, numbering gates (one step per gated group), creating nodes (one gate and at most one OR per group, serial because the Bit IR is one arena whose node IDs follow creation order) and one batched write of the moved flops. The arrays are sized by the registers, colliding classes and cone local indices of the pass, never by the node count of the design. Memory is the threads times one chunk, plus one entry per keyed flop, one per group (with its 32-byte signature), one `ConeSim` (including its `LocalIndex`) and colliding seen-flags table per active module with collisions, one record entry per moved flop, and threads times the union cone of one signature chunk or one SAT batch (`SatCone`). The self-check sizes the cones of the relations in parallel and runs one query per relation in parallel.

## Evidence

**Inputs.** Design `pulp/ibex.minimal` on sky130 (`sky130_fd_sc_hd`), programs `loop_mem` and `muldiv` replayed from an RTL trace. The flow is `cargo xtask bench corpus pnr --variant ibex.minimal --rtl-trace --threads 8 --cpu-limit 30000`, one run for each setting, on the stack at commit `b78e54296f`. Power is the replay power after clock tree synthesis and after routing. The box was shared with another user (load average 1 to 17 during the runs), so wall times are not comparable between runs; CPU time and counts are. The synthesis runs of S2 and the parallel figures ran with `--cpu-limit 20000` (the default limit timed out in earlier sweeps).

**Replay power (mW), `min_width` sweep.** "Off" is `synth.clock_gating.enable` off. The sum is `loop_mem` plus `muldiv` after clock tree synthesis.

| Setting | loop_mem (CTS) | muldiv (CTS) | Sum (CTS) | loop_mem (routed) | muldiv (routed) |
|---|---|---|---|---|---|
| off | 12.796 | 13.599 | 26.396 | 12.810 | 13.623 |
| w1 | 4.830 | 5.715 | 10.544 | 4.838 | 5.725 |
| w2 | 4.850 | 5.737 | 10.587 | 4.855 | 5.745 |
| w3 | 4.748 | 5.599 | 10.347 | 4.757 | 5.608 |
| w4 | 4.748 | 5.599 | 10.347 | 4.757 | 5.608 |

Widths 3 and 4 give the same netlist and so the same power. A tie takes the larger width, so the default is 4: fewer small groups for the same power. Widths 8 and 16 were not measured.

**Timing (ns), after the timing repair of the clock tree stage and after routing.**

| Setting | WNS after CTS | TNS after CTS | WNS routed | TNS routed |
|---|---|---|---|---|
| off | -6.001 | -4795.79 | -6.00 | -4738.59 |
| w1 | -5.058 | -1891.55 | -5.06 | -1882.96 |
| w2 | -5.467 | -2218.62 | -5.47 | -2210.41 |
| w4 | -3.999 | -1261.18 | -4.40 | -1264.96 |

The target period is 13 ns, chosen for the flow without gating, so every row misses it; the rows compare the settings with each other.

**Area and cells.** After mapping, the area falls from 116110 um2 (off) to 102374 um2 (w4), and the placed design from 14055 cells (off) to 11136 (w1), 11148 (w2) and 11166 (w3 and w4). The gates remove the enable multiplexers in front of the flops and the logic that fed them. The clock tree has more work: 299 buffers (off) and 1087 (w4) after clock tree synthesis, and the modelled skew is 170.84 ps (off) and 418.80 ps (w4). Gating the clock is a cost on the clock tree, and the power win above includes it.

**Checks.** `synth.check` is ok in every run. The sign-off (`--equiv`, EQV0004) of the smoke run gives 134 proved, 0 different and 260 undecided of 394 bits for both off and `min_width` 1, and the same counts for w4 with S2 on; undecided bits are tracked and do not block (see the project rules).

**The simulated share of the replay.** The replay reports the share of nets it simulated: 0.980 (off) and 0.912 (w1), counted in nets, not in power. Off, 15312 of 15617 nets are simulated; with w1, 12150 of 13321. The difference is the nets of class clock (301 off, 1167 on): gating adds clock trees with their own buffers, and every gated clock net, gate output and tree buffer is in that class. These nets are not estimated. Each has a pulse row computed per cycle from the simulated enable pins (rising-edge registers: the clock tick and the previous enable), so the clock network and register power on gated nets come from exact zero-delay toggle counts. The classes "latch" and "clock" that the replay does not count are 0 in both runs, so every gate enable is followed. The enable nets are ordinary combinational nets and stay simulated. The replay is zero delay: glitches and the latch timing of the gate are not modelled, the same for both settings. Nets on the probability model carry less than 0.001 mW in every group.

**S2 (implication sharing), on against off, `min_width` 4, `--threads 8`.**

| Design | Gated bits, on | Gated bits, off | Joined by S2 | Area, on / off (um2) | Step CPU, on / off |
|---|---|---|---|---|---|
| ibex.minimal | 1784 | 1782 | 2 (0.1 %) | 105809 / 105734 | 2.3 s / 1.7 s |
| snitch_cluster.minimal | 36562 | 36547 | 15 (0.04 %) | 9502789 / 9502260 | 99.4 s / 72.0 s |

S2 adds 35 to 40 % to the CPU of the step and a little area for a few bits, so it is off. Its power effect was not measured.

**Parallel figures of the step.** On ibex (8 threads), CPU 1.7 s over 0.5 s wall is 0.43 of 8 threads; the share phase has efficiency 0.62 and the one-thread part is 13 % of its wall time (a step this short is dominated by its fixed parts). On snitch_cluster.minimal (209966 flops, the largest of the five by register bits), S2 on: wall 14.2 s, CPU 99.4 s, efficiency 0.88 of 8 threads; the share phase has efficiency 0.95 and 1.9 % of its wall time on one thread; grouping and applying take 0.002 s each. S2 off: 10.2 s wall, 72.0 s CPU, efficiency 0.88, 1.3 % on one thread. Peak memory of the step: 113 MiB (ibex, 8 threads), 61 MiB (ibex, 1 thread), 602 MiB (snitch, S2 on) and 620 MiB (snitch, S2 off). The output is the same at 1 and 8 threads. The `synth.check` of snitch takes 359 s wall, 1053 s CPU and 3.5 GiB with S2 on, and 300 s and 924 s with S2 off.

**Large colliding enables (`rtl-bench/wally.rv64gc`, `pulp/cva6.default`, `pulp/ita.default`, `run.self_check=true`).** On `rtl-bench/wally.rv64gc` (1038 enable groups, 982 colliding in 9 classes over an 87295-node union cone), resuming `clock_gate` from `opt` (`cargo xtask bench corpus measure` on `siliconcraft` release, S2 off): at 8 threads (load average 7.35 to 8.04), `clock_gate` runs in 5.25 s wall, 30.04 s CPU, 468 MiB max RSS (451 MiB sampled peak), with `share` at 4.89 s wall, 29.71 s CPU (0.76 parallel efficiency, 0.79 s one-thread wall share), `self_check` at 0.008 s, inserting 195 clock gates over 17761 gated bits (`884` solver calls, `0` undecided); at 1 thread (load average 8.04 to 7.81), `clock_gate` runs in 14.44 s wall, 14.50 s CPU, 279 MiB max RSS (`share` 14.09 s wall, 14.23 s CPU), with byte-identical diagnostic and metric output to 8 threads. On `cargo xtask bench corpus synth --buffering off --threads 8`: `pulp/cva6.default` (load average 6.07 to 6.23) `clock_gate` runs in 0.42 s wall, 0.35 s CPU, 155 MiB max RSS (`144` gates, `10238` gated bits, `32` solver calls; flow `ok` with 192100 cells, 23336 flops, 1649547 um2), and `pulp/ita.default` (load average 5.01 to 5.18) `clock_gate` runs in 0.63 s wall, 0.59 s CPU, 142 MiB max RSS (`141` gates, `29924` gated bits, `13` solver calls; flow `ok` with 349331 cells, 33255 flops, 3873345 um2).

**Not measured.**

- Area and best period of the flow on the five designs of the corpus (only `ibex.minimal` has power and timing after clock tree synthesis).
- asap7. The numbers are sky130 only.
- The budget sweep of `implication_conflicts` and `max_candidates`, so both keep their proposed values.
- `min_width` 8 and 16.
- The slack of the gate enable paths.
- Scale against main (the cost of the knob on the other steps of a large flow).

## What would change it

- `enable` turns off by default if the power win does not hold on the other designs of the corpus or on asap7, or if the area and best period of those designs get worse. The enables that no gate takes stay on the flops as multiplexers, so a design with few large enable groups loses; a run "knob on, nothing gated" against "knob off" would show that cost. A flow that fails timing after clock tree synthesis because of the gates (the skew above) points to clock tree work on gated trees (#385) and not to the default.
- `min_width` changes when widths 8 and 16, or another design, give a lower power sum than 4.
- `implication` turns on if a measurement shows that the extra gated bits lower power by more than the 35 to 40 % CPU of the step and the area cost justify; the share of bits it gates (0.04 to 0.1 %) is the number to beat.
- `implication_conflicts` and `max_candidates` change when the budget sweep shows a design where more conflicts or candidates gate more bits.
- Searched gating conditions per register, proved by simulation and SAT, would find conditions the RTL does not write [@hurst-dac2008; @openroad-cgt].

## Extension points

| Extension | Where it goes |
|---|---|
| Gating by the OR of several enables, two-level gating | A new key before the group cut; the record and the self-check name each relation. |
| Searched conditions | A new source of enable literals; the record and the self-check stay. |
