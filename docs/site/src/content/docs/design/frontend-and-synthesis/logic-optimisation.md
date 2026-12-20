---
title: Logic optimisation
description: How logic_opt runs the logic optimisation script as a pipeline of passes on the whole stored Bit IR.
---

## Decision

`logic_opt` stage optimises the logic between the cut points of the Bit IR with a pipeline of passes. Each pass is one command of a fixed script, runs in process on the whole stored body of each module and ends with a commit that compacts the rows. There is no cutting of the logic into pieces and no external process: a pass sees the whole body, so no cut limits what a rewrite, a resubstitution or a sweep can find. The stage builds the new Bit IR on a copy and opens its transaction only at the end, so a failure of any pass leaves the design as it was.

- **Why these algorithms.** Rewriting, refactoring, balancing and resubstitution on AIGs are published [@mishchenko06; @mishchenko06b]. The ports of `sc-logic` follow them. The balancing is ABC's own `balance` (`Abc_NtkBalance`, `balance_in`), the one that the script was recorded with.
- **The pipeline.** `expand_xor, balance, rewrite, refactor, balance, rewrite, rewrite{zeros=true}, balance, refactor{zeros=true}, rewrite{zeros=true}, balance, resub{k=6,n=2}, fraig, dc2, fx, balance, rewrite, refactor, balance, rewrite, rewrite{zeros=true}, balance, refactor{zeros=true}, rewrite{zeros=true}, balance, resub{k=6,n=2}, fraig, dc2`: the script, the pass `fx` and the thirteen commands of the script once more. After `expand_xor` the first ten commands are the script `resyn2` of ABC, which interleaves rewriting, refactoring and balancing and allows zero-cost replacements late in the script [@mishchenko06]. `resub` is the resubstitution on windows of [@mishchenko06b], with 6 cut leaves and at most 2 added nodes. The pipeline text of the step (`pipeline` key) is the one way to choose the passes; a pass that leaves it is not run. The order is stated in one place, the default pipeline of the stage.
- **SAT sweeping and heavy AIG rewriting.** `fraig` is SAT sweeping, which merges the nodes that compute the same function [@mishchenko05]; `dc2` is heavy DAG-aware rewriting [@mishchenko06]. The sweep is bounded by `logic_opt.conflicts`, the conflicts spent on one SAT call, never a time, and the bound is not raised to avoid an open pair. The sweep limits its SAT calls by a conflict budget and not by time, and its random numbers start from fixed seeds, so the answer does not depend on timing.
- **Area cover and extraction.** `fx` covers the logic without a region tag by cuts of four inputs for area [@mishchenko07], writes each node of the cover as a sum of products and extracts the divisors that several nodes share, the algebraic extraction of [@brayton87] with the two kinds of divisor of fast extraction [@rajski92]. The script works on one output cone at a time, so it does not find a term that two outputs could share; this pass does. It is on in the default pipeline, and the script runs once more after it because the measurement below is of that order (section "Area cover and extraction of common divisors").
- **Knobs.** `logic_opt.conflicts` (the budget of `fraig`, option `conflicts`), `logic_opt.zeros` (option `zeros` of `rewrite` and `refactor`), `logic_opt.resub_cut` and `logic_opt.resub_steps` (options `k` and `n` of `resub`; ABC's defaults 8 and 1, the pipeline sets 6 and 2) `logic_opt.fx_rounds` (option `rounds` of `fx`: the most rounds of a unit, 3, at least 1) and `logic_opt.keep_mux` (below). A budget of 0 is an option error.
- **XOR in the AIG.** The Bit IR keeps an XOR as a node, and the algorithms of the script work on ANDs. The pass `expand_xor` therefore makes every XOR row three ANDs first (`a ^ b = !(!(a & !b) & !(!a & b))`, in the region tag and with the origin of the row), except in an array region, whose gates are not changed. The passes after it see no XOR row, so the Bit IR after the stage holds ANDs where it held XORs. An XOR gate is found again by its shape: an AND of the complements of two ANDs over complementary operand pairs, as above and in the form `(a | b) & !(a & b)`. The area estimate and the counts below use that shape, and the mapper finds the function from the cut. A child of the shape that something else reads, such as the `a & b` of a half adder that is also the carry, stays an AND. The measurement that decided this form is on the page "Bit optimisation".
- **What stays.** Flops, latches, clock gates, cells and instances are never changed. The gates of an array region or of an arithmetic region, and with `logic_opt.keep_mux` the four-way multiplexer shapes that the library has a cell for, are left alone by every command (section "Frozen nodes").

```mermaid
flowchart TD
  ir["Bit IR: the stored body of each module"] --> before["Count the gates before"]
  before --> xor["expand_xor"]
  xor --> cmd["One pass per command: balance, rewrite, refactor, resub, fraig, dc2, fx"]
  cmd --> commit["Commit and compaction of the rows, roles pruned"]
  commit --> more{"Another pass?"}
  more -->|"yes"| cmd
  more -->|"no"| after["Count the gates after"]
  after --> tx["One transaction: new Bit IR, lost regions dissolved"]
```

**Estimate and census.** The stage counts the gates of every module before the first pass and after the last, each module exported as one AIG, serially: one linear scan each, small next to the passes between them. The AIG count takes an XOR as three ANDs. The gate count takes an XOR shape as one XOR. The area estimate prices each AND at the smallest usable 2-input AND cell in any phase and each XOR at the smallest usable XOR or XNOR cell (`MatchLib::estimate`), so both sides use one scale. A library with no usable AND or no usable XOR cannot price the logic and gives `SYN0301`. The counts and the estimate are in the output of the stage; no pass is accepted or refused by them, because each pass is a step of a script that is measured as a whole.

**Roles and regions.** A pass takes out the roles of an arithmetic region that its compaction would drop and notes them (`SYN0918`, `SYN0921`, `SYN0923`). The regions that lost an input or every output are dissolved once, at the end of the stage, in its transaction (`DB0016`), so a region is dissolved after the last pass that could still read its mark.

## The passes on the stored body

Each command of the script (`expand_xor`, `balance`, `rewrite [-z]`, `refactor [-z]`, `resub -K 6 -N 2`, `fraig`, `dc2` and `fx`) is a pass of its own on the `sc-pass` contract (`sc_synth::LogicCommand`, a `Pass<BitSubject>`, one type registered under the ids `balance`, `rewrite`, `refactor`, `resub`, `fraig`, `dc2` and `fx`; each is repeatable, so a pipeline names them more than once). The options are `zeros` of `rewrite` and `refactor`, `k` and `n` of `resub`, `conflicts` of `fraig` and `rounds` of `fx`, each bound to the entry it is written on. A pass opens a session on the stored body of each module (`sc_logic::BitNet`), runs the port of the command and ends with one commit that compacts the module: the dead rows go and the live rows are numbered in session order (page "Bit IR", compaction). Each pass has its own phase and its own metric keys, numbered by its place among the entries of its name. The option `conflicts` of `fraig` is at least 1.

- **Which engine runs a command.** `rewrite`, `refactor` and `resub` run on the rewrite driver (waves of roots decided in parallel on the session and applied in order; the page "Bit optimisation", node passes). `balance` is ABC's AND-tree balancing (`balance_in`), serial: the one serial pass of the stage, whose cost grows with the design, and the parallel balance of the `dar` package replaces it. `fraig` is the parallel sweep, in rounds of shards. `dc2` runs per unit of region tag and connected component, in parallel across units. `fx` runs on the same unit driver, on the units without a region tag.
- **Prune hook.** The compaction takes out the roles of outputs on a row that goes and refuses any other role on one, and a session cannot prune the roles while it borrows the IR. The commit therefore takes a hook that runs on the cloned value between the write of the session and the compaction (`commit_compact_hooked`): `prune_module` takes out the roles of unread outputs and operand bits and the roles of the regions that lost an input, and names those regions. The forms of the prune are scoped to the module (`prune_unread_outputs_in`, `prune_unread_operands_in`, `lost_regions_in`): their cost follows the regions of the module and never loops over the regions of the design. Without the hook the first operand role on a dead row is `BIT0126` and nothing is written. A role on a row that is dead when the session opens holds no pin (it is a leftover of a step that killed the row without pruning): the session opens, and the hook takes the role out.
- **Notes and regions.** Each pass returns the notes of the roles it took out in module order (`SYN0918` outputs, `SYN0921` array signals, `SYN0923` operand bits) and the regions that lost an input or every output. The stage emits the notes and dissolves the lost regions once, at its end. The roles that the commit itself drops (a chain of replacements that ends at a gate that was made and deleted in the session) have the note `SYN0924` (`SYN0926` for `expand_xor`). A session pins every node that holds a role, so none is dropped: `no_role_is_dropped_by_a_whole_script_on_modules_with_roles` runs the whole script over twelve modules with roles and finds none. The note is reached through the pass by the session faults that stop the pins (`rebuild_pins_not_roots` drops 17 roles on those modules), and leaving the note out fails `roles_that_the_commit_drops_are_noted_by_the_pass`.
- **Errors.** The port of a command that refuses a module is `SYN0925`, with the command, the module and the cause. A cancelled run or an exhausted budget keeps its own code (`KRN0002`, `KRN0003`). A pass that fails is an error and the design is as it was.
- **Evidence and check.** A pass hands the `NodeMap` of each module to its check (`Pass::Evidence`, `Renumbering`: one map for each module, in module order). The check (`CompactionRefinement`) compares the outputs of the module on random patterns, paired by cut point key (a port name and bit, or the number of a register, cell, instance or tri-state row: none is a node id), and pairs the input leaves of the cut through the map: the node that the map gives for an input before must be the node of the same input after. A module with no map is a mismatch. Pairing by the raw id fails when a dead row before an input goes (the hook `balance.pair_by_id`, the case `a_dead_gate_before_an_input_goes_and_the_ids_move`). `expand_xor` adds nodes, so it uses the rewrite refinement check.
- **Reference mode.** The serial reference mode of the ports is one session for the whole script (`script_in`), not a chain of passes. After a reopen the reader list of a node is built again in the order of the readers' ids, where one session keeps the order of the edits, and `Aux::ghosts` and the `abc_id` numbers of ABC are lost. The answer is the same: on every recorded row a command run after a commit, a compaction and a reopen gives the network, the outputs and the levels of the command run in the continuing session, and the sets of readers are equal; the chain of one session per command ends in a network isomorphic to the one-session run (`reopen_chain_equals_one_session_on_every_recorded_row` of `sc-logic`). The chain is a test and no parity claim: the order of a reader list can choose another node in a later command, so a row is compared by its answer and not node for node against ABC.
- **Parallelism.** Flat is the only supported mode, so the stored body is one module and a pass is one session on it. The open, the commit and the compaction are parallel inside it and give the same IR text at 1, 8 and 16 threads (`the_result_is_the_same_text_at_any_thread_count`). The serial parts are the whole of `balance` (one walk over the network), the write back of `dc2` and of `fx` and their largest unit (for `fx` the section below says which steps of a unit are serial), the edit-sized refresh of the driver and, in `fraig`, the guided patterns of the simulation stage, the levels of the simulation graph and the application of each round (page "Bit optimisation", "What is serial"). A design with several modules (a hierarchical block) is done module after module: this is a stated departure from parallel by default, and its cost grows with the module count; the memory is that of the largest module.

**Memory.** The peak of one pass follows the module the pass works on and not the design. Input: a seeded random XAG of 300000 gates (64 inputs, every gate live, about 19,000 KiB resident as a stored value), `logic_command_peak` and `logic_command_parts` of `sc-synth` (ignored tests; the dev profile of the repository, which is optimised; memory does not depend on the profile; one process for each row, first run of the process; peak is `VmHWM` above the resident set before the part; load average of the box 3 to 12 over the last minute while measuring, 16 cores). Whole pass through the runner, in KiB above the start:

| Command | Threads | Self-check | Peak | Times the module | Wall (s) | CPU (s) |
| --- | --- | --- | --- | --- | --- | --- |
| `rewrite` | 1 | on | 79,420 | 4.2 | 1.29 | 1.28 |
| `rewrite` | 1 | off | 73,632 | 3.9 | 1.12 | 1.12 |
| `rewrite` | 8 | on | 99,964 | 5.3 | 0.62 | 2.25 |
| `rewrite` | 8 | off | 80,176 | 4.2 | 0.45 | 2.05 |
| `balance` | 1 | on | 79,436 | 4.2 | 0.44 | 0.44 |
| `balance` | 8 | on | 101,848 | 5.4 | 0.36 | 0.51 |

The self-check adds up to 1.0 times the module at 8 threads (its patterns and the copy of the result). The parts, one process for each row, module of about 18,000 KiB resident, peak above the resident set before the part (KiB):

| Part | `rewrite`, 1 thread | `rewrite`, 8 | `balance`, 1 | `balance`, 8 |
| --- | --- | --- | --- | --- |
| session arrays (the open: ops, reader lists, table) | 53,144 | 55,532 | 53,400 | 55,340 |
| the command | 52,708 | 71,072 | 24,168 | 37,636 |
| the write of the commit | 92 | 0 | 2,948 | 5,740 |
| the compaction (its lists) | 16,632 | 22,220 | 27,096 | 25,732 |

The session arrays are 3.0 times the module. `rewrite` adds its cut store and new gates (2.9 times the module at one thread), `balance` 1.3 times, so the peak of the pass is the open and the command together. The write and the compaction run after the session is dropped: the commit frees every array of the session that the write does not read (the operands, identities, reader lists, table and logs) and the per-node state of the network (`Aux`) before it allocates, so they add to what is left of the pass and not to the whole session. The renumbering that ends a rebuild (`balance`) runs in place when no node moves up (the arrays of the session are rewritten where they stand, so no second copy of the reader lists and operands exists); it copies for a numbering that moves a node up. The per-node columns that `balance` never reads (reverse levels, marks, reference deltas of the network state) are made by the first write (`Lazy`), so a pass that does not use them holds none. The table of the gates is made at its final size. Evidence against the copying renumbering and the commit that keeps the session (the same input and box, the commit before the change): `balance` peaks at 113,032 KiB (6.0 times the module), `rewrite` at 86,992 KiB (4.6 times). The copy that the runner keeps for the undo shares the columns until they are written: after the commit the resident set is 73,672 KiB above the start (`rewrite`, 1 thread), and dropping the copy returns 4,520 KiB, the chunks that the commit wrote. The run time does not depend on these changes: `rewrite` takes 1.2 to 1.4 s at 1 thread and 0.6 s at 8 on the commit before, on the change and on the commits that came after it (six builds back to back, two rounds, load 7 to 14).

A design, not a random network: `xiangshan.minimal` (22.7 million ids, sky130, the step `opt`, release build, `VmHWM` of the process, load average 4 to 30). At 8 threads the peak of the first `balance` is 6.81 GiB (7,142,028 KiB), where the copying renumbering and commit peak at 8.45 GiB (8,857,308 KiB); the peak of the step is 7.83 GiB (8,205,900 KiB), reached in `fraig`, against 8.45 GiB, and the resident set through the `rewrite` passes reaches 7.4 GiB against 7.7 GiB. At 1 thread the peak is 7.15 GiB (7,496,940 KiB) in 1,924 s wall and 1,933 s CPU; at 8 threads 1,779 s wall and 2,673 s CPU. The checkpoint of the step is byte for byte the same with the copying path, at 1 and at 8 threads (8,894,059 ANDs, area 33,000,060.92 um2).

The same pass on a small module of 20000 gates, alone and in a design that also holds the large module (`rewrite`; KiB; the design is 12,140 KiB alone and 28,512 KiB with the large module):

| Part | alone | with the large module |
| --- | --- | --- |
| session arrays | 7,284 | 8,172 |
| the command | 5,264 | 5,360 |
| the write of the commit | 600 | 1,484 |
| the compaction | 1,120 | 1,256 |
| copy for the undo returned | 256 | 1,604 |

The peak follows the small module (about 7 MiB for the session) and not the design; the difference of about 1 MiB is the column chunks that the rows of the small module share with the rows of the large one. The input is a random network, not a design.

## Determinism

The passes run one after the other, each in parallel inside, and the result is the same at any thread count: the diagnostics, the metrics and the Bit IR. The patterns of the self-check come from the run seed. The new Bit IR is built on a copy and replaces the original only when every pass succeeded. Tests run a pass at 1, 8 and 16 threads and get the same Bit IR text.

## Self-checks

Checks inside the passes follow `run.self_check`, default off. With it on, each pass is compared with its input by simulation on random patterns (the check above) and a difference fails the step. Equivalence of the netlist is decided by `synth.check` and the external checker. The proofs inside the sweep decide its merges and run whatever the knob says: a call that the conflict budget leaves open keeps the pair apart and is counted, and never rejects the answer.

## Area cover and extraction of common divisors

**Decision.** The pass `fx` is on in the default pipeline, after the script, and the script runs once more after it. It works on the AND gates without a region tag that are not frozen, by unit (the units of `dc2`: connected components, cut out as jobs, run in parallel and written back in unit order). A gate of an arithmetic or array region is a boundary of a unit, so no gate of a region is in a job.

**A round** on the job of a unit:

1. The cover. Priority cuts of at most four leaves, eight kept at a node, ranked by area flow, then one more pass by area flow and two passes of exact local area [@mishchenko07]. The result is a network of nodes of at most four inputs.
2. Each node as an irredundant sum of products of its leaves, in the cheaper of the two polarities.
3. Fast extraction [@rajski92] over the nodes of the network. A divisor is a cube of two literals that several cubes hold, or a sum of two cubes that several pairs of cubes of a node leave after their common part is taken out; a sum of two literals is kept as the complement of a cube, so both forms share one node. The value of a divisor is the count of literals it saves, the measure of [@brayton87]. The divisor with the largest value is extracted, the cubes that used it are written again over the new node, and the values of the divisors they touch are updated; this repeats while a divisor saves a literal. Ties go to the divisor found first.
4. Every node is factored and made as hashed AND gates, and `dc2` runs once on the result.

A round is kept only when the job has fewer AND gates after it. The first round that is not kept ends the unit, and a unit runs at most `logic_opt.fx_rounds` rounds (3). A unit with no kept round is not written. The counts of the pass (`fx_rounds_kept`, `fx_rounds_dropped`, `fx_cover_nodes`, `fx_divisors`, `fx_ands_before`, `fx_ands_after`) are those of the jobs.

**Why its own cover.** The LUT cover of the mapper (`sc-synth`, `map/lut.rs`) follows the same paper, but it is layer 3 and reads the Bit IR and the library, and this pass is a port of `sc-logic` (layer 2) on a job AIG. The cut enumeration is shared (`CutStore` of `sc-logic`); the ranking and the area recovery of `area_cover.rs` are the part that is written twice.

**Parallel and serial parts.** The units run in parallel. Inside a unit the cut sets are made level by level in parallel, and the extraction runs on parts of $2^{14}$ nodes in parallel, joined in part order, so a divisor is shared only inside a part. The area recovery of the cover, the sums of products, the extraction inside a part, the construction of the AND gates and `dc2` are serial in a unit, and so is the write back. A unit has no size cap, as in `dc2`. The result is the same at any thread count: no step reads the thread count, ties are broken by the order of creation, and the area flow is compared by a total order. Peak memory is the threads times the largest unit (its job, the cut store, the network of sums of products and the session of `dc2`).

**Evidence.** The corpus flow of `bench corpus synth` on `ibex.minimal` and `cv32e40p.default`, ASAP7 and sky130 at the typical corner, one process for each step, 8 threads, `run.self_check` on, the design-rule repair of the stage `buffer` with the least area and no built-in fanout limit. Each cell is the median over five periods (the target, 0.5 % and 1 % above and below) of the change against the same flow with the pipeline that ends at the first `dc2`, in percent, with the range over the five periods when they differ. The longest path is the worst setup path of the written netlist at a period far above it (`correlate`, no wires). `synth.check` proves every output in each of the 105 runs (5,982 on `ibex.minimal`, 6,616 on `cv32e40p.default`).

| Kit, design, period (ps) | ANDs after `logic_opt` | Area after `map` | Area after `buffer` | Longest path |
|---|---|---|---|---|
| ASAP7 `ibex.minimal` 2000 | -4.3 | -2.6 | -1.5 (-2.9 to -1.4) | -3.9 (-4.0 to -0.8) |
| ASAP7 `ibex.minimal` 1000 | -4.3 | -2.8 | +0.5 (-4.2 to +0.7) | +5.0 (+4.9 to +6.0) |
| ASAP7 `cv32e40p.default` 2000 | -2.5 | -1.9 | -2.0 (-2.1 to -2.0) | -4.9 |
| ASAP7 `cv32e40p.default` 1000 | -2.5 | -2.2 | +3.6 | -3.5 (-3.6 to -2.6) |
| sky130 `ibex.minimal` 13000 | -4.3 | -2.2 | -2.2 | -1.7 |
| sky130 `ibex.minimal` 8000 | -4.3 | -2.2 | -2.1 (-3.0 to -1.9) | -2.8 (-12.5 to -2.3) |
| sky130 `cv32e40p.default` 14000 | -2.5 | -1.7 | -1.8 | -1.8 |
| Mean | -3.5 | -2.2 | -0.8 | -2.0 |
| Mean, the script twice with no `fx` | -0.8 | -0.3 | +0.6 | 0.0 |

- The area after `map` falls at every point, by 1.7 to 2.8 %. The script run twice with no `fx` gives 0.3 %, so the gain is the extraction and not the second script.
- At the five points whose period the flow meets or nearly meets, the area after `buffer` falls by 1.5 to 2.2 % and the longest path by 1.7 to 4.9 %.
- The two ASAP7 points at 1000 ps miss the period by about 400 ps with either pipeline, and the timing remap decides the result there. On `cv32e40p.default` the area is 2,372 um2 after `map`, 2,445 after the remap and 2,482 after `buffer` without `fx`, and 2,319, 2,545 and 2,571 with it: the remap adds 9.8 % against 3.1 %, the stage `buffer` 1.0 % against 1.5 %. The remap keeps a round when the slack improves, at any area: with `fx` it starts at a worst slack of -767 ps against -1,001 ps, keeps a round that replaces 81 full-adder cells, and ends 12 ps better and 100 um2 larger, and the written netlist is 3.5 % faster. On `ibex.minimal` the remap adds 11.9 % against 7.7 %.
- These two points are no measure of the pass. Six pipelines with no `fx` and one more cheap command at the end of the script (`balance`, `rewrite`, `dc2`, `resub`, `balance, rewrite`, `refactor, balance`; at most 0.6 % fewer ANDs) and the script run twice move the area after `buffer` by -2.4 to +3.4 % and the longest path by -8.8 to +1.8 % on `cv32e40p.default` at 1000 ps, and by -3.0 to +4.8 % and +0.1 to +4.1 % on `ibex.minimal`. The +3.6 % of area and the +5.0 % of path with `fx` are 0.2 and 0.9 points above the largest of these seven.

**Cost.** The step `opt` of the same flow, the two pipelines and 1 and 8 threads back to back, two runs each, load average of the host 11 to 12. Efficiency is CPU time over wall time times threads.

| Design | Pipeline | Threads | Passes, wall (s) | Passes, CPU (s) | Efficiency | One thread busy | `fx`, wall (s) | `fx`, CPU (s) | `fx`, efficiency | `fx`, one thread busy | Peak RSS (MiB) |
|---|---|---|---|---|---|---|---|---|---|---|---|
| `ibex.minimal` | no `fx` | 1 | 1.17 | 1.18 | 1.00 | 88 % | | | | | 511 |
| `ibex.minimal` | no `fx` | 8 | 0.80 | 2.24 | 0.35 | 50 % | | | | | 511 |
| `ibex.minimal` | default | 1 | 2.62 | 2.63 | 1.00 | 91 % | 0.52 | 0.52 | 1.00 | 100 % | 511 |
| `ibex.minimal` | default | 8 | 1.96 | 4.67 | 0.30 | 64 % | 0.54 | 0.73 | 0.17 | 96 % | 511 |
| `cv32e40p.default` | no `fx` | 1 | 0.98 | 0.98 | 1.00 | 85 % | | | | | 512 |
| `cv32e40p.default` | no `fx` | 8 | 1.02 | 2.62 | 0.32 | 56 % | | | | | 512 |
| `cv32e40p.default` | default | 1 | 2.46 | 2.47 | 1.00 | 90 % | 0.70 | 0.70 | 1.00 | 100 % | 512 |
| `cv32e40p.default` | default | 8 | 2.60 | 5.55 | 0.27 | 66 % | 0.76 | 0.96 | 0.16 | 93 % | 511 |

The stage takes 2.0 to 2.6 s where it took 0.8 to 1.0 s: the script runs twice and `fx` adds 0.5 to 0.8 s. The peak of the process does not move; it is the library, not the pass. The netlist has the same SHA-256 at 1 and 8 threads at each of the four points. On these designs the logic without a region tag is one large unit, so `fx` has one thread busy for 93 to 96 % of its wall time, as `dc2` has (0.17 of its 0.22 s). This is a serial part that grows with the design.

**What would change this.** A design on which the largest unit makes `fx` a visible share of the flow: then the unit is cut by cost, or the serial steps of a unit (the area recovery, the sums of products, the construction) run in parallel, and one cover is shared with the mapper below both crates. A remap that prices area would make the two tight ASAP7 points a measure again. The next piece is resubstitution with don't cares on the nodes of the cover, between the cover and the extraction. With ABC (`&if -a -K 4; &mfs; &fx; &st; &dc2`, three rounds, swapped into the same flow at the same seven points) the cover alone takes 0.1 to 0.8 % off the area after `map`, the extraction about 1.5 % and the don't cares about 1.0 %, and the longer path that the extraction alone shows on average (+0.7 to +1.8 %) is gone with the don't-care step. The same loop of ABC without the don't-care step gives -2.0 % of area after `map` at these points, where `fx` gives -2.2 %.

## Evidence

The tables of this section and of the section "Evidence on the corpus" are of the pipeline that ends at the first `dc2`.

The stage on the lowered EPFL circuits (`bench corpus synth --corpus epfl`, library `sky130_fd_sc_hd` at the typical corner, 8 threads, one run each, the box at a load of 10 to 30 shared with other builds, so only CPU is read). "Job path" is the optimisation as jobs, each run on a copy of the module with the script of ABC and spliced only when its estimated area fell (measured before the job path was deleted; it no longer exists); "pipeline" is the stage, one pass for each command on the whole body. The AIG columns count all ANDs, an XOR as three; the before column is the census of the whole body.

| Circuit | AIG ANDs before | after, job path | after, pipeline | Area after, job path (um2) | after, pipeline (um2) | CPU of the stage, job path (s) | pipeline (s) |
|---|---|---|---|---|---|---|---|
| adder | 1,020 | 897 | 894 | 3,686 | 3,675 | 0.1 | 0.1 |
| bar | 3,336 | 2,952 | 2,952 | 11,081 | 11,081 | 0.1 | 0.3 |
| div | 57,247 | 20,656 | 20,685 | 82,330 | 82,427 | 3.1 | 5.8 |
| hyp | 214,335 | 208,188 | 208,303 | 818,943 | 836,072 | 20.6 | 36.3 |
| log2 | 32,060 | 28,691 | 28,682 | 108,256 | 108,199 | 4.1 | 47.0 |
| max | 2,865 | 2,831 | 2,833 | 10,626 | 10,634 | 0.2 | 0.3 |
| multiplier | 27,062 | 24,342 | 24,353 | 91,535 | 91,585 | 1.9 | 2.8 |
| sin | 5,416 | 4,986 | 4,986 | 18,972 | 18,943 | 0.9 | 2.7 |
| sqrt | 24,618 | 19,324 | 18,260 | 72,636 | 72,993 | 1.9 | 3.0 |
| square | 18,484 | 16,192 | 16,409 | 64,353 | 65,080 | 0.9 | 1.6 |
| arbiter | 11,839 | 11,839 | 11,839 | 44,439 | 44,439 | 1.3 | 2.6 |
| cavlc | 693 | 626 | 620 | 2,390 | 2,362 | 0.2 | 0.2 |
| ctrl | 174 | 94 | 94 | 353 | 363 | 0.1 | 0.1 |
| dec | 304 | 304 | 304 | 1,141 | 1,141 | 0.1 | 0.1 |
| i2c | 1,342 | 1,094 | 1,059 | 4,118 | 3,979 | 0.2 | 0.2 |
| int2float | 260 | 208 | 201 | 786 | 761 | 0.1 | 0.1 |
| mem_ctrl | 46,836 | 41,399 | 41,160 | 155,099 | 154,183 | 3.3 | 3.7 |
| priority | 978 | 617 | 613 | 2,316 | 2,301 | 0.6 | 0.9 |
| router | 257 | 158 | 162 | 592 | 616 | 0.2 | 0.1 |
| voter | 13,758 | 8,012 | 8,020 | 32,785 | 32,983 | 1.1 | 1.7 |

- The pipeline matches the job path within 0.5 % on most circuits, is smaller on `sqrt` (18,260 against 19,324), `i2c`, `int2float` and `mem_ctrl`, and larger on `square` (+1.3 % ANDs, +1.1 % estimated area) and on `hyp` (the same AND count, +2.1 % estimated area). The area column follows the XOR and multiplexer shapes that the estimate finds again.
- The losses come from `dc2`, not from a pipeline pass before it, and from the lack of a price on the result. Per prefix of the pipeline on `square` (ANDs, estimated area in um2): after `resub` 16,487 and 64,766, after `fraig` the same (the sweep merges nothing), after `dc2` 16,409 and 65,080; the job path ends at 16,192 and 64,353. On `hyp`: after `resub` 208,456 and 823,496, after `fraig` 208,440 and 823,432, after `dc2` 208,303 and 836,072; the job path ends at 208,188 and 818,943. `dc2` takes 78 (`square`) and 137 (`hyp`) ANDs off and adds 0.5 % and 1.5 % of estimated area: it rewrites XOR and multiplexer shapes into fewer ANDs that the estimate prices higher. The job path had a price on each result, so it dropped that result. The passes of the pipeline have none, as the script of ABC has none, so the area of `dc2` stays. The passes before `dc2` leave the pipeline 0.6 % above the job path on both circuits (a measured gap, not isolated to one pass: a chain of passes with a commit between them gives the same function as one session, not the same network node for node). `balance` moves the estimated area of `hyp` by up to 4.9 % at an equal AND count (810,562 after `rewrite -z`, 849,319 after the `balance` that follows) and the next pass moves it back.
- `div` runs the stage in 5.8 s of CPU against 3.1 s for the job path, and ends at 20,685 ANDs and 82,427 um2 (+0.1 % area); the sweep stops at its conflict budget on this deep circuit.
- Tests: the pass cases of the passes of the stage under `crates/sc-synth/tests/passes/` (IR text, `CHECK` lines, the function check and a `MUTATE:` line for each fault hook of a rule) and `crates/sc-app/tests/it/synth_logic_opt.rs`, which runs the stage: the contract row, the registered knobs, the Bit IR it commits and its counts, and the errors that leave the epoch as it was.

## Evidence on the corpus

`bench corpus synth` on sky130 (`--buffering off`, `--threads 8`, one run each, no record), the job path (measured before it was deleted; it no longer exists) and the pipeline built from the same origin/main, the box at a load of 12 to 30 shared with other builds, so CPU is read and wall time is not. Area, AIG levels (`aig_levels` of the stage `map`) and the path of the timer (`correlate`, ns) are of the netlist after `map`; the CPU and the peak resident set are of the stage `logic_opt`. `synth.check` proves every output of the designs in the table with the pipeline. `cva6.default` has no job-path value: the job-path run does not finish (its stage `lower` stops at the CPU limit of the bench, 2200 s). The rows `cva6.default` and `cvfpu.full` were measured with the pipeline of the current tree (`--threads 8`, CPU limit 20,000 s); the `correlate` path of `cva6.default` is the reset of a flop (`RESET_B`, no buffer inserted), as on `ibex.full`.

| Design | Area, job path (um2) | Area, pipeline | Levels, job path / pipeline | Correlate path, job path / pipeline | CPU, job path / pipeline (s) | Peak RSS, job path / pipeline (MiB) |
|---|---|---|---|---|---|---|
| cv32e40p.default | 147,293 | 145,501 (-1.2 %) | 64 / 61 | 15.02 / 13.45 | 1.1 / 2.3 | 89 / 106 |
| ibex.minimal | 104,470 | 102,456 (-1.9 %) | 75 / 70 | 16.77 / 16.78 | 0.7 / 3.1 | 91 / 108 |
| ibex.full | 2,023,962 | 2,026,591 (+0.1 %) | 104 / 103 | 73.89 / 73.79 | 6.2 / 24.0 | 215 / 399 |
| cvfpu.full | 1,096,881 | 1,016,321 (-7.3 %) | 271 / 272 | 78.03 / 65.79 | 17.3 / 39.3 | 330 / 457 |
| cva6.default | - | 1,649,547 | - / 134 | - / 365.76 | - / 30.9 | - / 589 |

The counts `opt.*` of the job path and of the pipeline do not compare: the job path counts the gates of its jobs (the logic of array regions and what a job leaves out is not in them), the pipeline counts every module as one AIG. The columns after the map are the comparison.

**With buffering on** (the default flow: `uniquify`, the timing remap, the stage `buffer`), the worst setup path, job path against pipeline, and the delay of each side at the endpoint of the other (`timing.paths` on the written netlist, ns):

| Design | Timer | Worst, job path | Worst, pipeline | Pipeline at job-path endpoint | Job path at pipeline endpoint |
|---|---|---|---|---|---|
| cv32e40p.default | correlate | 8.64 | 9.31 | 9.09 | 8.43 |
| ibex.full | correlate | 17.97 | 19.58 | 19.38 | 17.73 |

The worst paths are not the same endpoints on `cv32e40p.default` and on `ibex.full`; the two columns at the endpoint of the other side compare the same path. On `cv32e40p.default` the pipeline is 5.2 % slower at the endpoints of the job path, on `ibex.full` 7.8 % slower. The timing remap of the pipeline needed 2 iterations on `ibex.full` (worst slack -0.48 to +0.23 ns, area +0.72 %); the job path met the period before it. Area after the stage `buffer` is within 1 % of the job path on both.

**The delay left is not isolated to a pass.** Prefixes of the pipeline, each followed by the rest of the flow and the timer (buffering on, worst path in ns): on `cv32e40p.default` `expand_xor` alone 11.12 (135 levels), then 9.55 after the first `balance` (65 levels), and 9.16 to 10.39 after each later pass, 9.31 at the end (61 levels); without `expand_xor` the whole pipeline gives 8.96. The job path is 8.64 (64 levels). On `ibex.full` the prefixes give 18.56 (`expand_xor` alone), 18.18 (first `balance`) and 19.58 (all; 18.85 without `expand_xor`) against 17.97 for the job path, and the pre-remap worst slack of the flow is +0.24 ns for the job path and -0.5 to -3.4 ns for every prefix. No pass is the first that makes the path grow; the levels after the map only fall after the first `balance` (65 to 61, 111 to 103). The worst path of `cv32e40p.default` runs through the multiplier and the operand multiplexer on both sides; its time in the multiplier stages moves by 10 % between prefixes (6,189 to 7,020 ps against 6,231 ps for the job path), which is the size of the gap. The nets with a fanout of 8, 15 and 32 or more in the mapped netlist before buffering are fewer in the pipeline than in the job path (`ibex.full` 3,546, 1,989, 1,099 against 3,767, 2,193, 1,202; `cv32e40p.default` 668, 404, 225 against 672, 412, 244), and the drivers of the nets of 15 or more are cells of the smallest drive on both sides; after buffering the counts are within 9 % with no sign. The nets of 15 or more on the worst `correlate` path of `ibex.full` take 5.4 ns against 3.7 ns, and 6.7 ns with no optimisation at all,; the buffer stage leaves 3,630 design-rule violations against 3,090. The gap is a measured residual of the netlist after the passes, not of a pass.

**Cost.** Per pass CPU of the stage on `ibex.full` (24.0 s): `fraig` 10.7 s, `dc2` 2.5 s, the self-check compare of each pass 2.5 s over the 14 passes (`rewrite_check`, run with `run.self_check` on in the bench), each `rewrite` 0.6 to 1.3 s, `refactor` 0.6 and 0.8 s, `resub` 0.5 s. The stage takes 39.3 s on `cvfpu.full` and 30.9 s on `cva6.default` (the table above). `balance` and `expand_xor` are below 0.5 s on both. The verify of the runner after each pass is not timed apart: it is inside the phase of its pass.

**Depth.** AIG levels after the map by prefix of the pipeline, `expand_xor` first (no `logic_opt` at all in the first column), with the regions with roles frozen: `cv32e40p.default` 135, then 65 after the first `balance`, 65 up to the fifth pass, 63 after the sixth and 61 after `resub`, `fraig` and `dc2`; `ibex.full` 170, 111 after the first `balance`, 104 after the third pass, 103 at the end (the job path: 64 and 104). No pass raises the depth. The first `balance` takes out almost all of it.

**Worst path and the adders.** Decision: every command leaves the gates of every region with roles alone. Evidence: with the arithmetic regions open to `rewrite`, the `fa` carry cells on the worst path (the full adders that the mapper takes for the carry chain) went from 2 after the first `balance` to 6 after the first `rewrite`, 11 after the second, 24 after `rewrite -z` and 26 at the end, at the same AIG depth (65 levels). The level rule of `rewrite`, `refactor` and `resub` is ABC's (`Abc_ObjRequiredLevel`: the largest level of the network, less the reverse level of the node): a marked adder is not on the deepest path of the body, so it is given the slack of the body and rebuilt as a ripple. A job of the job path has its own largest level, so an adder in a job has no slack. A frozen region removes the ripple (the table above). The adders keep the structure that the lowering gave them (the `datapath` stage keeps it or chooses another, from the timing).

**Reading the timer.** With `--buffering off` no buffer is inserted, so a high-fanout net drives a load far outside the tables: on `ibex.full` the worst `correlate` path of the job path and of the pipeline is the reset of a flop (`RESET_B`, 73.9 and 73.8 ns), which no logic change touches, so `correlate` shows no change there.

**Expand_xor.** With the pass `balance` of ABC, `expand_xor` first is better or equal: `cv32e40p.default` 143,405 um2 against 143,584 without it (levels 68 against 65, correlate path 14.03 against 15.66 ns) and `ibex.full` 2,000,225 against 2,021,412 (levels 110 against 115, correlate path 73.78 on both); these two runs had the arithmetic regions optimised. `expand_xor` costs 0.4 ns on the worst path of `cv32e40p.default` with buffering on (9.31 against 8.96 ns) and 0.7 ns on `ibex.full` (19.58 against 18.85); the size is that of the spread between prefixes, and the area and levels above are better or equal, so it stays as the form the passes see.

**Identity.** The checkpoint of the stage on `cva6.default` and on `cvfpu.full` has the same SHA-256 at 1, 8 and 16 threads (`cva6.default` `55444bd8f1e25aa1`, `cvfpu.full` `0c15867e042da0d0`, the first 16 hex digits of the SHA-256 of `opt.sckpt`).

## Four-way multiplexers kept out of the optimisation

**Decision.** With `logic_opt.keep_mux` on, the four-way multiplexer shapes of a module that the library has a cell for are frozen: every command leaves their gates alone. The mapper then finds the six-input shape and places one four-way cell. The knob is off by default: the rule is that a default is on only when no measured design loses delay, and one of the two designs below does.

**Evidence.** The mapper places a four-way cell only where the shape reaches it. With the knob off the written netlist of `cv32e40p.default` and of `ibex.minimal` holds no `mux4` cell.

- **Shape.** A root gate whose function over three leaves is a two-way multiplexer (some leaf selects between a literal of each of the other two), whose two data leaves are gates that are each a two-way multiplexer (cones of at most three gates and three leaves) with the same select. The six leaves are distinct, and no gate of the shape except its root is read from outside it, so no logic is shared or duplicated. The function over the six leaves needs a cell in the usable library (`MatchLib::matches`, any input order and phase). Shapes that overlap give way to the one with the lower root. The scan is one function (`sc_logic::frozen::mux_shapes`): a linear read of the module by blocks of gates, in parallel, with a serial choice among overlapping shapes that is as long as the number of shapes.
- **Freeze.** The gates of the shapes get the class `EDIT` (section "Frozen nodes"). The data and select logic of a shape is optimised up to the shape and not across it.
- **Not kept.** A shape whose interior gates are read elsewhere is not frozen and is rebuilt by the script.

**Measurements** (`bench corpus synth`, sky130 HD, `--buffering off`, `--threads 8`, one run each with `--set logic_opt.keep_mux=true` and the default, same tree, load average 12 to 28 on a shared box; `synth.check` passes). `mux4` is the instances of a `mux4` cell in the netlist after `map`; the path is that of the correlate timer, no wires, in ns.

| Design | `mux4` off / on | cells | area (um2) | correlate path |
| --- | --- | --- | --- | --- |
| cv32e40p.default | 0 / 14 | 18,513 / 18,558 | 155,119 / 155,644 | 12.30 / 10.84 |
| ibex.minimal | 0 / 10 | 11,389 / 11,315 | 104,634 / 104,450 | 13.04 / 13.80 |

Few shapes reach the mapper in either state: the script rebuilds the logic around a shape before it is frozen, so the freeze keeps the shapes that are left, not the ones the source had. The path falls by 1.5 ns on one design and rises by 0.8 ns on the other, so the knob stays off. `ibex.full` and `cvfpu.full` are not measured on the pipeline.

**Revisit when** a shape with a shared interior is common in a design (duplicate the interior or cover with cost), or the delay map loses critical path delay with the shapes kept: then a shape is kept only where the slack of its root allows it, or the delay cover prices the cell by its arrival.

## Frozen nodes on the whole body

A pass on the stored body leaves gates out of its work by guards on nodes. The frozen set of a session (`Aux::frozen` of `sc-logic`, one byte for each node of the session) is made after each open from the region marks of the module (`BitNet::freeze_marks`, which takes the class of each region from its caller, in parallel by blocks of ids) and the four-way multiplexer shapes (`BitNet::freeze_mux`, with `logic_opt.keep_mux`); it follows the nodes through every renumbering of the session and is never carried across a commit or a reopen by raw id.

A node has a class. The gates of an array region (a region with an `RData` role) and of a multiplexer shape have the class `EDIT`, the gates of any other region with roles (the arithmetic regions) the class `SWEEP`. A session honours the classes that are active: every command of `LogicCommand` makes both active, so every region with roles is left alone. The level rule of `rewrite`, `refactor` and `resub` is ABC's, the largest level of the whole body, so a marked adder that is not on the deepest path would be given the slack of the body and made deeper, a ripple of full adders. On `cv32e40p.default` the `fa` carry cells on the worst path go from 2 after the first `balance` to 6, 11 and 24 over the `rewrite` passes when the regions are open. A job of the job path has its own largest level and so no slack. `expand_xor` makes only `EDIT` active: it must expand the XOR rows of an arithmetic region. The caller sets the active classes before it freezes.

A frozen node is
- never a root: `rewrite`, `refactor`, `resub` and the rewriting, refactoring and balancing of `dc2` skip it (`dec::skips_root`), and `balance` copies it over the images of its operands and never rebuilds it as the root of a supergate;
- a leaf of every cut and of every supergate: the cut enumeration, the reconvergence-driven cut and the cuts of `dc2` stop at it (`Network::cut_barrier`), a supergate ends at it, and the walks of the maximum fanout-free cone do not count it;
- never merged. One rule holds the table of gates: a frozen gate holds no entry, so hashed creation never finds it, no reader is merged into it, and the cascade of `replace` leaves a frozen reader as a gate of its own, outside the table (also an XOR row, whose fresh row for a complement is frozen too); the renumbering of the session takes the entries out again. No root is replaced by a frozen node (`dec::may_take_over`). Every rebuild (`balance`, `aig_dup_dfs` for `dc2`, `fraig`, `par_fraig`) makes the image of a frozen gate fresh, with no fold and no lookup, and frozen again. The sweeps leave a frozen gate out of the classes of the simulation (it has a region of its own in their copy), so it blocks no class and no proof is asked of it. `functional_reduction` neither replaces a frozen node nor replaces by one.

The limit of the guards: a fold that the function gives inside the cascade (an operand that becomes equal to the other one, or a constant) still replaces a frozen reader by a literal; it is no merge of two gates and the guard cannot refuse it. The structural hash pass on the stored body (`strash`) has no session state and does not read the set.

Limit of the chain of commands: the next open of a module merges the duplicates that the guards of the command before left in it (a frozen reader that read a key which another gate held), and `LogicCommand` makes the set again from the roles and the marks, which the commit and the compaction keep. The shapes are frozen only when the stage gives the library to the pass (`with_keep_mux`, with `logic_opt.keep_mux`).

Each guard has a positive and a negative test and a fault of the session that turns it off (`sc-logic` `tests/it/frozen.rs`); the commands that freeze their session are tested in `sc-synth` `tests/it/logic_command.rs`.

## Sweeping and the gap to the whole design

`ibex.minimal` (sky130), ANDs counted by `cargo xtask bench aig-stats` (an XOR as three ANDs): the script without the sweep gives 25,774; the sweeping script (`fraig`, `dc2`) run on the whole AIG of each module after it gives 24,503, and on the whole inlined design 23,787. The reference flow's AIG has 23,371. The sweep and the don't-care rewriting see an equivalence or a don't-care that crosses an instance boundary only when the module boundary is gone, so the module boundary alone is worth 716 ANDs (2.9 %). The pipeline runs on the flat body for this reason (section "Flat view").

## Flat view

**Decision.** The end of `lower` stage (in the same transaction, so one undo takes back both) replaces the Bit IR by one module: the top with every instance copied into it, except the instances of blocks (section "Blocks"). No step of the flow is the inlining. Every later step then sees one body: the passes of `logic_opt` cut across the former module boundaries and the mapper covers one module. The gap to the whole design that the section "Sweeping and the gap to the whole design" measures is what this view lets the passes see.

**Why the copy.** `bench corpus synth` (sky130, `--buffering off`, `--threads 8`, `--jobs 2`, CPU limit 20,000 s for the flow, one run each, the load average of the host varied between 5 and 45) on the corpus of 21 variants up to 5M cells, per module (every module as lowered, no inline) and flat. The final `synth.check` is the proof of the netlist. No output of any check was different, in either mode.

| Variant | Per module area (um2) | Flat area (um2) | Flat against per module | Per module cells / flops / pins | Flat cells / flops / pins | Unproved, per module | Unproved, flat | Final check, flat |
|---|---|---|---|---|---|---|---|---|
| `ara.default` | 6,923,846 | 6,232,042 | -9.99 % | 940,655 / 65,353 / 3,803,528 | 812,282 / 63,238 / 3,067,370 | 0 | 0 | ok |
| `cheshire.default` | 6,000,616 | 5,600,880 | -6.66 % | 690,088 / 113,477 / 3,124,496 | 617,162 / 111,661 / 2,376,156 | 22 | 45 | ok |
| `cv32e40p.default` | 168,070 | 156,837 | -6.68 % | 21,219 / 2,130 / 90,264 | 19,443 / 2,129 / 75,742 | 0 | 0 | ok |
| `cva6.default` | 1,853,563 | 1,746,389 | -5.78 % | 229,829 / 24,722 / 1,020,511 | 214,267 / 24,535 / 824,915 | 22 | 47 | ok |
| `cvfpu.fp32_fma` | 30,300 | 30,449 | +0.49 % | 4,658 / 0 / 16,867 | 4,831 / 0 / 16,852 | 0 | 0 | ok |
| `cvfpu.full` | 1,267,442 | 1,007,267 | -20.53 % | 192,341 / 6,242 / 820,450 | 147,534 / 5,255 / 555,903 | 0 | 0 | ok |
| `ibex.minimal` | 120,471 | 116,129 | -3.60 % | 13,903 / 1,968 / 62,452 | 13,655 / 1,967 / 53,541 | 0 | 0 | ok |
| `ibex.full` | 2,567,940 | 2,535,706 | -1.26 % | 294,946 / 63,515 / 1,116,213 | 292,388 / 63,440 / 1,079,261 | 0 | 0 | ok |
| `ita.default` | 4,538,204 | 4,403,045 | -2.98 % | 453,679 / 33,479 / 1,720,277 | 473,982 / 33,239 / 1,717,279 | 6 | 270 | ok |
| `mempool.minpool` | 8,250,933 | 7,580,545 | -8.12 % | 938,594 / 133,195 / 4,718,069 | 841,405 / 128,979 / 3,238,041 | 0 | 0 | ok |
| `nvdla.top` | 6,725,742 | 5,381,925 | -19.98 % | 606,673 / 143,985 / 2,712,510 | 487,096 / 111,383 / 1,868,537 | 0 | 16 | ok |
| `opope.default` | 3,204,127 | 3,058,983 | -4.53 % | 388,761 / 44,708 / 1,539,598 | 375,102 / 43,811 / 1,386,891 | 0 | 0 | ok |
| `pulp_c910.default` | 7,577,708 | 6,744,330 | -11.00 % | 921,762 / 92,337 / 4,375,560 | 803,450 / 92,206 / 3,422,612 | 0 | 0 | ok |
| `redmule.default` | 58,782,166 | 54,773,812 | -6.82 % | 5,427,899 / 700,815 / 23,999,465 | 7,224,915 / 679,435 / 28,790,550 | 0 | - | CPU limit of the flow |
| `serial_link.default` | 100,405 | 98,258 | -2.14 % | 9,783 / 2,279 / 43,734 | 10,014 / 2,273 / 38,280 | 0 | 0 | ok |
| `snitch_cluster.minimal` | 9,228,694 | 8,286,557 | -10.21 % | 1,054,202 / 213,064 / 4,624,106 | 908,557 / 200,986 / 3,429,440 | 0 | 532 | ok |
| `snitch_cluster.default` | 21,524,385 | 18,949,295 | -11.96 % | 2,691,159 / 294,616 / 11,670,180 | 2,303,873 / 285,429 / 8,848,720 | 0 | - | CPU limit of the flow |
| `snitch_cluster.default_latch` | 21,040,317 | 18,469,989 | -12.22 % | 2,644,656 / 268,120 / 11,475,150 | 2,254,147 / 258,933 / 8,629,459 | 0 | 0 | ok |
| `spi_host.default` | 199,488 | 194,987 | -2.26 % | 23,692 / 5,273 / 89,254 | 23,151 / 5,267 / 83,375 | 0 | 0 | ok |
| `cva6.narrow` | 1,853,563 | 1,746,389 | -5.78 % | 229,829 / 24,722 / 1,024,311 | 214,267 / 24,535 / 824,915 | 22 | 47 | ok |
| `spatz.default` | 10,982,060 | 9,958,914 | -9.32 % | 1,362,268 / 113,872 / 5,975,033 | 1,277,146 / 103,399 / 4,837,525 | 0 | 12 | ok |

Flat is smaller on 20 of the 21 variants (1.3 % to 21 %) and larger only on `cvfpu.fp32_fma` (+0.49 %, 4,831 cells against 4,658 and no register). Area, cells, flops and pins are those of the netlist after `map` stage with every instance counted, for both modes. The unproved outputs of the final check are higher flat on the six variants that have any (45, 47, 270, 16, 12 and 532 flat against 22, 22, 6, 0, 0 and 0 per module). The flat final checks of `snitch_cluster.default` and `redmule.default` reached the CPU limit of the flow (20,001 and 20,002 CPU s in all) and so have no verdict. `cva6.narrow` is a second run with its own module structure (148 modules and 259 instances against 147 and 220, so its per-module pin count differs); the flat copy removes that structure, so its flat numbers equal those of `cva6.default`. The run ends at a CPU limit, not at a difference, and the map results are final. In `snitch_cluster.default` `dce` stage took 9,837 CPU s of the limit, the final check the rest. Per-module runs of the same variants take 5 to 1,527 CPU s in the whole flow; flat takes up to 9,315 CPU s (`redmule.default`: 5.4M cells per module and 7.2M flat, 17 GiB at the map).

**The copy.** It is `sc_bit::flat::FlatPlan`: one node, register, cell and fixed cell per occurrence, no instance; the name of a register or fixed cell is the instance path, a `/` and its name in its module. An occurrence is one instance in the tree of the top: the top is occurrence 0, the others follow depth first in the order of the instance rows, as in the hierarchy record. The rows of the flat body follow from the occurrences alone: node 0, the inputs of the top, then for each occurrence its gates and registers in the node order of its module and the outputs of its cells in cell order. The first row of an occurrence in each table (nodes, registers, cells, cell input literals, master pins) is a prefix sum of the sizes of the occurrences before it, so a row is a function of its occurrence and its place in the module. A literal of a callee is followed through the bindings (an input is the literal on the pin of its instance in the parent, an output of an instance is the driver of the output port of the callee) to the node that holds its value, with the complement of the bindings; the walk keeps a counter and nothing else, and a chain longer than the number of ports of the tree is a loop. The flat node of an XOR holds the XOR of the nodes its operands name, so the node of the source differs by the complements of the operands; the polarity of each XOR is found once, in a parallel breadth-first pass over the nodes that also finds a loop through the ports of instances, and applied to every literal that reads the node.

**Order.** The numbering of the body is the layout order above. It is a function of the design only (the instance rows and the node rows), so it does not depend on the thread count, the schedule or the block size. It is not a topological order of the whole body: a gate of a parent reads the outputs of its children, which come later. The mapper breaks ties by node number (`cuts.rs`, `cover.rs`), which moves the area at the map by up to 0.03 % between the two numberings.

**Parallel and bounds.** The tables are made in blocks of one column chunk (65,536 rows) by the kernel's map and moved into the columns without a copy; the result is the same at any thread count and any block size (`flat_par_tests`: 1, 4 and 16 threads, blocks of 1, 7, 64 and 65,536 rows). Memory: the output, the raw body (about the same size), about 17 bytes for each node for the pass (degrees, successor lists, polarity), the occurrence table (about 30 bytes for each occurrence), a layout of each module below the top (the size of its source, shared by its occurrences) and one block for each thread. What is not parallel: the walk of the module tree (one step for each occurrence), the prefix sums (one add for each occurrence and table), the ports of the top and the scope names, the flat names (one insert into the string table for each register and fixed cell, which is also the name check), the creation of the regions in the transaction of the step (one for each occurrence and tag), the rounds of the pass (one barrier for each level of the longest path, and a long XOR chain is one round for each gate), the per-module row lists made by `BitIr::from_flat_tables` (one pass over the rows) and the verifier of the step.

**Origin and regions.** The origin of every row is the number of its occurrence, in the existing origin columns; the scope count of the flat module is the number of occurrences. The module stores its scope tree (the parent scope and the instance name of each scope, checkpoint sections `bit.scopes.*`, `BitIr::scope_tree`), and the passes of the logic optimisation read it, so a gate that the gates of two occurrences share takes the origin of their common parent. A region tag of a callee is carried as a region of the design for each occurrence and tag, named by the path of the occurrence and the old name (`u1/dp`): `lower` stage creates them in its transaction, so two occurrences of one module are two regions, so the region marks of the passes are per occurrence and tag. A tag that the design does not have is `SYN0001`. `synth.check` inlines the golden with the same copy and no tags.

**What it refuses**, each with its own code and no silent default: no single top (`SYN1002`), a tri-state port in a module of the tree (`SYN1004`), an instance or cell whose pin counts do not match (`SYN1005`), an input that no port binds or a node with no copy (`SYN1006`), a `/` inside the name of an instance, or of a register or fixed cell below the top (`SYN1013`), two registers or two fixed cells with one flat name (`SYN1007`), a cell without outputs that no wire names (`SYN1008`; a pad cell on a wire has no output and is copied), a loop through logic that no instance breaks (`SYN1009`) and a wire that the copy cannot keep, one that an instance of a module drives (`SYN1011`). The copy goes through the verifier (`SYN0001`).

**Loops and fixed cells.** The loop check of each module and the loop check of the flat body (the breadth-first pass over the raw nodes) use one rule for the outputs of a fixed cell, the one of the verifier (`verify_with`, page Bit IR), which follows `sc-equiv-net`'s `CellDeps` on functions and clocked-only views (or is stricter on async controls and unclocked arcs), except that an uncharacterized `NoArcs` output cuts definite copy checks and warns as `BIT0128` (`sc_bit::no_arc_loop_warnings`, emitted even with `run.self_check` off) rather than falling back to every input as in sign-off equivalence. Each output pin is evaluated on its expanded `Master::pins` entry (even when the cell has buses): an output with a `function` reads the input pins of its `function` and `three_state`; a flop state variable is a registered value; the pins of its asynchronous clear and preset and the `from` pins of the arcs to the output that act without a clock edge are read too (a superset of the equivalence check), and an arc or expression from another output pin makes the output read what that output reads, transitively (preserving definite input pins even when a transitive output is `NoArcs`); bidirectional (`inout`) pins cut instance self-paths (`sta_bidirect_inst_paths_enabled` default `false`, [@opensta-variables-source]), so a path into a pad does not loop back through it; a latch or clock-gate state variable or non-signal pin reads every input. An unfunctioned output of a sequential cell reads every input; an unfunctioned output of a non-sequential view (a memory or macro view) whose timing groups are all clock edges reads no input (for a bus member, every member of the bus must be such); an unfunctioned output without timing arcs (`NoArcs`) cuts the definite copy checks and warns as `BIT0128` when a cycle passes through it; every other output reads every input, as does a cell without Liberty data or outside the library set. Every library cell that has such an uncharacterized output is reported with a note (`SYN1012`), before the plan is made, so a refused plan has its notes; the note gives the reason of each case (no data in the library set, no Liberty data, no function and no timing arcs, not clocked only, no function, latch or clock-gate state read as transparent, a pin that is none of the kinds). A definite loop is reported with `SYN1009` and its path: inside a module as the nodes in order, each reading the next; across the ports of instances as the first cell on the loop with its instance path and the nodes, each as an instance path and a node or a cell output (at most eight are listed). The path comes from a serial walk over the nodes that the pass did not reach, run only on the way to the error.

**Evidence.** A reference evaluator that follows the instances (no copy) is compared with the flat copy over 12 cycles of 64 fixed-seed patterns on a three-level hand design with shared modules and registers at each level (`flat_refusal_tests`). One leaf flop has an enable, an asynchronous set to 1 and a synchronous reset to 0, and the evaluator models hold, synchronous and asynchronous control in their priority. Mutations of the copy fail it: one input of a copied instance rewired to constant false, and the asynchronous and synchronous control columns of a copied flop swapped; the same swap made in `flat.rs` fails the behaviour test. A hierarchy with two bindings swapped is told from the reference too, which shows that the evaluator sees a binding. Each refusal has a test that asserts its code and message. `synth.check` uses the same copy on both sides, so it does not test the copy; the evaluator does. The origin test checks that the flat name of every register is the path of its scope and that each occurrence has the gates of its module; the region test checks that two occurrences of one module get four regions with the new ids of (occurrence, old tag). A copy that writes origin 0 fails the origin tests, a copy that drops the occurrence from the region id fails the region test, a copy that takes the polarity of every XOR as 0 fails the test of a long XOR chain over several blocks, a count of the sort that ignores the block fails the block-size test, and a copy whose rows depend on a counter shared by the tasks fails the test of 1, 4 and 16 threads. The behaviour tests run on bodies of many blocks (blocks of 7 rows, 100 adders with flops, long XOR chains, carries across occurrences) against the hierarchical reference. A loop through the ports of two instances is refused with its message, a loop across instances through a memory cell with a registered read is copied and the same loop through a cell with a combinational arc is refused with the cell and its path named (`flat_arcs_tests`), and an error after the regions of the step were made (a flat name collision) leaves the design and its regions as they were.

## Blocks

**Decision.** A block (`design.block`) is a kept scope: the copy stops at it. After the map the stage `uniquify` gives each instance of a block a module of its own (a design where every module has one instance is not touched), so the copies are ordinary modules and the later stages may change each of them for its own context. The top and each block that holds an instance get their body copied (`FlatPlan::new_with` with the blocks as the stop set; one plan for each parent content, in waves of the number of threads, so peak memory is threads times the largest parent content), the instances of the blocks stay with the instance path in their name, the top has the buffers of the hierarchy pins of the flat copy, and what nothing below the top names any more is retired. The step records the blocks as the applied boundaries (`tops.applied`) and that it made the copy (`tops.copied`), and `dce` stage and `synth.check` read both: `synth.check` makes the same copy on the golden side. The netlist has the top and the blocks, so the stage `map` writes no scope record for the blocks (see the hierarchy record page). Modules that are no block are copied into their parents whatever their size or use: merging equal modules and keeping the shared ones as boundaries cost area against the flat copy (page [Content identity](/design/platform/content-identity/)).

A block is a fixed boundary, used once or many times: no fact crosses its ports. A block input takes no constant and no equality, as a top input does, even when every instance ties it alike, and an instance output of a block takes no constant or equality from the block. Optimisation inside the block stays. The propagation of the stage `lower`, the hold step of the stage `dce` and the golden side of `synth.check` take the blocks from the record of the applied boundaries (`tops.applied`) and pass them with the tops (`specialise::Fixed`). The walk of unread nodes in `dce` stage does not cross a block either (`sealed_in`): an output bit of a block that no instance reads stays, with its cone. A port bit that a stored constraint names takes no fact at any occurrence of its module, and the note `SYN0140` names the constants that this keeps out.

**Evidence.** The propagation is interprocedural constant propagation [@callahan86]: a fact about an input enters a procedure only when every call site agrees, so a module that is not a block takes no constant that holds at some of its instances only. A block takes no constant from its instances at all, nor an equality, and gives none to them. Tests: `crates/sc-synth/tests/passes/port_constants` and `dce` (a constant that every instance ties stays outside a block, a constant block output does not fold in its parent, a block output that no instance reads stays; the faults `block_input_takes_fact`, `block_output_takes_fact` and `crosses_block` fail them) and `crates/sc-app/tests/it/synth_blocks.rs` (a block used three times is one module through `map` and its gate count does not depend on the constants its instances tie; the test runs `lower`, `dce` and `map` only).

**What would change this.** A design whose facts at block ports are worth more than the fixed boundary would need cloning by signature, which is not done.

## Revisit when

A measurement on a larger design shows that the XOR gates lost in the passes cost area after mapping, or that the mapper cannot find them again: then a rewriting engine that keeps XOR nodes, or a post-pass that rebuilds `xor` nodes from the shapes, is worth its cost. The script is changed after it has been measured against the mapped result. A sweep or `dc2` shows a serial tail that grows with the design (the write back of `dc2` and its largest unit): then the unit or the round is cut by cost. Sequential optimisation is added. The don't-care resubstitution on the cover of `fx` is measured in our flow (section "Area cover and extraction of common divisors").

## Arithmetic marks: measured

The lowering always marks adders and sums; the unmarked flow has the lowest synthesis-only area (the figures below), which is the flow the marked one is compared with. The addend trees have no knob. Every command of the script leaves the gates of a marked region alone, with no knob (the section "Frozen nodes"). The numbers below were measured with the stage as it was before it became a pipeline, where the commands from `balance` to `resub` worked on the marked regions (each job had its own largest level); they are synthesis alone (no placement), sky130 HD, flat, default knobs, 16 threads, on `b8b53f2d5a` (main) against the branch that adds them, on a host with a load average of 17 to 57 (area and delay do not depend on the load). Area in um2 and critical path in ns without wires.

`bench synth-compare --reference abc-speed --no-equiv` (the delay of both netlists by one timer under the constraint text of the reference script, the design period in the table):

| Design | Main | Marks and trees |
|---|---|---|
| ibex.minimal (13 ns) | 120,433 / 14.851 | 127,776 / 11.829 |
| cv32e40p.default (14 ns) | 162,951 / 15.717 | 175,745 / 11.009 |
| cvfpu.fp32_fma (28 ns) | 30,616 / 35.917 | 33,161 / 25.942 |

`bench corpus synth` (the corpus constraint copy at 10 us, `timing_correlate` path delay):

| Design | Main | Marks and trees |
|---|---|---|
| ibex.full | 2,902,523 / 23.07 | 2,926,408 / 17.41 |
| cvfpu.full | 1,043,301 / 61.82 | 1,219,526 / 44.20 |
| snitch_cluster.minimal | CPU limit of 2200 s in `buffer` | CPU limit of 2200 s in `buffer` |

The marks and the trees cost synthesis-only area (+0.8 % on ibex.full, +6.1 % to +8.3 % on the smaller designs, +16.9 % on cvfpu.full) and take 20 % to 30 % off the critical path. The synthesis-only area is the cost the decision does not rest on; the placed result is. The checkpoint after `lower` stage grows by 1.7 % (ibex.full, 15,127,425 to 15,382,655 bytes) and 4.1 % (cvfpu.full, 26,391,137 to 27,464,351 bytes), after `logic_opt` stage by 2.6 % and 5.3 % (36,181,454 to 37,125,260 and 34,989,134 to 36,826,028 bytes): the regions, their records and the roles.

Cost on `ibex.full` (`bench corpus synth`, the synthesis steps `lower` to `drc_after` summed, host load average 17 to 60, so the wall times are only indicative):

| Threads | | CPU s | Wall s | Peak RSS (MiB) |
|---|---|---|---|---|
| 1 | main | 567.4 | 991.3 | 1,440 |
| 1 | marks and trees | 525.3 | 931.6 | 1,487 |
| 16 | main | 577.4 | 256.9 | 1,568 |
| 16 | marks and trees | 532.6 | 145.9 | 1,564 |

The CPU time does not rise and the peak memory moves by 3 % at one thread and 0.3 % at 16. `synth.check` proves the five designs that reached it (ibex.minimal, cv32e40p.default, cvfpu.fp32_fma, ibex.full, cvfpu.full) with the verdict `ok` and no difference; snitch_cluster.minimal hit the CPU limit of 2200 s in `buffer` on both trees before the check.

Placed result, the evidence for the defaults. A leave-one-out of the placed flow of branch `timing` (`4b7d32c26c`): the full arm runs the timing remap (`opt.remap_timing.enabled`), `--buffer-order placed` with the rebuffer, `place.timing` and the marks as above; the other arm is the same flow with the marks off. sky130, one run each, judged by OpenSTA at the global route of the front (`front_grt`) at the period of the reference flow; period in ps and area in um2, full arm against no marks:

| Design (period) | Full arm | No marks |
|---|---|---|
| ibex.minimal (9062 ps) | 9050.4 / 140,450 | 11,249.1 / 137,323 |
| cvfpu.fp32_fma (22,300 ps) | 22,256.9 / 42,203 | 22,434.9 / 48,193 |
| serial_link (3920 ps) | 3869.9 / 106,919 | 3888.1 / 103,651 |

With the marks the period is shorter on all three and the area is smaller on one (cvfpu.fp32_fma, -12.4 %) and larger on two (+2.3 % and +3.2 %). The fusion of a product into the counter tree of the add that reads it, measured on ibex.minimal alone: 9592.0 ps / 149,052 um2 without it against 9050.4 ps / 140,450 um2 with it. The general addend trees (more than one product, shifts, extensions, constant products) were not measured separately on the placed flow.

## Exact windows: how far local logic is from the optimum

Decision. The distance of our optimised logic from the local optimum is measured, not assumed: `bench corpus synth --windows N` draws `N` logic nodes of the Bit IR and, for every kept cut of 4 to 6 leaves of each, compares the fanout-free cone of the root inside the cut with the exact least number of XAG gates for the cut function. The count is in the basis of the Bit IR: a two-input AND or XOR is one gate and every fanin and the output may be complemented. The gain is `cone - optimum`. Nothing outside the cone reads a cone node but the root, so a positive gain is a proven missed improvement of that window. With reuse of nodes outside the cone a replacement may cost less than the optimum, so the gain is a lower bound of what a DAG-aware rewrite can save [@mishchenko06].

Method. The least size comes from SAT on `sc-sat` with the single-selection-variable encoding [@kojevnikov09] and the symmetry breaks of [@haaswijk20] (inputs used, no dead step, co-lexicographic order of independent neighbours, no reapplication of an operand). It asks for `k - 1, k, ...` gates, with `k` the inputs the function depends on, so every smaller size is proved unsatisfiable before an answer is called the optimum. A conflict budget (`--window-conflicts`, default 20000 for each size) that stops a call leaves the class open with a proved lower bound, and an open window never counts as a gain. The solve runs once for each NPN class of the function over its support (`matchlib::npn`), one task and one child job for each class, so the result is the same at any thread count. Seven and eight inputs are not covered (the table is a `u64`). No crate does this: a search of crates.io for exact synthesis, AIG and logic synthesis (2026-11-26) finds AIG data structures and none with SAT-based exact synthesis.

Evidence. The tests (`tests/it/exact.rs`) compare with a brute force over circuits (breadth-first over sets of gate tables, independent of the SAT code) on every function of 3 inputs and on every NPN class of at most 4 inputs up to 4 gates. Each symmetry break removed alone, and all removed, give the same optima, and on every 4-input class the broken encoding equals the plain one. A break that cuts solutions (chains only) is caught by the brute force, and a co-lexicographic order that also forbids equal pairs is caught by the plain-encoding test.

Measurement. 3000 sampled roots (all of them when the module has fewer), seed 1, 20000 conflicts a size, host load 20 to 120. The stage `opt` is the Bit IR after `logic_opt` stage; the stage `map` is the netlist after `map` stage read back with every cell as XAG gates. Rows are roots with a window of that leaf count (4 / 5 / 6); the gap is `cone - optimum` of the best proven window of the row.

| Design, stage | Rows | Gap 2 or more | Gap 1 | Roots with a gain | Sum of best gain per root |
|---|---|---|---|---|---|
| ibex.minimal, opt | 2367 / 2424 / 2408 | 60 / 52 / 49 | 38 / 69 / 34 | 185 of 3000 | 392 |
| cvfpu.fp32_fma, opt | 2554 / 2388 / 2378 | 34 / 36 / 17 | 49 / 43 / 22 | 128 of 3000 | 224 |
| ibex.minimal, map | 2624 / 2527 / 2556 | 555 / 654 / 573 | 33 / 45 / 71 | 886 of 3000 | 5435 |
| cvfpu.fp32_fma, map | 2527 / 2603 / 2631 | 194 / 147 / 128 | 20 / 92 / 34 | 321 of 3000 | 1240 |
| multiplier (EPFL), opt | 2685 / 2420 / 2305 | 157 / 6 / 145 | 6 / 131 / 1 | 163 of 3000 | 321 |
| mem_ctrl (EPFL), opt | 2164 / 2420 / 2495 | 6 / 11 / 5 | 4 / 5 / 10 | 31 of 3000 | 79 |
| voter (EPFL), opt | 1614 / 1418 / 1468 | 1 / 1 / 0 | 53 / 0 / 0 | 54 of 3000 | 57 |

The other EPFL circuits (max, cavlc, int2float, router, arbiter) have 0 to 7 roots with a gain each. The `map` stage counts the XAG expansion of the library cells (an XOR or multiplexer cell is several gates), so its gap measures that expansion and not an error of the mapper; it does not compare with the `opt` stage. Windows overlap, so the sum of the best gains is not what a rewrite saves together. Rows left open by the budget are in the column `undec` of the printed table and are never gains.

Revisit when: a wider rewrite or resubstitution engine is planned (the gap at 5 and 6 leaves is its headroom), or the budget leaves more than a few percent of the windows open.
