---
title: Refinement and useful skew
description: The tuning passes, the cost model, the skew scheduler, hold repair and clock gates.
---

## Decision

`cts.refine` tunes a tree against the real timer in propagated mode by a fixed sequence of published tuning passes [@contango10; @lkm10]. A pass is kept only when the cost model `CtsCost` does not grow. Useful skew is scheduled before the tree is built [@held03]: `cts.schedule` writes target offsets, `cts.build` builds to them and `cts.refine` tunes to them. Nothing of it is built yet; this page is the design the code follows.

```mermaid
flowchart TD
  sch["cts.schedule on ideal clocks"] -->|"target offsets"| ann["Latency annotation table"]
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

**Schedule, then build.** `cts.schedule` belongs to the timer stage C0 and needs only constraints and a placement. It times with ideal clocks, computes a target offset per sink and writes the targets as `Offset` annotations into the timer's latency annotation table (see C0-D5 on [Timer requirements](/design/cts/timer-requirements/)), where pre-CTS timing and optimisation see them as pin latencies on top of the zero-offset latency. `cts.build` reads them as sink offsets and builds to them; the builders merge with offsets, which is the UST/DME form [@tsao02]. `cts.refine` then tunes to the targets instead of to zero skew [@ewetz17]. There is no separate useful-skew tuner. This is the order of Held et al. [@held03].

**The scheduler trait.** `sc-app` builds the input as plain data, so `sc-cts` does not depend on `sc-timing` (D2). `SkewScheduler` takes:

- the register graph (`RegisterGraph`) with, per timed pair (launch sink, capture sink), the setup and hold slack at the current latencies, not path delays. Multicycles, half-cycle relations, uncertainty and exceptions are already in those slacks, because the timer's checks computed them; offsets add $o_{capture} - o_{launch}$ to a setup slack and subtract it from a hold slack, and that is all the scheduler adds. The edge list is appendable, so an incremental solver can take added pairs without a new graph;
- per sink an earliest and a latest latency bound, which need not be symmetric (default plus and minus `cts.skew.max_offset`);
- fixed nodes with offset 0;
- a list of piecewise-linear cost terms with weights: timing, skew sum, buffer count, power.

It returns a target offset per sink. All delays are per-scenario vectors. The determinism contract is stated on the trait: the same targets at any thread count.

**What `cts.schedule` feeds the trait.**

- Pairs come from the register-pair query (T15): per endpoint below `cts.skew.pair_slack` the K worst paths with distinct start registers, for setup and for hold.
- The slacks are taken with the current `Offset` removed (setup $s(0) = s - (o_{capture} - o_{launch})$, hold $s(0) = s + (o_{capture} - o_{launch})$), so a second run replaces the schedule and does not stack on it.
- Nodes are the clock sinks and the enables of clock gates (C0-D8). I/O ports (their delays refer to the ideal clock at the port), latches, macro clock pins and sinks outside `cts.schedule.clocks` are fixed nodes, merged into one reference node. The bounds $lo_i \le o_i \le hi_i$ are edges to the reference node.
- A pair that ends at or passes a borrowing latch takes its slack from the timer's borrowing rounds at each new query, not as a fixed pair constraint.

**Formulation.** Maximise lambda subject to, for a setup pair (i, j), $o_i - o_j \le s_{setup}(i, j) - \lambda$, for a hold pair `o_j - o_i <= s_hold(i, j) - cts.skew.hold_margin`, and the bounds. Only setup edges carry lambda, so the optimum is a minimum cost-to-time ratio cycle (cost the slack, time 1 on setup edges and 0 on hold and bound edges) [@albrecht99; @held03; @deokar94]. `mean_cycle` solves it by Howard's policy iteration, the fastest of the optimum cycle ratio algorithms in a published comparison [@dasdan04], and then repeats on the rest of the graph to balance the remaining slack [@albrecht99]. A cycle of hold and bound edges alone has time 0; after the feasibility check below its cost is not negative, so it does not bound lambda and the policy step takes its ratio as infinite.

**Feasibility first.** A negative-cycle check (Bellman-Ford) on the hold and bound edges alone, without lambda, runs before the ratio. A negative cycle means no offsets meet the hold margin. The response, in order: relax the margin on the edges of that cycle down to 0; if the cycle stays negative (hold violations at zero skew), fix its nodes at offset 0, report the cycle as a coded diagnostic and leave it to hold repair. The scheduler never fails silently.

**End condition.** After a schedule the offsets are applied in the timer (a local update of the annotation table), and every setup and hold slack is checked again by the timer, not only the scheduled pairs. A hold slack below the margin or a setup slack below the scheduled lambda (a pair outside the K lists or above the slack bound) adds those pairs, and the scheduler runs again. After `cts.schedule.iterations` rounds the offsets of the sinks on the remaining violations move toward 0 until the timer's check passes. The reported numbers are those of the final check.

**Output.** `Offset` annotations per sink and clock (equal for rise and fall, early and late), one commit, and a schedule record: scheduler and version, knobs, scenario, worst setup slack before and after, hold floor, offset histogram, pair coverage, relaxed and fixed cycles. `cts.build` copies the record into the tree metadata of the clock tree record. Nodes are visited in `ClockSinkKey` order and ties break by key at every choice.

| Implementation | Method | Role |
|---|---|---|
| `mean_cycle` | Maximise the worst setup slack subject to hold slack at least `cts.skew.hold_margin`, as a minimum cost-to-time ratio cycle problem on the constraint graph [@albrecht99; @held03]; graph form [@deokar94] | Default |
| `lp` | The linear program of the same problem with the cost terms [@fishburn90], solved by `good_lp` with the pure-Rust `microlp`, or by an out-of-process solver as a worker process | Experimental implementation; the test oracle on small designs |
| Sweep | Fast scheduling on a sparse graph [@ewetz15] | Second graph method |
| Robust | Quadratic programming for slack margins [@kourtev99] | Later |

**Decision: graph scheduler by default, LP allowed.** Evidence: graph methods scale to large designs, are deterministic and need no external solver [@albrecht99; @held03]; the LP is the exact formulation [@fishburn90] and keeps other objectives open. The combination of hold and power terms is our engineering on top of [@albrecht99]. Revisit when: the LP scheduler wins on slack at an acceptable run time on the pinned designs.

**Decision: slacks at the current latencies, feasibility before the ratio, the timer's check at the end.** Evidence: slacks carry every constraint the timer applies, so the scheduler needs no model of multicycles, exceptions or latches; removing the current offsets makes a run repeatable; a hold-only negative cycle has no feasible offsets whatever lambda is, so it must be found and handled first; the pair lists are bounded by K and the slack bound, so only a full check proves that no pair outside them was made worse. Revisit when: experiment X1 on [Timer requirements](/design/cts/timer-requirements/) shows the bounded pair lists losing slack, or a scheduler needs path delays rather than slacks.

## Hold repair and concurrent clock and data

Both are `opt.*` steps of optimisation, not `cts.*` commands.

- **Hold repair** runs after `cts.refine`. It inserts delay on data paths with the optimisation buffering and sizing API and the timer's what-if evaluation, and may use CTS moves (delay buffers and buffer sizing on the tree) through the `ctree` hooks. CTS has no data-path buffer inserter of its own.
- **Concurrent clock and data optimisation** alternates data-path optimisation and latency moves on the tree on the same slack, as in [@held03]. The latency moves go through the `ctree` hooks, so the tree stays valid.

**Decision: hold repair is an optimisation step.** Evidence: one buffering implementation serves data paths and clock trees; the hooks keep the tree valid. Revisit when: the optimisation API cannot express a CTS move.

## Clock gates

- **Built trees keep gates where synthesis and placement put them.** Each gate is a root for its fan-out and a sink with an offset for its parent. The enable check of a gate reports the timing cost of its latency.
- **Gate moves.** A gate policy clones a gate whose fan-out is spread, merges gates with the same enable, or moves a gate towards its sinks or its driver to trade enable slack for skew, predicting latency with `cts.estimate`. Published bases: gated clock routing [@ohpedram01] and activity-driven clock design [@farrahi01]. Cloning and merging change the netlist structure, so the equivalence gate must prove them.
- **Synthesis** gets a pre-CTS gate latency from `cts.estimate` through the latency annotation table.
