---
title: Logic optimisation
description: How synth.logic_opt cuts the Bit IR into jobs, runs them through the ABC worker, checks every answer and splices the ones that are smaller.
---

## Decision

`synth.logic_opt` optimises the logic between the cut points of the Bit IR with ABC, a separate process. The tool cuts each module into jobs, sends each job as an AIGER file, treats the answer as hostile input, proves it equal to the job with its own SAT-based check, and splices it in only when it is smaller by the estimated area.

- **Why ABC, out of process.** Rewriting, refactoring, balancing and resubstitution on AIGs are published and implemented in ABC [@mishchenko06; @mishchenko06b]. A worker process keeps ABC's code out of the tool, as for the elaboration worker, and the pinned binary makes the result reproducible. ABC is not linked.
- **The worker.** `abc` is `yosys-abc`, the ABC that the Yosys 0.70 package carries (commit `6c5104934c90eb3cdef9ea063318f7588908a185` of `YosysHQ/abc`, University of California licence in `THIRD_PARTY.md`). The manifest `nix/sc-workers.nix` lists it with the version `yosys-0.70` and the blake3 digest of the binary, next to `slang`. The tool does not sandbox it: it runs with a cleared environment, in its own process group and in the job directory, like every worker, but ABC cannot deny itself file access as the slang worker does.
- **The command line.** The exchange runs `yosys-abc -q "read_aiger in.aig; <recipe>; write_aiger out.aig"`, the form for commands run quietly in `yosys-abc --help` of the pinned package. ABC exits with code 0 when a command fails, so a failed recipe shows as a missing `out.aig`, and the job fails with `SYN0201`.
- **The current script.** `strash; balance; rewrite; refactor; balance; rewrite; rewrite -z; balance; refactor -z; rewrite -z; balance; resub -K 6 -N 2`. The first ten commands after `strash` are the script `resyn2` of ABC, which interleaves rewriting, refactoring and balancing and allows zero-cost replacements late in the script [@mishchenko06]. `resub` is the resubstitution on windows of [@mishchenko06b], with 6 cut leaves and at most 2 added nodes. The recipe has no SAT-based command, so no conflict budget goes to the worker.
- **SAT sweeping and heavy AIG rewriting.** `&get -n; &fraig -x; &dc2; &put`, run on the result of the current script in the same worker run (one script, one `in.aig`, one `out.aig`, no splice in between). The commands `&fraig` and `&dc2` work on the gia package of ABC, so `&get -n` moves the network into it and `&put` moves it back before `write_aiger`. `&fraig -x` is SAT sweeping, which merges the nodes that compute the same function [@mishchenko05]; `&dc2` is heavy DAG-aware rewriting [@mishchenko06]. The script sets no conflict limit, so the sweep runs with the defaults of the pinned ABC (`&fraig -h` lists them; `-C` is the conflicts per node) and no conflict budget goes to the worker. In the source of the pinned ABC, `&fraig -x` (`Cec4_ManSimulateTest`) limits its SAT calls by a conflict budget and not by time, and its random numbers start from fixed seeds, so the answer does not depend on timing. Each job is checked by the same self-check and spliced only when its estimated area is smaller, as for recipe A.
- **Recipes and workers.** `logic_opt.recipes` has the range 0 to 2: 0 runs nothing, 1 runs the current script, 2 runs it and then the SAT sweeping script in one worker run. A larger count is `SYN0210`. The default is 2: it won on area at the map on both designs and both views (table below). The result cache keys a window by its form, its context and the number of recipes, so a window run with another script is a miss and never gets the other script's answer. The provenance of the knob is `proposed`; it has not been tuned. `abc` is the only worker; mockturtle is not a worker.
- **XOR in the AIG.** The Bit IR keeps an XOR as a node. ABC works on an AIG, where an XOR is three ANDs, so the export writes each `xor` as three ANDs and the answer comes back as ANDs only. The splice builds `and` nodes, so the Bit IR after the pass holds no `xor` node in a job it changed. An XOR gate is found again by its shape: an AND of the complements of two ANDs over complementary operand pairs, as in `a ^ b = !(!(a & !b) & !(!a & b))` and in the form `(a | b) & !(a & b)`. The area estimate and the counts below use that shape, and the mapper finds the function from the cut. A child of the shape that something else reads, such as the `a & b` of a half adder that is also the carry, stays an AND.

```mermaid
flowchart TD
  ir["Bit IR module"] --> cut["Cut into jobs: regions and the rest"]
  cut --> exp["Export each job as AIGER"]
  exp --> abc["abc worker: current script, then sweeping at recipes 2"]
  abc --> rd["Read the answer"]
  rd --> shp{"Valid, same shape?"}
  shp -->|"no"| bad["Refuse: SYN0203"]
  shp -->|"yes"| est{"Area smaller by accept_gain?"}
  est -->|"no"| keep["Keep the logic: SYN0202"]
  est -->|"yes"| chk{"Proved equal?"}
  chk -->|"no"| ref["Refuse: SYN0204 or SYN0205"]
  ref --> fb{"Two scripts: the current script alone, same checks, proved?"}
  fb -->|"yes"| sp
  fb -->|"no"| keep2["Keep the logic"]
  chk -->|"yes"| sp["Splice in job order"]
```

## Jobs

A job is the logic between literals of one module. `jobs(ir, module, region_cuts)` makes them.

- **Cut points.** A gate is an `and` or `xor` node. Everything else is a cut point (`is_cut_point`): the constant, a module input, the output of a flop, latch or clock gate, a cell output (a fixed cell included) and an instance output. Cut points are never changed. A job reads them as inputs and drives the places that read the logic: output ports, the pins of flops, latches, clock gates, cells, instances and tri-state port nodes (`comb_cut`).
- **Groups.** With `logic_opt.region_cuts` on (the default), the gates of each datapath region tag are a group, and the gates without a tag are one more group. With it off, all gates of the module are one group, and the nodes a splice builds carry no tag. A group is cut into parts (below); each part is a job.
- **Inputs and outputs.** The inputs of a job are the sources that the cone of its outputs reads and that are not gates of the job: cut points and gates of other jobs, in node-ID order. The outputs are the gates that something outside the job reads: a gate of another job, or any non-gate user, in node-ID order. The constant is not an input. A job with no output is not made.
- **Order.** A job comes before every job that it reads from. The splice of a job replaces the old nodes that nothing reads any more, so the input nodes of a later job must still be alive when it is spliced. A consumer is spliced first; the splice of its producer later redirects every use of the old output, the new logic of the consumer included. Of the jobs that are ready, the one with the smallest first gate goes first. Groups that read each other in a loop (a region that is left and entered again) cannot be ordered, so they, and the groups that feed them, are one job without a tag.
- **Parts.** The outputs of a group fall into connected components: outputs whose cones (their gates down to the job inputs) share no gate are in different components, so cutting them apart loses no sharing. A union-find over the gates of the group finds them. The components are packed best fit, largest first, into parts of at most `JOB_TARGET` (25,000) gates; a component above the target is a part of its own, and a group within the target is one part. The order of the packing is by size, then by the first output, so it does not depend on hash order or threads. ABC takes more than linear time on a very large job and the self-check of a job runs on one thread, so many independent cones in one job (read ports, dividers, register file bits) cost far more than the same cones as several jobs, which also run in parallel. The parts of a group are independent, so they take the place of the group in the splice order.
- **Job names.** `<module>/dp<N>` for the region with tag `N`, and `<module>/rest` for the other job. A group in several parts has `.g<K>` added, `K` counting from 0 in the order of the first output of each part (`top/rest.g3`).

