---
title: Logic optimisation
description: How synth.logic_opt cuts the Bit IR into jobs, runs them through the ABC worker, checks every answer and splices the ones that are smaller.
---

## Decision

`synth.logic_opt` optimises the logic between the cut points of the Bit IR with ABC, a separate process. The tool cuts each module into jobs, sends each job as an AIGER file, treats the answer as hostile input, proves it equal to the job with its own SAT-based check, and splices it in only when it is smaller by the estimated area.

- **Why ABC, out of process.** Rewriting, refactoring, balancing and resubstitution on AIGs are published and implemented in ABC [@mishchenko06; @mishchenko06b]. A worker process keeps ABC's code out of the tool, as for the elaboration worker, and the pinned binary makes the result reproducible. ABC is not linked.
- **The worker.** `abc` is `yosys-abc`, the ABC that the Yosys 0.70 package carries (commit `6c5104934c90eb3cdef9ea063318f7588908a185` of `YosysHQ/abc`, University of California licence in `THIRD_PARTY.md`). The manifest `nix/sc-workers.nix` lists it with the version `yosys-0.70` and the blake3 digest of the binary, next to `slang`. The tool does not sandbox it: it runs with a cleared environment, in its own process group and in the job directory, like every worker, but ABC cannot deny itself file access as the slang worker does.
- **The command line.** The exchange runs `yosys-abc -q "read_aiger in.aig; <recipe>; write_aiger out.aig"`, the form for commands run quietly in `yosys-abc --help` of the pinned package. ABC exits with code 0 when a command fails, so a failed recipe shows as a missing `out.aig`, and the job fails with `SYN0201`.
- **Recipe A.** The only recipe: `strash; balance; rewrite; refactor; balance; rewrite; rewrite -z; balance; refactor -z; rewrite -z; balance; resub -K 6 -N 2`. The first ten commands after `strash` are the script `resyn2` of ABC, which interleaves rewriting, refactoring and balancing and allows zero-cost replacements late in the script [@mishchenko06]. `resub` is the resubstitution on windows of [@mishchenko06b], with 6 cut leaves and at most 2 added nodes. The recipe has no SAT-based command, so no conflict budget goes to the worker. The knob `logic_opt.recipes` is 1 (this recipe) or 0 (nothing runs); its provenance is `proposed`, it has not been tuned.
- **One worker, one recipe.** `logic_opt.recipes` has the range 0 to 1: 0 runs nothing, 1 runs recipe A. `abc` is the only worker; mockturtle is not a worker.
- **XOR in the AIG.** The Bit IR keeps an XOR as a node. ABC works on an AIG, where an XOR is three ANDs, so the export writes each `xor` as three ANDs and the answer comes back as ANDs only. The splice builds `and` nodes, so the Bit IR after the pass holds no `xor` node in a job it changed. An XOR gate is found again by its shape: an AND of the complements of two ANDs over complementary operand pairs, as in `a ^ b = !(!(a & !b) & !(!a & b))` and in the form `(a | b) & !(a & b)`. The area estimate and the counts below use that shape, and the mapper finds the function from the cut. A child of the shape that something else reads, such as the `a & b` of a half adder that is also the carry, stays an AND.

