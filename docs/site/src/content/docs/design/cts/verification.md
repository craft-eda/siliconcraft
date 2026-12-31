---
title: CTS verification
description: External verdicts, benchmarks, gates per stage and the tests of clock tree synthesis.
---

## Decision

Our skew numbers and checks are self-checks. The verdict for a gate comes from external tools, as for equivalence and routing. The comparison of a built tree with the reference tree on the same placement is two rows of the same metrics (below); the gates are the design the code follows.

```mermaid
flowchart TD
  ct["Design after CTS"] --> sta["OpenSTA: propagated timing on our SPEF"]
  ct --> orx["OpenROAD: own extraction, same reports"]
  pre["Design before CTS"] --> base["OpenROAD CTS: baseline tree"]
  ct --> chk["OpenROAD placement check"]
  ct --> eq["Equivalence gate"]
  sta --> gate["CI gate"]
  orx --> gate
  base --> gate
  chk --> gate
  eq --> gate
  own["cts.report, timing.clock_skew"] -.->|"self-check, compared"| gate
```

## External verdicts

| Check | Tool | Why |
|---|---|---|
| Propagated latency, skew, setup and hold slack on our wires | OpenSTA at the pinned commit, reading our Verilog, our SPEF and the SDC with all clocks propagated (`report_clock_latency`, `report_clock_skew`, endpoint slacks) | The harness of the timing correlation |
| Design-rule check counts | OpenSTA `report_check_types -max_slew -max_capacitance -max_fanout` on the same SPEF | Our `timing.drc` counts are self-checks |
| Useful-skew schedule | OpenSTA in ideal mode with the schedule as SDC pin latencies (base latency plus `Offset`), with the hold-margin check | Our WNS, TNS and hold floor of the schedule are self-checks |
| The same with independent wires | OpenROAD on our placed DEF with its own placement parasitics | Independent tree RC |
| Baseline | OpenROAD clock tree synthesis on our pre-CTS placed DEF, then legalisation and the same reports | A published open tool on the same placement |
| Placement legality after CTS | The OpenROAD placement checker | Independent of `place.check` |
| Netlist function | The equivalence gate on the netlists before and after CTS | Buffers on clock nets are proved, not assumed |
| Delay model, optional | ngspice with the sky130 models on the extracted tree of one clock | Independent of NLDM for skew |
| ISPD 2009 and 2010 scoring | The contest evaluator if found, else an `xtask` evaluator from the published definitions | Defines the published numbers [@ispd09cts; @ispd10cts] |

Tools run through `cargo xtask` only, never linked. Command names and options of each tool are verified at the pinned version and recorded here.

**Tree against the reference tree.** `cargo xtask bench corpus pnr --flow orfs --from cts --from-dir <our run folder>` starts ORFS from the placed DEF of our run and runs its clock tree synthesis (target `orfs-from-sc-<kit>`). The row of ORFS has two judged outputs from the one judge in one process: `clock_tree` for the stage `4_1_cts`, run with `SKIP_CTS_REPAIR_TIMING` (no `repair_timing_helper`, the setup and hold repair after the tree), and `ours_clock_tree` for our design right after `cts_refine` (`post-cts.def`), before our repairs. Both trees are timed by the same code on a written DEF, with the same constraint text, and neither has had a repair. The keys (`clock_tree.*` and `ours_clock_tree.*` in `bench/metrics.toml`) have the latency per clock (minimum, median, maximum), the setup skew, the worst slew, and the number and area of the clock buffers. The run needs `nix develop .#ref`.

The reference legaliser moves many cells of a placement of ours, so the sky130 numbers on [Tree building](/design/cts/tree-building/) use the placement of the flow scripts.

**Decision: external verdicts.** Evidence: an independent timer and extractor catch errors that our own skew numbers would hide. Revisit when: packaging blocks a tool.

**Decision: the ISPD contest evaluator.** The contest pages are offline. An archived copy of the benchmarks and the evaluator is used if one turns up. With benchmarks only, an `xtask` evaluator from the published definitions with ngspice, cross-checked on a small case, is the verdict. This does not block the sky130 gates. Revisit when: an archived evaluator turns up.

## Benchmarks

| Set | Use |
|---|---|
| sky130 `ibex.minimal`, the other corpus variants and the largest corpus variant, placed and legalised by us | All stages on a real PDK |
| The same designs with OpenROAD's tree | Timer correlation in propagated mode; the baseline of the build and refine gates |
| ISPD 2009 and 2010 CTS contests [@ispd09cts; @ispd10cts] | Build and refine against published results [@contango10; @lkm10; @shih10]; the DME against level-clustering builder experiment |
| Synthetic designs with 0.5 and 2 million sinks | Run time and memory targets; no quality gate |

## Gates per stage