## The answer is hostile input

The worker is an external program, and its answer is checked before anything is used.

1. **Reading.** `out.aig` is read by the AIGER reader, which checks every rule of the format and never allocates by a count in the file. The runner reads at most 64 times the size of the request, and at least 1 MiB; a larger file is not read (`SYN0201`).
2. **Shape.** The AIG has no latch, bad state, constraint, justice or fairness item and as many inputs and outputs as the job. Otherwise the job is refused (`SYN0203`).
3. **Gain.** The estimate prices each AND at the smallest usable 2-input AND cell in any phase and each XOR at the smallest usable XOR or XNOR (`MatchLib::estimate`). Both the job and the answer are counted on the AIG, with XOR shapes counted once, so the two sides use one scale. An answer whose gain, as a share of the area before, is below `logic_opt.accept_gain` (0.001) keeps the logic (`SYN0202`). A library with no usable AND or no usable XOR cannot price a job and gives `SYN0301`. The gain is read from the parsed AIG, before the self-check: an answer below the threshold is discarded whatever it computes, so it is not compared and is never reported as differing or undecided.
4. **Self-check.** The exported job and the answer are made into two scratch modules, with the ports named by position, and `sc_check::check_comb_stop` compares them with `id_key`: simulation on random patterns first, then SAT, with `logic_opt.conflicts` conflicts for each call (default 3000, see the section on the second script). The sweep is the complete one of `synth.map` and `synth.check` without escalation: an answer node that is refuted against the representative of its class is asked against the next members (`MEMBER_TRIES`), and the job is reduced first (equal gates of one class merged, then answer nodes matched by their function over merged points), so that cones built on equal job nodes close. An output that differs refuses the job with a counterexample (`SYN0204`, not `CHK0001`: the pass did nothing wrong, the worker did). An output that the solver cannot decide within the budget also refuses it (`SYN0205`). Because one open output refuses the job, the check stops at the first one (`sc_check::check_comb_stop`): the outputs after it are not asked, and the message says how many outputs were asked (a difference that simulation shows on an output not asked is still reported as `SYN0204`). The stop only turns work into a refusal; an answer is accepted only when every output was asked and proved. A proof is needed; an answer that is merely not refuted is not used. It runs only for an answer that reaches the gain.

A refused job keeps its logic and the run goes on with the other jobs. A worker that cannot run a job is an error, and the design is as it was. After the splices the Bit IR is verified (`SYN0001`).

## Result cache

A window whose canonical form and context equal those of a window already optimised in the call reuses its result, so each distinct window runs the worker and the self-check once (`logic_opt.reuse`, default on; off runs every window and gives the same netlist).

- **Canonical form.** The exported AIG of a window is renumbered by colour refinement [@weisfeiler68]: each gate takes the colours and complements of its operands as an unordered pair and the colours of the gates and outputs that read it, each leaf the readers only, and rounds repeat until a round does not split a class (at most 64). Ties of colour go to the position in the export, which follows the node IDs of the module, never the scheduling. Outputs are sorted by colour, then position; gates are numbered in the order of a depth-first walk from the sorted outputs, each gate visiting its operands in colour order; leaves are numbered by first appearance and unread leaves come last. Two equal windows whose ties fall differently get two forms, which is a miss and never a wrong reuse. The complement of a leaf literal is not part of the form: it is in the window's own input list, which the splice keeps.
- **Context.** The facts on leaves and outputs that the structure does not show: a leaf that is constant, two leaves that are equal or complementary, an output that nothing reads, in the numbering of the form. `synth.lower` has put the facts of a module into its body as structure (constants, equalities and unread outputs across boundaries: `propagate_port_constants`, `synth.remove_unread`), so the windows of a module body have no facts today; the context also holds the number of recipes the worker runs, so a window run with another script has another key. It is part of the key and of the full comparison, so a window with another context never shares a result with one that has none (tests `windows_with_other_contexts_do_not_share_a_result`).
- **Key.** blake3 of the form hash and the context hash, 128 bits, no per-process seed, computed for every window also with reuse off. blake3 is already a dependency of the tool, so no new crate was needed. The key seeds the self-check (with the run seed), never the window, so every window with the key gets the same patterns and the same verdict.
- **Lookup at once.** An entry is Vacant, InFlight or Done. The window that finds it Vacant runs the worker and the self-check; any other window compares the stored form and context with its own in full (by pointer first) and ends. Nothing waits and there is no grouping pass. A key whose stored parts differ from the window's is a hash collision: the window runs on its own and its result is not stored. The verdict of a key (the answer for an accepted window, the refusal or the failure otherwise) is read in window order after all windows ran.
- **What a window reports.** Everything that depends on the key alone is read from the verdict and named by the window that reports it: a diagnostic (`SYN0202`, `SYN0203`, `SYN0204`, `SYN0205`) is reported once, at the first window in window order with that form and context, with the number of windows that share it; a collision is a window whose form or context differs from the first window with its key (`SYN0208`, a note with the count); a worker that could not run or an error of the export or the check is the error of the lowest window that has the key. With reuse off every window reports its own diagnostic. The netlist, the report of each window and the work budget do not depend on which window ran.
- **Budget.** The step work budget is charged per window, in window order, from the verdict (`1 + gates before + gates after`) whether the result came from a run or from the cache, so the step passes or fails alike with reuse on and off (test `the_work_budget_passes_and_fails_alike_with_reuse_on_and_off`).
- **Splice.** The worker gets the canonical form and answers in its numbering. The splice of each window gets its own inputs and outputs in that numbering (the permutations of the form), so windows that differ in input or output order share an answer and each gets it in its own order (test `a_hit_is_spliced_in_the_order_of_the_member`).
- **Memory.** The cache lives for one call of `synth.logic_opt`, all rounds. It holds at most one entry per distinct window of the call: the form (8 bytes per gate and 4 per output), the verdict (the answer AIG of an accepted window only), and 16 bytes per distinct key; each window also keeps four bytes per leaf and output until the splice. The cache grows with the distinct windows of the call, not with run time beyond it.

### Measurements, reuse off and on

`cargo xtask bench corpus synth --kit sky130 --threads 8`, `logic_opt.reuse` off and on back to back on one tree, host load average 53 to 144 (a shared host: the wall times are not comparable between runs, the CPU time and the counts are). `--buffering off`, except the first row pair of ibex.full, which ran the full flow with `--signoff`. The windows are the jobs of the planner of a module body (`logic_opt.windows` off) unless marked. The hit rate is the share of windows that did not run the worker.

