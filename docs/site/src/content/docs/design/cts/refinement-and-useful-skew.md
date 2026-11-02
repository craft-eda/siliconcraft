---
title: Refinement and useful skew
description: The tuning passes, the cost model, the skew scheduler, hold repair and clock gates.
---

## Decision

`cts.refine` tunes a tree against the real timer in propagated mode by a fixed sequence of published tuning passes [@contango10; @lkm10]. A pass is kept only when the cost model `CtsCost` does not grow. Useful skew is scheduled before the tree is built [@held03]: `cts.schedule` writes target latencies, `cts.build` builds to them and `cts.refine` tunes to them. Nothing of it is built yet; this page is the design the code follows.

```mermaid
flowchart TD
  sch["cts.schedule on ideal clocks"] -->|"target latencies"| ann["Latency annotation table"]
  ann -->|"sink offsets"| bld["cts.build"]
  bld --> ref["cts.refine"]
  adp["cts.adopt"] --> ref
  ann -->|"targets"| ref
  ref --> p1["Buffer sizing, top down"]
  p1 --> p2["Wire detour on fast branches"]
  p2 --> p3["Buffer relocation"]
  p3 --> p4["Delay buffers on early leaves"]
  p4 --> cost{"CtsCost not worse?"}
  cost -->|"yes"| keep["Keep, record best state"]
  cost -->|"no"| undo["Undo the pass"]
  keep --> opt["opt.*: hold repair, concurrent clock and data"]
```

## Refinement

`cts.refine` runs on a tree built by `cts.build` or adopted by `cts.adopt`. Measured sink latencies from the timer drive the passes in the published tuning order [@contango10; @lkm10]:

1. Buffer sizing, top down, to cut latency and fix slew.
2. Wire detour (snaking) on the fastest branches.
3. Buffer relocation along the parent wire; each new point goes through the nearest-legal-site query.
4. Delay buffers (`cts.delay_cells`) on early leaves where detour is not enough.

Each pass is a set of independent moves on one tree level. Moves are evaluated in parallel against the timer's values at the start of the pass and committed in node order; moves of one pass touch disjoint subtrees, so the result is the same at any thread count. Each pass costs one incremental timer update of the clock network and the affected endpoints. Refinement stops at the skew target, at `cts.refine.iterations`, or after `cts.refine.patience` passes without gain, and restores the best state seen.

**The cost model.** Acceptance comes from `CtsCost`, not from a fixed rule. The default cost is the worst skew of each group against its targets: zero skew, or the schedule when one exists. A slack cost with a skew bound is a second implementation. Wire, buffer area and switched capacitance are terms the cost can weigh. All delays are per-scenario vectors; with several scenarios the cost is the worst over them.

**Decision: published tuning order, cost-model acceptance.** Evidence: the order is that of the ISPD 2010 winner and its low-power follow-up [@contango10; @lkm10]; a pluggable cost keeps slack- and power-driven tuning open. Revisit when: another order or cost measures better on the pinned designs.

## Useful skew

**Schedule, then build.** `cts.schedule` needs only constraints and a placement. It times with ideal clocks, computes a target latency per sink and writes the targets into the timer's latency annotation table, where pre-CTS timing and optimisation see them as pin latencies. `cts.build` reads them as sink offsets and builds to them; the builders merge with offsets, which is the UST/DME form [@tsao02]. `cts.refine` then tunes to the targets instead of to zero skew [@ewetz17]. There is no separate useful-skew tuner. This is the order of Held et al. [@held03].

**The scheduler trait.** `SkewScheduler` takes:

- the register graph with, per timed pair (launch sink, capture sink), the setup and hold slack at the current latencies;
- per sink an earliest and a latest latency bound, which need not be symmetric (default plus and minus `cts.skew.max_offset`);
- a list of piecewise-linear cost terms with weights: timing, skew sum, buffer count, power.

It returns a target latency per sink. All delays are per-scenario vectors. The determinism contract is stated on the trait: the same targets at any thread count.

| Implementation | Method | Role |
|---|---|---|
| `mean_cycle` | Maximise the worst setup slack subject to hold slack at least `cts.skew.hold_margin`, as a minimum mean cycle and parametric shortest path problem on the constraint graph [@albrecht99; @held03]; graph form [@deokar94] | Default |
| `lp` | The linear program of the same problem with the cost terms [@fishburn90], solved by `good_lp` with the pure-Rust `microlp`, or by an out-of-process solver as a worker process | Experimental implementation; the test oracle on small designs |
| Sweep | Fast scheduling on a sparse graph [@ewetz15] | Second graph method |
| Robust | Quadratic programming for slack margins [@kourtev99] | Later |

**Decision: graph scheduler by default, LP allowed.** Evidence: graph methods scale to large designs, are deterministic and need no external solver [@albrecht99; @held03]; the LP is the exact formulation [@fishburn90] and keeps other objectives open. The combination of hold and power terms is our engineering on top of [@albrecht99]. Revisit when: the LP scheduler wins on slack at an acceptable run time on the pinned designs.

## Hold repair and concurrent clock and data

Both are `opt.*` steps of optimisation, not `cts.*` commands.

- **Hold repair** runs after `cts.refine`. It inserts delay on data paths with the optimisation buffering and sizing API and the timer's what-if evaluation, and may use CTS moves (delay buffers and buffer sizing on the tree) through the `ctree` hooks. CTS has no data-path buffer inserter of its own.
- **Concurrent clock and data optimisation** alternates data-path optimisation and latency moves on the tree on the same slack, as in [@held03]. The latency moves go through the `ctree` hooks, so the tree stays valid.

**Decision: hold repair is an optimisation step.** Evidence: one buffering implementation serves data paths and clock trees; the hooks keep the tree valid. Revisit when: the optimisation API cannot express a CTS move.

## Clock gates

- **Built trees keep gates where synthesis and placement put them.** Each gate is a root for its fan-out and a sink with an offset for its parent. The enable check of a gate reports the timing cost of its latency.
- **Gate moves.** A gate policy clones a gate whose fan-out is spread, merges gates with the same enable, or moves a gate towards its sinks or its driver to trade enable slack for skew, predicting latency with `cts.estimate`. Published bases: gated clock routing [@ohpedram01] and activity-driven clock design [@farrahi01]. Cloning and merging change the netlist structure, so the equivalence gate must prove them.
- **Synthesis** gets a pre-CTS gate latency from `cts.estimate` through the latency annotation table.