```mermaid
flowchart TD
  ir["Bit IR module"] --> cut["Cut into jobs: regions and the rest"]
  cut --> exp["Export each job as AIGER"]
  exp --> abc["abc worker: recipe A"]
  abc --> rd["Read the answer"]
  rd --> shp{"Valid, same shape?"}
  shp -->|"no"| bad["Refuse: SYN0203"]
  shp -->|"yes"| est{"Area smaller by accept_gain?"}
  est -->|"no"| keep["Keep the logic: SYN0202"]
  est -->|"yes"| chk{"Proved equal?"}
  chk -->|"no"| ref["Refuse: SYN0204 or SYN0205"]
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
4. **Self-check.** The exported job and the answer are made into two scratch modules, with the ports named by position, and `sc_check::check_comb_stop` compares them with `id_key`: simulation on random patterns first, then SAT, with `sat.inproc_conflicts` conflicts for each call. The sweep is the complete one of `synth.map` and `synth.check` without escalation: an answer node that is refuted against the representative of its class is asked against the next members (`MEMBER_TRIES`), and the job is reduced first (equal gates of one class merged, then answer nodes matched by their function over merged points), so that cones built on equal job nodes close. An output that differs refuses the job with a counterexample (`SYN0204`, not `CHK0001`: the pass did nothing wrong, the worker did). An output that the solver cannot decide within the budget also refuses it (`SYN0205`). Because one open output refuses the job, the check stops at the first one (`sc_check::check_comb_stop`): the outputs after it are not asked, and the message says how many outputs were asked (a difference that simulation shows on an output not asked is still reported as `SYN0204`). The stop only turns work into a refusal; an answer is accepted only when every output was asked and proved. A proof is needed; an answer that is merely not refuted is not used. It runs only for an answer that reaches the gain.

A refused job keeps its logic and the run goes on with the other jobs. A worker that cannot run a job is an error, and the design is as it was. After the splices the Bit IR is verified (`SYN0001`).

## Determinism

Jobs run in parallel (`sc_kernel::try_map`), largest first (by gate count, then job order) in chunks, so that the big jobs do not start last; each in a job directory of its own, and their results are used in job order: the diagnostics, the metrics and the splices. The patterns of the self-check come from the run seed and the job index. The splices go to a copy of the Bit IR, which replaces the original only when all of them succeeded. A test runs the pass at 1, 2 and 8 threads and gets the same Bit IR, names and counts.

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
  - the exchange: `request_has_the_command_line_of_the_pinned_package`, `a_failed_exit_is_syn0201_with_the_output_of_the_worker`;
  - the estimate: `census_counts_an_xor_as_one_gate`, `census_keeps_a_shared_child_as_an_and`, `a_library_without_xor_cannot_price_a_job`;
  - ordering: `a_diamond_of_regions_is_spliced_in_order`, `a_loop_job_and_a_region_below_it_are_spliced` and `every_job_of_a_random_module_exports_and_splices_in_order` (200 random modules, jobs spliced as exported, result equal to the input);
  - the pass: `identity_job_is_syn0202`, `a_smaller_equal_answer_is_spliced`, `a_gain_below_the_threshold_keeps_the_logic`, `an_answer_below_the_gain_is_not_self_checked` (a wrong or hard answer below the gain is `SYN0202`), `a_differing_answer_that_clears_the_threshold_is_refused`, `a_gain_exactly_at_the_threshold_is_accepted`, `jobs_that_read_each_other_are_spliced_in_order`, `jobs_of_every_module_are_run`, `recipes_zero_runs_nothing`, `logic_opt_is_deterministic`;
  - hostile answers: `hostile_worker_answers` (an extra input and bytes that are not AIGER, `SYN0203`), `a_refused_job_does_not_stop_the_others`, `wrong_function_is_refused` (`SYN0204`, two swapped outputs) and `undecided_is_refused` (`SYN0205`, a 6-bit multiplier built two ways at a budget of one conflict), both at a threshold below zero so that the answer reaches the self-check with `the_hard_answer_is_the_same_function` (the same fake at 3 bits is decided and accepted or kept, never refused), `a_worker_that_fails_is_syn0201`, `a_missing_worker_passes_through`, `a_cancelled_run_is_not_a_worker_failure`. Turning the self-check off makes the hostile-answer tests fail.
  - complete sweep: `local_matching_closes_an_answer_that_is_the_job` (a chain of wide ANDs, answer equal to the job, at one conflict) and `equal_nodes_of_the_job_are_merged_before_the_answer_is_asked` (a job with two equal multipliers, an answer with one). The member search is tested in `sc-check` (`a_node_refuted_against_the_representative_is_asked_against_the_next_members`).
- `crates/sc-app/tests/it/synth_logic_opt.rs` runs the command: the contract row, the registered knobs, the Bit IR it commits and its counts, and the errors that leave the epoch as it was.

## Revisit when

A measurement on a larger design shows that the XOR gates lost in the answers cost area after mapping, or that the mapper cannot find them again: then a rewriting engine that keeps XOR nodes, or a post-pass that rebuilds `xor` nodes from the shapes, is worth its cost. Recipe A is changed or a second recipe is added after it has been measured against the mapped result. A design has so many jobs that one process each costs more than the optimisation gains: then a job holds several modules or regions. Sequential optimisation is added.