| Design | Windows | Distinct keys | Worker runs on | Hit rate | Opt CPU off / on (s) | Opt peak RSS off / on (MiB) |
|---|---|---|---|---|---|---|
| ibex.full | 49 | 45 | 45 | 8 % | 39.3 / 38.6 | 235 / 237 |
| cvfpu.full | 161 | 147 | 147 | 9 % | 76.7 / 78.2 | 275 / 249 |
| cva6.default | 125 | 120 | 120 | 4 % | 173.9 / 173.2 | 605 / 582 |
| ibex.full, `logic_opt.windows` | 129 | 92 | 92 | 29 % | 28.5 / 25.4 | 344 / 276 |

Every pair has the same cells, area and netlist size (ibex.full 324553 cells, 2893304.91 um2, 41561368 bytes; cvfpu.full 273928 cells; cva6.default 301293 cells; ibex.full with windows 259142 cells), and `synth.check` proves each netlist against its RTL in all eight runs. The written netlist of ibex.full is byte for byte the same with reuse on and off (SHA-256 `43f848c29151f0a7...`). The first three rows are the packed jobs of a module body, almost all unique: the saving is where `design.uniquify` copied a module or a body repeats a cone (4 to 9 % of the windows). With windows the same logic is cut into many small windows and 29 % of them repeat an earlier one. The CPU saving follows the hits (11 % with windows) and is inside the noise at 4 to 9 % hits. The cache costs one export, one canonical form and one hash per window (a pass over the gates with up to 64 rounds); on the first three rows that is inside the noise too. The one-thread share and the parallel efficiency were not measured: the load average of the host was 53 to 144 on every run, so the time that a thread waited for a core cannot be told from a serial part. The splice stays serial in window order and is unchanged.

## Determinism

Jobs run in parallel (`sc_kernel::try_map`), largest first (by gate count, then job order) in chunks, so that the big jobs do not start last; each in a job directory of its own, and their results are used in job order: the diagnostics, the metrics and the splices. The patterns of the self-check come from the run seed and the key of the window (see the result cache). The splices go to a copy of the Bit IR, which replaces the original only when all of them succeeded. A test runs the pass at 1, 2 and 8 threads and gets the same Bit IR, names and counts, and another at 1, 8 and 16 threads.

## Evidence

Recipe A on the lowered EPFL circuits (`synth.lower` of the pinned benchmarks, library `sky130_fd_sc_hd` at the typical corner, `nix develop .#synth`). One job each (no region tags). The AIG column counts all ANDs, an XOR as three. The gate columns count XOR shapes as one XOR, so an XOR is one gate. The area is the estimate above (3.7536 um2 for an AND, 8.7584 um2 for an XOR).

| Circuit | AIG ANDs before | after | ANDs and XORs before | after | Area before (um2) | after | Gain |
|---|---|---|---|---|---|---|---|
| adder | 1020 | 893 | 509 and 255 | 383 and 255 | 4143.97 | 3671.02 | 11.4 % |
| bar | 3336 | 3141 | 3336 and 0 | 3141 and 0 | 12522.01 | 11790.06 | 5.8 % |
| max | 2865 | 2834 | 2865 and 0 | 2834 and 0 | 10754.06 | 10637.70 | 1.1 % |
| ctrl | 174 | 94 | 173 and 1 | 93 and 1 | 658.13 | 357.84 | 45.6 % |
| int2float | 260 | 211 | 258 and 1 | 210 and 1 | 977.19 | 797.01 | 18.4 % |
| priority | 978 | 673 | 978 and 0 | 673 and 0 | 3671.02 | 2526.17 | 31.2 % |
| router | 257 | 175 | 168 and 39 | 168 and 4 | 972.18 | 665.64 | 31.5 % |
| cavlc | 693 | 641 | 684 and 8 | 634 and 7 | 2637.53 | 2441.09 | 7.4 % |

- The EPFL sources are gate-level netlists of ANDs and inverters, so the lowered Bit IR has `and` nodes only (the adder: 1020 `and`, 0 `xor`). The XOR gates in the table are shapes inside those ANDs. The adder keeps all 255 XOR shapes and loses 126 ANDs; on `router`, ABC turns most XOR shapes into other logic.
- Every answer in the table was proved equal to its job by the self-check before it was spliced. The self-check is a check of our own work; sign-off is the external checker.
- Ibex is not in the table: it has a multiplier, which `synth.lower` does not lower.
- Tests in `crates/sc-synth/tests/it/logic_opt.rs`, with the fake worker `sc-fake-abc` (a copy of the file with a mode file next to it; CI never runs ABC):
  - jobs: `jobs_cut_at_regions_and_seq`, `region_cuts_off_merges_jobs`, `regions_that_read_each_other_are_one_job`, `a_module_without_logic_has_no_job`. Reversing the order of the jobs makes the first and `jobs_that_read_each_other_are_spliced_in_order` fail;
  - the exchange: `request_has_the_command_line_of_the_pinned_package`, `a_failed_exit_is_syn0201_with_the_output_of_the_worker`, `recipe_two_runs_the_sweeping_script_after_the_current_script_in_one_script`, and the ignored `recipe_two_is_smaller_than_recipe_one_with_the_real_abc` (two adders of one pair of operands, run on the real `yosys-abc` of `nix develop .#ref`: recipe 2 leaves fewer ANDs than recipe 1); the pass: `recipes_two_runs_the_pass_and_splices`, `recipes_above_two_is_syn0210`; the fallback: `a_refused_answer_of_the_whole_script_falls_back_to_the_current_script` (`SYN0204`), `an_undecided_answer_of_the_whole_script_falls_back_to_the_current_script` (`SYN0205`, the hard multiplier at one conflict), `a_refusal_of_both_answers_keeps_the_job_and_is_counted`, `the_fallback_is_the_same_at_1_and_8_threads` (compares the diagnostics too; a mutation that takes the refusal instead of the second answer fails the first, the second and the last), `a_cached_refusal_with_its_fallback_is_replayed_to_a_window_with_the_same_key`, `a_whole_script_answer_priced_higher_than_the_first_is_not_taken` (a mutation that drops the price order fails it), `a_whole_script_answer_below_the_gain_does_not_hide_the_first`, `the_intermediate_file_is_optional_and_its_problem_is_reported_on_its_own` (missing, malformed and oversized `first.aig`, `SYN0211`) and `the_self_check_budget_is_the_option_of_the_run`; the cache: `a_window_run_with_another_recipe_is_a_cache_miss` (a mutation that leaves the recipe count out of the context hash fails it);
  - the estimate: `census_counts_an_xor_as_one_gate`, `census_keeps_a_shared_child_as_an_and`, `a_library_without_xor_cannot_price_a_job`;
  - ordering: `a_diamond_of_regions_is_spliced_in_order`, `a_loop_job_and_a_region_below_it_are_spliced` and `every_job_of_a_random_module_exports_and_splices_in_order` (200 random modules, jobs spliced as exported, result equal to the input);
  - the pass: `identity_job_is_syn0202`, `a_smaller_equal_answer_is_spliced`, `a_gain_below_the_threshold_keeps_the_logic`, `an_answer_below_the_gain_is_not_self_checked` (a wrong or hard answer below the gain is `SYN0202`), `a_differing_answer_that_clears_the_threshold_is_refused`, `a_gain_exactly_at_the_threshold_is_accepted`, `jobs_that_read_each_other_are_spliced_in_order`, `jobs_of_every_module_are_run`, `recipes_zero_runs_nothing`, `recipes_two_runs_the_pass_and_splices`, `recipes_above_two_is_syn0210`, `logic_opt_is_deterministic`;
  - hostile answers: `hostile_worker_answers` (an extra input and bytes that are not AIGER, `SYN0203`), `a_refused_job_does_not_stop_the_others`, `wrong_function_is_refused` (`SYN0204`, two swapped outputs) and `undecided_is_refused` (`SYN0205`, a 6-bit multiplier built two ways at a budget of one conflict), both at a threshold below zero so that the answer reaches the self-check with `the_hard_answer_is_the_same_function` (the same fake at 3 bits is decided and accepted or kept, never refused), `a_worker_that_fails_is_syn0201`, `a_missing_worker_passes_through`, `a_cancelled_run_is_not_a_worker_failure`. Turning the self-check off makes the hostile-answer tests fail.
  - complete sweep: `local_matching_closes_an_answer_that_is_the_job` (a chain of wide ANDs, answer equal to the job, at one conflict) and `equal_nodes_of_the_job_are_merged_before_the_answer_is_asked` (a job with two equal multipliers, an answer with one). The member search is tested in `sc-check` (`a_node_refuted_against_the_representative_is_asked_against_the_next_members`).
