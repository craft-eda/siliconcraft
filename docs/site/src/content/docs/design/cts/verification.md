---
title: CTS verification
description: External verdicts, benchmarks, gates per stage and the tests of clock tree synthesis.
---

## Decision

Our skew numbers and checks are self-checks. The verdict for a gate comes from external tools, as for equivalence and routing. Nothing of it is built yet; this page is the design the gates follow.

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
| Propagated latency, skew, setup and hold slack on our wires | OpenSTA at the pinned commit, reading our Verilog, our SPEF and the SDC with all clocks propagated | The harness of the timing correlation |
| The same with independent wires | OpenROAD on our placed DEF with its own placement parasitics | Independent tree RC |
| Baseline | OpenROAD clock tree synthesis on our pre-CTS placed DEF, then legalisation and the same reports | A published open tool on the same placement |
| Placement legality after CTS | The OpenROAD placement checker | Independent of `place.check` |
| Netlist function | The equivalence gate on the netlists before and after CTS | Buffers on clock nets are proved, not assumed |
| Delay model, optional | ngspice with the sky130 models on the extracted tree of one clock | Independent of NLDM for skew |
| ISPD 2009 and 2010 scoring | The contest evaluator if found, else an `xtask` evaluator from the published definitions | Defines the published numbers [@ispd09cts; @ispd10cts] |

Tools run through `cargo xtask` only, never linked. Command names and options of each tool are verified at the pinned version and recorded here.

**Decision: external verdicts.** Evidence: an independent timer and extractor catch errors that our own skew numbers would hide. Revisit when: packaging blocks a tool.

**Decision: the ISPD contest evaluator.** The contest pages are offline. An archived copy of the benchmarks and the evaluator is used if one turns up. With benchmarks only, an `xtask` evaluator from the published definitions with ngspice, cross-checked on a small case, is the verdict. This does not block the sky130 gates. Revisit when: an archived evaluator turns up.

## Benchmarks

| Set | Use |
|---|---|
| sky130 `ibex-small`, the PULP corpus designs and the largest pinned design, placed and legalised by us | All stages on a real PDK |
| The same designs with OpenROAD's tree | Timer correlation in propagated mode; the baseline of the build and refine gates |
| ISPD 2009 and 2010 CTS contests [@ispd09cts; @ispd10cts] | Build and refine against published results [@contango10; @lkm10; @shih10]; the DME against level-clustering builder experiment |
| Synthetic designs with 0.5 and 2 million sinks | Run time and memory targets; no quality gate |

## Gates per stage

- **Timer readiness.** On `ibex-small` and two corpus designs with OpenROAD's tree: per-sink propagated latency within 1 ps of OpenSTA on the same parasitics and Spearman's rho of at least 0.9 on endpoint slacks; the same with OpenROAD's own extraction within the existing wire-model limits; design-rule check counts equal to OpenSTA's on the same SPEF; an incremental clock edit gives bit-identical values to a full update.
- **Estimate.** Per-sink latency of `cts.estimate` correlates with `cts.build` plus propagated timing (rank correlation and median error recorded); pre-CTS WNS with annotations is closer to post-CTS WNS than with ideal clocks.
- **Build.** On the sky130 set, by OpenSTA on our SPEF and by OpenROAD's extraction: global skew per clock no worse than OpenROAD's tree on the same placement plus a margin set at the gate review; latency within 10 % of the baseline; clock buffer area and clock wirelength within 10 % (geometric mean); no clock slew or capacitance violations; legal placement by both checkers; setup and hold WNS and TNS no worse than with OpenROAD's tree beyond the margin; equivalence proved; bit-identical at 1, 8 and 16 threads and on resume.
- **Refine.** Skew after refinement at least as good as after the build on every pinned design, on built and adopted trees; ISPD 2010 within the published range of the contest finalists when an evaluator exists.
- **Useful skew and hold.** Setup WNS and TNS gain over the zero-skew tree recorded; no hold violations after hold repair; the default scheduler's targets equal the LP scheduler's optimum of the worst slack on small designs.
- **Gates and power.** Clock switched capacitance lower than the build at equal skew and enable slack, on a gated design.

## Tests

- Hand-made trees: the zero-skew tapping point of two sinks against the formula [@tsay93]; a case that needs a detour; merging segments of four sinks; a gate with an offset.
- Property tests with a fixed seed: every sink reached exactly once; Elmore skew 0 within float rounding for zero-skew builds; slew limits met by the characterised model; equal results at 1 and N threads; checkpoint and resume equal; `cts.remove` restores a netlist equal to the one before CTS; `cts.adopt` of a built tree gives the same `ctree` roles and topology; a `ctree` hook after a resize, insert or remove leaves the record equal to a fresh `cts.adopt`.
- Characterisation against the timer's own delay of one buffer driving a wire.
- One timer test per requirement with a coded expectation, such as a propagated latency through two buffers equal to the sum of their arc and wire delays.