- **Timer readiness and schedule.** On `ibex.minimal` and two other corpus variants with OpenROAD's tree (`bench timing-correlate`, which reads per-sink latency; the rows of `bench corpus pnr --flow orfs --from cts` carry per-clock figures only), at the OpenSTA CPPR setting that experiment X5 fixes:
  - per-sink propagated latency within 1 ps of OpenSTA on our SPEF, and Spearman's rho of at least 0.9 on setup and hold endpoint slacks; the same with OpenROAD's own extraction within the existing wire-model limits. The 1 ps limit needs driver slew parity with OpenSTA; until the timer has it, the latency gate is Spearman's rho of at least 0.9 on per-sink latencies with the median error recorded;
  - design-rule check counts equal to OpenSTA's on the same SPEF;
  - every incremental clock edit kind gives bit-identical values to a full update (`timing.check_full`), and `rebuilds_clock_network` stays 0 on a refine-like edit trace;
  - `cts.schedule` on `ibex.minimal` and one other corpus variant: its latencies (base latency plus `Offset`) written as SDC `set_clock_latency` per pin and timed by OpenSTA in ideal mode give our WNS and TNS within the correlation limits, and every hold slack under OpenSTA is at least `cts.skew.hold_margin`; the setup WNS and TNS gain over ideal zero skew is recorded; `mean_cycle` reaches the LP optimum of the worst setup slack on small designs (self-check);
  - the same values at 1, 8 and 16 threads and after checkpoint and resume;
  - propagated full update and `cts.schedule` on `mempool.minpool` and on a synthetic 2 million sink design, time and memory recorded as targets, not gates (D13).
- **Trial tree.** The value `cts.annotate` stores at a gate is compared with the arrival at the gate, less the register median, that the timer gives on the tree of `cts.build` with propagated clocks (median, 90th percentile and largest error, in [Trial trees](/design/cts/tree-building/#trial-trees)); pre-CTS WNS with annotations is closer to post-CTS WNS than with ideal clocks.
- **Build.** On the sky130 set, by OpenSTA on our SPEF and by OpenROAD's extraction: global skew per clock no worse than OpenROAD's tree on the same placement plus a margin set at the gate review; latency within 10 % of the baseline; clock buffer area and clock wirelength within 10 % (geometric mean); no clock slew or capacitance violations; legal placement by both checkers; setup and hold WNS and TNS no worse than with OpenROAD's tree beyond the margin; equivalence proved; bit-identical at 1, 8 and 16 threads and on resume.
- **Refine.** Skew after refinement at least as good as after the build on every corpus variant that runs the placed flow, on built and adopted trees; ISPD 2010 within the published range of the contest finalists when an evaluator exists.
- **Useful skew and hold.** Setup WNS and TNS gain of the tree built to the schedule over the zero-skew tree recorded; no hold violations after hold repair.
- **Gates and power.** Clock switched capacitance lower than the build at equal skew and enable slack, on a gated design.

## Tests

- Hand-made trees: the zero-skew tapping point of two sinks against the formula [@tsay93]; a case that needs a detour; merging segments of four sinks; a gate with an offset.
- Property tests with a fixed seed: every sink reached exactly once; Elmore skew 0 within float rounding for zero-skew builds; slew limits met by the characterised model; equal results at 1 and N threads; checkpoint and resume equal; `cts.remove` restores a netlist equal to the one before CTS; `cts.adopt` of a built tree gives the same `ctree` roles and topology; a `ctree` hook after a resize, insert or remove leaves the record equal to a fresh `cts.adopt`.
- Characterisation against the timer's own delay of one buffer driving a wire.
- One timer test per requirement with a coded expectation: a propagated latency through two buffers equal to the sum of their arc and wire delays; a propagated clock replaces the network latency and keeps the source latency; a generated clock through a divider takes the master's propagated delay; each annotation precedence rule; `Absolute` plus `Offset` with no double count after `cts.annotate` of a tree built to offsets; an annotated pin equal to the same SDC pin latency; the enable of a clock gate reads the propagated gate arrival; clock slew changes the clock-to-output delay as the table says; a resize of a clock buffer changes the arrivals of its siblings.
- Timer property tests with a fixed seed: random clock edits (insert, remove, resize and move of clock buffers and inverters) equal a full update after each; 1, 8 and 16 threads equal; checkpoint and resume equal; the top-K distinct-start lists equal brute-force enumeration on small graphs, ties included.
- Scheduler property tests with a fixed seed: `mean_cycle` equals `lp` on random small register graphs; a hold-only negative cycle gives the coded diagnostic and the fixed-node response.
- Mutations, each failing a named test: drop the slew at clock pins; drop the generated-clock master delay; skip the sibling update on resize; drop the distinct-start check in the K lists; skip the timer's check at the end of `cts.schedule`.