- `crates/sc-app/tests/it/synth_logic_opt.rs` runs the command: the contract row, the registered knobs, the Bit IR it commits and its counts, and the errors that leave the epoch as it was.

## Window partitioner

With `logic_opt.windows` on (off by default), `synth.logic_opt` cuts each job into windows of a fixed estimated cost instead of packing its connected components, runs the windows as small tasks (largest estimated cost first) and splices them in a fixed order. The planner is `crates/sc-synth/src/logic_opt/window.rs`. The partitioner is the crate `metis` 0.2.2 (METIS 5.1, vendored through `metis-sys` 0.3.2), called as a graph bisection on the clique expansion of the nets. The tool owns the recursion above it (each half is a call of its own, and the sets of one level are bisected in parallel) and the expansion.

- **Plan.** The regions of a body (the connected sets of gates between cut points) are found once per body and round, in parallel by blocks of node IDs with a union-find merge in block order. A region above the window cost is cut by recursive bisection; regions within it are packed best fit. Windows that read each other are merged, and a merged window above twice the cost is cut along a topological order of its gates, so every seam edge goes from an earlier chunk to a later one. The windows come consumers first. A second round (`logic_opt.rounds`, default 2, ends early when a round gains less than `logic_opt.round_gain`) contracts the gates within 3 levels of a seam of the round before into one vertex (up to half the window cost) before the bisection, so the old seams lie inside windows.
- **Knobs.** `logic_opt.window_cost` is the target cost of a window (default 20000, in units where a window of 1000 gates costs 1000), `logic_opt.rounds` and `logic_opt.round_gain`.
- **Output at any thread count.** A call of METIS is seeded, so its output is a function of the graph and the seed. Thread count enters only through the order the tool schedules calls, and results are used in window order. METIS keeps its random state in the process (GKlib), so the planner takes one lock around each call; the graph is built outside the lock and every call sets its own seed, so the answer does not depend on the order of the calls.
- **Licence.** `metis` and `metis-sys` are `MIT OR Apache-2.0`; the vendored METIS and GKlib are Apache-2.0. A manifest with `metis` and `mt-kahypar` passes `cargo deny check licenses bans` with `deny.toml`. The licences of the C++ code that `mt-kahypar` vendors (Mt-KaHyPar MIT, oneTBB Apache-2.0, Boost BSL-1.0, growt BSD-2-Clause, WHFC MIT) are outside what cargo-deny sees.
- **Why not `mt-kahypar` 0.2.0.** Its deterministic preset gives the same partition at 1, 4 and 16 threads, but it cuts more on a design (below), takes seconds where METIS takes tens of milliseconds, builds in about 7 minutes cold, does not compile in the `nix develop` shell without `CXXFLAGS="-include cstdint"` (the vendored code lacks the include, so GCC fails on `uint8_t`), and takes its thread count once per process (`initialize`, a `Once`) and its seed as a global.
- **Why not `coupe` 0.1.0.** It has no hypergraph or graph partitioner: its algorithms are geometric (space-filling curves, coordinate and inertial bisection, k-means) and number partitioning, plus move-based improvement of a given partition. A netlist has no coordinates. Last release 2022.
- **Why not a partitioner of our own.** The own multilevel FM bisection is the fallback if no binding gives the same output at every thread count. METIS does, so it is not written.

### Evidence

Input: the Bit IR of `ibex.minimal` after `synth.lower` (`nix develop .#synth`, library `sky130_fd_sc_hd`), the largest module: 8880 `and` and `xor` gates as vertices of weight 1, 8863 nets (a driver and its gate readers, nets of at least two pins) as hyperedges; registers, ports and instance pins are not vertices. Imbalance limit 5 %, seed 42. The cut is the number of nets with pins in more than one block and `km1` the sum of blocks minus one over the nets, both computed by the same code from the partition of each partitioner. `mt-kahypar` runs its deterministic preset (objective `km1`), `metis` runs `METIS_PartGraphKway` on the clique expansion (weight `1000 / (pins - 1)` per pair, nets above 64 pins left out of the graph, still counted in the cut). Each row is 5 runs at 1, 4 and 16 threads for k = 16 and 3 runs at 1 and 16 threads for the others; every run of a row gave the same partition (the same hash of the block vector).

| k | Partitioner | Cut nets | km1 | Imbalance | Time, 1 thread | Time, 16 threads | Same at all thread counts |
|---|---|---|---|---|---|---|---|
| 2 | mt-kahypar, deterministic | 215 | 215 | 3.0 % | 0.3 to 0.5 s | 0.05 s | yes |
| 2 | metis | 41 | 41 | 0.9 % | below 0.01 s | below 0.01 s | yes |
| 16 | mt-kahypar, deterministic | 632 | 1058 | 4.9 % | 1.6 to 3.0 s | 0.3 to 0.5 s | yes |
| 16 | metis | 64 | 637 | 2.3 % | 0.01 to 0.03 s | 0.01 to 0.02 s | yes |
| 64 | mt-kahypar, deterministic | 874 | 1867 | 4.5 % | 3.4 to 21 s | 1.7 to 2.8 s | yes |
| 64 | metis | 259 | 1749 | 1.6 % | 0.04 to 0.10 s | 0.04 to 0.15 s | yes |

- The default (not deterministic) preset of `mt-kahypar` at k = 16 gives different partitions at 4 and 16 threads in every run (cut 282 to 315, `km1` 582 to 674), so it cannot be the base; at 1 thread it repeats (cut 289, `km1` 638).
- The times are wall time on a shared host with a load average of 70 to 150, so they are orders of magnitude, not measurements.
- A second input is 100 copies of that hypergraph with 4000 random two-pin nets between the copies (888 000 vertices). At k = 2 the deterministic preset cuts 1905 nets (imbalance 4.0 %, 22.8 s at 1 thread, 8.6 s at 16) and METIS cuts 5146 (imbalance 0.0 %, 1.3 s at either), the same partition at 1 and 16 threads each. The input is synthetic: a planner first splits a body into regions that do not read each other, and does not partition across them.
- The clique expansion costs the square of a net's pins, which is why nets above a cap are left out of the graph. A cap of 64 is what the spike used; the planner sets it by measurement.
- The spike code is in `.scratch/1116/` (ignored).

### Cost function

The cost of a window of `g` gates (`and` and `xor` nodes) is `g * (g / 1000)^(e - 1)` with `e` = 1.3 (`COST_EXPONENT`), and the unit is 1000 gates (`COST_UNIT_GATES`). It stands for the work of recipe A and of the self-check of one job, is a fixed function of the gate count and is never timed at run time. `window_cost` fixes the largest window by inverting it: 20000 gives windows of about 10000 gates.

Fit: the time of the worker plus the self-check of each job (`worker` and `self_check` spans) against the gates of the job, in log-log, for the jobs of at least 2000 gates of the two designs below (`sky130`, `--buffering off`, 8 threads, runs with the knob on and off; the runs used the exponent 1.5 for their windows; load average 19 to 117 at the starts, so the times are orders of magnitude). Each group alone is linear: 1.0 for the 404 jobs of the windows (2000 to about 10000 gates) and 1.0 for the 42 whole-module jobs (up to 60000 gates). The groups differ in time at 1000 gates (0.06 s and 0.19 s) and were run at different loads, so the pooled exponent of 1.30 is a weak argument. The self-check alone is steeper, 1.5 to 1.7 (one whole-module job spent 25 s in the check and 2 s in the worker), and it is the part that a bigger window makes worse. The value 1.3 sits between the total and the self-check. The worker has a fixed cost of about 0.07 s per job (the process), which dominates below 500 gates.

| Design | `window_cost` | Cells | Area (um2) | Opt wall (s) | Opt CPU (s) |
|---|---|---|---|---|---|
| ibex.full | 20000 | 259491 | 2540100 | 11.2 | 27.1 |
| ibex.full | 5000 | 259053 | 2540067 | 16.4 | 28.0 |
| cvfpu.full | 20000 | 277786 | 1659041 | 22.1 | 55.0 |
| cvfpu.full | 5000 | 281668 | 1671721 | 18.2 | 44.8 |

The default is 20000: ibex.full is within 0.2 % at both values and cvfpu.full is 0.8 % smaller in area at 20000; the wall time is lower at 5000 on cvfpu.full and higher on ibex.full (load 43 at the start of that run). The default has not been tuned beyond these two values.

### Serial parts and their measured share

Measured on ibex.full and cvfpu.full, sky130, 8 threads, `--buffering off`, `window_cost` 20000, load average 13 to 26 at the starts; the share is of the wall time of the `opt` step. The METIS columns are the time under the lock (wait plus call) summed over all calls.

| Design | Opt wall (s) | METIS calls | METIS lock wait + call (s) | Share | Cut jobs (s) | Splice (s) | Share of splice | Samples with at most one busy thread |
|---|---|---|---|---|---|---|---|---|
| ibex.full | 9.4 | 29 | 0.17 | 1.8 % | 0.61 | 2.7 | 29 % | 50 % |
| cvfpu.full | 19.7 | 17 | 0.08 | 0.4 % | 0.47 | 9.8 | 50 % | 59 % |

At `window_cost` 5000 the METIS share is 4.2 % (ibex.full, 117 calls, 0.69 s) and 1.7 % (cvfpu.full, 120 calls, 0.32 s). The union-find merge of the regions is below 0.01 s in every run. The largest single call is 0.03 s (ibex.full, 60720 gates in the biggest set) and 0.01 s (cvfpu.full, 33020 gates). The last column is the share of samples (every 0.1 s, threads in state running, over the process tree of the step) with at most one busy thread; it counts the whole step. The parallel efficiency of the step (CPU time over wall time times 8) is 34 % on ibex.full and 33 % on cvfpu.full; at 1 thread the step takes 27 s (ibex.full) and 66 s (cvfpu.full) of wall time.

- **The first bisection is not the serial part that matters.** The METIS time is 0.4 to 1.8 % of the step at the default and does not follow the size of the design: cvfpu.full has more cells than ibex.full and a smaller METIS share, because the total is set by the gates in regions above the window cost and the size of the biggest one. The time of the calls is proportional to the gates they cut (times the depth of the recursion), so it grows with the design as the parallel work does, and its share of the CPU time is 0.6 % (ibex.full) and 0.2 % (cvfpu.full).
- **The splice costs by the job.** The part of a splice that only reads the Bit IR (the shape checks, the loop check, the old logic of the job and the origins of the new gates) runs in parallel (`prepare_splice`, span `splice_prepare`), in batches of `threads x 4` accepted jobs just ahead of the serial edits, so the prepared state (cone, operands, origins) is held for one batch, not for all jobs. The index needs the nodes of every accepted job before its scan, so a first parallel pass lists them (`tracked_nodes`, a node id per node, in batches too). One scan of the design in 64 parts, taken `threads` parts at a time and merged in part order, collects the readers of the nodes the jobs read and replace into a `UseIndex` (span `splice_index`; design-sized once per round, in parallel, never per job). **Memory bound of the splice:** the index (the tracked nodes of the accepted jobs and their readers), plus `threads x 4` prepared jobs, plus the hits of `threads x 4` scan parts; nothing else grows with the number of jobs except the answers of the jobs that are not spliced yet (each is dropped when its splice is done). The index is the one part that follows the gates of all accepted jobs, a map entry per tracked node (about 40 MiB on cvfpu.full); it is what lets each splice cost by its job. Peak resident set of the `opt` step at 8 threads on the process, knob off, before and after the splice by readers: 256 and 255 MiB (ibex.full), 237 and 279 MiB (cvfpu.full). The batch size does not change the result (`the_splice_batch_size_does_not_change_the_result`: batches of 1, 2, 1000 and the default give the same module). The edits then run one job at a time in job order (`splice_prepared`): they append the new nodes, rewrite the readers of the job's outputs from the index, and kill the job's dead nodes by their counted readers. That serial part costs by the gates of the job and the readers of its outputs, not by the design; `a_splice_touches_only_its_job_and_its_readers` pins it with a counter of slots scanned (zero) and list entries read (equal next to a padded design). It is serial because a job reads what an earlier job changed (a consumer is spliced before its producer, which rewrites the consumer's new gates); the result equals that of `splice_job_lits` on random jobs with origins (`indexed_splice_equals_the_old_splice_on_random_jobs`). If an earlier splice changed something the job reads (a dead input, other operands of its old logic), the job takes the whole-design `splice_job_lits` and the index is scanned again; the `fallbacks` field of the span `splice_all` and of the report counts these, and the batch test asserts 0. The pass still clones the Bit IR once per round, so that an error leaves the original.
- **Other serial parts.** `cut_jobs` plans the modules one after another (each module in parallel inside); it takes 2 to 7 % of the step. The jobs of a round are run in chunks of at least 32 jobs with a join after each chunk, so the end of a chunk waits for its slowest job.

### Measurements, knob off and on

The wall and CPU times in the two tables above come from before the splice by readers and are to be measured again on a quiet host (load below the thread count).

`--buffering full` for ibex.full; for cvfpu.full `--buffering off`, because `synth.check` fails there after the buffer step with the knob off as well as on. Cells, area and the slack at the design period are of the netlist after the flow, the timing is the estimate and the correlate timer of the corpus harness (no wires); WNS is the slack at the design period of the row. Loads at the starts: 20 to 48 (ibex.full), 13 to 29 (cvfpu.full), so CPU times are not comparable to better than tens of percent.

| Design | Knob | Cells | Area (um2) | WNS estimate (ns) | WNS correlate (ns) | Opt wall (s) | Opt CPU (s) | Peak RSS of the flow (MiB) |
|---|---|---|---|---|---|---|---|---|
| ibex.full | off | 325591 | 2897672 | 5.82 | 0.80 | 27.9 | 33.6 | 1293 |
| ibex.full | on, 8 threads | 321535 | 2892261 | 5.85 | -0.51 | 9.1 | 25.6 | 1318 |
| ibex.full | on, 1 thread | 321535 | 2892261 | 5.85 | -0.51 | 27.1 | 23.1 | 1241 |
| cvfpu.full | off | 288025 | 1708417 | 6.58 | -37.07 | 26.3 | 43.2 | 374 |
| cvfpu.full | on, 8 threads | 277786 | 1659041 | 6.88 | -24.95 | 18.4 | 49.3 | 392 |
| cvfpu.full | on, 1 thread | 277786 | 1659041 | 6.88 | -24.95 | 65.8 | 59.5 | 255 |

The netlist (`io.write_verilog` after `map` and `insert_ties`, `--buffering off`) of ibex.full and of cvfpu.full has the same SHA-256 with the knob on at 1, 8 and 16 threads and at 8 threads on the build before the splice by readers; with the knob off it is the same at 8 threads on both builds. The test `windows_run_splice_and_give_the_same_module_at_any_thread_count` checks the module itself.

### Revisit the cost function when

The worker, its recipe or the self-check changes, or a window of the planner's size on a bigger design is timed with its worker and self-check apart from the other jobs at a quiet host (load below the thread count) and the pooled exponent does not stand: then the exponent and the unit are fitted again.

### Revisit the partitioner when

A corpus design larger than `ibex.minimal` shows METIS cutting clearly more nets than the deterministic preset of `mt-kahypar` on the same windows, or the high-fanout nets it leaves out of the graph decide the cuts: then a hypergraph partitioner (the deterministic preset, with its build and thread-pool constraints) or our own multilevel FM on hypergraphs. `metis-sys` fails to build on a target of `deny.toml` (only the host was built). The METIS lock takes more than 5 % of the step at the default cost, or the thread count grows to where 1 % of the CPU time is a limit (above about 100 threads): then the biggest regions are split by connected component first, or by our own bisection with its own random state.

## Four-way multiplexers kept out of the jobs

**Decision.** With `logic_opt.keep_mux` on, the four-way multiplexer shapes of a module that the library has a cell for are left out of the jobs. The mapper then finds the six-input shape and places one four-way cell. The knob is off by default: the rule is that a default is on only when no measured design loses delay, and two of the four designs below do. The loss is the mapper, which does not price the arcs of the cell at a load that agrees with the timer; issue #1210 decides the default again.

**Evidence.** The census of `ibex.minimal` (sky130 HD, 13 ns) found 1,240 four-way multiplexer roots before `synth.logic_opt` and 286 after it (907 and 64 whose interior gates nothing else reads). The mapper placed 586 `mux4_2` before the pass, 64 after it, and the Yosys and ABC reference 597. The recipe merges the multiplexer gates with the logic around them, so the loss is in the pass, not in the cut ranking of the mapper: a cut slot for the shape cannot bring back a shape that is gone.

- **Shape.** A root gate whose function over three leaves is a two-way multiplexer (some leaf selects between a literal of each of the other two), whose two data leaves are gates that are each a two-way multiplexer (cones of at most three gates and three leaves) with the same select. The six leaves are distinct, and no gate of the shape except its root is read from outside it, so no logic is shared or duplicated. The function over the six leaves needs a cell in the usable library (`MatchLib::matches`, any input order and phase). Shapes that overlap give way to the one with the lower root.
- **Cut.** The jobs leave the gates of the shapes out. A gate that a shape reads is an output of its job, and the root is an input of the jobs that read it. The answer of the worker is checked against its job as before, and the shape is untouched.
- **Epochs.** A path that leaves a job through a shape and enters the same job again would make the job read its own output (`BIT0406` at the export). Gates are therefore also grouped by epoch, the most shapes with a job gate upstream on a path to the gate, and a job holds one region and one epoch. A job of an epoch above 0 is named `.e<E>`. Looped groups that span epochs make one job that a path could leave and enter again, and the module then keeps all its gates in the jobs.
- **Cost of keeping.** The data and select logic of a shape is optimised up to the shape and not across it. The scan is a linear read of the module by blocks of gates, in parallel, with a serial choice among overlapping shapes that is as long as the number of shapes.
- **Not kept.** A shape whose interior gates are read elsewhere stays in the jobs and is rebuilt by the worker.

**Measurements** (`bench corpus synth`, sky130 HD, buffering on, one run each with `--set logic_opt.keep_mux=false` and `=true` on the same tree, load average 60 to 250 on a shared host, so wall times are not comparable; `synth.check` passes in every run). The `mux4` count is the instances of a `mux4` cell in the written netlist. WNS is that of the correlate timer, no wires, at the design period; positive is met.

| Design | `mux4` | cells | area (um2) | correlate WNS (ns) |
| --- | --- | --- | --- | --- |
| ibex.minimal, off / on | 64 / 586 | 17,501 / 15,791 | 135,898 / 135,315 | 0.112 / 0.873 |
| cv32e40p, off / on | 1 / 961 | 38,315 / 34,994 | 253,000 / 250,959 | 1.205 / 1.696 |
| ibex.full, off / on | 18,074 / 19,160 | 325,373 / 321,340 | 2,894,495 / 2,892,377 | 0.895 / 0.598 |
| cvfpu.full, off / on | 810 / 1,701 | 293,213 / 296,341 | 1,684,175 / 1,689,166 | 3.806 / 3.698 |

The shapes come back on all four designs (`ibex.minimal` 586 against 597 in the reference). Area falls on three designs and rises by 0.3 % on `cvfpu.full`, where the freeze costs the optimiser the logic across the shapes; the correlate WNS rises on two designs and falls by 0.3 ns on `ibex.full` and 0.1 ns on `cvfpu.full`. The kept shapes are not timed: the mapper does not see that a four-way cell can be slower than two levels of two-way cells on a critical path.

**Revisit when** a shape with a shared interior is common in a design (duplicate the interior or cover with cost), or the delay map loses critical path delay with the shapes kept: then a shape is kept only where the slack of its root allows it, or the delay cover prices the cell by its arrival.

## Sweeping and the gap to the whole design

`ibex.minimal` (sky130), ANDs of the flow's own result counted by `cargo xtask bench aig-stats` (an XOR as three ANDs): with the current script 25,774; with both scripts in one worker run per job, 24,910 (24,921 summed per module); with the sweeping script run on the whole inlined design after recipe A, 23,787. The reference flow's AIG has 23,371.

The design has no datapath region tags, so every module is one job and the window planner is off. The gap between 24,910 and 23,787 is therefore not a window cut inside a module. A job reads only the logic of its module, because the hierarchy is kept to the end of the flow, so the sweep and the don't-care rewriting never see an equivalence or a don't-care that crosses an instance boundary; the whole inlined design does. On the result of the current script, the sweeping script run on the whole AIG of each module gives 24,503 and on the whole inlined design 23,787, so the module boundary alone is worth 716 ANDs (2.9 %). Run inside the job it gives more ANDs than on the module AIG as `aig-stats` writes it; that difference is not isolated.

## The second script and the refusals of its answers

**Decision.** `logic_opt.recipes` defaults to 2. The worker writes the result of the current script to `first.aig` between the two scripts (`write_aiger`), so one run gives two answers: the whole script in `out.aig` and the current script alone in `first.aig`. The file is optional for the runner: a missing, oversized or malformed `first.aig` never fails the job and never changes how `out.aig` is judged; it is reported on its own (`SYN0211`, naming the file and the problem).

Each answer is read, shape-checked and priced. The answers that reach `logic_opt.accept_gain` are self-checked in order of estimated area, the cheaper first (the answer of the whole script wins a tie), and the first one that is proved is spliced. So the job gets the cheaper of the two answers that is proved: an answer of the whole script that is priced higher than the current script alone does not win, and one that is below the gain does not hide the other. The second answer is checked only when the first one is refused. A refusal of the answer of the whole script (`SYN0203`, `SYN0204`, `SYN0205`) is reported with the sizes of the job and the answer and, when the job takes the other answer, with that sentence; a refusal of the answer of the current script alone is `SYN0212`. If no answer is proved, the job keeps its logic. The step reports `answers_refused`, `fell_back` (jobs that took the current script's answer after a refusal), `first_won` (jobs that took it on price), `ands_kept` (the AND gates that the jobs with a refused answer end with) and `ands_lost` (how many fewer AND gates the refused answers had than those jobs ended with, over the answers that were valid AIGER), as output fields and metrics.

**Why this way.** A second worker run with the current script for a refused job would cost the worker twice for the same input, and a result cache that holds one script's answer under the other's key would be wrong. Writing the file in the same run costs a write of the network. The verdict of a key holds both answers' outcome, the context hash already holds the recipe count, and every window with the key gets the same verdict and the same diagnostics at any thread count.

**Evidence.** `bench corpus synth` of the commit, sky130, `--threads 4`, `--buffering off`, `logic_opt.region_cuts` off and `logic_opt.windows` on (the first eight rows) or the default knobs (the last four), one run each. Area, cells and signal pins are of the netlist after `synth.map` with every instance counted; ANDs are the AIG ANDs of the jobs after (an XOR as three); the opt column is the CPU time of the `opt` step. The `recipes` 1 rows of the windows runs and the default runs reproduce the figures of the page before the change.

| Design | View | recipes | ANDs | Area at map (um2) | Cells | Pins | Refused / fell back / first won | Opt CPU (s) |
|---|---|---|---|---|---|---|---|---|
| `ibex.minimal` | per module, windows | 1 | 24754 | 128852 | 16286 | 69581 | 0 / 0 / 0 | 2.6 |
| `ibex.minimal` | per module, windows | 2 | 23604 | 125095 | 15597 | 67330 | 0 / 0 / 1 | 3.5 |
| `ibex.minimal` | flat | 1 | 26220 | 127910 | 17343 | 64494 | 0 / 0 / 0 | 2.1 |
| `ibex.minimal` | flat | 2 | 24099 | 120609 | 15391 | 58414 | 0 / 0 / 0 | 2.8 |
| `cv32e40p.default` | per module, windows | 1 | 41447 | 183368 | 26731 | 104086 | 0 / 0 / 0 | 3.7 |
| `cv32e40p.default` | per module, windows | 2 | 38525 | 171580 | 23617 | 95200 | 0 / 0 / 1 | 4.9 |
| `cv32e40p.default` | flat | 1 | 42513 | 183199 | 27242 | 99402 | 0 / 0 / 0 | 3.4 |
| `cv32e40p.default` | flat | 2 | 39187 | 168363 | 24535 | 89483 | 0 / 0 / 0 | 4.6 |
| `ibex.minimal` | default knobs | 1 | 25188 | 130064 | 16540 | 70614 | 0 / 0 / 0 | 1.9 |
| `ibex.minimal` | default knobs | 2 | 24324 | 127660 | 16208 | 69334 | 0 / 0 / 0 | 2.2 |
| `cv32e40p.default` | default knobs | 1 | 41762 | 184028 | 26794 | 104478 | 0 / 0 / 0 | 2.3 |
| `cv32e40p.default` | default knobs | 2 | 39865 | 175709 | 24693 | 98856 | 0 / 0 / 1 | 3.0 |

Area at the map falls by 2.9 %, 5.7 %, 6.4 % and 8.1 % in the windows runs and by 1.8 % and 4.5 % at the default knobs, against the current script alone. At the default knobs (every module one job, region cuts on, windows off) the gain is smaller than with windows. In three of the twelve runs one job took the current script's answer on price (`ibex.minimal` and `cv32e40p.default` per module with windows, `cv32e40p.default` at the default knobs): the answer of the whole script was priced higher than the first. The default flow, with its buffering, at the design period (the written netlist is timed by the correlate timer without wires; the path is the period less the setup slack): `ibex.minimal` slack 1.35 ns with recipes 1 and 0.99 ns with 2 (path 11.65 and 12.01 ns), `cv32e40p.default` 2.71 and 1.49 ns (path 11.29 and 12.51 ns). The path grows by 3 % and 11 %: area falls, timing is not helped. Reported, not a gate.

Ablation of the fallback, windows on, per module and flat on `cv32e40p.default`, with the self-check budget of 1000 conflicts: with no fallback a refused job keeps its unoptimised logic and the area is 172462 um2 and 182339 um2 (43993 ANDs); with the fallback 171841 um2 and 169295 um2.

**The self-check budget.** The budget of the self-check of an answer is its own knob, `logic_opt.conflicts`, default 3000 conflicts for each call of the solver (the budget of the map and check queries, `sat.inproc_conflicts`, stays 1000). The default is a measurement: at 1000 conflicts four jobs of `cv32e40p.default` are refused (`SYN0205`), all multiplier-like cones of 3600 to 7400 AND nodes whose answers are 2 to 18 % smaller:

| Run | Job | ANDs of the job | ANDs of the answer |
|---|---|---|---|
| per module | `cv32e40p_mult/rest` (window 1) | 3795 | 3611 |
| per module | `cv32e40p_mult/rest` (window 2) | 3686 | 3595 |
| flat | `cv32e40p_core/rest.g4` | 7371 | 6039 |
| flat | `cv32e40p_core/rest.g1` | 6264 | 6099 |

At 1500 and 2000 conflicts the flat view has no refusal, the per-module view still refuses the multiplier windows; from 3000 conflicts there is none, and from 3000 to 1000000 the netlists are identical at the same CPU. So the multiplier windows need between 2000 and 3000 conflicts for a call and the core windows between 1000 and 1500: the need follows the function (a multiplier cone against its restructured form), not the size of the job, since the smaller windows needed the larger budget. The budget of 1000 is the largest grid budget whose step still answers at least 0.3 more queries per 1000 conflicts, measured on the queries of the map and the check ([SAT solving](/design/platform/sat-solving/)), not on these miters. Area at the map with the budget of 1000 and of 3000 (fallback in both, windows on): `cv32e40p.default` per module 171841 and 171580 um2 (-0.15 %), flat 169295 and 168363 um2 (-0.55 %). The test `the_self_check_budget_is_the_option_of_the_run` shows that a hard miter is refused at one conflict and proved at a larger budget.

**What would change this.** A design where a job needs more than 3000 conflicts for an answer that a larger budget would prove and that gains area (`ands_lost` in the step output says how much), or a design where the check at 3000 conflicts costs more time than the gain is worth: then the budget is set from a measurement on more designs, or from the size of the cone. If the second script does not pay on timing on more designs (the path grows by 3 % and 11 % here), the default goes back to 1.

## Flat view (`hier.mode = flat`)

**Decision.** With `hier.mode = flat` the step `synth.inline` (after `synth.remove_unread`, before `synth.logic_opt`) replaces the Bit IR by one module: the top with every instance copied into it. Every later step then sees one body: the window planner above cuts across the former module boundaries and the mapper covers one module. The default stays `keep`, under which the step copies nothing and reports `inlined = false`. `hier.mode = flat` needs `logic_opt.windows`: without it one job would be the size of the design (`SYN1010`). The gap to the whole design that the section "Sweeping and the gap to the whole design" measures is what this view lets the jobs see.

**The copy.** It is the function `sc_bit::flat::inline_all`: one node, register, cell and fixed cell per occurrence, no instance; the name of a register or fixed cell is the instance path, a `/` and its name in its module. Origins and datapath region tags are not carried, so the copy has no region and `logic_opt.region_cuts` has nothing to cut by. `synth.check` inlines the lowered frozen design with the same function (after the constant propagation and its check), so both sides are the same copy and the registers pair by flat name.

**What it refuses**, each with its own code and no silent default: no single top (`SYN1002`), a keep boundary below the top (`SYN1003`), a tri-state port in a module of the tree (`SYN1004`), an instance or cell whose pin counts do not match (`SYN1005`), an input that no port binds or a node with no copy (`SYN1006`), two registers or two fixed cells with one flat name, for example a `/` inside an escaped name that equals a path (`SYN1007`), a cell without outputs (`SYN1008`) and a loop through logic that no instance breaks (`SYN1009`). The copy goes through the verifier (`SYN0001`).

**Evidence.** A reference evaluator that follows the instances (no copy) is compared with the flat copy over 12 cycles of 64 fixed-seed patterns on a three-level hand design with shared modules and registers at each level (`flat_refusal_tests`). One leaf flop has an enable, an asynchronous set to 1 and a synchronous reset to 0, and the evaluator models hold, synchronous and asynchronous control in their priority. Mutations of the copy fail it: one input of a copied instance rewired to constant false, and the asynchronous and synchronous control columns of a copied flop swapped; the same swap made in `flat.rs` fails the behaviour test. A hierarchy with two bindings swapped is told from the reference too, which shows that the evaluator sees a binding. Each refusal has a test that asserts its code and message. `synth.check` uses the same copy on both sides, so it does not test the copy; the evaluator does.

**Sanity check, as measured.** `bench corpus synth` on `ibex.minimal` and `cv32e40p.default` (sky130, `--threads 4`, `logic_opt.recipes` 1, `logic_opt.region_cuts` off on every run because the copy drops region tags, load average 20 to 80 on a shared host: area, cells and paths are deterministic, CPU and memory are not compared). Per module with `logic_opt.windows` off (the default), per module with windows on, and flat (`hier.mode = flat`, which needs windows). Area, cells and signal pins are of the netlist after `synth.map` with every module instance counted; the path is the longest setup path of the correlate timer, WNS is at the design period; the last columns are the written netlist after the delay map, the buffers and the ties, and the buffers added by the repair.

| Design | Flow | Area at map (um2) | Cells | Signal pins | Path (ns) | WNS (ns) | Final area (um2) | Final cells | Buffers |
|---|---|---|---|---|---|---|---|---|---|
| `ibex.minimal` | per module | 130063 | 16540 | 70614 | 11.53 | 1.35 | 134742 | 17682 | 212 |
| `ibex.minimal` | per module, windows | 128852 | 16286 | 69581 | 11.08 | 1.78 | 133851 | 17214 | 213 |
| `ibex.minimal` | flat | 127910 | 17343 | 64494 | 12.17 | 0.47 | 139878 | 19148 | 199 |
| `cv32e40p.default` | per module | 184028 | 26794 | 104478 | 11.21 | 2.71 | 189450 | 28062 | 268 |
| `cv32e40p.default` | per module, windows | 183368 | 26731 | 104086 | 10.65 | 3.26 | 188312 | 27884 | 267 |
| `cv32e40p.default` | flat | 183199 | 27242 | 99402 | 11.81 | 2.06 | 201563 | 29749 | 270 |

Windows alone do not inflate: they lower area, cells and path on both designs. Flat has the lowest area at the map and the fewest pins, but more cells than either per-module run (4.9 % and 1.7 % over the default, 6.5 % and 1.9 % over windows), a longer path (5.5 % and 5.3 % over the default), and a larger written netlist (3.8 % and 6.4 % in area, 8.3 % and 6.0 % in cells over the default; 4.5 % and 7.0 % in area over windows). The flat body has more logic levels (83 and 80 against 50 and 55) and about twice the largest fanout. The cause is not found here. Single runs. The metric of cells with no reader is not in the base of these runs.

**What would change this.** A measurement that finds the cause of the extra cells and the longer path after the map and removes it, or a result on more designs that shows flat at or below per-module with windows on cells, path and written area. If flat stays above that result, the flat view is not worth its cost.

**Serial and design-sized parts.** The copy is serial, and its new value, the sets of flat names (one string per register and fixed cell) and the placeholders of instances on a loop grow with the flat design. A map per occurrence is sized by the nodes of its module and freed when the occurrence is done. A design of millions of gates is held by one thread, so the default stays `keep`.

## Revisit when

A measurement on a larger design shows that the XOR gates lost in the answers cost area after mapping, or that the mapper cannot find them again: then a rewriting engine that keeps XOR nodes, or a post-pass that rebuilds `xor` nodes from the shapes, is worth its cost. The first or second script is changed after it has been measured against the mapped result. A design has so many jobs that one process each costs more than the optimisation gains: then a job holds several modules or regions. Sequential optimisation is added.
